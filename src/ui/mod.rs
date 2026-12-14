//! Native GTK 4 + omui Algorave studio window.

pub mod editor;
pub mod visualizer;

use crate::agent::{
    AgentEvent, QueueMode, SessionControl, SetSectionSpec, ToolExecutor, TransitionKind, WakeReason, local_clock_info,
    resolve_sleep_duration, run_turn,
};
use crate::control::{ControlServer, socket_path};
use crate::engine::{AudioEngine, EngineEvent, PlaybackState};
use crate::model::{DiscoveredModel, ModelLocator};
use crate::omarchy_agent::{DefaultOmarchyAgent, discover_default_omarchy_agent, run_omarchy_agent_turn};
use crate::presets::{
    LIVE_NUDGES, PresetPattern, VibeSuggestion, catalog, extract_beats_per_bar, extract_bpm, match_offline_preset,
};
use crate::skills::SKILLS;
use crate::store::{SavedPattern, Store, StudioPrefs, atomic_write, pattern_filename};
use editor::PatternEditor;
use gtk::{glib, prelude::*};
use omui::{
    Dialog, EmptyState, FileFilter, FilePicker, Keys, PickError, PickOptions, PortalFilePicker, Shell, ShortcutOverlay,
    ShortcutSection, Split, Theme, Toast,
};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::{Duration, Instant};
use visualizer::Visualizer;

const EVOLVE_LEAD_SECS: u64 = 40;
const SINGLE_TRACK_EVOLVE_SECS: u64 = 45;
const MAX_HISTORY_TITLES: usize = 12;
const MAX_SET_LOG: usize = 12;

/// Single source of truth for the shortcut overlay and README parity test.
pub const SHORTCUT_SECTIONS: &[(&str, &[(&str, &str)])] = &[
    (
        "Transport",
        &[
            ("Ctrl+Return", "Play or apply pattern"),
            ("Ctrl+.", "Stop playback"),
            ("Ctrl+N", "Skip to next queued section"),
            ("Ctrl+E", "Evolve set with local AI now"),
        ],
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

#[derive(Clone)]
struct ActiveQueue {
    sections: Vec<SetSectionSpec>,
    index: usize,
    ends_at: Option<Instant>,
    auto_evolve_requested_for_len: usize,
}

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
    queue: Option<ActiveQueue>,
    session_started_at: Option<Instant>,
    pattern_started_at: Option<Instant>,
    set_log: Vec<PlayedSectionRecord>,
    manual_edit_since_last_tool: bool,
    single_started_at: Option<Instant>,
    single_evolve_triggered: bool,
    recent_titles: Vec<String>,
    agent_history: Vec<Value>,
    agent_running: bool,
    agent_control: Option<Arc<SessionControl>>,
    external_sleep_control: Option<Arc<SessionControl>>,
    control_server: Option<ControlServer>,
    model: Option<DiscoveredModel>,
    default_agent: Option<DefaultOmarchyAgent>,
    default_agent_session_id: Option<String>,
    model_error: Option<String>,
    library: Vec<SavedPattern>,
    prefs: StudioPrefs,
    followed_code: Option<String>,
    sidebar_tab: SidebarTab,
}

pub struct Studio {
    window: gtk::ApplicationWindow,
    shell: Rc<Shell>,
    engine: Rc<AudioEngine>,
    visualizer: Rc<Visualizer>,
    editor: Rc<PatternEditor>,
    store: Store,
    locator: ModelLocator,
    picker: PortalFilePicker,
    state: RefCell<StudioState>,

    // Header controls
    model_button: gtk::Button,
    title_entry: gtk::Entry,
    bpm_badge: gtk::Label,
    play_button: gtk::Button,
    skip_button: gtk::Button,
    stop_button: gtk::Button,

    // Sidebar controls
    tab_vibes: gtk::Button,
    tab_presets: gtk::Button,
    tab_saved: gtk::Button,
    sidebar_list: gtk::Box,

    // Stage controls
    error_banner: omui::Banner,
    queue_strip: gtk::Box,
    queue_chips: gtk::Box,
    queue_timer_label: gtk::Label,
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
    f: impl FnOnce(Rc<Studio>, async_channel::Sender<Result<T, String>>) + Send + 'static,
) -> Result<T, String> {
    let (tx, rx) = async_channel::bounded(1);
    glib::MainContext::default().invoke(move || {
        let studio = LIVE_STUDIOS.with(|map| map.borrow().get(&key).and_then(Weak::upgrade));
        match studio {
            Some(s) => f(s, tx),
            None => {
                let _ = tx.send_blocking(Err("Algorave window is closed.".to_string()));
            }
        }
    });
    rx.recv_blocking().map_err(|_| "Studio dropped before completing tool call.".to_string())?
}

impl ToolExecutor for StudioExecutor {
    fn get_state(&self) -> Result<Value, String> {
        with_studio_on_main(self.studio_ptr, |studio, tx| {
            let snap = studio.state_json_for_agent();
            let _ = tx.send_blocking(Ok(snap));
        })
    }

    fn play_pattern(
        &self,
        code: &str,
        title: Option<&str>,
        transition: TransitionKind,
        cycles: Option<u32>,
    ) -> Result<String, String> {
        let code = code.to_string();
        let title = title.map(str::to_string);
        with_studio_on_main(self.studio_ptr, move |studio, tx| {
            studio.agent_play_pattern(code, title, transition, cycles, tx);
        })
    }

    fn queue_set(&self, sections: Vec<SetSectionSpec>, mode: QueueMode) -> Result<String, String> {
        with_studio_on_main(self.studio_ptr, move |studio, tx| {
            studio.agent_queue_set(sections, mode, tx);
        })
    }

    fn stop(&self) -> Result<String, String> {
        with_studio_on_main(self.studio_ptr, |studio, tx| {
            studio.stop_playback();
            let _ = tx.send_blocking(Ok("Stopped playback.".to_string()));
        })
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
        omui::i18n::bind_tooltip(&model_button, "Local AI DJ model status");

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

        let skip_button = omui::icon_button(omui::icons::name::FORWARD, "");
        omui::i18n::bind_tooltip(&skip_button, "Skip to next queued section (Ctrl+N)");
        skip_button.set_sensitive(false);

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
        header.pack_end(&skip_button);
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

        // Set queue strip (visible when multi-section set is running)
        let queue_strip = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(8)
            .visible(false)
            .css_classes(["queue-strip"])
            .build();
        let queue_chips =
            gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(6).hexpand(true).build();
        let queue_scroll = gtk::ScrolledWindow::builder()
            .hexpand(true)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .hscrollbar_policy(gtk::PolicyType::Automatic)
            .child(&queue_chips)
            .build();
        let queue_timer_label =
            gtk::Label::builder().css_classes(["caption", "monospace", "numeric", "dim-label"]).build();
        let evolve_more_btn = gtk::Button::builder().css_classes(["flat", "nudge-chip"]).build();
        omui::i18n::bind_label(&evolve_more_btn, "Evolve +");
        omui::i18n::bind_tooltip(&evolve_more_btn, "Ask the local AI DJ to compose upcoming sections (Ctrl+E)");
        queue_strip.append(&queue_scroll);
        queue_strip.append(&queue_timer_label);
        queue_strip.append(&evolve_more_btn);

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

        let dj_feed_row =
            gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).valign(gtk::Align::Center).build();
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
        omui::i18n::bind_label(&dj_status_label, "Pick a vibe, play a preset, or describe the set you want.");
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
            "Automatically compose and crossfade fresh sections before a set ends",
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
        omui::i18n::bind_tooltip(&send_button, "Ask the local AI DJ to compose and play");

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
        stage.append(&queue_strip);
        stage.append(&editor.root);
        stage.append(&dj_console);
        stage.append(&engine.host_widget);

        let split = Split::new(&sidebar_root, &stage, (250, 360), Some(760));
        split.set_resizable(true);
        split.set_sidebar_width(296);

        let shell = Shell::new(&window, &split.widget);

        let studio = Rc::new(Self {
            window: window.clone(),
            shell,
            engine: engine.clone(),
            visualizer,
            editor,
            store,
            locator,
            picker: PortalFilePicker::new(),
            state: RefCell::new(StudioState {
                playback: PlaybackState::Stopped,
                active_code: String::new(),
                active_title: initial_title,
                current_vibe: prefs.last_vibe.clone(),
                queue: None,
                session_started_at: None,
                pattern_started_at: None,
                set_log: Vec::new(),
                manual_edit_since_last_tool: false,
                single_started_at: None,
                single_evolve_triggered: false,
                recent_titles: Vec::new(),
                agent_history: Vec::new(),
                agent_running: false,
                agent_control: None,
                external_sleep_control: None,
                control_server: None,
                model: None,
                default_agent: None,
                default_agent_session_id: None,
                model_error: None,
                library,
                prefs,
                followed_code: None,
                sidebar_tab: SidebarTab::Vibes,
            }),
            model_button,
            title_entry,
            bpm_badge,
            play_button,
            skip_button,
            stop_button,
            tab_vibes,
            tab_presets,
            tab_saved,
            sidebar_list,
            error_banner,
            queue_strip,
            queue_chips,
            queue_timer_label,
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
            studio.skip_button.connect_clicked(move |_| {
                if let Some(s) = weak.upgrade() {
                    s.skip_next_section();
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
            evolve_more_btn.connect_clicked(move |_| {
                if let Some(s) = weak.upgrade() {
                    s.trigger_evolution_now();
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
                        let _ = s.store.save_prefs(&st.prefs);
                        if !active { st.agent_control.clone() } else { None }
                    };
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
            keys.on_always("<Control>n", move || {
                if let Some(s) = weak.upgrade() {
                    s.skip_next_section();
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

        // Pause telemetry when window is hidden/minimized; clean up on close.
        {
            let eng = engine.clone();
            window.connect_is_active_notify(move |w| {
                eng.set_visible(w.is_visible());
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
                    let mut st = s.state.borrow_mut();
                    st.prefs.last_code = s.editor.text();
                    st.prefs.last_title = s.title_entry.text().to_string();
                    let _ = s.store.save_prefs(&st.prefs);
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
                    s.update_queue_countdown();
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
                let mut st = s.state.borrow_mut();
                st.prefs.master_gain = v;
                let _ = s.store.save_prefs(&st.prefs);
                s.engine.set_master_gain(v);
            }),
        );
        add_slider(
            omui::tr("Rain"),
            prefs.ambient.rain,
            Box::new(|s, v| {
                let mut st = s.state.borrow_mut();
                st.prefs.ambient.rain = v;
                let a = st.prefs.ambient.clone();
                let _ = s.store.save_prefs(&st.prefs);
                s.engine.set_ambient(a.rain, a.brown, a.pink, a.white);
            }),
        );
        add_slider(
            omui::tr("Brown Noise"),
            prefs.ambient.brown,
            Box::new(|s, v| {
                let mut st = s.state.borrow_mut();
                st.prefs.ambient.brown = v;
                let a = st.prefs.ambient.clone();
                let _ = s.store.save_prefs(&st.prefs);
                s.engine.set_ambient(a.rain, a.brown, a.pink, a.white);
            }),
        );
        add_slider(
            omui::tr("Pink Noise"),
            prefs.ambient.pink,
            Box::new(|s, v| {
                let mut st = s.state.borrow_mut();
                st.prefs.ambient.pink = v;
                let a = st.prefs.ambient.clone();
                let _ = s.store.save_prefs(&st.prefs);
                s.engine.set_ambient(a.rain, a.brown, a.pink, a.white);
            }),
        );
        add_slider(
            omui::tr("White Noise"),
            prefs.ambient.white,
            Box::new(|s, v| {
                let mut st = s.state.borrow_mut();
                st.prefs.ambient.white = v;
                let a = st.prefs.ambient.clone();
                let _ = s.store.save_prefs(&st.prefs);
                s.engine.set_ambient(a.rain, a.brown, a.pink, a.white);
            }),
        );

        popover.set_child(Some(&box_root));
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
                if saved.is_empty() {
                    let empty = EmptyState::new(
                        Some(omui::icons::name::DOCUMENT),
                        &omui::tr("No saved patterns yet"),
                        Some(&omui::tr("Press Ctrl+S to keep a pattern you love.")),
                    );
                    self.sidebar_list.append(&empty.widget);
                } else {
                    for item in &saved {
                        self.sidebar_list.append(&self.build_saved_row(item));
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
                    "Start from the currently playing \"{r_title}\" ({r_bpm} BPM) pattern and append 3 evolving continuation sections with queue_set(mode: \"append\") that keep its tempo and sonic world while taking the groove on an arc."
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
                let mut st = s.state.borrow_mut();
                st.default_agent = fallback_agent.clone();
                match local_res {
                    Ok(model) => {
                        let badge = model.badge_label();
                        st.model = Some(model);
                        st.model_error = None;
                        drop(st);
                        s.model_button.set_label(&badge);
                        omui::set_class(&s.model_button, "ok", true);
                        omui::set_class(&s.model_button, "missing", false);
                    }
                    Err(err) => {
                        let idle = !st.agent_running && st.external_sleep_control.is_none();
                        st.model = None;
                        st.model_error = Some(err);
                        drop(st);
                        if let Some(agent) = fallback_agent {
                            s.model_button.set_label(&agent.badge_label());
                            omui::set_class(&s.model_button, "ok", true);
                            omui::set_class(&s.model_button, "missing", false);
                        } else {
                            s.model_button.set_label(&omui::tr("Offline · presets"));
                            omui::set_class(&s.model_button, "ok", false);
                            omui::set_class(&s.model_button, "missing", true);
                            if idle {
                                s.dj_status_label.set_label(&omui::tr(
                                    "No local model or default agent — prompts play matching presets. Run `omarchy models use` or `omarchy default agent`.",
                                ));
                            }
                        }
                    }
                }
            },
        );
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
                let bpm = extract_bpm(&active_code).or_else(|| extract_bpm(&self.editor.text()));
                self.visualizer.set_state(playback.clone(), bpm, cycle);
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
                let show_hl = {
                    let st = self.state.borrow();
                    st.playback == PlaybackState::Playing && self.editor.text().trim() == st.active_code.trim()
                };
                if show_hl {
                    self.editor.set_playback_highlights(&frame.ranges);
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
        let has_next = st.queue.as_ref().is_some_and(|q| q.index + 1 < q.sections.len());
        self.skip_button.set_sensitive(has_next);
    }

    fn load_and_play_pattern(self: &Rc<Self>, title: &str, code: &str, style: TransitionKind) {
        self.title_entry.set_text(title);
        self.editor.set_text(code);
        {
            let mut st = self.state.borrow_mut();
            st.active_title = title.to_string();
            st.queue = None;
            st.single_started_at = Some(Instant::now());
            st.single_evolve_triggered = false;
            st.followed_code = Some(code.to_string());
            record_section_started(&mut st, title, code, false);
        }
        self.refresh_queue_ui();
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
            st.queue = None;
            st.single_started_at = Some(Instant::now());
            st.single_evolve_triggered = false;
            st.followed_code = Some(code.clone());
            record_section_started(&mut st, &title, &code, true);
        }
        self.refresh_queue_ui();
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
            st.queue = None;
            st.session_started_at = None;
            st.pattern_started_at = None;
            st.set_log.clear();
            st.manual_edit_since_last_tool = false;
            st.single_started_at = None;
            st.single_evolve_triggered = false;
            st.external_sleep_control.take()
        };
        if let Some(ctrl) = ext {
            ctrl.abort();
        }
        self.next_change_btn.set_visible(false);
        self.engine.stop();
        self.refresh_queue_ui();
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
                        let _ = s.store.restore_pattern(removed.clone());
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

    // ── Queue & Continuous Auto-Evolve ───────────────────────────────────────

    fn refresh_queue_ui(self: &Rc<Self>) {
        omui::clear(&self.queue_chips);
        let queue_opt = self.state.borrow().queue.clone();
        let Some(q) = queue_opt else {
            self.queue_strip.set_visible(false);
            self.refresh_transport_buttons();
            return;
        };
        self.queue_strip.set_visible(true);
        for (idx, sec) in q.sections.iter().enumerate() {
            let chip = gtk::Button::builder()
                .label(format!("{}. {}", idx + 1, sec.title))
                .css_classes(if idx == q.index {
                    vec!["flat", "queue-chip", "current"]
                } else {
                    vec!["flat", "queue-chip"]
                })
                .build();
            let weak = Rc::downgrade(self);
            chip.connect_clicked(move |_| {
                if let Some(s) = weak.upgrade() {
                    s.jump_to_queue_section(idx, TransitionKind::Blend);
                }
            });
            self.queue_chips.append(&chip);
        }
        self.update_queue_countdown();
        self.refresh_transport_buttons();
    }

    fn update_queue_countdown(&self) {
        let st = self.state.borrow();
        let Some(q) = st.queue.as_ref() else {
            self.queue_timer_label.set_label("");
            return;
        };
        let label = match q.ends_at {
            Some(deadline) => {
                let rem = deadline.saturating_duration_since(Instant::now()).as_secs();
                format!("{}/{}, {}:{:02}", q.index + 1, q.sections.len(), rem / 60, rem % 60)
            }
            None => {
                let tag = if st.prefs.auto_evolve { omui::tr("evolving") } else { omui::tr("holding") };
                format!("{}/{} · {tag}", q.index + 1, q.sections.len())
            }
        };
        self.queue_timer_label.set_label(&label);
    }

    fn jump_to_queue_section(self: &Rc<Self>, idx: usize, style: TransitionKind) {
        let section = {
            let mut st = self.state.borrow_mut();
            let auto_evolve = st.prefs.auto_evolve;
            let Some(q) = st.queue.as_mut() else { return };
            if idx >= q.sections.len() {
                return;
            }
            q.index = idx;
            let sec = q.sections[idx].clone();
            let secs = (sec.minutes * 60.0).round().max(15.0) as u64;
            q.ends_at = if idx + 1 < q.sections.len() || auto_evolve {
                Some(Instant::now() + Duration::from_secs(secs))
            } else {
                None
            };
            st.active_title = sec.title.clone();
            record_section_started(&mut st, &sec.title, &sec.code, false);
            sec
        };

        let should_follow = {
            let st = self.state.borrow();
            st.followed_code.as_deref().is_none_or(|prev| prev.trim() == self.editor.text().trim())
        };
        if should_follow {
            self.title_entry.set_text(&section.title);
            self.editor.set_text(&section.code);
            self.state.borrow_mut().followed_code = Some(section.code.clone());
            self.refresh_bpm_badge();
        }
        self.refresh_queue_ui();
        self.play_code_direct(&section.code, style, None);
    }

    fn skip_next_section(self: &Rc<Self>) {
        let next =
            self.state.borrow().queue.as_ref().and_then(|q| (q.index + 1 < q.sections.len()).then_some(q.index + 1));
        if let Some(idx) = next {
            self.jump_to_queue_section(idx, TransitionKind::Blend);
        }
    }

    fn tick_set_scheduler(self: &Rc<Self>) {
        let (should_advance, should_evolve) = {
            let st = self.state.borrow();
            if st.playback != PlaybackState::Playing {
                return;
            }
            if let Some(q) = st.queue.as_ref() {
                let now = Instant::now();
                let on_last = q.index + 1 >= q.sections.len();
                let advance = q.ends_at.is_some_and(|t| now >= t) && !on_last;
                let near_end = q.ends_at.is_none_or(|t| t.saturating_duration_since(now).as_secs() <= EVOLVE_LEAD_SECS);
                let has_ai = st.model.is_some() || st.default_agent.is_some();
                let evolve = st.prefs.auto_evolve
                    && on_last
                    && near_end
                    && !st.agent_running
                    && has_ai
                    && q.auto_evolve_requested_for_len != q.sections.len();
                (advance, evolve)
            } else {
                let has_ai = st.model.is_some() || st.default_agent.is_some();
                let single_due = st.prefs.auto_evolve
                    && !st.single_evolve_triggered
                    && !st.agent_running
                    && has_ai
                    && st.single_started_at.is_some_and(|t| t.elapsed().as_secs() >= SINGLE_TRACK_EVOLVE_SECS);
                (false, single_due)
            }
        };

        self.update_queue_countdown();

        if should_advance {
            self.skip_next_section();
            return;
        }
        if should_evolve {
            {
                let mut st = self.state.borrow_mut();
                if let Some(q) = st.queue.as_mut() {
                    q.auto_evolve_requested_for_len = q.sections.len();
                } else {
                    st.single_evolve_triggered = true;
                }
            }
            self.trigger_evolution_now();
        }
    }

    fn trigger_evolution_now(self: &Rc<Self>) {
        if self.wake_dj_now() {
            return;
        }
        let (title, vibe, bpm, has_queue, has_ai) = {
            let st = self.state.borrow();
            let bpm = extract_bpm(&st.active_code).or_else(|| extract_bpm(&self.editor.text())).unwrap_or(126);
            (
                st.active_title.clone(),
                st.current_vibe.clone(),
                bpm,
                st.queue.is_some(),
                st.model.is_some() || st.default_agent.is_some(),
            )
        };
        if !has_ai {
            let query = if vibe.trim().is_empty() { title } else { vibe };
            self.play_offline_fallback(&query, true);
            return;
        }
        let vibe_hint = if vibe.trim().is_empty() { String::new() } else { format!(" (vibe: {vibe})") };
        let prompt = if has_queue {
            format!(
                "Auto-Evolve: we are playing \"{title}\" at {bpm} BPM{vibe_hint}. Call get_state() if needed, then call queue_set(mode: \"append\") with 2 or 3 fresh, audibly distinct continuation sections at {bpm} BPM that carry the set smoothly forward without interrupting the current track."
            )
        } else {
            format!(
                "Auto-Evolve: we have been playing \"{title}\" at {bpm} BPM{vibe_hint}. Call get_state() to check elapsed time and active code, smoothly evolve 1-2 layers with play_pattern(..., transition: \"blend\") at {bpm} BPM, then call sleep(bars: 24) to keep the live DJ session moving."
            )
        };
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
            self.dj_status_label.set_label(&omui::tr("Transitioning to next variation…"));
            return true;
        }
        if let Some(ext) = ext_ctrl
            && ext.is_sleeping()
        {
            ext.wake(WakeReason::UserNext);
            self.next_change_btn.set_visible(false);
            self.dj_status_label.set_label(&omui::tr("Signalled external DJ for next transition…"));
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
        let mut st = self.state.borrow_mut();
        if let Some(ctrl) = st.agent_control.take() {
            ctrl.abort();
        }
        st.agent_running = false;
        self.next_change_btn.set_visible(false);
        self.dj_spinner.set_visible(false);
        self.dj_spinner.stop();
        self.send_button.set_label(&omui::tr("Compose"));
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
        self.dj_status_label.set_label(&omui::trf(
            "No local model — playing preset \"{}\" ({} BPM). Run `omarchy models use` or `algorave skill install`.",
            &[&matched.title, &matched.bpm],
        ));
    }

    fn submit_prompt(self: &Rc<Self>, prompt: &str, quiet_auto: bool) {
        // If a live DJ (local or external/default Omarchy agent) is sleeping, wake and steer it immediately!
        let (local_ctrl, ext_ctrl, known_offline) = {
            let st = self.state.borrow();
            (
                st.agent_control.clone(),
                st.external_sleep_control.clone(),
                st.model.is_none() && st.default_agent.is_none() && st.model_error.is_some(),
            )
        };
        if let Some(ctrl) = local_ctrl
            && ctrl.is_sleeping()
        {
            ctrl.steer(prompt);
            self.next_change_btn.set_visible(false);
            self.dj_spinner.set_visible(true);
            self.dj_spinner.start();
            self.dj_status_label.set_label(&omui::tr("Steering live DJ…"));
            return;
        }
        if let Some(ext) = ext_ctrl
            && ext.is_sleeping()
        {
            ext.steer(prompt);
            self.next_change_btn.set_visible(false);
            self.dj_status_label.set_label(&omui::tr("Sent live steer to external DJ…"));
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
        let studio_snapshot = self.state_json_for_agent();
        let (history, prior_session_id) = {
            let mut st = self.state.borrow_mut();
            st.agent_running = true;
            st.agent_control = Some(control.clone());
            (st.agent_history.clone(), st.default_agent_session_id.clone())
        };

        omui::clear(&self.dj_tools_box);
        self.next_change_btn.set_visible(false);
        self.dj_spinner.set_visible(true);
        self.dj_spinner.start();
        self.send_button.set_label(&omui::tr("Cancel"));
        self.dj_status_label.set_label(&if quiet_auto {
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
        let (tx, rx) = async_channel::unbounded::<(AgentEvent, Option<String>)>();

        let held = omui::hold();
        std::thread::spawn(move || {
            let mut local_unavailable: Option<String> = None;
            run_turn(&locator, history.clone(), &prompt_owned, &executor, &control, &mut |ev| {
                if let AgentEvent::ModelUnavailable(reason) = ev {
                    local_unavailable = Some(reason);
                } else {
                    let _ = tx.send_blocking((ev, None));
                }
            });

            if let Some(reason) = local_unavailable {
                if control.is_aborted() {
                    let _ = tx.send_blocking((AgentEvent::Aborted, None));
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
                            let _ = tx.send_blocking((ev, None));
                        },
                    ) {
                        Ok(res) => {
                            let _ = tx.send_blocking((
                                AgentEvent::Done { reply: res.reply, model: display, history },
                                res.session_id,
                            ));
                        }
                        Err(err) if err == "aborted" || control.is_aborted() => {
                            let _ = tx.send_blocking((AgentEvent::Aborted, None));
                        }
                        Err(err) => {
                            let _ = tx.send_blocking((AgentEvent::Error(err), None));
                        }
                    }
                } else {
                    let _ = tx.send_blocking((AgentEvent::ModelUnavailable(reason), None));
                }
            }
        });

        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let mut streamed_text = String::new();
            while let Ok((ev, new_session_id)) = rx.recv().await {
                let Some(s) = weak.upgrade() else { break };
                if let Some(sid) = new_session_id {
                    s.state.borrow_mut().default_agent_session_id = Some(sid);
                }
                match ev {
                    AgentEvent::Status(msg) => {
                        s.dj_status_label.set_label(&msg);
                    }
                    AgentEvent::ThinkingDelta(delta) => {
                        if streamed_text.is_empty() && !delta.trim().is_empty() {
                            s.dj_status_label.set_label(&omui::tr("Thinking…"));
                        }
                    }
                    AgentEvent::TextDelta(delta) => {
                        streamed_text.push_str(&delta);
                        let compact = streamed_text.trim().replace('\n', " ");
                        if !compact.is_empty() {
                            s.dj_status_label.set_label(&compact);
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
                        let pill =
                            gtk::Label::builder().label(&summary).css_classes(["tool-pill", "monospace"]).build();
                        s.dj_tools_box.append(&pill);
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
                        streamed_text.clear();
                        s.dj_spinner.stop();
                        s.dj_spinner.set_visible(false);
                        s.next_change_btn.set_visible(true);
                        s.dj_status_label.set_label(&format_sleep_status("Live DJ", remaining_secs, bars, &note));
                    }
                    AgentEvent::SleepDone => {
                        s.next_change_btn.set_visible(false);
                        s.dj_spinner.set_visible(true);
                        s.dj_spinner.start();
                        s.dj_status_label.set_label(&omui::tr("Planning next transition…"));
                    }
                    AgentEvent::HistoryUpdate(history) => {
                        s.state.borrow_mut().agent_history = history;
                    }
                    AgentEvent::ModelUnavailable(reason) => {
                        {
                            let mut st = s.state.borrow_mut();
                            st.agent_running = false;
                            st.agent_control = None;
                            st.model = None;
                            st.model_error = Some(reason);
                        }
                        s.next_change_btn.set_visible(false);
                        s.dj_spinner.set_visible(false);
                        s.dj_spinner.stop();
                        s.send_button.set_label(&omui::tr("Compose"));
                        s.model_button.set_label(&omui::tr("Offline · presets"));
                        omui::set_class(&s.model_button, "ok", false);
                        omui::set_class(&s.model_button, "missing", true);
                        if !quiet_auto {
                            s.play_offline_fallback(&prompt_for_fallback, false);
                        }
                        break;
                    }
                    AgentEvent::Done { reply, model, history } => {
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
                        s.dj_status_label.set_label(&text);
                        s.refresh_model_async();
                        break;
                    }
                    AgentEvent::Aborted => {
                        {
                            let mut st = s.state.borrow_mut();
                            st.agent_running = false;
                            st.agent_control = None;
                        }
                        s.next_change_btn.set_visible(false);
                        s.dj_spinner.set_visible(false);
                        s.dj_spinner.stop();
                        s.send_button.set_label(&omui::tr("Compose"));
                        s.dj_status_label.set_label(&omui::tr("Cancelled."));
                        break;
                    }
                    AgentEvent::Error(err) => {
                        {
                            let mut st = s.state.borrow_mut();
                            st.agent_running = false;
                            st.agent_control = None;
                        }
                        s.next_change_btn.set_visible(false);
                        s.dj_spinner.set_visible(false);
                        s.dj_spinner.stop();
                        s.send_button.set_label(&omui::tr("Compose"));
                        s.dj_status_label.set_label(&err);
                        if !quiet_auto {
                            s.error_banner.set_title(&err);
                            s.error_banner.set_revealed(true);
                        }
                        s.refresh_model_async();
                        break;
                    }
                }
            }
            drop(held);
        });
    }

    fn state_json_for_agent(&self) -> Value {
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
        let set_log_json: Vec<Value> = st
            .set_log
            .iter()
            .rev()
            .take(6)
            .rev()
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
            .collect();

        let queue_val = st.queue.as_ref().map(|q| {
            let remaining_s = q.ends_at.map(|t| t.saturating_duration_since(now).as_secs());
            json!({
                "index": q.index,
                "total": q.sections.len(),
                "remainingSeconds": remaining_s,
                "sections": q.sections.iter().map(|s| json!({ "title": s.title, "minutes": s.minutes })).collect::<Vec<_>>(),
            })
        });
        let manual_edit = st.manual_edit_since_last_tool;
        st.manual_edit_since_last_tool = false;

        json!({
            "playbackState": st.playback.as_str(),
            "title": st.active_title,
            "bpm": bpm,
            "activeCode": if st.active_code.is_empty() { editor_code } else { st.active_code.clone() },
            "vibe": st.current_vibe,
            "autoEvolve": st.prefs.auto_evolve,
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
                "setLog": set_log_json,
            },
            "queue": queue_val,
            "recentTitles": st.recent_titles,
        })
    }

    fn agent_play_pattern(
        self: &Rc<Self>,
        code: String,
        title: Option<String>,
        transition: TransitionKind,
        cycles: Option<u32>,
        tx: async_channel::Sender<Result<String, String>>,
    ) {
        let weak = Rc::downgrade(self);
        let code_for_play = code.clone();
        self.engine.validate(&code, move |val_res| {
            let Some(s) = weak.upgrade() else {
                let _ = tx.send_blocking(Err("Window closed.".to_string()));
                return;
            };
            match val_res {
                Err(err) => {
                    let _ = tx.send_blocking(Err(err));
                }
                Ok(problems) if !problems.is_empty() => {
                    let msg = format!(
                        "Pattern rejected — fix these and call play_pattern again:\n- {}",
                        problems.join("\n- ")
                    );
                    let _ = tx.send_blocking(Err(msg));
                }
                Ok(_) => {
                    let final_title = title.unwrap_or_else(|| s.title_entry.text().to_string());
                    s.title_entry.set_text(&final_title);
                    s.editor.set_text(&code_for_play);
                    {
                        let mut st = s.state.borrow_mut();
                        st.active_title = final_title.clone();
                        st.queue = None;
                        st.single_started_at = Some(Instant::now());
                        st.single_evolve_triggered = false;
                        st.followed_code = Some(code_for_play.clone());
                        record_section_started(&mut st, &final_title, &code_for_play, false);
                    }
                    s.refresh_queue_ui();
                    s.refresh_bpm_badge();

                    let weak2 = Rc::downgrade(&s);
                    let title_reply = final_title.clone();
                    s.engine.play(&code_for_play, transition, cycles, move |play_res| {
                        let _ = weak2.upgrade();
                        match play_res {
                            Ok(()) => {
                                let _ = tx.send_blocking(Ok(format!("Playing \"{title_reply}\".")));
                            }
                            Err(err) => {
                                let _ = tx.send_blocking(Err(format!("Playback failed: {err}")));
                            }
                        }
                    });
                }
            }
        });
    }

    fn agent_queue_set(
        self: &Rc<Self>,
        sections: Vec<SetSectionSpec>,
        mode: QueueMode,
        tx: async_channel::Sender<Result<String, String>>,
    ) {
        self.validate_sections_seq(sections, 0, Vec::new(), mode, tx);
    }

    fn validate_sections_seq(
        self: &Rc<Self>,
        sections: Vec<SetSectionSpec>,
        idx: usize,
        mut errors: Vec<String>,
        mode: QueueMode,
        tx: async_channel::Sender<Result<String, String>>,
    ) {
        if idx >= sections.len() {
            if !errors.is_empty() {
                let msg =
                    format!("Queued nothing — fix these problems and call queue_set again:\n- {}", errors.join("\n- "));
                let _ = tx.send_blocking(Err(msg));
                return;
            }
            self.commit_validated_queue(sections, mode, tx);
            return;
        }

        let weak = Rc::downgrade(self);
        let code = sections[idx].code.clone();
        self.engine.validate(&code, move |res| {
            let Some(s) = weak.upgrade() else {
                let _ = tx.send_blocking(Err("Window closed.".to_string()));
                return;
            };
            match res {
                Err(e) => errors.push(format!("Section {}: {e}", idx + 1)),
                Ok(probs) => {
                    for p in probs {
                        errors.push(format!("Section {}: {p}", idx + 1));
                    }
                }
            }
            s.validate_sections_seq(sections, idx + 1, errors, mode, tx);
        });
    }

    fn commit_validated_queue(
        self: &Rc<Self>,
        sections: Vec<SetSectionSpec>,
        mode: QueueMode,
        tx: async_channel::Sender<Result<String, String>>,
    ) {
        let count = sections.len();
        let total_mins: f64 = sections.iter().map(|s| s.minutes).sum();

        if mode == QueueMode::Append {
            let mut st = self.state.borrow_mut();
            let playing = st.playback == PlaybackState::Playing;
            if let Some(q) = st.queue.as_mut() {
                q.sections.extend(sections);
                if q.ends_at.is_none() {
                    let cur_mins = q.sections.get(q.index).map_or(1.5, |s| s.minutes);
                    q.ends_at = Some(Instant::now() + Duration::from_secs((cur_mins * 60.0).round() as u64));
                }
                drop(st);
                self.refresh_queue_ui();
                let _ = tx.send_blocking(Ok(format!(
                    "Appended {count} sections (~{total_mins:.1} min) seamlessly behind the playing section."
                )));
                return;
            } else if playing && !st.active_code.is_empty() {
                // Upgrade single playing track into a queue with the newly appended sections next.
                let mut all =
                    vec![SetSectionSpec { code: st.active_code.clone(), title: st.active_title.clone(), minutes: 1.0 }];
                all.extend(sections);
                st.queue = Some(ActiveQueue {
                    sections: all,
                    index: 0,
                    ends_at: Some(Instant::now() + Duration::from_secs(30)),
                    auto_evolve_requested_for_len: 0,
                });
                drop(st);
                self.refresh_queue_ui();
                let _ = tx.send_blocking(Ok(format!(
                    "Appended {count} continuation sections (~{total_mins:.1} min); crossfading next."
                )));
                return;
            }
        }

        // Replace mode (or nothing currently playing): start section 0 immediately.
        let opening = sections[0].clone();
        let first_secs = (opening.minutes * 60.0).round().max(15.0) as u64;
        {
            let mut st = self.state.borrow_mut();
            st.queue = Some(ActiveQueue {
                sections,
                index: 0,
                ends_at: if count > 1 || st.prefs.auto_evolve {
                    Some(Instant::now() + Duration::from_secs(first_secs))
                } else {
                    None
                },
                auto_evolve_requested_for_len: 0,
            });
            st.active_title = opening.title.clone();
            st.followed_code = Some(opening.code.clone());
            record_section_started(&mut st, &opening.title, &opening.code, false);
        }

        self.title_entry.set_text(&opening.title);
        self.editor.set_text(&opening.code);
        self.refresh_bpm_badge();
        self.refresh_queue_ui();

        let style = if self.state.borrow().playback == PlaybackState::Playing {
            TransitionKind::Blend
        } else {
            TransitionKind::Cut
        };
        self.engine.play(&opening.code, style, None, move |res| match res {
            Ok(()) => {
                let _ = tx.send_blocking(Ok(format!(
                    "Queued {count} sections (~{total_mins:.1} min) and started \"{}\".",
                    opening.title
                )));
            }
            Err(err) => {
                let _ = tx.send_blocking(Err(format!("Failed starting set: {err}")));
            }
        });
    }

    // ── Dialogs ──────────────────────────────────────────────────────────────

    fn show_model_dialog(self: &Rc<Self>) {
        let (heading, body) = {
            let st = self.state.borrow();
            if let Some(m) = st.model.as_ref() {
                (
                    omui::tr("Local AI DJ Connected"),
                    omui::trf(
                        "Model: {}\nEndpoint: {}\nContext window: {} tokens\n\nAlgorave uses your local model by default (`omarchy models` or shared local llama-server on 127.0.0.1:9931 / 8080). If no local model is running, it falls back to your default Omarchy agent (`omarchy default agent`).",
                        &[&m.display_name, &m.url, &m.context],
                    ),
                )
            } else if let Some(agent) = st.default_agent.as_ref() {
                let name = agent.display_name();
                (
                    omui::tr("Omarchy Default Agent Active"),
                    omui::trf(
                        "Fallback agent: {} (`omarchy default agent`)\n\nNo local model server is running right now, so Algorave automatically uses your default Omarchy agent to DJ live via the `algorave` CLI.\n\nTo use a local model instead, run:\n  omarchy models use best text\n\nor start a local OpenAI-compatible server on http://127.0.0.1:9931.",
                        &[&name],
                    ),
                )
            } else {
                let reason = st.model_error.clone().unwrap_or_else(|| omui::tr("No local chat model detected."));
                (
                    omui::tr("AI DJ & External Agent Setup"),
                    omui::trf(
                        "{}\n\nOption 1 — Local model (used by default when running):\n  omarchy models use best text\n(or run any local OpenAI-compatible llama-server on http://127.0.0.1:9931 / ALGORAVE_LLM_URL).\n\nOption 2 — Default Omarchy agent (automatic fallback):\n  omarchy default agent <agy|claude|codex|opencode|pi>\n\nOption 3 — Drive Algorave from any coding agent:\n  algorave skill install\n\nPresets, offline vibe matching, and live Strudel editing work even with no model.",
                        &[&reason],
                    ),
                )
            }
        };

        let dialog = Dialog::new(Some(&heading), Some(&body));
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
            let _ = tx.send_blocking(Ok(studio.state_json_for_agent()));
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
                        let _ = tx.send_blocking(Ok(json!({ "valid": problems.is_empty(), "problems": problems })));
                    }
                    Err(e) => {
                        let _ = tx.send_blocking(Err(e));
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
            let cycles = req.get("cycles").and_then(Value::as_u64).map(|n| n.clamp(1, 32) as u32);
            let msg = with_studio_on_main(studio_key, move |studio, tx| {
                studio.agent_play_pattern(code, title, transition, cycles, tx);
            })?;
            let state = with_studio_on_main(studio_key, |studio, tx| {
                let _ = tx.send_blocking(Ok(studio.state_json_for_agent()));
            })?;
            Ok(json!({ "message": msg, "state": state }))
        }
        "queue" => {
            let mode = match req.get("mode").and_then(Value::as_str) {
                Some("append") => QueueMode::Append,
                _ => QueueMode::Replace,
            };
            let arr = req
                .get("sections")
                .and_then(Value::as_array)
                .ok_or_else(|| "queue requires a `sections` array".to_string())?;
            if arr.is_empty() || arr.len() > 8 {
                return Err("queue requires between 1 and 8 sections".to_string());
            }
            let mut sections = Vec::with_capacity(arr.len());
            for (idx, item) in arr.iter().enumerate() {
                let code = item
                    .get("code")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| format!("Section {} is missing `code`", idx + 1))?;
                let title = item
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("Section {}", idx + 1));
                let minutes = item.get("minutes").and_then(Value::as_f64).unwrap_or(2.0).clamp(0.5, 15.0);
                sections.push(SetSectionSpec { code: code.to_string(), title, minutes });
            }
            let msg = with_studio_on_main(studio_key, move |studio, tx| {
                studio.agent_queue_set(sections, mode, tx);
            })?;
            let state = with_studio_on_main(studio_key, |studio, tx| {
                let _ = tx.send_blocking(Ok(studio.state_json_for_agent()));
            })?;
            Ok(json!({ "message": msg, "state": state }))
        }
        "sleep" => {
            let pre_state = with_studio_on_main(studio_key, |studio, tx| {
                let _ = tx.send_blocking(Ok(studio.state_json_for_agent()));
            })?;
            if pre_state.get("playbackState").and_then(Value::as_str) == Some("stopped") {
                return Err(
                    "Nothing is playing right now — run `algorave play` first before `algorave sleep`.".to_string()
                );
            }
            let req_bars = req.get("bars").and_then(Value::as_u64).map(|b| b as u32);
            let req_secs = req.get("seconds").and_then(Value::as_f64);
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
                let _ = tx.send_blocking(Ok(()));
            });

            let note_tick = note.clone();
            let (slept_secs, wake) = ctrl.wait_for(target_secs, |rem| {
                let status_text = format_sleep_status("External DJ", rem, resolved_bars, &note_tick);
                glib::MainContext::default().invoke(move || {
                    if let Some(s) = LIVE_STUDIOS.with(|m| m.borrow().get(&studio_key).and_then(Weak::upgrade)) {
                        s.next_change_btn.set_visible(true);
                        s.dj_status_label.set_label(&status_text);
                    }
                });
            });

            let post_state = with_studio_on_main(studio_key, |studio, tx| {
                studio.state.borrow_mut().external_sleep_control = None;
                studio.next_change_btn.set_visible(false);
                let _ = tx.send_blocking(Ok(studio.state_json_for_agent()));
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
            let _ = tx.send_blocking(Ok(json!({ "message": "Stopped playback." })));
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
    if st.set_log.len() > MAX_SET_LOG {
        st.set_log.remove(0);
    }
    st.manual_edit_since_last_tool = manual_edit;
    push_recent_title(&mut st.recent_titles, clean_title);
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

fn push_recent_title(recent: &mut Vec<String>, title: &str) {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return;
    }
    if recent.last().map(String::as_str) == Some(trimmed) {
        return;
    }
    recent.push(trimmed.to_string());
    if recent.len() > MAX_HISTORY_TITLES {
        recent.remove(0);
    }
}
