//! Headless WebKitGTK 6 Strudel/Superdough audio engine host and Rust <-> JS bridge.
//!
//! Runs Strudel + Superdough inside a hidden 1x1 `webkit6::WebView` on the secure custom
//! scheme `algorave://app/` with `media-playback-requires-user-gesture = false` so audio
//! starts immediately with zero browser autoplay friction.
//!
//! When built with `--features qa` or when `ALGORAVE_FAKE_AUDIO=1` is set, uses a silent
//! deterministic in-process fake so headless Broadway QA never plays sound on the desktop.

use crate::agent::TransitionKind;
use crate::samples::{ORIGIN, SampleCache};
use gtk::{gio, glib, prelude::*};
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Once, mpsc};
use webkit6::prelude::*;

static SCHEME_REGISTERED: Once = Once::new();
static NEXT_SCHEME_REQ_ID: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static PENDING_SCHEME_REQS: RefCell<HashMap<u64, webkit6::URISchemeRequest>> = RefCell::new(HashMap::new());
}

struct SchemeReplyToken(Option<u64>);

impl SchemeReplyToken {
    fn finish(mut self, res: Result<crate::samples::AssetResponse, String>) {
        if let Some(id) = self.0.take() {
            glib::MainContext::default().invoke_with_priority(glib::Priority::DEFAULT, move || {
                let req = PENDING_SCHEME_REQS.with(|m| m.borrow_mut().remove(&id));
                if let Some(req) = req {
                    match res {
                        Ok(asset) => finish_scheme_ok(&req, glib::Bytes::from_owned(asset.bytes), asset.mime),
                        Err(why) => {
                            let mut err = glib::Error::new(gio::IOErrorEnum::NotFound, &why);
                            req.finish_error(&mut err);
                        }
                    }
                }
            });
        }
    }
}

impl Drop for SchemeReplyToken {
    fn drop(&mut self) {
        if let Some(id) = self.0.take() {
            glib::MainContext::default().invoke_with_priority(glib::Priority::DEFAULT, move || {
                let req = PENDING_SCHEME_REQS.with(|m| m.borrow_mut().remove(&id));
                if let Some(req) = req {
                    let mut err = glib::Error::new(gio::IOErrorEnum::Failed, "Asset loader cancelled");
                    req.finish_error(&mut err);
                }
            });
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlaybackState {
    Stopped,
    Loading,
    Playing,
    Transitioning,
    Error,
}

impl PlaybackState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::Loading => "loading",
            Self::Playing => "playing",
            Self::Transitioning => "transitioning",
            Self::Error => "error",
        }
    }

    pub fn from_str(raw: &str) -> Self {
        match raw {
            "loading" => Self::Loading,
            "playing" => Self::Playing,
            "transitioning" => Self::Transitioning,
            "error" => Self::Error,
            _ => Self::Stopped,
        }
    }

    pub fn is_active(&self) -> bool {
        matches!(self, Self::Loading | Self::Playing | Self::Transitioning)
    }
}

#[derive(Clone, Debug)]
pub struct AudioFrame {
    pub spectrum: Vec<u8>,
    pub waveform: Vec<u8>,
    pub cycle: f64,
    pub ranges: Vec<(usize, usize)>,
}

#[derive(Clone, Debug)]
pub enum EngineEvent {
    Ready,
    State { playback: PlaybackState, active_code: String, error: Option<String>, cycle: f64 },
    Frame(AudioFrame),
    Error(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlayConfirmation {
    pub playback: PlaybackState,
    pub active_code: String,
    pub cycle: f64,
    pub cps: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ValidateAndPlayOutcome {
    Played(PlayConfirmation),
    Rejected(Vec<String>),
}

type ReplyCb = Box<dyn FnOnce(Result<Value, String>)>;
type EventCb = Rc<dyn Fn(EngineEvent)>;

pub struct AudioEngine {
    /// Hidden 1x1 widget mounted in the window so WebKit runs AudioWorklet at full priority.
    pub host_widget: gtk::Widget,
    mode: EngineMode,
    next_id: Cell<u64>,
    pending: Rc<RefCell<HashMap<u64, ReplyCb>>>,
    on_event: EventCb,
    state: Rc<RefCell<EngineSnapshot>>,
    ready: Rc<Cell<bool>>,
}

struct EngineSnapshot {
    playback: PlaybackState,
    active_code: String,
    cycle: f64,
    cps: f64,
}

enum EngineMode {
    WebKit { view: webkit6::WebView },
    SilentFake,
}

fn use_silent_fake() -> bool {
    cfg!(feature = "qa") || std::env::var("ALGORAVE_FAKE_AUDIO").is_ok_and(|v| v == "1")
}

/// Locates the user's native PipeWire socket (`$PIPEWIRE_RUNTIME_DIR` / `$XDG_RUNTIME_DIR/pipewire-0`).
fn pipewire_socket_path() -> Option<PathBuf> {
    let runtime = std::env::var_os("PIPEWIRE_RUNTIME_DIR").or_else(|| std::env::var_os("XDG_RUNTIME_DIR"))?;
    let name = std::env::var_os("PIPEWIRE_REMOTE").filter(|s| !s.is_empty()).unwrap_or_else(|| "pipewire-0".into());
    let path = PathBuf::from(runtime).join(name);
    path.exists().then_some(path)
}

/// Configures WebKitGTK's GStreamer WebAudio pipeline before GTK/WebKit spawns worker threads.
///
/// On PipeWire DSP filter-chain sinks (such as Asahi MacBook Pro's `j316-convolver`), two
/// WebKitGTK 2.54 bugs break default playback:
/// 1. `AudioDestination::maxChannelCount()` queries scalar `channels` caps and gets `0` against
///    PipeWire's int-range caps, breaking Superdough's destination setup.
/// 2. `pulsesink` via `pipewire-pulse` runs with 50ms `buffer-time` and 20ms skew-slaving, which
///    continuously resets against high-latency DSP sinks and outputs silence.
///
/// Promoting native `pipewiresink` (and exposing the PipeWire socket inside WebKit's sandbox)
/// delivers a single direct, zero-dropout native PipeWire stream.
pub fn configure_audio_env() {
    if use_silent_fake() {
        return;
    }
    // SAFETY: Called once from `main()` before GTK, WebKit, or any worker threads are started.
    unsafe {
        if std::env::var_os("WEBKIT_GST_MAX_NUMBER_OF_AUDIO_OUTPUT_CHANNELS").is_none() {
            std::env::set_var("WEBKIT_GST_MAX_NUMBER_OF_AUDIO_OUTPUT_CHANNELS", "2");
        }
        if pipewire_socket_path().is_some() {
            match std::env::var("GST_PLUGIN_FEATURE_RANK") {
                Ok(existing) if !existing.trim().is_empty() => {
                    if !existing.contains("pipewiresink") {
                        std::env::set_var("GST_PLUGIN_FEATURE_RANK", format!("{existing},pipewiresink:MAX"));
                    }
                }
                _ => {
                    std::env::set_var("GST_PLUGIN_FEATURE_RANK", "pipewiresink:MAX");
                }
            }
        }
    }
}

const SAMPLE_WORKERS: usize = 6;

fn finish_scheme_ok(req: &webkit6::URISchemeRequest, bytes: glib::Bytes, mime: &str) {
    let len = bytes.len() as i64;
    let stream = gio::MemoryInputStream::from_bytes(&bytes);
    let resp = webkit6::URISchemeResponse::new(&stream, len);
    resp.set_status(200, Some("OK"));
    resp.set_content_type(mime);
    let headers = webkit6::soup::MessageHeaders::new(webkit6::soup::MessageHeadersType::Response);
    headers.append("Access-Control-Allow-Origin", "*");
    resp.set_http_headers(headers);
    req.finish_with_response(&resp);
}

fn extract_origin_path(uri: &str) -> Option<&str> {
    let rest = uri.strip_prefix(ORIGIN)?;
    if rest.is_empty() {
        Some("/")
    } else if rest.starts_with('/') || rest.starts_with('?') || rest.starts_with('#') {
        Some(rest)
    } else {
        None
    }
}

fn register_algorave_scheme(cache: Arc<SampleCache>) {
    SCHEME_REGISTERED.call_once(move || {
        let ctx = webkit6::WebContext::default().expect("WebKit default context");
        if let Some(pw_sock) = pipewire_socket_path() {
            ctx.add_path_to_sandbox(&pw_sock, false);
        }

        // Bounded worker pool for disk/network sample resolution (embedded assets serve synchronously zero-copy).
        let (job_tx, job_rx) = mpsc::channel::<(String, SchemeReplyToken)>();
        let job_rx = Arc::new(Mutex::new(job_rx));
        for idx in 0..SAMPLE_WORKERS {
            let rx = Arc::clone(&job_rx);
            let cache_worker = Arc::clone(&cache);
            let _ = std::thread::Builder::new().name(format!("algorave-sample-{idx}")).spawn(move || {
                loop {
                    let job = { rx.lock().unwrap_or_else(|e| e.into_inner()).recv() };
                    let Ok((path, token)) = job else { break };
                    let res = cache_worker.resolve(&path);
                    token.finish(res);
                }
            });
        }

        ctx.register_uri_scheme("algorave", move |req| {
            let uri = req.uri().map(|u| u.to_string()).unwrap_or_default();
            let Some(path) = extract_origin_path(&uri).map(str::to_owned) else {
                let mut err = glib::Error::new(gio::IOErrorEnum::PermissionDenied, "Untrusted algorave URI origin");
                req.finish_error(&mut err);
                return;
            };
            if let Some((bytes, mime)) = SampleCache::resolve_embedded(&path) {
                finish_scheme_ok(req, glib::Bytes::from_static(bytes), mime);
                return;
            }
            let id = NEXT_SCHEME_REQ_ID.fetch_add(1, Ordering::Relaxed);
            PENDING_SCHEME_REQS.with(|m| {
                m.borrow_mut().insert(id, req.clone());
            });
            if job_tx.send((path, SchemeReplyToken(Some(id)))).is_err() {
                PENDING_SCHEME_REQS.with(|m| {
                    m.borrow_mut().remove(&id);
                });
                let mut err = glib::Error::new(gio::IOErrorEnum::Failed, "Sample worker pool stopped");
                req.finish_error(&mut err);
            }
        });
        if let Some(sec) = ctx.security_manager() {
            sec.register_uri_scheme_as_secure("algorave");
            sec.register_uri_scheme_as_cors_enabled("algorave");
        }
    });
}

impl AudioEngine {
    pub fn new(on_event: impl Fn(EngineEvent) + 'static) -> Rc<Self> {
        let on_event: EventCb = Rc::new(on_event);
        let pending: Rc<RefCell<HashMap<u64, ReplyCb>>> = Rc::new(RefCell::new(HashMap::new()));
        let state = Rc::new(RefCell::new(EngineSnapshot {
            playback: PlaybackState::Stopped,
            active_code: String::new(),
            cycle: 0.0,
            cps: 0.5,
        }));
        let ready = Rc::new(Cell::new(false));

        if use_silent_fake() {
            let dummy = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            dummy.set_size_request(0, 0);
            dummy.set_visible(false);
            let ready_init = ready.clone();
            let engine = Rc::new(Self {
                host_widget: dummy.upcast(),
                mode: EngineMode::SilentFake,
                next_id: Cell::new(1),
                pending,
                on_event: on_event.clone(),
                state,
                ready,
            });
            glib::idle_add_local_once(move || {
                ready_init.set(true);
                on_event(EngineEvent::Ready);
            });
            return engine;
        }

        let cache = Arc::new(SampleCache::open_default());
        register_algorave_scheme(cache);

        let session = webkit6::NetworkSession::new_ephemeral();
        let manager = webkit6::UserContentManager::new();
        let view = webkit6::WebView::builder().network_session(&session).user_content_manager(&manager).build();

        if let Some(settings) = webkit6::prelude::WebViewExt::settings(&view) {
            settings.set_enable_javascript(true);
            settings.set_enable_webaudio(true);
            settings.set_enable_media(true);
            settings.set_enable_mediasource(true);
            settings.set_media_playback_requires_user_gesture(false);
            settings.set_enable_developer_extras(false);
            settings.set_enable_back_forward_navigation_gestures(false);
        }

        // Keep WebView tiny and non-interactive inside the native GTK window.
        view.set_size_request(1, 1);
        view.set_can_focus(false);
        view.set_can_target(false);
        view.set_opacity(0.0);

        // Block any navigation away from algorave://app.
        view.connect_decide_policy(|_v, decision, kind| {
            if kind != webkit6::PolicyDecisionType::NavigationAction {
                return false;
            }
            if let Some(nav) =
                decision.downcast_ref::<webkit6::NavigationPolicyDecision>().and_then(|d| d.navigation_action())
                && let Some(uri) = nav.request().and_then(|r| r.uri())
                && extract_origin_path(&uri).is_none()
            {
                decision.ignore();
                return true;
            }
            false
        });

        let pending_rx = pending.clone();
        let on_event_rx = on_event.clone();
        let state_rx = state.clone();
        let ready_rx = ready.clone();
        let rapid_crashes = Rc::new(Cell::new(0u32));
        let rapid_crashes_rx = rapid_crashes.clone();
        manager.register_script_message_handler("algorave", None);
        manager.connect_script_message_received(Some("algorave"), move |_mgr, value| {
            let raw = value.to_str();
            let Ok(parsed) = serde_json::from_str::<Value>(&raw) else {
                return;
            };
            handle_js_message(parsed, &pending_rx, &state_rx, &ready_rx, &rapid_crashes_rx, &on_event_rx);
        });

        // Recover cleanly if the WebKit WebProcess crashes or hits memory limits: fail all
        // pending callbacks instead of wedging callers, reset ready/playback state, and reload.
        {
            let pending_term = pending.clone();
            let state_term = state.clone();
            let ready_term = ready.clone();
            let on_event_term = on_event.clone();
            let rapid_crashes_term = rapid_crashes.clone();
            view.connect_web_process_terminated(move |wv, reason| {
                handle_web_process_terminated(reason, &pending_term, &state_term, &ready_term, &on_event_term);
                let count = rapid_crashes_term.get().saturating_add(1);
                rapid_crashes_term.set(count);
                let weak_view = wv.downgrade();
                let reload = move || {
                    if let Some(v) = weak_view.upgrade() {
                        v.load_uri(&format!("{ORIGIN}/index.html"));
                    }
                };
                if count == 1 {
                    glib::idle_add_local_once(reload);
                } else {
                    let delay_ms = u64::from(count.min(6)) * 500;
                    glib::timeout_add_local_once(std::time::Duration::from_millis(delay_ms), reload);
                }
            });
        }

        view.load_uri(&format!("{ORIGIN}/index.html"));

        Rc::new(Self {
            host_widget: view.clone().upcast(),
            mode: EngineMode::WebKit { view },
            next_id: Cell::new(1),
            pending,
            on_event,
            state,
            ready,
        })
    }

    pub fn validate(&self, code: &str, cb: impl FnOnce(Result<Vec<String>, String>) + 'static) {
        match &self.mode {
            EngineMode::SilentFake => {
                let res = fake_validate_pattern(code);
                cb(Ok(res));
            }
            EngineMode::WebKit { .. } => {
                self.send_cmd(json!({ "cmd": "validate", "code": code }), move |reply| match reply {
                    Ok(val) => {
                        let ok = val.get("ok").and_then(Value::as_bool).unwrap_or(false);
                        if ok {
                            cb(Ok(Vec::new()));
                        } else {
                            let problems = val
                                .get("problems")
                                .and_then(Value::as_array)
                                .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect::<Vec<_>>())
                                .unwrap_or_else(|| vec!["Pattern failed validation.".to_string()]);
                            cb(Ok(problems));
                        }
                    }
                    Err(e) => cb(Err(e)),
                });
            }
        }
    }

    pub fn validate_and_play(
        &self,
        code: &str,
        style: TransitionKind,
        cycles: Option<u32>,
        cb: impl FnOnce(Result<ValidateAndPlayOutcome, String>) + 'static,
    ) {
        match &self.mode {
            EngineMode::SilentFake => {
                let problems = fake_validate_pattern(code);
                if !problems.is_empty() {
                    // Reject without disturbing active playback state.
                    cb(Ok(ValidateAndPlayOutcome::Rejected(problems)));
                    return;
                }
                let conf = {
                    let mut snap = self.state.borrow_mut();
                    snap.playback = PlaybackState::Playing;
                    snap.active_code = code.to_string();
                    snap.cycle += 1.0;
                    PlayConfirmation {
                        playback: snap.playback.clone(),
                        active_code: snap.active_code.clone(),
                        cycle: snap.cycle,
                        cps: snap.cps,
                    }
                };
                (self.on_event)(EngineEvent::State {
                    playback: conf.playback.clone(),
                    active_code: conf.active_code.clone(),
                    error: None,
                    cycle: conf.cycle,
                });
                for step in [0.0, 0.2, 0.4] {
                    (self.on_event)(EngineEvent::Frame(deterministic_qa_frame(conf.cycle + step)));
                }
                cb(Ok(ValidateAndPlayOutcome::Played(conf)));
            }
            EngineMode::WebKit { .. } => {
                let mut payload = json!({
                    "cmd": "validate_and_play",
                    "code": code,
                    "style": style.as_str(),
                });
                if let Some(c) = cycles {
                    payload["cycles"] = json!(c);
                }
                let state = self.state.clone();
                let fallback_code = code.to_string();
                self.send_cmd(payload, move |reply| match reply {
                    Ok(val) => cb(Ok(parse_validate_and_play_reply(&val, &fallback_code, &state))),
                    Err(e) => cb(Err(e)),
                });
            }
        }
    }

    pub fn play(
        &self,
        code: &str,
        style: TransitionKind,
        cycles: Option<u32>,
        cb: impl FnOnce(Result<(), String>) + 'static,
    ) {
        match &self.mode {
            EngineMode::SilentFake => {
                let problems = fake_validate_pattern(code);
                if !problems.is_empty() {
                    let msg = problems.join("; ");
                    (self.on_event)(EngineEvent::State {
                        playback: PlaybackState::Error,
                        active_code: String::new(),
                        error: Some(msg.clone()),
                        cycle: 0.0,
                    });
                    cb(Err(msg));
                    return;
                }
                {
                    let mut snap = self.state.borrow_mut();
                    snap.playback = PlaybackState::Playing;
                    snap.active_code = code.to_string();
                    snap.cycle += 1.0;
                }
                let snap = self.state.borrow();
                let cycle = snap.cycle;
                (self.on_event)(EngineEvent::State {
                    playback: PlaybackState::Playing,
                    active_code: snap.active_code.clone(),
                    error: None,
                    cycle,
                });
                // Emit deterministic silent visual frames so QA screenshots show the settled
                // harmonic spectrum, peak-hold glints, and oscilloscope without an AudioContext.
                for step in [0.0, 0.2, 0.4] {
                    (self.on_event)(EngineEvent::Frame(deterministic_qa_frame(cycle + step)));
                }
                cb(Ok(()));
            }
            EngineMode::WebKit { .. } => {
                let mut payload = json!({
                    "cmd": "play",
                    "code": code,
                    "style": style.as_str(),
                });
                if let Some(c) = cycles {
                    payload["cycles"] = json!(c);
                }
                self.send_cmd(payload, move |reply| match reply {
                    Ok(_) => cb(Ok(())),
                    Err(e) => cb(Err(e)),
                });
            }
        }
    }

    pub fn stop(&self) {
        match &self.mode {
            EngineMode::SilentFake => {
                {
                    let mut snap = self.state.borrow_mut();
                    snap.playback = PlaybackState::Stopped;
                    snap.active_code.clear();
                }
                (self.on_event)(EngineEvent::State {
                    playback: PlaybackState::Stopped,
                    active_code: String::new(),
                    error: None,
                    cycle: 0.0,
                });
            }
            EngineMode::WebKit { .. } => {
                self.send_cmd(json!({ "cmd": "stop" }), |_| {});
            }
        }
    }

    pub fn set_ambient(&self, rain: f64, brown: f64, pink: f64, white: f64) {
        if matches!(self.mode, EngineMode::WebKit { .. }) && self.ready.get() {
            self.send_cmd(
                json!({
                    "cmd": "set_ambient",
                    "ambient": { "rain": rain, "brown": brown, "pink": pink, "white": white }
                }),
                |_| {},
            );
        }
    }

    pub fn set_master_gain(&self, gain: f64) {
        if matches!(self.mode, EngineMode::WebKit { .. }) && self.ready.get() {
            self.send_cmd(json!({ "cmd": "set_master_gain", "gain": gain }), |_| {});
        }
    }

    pub fn set_visible(&self, visible: bool) {
        if matches!(self.mode, EngineMode::WebKit { .. }) && self.ready.get() {
            self.send_cmd(json!({ "cmd": "set_visible", "visible": visible }), |_| {});
        }
    }

    fn send_cmd(&self, mut payload: Value, cb: impl FnOnce(Result<Value, String>) + 'static) {
        let EngineMode::WebKit { view } = &self.mode else {
            cb(Ok(json!({})));
            return;
        };
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        payload["id"] = json!(id);
        self.pending.borrow_mut().insert(id, Box::new(cb));

        let js_obj = encode_js_object_literal(&payload);
        let script = format!("Boolean(window.__algorave && (window.__algorave.command({js_obj}), true))");
        let pending_err = self.pending.clone();
        view.evaluate_javascript(&script, None, None, gio::Cancellable::NONE, move |res| match res {
            Ok(val) if val.to_boolean() => {}
            Ok(_) => {
                let cb = pending_err.borrow_mut().remove(&id);
                if let Some(cb) = cb {
                    cb(Err("Audio engine is restarting; try again shortly.".to_string()));
                }
            }
            Err(err) => {
                let cb = pending_err.borrow_mut().remove(&id);
                if let Some(cb) = cb {
                    cb(Err(format!("WebKit JS bridge error: {err}")));
                }
            }
        });
    }
}

/// Encodes a JSON value directly as a safe JavaScript expression literal without
/// double-JSON-string escaping or an extra `JSON.parse()` call on the JS side.
fn encode_js_object_literal(value: &Value) -> String {
    value.to_string().replace('\u{2028}', "\\u2028").replace('\u{2029}', "\\u2029")
}

fn parse_validate_and_play_reply(
    val: &Value,
    fallback_code: &str,
    state: &Rc<RefCell<EngineSnapshot>>,
) -> ValidateAndPlayOutcome {
    if val.get("valid").and_then(Value::as_bool) == Some(false) {
        let problems = val
            .get("problems")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect::<Vec<_>>())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| vec!["Pattern failed validation.".to_string()]);
        return ValidateAndPlayOutcome::Rejected(problems);
    }
    let playback = PlaybackState::from_str(val.get("playbackState").and_then(Value::as_str).unwrap_or("playing"));
    let active_code = val.get("activeCode").and_then(Value::as_str).unwrap_or(fallback_code).to_string();
    let cycle = val.get("cycle").and_then(Value::as_f64).unwrap_or(0.0);
    let cps = val.get("cps").and_then(Value::as_f64).unwrap_or(0.5);
    {
        let mut snap = state.borrow_mut();
        snap.playback = playback.clone();
        snap.active_code = active_code.clone();
        snap.cycle = cycle;
        snap.cps = cps;
    }
    ValidateAndPlayOutcome::Played(PlayConfirmation { playback, active_code, cycle, cps })
}

fn handle_web_process_terminated(
    reason: webkit6::WebProcessTerminationReason,
    pending: &Rc<RefCell<HashMap<u64, ReplyCb>>>,
    state: &Rc<RefCell<EngineSnapshot>>,
    ready: &Rc<Cell<bool>>,
    on_event: &EventCb,
) -> String {
    let reason_label = match reason {
        webkit6::WebProcessTerminationReason::Crashed => "WebKit audio process crashed",
        webkit6::WebProcessTerminationReason::ExceededMemoryLimit => "WebKit audio process exceeded memory limit",
        webkit6::WebProcessTerminationReason::TerminatedByApi => "WebKit audio process was terminated",
        _ => "WebKit audio process terminated unexpectedly",
    };
    let err_msg = format!("{reason_label}; restarting audio engine.");
    ready.set(false);
    {
        let mut snap = state.borrow_mut();
        snap.playback = PlaybackState::Stopped;
        snap.active_code.clear();
        snap.cycle = 0.0;
    }
    // Drain callbacks before invoking them so re-entrant callers never double-borrow `pending`.
    let callbacks: Vec<ReplyCb> = pending.borrow_mut().drain().map(|(_, cb)| cb).collect();
    for cb in callbacks {
        cb(Err(err_msg.clone()));
    }
    on_event(EngineEvent::State {
        playback: PlaybackState::Stopped,
        active_code: String::new(),
        error: Some(err_msg.clone()),
        cycle: 0.0,
    });
    err_msg
}

fn handle_js_message(
    msg: Value,
    pending: &Rc<RefCell<HashMap<u64, ReplyCb>>>,
    state: &Rc<RefCell<EngineSnapshot>>,
    ready: &Rc<Cell<bool>>,
    rapid_crashes: &Rc<Cell<u32>>,
    on_event: &EventCb,
) {
    let kind = msg.get("type").and_then(Value::as_str).unwrap_or("");
    match kind {
        "ready" => {
            ready.set(true);
            rapid_crashes.set(0);
            on_event(EngineEvent::Ready);
        }
        "reply" => {
            let Some(id) = msg.get("id").and_then(Value::as_u64) else {
                return;
            };
            // Drop the RefMut before invoking `cb`, since callbacks commonly chain another command.
            let cb = pending.borrow_mut().remove(&id);
            if let Some(cb) = cb {
                let ok = msg.get("ok").and_then(Value::as_bool).unwrap_or(false);
                if ok {
                    cb(Ok(msg.get("data").cloned().unwrap_or(Value::Null)));
                } else {
                    let err = msg.get("error").and_then(Value::as_str).unwrap_or("Audio command failed.").to_string();
                    cb(Err(err));
                }
            }
        }
        "state" => {
            let playback =
                PlaybackState::from_str(msg.get("playbackState").and_then(Value::as_str).unwrap_or("stopped"));
            let active_code = msg.get("activeCode").and_then(Value::as_str).unwrap_or("").to_string();
            let error = msg.get("error").and_then(Value::as_str).map(str::to_string);
            let cycle = msg.get("cycle").and_then(Value::as_f64).unwrap_or(0.0);
            let cps = msg.get("cps").and_then(Value::as_f64).unwrap_or(0.5);
            {
                let mut snap = state.borrow_mut();
                snap.playback = playback.clone();
                snap.active_code = active_code.clone();
                snap.cycle = cycle;
                snap.cps = cps;
            }
            on_event(EngineEvent::State { playback, active_code, error, cycle });
        }
        "frame" => {
            let spectrum = msg
                .get("spectrum")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_u64).map(|v| v.min(255) as u8).collect())
                .unwrap_or_default();
            let waveform = msg
                .get("waveform")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_u64).map(|v| v.min(255) as u8).collect())
                .unwrap_or_default();
            let cycle = msg.get("cycle").and_then(Value::as_f64).unwrap_or(0.0);
            let ranges = msg
                .get("ranges")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|pair| {
                            let arr = pair.as_array()?;
                            Some((arr.first()?.as_u64()? as usize, arr.get(1)?.as_u64()? as usize))
                        })
                        .collect()
                })
                .unwrap_or_default();
            on_event(EngineEvent::Frame(AudioFrame { spectrum, waveform, cycle, ranges }));
        }
        "error" => {
            let err = msg.get("error").and_then(Value::as_str).unwrap_or("Unknown audio engine error.").to_string();
            on_event(EngineEvent::Error(err));
        }
        _ => {}
    }
}

/// Generates a deterministic silent telemetry frame for `--features qa` screenshots.
fn deterministic_qa_frame(cycle: f64) -> AudioFrame {
    let phase = cycle * 1.37;
    let spectrum: Vec<u8> = (0..48)
        .map(|i| {
            let u = f64::from(i) / 47.0;
            let bass = (-((u - 0.14) / 0.13).powi(2)).exp() * 0.92;
            let mid = (-((u - 0.44) / 0.18).powi(2)).exp() * 0.72;
            let air = (-((u - 0.76) / 0.15).powi(2)).exp() * 0.48;
            let ripple = 0.82 + 0.18 * (f64::from(i) * 0.65 + phase).sin();
            ((bass + mid + air) * ripple * 240.0).clamp(14.0, 255.0) as u8
        })
        .collect();
    let waveform: Vec<u8> = (0..64)
        .map(|i| {
            let t = f64::from(i) / 63.0 * std::f64::consts::TAU;
            let v = 0.52 * (t * 2.0 + phase).sin()
                + 0.28 * (t * 5.0 - phase * 1.4).sin()
                + 0.16 * (t * 9.0 + phase * 0.7).cos();
            (128.0 + v * 96.0).clamp(0.0, 255.0) as u8
        })
        .collect();
    AudioFrame { spectrum, waveform, cycle, ranges: Vec::new() }
}

/// Deterministic silent validator used under `--features qa` so Broadway QA tests
/// still catch malformed patterns without opening an AudioContext or making sound.
fn fake_validate_pattern(code: &str) -> Vec<String> {
    let trimmed = code.trim();
    if trimmed.is_empty() {
        return vec!["Pattern is empty.".to_string()];
    }
    if trimmed.contains("const ") || trimmed.contains("let ") || trimmed.contains("setcpm(") || trimmed.contains("$:") {
        return vec!["Pattern must be a single pure Strudel expression (no const/let/setcpm/$:).".to_string()];
    }
    if trimmed.contains("sawtoth") {
        return vec!["Unknown sound names: \"sawtoth\" (did you mean \"sawtooth\"?)".to_string()];
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn extract_origin_path_allows_only_exact_algorave_app_origin() {
        assert_eq!(extract_origin_path("algorave://app"), Some("/"));
        assert_eq!(extract_origin_path("algorave://app/"), Some("/"));
        assert_eq!(extract_origin_path("algorave://app/index.html"), Some("/index.html"));
        assert_eq!(extract_origin_path("algorave://app/samples/dirt/bd/a.wav?v=1"), Some("/samples/dirt/bd/a.wav?v=1"));
        assert_eq!(extract_origin_path("algorave://app.evil.com/index.html"), None);
        assert_eq!(extract_origin_path("algorave://evil/index.html"), None);
        assert_eq!(extract_origin_path("https://example.com/"), None);
    }

    #[test]
    fn encode_js_object_literal_avoids_double_json_and_escapes_line_separators() {
        let payload = json!({
            "id": 7,
            "cmd": "validate_and_play",
            "code": "s(\"bd*4\")\u{2028}\u{2029}",
            "style": "blend",
        });
        let encoded = encode_js_object_literal(&payload);
        assert!(encoded.starts_with('{') && encoded.ends_with('}'));
        assert!(!encoded.contains('\u{2028}'));
        assert!(!encoded.contains('\u{2029}'));
        assert!(encoded.contains("\\u2028"));
        assert!(encoded.contains("\\u2029"));
        // Single-encoded JSON object parses back directly to the original Value.
        let roundtrip: Value = serde_json::from_str(&encoded).unwrap();
        assert_eq!(roundtrip, payload);
    }

    #[test]
    fn parse_validate_and_play_reply_handles_played_and_rejected_without_disrupting_active_state() {
        let state = Rc::new(RefCell::new(EngineSnapshot {
            playback: PlaybackState::Stopped,
            active_code: String::new(),
            cycle: 0.0,
            cps: 0.5,
        }));

        let played_reply = json!({
            "valid": true,
            "ok": true,
            "playbackState": "playing",
            "activeCode": "s(\"bd*4\").cpm(132/4)",
            "cycle": 12.5,
            "cps": 0.5,
        });
        let outcome = parse_validate_and_play_reply(&played_reply, "fallback", &state);
        assert_eq!(
            outcome,
            ValidateAndPlayOutcome::Played(PlayConfirmation {
                playback: PlaybackState::Playing,
                active_code: "s(\"bd*4\").cpm(132/4)".to_string(),
                cycle: 12.5,
                cps: 0.5,
            })
        );
        assert_eq!(state.borrow().playback, PlaybackState::Playing);
        assert_eq!(state.borrow().active_code, "s(\"bd*4\").cpm(132/4)");

        // Rejection must NOT clobber the active playing snapshot.
        let rejected_reply = json!({
            "valid": false,
            "ok": false,
            "problems": ["Unknown sound names: \"sawtoth\" (did you mean \"sawtooth\"?)"],
        });
        let rejected = parse_validate_and_play_reply(&rejected_reply, "note(\"c2\").s(\"sawtoth\")", &state);
        assert_eq!(
            rejected,
            ValidateAndPlayOutcome::Rejected(vec![
                "Unknown sound names: \"sawtoth\" (did you mean \"sawtooth\"?)".to_string()
            ])
        );
        assert_eq!(state.borrow().playback, PlaybackState::Playing);
        assert_eq!(state.borrow().active_code, "s(\"bd*4\").cpm(132/4)");
    }

    #[test]
    fn web_process_termination_fails_all_pending_callbacks_and_resets_ready_state() {
        let pending: Rc<RefCell<HashMap<u64, ReplyCb>>> = Rc::new(RefCell::new(HashMap::new()));
        let state = Rc::new(RefCell::new(EngineSnapshot {
            playback: PlaybackState::Playing,
            active_code: "s(\"bd*4\")".to_string(),
            cycle: 8.0,
            cps: 0.5,
        }));
        let ready = Rc::new(Cell::new(true));
        let rapid_crashes = Rc::new(Cell::new(2u32));
        let events: Rc<RefCell<Vec<EngineEvent>>> = Rc::new(RefCell::new(Vec::new()));
        let events_cb = events.clone();
        let on_event: EventCb = Rc::new(move |ev| events_cb.borrow_mut().push(ev));

        let errors: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let err1 = errors.clone();
        let pending_reenter = pending.clone();
        pending.borrow_mut().insert(
            1,
            Box::new(move |res| {
                // Re-entering `pending` from a callback must not panic on RefCell borrow.
                assert!(pending_reenter.borrow().is_empty());
                err1.borrow_mut().push(res.unwrap_err());
            }),
        );
        let err2 = errors.clone();
        pending.borrow_mut().insert(2, Box::new(move |res| err2.borrow_mut().push(res.unwrap_err())));

        let msg = handle_web_process_terminated(
            webkit6::WebProcessTerminationReason::Crashed,
            &pending,
            &state,
            &ready,
            &on_event,
        );
        assert!(msg.contains("crashed"), "unexpected message: {msg}");
        assert!(!ready.get(), "ready should reset to false on crash");
        assert!(pending.borrow().is_empty(), "pending callbacks should be drained");
        assert_eq!(errors.borrow().len(), 2, "both pending callbacks must fail cleanly");
        assert!(errors.borrow().iter().all(|e| e.contains("restarting audio engine")));
        assert_eq!(state.borrow().playback, PlaybackState::Stopped);
        assert!(state.borrow().active_code.is_empty());
        assert!(matches!(
            events.borrow().last(),
            Some(EngineEvent::State { playback: PlaybackState::Stopped, error: Some(e), .. }) if e == &msg
        ));

        // Recovery ready message restores ready flag and resets rapid crash counter.
        handle_js_message(json!({ "type": "ready" }), &pending, &state, &ready, &rapid_crashes, &on_event);
        assert!(ready.get());
        assert_eq!(rapid_crashes.get(), 0);
        assert!(matches!(events.borrow().last(), Some(EngineEvent::Ready)));
    }

    #[test]
    #[ignore = "live: requires GDK_BACKEND=broadway + WEBKIT_DISABLE_DMABUF_RENDERER=1"]
    fn live_webkit_strudel_engine_initializes_and_validates() {
        gtk::init().expect("gtk init on broadway");
        let done = Rc::new(Cell::new(false));
        let ready = Rc::new(Cell::new(false));
        let last_error: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let valid_ok = Rc::new(Cell::new(false));
        let typo_caught = Rc::new(Cell::new(false));
        let main_loop = glib::MainLoop::new(None, false);

        let engine_holder: Rc<RefCell<Option<Rc<AudioEngine>>>> = Rc::new(RefCell::new(None));

        let ready_c = ready.clone();
        let err_c = last_error.clone();
        let holder_c = engine_holder.clone();
        let valid_c = valid_ok.clone();
        let typo_c = typo_caught.clone();
        let done_c = done.clone();
        let loop_c = main_loop.clone();

        let engine = AudioEngine::new(move |ev| match ev {
            EngineEvent::Ready => {
                ready_c.set(true);
                if let Some(eng) = holder_c.borrow().clone() {
                    let eng2 = eng.clone();
                    let valid_c2 = valid_c.clone();
                    let typo_c2 = typo_c.clone();
                    let done_c2 = done_c.clone();
                    let err_c2 = err_c.clone();
                    let loop_c2 = loop_c.clone();
                    eng.validate(
                        r#"stack(s("bd*4").bank("RolandTR909").gain(.85), note("c2 eb2").s("sawtooth")).cpm(132/4)"#,
                        move |res| {
                            match res {
                                Ok(probs) if probs.is_empty() => valid_c2.set(true),
                                Ok(probs) => *err_c2.borrow_mut() = Some(format!("valid pattern rejected: {probs:?}")),
                                Err(e) => *err_c2.borrow_mut() = Some(format!("validate error: {e}")),
                            }
                            eng2.validate(r#"note("c2").s("sawtoth")"#, move |res2| {
                                match res2 {
                                    Ok(probs) if probs.iter().any(|p| p.contains("sawtooth")) => typo_c2.set(true),
                                    other => {
                                        *err_c2.borrow_mut() = Some(format!("expected sawtooth hint, got: {other:?}"))
                                    }
                                }
                                done_c2.set(true);
                                loop_c2.quit();
                            });
                        },
                    );
                }
            }
            EngineEvent::Error(e) => {
                *err_c.borrow_mut() = Some(e);
                done_c.set(true);
                loop_c.quit();
            }
            _ => {}
        });
        *engine_holder.borrow_mut() = Some(engine.clone());

        // Mount hidden WebView in a real window so WebKit executes JS cleanly.
        let win = gtk::Window::builder().default_width(320).default_height(240).build();
        win.set_child(Some(&engine.host_widget));
        win.present();

        let loop_timeout = main_loop.clone();
        glib::timeout_add_seconds_local_once(15, move || {
            loop_timeout.quit();
        });
        main_loop.run();
        win.close();

        let err = last_error.borrow().clone();
        assert!(err.is_none(), "WebKit Strudel engine error: {err:?}");
        assert!(ready.get(), "WebKit Strudel engine did not emit Ready within 15s");
        assert!(done.get(), "Validation callbacks did not complete");
        assert!(valid_ok.get(), "Valid pattern failed Strudel sound audit");
        assert!(typo_caught.get(), "Typo sound was not caught with sawtooth hint");
    }
}
