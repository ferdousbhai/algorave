//! Native GTK 4 + omui Algorave studio window.

pub mod editor;
pub mod visualizer;

use crate::agent::{
    AgentEvent, SessionControl, ToolExecutor, TransitionKind, WakeReason, local_clock_info, resolve_sleep_duration,
    run_turn,
};
use crate::control::{ControlServer, socket_path};
use crate::engine::{AudioEngine, EngineEvent, PlaybackState, ValidateAndPlayOutcome};
use crate::model::{DiscoveredModel, ModelLocator};
use crate::omarchy_agent::{DefaultOmarchyAgent, discover_default_omarchy_agent, run_omarchy_agent_turn};
use crate::presets::{
    LIVE_NUDGES, PresetPattern, VibeSuggestion, catalog, extract_beats_per_bar, extract_bpm, match_offline_preset,
};
use crate::private_file::atomic_write;
use crate::skills::SKILLS;
use crate::store::{DjBackend, PrefsWriter, SavedPattern, Store, StudioPrefs, pattern_filename};
use editor::PatternEditor;
use gtk::{gdk, glib, prelude::*};
use omui::{
    Dialog, EmptyState, FileFilter, FilePicker, Keys, PickError, PickOptions, PortalFilePicker, Shell, ShortcutOverlay,
    ShortcutSection, Split, Theme, Toast,
};
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};
use visualizer::Visualizer;

const SINGLE_TRACK_EVOLVE_SECS: u64 = 45;
const PREFS_SAVE_DEBOUNCE_MS: u64 = 300;
const SSE_STATUS_COALESCE_MS: u64 = 80;
const AGENT_SET_LOG_TAIL: usize = 20;

/// Single source of truth for the shortcut overlay and README parity test.
pub const SHORTCUT_SECTIONS: &[(&str, &[(&str, &str)])] = &[
    (
        "Transport",
        &[("Ctrl+Return", "Play or apply pattern"), ("Ctrl+.", "Stop playback"), ("Ctrl+E", "Evolve set with AI now")],
    ),
    (
        "Studio",
        &[
            ("Ctrl+L", "Focus DJ prompt"),
            ("Ctrl+B", "Toggle sidebar"),
            ("Ctrl+S", "Save pattern to library"),
            ("Ctrl+Shift+E", "Export pattern as .strudel file"),
            ("F2", "Browse built-in Strudel skills"),
        ],
    ),
    ("Window", &[("F1 / Ctrl+?", "Show or hide shortcuts"), ("Ctrl+W / Ctrl+Q", "Close window and quit")]),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum SidebarTab {
    Vibes,
    Presets,
    Saved,
}

type DeferredCallback = Rc<RefCell<Option<Box<dyn Fn()>>>>;
type EngineCallback = Rc<RefCell<Option<Box<dyn Fn(EngineEvent)>>>>;
type SliderAction = Box<dyn Fn(&Rc<Studio>, f64)>;

#[derive(Clone)]
struct PlayedSectionRecord {
    title: String,
    bpm: u16,
    started_at: Instant,
    ended_at: Option<Instant>,
}

struct StudioState {
    playback: PlaybackState,
    active_code: String,
    active_title: String,
    current_vibe: String,
    session_started_at: Option<Instant>,
    pattern_started_at: Option<Instant>,
    set_log: Vec<PlayedSectionRecord>,
    manual_edit_since_last_tool: bool,
    single_started_at: Option<Instant>,
    single_evolve_triggered: bool,
    recent_titles: Vec<String>,
    agent_history: Vec<Value>,
    agent_running: bool,
    agent_generation: u64,
    agent_control: Option<Arc<SessionControl>>,
    external_sleep_control: Option<Arc<SessionControl>>,
    control_server: Option<ControlServer>,
    model: Option<DiscoveredModel>,
    default_agent: Option<DefaultOmarchyAgent>,
    default_agent_session_id: Option<String>,
    model_error: Option<String>,
    library: Result<Vec<SavedPattern>, String>,
    prefs: StudioPrefs,
    sidebar_tab: SidebarTab,
}

pub struct Studio {
    window: gtk::ApplicationWindow,
    shell: Rc<Shell>,
    engine: Rc<AudioEngine>,
    visualizer: Rc<Visualizer>,
    editor: Rc<PatternEditor>,
    store: Store,
    prefs_writer: Arc<PrefsWriter>,
    prefs_save_timer: RefCell<Option<glib::SourceId>>,
    prefs_dirty: Cell<bool>,
    sse_status_timer: RefCell<Option<glib::SourceId>>,
    telemetry_visible: Cell<Option<bool>>,
    locator: ModelLocator,
    picker: PortalFilePicker,
    state: RefCell<StudioState>,

    // Header controls
    model_button: gtk::Button,
    title_entry: gtk::Entry,
    bpm_badge: gtk::Label,
    play_button: gtk::Button,
    stop_button: gtk::Button,

    // Sidebar controls
    tab_vibes: gtk::Button,
    tab_presets: gtk::Button,
    tab_saved: gtk::Button,
    sidebar_list: gtk::Box,

    // Stage controls
    error_banner: omui::Banner,
    dj_feed_row: gtk::Box,
    dj_status_label: gtk::Label,
    dj_tools_box: gtk::Box,
    next_change_btn: gtk::Button,
    dj_spinner: gtk::Spinner,
    prompt_entry: gtk::Entry,
    send_button: gtk::Button,
    auto_evolve_switch: gtk::Switch,
}

/// Bridges background agent tool calls onto the GTK main loop's live `Studio` & Strudel engine.
struct StudioExecutor {
    studio_ptr: usize,
}

// Safety: `studio_ptr` is only dereferenced on the GTK main thread via `MainContext::invoke`
// while the `Studio` window is alive; a `Weak<Studio>` inside a thread-local map guards lifetime.
unsafe impl Send for StudioExecutor {}
unsafe impl Sync for StudioExecutor {}

thread_local! {
    static LIVE_STUDIOS: RefCell<std::collections::HashMap<usize, Weak<Studio>>> = RefCell::new(std::collections::HashMap::new());
    static AGENT_STREAMS: RefCell<std::collections::HashMap<u64, Box<dyn FnMut() -> bool>>> =
        RefCell::new(std::collections::HashMap::new());
}

static NEXT_AGENT_STREAM_ID: AtomicU64 = AtomicU64::new(1);

struct MainEventSender<T: Send + 'static> {
    id: u64,
    tx: Option<mpsc::Sender<T>>,
    scheduled: Arc<Mutex<bool>>,
}

impl<T: Send + 'static> MainEventSender<T> {
    fn send(&self, item: T) {
        if let Some(tx) = &self.tx
            && tx.send(item).is_ok()
        {
            self.wake();
        }
    }

    fn wake(&self) {
        let should_wake = {
            let mut flag = self.scheduled.lock().unwrap_or_else(|e| e.into_inner());
            if *flag {
                false
            } else {
                *flag = true;
                true
            }
        };
        if should_wake {
            let id = self.id;
            glib::MainContext::default().invoke_with_priority(glib::Priority::DEFAULT, move || {
                drain_agent_stream(id);
            });
        }
    }
}

impl<T: Send + 'static> Drop for MainEventSender<T> {
    fn drop(&mut self) {
        drop(self.tx.take());
        self.wake();
    }
}

fn drain_agent_stream(id: u64) {
    let handler = AGENT_STREAMS.with(|map| map.borrow_mut().remove(&id));
    if let Some(mut handler) = handler
        && handler()
    {
        AGENT_STREAMS.with(|map| {
            map.borrow_mut().insert(id, handler);
        });
    }
}

fn register_studio(studio: &Rc<Studio>) -> usize {
    let key = Rc::as_ptr(studio) as usize;
    LIVE_STUDIOS.with(|map| {
        map.borrow_mut().insert(key, Rc::downgrade(studio));
    });
    key
}

fn unregister_studio(key: usize) {
    LIVE_STUDIOS.with(|map| {
        map.borrow_mut().remove(&key);
    });
}

fn with_studio_on_main<T: Send + 'static>(
    key: usize,
    f: impl FnOnce(Rc<Studio>, mpsc::SyncSender<Result<T, String>>) + Send + 'static,
) -> Result<T, String> {
    let (tx, rx) = mpsc::sync_channel(1);
    glib::MainContext::default().invoke_with_priority(glib::Priority::DEFAULT, move || {
        let studio = LIVE_STUDIOS.with(|map| map.borrow().get(&key).and_then(Weak::upgrade));
        match studio {
            Some(s) => f(s, tx),
            None => {
                let _ = tx.send(Err("Algorave window is closed.".to_string()));
            }
        }
    });
    rx.recv().map_err(|_| "Studio dropped before completing tool call.".to_string())?
}

impl ToolExecutor for StudioExecutor {
    fn state_snapshot(&self, clear_manual_edit: bool) -> Result<Value, String> {
        with_studio_on_main(self.studio_ptr, move |studio, tx| {
            let snap = studio.state_json_for_agent(clear_manual_edit);
            let _ = tx.send(Ok(snap));
        })
    }

    fn play_pattern(
        &self,
        code: &str,
        title: Option<&str>,
        transition: TransitionKind,
        cycles: Option<u32>,
    ) -> Result<String, String> {
        self.play_pattern_with_state(code, title, transition, cycles).map(|(msg, _)| msg)
    }

    fn play_pattern_with_state(
        &self,
        code: &str,
        title: Option<&str>,
        transition: TransitionKind,
        cycles: Option<u32>,
    ) -> Result<(String, Option<Value>), String> {
        let code = code.to_string();
        let title = title.map(str::to_string);
        with_studio_on_main(self.studio_ptr, move |studio, tx| {
            studio.agent_play_pattern(code, title, transition, cycles, tx);
        })
        .map(|(msg, state)| (msg, Some(state)))
    }
}

impl Studio {
    pub fn build(app: &gtk::Application) -> Rc<Self> {
        let theme = Theme::get().expect("omui Theme installed by omui::application");
        let store = Store::open_default();
        let locator = ModelLocator::from_env();
        let library = store.load_library();
        let prefs = store.load_prefs();

        let starter = &catalog().patterns[0];
        let initial_title =
            if prefs.last_title.trim().is_empty() { starter.title.clone() } else { prefs.last_title.clone() };
        let initial_code =
            if prefs.last_code.trim().is_empty() { starter.code.clone() } else { prefs.last_code.clone() };

        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("Algorave")
            .default_width(1140)
            .default_height(760)
            .build();

        // ── Header Bar ───────────────────────────────────────────────────────
        let sidebar_btn = omui::icon_button(omui::icons::name::SIDEBAR, "");
        omui::i18n::bind_tooltip(&sidebar_btn, "Toggle sidebar (Ctrl+B)");

        let model_button = gtk::Button::builder()
            .valign(gtk::Align::Center)
            .css_classes(["flat", "model-pill"])
            .label(omui::tr("Checking model…"))
            .build();
        omui::i18n::bind_tooltip(&model_button, "Choose AI DJ engine");

        let title_box =
            gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).valign(gtk::Align::Center).build();
        let title_entry = gtk::Entry::builder().text(&initial_title).css_classes(["title-entry"]).build();
        title_entry.update_property(&[gtk::accessible::Property::Label("Pattern title")]);

        let bpm_badge =
            gtk::Label::builder().valign(gtk::Align::Center).css_classes(["bpm-pill", "monospace", "numeric"]).build();
        title_box.append(&title_entry);
        title_box.append(&bpm_badge);

        let play_button = gtk::Button::builder()
            .valign(gtk::Align::Center)
            .css_classes(["suggested-action", "pill", "transport-pill"])
            .width_request(86)
            .label(omui::tr("Play"))
            .build();
        omui::i18n::bind_tooltip(&play_button, "Play or apply pattern (Ctrl+Return)");

        let stop_button = omui::icon_button(omui::icons::name::PAUSE, "");
        omui::i18n::bind_tooltip(&stop_button, "Stop playback (Ctrl+.)");
        stop_button.set_sensitive(false);

        let layers_popover = gtk::Popover::new();
        let layers_btn = gtk::MenuButton::builder()
            .icon_name(omui::icons::name::HEADPHONES)
            .popover(&layers_popover)
            .has_frame(false)
            .build();
        omui::i18n::bind_tooltip(&layers_btn, "Ambient noise layers and volume");

        let skills_btn = omui::icon_button(omui::icons::name::BOOK, "");
        omui::i18n::bind_tooltip(&skills_btn, "Browse built-in Strudel skills (F2)");

        let save_btn = omui::icon_button(omui::icons::name::SAVE, "");
        omui::i18n::bind_tooltip(&save_btn, "Save pattern to library (Ctrl+S)");

        let export_btn = omui::icon_button(omui::icons::name::DOWNLOAD, "");
        omui::i18n::bind_tooltip(&export_btn, "Export pattern as .strudel file (Ctrl+Shift+E)");

        let header = omui::header(Some(&title_box.upcast::<gtk::Widget>()));
        header.pack_start(&sidebar_btn);
        header.pack_start(&model_button);
        header.pack_end(&export_btn);
        header.pack_end(&save_btn);
        header.pack_end(&skills_btn);
        header.pack_end(&layers_btn);
        header.pack_end(&stop_button);
        header.pack_end(&play_button);
        window.set_titlebar(Some(&header));

        // ── Left Sidebar ─────────────────────────────────────────────────────
        let sidebar_root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .css_classes(["sidebar", "sidebar-pane"])
            .build();

        let tabs_row = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .homogeneous(true)
            .spacing(4)
            .css_classes(["sidebar-tabs"])
            .build();
        let tab_vibes = gtk::Button::builder().css_classes(["flat", "active-tab"]).build();
        omui::i18n::bind_label(&tab_vibes, "Vibes");
        let tab_presets = gtk::Button::builder().css_classes(["flat"]).build();
        omui::i18n::bind_label(&tab_presets, "Presets");
        let tab_saved = gtk::Button::builder().css_classes(["flat"]).build();
        omui::i18n::bind_label(&tab_saved, "Saved");
        tabs_row.append(&tab_vibes);
        tabs_row.append(&tab_presets);
        tabs_row.append(&tab_saved);

        let sidebar_list = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).build();
        let sidebar_scroll = gtk::ScrolledWindow::builder()
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&sidebar_list)
            .build();
        sidebar_root.append(&tabs_row);
        sidebar_root.append(&sidebar_scroll);

        // ── Main Stage ───────────────────────────────────────────────────────
        let stage = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(14)
            .hexpand(true)
            .vexpand(true)
            .css_classes(["stage-pane"])
            .build();

        let visualizer = Visualizer::new(&theme);
        let error_banner = omui::Banner::new("", Some(&omui::tr("Dismiss")));
        error_banner.set_icon(Some(omui::icons::name::WARNING), "error");

        // Pattern editor (user edit callback wired after Rc construction via cell)
        let edit_cb: DeferredCallback = Rc::new(RefCell::new(None));
        let edit_cb_inner = edit_cb.clone();
        let editor = PatternEditor::new(&theme, move || {
            if let Some(cb) = edit_cb_inner.borrow().as_ref() {
                cb();
            }
        });
        editor.set_text(&initial_code);

        // AI DJ Console & Prompt Bar
        let dj_console =
            gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).css_classes(["dj-console"]).build();

        let dj_feed_row = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(8)
            .valign(gtk::Align::Center)
            .visible(false)
            .build();
        let dj_spinner = omui::spinner();
        dj_spinner.set_visible(false);
        let dj_status_label = gtk::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .wrap(true)
            .lines(2)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["dj-status-line", "dim-label"])
            .build();
        let dj_tools_box = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(4).build();
        let next_change_btn =
            gtk::Button::builder().visible(false).css_classes(["flat", "nudge-chip", "wake-chip"]).build();
        omui::i18n::bind_label(&next_change_btn, "Next now");
        omui::i18n::bind_tooltip(&next_change_btn, "Wake the live DJ to transition now (Ctrl+E)");
        dj_feed_row.append(&dj_spinner);
        dj_feed_row.append(&dj_status_label);
        dj_feed_row.append(&dj_tools_box);
        dj_feed_row.append(&next_change_btn);

        let nudges_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(6).build();
        let nudges_scroll = gtk::ScrolledWindow::builder()
            .hexpand(true)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .hscrollbar_policy(gtk::PolicyType::Automatic)
            .child(&nudges_row)
            .build();

        let prompt_row =
            gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).valign(gtk::Align::Center).build();
        let auto_label = gtk::Label::builder().css_classes(["caption", "dim-label"]).build();
        omui::i18n::bind_label(&auto_label, "Auto-Evolve");
        let auto_evolve_switch = gtk::Switch::builder().active(prefs.auto_evolve).valign(gtk::Align::Center).build();
        auto_evolve_switch.update_property(&[gtk::accessible::Property::Label("Auto-Evolve")]);
        omui::i18n::bind_tooltip(
            &auto_evolve_switch,
            "Automatically evolve and crossfade fresh variations in real time",
        );

        let prompt_entry = gtk::Entry::builder()
            .hexpand(true)
            .placeholder_text(omui::tr("Describe a vibe, tempo, mood, or live shift…"))
            .build();
        prompt_entry.update_property(&[gtk::accessible::Property::Label("DJ prompt")]);

        let send_button = gtk::Button::builder()
            .valign(gtk::Align::Center)
            .css_classes(["suggested-action", "pill", "transport-pill"])
            .label(omui::tr("Compose"))
            .build();
        omui::i18n::bind_tooltip(&send_button, "Ask the AI DJ to compose and play");

        prompt_row.append(&auto_label);
        prompt_row.append(&auto_evolve_switch);
        prompt_row.append(&prompt_entry);
        prompt_row.append(&send_button);

        dj_console.append(&dj_feed_row);
        dj_console.append(&nudges_scroll);
        dj_console.append(&prompt_row);

        // Hidden WebKitGTK audio engine host (wired via deferred event callback)
        let engine_cb: EngineCallback = Rc::new(RefCell::new(None));
        let engine_cb_inner = engine_cb.clone();
        let engine = AudioEngine::new(move |ev| {
            if let Some(cb) = engine_cb_inner.borrow().as_ref() {
                cb(ev);
            }
        });

        stage.append(&visualizer.root);
        stage.append(&error_banner.widget);
        stage.append(&editor.root);
        stage.append(&dj_console);
        stage.append(&engine.host_widget);

        let split = Split::new(&sidebar_root, &stage, (250, 360), Some(760));
        split.set_resizable(true);
        split.set_sidebar_width(296);

        let shell = Shell::new(&window, &split.widget);

        let prefs_writer = PrefsWriter::new(store.clone());

        let studio = Rc::new(Self {
            window: window.clone(),
            shell,
            engine: engine.clone(),
            visualizer,
            editor,
            store,
            prefs_writer,
            prefs_save_timer: RefCell::new(None),
            prefs_dirty: Cell::new(false),
            sse_status_timer: RefCell::new(None),
            telemetry_visible: Cell::new(None),
            locator,
            picker: PortalFilePicker::new(),
            state: RefCell::new(StudioState {
                playback: PlaybackState::Stopped,
                active_code: String::new(),
                active_title: initial_title,
                current_vibe: prefs.last_vibe.clone(),
                session_started_at: None,
                pattern_started_at: None,
                set_log: Vec::new(),
                manual_edit_since_last_tool: false,
                single_started_at: None,
                single_evolve_triggered: false,
                recent_titles: Vec::new(),
                agent_history: Vec::new(),
                agent_running: false,
                agent_generation: 0,
                agent_control: None,
                external_sleep_control: None,
                control_server: None,
                model: None,
                default_agent: None,
                default_agent_session_id: None,
                model_error: None,
                library,
                prefs,
                sidebar_tab: SidebarTab::Vibes,
            }),
            model_button,
            title_entry,
            bpm_badge,
            play_button,
            stop_button,
            tab_vibes,
            tab_presets,
            tab_saved,
            sidebar_list,
            error_banner,
            dj_feed_row,
            dj_status_label,
            dj_tools_box,
            next_change_btn,
            dj_spinner,
            prompt_entry,
            send_button,
            auto_evolve_switch,
        });

        let studio_key = register_studio(&studio);
        if let Ok(srv) = start_control_server(studio_key) {
            studio.state.borrow_mut().control_server = Some(srv);
        }

        // Wire deferred engine & editor callbacks
        {
            let weak = Rc::downgrade(&studio);
            *engine_cb.borrow_mut() = Some(Box::new(move |ev| {
                if let Some(s) = weak.upgrade() {
                    s.on_engine_event(ev);
                }
            }));
        }
        {
            let weak = Rc::downgrade(&studio);
            *edit_cb.borrow_mut() = Some(Box::new(move || {
                if let Some(s) = weak.upgrade() {
                    s.on_editor_changed();
                }
            }));
        }

        studio.populate_nudges(&nudges_row);
        studio.build_layers_popover(&layers_popover);
        studio.refresh_sidebar();
        studio.refresh_bpm_badge();
        studio.refresh_model_async();

        // ── Wire Buttons & Controls ──────────────────────────────────────────
        let weak_split = split.downgrade();
        sidebar_btn.connect_clicked(move |_| {
            if let Some(sp) = weak_split.upgrade() {
                sp.set_show_sidebar(!sp.shows_sidebar());
            }
        });

        {
            let weak = Rc::downgrade(&studio);
            studio.model_button.connect_clicked(move |_| {
                if let Some(s) = weak.upgrade() {
                    s.show_model_dialog();
                }
            });
        }
        {
            let weak = Rc::downgrade(&studio);
            studio.play_button.connect_clicked(move |_| {
                if let Some(s) = weak.upgrade() {
                    s.play_editor();
                }
            });
        }
        {
            let weak = Rc::downgrade(&studio);
            studio.stop_button.connect_clicked(move |_| {
                if let Some(s) = weak.upgrade() {
                    s.stop_playback();
                }
            });
        }
        {
            let weak = Rc::downgrade(&studio);
            skills_btn.connect_clicked(move |_| {
                if let Some(s) = weak.upgrade() {
                    s.show_skills_dialog();
                }
            });
        }
        {
            let weak = Rc::downgrade(&studio);
            save_btn.connect_clicked(move |_| {
                if let Some(s) = weak.upgrade() {
                    s.save_current_pattern();
                }
            });
        }
        {
            let weak = Rc::downgrade(&studio);
            export_btn.connect_clicked(move |_| {
                if let Some(s) = weak.upgrade() {
                    s.export_current_pattern();
                }
            });
        }
        {
            let weak = Rc::downgrade(&studio);
            studio.next_change_btn.connect_clicked(move |_| {
                if let Some(s) = weak.upgrade() {
                    s.wake_dj_now();
                }
            });
        }
        {
            let weak = Rc::downgrade(&studio);
            studio.error_banner.connect_button_clicked(move || {
                if let Some(s) = weak.upgrade() {
                    s.error_banner.set_revealed(false);
                }
            });
        }
        {
            let weak = Rc::downgrade(&studio);
            studio.tab_vibes.connect_clicked(move |_| {
                if let Some(s) = weak.upgrade() {
                    s.set_sidebar_tab(SidebarTab::Vibes);
                }
            });
        }
        {
            let weak = Rc::downgrade(&studio);
            studio.tab_presets.connect_clicked(move |_| {
                if let Some(s) = weak.upgrade() {
                    s.set_sidebar_tab(SidebarTab::Presets);
                }
            });
        }
        {
            let weak = Rc::downgrade(&studio);
            studio.tab_saved.connect_clicked(move |_| {
                if let Some(s) = weak.upgrade() {
                    s.set_sidebar_tab(SidebarTab::Saved);
                }
            });
        }
        {
            let weak = Rc::downgrade(&studio);
            studio.title_entry.connect_changed(move |entry| {
                if let Some(s) = weak.upgrade() {
                    let mut st = s.state.borrow_mut();
                    st.active_title = entry.text().to_string();
                    st.prefs.last_title = st.active_title.clone();
                }
            });
        }
        {
            let weak = Rc::downgrade(&studio);
            studio.auto_evolve_switch.connect_state_set(move |_, active| {
                if let Some(s) = weak.upgrade() {
                    let wake_ctrl = {
                        let mut st = s.state.borrow_mut();
                        st.prefs.auto_evolve = active;
                        if !active { st.agent_control.clone() } else { None }
                    };
                    s.save_prefs_async_now();
                    if let Some(ctrl) = wake_ctrl
                        && ctrl.is_sleeping()
                    {
                        ctrl.wake(WakeReason::AutoEvolveDisabled);
                    }
                }
                glib::Propagation::Proceed
            });
        }
        {
            let weak = Rc::downgrade(&studio);
            studio.send_button.connect_clicked(move |_| {
                if let Some(s) = weak.upgrade() {
                    s.on_send_or_cancel(false);
                }
            });
        }
        {
            let weak = Rc::downgrade(&studio);
            studio.prompt_entry.connect_activate(move |_| {
                if let Some(s) = weak.upgrade() {
                    s.on_send_or_cancel(true);
                }
            });
        }

        // ── Keyboard Shortcuts (typed-into app: F1 / Ctrl+? / Ctrl+Q / Ctrl+W) ──
        let shortcuts = ShortcutOverlay::new(|| {
            SHORTCUT_SECTIONS
                .iter()
                .map(|(section, rows)| {
                    let translated: Vec<(String, String)> =
                        rows.iter().map(|(k, d)| ((*k).to_string(), omui::i18n::translate(d))).collect();
                    ShortcutSection { title: omui::i18n::translate(section), keys: translated }
                })
                .collect()
        });
        let _ = shortcuts.install(&window, true);
        let _ = omui::quit_keys(&window);

        let keys = Keys::new(&window);
        {
            let weak = Rc::downgrade(&studio);
            keys.on_always("<Control>Return", move || {
                if let Some(s) = weak.upgrade() {
                    s.play_editor();
                }
            });
        }
        {
            let weak = Rc::downgrade(&studio);
            keys.on_always("<Control>period", move || {
                if let Some(s) = weak.upgrade() {
                    s.stop_playback();
                }
            });
        }
        {
            let weak = Rc::downgrade(&studio);
            keys.on_always("<Control>e", move || {
                if let Some(s) = weak.upgrade() {
                    s.trigger_evolution_now();
                }
            });
        }
        {
            let weak = Rc::downgrade(&studio);
            keys.on_always("<Control>l", move || {
                if let Some(s) = weak.upgrade() {
                    s.prompt_entry.grab_focus();
                }
            });
        }
        {
            let weak_split = split.downgrade();
            keys.on_always("<Control>b", move || {
                if let Some(sp) = weak_split.upgrade() {
                    sp.set_show_sidebar(!sp.shows_sidebar());
                }
            });
        }
        {
            let weak = Rc::downgrade(&studio);
            keys.on_always("<Control>s", move || {
                if let Some(s) = weak.upgrade() {
                    s.save_current_pattern();
                }
            });
        }
        {
            let weak = Rc::downgrade(&studio);
            keys.on_always("<Control><Shift>E", move || {
                if let Some(s) = weak.upgrade() {
                    s.export_current_pattern();
                }
            });
        }
        {
            let weak = Rc::downgrade(&studio);
            keys.on_always("F2", move || {
                if let Some(s) = weak.upgrade() {
                    s.show_skills_dialog();
                }
            });
        }

        // Pause telemetry when hidden, unmapped, minimized, or suspended on another Wayland workspace.
        {
            let weak = Rc::downgrade(&studio);
            window.connect_visible_notify(move |_| {
                if let Some(s) = weak.upgrade() {
                    s.sync_telemetry_visibility(false);
                }
            });
        }
        {
            let weak = Rc::downgrade(&studio);
            window.connect_map(move |_| {
                if let Some(s) = weak.upgrade() {
                    s.sync_telemetry_visibility(false);
                }
            });
        }
        {
            let weak = Rc::downgrade(&studio);
            window.connect_unmap(move |_| {
                if let Some(s) = weak.upgrade() {
                    s.sync_telemetry_visibility(false);
                }
            });
        }
        {
            let weak = Rc::downgrade(&studio);
            window.connect_is_active_notify(move |_| {
                if let Some(s) = weak.upgrade() {
                    s.sync_telemetry_visibility(false);
                }
            });
        }
        {
            let weak = Rc::downgrade(&studio);
            window.connect_realize(move |w| {
                if let Some(surface) = w.surface() {
                    let weak_mapped = weak.clone();
                    surface.connect_mapped_notify(move |_| {
                        if let Some(s) = weak_mapped.upgrade() {
                            s.sync_telemetry_visibility(false);
                        }
                    });
                    if let Ok(toplevel) = surface.downcast::<gdk::Toplevel>() {
                        let weak_state = weak.clone();
                        toplevel.connect_state_notify(move |_| {
                            if let Some(s) = weak_state.upgrade() {
                                s.sync_telemetry_visibility(false);
                            }
                        });
                    }
                }
                if let Some(s) = weak.upgrade() {
                    s.sync_telemetry_visibility(false);
                }
            });
        }
        {
            let weak = Rc::downgrade(&studio);
            window.connect_close_request(move |_| {
                if let Some(s) = weak.upgrade() {
                    s.cancel_agent();
                    if let Some(ext) = s.state.borrow_mut().external_sleep_control.take() {
                        ext.abort();
                    }
                    s.state.borrow_mut().control_server = None;
                    s.engine.stop();
                    {
                        let mut st = s.state.borrow_mut();
                        st.prefs.last_code = s.editor.text();
                        st.prefs.last_title = s.title_entry.text().to_string();
                    }
                    s.flush_prefs_save_sync();
                }
                unregister_studio(studio_key);
                glib::Propagation::Proceed
            });
        }

        // 1-second continuous set scheduler & Auto-Evolve loop (lightweight no-op when stopped).
        {
            let weak = Rc::downgrade(&studio);
            glib::timeout_add_seconds_local(1, move || {
                let Some(s) = weak.upgrade() else {
                    return glib::ControlFlow::Break;
                };
                s.tick_set_scheduler();
                glib::ControlFlow::Continue
            });
        }

        // Re-render dynamic labels when Omarchy's language changes live.
        {
            let weak = Rc::downgrade(&studio);
            omui::i18n::on_change(&window, move || {
                if let Some(s) = weak.upgrade() {
                    s.visualizer.refresh_labels();
                    s.refresh_transport_buttons();
                    s.refresh_bpm_badge();
                    s.prompt_entry
                        .set_placeholder_text(Some(&omui::tr("Describe a vibe, tempo, mood, or live shift…")));
                    if !s.state.borrow().agent_running {
                        s.send_button.set_label(&omui::tr("Compose"));
                    }
                }
            });
        }

        // Keep Studio alive for the lifetime of the window.
        let keep_alive = studio.clone();
        window.connect_destroy(move |_| {
            let _ = &keep_alive;
            unregister_studio(studio_key);
        });

        window.present();
        studio
    }

    fn populate_nudges(self: &Rc<Self>, container: &gtk::Box) {
        for nudge in LIVE_NUDGES {
            let btn = gtk::Button::builder().label(nudge.label).css_classes(["flat", "nudge-chip"]).build();
            let prompt = nudge.prompt.to_string();
            let weak = Rc::downgrade(self);
            btn.connect_clicked(move |_| {
                if let Some(s) = weak.upgrade() {
                    s.submit_prompt(&prompt, false);
                }
            });
            container.append(&btn);
        }
    }

    fn build_layers_popover(self: &Rc<Self>, popover: &gtk::Popover) {
        let box_root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .css_classes(["layers-popover"])
            .build();
        let heading = omui::label(&omui::tr("Mix & Ambient Layers"), "heading");
        heading.set_xalign(0.0);
        box_root.append(&heading);

        let prefs = self.state.borrow().prefs.clone();
        let add_slider = |label_text: String, initial: f64, on_change: SliderAction| {
            let row = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).build();
            let lbl = gtk::Label::builder().label(&label_text).xalign(0.0).css_classes(["caption"]).build();
            let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 0.02);
            scale.set_value(initial);
            scale.set_draw_value(false);
            let weak = Rc::downgrade(self);
            scale.connect_value_changed(move |sc| {
                if let Some(s) = weak.upgrade() {
                    on_change(&s, sc.value());
                }
            });
            row.append(&lbl);
            row.append(&scale);
            box_root.append(&row);
        };

        add_slider(
            omui::tr("Master Volume"),
            prefs.master_gain,
            Box::new(|s, v| {
                s.state.borrow_mut().prefs.master_gain = v;
                s.engine.set_master_gain(v);
                s.schedule_prefs_save();
            }),
        );
        add_slider(
            omui::tr("Rain"),
            prefs.ambient.rain,
            Box::new(|s, v| {
                let a = {
                    let mut st = s.state.borrow_mut();
                    st.prefs.ambient.rain = v;
                    st.prefs.ambient.clone()
                };
                s.engine.set_ambient(a.rain, a.brown, a.pink, a.white);
                s.schedule_prefs_save();
            }),
        );
        add_slider(
            omui::tr("Brown Noise"),
            prefs.ambient.brown,
            Box::new(|s, v| {
                let a = {
                    let mut st = s.state.borrow_mut();
                    st.prefs.ambient.brown = v;
                    st.prefs.ambient.clone()
                };
                s.engine.set_ambient(a.rain, a.brown, a.pink, a.white);
                s.schedule_prefs_save();
            }),
        );
        add_slider(
            omui::tr("Pink Noise"),
            prefs.ambient.pink,
            Box::new(|s, v| {
                let a = {
                    let mut st = s.state.borrow_mut();
                    st.prefs.ambient.pink = v;
                    st.prefs.ambient.clone()
                };
                s.engine.set_ambient(a.rain, a.brown, a.pink, a.white);
                s.schedule_prefs_save();
            }),
        );
        add_slider(
            omui::tr("White Noise"),
            prefs.ambient.white,
            Box::new(|s, v| {
                let a = {
                    let mut st = s.state.borrow_mut();
                    st.prefs.ambient.white = v;
                    st.prefs.ambient.clone()
                };
                s.engine.set_ambient(a.rain, a.brown, a.pink, a.white);
                s.schedule_prefs_save();
            }),
        );

        {
            let weak = Rc::downgrade(self);
            popover.connect_closed(move |_| {
                if let Some(s) = weak.upgrade() {
                    s.flush_prefs_save_async();
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            popover.connect_hide(move |_| {
                if let Some(s) = weak.upgrade() {
                    s.flush_prefs_save_async();
                }
            });
        }

        popover.set_child(Some(&box_root));
    }

    fn sync_telemetry_visibility(&self, force: bool) {
        let visible = window_telemetry_visible(&self.window);
        if force || self.telemetry_visible.get() != Some(visible) {
            self.telemetry_visible.set(Some(visible));
            self.engine.set_visible(visible);
        }
    }

    fn cancel_prefs_save_timer(&self) {
        if let Some(id) = self.prefs_save_timer.borrow_mut().take() {
            id.remove();
        }
    }

    fn cancel_sse_status_timer(&self) {
        if let Some(id) = self.sse_status_timer.borrow_mut().take() {
            id.remove();
        }
    }

    fn schedule_prefs_save(self: &Rc<Self>) {
        self.prefs_dirty.set(true);
        self.cancel_prefs_save_timer();
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(Duration::from_millis(PREFS_SAVE_DEBOUNCE_MS), move || {
            if let Some(s) = weak.upgrade() {
                s.prefs_save_timer.borrow_mut().take();
                s.flush_prefs_save_async();
            }
        });
        *self.prefs_save_timer.borrow_mut() = Some(id);
    }

    fn flush_prefs_save_async(&self) {
        self.cancel_prefs_save_timer();
        if self.prefs_dirty.replace(false) {
            let prefs = self.state.borrow().prefs.clone();
            self.prefs_writer.save_async(prefs);
        }
    }

    fn save_prefs_async_now(&self) {
        self.cancel_prefs_save_timer();
        self.prefs_dirty.set(false);
        let prefs = self.state.borrow().prefs.clone();
        self.prefs_writer.save_async(prefs);
    }

    fn flush_prefs_save_sync(&self) {
        self.cancel_prefs_save_timer();
        self.prefs_dirty.set(false);
        let prefs = self.state.borrow().prefs.clone();
        let _ = self.prefs_writer.save_sync(&prefs);
    }

    fn set_sidebar_tab(self: &Rc<Self>, tab: SidebarTab) {
        self.state.borrow_mut().sidebar_tab = tab;
        omui::set_class(&self.tab_vibes, "active-tab", tab == SidebarTab::Vibes);
        omui::set_class(&self.tab_presets, "active-tab", tab == SidebarTab::Presets);
        omui::set_class(&self.tab_saved, "active-tab", tab == SidebarTab::Saved);
        self.refresh_sidebar();
    }

    fn refresh_sidebar(self: &Rc<Self>) {
        omui::clear(&self.sidebar_list);
        let tab = self.state.borrow().sidebar_tab;
        match tab {
            SidebarTab::Vibes => {
                for vibe in &catalog().vibes {
                    self.sidebar_list.append(&self.build_vibe_row(vibe));
                }
            }
            SidebarTab::Presets => {
                for preset in &catalog().patterns {
                    self.sidebar_list.append(&self.build_preset_row(preset));
                }
            }
            SidebarTab::Saved => {
                let saved = self.state.borrow().library.clone();
                match saved {
                    Err(err) => {
                        let failed = EmptyState::new(Some(omui::icons::name::WARNING), &err, None);
                        self.sidebar_list.append(&failed.widget);
                    }
                    Ok(saved) if saved.is_empty() => {
                        let empty = EmptyState::new(
                            Some(omui::icons::name::DOCUMENT),
                            &omui::tr("No saved patterns yet"),
                            Some(&omui::tr("Press Ctrl+S to save the current pattern.")),
                        );
                        self.sidebar_list.append(&empty.widget);
                    }
                    Ok(saved) => {
                        for item in &saved {
                            self.sidebar_list.append(&self.build_saved_row(item));
                        }
                    }
                }
            }
        }
    }

    fn build_vibe_row(self: &Rc<Self>, vibe: &VibeSuggestion) -> gtk::Button {
        let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).build();
        let top = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(6).build();
        let title = gtk::Label::builder()
            .label(&vibe.title)
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["preset-title"])
            .build();
        let tag = gtk::Label::builder().label(&vibe.tag).valign(gtk::Align::Center).css_classes(["genre-tag"]).build();
        top.append(&title);
        top.append(&tag);
        let sub = gtk::Label::builder()
            .label(&vibe.subtitle)
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["dim-label", "preset-meta"])
            .build();
        content.append(&top);
        content.append(&sub);

        let is_playing = {
            let st = self.state.borrow();
            st.playback.is_active() && st.current_vibe == vibe.title
        };
        let btn = gtk::Button::builder().child(&content).css_classes(["flat", "preset-row"]).build();
        omui::set_class(&btn, "playing", is_playing);
        btn.update_property(&[gtk::accessible::Property::Label(&vibe.title)]);

        let prompt = vibe.prompt.clone();
        let title_str = vibe.title.clone();
        let weak = Rc::downgrade(self);
        btn.connect_clicked(move |_| {
            if let Some(s) = weak.upgrade() {
                s.state.borrow_mut().current_vibe = title_str.clone();
                s.refresh_sidebar();
                s.submit_prompt(&prompt, false);
            }
        });
        btn
    }

    fn build_preset_row(self: &Rc<Self>, preset: &PresetPattern) -> gtk::Box {
        let outer = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(4).build();

        let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).build();
        let title = gtk::Label::builder()
            .label(&preset.title)
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["preset-title"])
            .build();
        let sub = gtk::Label::builder()
            .label(format!("{} · {}", preset.mood, omui::trf("{} BPM", &[&preset.bpm])))
            .xalign(0.0)
            .css_classes(["dim-label", "preset-meta", "numeric"])
            .build();
        content.append(&title);
        content.append(&sub);

        let is_playing = {
            let st = self.state.borrow();
            st.playback.is_active() && st.active_title == preset.title
        };
        let play_btn = gtk::Button::builder().child(&content).hexpand(true).css_classes(["flat", "preset-row"]).build();
        omui::set_class(&play_btn, "playing", is_playing);
        play_btn.update_property(&[gtk::accessible::Property::Label(&preset.title)]);

        let p_code = preset.code.clone();
        let p_title = preset.title.clone();
        let weak = Rc::downgrade(self);
        play_btn.connect_clicked(move |_| {
            if let Some(s) = weak.upgrade() {
                s.load_and_play_pattern(&p_title, &p_code, TransitionKind::Handoff);
                s.refresh_sidebar();
            }
        });

        let riff_btn = gtk::Button::builder().css_classes(["flat", "nudge-chip"]).valign(gtk::Align::Center).build();
        omui::i18n::bind_label(&riff_btn, "Riff");
        omui::i18n::bind_tooltip(&riff_btn, "Play this preset and evolve it continuously with AI");
        let r_code = preset.code.clone();
        let r_title = preset.title.clone();
        let r_bpm = preset.bpm;
        let weak = Rc::downgrade(self);
        riff_btn.connect_clicked(move |_| {
            if let Some(s) = weak.upgrade() {
                s.load_and_play_pattern(&r_title, &r_code, TransitionKind::Handoff);
                let prompt = format!(
                    "Riff continuously from the currently playing \"{r_title}\" ({r_bpm} BPM) pattern: smoothly evolve 1-2 layers with transition: \"blend\" and hold_bars: 24, keeping its tempo and sonic world while taking the groove on a live arc."
                );
                s.state.borrow_mut().current_vibe = r_title.clone();
                s.submit_prompt(&prompt, true);
            }
        });

        outer.append(&play_btn);
        outer.append(&riff_btn);
        outer
    }

    fn build_saved_row(self: &Rc<Self>, item: &SavedPattern) -> gtk::Box {
        let outer = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(4).build();
        let title = gtk::Label::builder()
            .label(&item.title)
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["preset-title"])
            .build();
        let load_btn = gtk::Button::builder().child(&title).hexpand(true).css_classes(["flat", "preset-row"]).build();
        load_btn.update_property(&[gtk::accessible::Property::Label(&item.title)]);

        let l_title = item.title.clone();
        let l_code = item.code.clone();
        let weak = Rc::downgrade(self);
        load_btn.connect_clicked(move |_| {
            if let Some(s) = weak.upgrade() {
                s.load_and_play_pattern(&l_title, &l_code, TransitionKind::Handoff);
            }
        });

        let del_btn = omui::icon_button(omui::icons::name::DELETE, "");
        omui::i18n::bind_tooltip(&del_btn, "Delete saved pattern");
        let del_id = item.id.clone();
        let weak = Rc::downgrade(self);
        del_btn.connect_clicked(move |_| {
            if let Some(s) = weak.upgrade() {
                s.delete_saved_pattern(&del_id);
            }
        });

        outer.append(&load_btn);
        outer.append(&del_btn);
        outer
    }

    fn refresh_model_async(self: &Rc<Self>) {
        let locator = self.locator.clone();
        let weak = Rc::downgrade(self);
        omui::background(
            move || (locator.discover(), discover_default_omarchy_agent()),
            move |res| {
                let Some(s) = weak.upgrade() else { return };
                let Ok((local_res, fallback_agent)) = res else { return };
                {
                    let mut st = s.state.borrow_mut();
                    st.default_agent = fallback_agent;
                    match local_res {
                        Ok(model) => {
                            st.model = Some(model);
                            st.model_error = None;
                        }
                        Err(err) => {
                            st.model = None;
                            st.model_error = Some(err);
                        }
                    }
                }
                s.update_model_badge();
            },
        );
    }

    fn set_dj_status(&self, text: &str) {
        self.dj_status_label.set_label(text);
        self.sync_dj_feed_visibility();
    }

    fn sync_dj_feed_visibility(&self) {
        let has_content = !self.dj_status_label.label().is_empty()
            || self.dj_spinner.is_visible()
            || self.next_change_btn.is_visible()
            || self.dj_tools_box.first_child().is_some();
        self.dj_feed_row.set_visible(has_content);
    }

    fn update_model_badge(&self) {
        let offline_msg = omui::tr("Offline — prompts play matching presets.");
        let (label, ok, idle_hint, clear_offline_hint) = {
            let st = self.state.borrow();
            let idle = !st.agent_running && st.external_sleep_control.is_none();
            match st.prefs.dj_backend {
                DjBackend::Auto => {
                    if let Some(model) = st.model.as_ref() {
                        (model.badge_label(), true, None, idle)
                    } else if let Some(agent) = st.default_agent.as_ref() {
                        (agent.badge_label(), true, None, idle)
                    } else {
                        (omui::tr("Offline · presets"), false, idle.then(|| offline_msg.clone()), false)
                    }
                }
                DjBackend::Local => {
                    if let Some(model) = st.model.as_ref() {
                        (model.badge_label(), true, None, idle)
                    } else {
                        (omui::tr("Local AI offline"), false, None, false)
                    }
                }
                DjBackend::Cloud => {
                    if let Some(agent) = st.default_agent.as_ref() {
                        (agent.badge_label(), true, None, idle)
                    } else {
                        (omui::tr("No cloud agent"), false, None, false)
                    }
                }
            }
        };
        self.model_button.set_label(&label);
        omui::set_class(&self.model_button, "ok", ok);
        omui::set_class(&self.model_button, "missing", !ok);
        if let Some(hint) = idle_hint {
            self.set_dj_status(&hint);
        } else if clear_offline_hint && self.dj_status_label.label().as_str() == offline_msg {
            self.set_dj_status("");
        }
    }

    fn set_dj_backend(&self, backend: DjBackend) {
        let changed = {
            let mut st = self.state.borrow_mut();
            if st.prefs.dj_backend == backend {
                false
            } else {
                st.prefs.dj_backend = backend;
                true
            }
        };
        if changed {
            self.save_prefs_async_now();
            self.cancel_agent();
            self.update_model_badge();
        }
    }

    fn on_engine_event(self: &Rc<Self>, ev: EngineEvent) {
        match ev {
            EngineEvent::Ready => {
                let prefs = self.state.borrow().prefs.clone();
                self.engine.set_master_gain(prefs.master_gain);
                self.engine.set_ambient(
                    prefs.ambient.rain,
                    prefs.ambient.brown,
                    prefs.ambient.pink,
                    prefs.ambient.white,
                );
                self.sync_telemetry_visibility(true);
            }
            EngineEvent::State { playback, active_code, error, cycle } => {
                let prev_active = {
                    let mut st = self.state.borrow_mut();
                    let was = st.playback.is_active();
                    st.playback = playback.clone();
                    st.active_code = active_code.clone();
                    was
                };
                if prev_active != playback.is_active() {
                    self.refresh_sidebar();
                }
                self.visualizer.set_state(playback.clone(), cycle);
                if !playback.is_active() {
                    self.editor.clear_playback_highlights();
                }
                if let Some(err) = error {
                    self.error_banner.set_title(&err);
                    self.error_banner.set_revealed(true);
                } else {
                    self.error_banner.set_revealed(false);
                }
                self.refresh_transport_buttons();
            }
            EngineEvent::Frame(frame) => {
                self.visualizer.push_frame(&frame);
                if !self.editor.ranges_equal(&frame.ranges) {
                    let show_hl = {
                        let st = self.state.borrow();
                        st.playback == PlaybackState::Playing && self.editor.text().trim() == st.active_code.trim()
                    };
                    if show_hl {
                        self.editor.set_playback_highlights(&frame.ranges);
                    }
                }
            }
            EngineEvent::Error(err) => {
                self.error_banner.set_title(&err);
                self.error_banner.set_revealed(true);
            }
        }
    }

    fn on_editor_changed(&self) {
        self.refresh_bpm_badge();
        self.refresh_transport_buttons();
    }

    fn refresh_bpm_badge(&self) {
        let code = self.editor.text();
        let bpm = extract_bpm(&code).unwrap_or(120);
        self.bpm_badge.set_label(&omui::trf("{} BPM", &[&bpm]));
    }

    fn refresh_transport_buttons(&self) {
        let st = self.state.borrow();
        let active = st.playback.is_active();
        let unapplied = st.playback == PlaybackState::Playing && self.editor.text().trim() != st.active_code.trim();
        let play_label = if unapplied {
            omui::tr("Apply")
        } else if st.playback == PlaybackState::Transitioning {
            omui::tr("Fading…")
        } else if st.playback == PlaybackState::Playing {
            omui::tr("Restart")
        } else {
            omui::tr("Play")
        };
        self.play_button.set_label(&play_label);
        self.stop_button.set_sensitive(active);
    }

    fn load_and_play_pattern(self: &Rc<Self>, title: &str, code: &str, style: TransitionKind) {
        self.title_entry.set_text(title);
        self.editor.set_text(code);
        {
            let mut st = self.state.borrow_mut();
            st.active_title = title.to_string();
            st.single_started_at = Some(Instant::now());
            st.single_evolve_triggered = false;
            record_section_started(&mut st, title, code, false);
        }
        self.refresh_bpm_badge();
        self.play_code_direct(code, style, None);
    }

    fn play_editor(self: &Rc<Self>) {
        let code = self.editor.text();
        if code.trim().is_empty() {
            self.shell.toast(&omui::tr("Write or select a Strudel pattern first."));
            return;
        }
        let title = self.title_entry.text().to_string();
        {
            let mut st = self.state.borrow_mut();
            st.single_started_at = Some(Instant::now());
            st.single_evolve_triggered = false;
            record_section_started(&mut st, &title, &code, true);
        }
        self.play_code_direct(&code, TransitionKind::Cut, None);
    }

    fn play_code_direct(self: &Rc<Self>, code: &str, style: TransitionKind, cycles: Option<u32>) {
        let weak = Rc::downgrade(self);
        self.engine.play(code, style, cycles, move |res| {
            let Some(s) = weak.upgrade() else { return };
            if let Err(err) = res {
                s.error_banner.set_title(&err);
                s.error_banner.set_revealed(true);
            }
        });
    }

    fn stop_playback(self: &Rc<Self>) {
        self.cancel_agent();
        let ext = {
            let mut st = self.state.borrow_mut();
            st.session_started_at = None;
            st.pattern_started_at = None;
            st.set_log.clear();
            st.recent_titles.clear();
            st.manual_edit_since_last_tool = false;
            st.single_started_at = None;
            st.single_evolve_triggered = false;
            st.external_sleep_control.take()
        };
        if let Some(ctrl) = ext {
            ctrl.abort();
        }
        self.next_change_btn.set_visible(false);
        self.sync_dj_feed_visibility();
        self.engine.stop();
        self.refresh_transport_buttons();
    }

    fn save_current_pattern(self: &Rc<Self>) {
        let title = self.title_entry.text().to_string();
        let code = self.editor.text();
        match self.store.save_pattern(&title, &code) {
            Ok(saved) => {
                self.state.borrow_mut().library = self.store.load_library();
                if self.state.borrow().sidebar_tab == SidebarTab::Saved {
                    self.refresh_sidebar();
                }
                self.shell.toast(&omui::trf("Saved \"{}\"", &[&saved.title]));
            }
            Err(err) => {
                self.shell.toast(&err);
            }
        }
    }

    fn delete_saved_pattern(self: &Rc<Self>, id: &str) {
        match self.store.delete_pattern(id) {
            Ok(Some(removed)) => {
                self.state.borrow_mut().library = self.store.load_library();
                self.refresh_sidebar();
                let title = removed.title.clone();
                let weak = Rc::downgrade(self);
                let toast = Toast::new(&omui::trf("Deleted \"{}\"", &[&title])).action(&omui::tr("Undo"), move || {
                    if let Some(s) = weak.upgrade() {
                        if let Err(err) = s.store.restore_pattern(removed.clone()) {
                            s.shell.toast(&err);
                        }
                        s.state.borrow_mut().library = s.store.load_library();
                        s.refresh_sidebar();
                    }
                });
                self.shell.add_toast(toast);
            }
            Ok(None) => {}
            Err(err) => self.shell.toast(&err),
        }
    }

    fn export_current_pattern(self: &Rc<Self>) {
        let code = self.editor.text();
        if code.trim().is_empty() {
            self.shell.toast(&omui::tr("Nothing to export."));
            return;
        }
        let title = self.title_entry.text().to_string();
        let mut opts = PickOptions::new(&omui::tr("Export Strudel Pattern"));
        opts.name = Some(pattern_filename(&title));
        opts.filters = vec![FileFilter::new(&omui::tr("Strudel patterns"), &["*.strudel", "*.js"])];
        let weak = Rc::downgrade(self);
        self.picker.save(
            opts,
            Box::new(move |picked| {
                let Some(s) = weak.upgrade() else { return };
                match picked {
                    Ok(paths) => {
                        if let Some(path) = paths.first() {
                            match atomic_write(path, code.as_bytes()) {
                                Ok(()) => {
                                    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("pattern.strudel");
                                    s.shell.toast(&omui::trf("Exported {}", &[&name]));
                                }
                                Err(err) => s.shell.toast(&err),
                            }
                        }
                    }
                    Err(PickError::Cancelled) => {}
                    Err(err) => s.shell.toast(&err.to_string()),
                }
            }),
        );
    }

    // ── Continuous Auto-Evolve ───────────────────────────────────────────────

    fn tick_set_scheduler(self: &Rc<Self>) {
        let should_evolve = {
            let st = self.state.borrow();
            if st.playback != PlaybackState::Playing {
                return;
            }
            let has_ai = has_selected_ai(&st);
            st.prefs.auto_evolve
                && !st.single_evolve_triggered
                && !st.agent_running
                && st.external_sleep_control.is_none()
                && has_ai
                && st.single_started_at.is_some_and(|t| t.elapsed().as_secs() >= SINGLE_TRACK_EVOLVE_SECS)
        };

        if should_evolve {
            self.state.borrow_mut().single_evolve_triggered = true;
            self.trigger_evolution_now();
        }
    }

    fn trigger_evolution_now(self: &Rc<Self>) {
        if self.wake_dj_now() {
            return;
        }
        let (title, vibe, bpm, has_ai) = {
            let st = self.state.borrow();
            let bpm = extract_bpm(&st.active_code).or_else(|| extract_bpm(&self.editor.text())).unwrap_or(126);
            (st.active_title.clone(), st.current_vibe.clone(), bpm, has_selected_ai(&st))
        };
        if !has_ai {
            let query = if vibe.trim().is_empty() { title } else { vibe };
            self.play_offline_fallback(&query, true);
            return;
        }
        let vibe_hint = if vibe.trim().is_empty() { String::new() } else { format!(" (vibe: {vibe})") };
        let prompt = format!(
            "Auto-Evolve: we have been playing \"{title}\" at {bpm} BPM{vibe_hint}. Smoothly evolve 1-2 layers with transition: \"blend\" and hold_bars: 24 at {bpm} BPM to keep the live DJ session moving."
        );
        self.submit_prompt(&prompt, true);
    }

    fn wake_dj_now(&self) -> bool {
        let (local_ctrl, ext_ctrl) = {
            let st = self.state.borrow();
            (st.agent_control.clone(), st.external_sleep_control.clone())
        };
        if let Some(ctrl) = local_ctrl
            && ctrl.is_sleeping()
        {
            ctrl.wake(WakeReason::UserNext);
            self.next_change_btn.set_visible(false);
            self.set_dj_status(&omui::tr("Transitioning to next variation…"));
            return true;
        }
        if let Some(ext) = ext_ctrl
            && ext.is_sleeping()
        {
            ext.wake(WakeReason::UserNext);
            self.next_change_btn.set_visible(false);
            self.set_dj_status(&omui::tr("Transitioning to next variation…"));
            return true;
        }
        false
    }

    // ── Local AI Agent Integration & Lastbook-Style Offline Fallback ─────────

    fn on_send_or_cancel(self: &Rc<Self>, from_enter: bool) {
        let text = self.prompt_entry.text().trim().to_string();
        let (running, local_sleeping) = {
            let st = self.state.borrow();
            (st.agent_running, st.agent_control.as_ref().is_some_and(|c| c.is_sleeping()))
        };
        if running && !from_enter && (text.is_empty() || !local_sleeping) {
            self.cancel_agent();
            self.set_dj_status(&omui::tr("Cancelled."));
            return;
        }
        if text.is_empty() {
            return;
        }
        self.prompt_entry.set_text("");
        self.state.borrow_mut().current_vibe = text.clone();
        self.submit_prompt(&text, false);
    }

    fn cancel_agent(&self) {
        self.cancel_sse_status_timer();
        let old_control = {
            let mut st = self.state.borrow_mut();
            st.agent_generation = st.agent_generation.wrapping_add(1);
            st.agent_running = false;
            st.agent_control.take()
        };
        if let Some(ctrl) = old_control {
            ctrl.abort();
        }
        self.next_change_btn.set_visible(false);
        self.dj_spinner.set_visible(false);
        self.dj_spinner.stop();
        self.send_button.set_label(&omui::tr("Compose"));
        self.sync_dj_feed_visibility();
    }

    fn play_offline_fallback(self: &Rc<Self>, prompt: &str, prefer_different: bool) {
        let (prev_title, prev_bpm, playing) = {
            let st = self.state.borrow();
            let bpm = extract_bpm(&st.active_code).or_else(|| extract_bpm(&self.editor.text()));
            (st.active_title.clone(), bpm, st.playback == PlaybackState::Playing)
        };
        let exclude = if prefer_different || playing { Some(prev_title.as_str()) } else { None };
        let matched = match_offline_preset(prompt, exclude);
        let style = if !playing {
            TransitionKind::Cut
        } else if prev_bpm.is_some_and(|b| b.abs_diff(matched.bpm) <= 4) {
            TransitionKind::Blend
        } else {
            TransitionKind::Handoff
        };
        self.load_and_play_pattern(&matched.title, &matched.code, style);
        self.set_dj_status(&omui::trf("Offline — playing preset \"{}\" ({} BPM).", &[&matched.title, &matched.bpm]));
    }

    fn submit_prompt(self: &Rc<Self>, prompt: &str, quiet_auto: bool) {
        if !quiet_auto && is_stop_command(prompt) {
            self.stop_playback();
            self.set_dj_status(&omui::tr("Stopped."));
            return;
        }

        // If a live DJ (local or external/default Omarchy agent) is sleeping, wake and steer it immediately!
        let (local_ctrl, ext_ctrl, backend, known_offline) = {
            let st = self.state.borrow();
            let offline = match st.prefs.dj_backend {
                DjBackend::Auto => st.model.is_none() && st.default_agent.is_none() && st.model_error.is_some(),
                DjBackend::Local => st.model.is_none() && st.model_error.is_some(),
                DjBackend::Cloud => false,
            };
            (st.agent_control.clone(), st.external_sleep_control.clone(), st.prefs.dj_backend, offline)
        };
        if let Some(ctrl) = local_ctrl
            && ctrl.is_sleeping()
        {
            ctrl.steer(prompt);
            self.next_change_btn.set_visible(false);
            self.dj_spinner.set_visible(true);
            self.dj_spinner.start();
            self.set_dj_status(&omui::tr("Steering live DJ…"));
            return;
        }
        if let Some(ext) = ext_ctrl
            && ext.is_sleeping()
        {
            ext.steer(prompt);
            self.next_change_btn.set_visible(false);
            self.set_dj_status(&omui::tr("Steering live DJ…"));
            return;
        }
        if known_offline {
            if !quiet_auto {
                self.play_offline_fallback(prompt, false);
            }
            return;
        }

        // Cancel any previous in-flight generation so the newest user request wins immediately.
        self.cancel_agent();

        let control = SessionControl::new();
        let studio_snapshot = self.state_json_for_agent(false);
        let (history, prior_session_id, my_gen) = {
            let mut st = self.state.borrow_mut();
            st.agent_generation = st.agent_generation.wrapping_add(1);
            let generation = st.agent_generation;
            st.agent_running = true;
            st.agent_control = Some(control.clone());
            (st.agent_history.clone(), st.default_agent_session_id.clone(), generation)
        };

        omui::clear(&self.dj_tools_box);
        self.next_change_btn.set_visible(false);
        self.dj_spinner.set_visible(true);
        self.dj_spinner.start();
        self.send_button.set_label(&omui::tr("Cancel"));
        self.set_dj_status(&if quiet_auto {
            omui::tr("Auto-evolving next sections…")
        } else {
            omui::tr("Composing with AI DJ…")
        });

        let locator = self.locator.clone();
        let prompt_owned = prompt.to_string();
        let prompt_for_fallback = prompt.to_string();
        let executor = StudioExecutor { studio_ptr: Rc::as_ptr(self) as usize };
        let algorave_bin = std::env::current_exe().unwrap_or_else(|_| std::path::PathBuf::from("algorave"));
        let sock_path = socket_path();
        let (raw_tx, rx) = mpsc::channel::<(AgentEvent, Option<String>)>();
        let stream_id = NEXT_AGENT_STREAM_ID.fetch_add(1, Ordering::Relaxed);
        let scheduled = Arc::new(Mutex::new(false));
        let scheduled_drain = Arc::clone(&scheduled);
        let tx = MainEventSender { id: stream_id, tx: Some(raw_tx), scheduled };

        let held = omui::hold();
        let weak = Rc::downgrade(self);
        let status_coalescer =
            Rc::new(RefCell::new(SseStatusCoalescer::new(Duration::from_millis(SSE_STATUS_COALESCE_MS))));
        let mut shown_thinking = false;
        AGENT_STREAMS.with(|map| {
            map.borrow_mut().insert(
                stream_id,
                Box::new(move || {
                    let _keep_held = &held;
                    {
                        let mut flag = scheduled_drain.lock().unwrap_or_else(|e| e.into_inner());
                        *flag = false;
                    }
                    loop {
                        let (ev, new_session_id) = match rx.try_recv() {
                            Ok(pair) => pair,
                            Err(mpsc::TryRecvError::Empty) => return true,
                            Err(mpsc::TryRecvError::Disconnected) => return false,
                        };
                        let Some(s) = weak.upgrade() else { return false };
                        if s.state.borrow().agent_generation != my_gen {
                            return false;
                        }
                        if let Some(sid) = new_session_id {
                            s.state.borrow_mut().default_agent_session_id = Some(sid);
                        }
                        match ev {
                            AgentEvent::Status(msg) => {
                                s.cancel_sse_status_timer();
                                status_coalescer.borrow_mut().clear_dirty();
                                s.set_dj_status(&msg);
                            }
                            AgentEvent::ThinkingDelta(delta) => {
                                if status_coalescer.borrow().is_empty() && !shown_thinking && !delta.trim().is_empty() {
                                    shown_thinking = true;
                                    s.set_dj_status(&omui::tr("Thinking…"));
                                }
                            }
                            AgentEvent::TextDelta(delta) => {
                                let now = Instant::now();
                                let action = status_coalescer.borrow_mut().push_delta(&delta, now);
                                match action {
                                    CoalesceAction::Noop => {}
                                    CoalesceAction::FlushNow(text) => {
                                        s.cancel_sse_status_timer();
                                        s.set_dj_status(&text);
                                    }
                                    CoalesceAction::Schedule(delay) => {
                                        if s.sse_status_timer.borrow().is_none() {
                                            let weak_timer = weak.clone();
                                            let coalescer_timer = status_coalescer.clone();
                                            let id = glib::timeout_add_local_once(delay, move || {
                                                let Some(s) = weak_timer.upgrade() else { return };
                                                s.sse_status_timer.borrow_mut().take();
                                                if s.state.borrow().agent_generation != my_gen {
                                                    return;
                                                }
                                                if let Some(text) =
                                                    coalescer_timer.borrow_mut().take_dirty(Instant::now())
                                                {
                                                    s.set_dj_status(&text);
                                                }
                                            });
                                            *s.sse_status_timer.borrow_mut() = Some(id);
                                        }
                                    }
                                }
                            }
                            AgentEvent::ToolStart { summary } => {
                                while count_children(&s.dj_tools_box) >= 2 {
                                    if let Some(first) = s.dj_tools_box.first_child() {
                                        s.dj_tools_box.remove(&first);
                                    } else {
                                        break;
                                    }
                                }
                                let pill = gtk::Label::builder()
                                    .label(&summary)
                                    .css_classes(["tool-pill", "monospace"])
                                    .build();
                                s.dj_tools_box.append(&pill);
                                s.sync_dj_feed_visibility();
                            }
                            AgentEvent::ToolEnd { ok, summary } => {
                                if let Some(last) = s.dj_tools_box.last_child() {
                                    omui::set_class(&last, "ok", ok);
                                    omui::set_class(&last, "err", !ok);
                                    if let Some(lbl) = last.downcast_ref::<gtk::Label>() {
                                        lbl.set_tooltip_text(Some(&summary));
                                    }
                                }
                            }
                            AgentEvent::SleepTick { remaining_secs, bars, note } => {
                                s.cancel_sse_status_timer();
                                status_coalescer.borrow_mut().reset();
                                shown_thinking = false;
                                s.dj_spinner.stop();
                                s.dj_spinner.set_visible(false);
                                s.next_change_btn.set_visible(true);
                                s.set_dj_status(&format_sleep_status("Live DJ", remaining_secs, bars, &note));
                            }
                            AgentEvent::SleepDone => {
                                s.cancel_sse_status_timer();
                                status_coalescer.borrow_mut().reset();
                                shown_thinking = false;
                                s.next_change_btn.set_visible(false);
                                s.dj_spinner.set_visible(true);
                                s.dj_spinner.start();
                                s.set_dj_status(&omui::tr("Planning next transition…"));
                            }
                            AgentEvent::HistoryUpdate(history) => {
                                s.state.borrow_mut().agent_history = history;
                            }
                            AgentEvent::ModelUnavailable(reason) => {
                                s.cancel_sse_status_timer();
                                {
                                    let mut st = s.state.borrow_mut();
                                    st.agent_running = false;
                                    st.agent_control = None;
                                    if st.prefs.dj_backend != DjBackend::Cloud {
                                        st.model = None;
                                        st.model_error = Some(reason);
                                    } else {
                                        st.default_agent = None;
                                    }
                                }
                                s.next_change_btn.set_visible(false);
                                s.dj_spinner.set_visible(false);
                                s.dj_spinner.stop();
                                s.send_button.set_label(&omui::tr("Compose"));
                                s.update_model_badge();
                                if !quiet_auto {
                                    s.play_offline_fallback(&prompt_for_fallback, false);
                                }
                                s.sync_dj_feed_visibility();
                                return false;
                            }
                            AgentEvent::Done { reply, model, history } => {
                                s.cancel_sse_status_timer();
                                {
                                    let mut st = s.state.borrow_mut();
                                    st.agent_running = false;
                                    st.agent_control = None;
                                    st.agent_history = history;
                                }
                                s.next_change_btn.set_visible(false);
                                s.dj_spinner.set_visible(false);
                                s.dj_spinner.stop();
                                s.send_button.set_label(&omui::tr("Compose"));
                                let text = if reply.trim().is_empty() {
                                    omui::trf("Set updated by {}", &[&model])
                                } else {
                                    reply.replace('\n', " ")
                                };
                                s.set_dj_status(&text);
                                s.refresh_model_async();
                                return false;
                            }
                            AgentEvent::Aborted => {
                                s.cancel_sse_status_timer();
                                {
                                    let mut st = s.state.borrow_mut();
                                    st.agent_running = false;
                                    st.agent_control = None;
                                }
                                s.next_change_btn.set_visible(false);
                                s.dj_spinner.set_visible(false);
                                s.dj_spinner.stop();
                                s.send_button.set_label(&omui::tr("Compose"));
                                s.set_dj_status(&omui::tr("Cancelled."));
                                return false;
                            }
                            AgentEvent::Error(err) => {
                                s.cancel_sse_status_timer();
                                {
                                    let mut st = s.state.borrow_mut();
                                    st.agent_running = false;
                                    st.agent_control = None;
                                }
                                s.next_change_btn.set_visible(false);
                                s.dj_spinner.set_visible(false);
                                s.dj_spinner.stop();
                                s.send_button.set_label(&omui::tr("Compose"));
                                s.set_dj_status(&err);
                                if !quiet_auto {
                                    s.error_banner.set_title(&err);
                                    s.error_banner.set_revealed(true);
                                }
                                s.refresh_model_async();
                                return false;
                            }
                        }
                    }
                }),
            );
        });

        std::thread::spawn(move || {
            let try_cloud_reason = if backend == DjBackend::Cloud {
                Some("No default Omarchy cloud agent configured.".to_string())
            } else {
                let mut local_unavailable: Option<String> = None;
                run_turn(&locator, history.clone(), &prompt_owned, &executor, &control, &mut |ev| {
                    if let AgentEvent::ModelUnavailable(reason) = ev {
                        local_unavailable = Some(reason);
                    } else {
                        tx.send((ev, None));
                    }
                });
                match local_unavailable {
                    Some(reason) if backend == DjBackend::Local => {
                        tx.send((AgentEvent::ModelUnavailable(reason), None));
                        return;
                    }
                    other => other,
                }
            };

            if let Some(reason) = try_cloud_reason {
                if control.is_aborted() {
                    tx.send((AgentEvent::Aborted, None));
                    return;
                }
                if let Some(fallback) = discover_default_omarchy_agent() {
                    let display = fallback.display_name().to_string();
                    match run_omarchy_agent_turn(
                        &fallback,
                        &prompt_owned,
                        &studio_snapshot,
                        &algorave_bin,
                        &sock_path,
                        prior_session_id.as_deref(),
                        &control,
                        &mut |ev| {
                            tx.send((ev, None));
                        },
                    ) {
                        Ok(res) => {
                            tx.send((AgentEvent::Done { reply: res.reply, model: display, history }, res.session_id));
                        }
                        Err(err) if err == "aborted" || control.is_aborted() => {
                            tx.send((AgentEvent::Aborted, None));
                        }
                        Err(err) => {
                            tx.send((AgentEvent::Error(err), None));
                        }
                    }
                } else {
                    tx.send((AgentEvent::ModelUnavailable(reason), None));
                }
            }
        });
    }

    fn state_json_for_agent(&self, clear_manual_edit: bool) -> Value {
        let mut st = self.state.borrow_mut();
        let editor_code = self.editor.text();
        let code_ref = if st.active_code.is_empty() { &editor_code } else { &st.active_code };
        let bpm = extract_bpm(code_ref).or_else(|| extract_bpm(&editor_code));
        let beats_per_bar = extract_beats_per_bar(code_ref);
        let bpm_f = bpm.unwrap_or(120) as f64;
        let bar_secs = (60.0 / bpm_f) * beats_per_bar as f64;
        let now = Instant::now();
        let session_elapsed_s = st.session_started_at.map(|t| now.saturating_duration_since(t).as_secs()).unwrap_or(0);
        let pat_elapsed_f =
            st.pattern_started_at.map(|t| now.saturating_duration_since(t).as_secs_f64()).unwrap_or(0.0);
        let pat_bars = ((pat_elapsed_f / bar_secs) * 10.0).round() / 10.0;
        let (local_time, time_of_day) = local_clock_info();
        let set_log_json = serialize_set_log(&st.set_log, now);

        let manual_edit = st.manual_edit_since_last_tool;
        if clear_manual_edit {
            st.manual_edit_since_last_tool = false;
        }
        let recent_titles_json = serialize_recent_titles(&st.recent_titles);

        json!({
            "playbackState": st.playback.as_str(),
            "title": st.active_title,
            "bpm": bpm,
            "activeCode": if st.active_code.is_empty() { editor_code } else { st.active_code.clone() },
            "vibe": st.current_vibe,
            "autoEvolve": st.prefs.auto_evolve,
            "djBackend": st.prefs.dj_backend.as_str(),
            "manualEditSinceLastTool": manual_edit,
            "clock": {
                "localTime": local_time,
                "timeOfDay": time_of_day,
                "beatsPerBar": beats_per_bar,
                "barDurationSeconds": (bar_secs * 100.0).round() / 100.0,
                "sessionElapsedSeconds": session_elapsed_s,
                "currentPatternElapsedSeconds": pat_elapsed_f.round() as u64,
                "currentPatternBars": pat_bars,
                "transitionsPlayed": st.set_log.len(),
                "setLogTotal": st.set_log.len(),
                "setLog": set_log_json,
            },
            "recentTitles": recent_titles_json,
        })
    }

    fn agent_play_pattern(
        self: &Rc<Self>,
        code: String,
        title: Option<String>,
        transition: TransitionKind,
        cycles: Option<u32>,
        tx: mpsc::SyncSender<Result<(String, Value), String>>,
    ) {
        let weak = Rc::downgrade(self);
        self.engine.validate_and_play(&code, transition, cycles, move |res| {
            let Some(s) = weak.upgrade() else {
                let _ = tx.send(Err("Window closed.".to_string()));
                return;
            };
            match res {
                Err(err) => {
                    let _ = tx.send(Err(format!("Playback failed: {err}")));
                }
                Ok(ValidateAndPlayOutcome::Rejected(problems)) => {
                    let msg = format!("Pattern rejected — fix these and call play again:\n- {}", problems.join("\n- "));
                    let _ = tx.send(Err(msg));
                }
                Ok(ValidateAndPlayOutcome::Played(conf)) => {
                    let final_title = title.unwrap_or_else(|| s.title_entry.text().to_string());
                    s.title_entry.set_text(&final_title);
                    s.editor.set_text(&conf.active_code);
                    {
                        let mut st = s.state.borrow_mut();
                        st.playback = conf.playback.clone();
                        st.active_code = conf.active_code.clone();
                        st.active_title = final_title.clone();
                        st.single_started_at = Some(Instant::now());
                        st.single_evolve_triggered = false;
                        record_section_started(&mut st, &final_title, &conf.active_code, false);
                    }
                    s.refresh_bpm_badge();
                    s.refresh_transport_buttons();
                    let state = s.state_json_for_agent(false);
                    let _ = tx.send(Ok((format!("Playing \"{final_title}\"."), state)));
                }
            }
        });
    }

    // ── Dialogs ──────────────────────────────────────────────────────────────

    fn show_model_dialog(self: &Rc<Self>) {
        let (selected, local_line, cloud_line) = {
            let st = self.state.borrow();
            let local_line = match st.model.as_ref() {
                Some(m) => omui::trf("Local: {} ({} tokens)", &[&m.display_name, &m.context]),
                None => omui::tr("Local: not running (omarchy models use)"),
            };
            let cloud_line = match st.default_agent.as_ref() {
                Some(a) => omui::trf("Cloud: {}", &[&a.display_name()]),
                None => omui::tr("Cloud: not configured (omarchy default agent)"),
            };
            (st.prefs.dj_backend, local_line, cloud_line)
        };

        let container = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).build();
        let switcher = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(2)
            .homogeneous(true)
            .css_classes(["sidebar-tabs"])
            .build();

        let auto_btn = gtk::Button::builder().label(omui::tr("Auto")).css_classes(["flat"]).build();
        let local_btn = gtk::Button::builder().label(omui::tr("Local AI")).css_classes(["flat"]).build();
        let cloud_btn = gtk::Button::builder().label(omui::tr("Cloud agent")).css_classes(["flat"]).build();
        switcher.append(&auto_btn);
        switcher.append(&local_btn);
        switcher.append(&cloud_btn);

        let sync_tabs = |active: DjBackend, a: &gtk::Button, l: &gtk::Button, c: &gtk::Button| {
            omui::set_class(a, "active-tab", active == DjBackend::Auto);
            omui::set_class(l, "active-tab", active == DjBackend::Local);
            omui::set_class(c, "active-tab", active == DjBackend::Cloud);
        };
        sync_tabs(selected, &auto_btn, &local_btn, &cloud_btn);

        for (btn, target) in
            [(&auto_btn, DjBackend::Auto), (&local_btn, DjBackend::Local), (&cloud_btn, DjBackend::Cloud)]
        {
            let weak = Rc::downgrade(self);
            let (a, l, c) = (auto_btn.clone(), local_btn.clone(), cloud_btn.clone());
            btn.connect_clicked(move |_| {
                if let Some(s) = weak.upgrade() {
                    s.set_dj_backend(target);
                    omui::set_class(&a, "active-tab", target == DjBackend::Auto);
                    omui::set_class(&l, "active-tab", target == DjBackend::Local);
                    omui::set_class(&c, "active-tab", target == DjBackend::Cloud);
                }
            });
        }

        let local_lbl = gtk::Label::builder().label(&local_line).xalign(0.0).wrap(true).css_classes(["dim"]).build();
        let cloud_lbl = gtk::Label::builder().label(&cloud_line).xalign(0.0).wrap(true).css_classes(["dim"]).build();

        container.append(&switcher);
        container.append(&local_lbl);
        container.append(&cloud_lbl);

        let dialog = Dialog::new(Some(&omui::tr("AI DJ Engine")), None);
        dialog.set_extra_child(Some(&container.upcast::<gtk::Widget>()));
        dialog.add_response("refresh", &omui::tr("Refresh"));
        dialog.add_response("close", &omui::tr("Close"));
        dialog.set_default_response("close");
        dialog.set_close_response("close");
        let weak = Rc::downgrade(self);
        dialog.connect_response(move |_, resp| {
            if resp == "refresh"
                && let Some(s) = weak.upgrade()
            {
                s.refresh_model_async();
            }
        });
        dialog.present(&self.window);
    }

    fn show_skills_dialog(self: &Rc<Self>) {
        let dialog = Dialog::new(Some(&omui::tr("Built-In Strudel Skills")), None);
        dialog.set_content_size(760, 560);

        let container = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).build();
        let stack = gtk::Stack::builder().vexpand(true).hexpand(true).build();

        for skill in SKILLS {
            let tv = gtk::TextView::builder()
                .editable(false)
                .cursor_visible(false)
                .monospace(true)
                .wrap_mode(gtk::WrapMode::WordChar)
                .css_classes(["skill-viewer", "monospace"])
                .build();
            tv.buffer().set_text(skill.body);
            let scroll = gtk::ScrolledWindow::builder()
                .vexpand(true)
                .hexpand(true)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .vscrollbar_policy(gtk::PolicyType::Automatic)
                .child(&tv)
                .build();
            let short_tab = match skill.topic {
                "vocabulary" => omui::tr("Vocabulary"),
                "composition" => omui::tr("Composition"),
                "genres" => omui::tr("Genres"),
                "transitions" => omui::tr("Transitions"),
                other => other.to_string(),
            };
            stack.add_titled(&scroll, Some(skill.topic), &short_tab);
        }

        let tabs = omui::tabs(&stack);
        container.append(&tabs);
        container.append(&stack);
        dialog.set_extra_child(Some(&container.upcast::<gtk::Widget>()));
        dialog.add_response("close", &omui::tr("Close"));
        dialog.set_close_response("close");
        dialog.present(&self.window);
    }
}

fn start_control_server(studio_key: usize) -> Result<ControlServer, String> {
    ControlServer::start(socket_path(), Arc::new(move |req| handle_control_request(studio_key, req)))
}

fn handle_control_request(studio_key: usize, req: Value) -> Result<Value, String> {
    let cmd = req.get("cmd").and_then(Value::as_str).unwrap_or("");
    match cmd {
        "state" => with_studio_on_main(studio_key, |studio, tx| {
            let _ = tx.send(Ok(studio.state_json_for_agent(true)));
        }),
        "validate" => {
            let code = req
                .get("code")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "validate requires non-empty `code`".to_string())?
                .to_string();
            with_studio_on_main(studio_key, move |studio, tx| {
                studio.engine.validate(&code, move |res| match res {
                    Ok(problems) => {
                        let _ = tx.send(Ok(json!({ "valid": problems.is_empty(), "problems": problems })));
                    }
                    Err(e) => {
                        let _ = tx.send(Err(e));
                    }
                });
            })
        }
        "play" => {
            let code = req
                .get("code")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "play requires non-empty `code`".to_string())?
                .to_string();
            let title =
                req.get("title").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
            let transition = TransitionKind::parse(req.get("transition").and_then(Value::as_str));
            let cycles = parse_optional_positive_u32(&req, "cycles")?;
            let (msg, state) = with_studio_on_main(studio_key, move |studio, tx| {
                studio.agent_play_pattern(code, title, transition, cycles, tx);
            })?;
            Ok(json!({ "message": msg, "state": state }))
        }
        "sleep" => {
            let pre_state = with_studio_on_main(studio_key, |studio, tx| {
                let _ = tx.send(Ok(studio.state_json_for_agent(false)));
            })?;
            if pre_state.get("playbackState").and_then(Value::as_str) == Some("stopped") {
                return Err(
                    "Nothing is playing right now. Try: algorave play --title \"Opening\" --transition cut 'stack(s(\"bd*4\")).cpm(128/4)'".to_string()
                );
            }
            let req_bars = parse_optional_positive_u32(&req, "bars")?;
            let req_secs = parse_optional_positive_seconds(&req, "seconds")?;
            let note = req.get("note").and_then(Value::as_str).map(str::trim).unwrap_or("").to_string();
            let (target_secs, resolved_bars) = resolve_sleep_duration(req_bars, req_secs, &pre_state);

            let ctrl = SessionControl::new();
            let ctrl_reg = ctrl.clone();
            let _ = with_studio_on_main(studio_key, move |studio, tx| {
                let prev = studio.state.borrow_mut().external_sleep_control.replace(ctrl_reg);
                if let Some(old) = prev {
                    old.abort();
                }
                studio.next_change_btn.set_visible(true);
                studio.sync_dj_feed_visibility();
                let _ = tx.send(Ok(()));
            });

            let note_tick = note.clone();
            let ctrl_tick = ctrl.clone();
            let (slept_secs, wake) = ctrl.wait_for(target_secs, |rem| {
                let status_text = format_sleep_status("External DJ", rem, resolved_bars, &note_tick);
                let expected = ctrl_tick.clone();
                glib::MainContext::default().invoke_with_priority(glib::Priority::DEFAULT, move || {
                    if let Some(s) = LIVE_STUDIOS.with(|m| m.borrow().get(&studio_key).and_then(Weak::upgrade))
                        && s.state
                            .borrow()
                            .external_sleep_control
                            .as_ref()
                            .is_some_and(|cur| Arc::ptr_eq(cur, &expected))
                    {
                        s.next_change_btn.set_visible(true);
                        s.set_dj_status(&status_text);
                    }
                });
            });

            let post_state = with_studio_on_main(studio_key, |studio, tx| {
                studio.state.borrow_mut().external_sleep_control = None;
                studio.next_change_btn.set_visible(false);
                studio.sync_dj_feed_visibility();
                let _ = tx.send(Ok(studio.state_json_for_agent(true)));
            })
            .unwrap_or(pre_state);

            let mut payload = json!({
                "sleptSeconds": (slept_secs * 10.0).round() / 10.0,
                "requestedSeconds": (target_secs * 10.0).round() / 10.0,
                "bars": resolved_bars,
                "wokenBy": wake.as_str(),
                "state": post_state,
            });
            if let WakeReason::UserSteer(msg) = wake {
                payload["userMessage"] = json!(msg);
            }
            Ok(payload)
        }
        "stop" => with_studio_on_main(studio_key, |studio, tx| {
            studio.stop_playback();
            let _ = tx.send(Ok(json!({ "message": "Stopped playback." })));
        }),
        other => Err(format!("unknown control command \"{other}\"")),
    }
}

fn format_sleep_status(who: &str, remaining_secs: u64, bars: Option<u32>, note: &str) -> String {
    let time_part = if remaining_secs >= 60 {
        format!("{}:{:02}", remaining_secs / 60, remaining_secs % 60)
    } else {
        format!("{remaining_secs}s")
    };
    let mut s = match bars {
        Some(b) => format!("{who} · {time_part} left ({b} bars)"),
        None => format!("{who} · {time_part} left"),
    };
    if !note.trim().is_empty() {
        s.push_str(" — ");
        s.push_str(note.trim());
    }
    s
}

fn record_section_started(st: &mut StudioState, title: &str, code: &str, manual_edit: bool) {
    let now = Instant::now();
    if st.session_started_at.is_none() {
        st.session_started_at = Some(now);
    }
    st.pattern_started_at = Some(now);
    if let Some(last) = st.set_log.last_mut()
        && last.ended_at.is_none()
    {
        last.ended_at = Some(now);
    }
    let clean_title = if title.trim().is_empty() { "Untitled" } else { title.trim() };
    let bpm = extract_bpm(code).unwrap_or(120);
    st.set_log.push(PlayedSectionRecord { title: clean_title.to_string(), bpm, started_at: now, ended_at: None });
    st.manual_edit_since_last_tool = manual_edit;
    push_recent_title(&mut st.recent_titles, clean_title);
}

fn serialize_set_log(set_log: &[PlayedSectionRecord], now: Instant) -> Vec<Value> {
    let start = set_log.len().saturating_sub(AGENT_SET_LOG_TAIL);
    set_log[start..]
        .iter()
        .map(|r| {
            let played_s = r.ended_at.unwrap_or(now).saturating_duration_since(r.started_at).as_secs();
            let mut item = json!({
                "title": r.title,
                "bpm": r.bpm,
                "playedSeconds": played_s,
            });
            if r.ended_at.is_none() {
                item["active"] = json!(true);
            }
            item
        })
        .collect()
}

fn serialize_recent_titles(recent_titles: &[String]) -> &[String] {
    let start = recent_titles.len().saturating_sub(AGENT_SET_LOG_TAIL);
    &recent_titles[start..]
}

#[derive(Debug, PartialEq, Eq)]
enum CoalesceAction {
    Noop,
    FlushNow(String),
    Schedule(Duration),
}

/// Coalesces rapid SSE token deltas so `dj_status_label` relayouts at most once per `interval`.
struct SseStatusCoalescer {
    interval: Duration,
    text: String,
    dirty: bool,
    last_flush: Option<Instant>,
}

impl SseStatusCoalescer {
    fn new(interval: Duration) -> Self {
        Self { interval, text: String::new(), dirty: false, last_flush: None }
    }

    fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    fn clear_dirty(&mut self) {
        self.dirty = false;
    }

    fn reset(&mut self) {
        self.text.clear();
        self.dirty = false;
        self.last_flush = None;
    }

    fn push_delta(&mut self, delta: &str, now: Instant) -> CoalesceAction {
        for ch in delta.chars() {
            if ch == '\n' || ch == '\r' {
                if !self.text.is_empty() && !self.text.ends_with(' ') {
                    self.text.push(' ');
                }
            } else if self.text.is_empty() && ch.is_whitespace() {
                continue;
            } else {
                self.text.push(ch);
            }
        }
        let trimmed = self.text.trim_end();
        if trimmed.is_empty() {
            return CoalesceAction::Noop;
        }
        if let Some(last) = self.last_flush {
            let elapsed = now.saturating_duration_since(last);
            if elapsed < self.interval {
                self.dirty = true;
                return CoalesceAction::Schedule(self.interval - elapsed);
            }
        }
        self.dirty = false;
        self.last_flush = Some(now);
        CoalesceAction::FlushNow(trimmed.to_string())
    }

    fn take_dirty(&mut self, now: Instant) -> Option<String> {
        if !self.dirty {
            return None;
        }
        self.dirty = false;
        let trimmed = self.text.trim_end();
        if trimmed.is_empty() {
            return None;
        }
        self.last_flush = Some(now);
        Some(trimmed.to_string())
    }
}

fn parse_optional_positive_u32(req: &Value, field: &str) -> Result<Option<u32>, String> {
    match req.get(field).filter(|v| !v.is_null()) {
        None => Ok(None),
        Some(v) => v
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .filter(|&n| n >= 1)
            .map(Some)
            .ok_or_else(|| format!("{field} must be a positive integer (>= 1)")),
    }
}

fn parse_optional_positive_seconds(req: &Value, field: &str) -> Result<Option<f64>, String> {
    match req.get(field).filter(|v| !v.is_null()) {
        None => Ok(None),
        Some(v) => v
            .as_f64()
            .filter(|&n| n.is_finite() && n > 0.0 && Duration::try_from_secs_f64(n).is_ok())
            .map(Some)
            .ok_or_else(|| format!("{field} must be a positive finite number")),
    }
}

fn telemetry_visible_for_state(visible: bool, mapped: bool, toplevel_state: Option<gdk::ToplevelState>) -> bool {
    if !visible || !mapped {
        return false;
    }
    if let Some(state) = toplevel_state
        && state.intersects(gdk::ToplevelState::MINIMIZED | gdk::ToplevelState::SUSPENDED)
    {
        return false;
    }
    true
}

fn window_telemetry_visible(window: &gtk::ApplicationWindow) -> bool {
    let surface = window.surface();
    let surface_mapped = surface.as_ref().is_none_or(|s| s.is_mapped());
    let toplevel_state = surface.and_then(|s| s.downcast::<gdk::Toplevel>().ok()).map(|tl| tl.state());
    telemetry_visible_for_state(window.is_visible(), window.is_mapped() && surface_mapped, toplevel_state)
}

fn count_children(container: &gtk::Box) -> usize {
    let mut n = 0;
    let mut child = container.first_child();
    while let Some(w) = child {
        n += 1;
        child = w.next_sibling();
    }
    n
}

fn has_selected_ai(st: &StudioState) -> bool {
    match st.prefs.dj_backend {
        DjBackend::Auto => st.model.is_some() || st.default_agent.is_some(),
        DjBackend::Local => st.model.is_some(),
        DjBackend::Cloud => st.default_agent.is_some(),
    }
}

fn is_stop_command(prompt: &str) -> bool {
    let cleaned = prompt.trim().trim_end_matches(['.', '!', '?']).trim().to_ascii_lowercase();
    matches!(cleaned.as_str(), "stop" | "stop playback" | "stop music" | "stop the music" | "silence" | "hush" | "mute")
}

fn push_recent_title(recent: &mut Vec<String>, title: &str) {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return;
    }
    if recent.last().map(String::as_str) == Some(trimmed) {
        return;
    }
    recent.push(trimmed.to_string());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_log_and_recent_titles_retain_full_session_history_without_eviction() {
        let mut st = StudioState {
            playback: PlaybackState::Stopped,
            active_code: String::new(),
            active_title: String::new(),
            current_vibe: String::new(),
            session_started_at: None,
            pattern_started_at: None,
            set_log: Vec::new(),
            manual_edit_since_last_tool: false,
            single_started_at: None,
            single_evolve_triggered: false,
            recent_titles: Vec::new(),
            agent_history: Vec::new(),
            agent_running: false,
            agent_generation: 0,
            agent_control: None,
            external_sleep_control: None,
            control_server: None,
            model: None,
            default_agent: None,
            default_agent_session_id: None,
            model_error: None,
            library: Ok(Vec::new()),
            prefs: StudioPrefs::default(),
            sidebar_tab: SidebarTab::Vibes,
        };

        for i in 1..=20 {
            let title = format!("Section {i}");
            let code = format!("s(\"bd*4\").cpm({}/4)", 120 + i);
            record_section_started(&mut st, &title, &code, false);
        }

        // Consecutive duplicate title is still deduplicated without dropping older titles.
        push_recent_title(&mut st.recent_titles, "Section 20");
        assert_eq!(st.set_log.len(), 20);
        assert_eq!(st.recent_titles.len(), 20);
        assert_eq!(st.recent_titles.first().map(String::as_str), Some("Section 1"));
        assert_eq!(st.recent_titles.last().map(String::as_str), Some("Section 20"));

        let serialized = serialize_set_log(&st.set_log, Instant::now());
        assert_eq!(serialized.len(), 20);
        assert_eq!(serialized[0]["title"], "Section 1");
        assert_eq!(serialized[0]["bpm"], 121);
        assert!(serialized[0].get("active").is_none());
        assert_eq!(serialized[19]["title"], "Section 20");
        assert_eq!(serialized[19]["bpm"], 140);
        assert_eq!(serialized[19]["active"], json!(true));

        // Adding more sections preserves full history in memory while bounding prompt serialization to last 20.
        for i in 21..=35 {
            let title = format!("Section {i}");
            let code = format!("s(\"bd*4\").cpm({}/4)", 120 + i);
            record_section_started(&mut st, &title, &code, false);
        }
        assert_eq!(st.set_log.len(), 35, "full set_log must stay in memory");
        assert_eq!(st.recent_titles.len(), 35, "full recent_titles must stay in memory");

        let bounded_log = serialize_set_log(&st.set_log, Instant::now());
        assert_eq!(bounded_log.len(), AGENT_SET_LOG_TAIL);
        assert_eq!(bounded_log[0]["title"], "Section 16");
        assert_eq!(bounded_log[AGENT_SET_LOG_TAIL - 1]["title"], "Section 35");
        assert_eq!(bounded_log[AGENT_SET_LOG_TAIL - 1]["active"], json!(true));

        let bounded_titles = serialize_recent_titles(&st.recent_titles);
        assert_eq!(bounded_titles.len(), AGENT_SET_LOG_TAIL);
        assert_eq!(bounded_titles.first().map(String::as_str), Some("Section 16"));
        assert_eq!(bounded_titles.last().map(String::as_str), Some("Section 35"));
    }

    #[test]
    fn sse_status_coalescer_batches_rapid_token_deltas_and_flushes_cleanly() {
        let mut c = SseStatusCoalescer::new(Duration::from_millis(80));
        let t0 = Instant::now();

        // Leading whitespace is ignored until visible text arrives.
        assert_eq!(c.push_delta("  \n ", t0), CoalesceAction::Noop);
        assert!(c.is_empty());

        // First visible token flushes immediately with zero latency.
        assert_eq!(c.push_delta("Dropping", t0), CoalesceAction::FlushNow("Dropping".to_string()));

        // Rapid deltas within the 80 ms coalesce window schedule instead of relayouting every token.
        let t1 = t0 + Duration::from_millis(10);
        assert_eq!(c.push_delta(" acid\n", t1), CoalesceAction::Schedule(Duration::from_millis(70)));
        let t2 = t0 + Duration::from_millis(25);
        assert_eq!(c.push_delta("303 bass.", t2), CoalesceAction::Schedule(Duration::from_millis(55)));

        // Coalesced timer flush delivers the combined single-line text once.
        let t3 = t0 + Duration::from_millis(80);
        assert_eq!(c.take_dirty(t3), Some("Dropping acid 303 bass.".to_string()));
        assert_eq!(c.take_dirty(t3), None);

        // Clearing dirty or resetting prevents stale deferred flushes.
        assert_eq!(
            c.push_delta(" extra", t3 + Duration::from_millis(10)),
            CoalesceAction::Schedule(Duration::from_millis(70))
        );
        c.clear_dirty();
        assert_eq!(c.take_dirty(t3 + Duration::from_millis(90)), None);
        c.reset();
        assert!(c.is_empty());
    }

    #[test]
    fn control_numeric_parsers_accept_unbounded_positive_values_and_reject_invalid() {
        assert_eq!(parse_optional_positive_u32(&json!({}), "cycles").unwrap(), None);
        assert_eq!(parse_optional_positive_u32(&json!({ "cycles": null }), "cycles").unwrap(), None);
        assert_eq!(parse_optional_positive_u32(&json!({ "cycles": 64 }), "cycles").unwrap(), Some(64));
        assert_eq!(parse_optional_positive_u32(&json!({ "bars": 128 }), "bars").unwrap(), Some(128));
        assert!(parse_optional_positive_u32(&json!({ "cycles": 0 }), "cycles").is_err());
        assert!(parse_optional_positive_u32(&json!({ "cycles": -2 }), "cycles").is_err());
        assert!(parse_optional_positive_u32(&json!({ "cycles": "8" }), "cycles").is_err());

        assert_eq!(parse_optional_positive_seconds(&json!({}), "seconds").unwrap(), None);
        assert_eq!(parse_optional_positive_seconds(&json!({ "seconds": 0.5 }), "seconds").unwrap(), Some(0.5));
        assert_eq!(parse_optional_positive_seconds(&json!({ "seconds": 300.0 }), "seconds").unwrap(), Some(300.0));
        assert!(parse_optional_positive_seconds(&json!({ "seconds": 0.0 }), "seconds").is_err());
        assert!(parse_optional_positive_seconds(&json!({ "seconds": -1.0 }), "seconds").is_err());
    }

    #[test]
    fn telemetry_visibility_pauses_when_unmapped_minimized_or_suspended() {
        assert!(telemetry_visible_for_state(true, true, None));
        assert!(telemetry_visible_for_state(true, true, Some(gdk::ToplevelState::FOCUSED)));
        assert!(telemetry_visible_for_state(true, true, Some(gdk::ToplevelState::empty())));
        assert!(!telemetry_visible_for_state(false, true, Some(gdk::ToplevelState::FOCUSED)));
        assert!(!telemetry_visible_for_state(true, false, Some(gdk::ToplevelState::FOCUSED)));
        assert!(!telemetry_visible_for_state(true, true, Some(gdk::ToplevelState::MINIMIZED)));
        assert!(!telemetry_visible_for_state(true, true, Some(gdk::ToplevelState::SUSPENDED)));
        assert!(!telemetry_visible_for_state(
            true,
            true,
            Some(gdk::ToplevelState::TILED | gdk::ToplevelState::SUSPENDED)
        ));
    }
}
