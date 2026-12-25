//! Pure-Rust local streaming DJ agent over OpenAI-compatible `/chat/completions`.
//! Uses a single minimalist `play` tool (validate + play/crossfade + optional real-time
//! musical hold), Inkling `reasoning_effort` calibration with HTTP 400 fallback, inline
//! `<think>` splitting, sliding-window context trimming, and deterministic tool_call replay.

use crate::http::{self, Abort};
use crate::model::{
    DiscoveredModel, LLM_CONNECT_TIMEOUT, LLM_IDLE_READ_TIMEOUT, LLM_WRITE_TIMEOUT, MAX_CHAT_RESPONSE_BYTES,
    ModelLocator, read_bounded_utf8,
};
use crate::skills::SYSTEM_PROMPT;
use serde::ser::SerializeSeq;
use serde::{Serialize, Serializer};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const MAX_ROUNDS_WITHOUT_SLEEP: usize = 10;
const MAX_ERROR_BODY: usize = 16 * 1024;
pub const DEFAULT_SLEEP_BARS: u32 = 16;

#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub enum WakeReason {
    Elapsed,
    UserNext,
    UserSteer(String),
    AutoEvolveDisabled,
    Stopped,
}

impl WakeReason {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Elapsed => "elapsed",
            Self::UserNext => "user_next",
            Self::UserSteer(_) => "user_steer",
            Self::AutoEvolveDisabled => "auto_evolve_disabled",
            Self::Stopped => "stopped",
        }
    }
}

#[derive(Default)]
struct ControlInner {
    wake_reason: Option<WakeReason>,
    steer_message: Option<String>,
}

/// Shared synchronization handle for an active live DJ session (local model OR external CLI `sleep`).
/// Supports instant cancellation, early "Next now" wake-up, and live steering while holding a groove.
pub struct SessionControl {
    abort: AtomicBool,
    http_abort: Abort,
    sleeping: AtomicBool,
    sleep_scale: f64,
    inner: Mutex<ControlInner>,
    cvar: Condvar,
}

impl SessionControl {
    pub fn new() -> Arc<Self> {
        let sleep_scale = std::env::var("ALGORAVE_SLEEP_SCALE")
            .ok()
            .and_then(|s| s.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(if cfg!(feature = "qa") { 0.02 } else { 1.0 });
        Self::with_sleep_scale(sleep_scale)
    }

    pub fn with_sleep_scale(sleep_scale: f64) -> Arc<Self> {
        Arc::new(Self {
            abort: AtomicBool::new(false),
            http_abort: Abort::new(),
            sleeping: AtomicBool::new(false),
            sleep_scale: sleep_scale.clamp(0.0005, 10.0),
            inner: Mutex::new(ControlInner::default()),
            cvar: Condvar::new(),
        })
    }

    pub fn is_aborted(&self) -> bool {
        self.abort.load(Ordering::Acquire)
    }

    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub fn is_sleeping(&self) -> bool {
        self.sleeping.load(Ordering::Relaxed)
    }

    pub(crate) fn http_abort(&self) -> &Abort {
        &self.http_abort
    }

    pub fn abort(&self) {
        self.abort.store(true, Ordering::Release);
        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.wake_reason = Some(WakeReason::Stopped);
        }
        self.cvar.notify_all();
        // Directly shuts down active HTTP and libcurl TLS sockets via
        // TcpStream::shutdown(Shutdown::Both) and aborts in-flight handshakes.
        self.http_abort.abort();
    }

    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub fn wake(&self, reason: WakeReason) {
        if let Ok(mut g) = self.inner.lock() {
            g.wake_reason = Some(reason);
        }
        self.cvar.notify_all();
    }

    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub fn steer(&self, message: impl Into<String>) {
        if let Ok(mut g) = self.inner.lock() {
            g.steer_message = Some(message.into());
        }
        self.cvar.notify_all();
    }

    /// Wait for `logical_secs` (scaled by `sleep_scale` for tests/QA), emitting countdown ticks
    /// once per second and waking immediately on `abort`, `wake`, or `steer`.
    pub fn wait_for(&self, logical_secs: f64, mut on_tick: impl FnMut(u64)) -> (f64, WakeReason) {
        struct SleepFlag<'a>(&'a AtomicBool);
        impl Drop for SleepFlag<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Relaxed);
            }
        }

        if !logical_secs.is_finite() || logical_secs <= 0.0 {
            return (0.0, WakeReason::Elapsed);
        }

        let target_secs = logical_secs;
        let scaled = target_secs * self.sleep_scale;
        let start = Instant::now();
        let deadline = Duration::try_from_secs_f64(scaled).ok().and_then(|d| start.checked_add(d));

        self.sleeping.store(true, Ordering::Relaxed);
        let _guard = SleepFlag(&self.sleeping);

        let mut last_tick_rem: Option<u64> = None;
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());

        loop {
            if self.abort.load(Ordering::Relaxed) {
                let elapsed = (start.elapsed().as_secs_f64() / self.sleep_scale).min(target_secs);
                return (elapsed, WakeReason::Stopped);
            }
            if let Some(msg) = guard.steer_message.take() {
                let elapsed = (start.elapsed().as_secs_f64() / self.sleep_scale).min(target_secs);
                return (elapsed, WakeReason::UserSteer(msg));
            }
            if let Some(reason) = guard.wake_reason.take() {
                let elapsed = (start.elapsed().as_secs_f64() / self.sleep_scale).min(target_secs);
                return (elapsed, reason);
            }

            let now = Instant::now();
            let (rem_logical, step) = if let Some(deadline) = deadline {
                if now >= deadline {
                    return (target_secs, WakeReason::Elapsed);
                }
                let rem_real = deadline.saturating_duration_since(now);
                let rem_logical = (rem_real.as_secs_f64() / self.sleep_scale).ceil() as u64;
                (rem_logical, rem_real.min(Duration::from_millis(250)))
            } else {
                let elapsed = start.elapsed().as_secs_f64() / self.sleep_scale;
                let rem = (target_secs - elapsed).max(0.0);
                if rem == 0.0 {
                    return (target_secs, WakeReason::Elapsed);
                }
                (rem.ceil() as u64, Duration::from_millis(250))
            };
            if last_tick_rem != Some(rem_logical) {
                last_tick_rem = Some(rem_logical);
                drop(guard);
                on_tick(rem_logical);
                guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                continue;
            }

            let (g, _) = self.cvar.wait_timeout(guard, step).unwrap_or_else(|e| e.into_inner());
            guard = g;
        }
    }
}

/// Returns `(HH:MM, time_of_day_label)` in the user's local timezone without third-party crates.
pub fn local_clock_info() -> (String, &'static str) {
    let mut now: libc::time_t = 0;
    // SAFETY: `now` is a valid writable `time_t`.
    unsafe {
        libc::time(&raw mut now);
    }
    let mut tm = std::mem::MaybeUninit::<libc::tm>::zeroed();
    // SAFETY: `now` and `tm` are valid pointers for POSIX `localtime_r`.
    let ptr = unsafe { libc::localtime_r(&raw const now, tm.as_mut_ptr()) };
    if ptr.is_null() {
        return ("00:00".to_string(), "night");
    }
    // SAFETY: `localtime_r` returned non-null, initializing `tm`.
    let tm = unsafe { tm.assume_init() };
    let hour = tm.tm_hour.clamp(0, 23);
    let min = tm.tm_min.clamp(0, 59);
    let label = match hour {
        0..=4 => "late night",
        5..=7 => "early morning",
        8..=11 => "morning",
        12..=16 => "afternoon",
        17..=20 => "evening",
        _ => "night",
    };
    (format!("{hour:02}:{min:02}"), label)
}

/// Computes requested wait duration (in seconds) and optional bar count from tool/CLI args and live state.
pub fn resolve_sleep_duration(bars: Option<u32>, seconds: Option<f64>, state: &Value) -> (f64, Option<u32>) {
    let bpm = state.get("bpm").and_then(Value::as_f64).filter(|b| b.is_finite() && *b > 0.0).unwrap_or(120.0);
    let beats_per_bar = state
        .get("clock")
        .and_then(|c| c.get("beatsPerBar"))
        .and_then(Value::as_f64)
        .filter(|b| b.is_finite() && *b > 0.0)
        .unwrap_or(4.0);
    let bar_secs = (60.0 / bpm) * beats_per_bar;

    if let Some(raw_bars) = bars.filter(|&b| b >= 1) {
        return (raw_bars as f64 * bar_secs, Some(raw_bars));
    }
    if let Some(raw_secs) = seconds.filter(|s| s.is_finite() && *s > 0.0) {
        let est_bars_f = (raw_secs / bar_secs).round();
        let est_bars = (est_bars_f <= f64::from(u32::MAX)).then(|| (est_bars_f as u32).max(1));
        return (raw_secs, est_bars);
    }
    (DEFAULT_SLEEP_BARS as f64 * bar_secs, Some(DEFAULT_SLEEP_BARS))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransitionKind {
    Blend,
    Handoff,
    Cut,
}

impl TransitionKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Blend => "blend",
            Self::Handoff => "handoff",
            Self::Cut => "cut",
        }
    }

    pub fn parse(raw: Option<&str>) -> Self {
        match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
            Some("handoff") => Self::Handoff,
            Some("cut") => Self::Cut,
            _ => Self::Blend,
        }
    }
}

#[derive(Clone, Debug)]
pub enum AgentEvent {
    Status(String),
    ThinkingDelta(String),
    TextDelta(String),
    ToolStart { summary: String },
    ToolEnd { ok: bool, summary: String },
    SleepTick { remaining_secs: u64, bars: Option<u32>, note: String },
    SleepDone,
    HistoryUpdate(Vec<Value>),
    ModelUnavailable(String),
    Done { reply: String, model: String, history: Vec<Value> },
    Aborted,
    Error(String),
}

/// Bridge from the pure-Rust agent thread to the live studio transport & Strudel validator.
pub trait ToolExecutor: Send + Sync {
    /// Snapshot of studio state; `clear_manual_edit` acknowledges `manualEditSinceLastTool`
    /// only when the snapshot is delivered directly into the model's context.
    fn state_snapshot(&self, clear_manual_edit: bool) -> Result<Value, String>;
    fn play_pattern(
        &self,
        code: &str,
        title: Option<&str>,
        transition: TransitionKind,
        cycles: Option<u32>,
    ) -> Result<String, String>;

    /// Atomic play + post-play state snapshot so live callers avoid an extra main-thread hop.
    fn play_pattern_with_state(
        &self,
        code: &str,
        title: Option<&str>,
        transition: TransitionKind,
        cycles: Option<u32>,
    ) -> Result<(String, Option<Value>), String> {
        self.play_pattern(code, title, transition, cycles).map(|msg| (msg, None))
    }

    /// Optional external sleep delegation (used by `algorave dj` / macOS `Algorave.app` over the
    /// Unix control socket so the studio renders the countdown and wakes the hold on steer/Next).
    /// Returning `None` runs the default in-process `SessionControl::wait_for` hold.
    fn hold_sleep(&self, _bars: Option<u32>, _seconds: Option<f64>, _note: &str) -> Option<Result<Value, String>> {
        None
    }
}

/// Single minimalist tool declared to the local model.
pub fn dj_tools() -> Value {
    json!([
        {
            "type": "function",
            "function": {
                "name": "play",
                "description": "Validate and play/crossfade a Strudel expression, then optionally let it breathe in real musical time (waking early if the listener steers or clicks Next). Omit `code` only to keep the active groove riding for `hold_bars`.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "code": {
                            "type": "string",
                            "description": "Single pure Strudel expression ending with .cpm(bpm/4) (or /3). Omit only to hold the currently playing pattern unchanged."
                        },
                        "title": {
                            "type": "string",
                            "description": "Short 2-4 word section title."
                        },
                        "transition": {
                            "type": "string",
                            "enum": ["blend", "handoff", "cut"],
                            "description": "blend (same-tempo crossfade), handoff (tempo/genre shift), or cut (instant drop)."
                        },
                        "cycles": {
                            "type": "integer",
                            "description": "Optional crossfade length in cycles (>= 1)."
                        },
                        "hold_bars": {
                            "type": "integer",
                            "description": "Musical bars to hold before waking for the next evolution (e.g. 16 or 24; 0 returns immediately). Defaults to 16 when autoEvolve is true, 0 when false."
                        },
                        "note": {
                            "type": "string",
                            "description": "Short live cue shown on the studio countdown (e.g. 'Letting the 909 pocket settle')."
                        }
                    },
                    "required": []
                }
            }
        }
    ])
}

/// Run one local DJ session (single prompt or continuous live `play` with `hold_bars` loop).
pub fn run_turn(
    locator: &ModelLocator,
    history: Vec<Value>,
    user_prompt: &str,
    executor: &dyn ToolExecutor,
    control: &Arc<SessionControl>,
    on_event: &mut dyn FnMut(AgentEvent),
) {
    if control.is_aborted() {
        on_event(AgentEvent::Aborted);
        return;
    }

    on_event(AgentEvent::Status("Connecting to local model…".to_string()));
    let (model, _hold) = match locator.acquire(&mut |msg| on_event(AgentEvent::Status(msg.to_string()))) {
        Ok(acquired) => acquired,
        Err(err) => {
            on_event(AgentEvent::ModelUnavailable(err));
            return;
        }
    };

    if control.is_aborted() {
        on_event(AgentEvent::Aborted);
        return;
    }

    on_event(AgentEvent::Status(format!("Composing on {}…", model.display_name)));
    match run_loop(&model, history, user_prompt, executor, control, on_event) {
        Ok((reply, updated_history)) => {
            if control.is_aborted() {
                on_event(AgentEvent::Aborted);
            } else {
                on_event(AgentEvent::Done { reply, model: model.display_name, history: updated_history });
            }
        }
        Err(LoopError::Aborted) => on_event(AgentEvent::Aborted),
        Err(LoopError::Message(msg)) => on_event(AgentEvent::Error(msg)),
    }
}

enum LoopError {
    Aborted,
    Message(String),
}

struct PendingToolCall {
    id: String,
    name: String,
    raw_arguments: String,
}

struct RoundReply {
    text: String,
    tool_calls: Vec<PendingToolCall>,
}

fn run_loop(
    model: &DiscoveredModel,
    mut history: Vec<Value>,
    user_prompt: &str,
    executor: &dyn ToolExecutor,
    control: &Arc<SessionControl>,
    on_event: &mut dyn FnMut(AgentEvent),
) -> Result<(String, Vec<Value>), LoopError> {
    let budget = history_char_budget(model.context);
    let stamped = stamp_prompt_with_state(user_prompt, executor);
    history.push(json!({ "role": "user", "content": stamped }));
    compact_session_history(&mut history, budget);

    let tools = dj_tools();
    let mut use_stream_options = true;
    let mut reasoning_effort: Option<&'static str> = model.is_inkling().then_some("low");
    let mut rounds_since_sleep: usize = 0;

    loop {
        if control.is_aborted() {
            return Err(LoopError::Aborted);
        }
        rounds_since_sleep += 1;
        if rounds_since_sleep > MAX_ROUNDS_WITHOUT_SLEEP {
            return Err(LoopError::Message(format!(
                "Stopped after {MAX_ROUNDS_WITHOUT_SLEEP} tool rounds without playing or pacing."
            )));
        }
        compact_session_history(&mut history, budget);

        let reply = loop {
            match stream_round(model, &history, &tools, use_stream_options, reasoning_effort, control, on_event) {
                Ok(r) => break r,
                Err(RoundErr::UnsupportedReasoningEffort) if reasoning_effort.is_some() => {
                    reasoning_effort = None;
                }
                Err(RoundErr::UnsupportedStreamOptions) if use_stream_options => {
                    use_stream_options = false;
                }
                Err(RoundErr::UnsupportedStreamOptions | RoundErr::UnsupportedReasoningEffort) => {
                    return Err(LoopError::Message("Local model server rejected request options.".to_string()));
                }
                Err(RoundErr::Aborted) => return Err(LoopError::Aborted),
                Err(RoundErr::Other(msg)) => return Err(LoopError::Message(msg)),
            }
        };

        if control.is_aborted() {
            return Err(LoopError::Aborted);
        }

        if reply.tool_calls.is_empty() {
            let final_reply = reply.text.trim().to_string();
            history.push(json!({ "role": "assistant", "content": final_reply }));
            return Ok((final_reply, history));
        }

        let parsed_calls: Vec<(PendingToolCall, Value, Option<String>)> = reply
            .tool_calls
            .into_iter()
            .map(|c| {
                let (args, err) = parse_tool_args(&c.raw_arguments);
                (c, args, err)
            })
            .collect();

        let wire_calls: Vec<Value> = parsed_calls
            .iter()
            .map(|(c, args, _)| {
                json!({
                    "id": c.id,
                    "type": "function",
                    "function": { "name": c.name, "arguments": args.to_string() }
                })
            })
            .collect();

        let assistant_content =
            if reply.text.trim().is_empty() { Value::Null } else { Value::String(reply.text.clone()) };
        history.push(json!({
            "role": "assistant",
            "content": assistant_content,
            "tool_calls": wire_calls,
        }));

        let rounds_left = MAX_ROUNDS_WITHOUT_SLEEP.saturating_sub(rounds_since_sleep);
        let total = parsed_calls.len();
        let mut paused_auto_evolve = false;
        let mut should_sync_history = false;

        for (idx, (call, args, parse_err)) in parsed_calls.into_iter().enumerate() {
            if control.is_aborted() {
                return Err(LoopError::Aborted);
            }
            let start_summary = summarize_tool_call(&call.name, &args);
            on_event(AgentEvent::ToolStart { summary: start_summary });
            let (ok, mut output, end_summary, slept) = if let Some(err) = parse_err {
                (false, err.clone(), err, false)
            } else if call.name == "play" {
                match execute_play_tool(&args, executor, control, on_event) {
                    PlayOutcome::Completed { ok, output, summary, slept, stop_session } => {
                        if stop_session {
                            paused_auto_evolve = true;
                        }
                        (ok, output, summary, slept)
                    }
                    PlayOutcome::Aborted => return Err(LoopError::Aborted),
                }
            } else {
                let msg = format!(
                    "Unknown tool \"{}\". Only `play` is available — studio state is already in your prompt and holding uses `play(..., hold_bars: N)`.",
                    call.name
                );
                (false, msg.clone(), short_line(&msg), false)
            };

            if slept {
                rounds_since_sleep = 0;
            }
            if idx + 1 == total && !slept && rounds_left <= 2 {
                output.push_str(&format!(
                    "\n[Rounds left in this cycle: {rounds_left}. Call play with valid Strudel code or finish concisely.]"
                ));
            }
            on_event(AgentEvent::ToolEnd { ok, summary: end_summary });
            history.push(json!({
                "role": "tool",
                "tool_call_id": call.id,
                "content": output,
            }));
            if (call.name == "play" && ok) || slept {
                should_sync_history = true;
            }
            if paused_auto_evolve {
                return Ok(("Auto-Evolve paused — holding the current pattern.".to_string(), history));
            }
        }
        if should_sync_history {
            on_event(AgentEvent::HistoryUpdate(history.clone()));
        }
    }
}

enum PlayOutcome {
    Completed { ok: bool, output: String, summary: String, slept: bool, stop_session: bool },
    Aborted,
}

impl PlayOutcome {
    fn error(msg: impl Into<String>) -> Self {
        let msg = msg.into();
        Self::Completed { ok: false, summary: short_line(&msg), output: msg, slept: false, stop_session: false }
    }
}

fn execute_play_tool(
    args: &Value,
    executor: &dyn ToolExecutor,
    control: &Arc<SessionControl>,
    on_event: &mut dyn FnMut(AgentEvent),
) -> PlayOutcome {
    let code = args.get("code").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    let title = args.get("title").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    let transition = TransitionKind::parse(args.get("transition").and_then(Value::as_str));
    let cycles = match args.get("cycles").filter(|v| !v.is_null()) {
        None => None,
        Some(v) => match v.as_u64().and_then(|n| u32::try_from(n).ok()).filter(|&n| n >= 1) {
            Some(c) => Some(c),
            None => return PlayOutcome::error("cycles must be a positive integer (>= 1)."),
        },
    };
    let explicit_hold_bars = match args.get("hold_bars").or_else(|| args.get("bars")).filter(|v| !v.is_null()) {
        None => None,
        Some(v) => match v.as_u64().and_then(|n| u32::try_from(n).ok()) {
            Some(b) => Some(b),
            None => return PlayOutcome::error("hold_bars must be a non-negative integer."),
        },
    };
    let explicit_hold_secs = match args.get("seconds").filter(|v| !v.is_null()) {
        None => None,
        Some(v) => match v
            .as_f64()
            .filter(|&s| s.is_finite() && s >= 0.0 && (s == 0.0 || Duration::try_from_secs_f64(s).is_ok()))
        {
            Some(s) => Some(s),
            None => return PlayOutcome::error("seconds must be a non-negative finite number."),
        },
    };
    let note = args.get("note").and_then(Value::as_str).map(str::trim).unwrap_or("").to_string();

    let (played_msg, played_state) = if let Some(src) = code {
        match executor.play_pattern_with_state(src, title, transition, cycles) {
            Ok((msg, state)) => (Some(msg), state),
            Err(err) => return PlayOutcome::error(err),
        }
    } else {
        (None, None)
    };

    let pre_state = match played_state {
        Some(s) => s,
        None => match executor.state_snapshot(false) {
            Ok(s) => s,
            Err(err) => {
                if let Some(msg) = played_msg {
                    return PlayOutcome::Completed {
                        ok: true,
                        output: msg.clone(),
                        summary: msg,
                        slept: false,
                        stop_session: false,
                    };
                }
                return PlayOutcome::error(err);
            }
        },
    };

    // Hold-only call (no `code`) requires active playback and a positive hold duration.
    if played_msg.is_none() {
        if pre_state.get("playbackState").and_then(Value::as_str) == Some("stopped") {
            return PlayOutcome::error(
                "Nothing is playing right now — pass a Strudel expression in `code` to start playback.",
            );
        }
        if explicit_hold_bars == Some(0) || explicit_hold_secs.is_some_and(|s| s <= 0.0) {
            return PlayOutcome::error(
                "Pass `code` to play a pattern, or a positive `hold_bars` to keep the active groove riding.",
            );
        }
    }

    let auto_evolve = pre_state.get("autoEvolve").and_then(Value::as_bool).unwrap_or(true);
    let explicit_zero = explicit_hold_bars == Some(0) || explicit_hold_secs.is_some_and(|s| s <= 0.0);
    let should_hold = if played_msg.is_none() {
        true
    } else if explicit_zero {
        false
    } else if explicit_hold_bars.is_some() || explicit_hold_secs.is_some() {
        true
    } else {
        auto_evolve
    };

    if !should_hold {
        let msg = played_msg.unwrap_or_else(|| "Played.".to_string());
        return PlayOutcome::Completed {
            ok: true,
            output: msg.clone(),
            summary: msg,
            slept: false,
            stop_session: false,
        };
    }

    let req_bars = explicit_hold_bars.filter(|&b| b > 0);
    let req_secs = explicit_hold_secs.filter(|&s| s > 0.0);

    if let Some(external_res) = executor.hold_sleep(req_bars, req_secs, &note) {
        on_event(AgentEvent::SleepDone);
        if control.is_aborted() {
            return PlayOutcome::Aborted;
        }
        let mut payload = match external_res {
            Ok(val) => val,
            Err(err) => return PlayOutcome::error(err),
        };
        let woken_by = payload.get("wokenBy").and_then(Value::as_str).unwrap_or("elapsed").to_string();
        if woken_by == "stopped" {
            return PlayOutcome::Aborted;
        }
        let stop_session = woken_by == "auto_evolve_disabled";
        let slept_secs = payload.get("sleptSeconds").and_then(Value::as_f64).unwrap_or(0.0);
        if let Some(msg) = &played_msg {
            payload["played"] = json!(msg);
        } else {
            payload["held"] = json!(true);
        }
        let summary = match woken_by.as_str() {
            "user_next" => format!("Next requested after {:.0}s", slept_secs.round()),
            "user_steer" => format!("Steered after {:.0}s", slept_secs.round()),
            "auto_evolve_disabled" => "Auto-Evolve paused".to_string(),
            _ => match &played_msg {
                Some(m) => format!("{m} · held {:.0}s", slept_secs.round()),
                None => format!("Held {:.0}s", slept_secs.round()),
            },
        };
        return PlayOutcome::Completed { ok: true, output: payload.to_string(), summary, slept: true, stop_session };
    }

    let (target_secs, resolved_bars) = resolve_sleep_duration(req_bars, req_secs, &pre_state);

    let (slept_secs, wake) = control.wait_for(target_secs, |remaining_secs| {
        on_event(AgentEvent::SleepTick { remaining_secs, bars: resolved_bars, note: note.clone() });
    });
    on_event(AgentEvent::SleepDone);

    if matches!(wake, WakeReason::Stopped) || control.is_aborted() {
        return PlayOutcome::Aborted;
    }

    let post_state = executor.state_snapshot(true).unwrap_or(pre_state);
    let stop_session = matches!(wake, WakeReason::AutoEvolveDisabled);
    let mut payload = json!({
        "sleptSeconds": (slept_secs * 10.0).round() / 10.0,
        "requestedSeconds": (target_secs * 10.0).round() / 10.0,
        "bars": resolved_bars,
        "wokenBy": wake.as_str(),
        "state": post_state,
    });
    if let Some(msg) = &played_msg {
        payload["played"] = json!(msg);
    } else {
        payload["held"] = json!(true);
    }
    let summary = match &wake {
        WakeReason::Elapsed => match &played_msg {
            Some(m) => format!("{m} · held {:.0}s", slept_secs.round()),
            None => format!("Held {:.0}s", slept_secs.round()),
        },
        WakeReason::UserNext => format!("Next requested after {:.0}s", slept_secs.round()),
        WakeReason::UserSteer(msg) => {
            payload["userMessage"] = json!(msg);
            format!("Steered after {:.0}s", slept_secs.round())
        }
        WakeReason::AutoEvolveDisabled => "Auto-Evolve paused".to_string(),
        WakeReason::Stopped => "Stopped".to_string(),
    };
    let text = payload.to_string();
    PlayOutcome::Completed { ok: true, output: text, summary, slept: true, stop_session }
}

/// Stamps the user's message with fresh local clock, playback status, recent set log,
/// and active Strudel code (when playing or manually edited) so the agent never needs a
/// separate `get_state` round-trip.
fn stamp_prompt_with_state(user_prompt: &str, executor: &dyn ToolExecutor) -> String {
    let (hhmm, tod) = local_clock_info();
    let Ok(st) = executor.state_snapshot(true) else {
        return format!("[Local time: {hhmm} ({tod})]\n{user_prompt}");
    };
    let playback = st.get("playbackState").and_then(Value::as_str).unwrap_or("stopped");
    let auto_evolve = st.get("autoEvolve").and_then(Value::as_bool).unwrap_or(true);
    let title = st.get("title").and_then(Value::as_str).unwrap_or("");
    let bpm = st.get("bpm").and_then(Value::as_u64);
    let manual_edit = st.get("manualEditSinceLastTool").and_then(Value::as_bool).unwrap_or(false);
    let clock = st.get("clock");
    let elapsed = clock.and_then(|c| c.get("sessionElapsedSeconds")).and_then(Value::as_u64).unwrap_or(0);
    let pat_bars = clock.and_then(|c| c.get("currentPatternBars")).and_then(Value::as_f64).unwrap_or(0.0);

    let mut out = format!("[Local time: {hhmm} ({tod}) · playback: {playback}");
    if !title.is_empty() && playback != "stopped" {
        out.push_str(&format!(" \"{title}\""));
    }
    if let Some(b) = bpm {
        out.push_str(&format!(" · {b} BPM"));
    }
    if elapsed > 0 {
        out.push_str(&format!(" · set elapsed: {}m {:02}s", elapsed / 60, elapsed % 60));
    }
    if pat_bars >= 1.0 && playback != "stopped" {
        out.push_str(&format!(" · {:.0} bars played", pat_bars));
    }
    out.push_str(&format!(" · autoEvolve: {auto_evolve}]"));

    if let Some(log) = clock.and_then(|c| c.get("setLog")).and_then(Value::as_array)
        && !log.is_empty()
    {
        let items: Vec<String> = log
            .iter()
            .filter_map(|entry| {
                let t = entry.get("title").and_then(Value::as_str)?;
                let b = entry.get("bpm").and_then(Value::as_u64).unwrap_or(120);
                let s = entry.get("playedSeconds").and_then(Value::as_u64).unwrap_or(0);
                Some(format!("{t} ({b} BPM, {s}s)"))
            })
            .collect();
        if !items.is_empty() {
            let total = clock
                .and_then(|c| c.get("setLogTotal").or_else(|| c.get("transitionsPlayed")))
                .and_then(Value::as_u64)
                .map(|n| n as usize)
                .unwrap_or(items.len());
            if total > items.len() {
                out.push_str(&format!("\nRecent set (last {} of {total}): {}", items.len(), items.join(" -> ")));
            } else {
                out.push_str(&format!("\nRecent set: {}", items.join(" -> ")));
            }
        }
    }

    if manual_edit {
        out.push_str("\nNote: Listener manually edited the active pattern — evolve from their code below.");
    }

    if (playback != "stopped" || manual_edit)
        && let Some(code) = st.get("activeCode").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
    {
        out.push_str(&format!("\nActive code:\n```js\n{code}\n```"));
    }

    out.push('\n');
    out.push_str(user_prompt);
    out
}

fn summarize_tool_call(name: &str, args: &Value) -> String {
    if name != "play" {
        return format!("{name}()");
    }
    let has_code = args.get("code").and_then(Value::as_str).is_some_and(|s| !s.trim().is_empty());
    let hold_bars = args.get("hold_bars").or_else(|| args.get("bars")).and_then(Value::as_u64);
    if !has_code {
        return match hold_bars {
            Some(b) if b > 0 => format!("play(hold {b} bars)"),
            _ => "play(hold)".to_string(),
        };
    }
    let title = args.get("title").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).unwrap_or("pattern");
    let tr = args.get("transition").and_then(Value::as_str).unwrap_or("blend");
    format!("play(\"{title}\", {tr})")
}

fn short_line(text: &str) -> String {
    let first = text.lines().next().unwrap_or(text).trim();
    if first.chars().count() > 110 {
        let mut s: String = first.chars().take(109).collect();
        s.push('…');
        s
    } else {
        first.to_string()
    }
}

enum RoundErr {
    Aborted,
    UnsupportedStreamOptions,
    UnsupportedReasoningEffort,
    Other(String),
}

struct WireMessages<'a>(&'a [Value]);

impl Serialize for WireMessages<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct SystemMsg<'a> {
            role: &'static str,
            content: &'a str,
        }
        let mut seq = serializer.serialize_seq(Some(self.0.len() + 1))?;
        seq.serialize_element(&SystemMsg { role: "system", content: SYSTEM_PROMPT })?;
        for msg in self.0 {
            seq.serialize_element(msg)?;
        }
        seq.end()
    }
}

#[derive(Serialize)]
struct StreamOptions {
    include_usage: bool,
}

#[derive(Serialize)]
struct ReasoningKwargs<'a> {
    reasoning_effort: &'a str,
}

#[derive(Serialize)]
struct ChatCompletionPayload<'a> {
    model: &'a str,
    messages: WireMessages<'a>,
    tools: &'a Value,
    tool_choice: &'static str,
    temperature: f32,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    stream_options: Option<StreamOptions>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    chat_template_kwargs: Option<ReasoningKwargs<'a>>,
}

fn stream_round(
    model: &DiscoveredModel,
    messages: &[Value],
    tools: &Value,
    include_stream_options: bool,
    reasoning_effort: Option<&str>,
    control: &Arc<SessionControl>,
    on_event: &mut dyn FnMut(AgentEvent),
) -> Result<RoundReply, RoundErr> {
    if control.is_aborted() {
        return Err(RoundErr::Aborted);
    }

    let endpoint = if model.url.ends_with("/chat/completions") {
        model.url.clone()
    } else {
        format!("{}/chat/completions", model.url.trim_end_matches('/'))
    };

    let payload = ChatCompletionPayload {
        model: &model.model_id,
        messages: WireMessages(messages),
        tools,
        tool_choice: "auto",
        temperature: 0.7,
        stream: true,
        stream_options: include_stream_options.then_some(StreamOptions { include_usage: true }),
        reasoning_effort,
        chat_template_kwargs: reasoning_effort.map(|effort| ReasoningKwargs { reasoning_effort: effort }),
    };

    let encoded = serde_json::to_vec(&payload).map_err(|e| RoundErr::Other(e.to_string()))?;
    let auth_header = model.api_key.as_deref().map(|key| format!("Bearer {key}"));
    let mut headers: Vec<(&str, &str)> = vec![("Content-Type", "application/json"), ("Accept", "text/event-stream")];
    if let Some(auth) = auth_header.as_deref() {
        headers.push(("Authorization", auth));
    }

    let mut resp = http::send(http::Request {
        method: "POST",
        url: &endpoint,
        headers: &headers,
        body: Some(&encoded),
        timeouts: http::Timeouts {
            connect: Some(LLM_CONNECT_TIMEOUT),
            read: Some(LLM_IDLE_READ_TIMEOUT),
            write: Some(LLM_WRITE_TIMEOUT),
            deadline: None,
        },
        use_proxy: false,
        abort: Some(control.http_abort()),
    })
    .map_err(|e| {
        if control.is_aborted() {
            RoundErr::Aborted
        } else {
            RoundErr::Other(format!("Could not reach local model at {endpoint}: {e}"))
        }
    })?;
    if control.is_aborted() {
        return Err(RoundErr::Aborted);
    }

    let status = resp.status;
    if !(200..300).contains(&status) {
        let mut body = String::new();
        let _ = (&mut resp.body).take(MAX_ERROR_BODY as u64).read_to_string(&mut body);
        if control.is_aborted() {
            return Err(RoundErr::Aborted);
        }
        let lower = body.to_ascii_lowercase();
        if status == 400 && (lower.contains("reasoning_effort") || lower.contains("chat_template_kwargs")) {
            return Err(RoundErr::UnsupportedReasoningEffort);
        }
        if status == 400 && lower.contains("stream_options") {
            return Err(RoundErr::UnsupportedStreamOptions);
        }
        return Err(RoundErr::Other(extract_http_error(&body, status)));
    }

    let ctype = resp.header("content-type").unwrap_or("").to_ascii_lowercase();

    if !ctype.contains("text/event-stream") {
        let raw = read_bounded_utf8(&mut resp.body, MAX_CHAT_RESPONSE_BYTES, "chat completion response")
            .map_err(|e| if control.is_aborted() { RoundErr::Aborted } else { RoundErr::Other(e) })?;
        if control.is_aborted() {
            return Err(RoundErr::Aborted);
        }
        return parse_plain_json_reply(&raw, on_event);
    }

    let mut reader = BufReader::new(resp.body);
    let mut line = String::new();
    let mut text = String::new();
    let mut calls_by_idx: BTreeMap<usize, PendingToolCall> = BTreeMap::new();
    let mut splitter = ThinkSplitter::default();

    loop {
        if control.is_aborted() {
            return Err(RoundErr::Aborted);
        }
        line.clear();
        let read = reader.read_line(&mut line).map_err(|e| {
            if control.is_aborted() {
                RoundErr::Aborted
            } else {
                RoundErr::Other(format!("Local model stream interrupted: {e}"))
            }
        })?;
        // Socket shutdown(Shutdown::Both) can wake read_line with Ok(0) EOF; check abort before treating as end-of-stream.
        if control.is_aborted() {
            return Err(RoundErr::Aborted);
        }
        if read == 0 {
            break;
        }
        let trimmed = line.trim();
        let Some(data) = trimmed.strip_prefix("data:") else {
            continue;
        };
        let data = data.trim();
        if data.is_empty() {
            continue;
        }
        if data == "[DONE]" {
            break;
        }
        let Ok(chunk) = serde_json::from_str::<Value>(data) else {
            continue;
        };
        let Some(choice) = chunk.get("choices").and_then(Value::as_array).and_then(|a| a.first()) else {
            continue;
        };
        let delta = choice.get("delta").or_else(|| choice.get("message"));
        let Some(delta) = delta else { continue };

        if let Some(reason) = delta
            .get("reasoning_content")
            .or_else(|| delta.get("reasoning"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            on_event(AgentEvent::ThinkingDelta(reason.to_string()));
        }

        if let Some(piece) = delta.get("content").and_then(Value::as_str)
            && !piece.is_empty()
        {
            for (is_think, chunk_str) in splitter.push(piece) {
                if is_think {
                    on_event(AgentEvent::ThinkingDelta(chunk_str));
                } else {
                    text.push_str(&chunk_str);
                    on_event(AgentEvent::TextDelta(chunk_str));
                }
            }
        }

        if let Some(tcs) = delta.get("tool_calls").and_then(Value::as_array) {
            for (fallback_idx, tc) in tcs.iter().enumerate() {
                let idx = tc.get("index").and_then(Value::as_u64).map(|i| i as usize).unwrap_or(fallback_idx);
                let slot = calls_by_idx.entry(idx).or_insert_with(|| PendingToolCall {
                    id: format!("call_{idx}"),
                    name: String::new(),
                    raw_arguments: String::new(),
                });
                if let Some(id) = tc.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    slot.id = id.to_string();
                }
                if let Some(func) = tc.get("function") {
                    if let Some(n) = func.get("name").and_then(Value::as_str) {
                        slot.name.push_str(n);
                    }
                    if let Some(a) = func.get("arguments").and_then(Value::as_str) {
                        slot.raw_arguments.push_str(a);
                    }
                }
            }
        }
    }

    if control.is_aborted() {
        return Err(RoundErr::Aborted);
    }

    for (is_think, tail) in splitter.finish() {
        if is_think {
            on_event(AgentEvent::ThinkingDelta(tail));
        } else {
            text.push_str(&tail);
            on_event(AgentEvent::TextDelta(tail));
        }
    }

    let tool_calls = calls_by_idx.into_values().filter(|c| !c.name.is_empty()).collect();
    Ok(RoundReply { text, tool_calls })
}

fn parse_plain_json_reply(raw: &str, on_event: &mut dyn FnMut(AgentEvent)) -> Result<RoundReply, RoundErr> {
    let val: Value = serde_json::from_str(raw).map_err(|e| RoundErr::Other(format!("Invalid JSON reply: {e}")))?;
    let msg = val
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(|c| c.get("message"))
        .ok_or_else(|| RoundErr::Other("Missing choices[0].message in response.".to_string()))?;

    let mut text = String::new();
    if let Some(content) = msg.get("content").and_then(Value::as_str) {
        let mut splitter = ThinkSplitter::default();
        for (is_think, piece) in splitter.push(content).into_iter().chain(splitter.finish()) {
            if is_think {
                on_event(AgentEvent::ThinkingDelta(piece));
            } else {
                text.push_str(&piece);
                on_event(AgentEvent::TextDelta(piece));
            }
        }
    }

    let mut tool_calls = Vec::new();
    if let Some(tcs) = msg.get("tool_calls").and_then(Value::as_array) {
        for (idx, tc) in tcs.iter().enumerate() {
            let id = tc.get("id").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| format!("call_{idx}"));
            let name = tc.get("function").and_then(|f| f.get("name")).and_then(Value::as_str).unwrap_or("").to_string();
            let raw_arguments = match tc.get("function").and_then(|f| f.get("arguments")) {
                Some(Value::String(s)) => s.clone(),
                Some(other) => other.to_string(),
                None => String::new(),
            };
            if !name.is_empty() {
                tool_calls.push(PendingToolCall { id, name, raw_arguments });
            }
        }
    }

    Ok(RoundReply { text, tool_calls })
}

fn parse_tool_args(raw: &str) -> (Value, Option<String>) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (json!({}), None);
    }
    match serde_json::from_str::<Value>(trimmed) {
        Ok(Value::Object(map)) => (Value::Object(map), None),
        Ok(_) => (json!({}), Some("Tool arguments must be a JSON object.".to_string())),
        Err(err) => (json!({}), Some(format!("Invalid tool arguments JSON: {err}"))),
    }
}

fn extract_http_error(body: &str, status: u16) -> String {
    if let Ok(parsed) = serde_json::from_str::<Value>(body)
        && let Some(msg) = parsed
            .get("error")
            .and_then(|e| e.get("message").and_then(Value::as_str).or_else(|| e.as_str()))
            .or_else(|| parsed.get("message").and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        return msg.to_string();
    }
    let trimmed = body.trim();
    if trimmed.is_empty() {
        format!("Local model server returned HTTP {status}.")
    } else {
        format!("HTTP {status}: {}", short_line(trimmed))
    }
}

fn history_char_budget(context_tokens: u64) -> usize {
    let ctx = if context_tokens == 0 { 32_768 } else { context_tokens } as usize;
    let system_tokens = SYSTEM_PROMPT.len().div_ceil(3) + 400;
    let reply_reserve = (ctx / 5).clamp(1_024, 6_144);
    ctx.saturating_sub(system_tokens + reply_reserve).max(2_048).saturating_mul(3)
}

const COMPACTED_TOOL_PREFIX: &str = "[Compacted earlier tool output:";

fn summarize_tool_output(content: &str) -> String {
    if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(content) {
        let mut parts = Vec::new();
        if let Some(played) = map.get("played").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            parts.push(format!("played: {played}"));
        } else if map.get("held").and_then(Value::as_bool) == Some(true) {
            parts.push("held: true".to_string());
        }
        if let Some(bars) = map.get("bars").and_then(Value::as_u64) {
            parts.push(format!("bars: {bars}"));
        }
        if let Some(woken) = map.get("wokenBy").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            parts.push(format!("wokenBy: {woken}"));
        }
        if let Some(user_msg) = map.get("userMessage").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            parts.push(format!("userMessage: {user_msg}"));
        }
        if !parts.is_empty() {
            return format!("{COMPACTED_TOOL_PREFIX} {}]", parts.join(" | "));
        }
    }
    let summary =
        content.lines().map(str::trim).find(|l| !l.is_empty() && *l != "{" && *l != "}").unwrap_or("prior tool output");
    format!("{COMPACTED_TOOL_PREFIX} {}]", short_line(summary))
}

struct CountingWriter(usize);

impl Write for CountingWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0 += buf.len();
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Measures the exact compact JSON byte length of `val` without allocating a `String`.
fn json_serialized_len(val: &Value) -> usize {
    let mut counter = CountingWriter(0);
    let _ = serde_json::to_writer(&mut counter, val);
    counter.0
}

/// Compacts long live DJ sessions in O(N) time only when total serialized history exceeds `budget`:
/// 1. Summarizes older `play` wake payloads oldest-first (preserving `played`/`held`, `bars`, `wokenBy`,
///    and `userMessage`) while keeping the latest turn intact.
/// 2. If still over `budget`, drops oldest complete assistant/tool exchanges, always keeping the
///    initial user vibe and the newest exchanges intact.
fn compact_session_history(history: &mut Vec<Value>, budget: usize) {
    let mut lengths: Vec<usize> = history.iter().map(json_serialized_len).collect();
    let mut total: usize = lengths.iter().sum();
    if total <= budget {
        return;
    }

    let preserve_tail = 2;
    if history.len() > preserve_tail {
        let cutoff = history.len() - preserve_tail;
        for idx in 0..cutoff {
            if history[idx]["role"] == "tool"
                && let Some(content) = history[idx]["content"].as_str()
                && !content.starts_with(COMPACTED_TOOL_PREFIX)
            {
                let compact = summarize_tool_output(content);
                if compact.len() < content.len() {
                    history[idx]["content"] = json!(compact);
                    let new_len = json_serialized_len(&history[idx]);
                    total = total.saturating_sub(lengths[idx]) + new_len;
                    lengths[idx] = new_len;
                    if total <= budget {
                        return;
                    }
                }
            }
        }
    }

    if history.len() <= 4 || total <= budget {
        return;
    }

    // Track dropped prefix (`0..head`) and post-head exchanges (`(head + 1)..keep_from`)
    // monotonically in O(N), then perform at most two Vec::drain operations.
    let len = history.len();
    let mut head = 0usize;
    let mut next_user_scan = 1usize;

    while len - head > 4 && total > budget {
        if next_user_scan <= head {
            next_user_scan = head + 1;
        }
        while next_user_scan < len && history[next_user_scan]["role"] != "user" {
            next_user_scan += 1;
        }
        if next_user_scan < len {
            let dropped: usize = lengths[head..next_user_scan].iter().sum();
            total = total.saturating_sub(dropped);
            head = next_user_scan;
            next_user_scan += 1;
        } else {
            break;
        }
    }

    let mut keep_from = head + 1;
    while 1 + (len - keep_from) > 4 && total > budget {
        if history[keep_from]["role"] == "assistant" {
            let mut end = keep_from + 1;
            while end < len && history[end]["role"] == "tool" {
                end += 1;
            }
            if end < len {
                let dropped: usize = lengths[keep_from..end].iter().sum();
                total = total.saturating_sub(dropped);
                keep_from = end;
            } else {
                break;
            }
        } else {
            total = total.saturating_sub(lengths[keep_from]);
            keep_from += 1;
        }
    }

    if keep_from > head + 1 {
        history.drain((head + 1)..keep_from);
    }
    if head > 0 {
        history.drain(..head);
    }
}

/// Splits streaming inline `<think>...</think>` blocks from visible assistant text.
#[derive(Default)]
struct ThinkSplitter {
    in_think: bool,
    pending: String,
}

impl ThinkSplitter {
    fn push(&mut self, chunk: &str) -> Vec<(bool, String)> {
        self.pending.push_str(chunk);
        let mut out = Vec::new();
        loop {
            let tag = if self.in_think { "</think>" } else { "<think>" };
            if let Some(pos) = self.pending.find(tag) {
                if pos > 0 {
                    out.push((self.in_think, self.pending[..pos].to_string()));
                }
                self.pending.drain(..pos + tag.len());
                self.in_think = !self.in_think;
            } else {
                let keep = tag.len().saturating_sub(1);
                if self.pending.len() > keep {
                    let mut split = self.pending.len() - keep;
                    while split > 0 && !self.pending.is_char_boundary(split) {
                        split -= 1;
                    }
                    if split > 0 {
                        out.push((self.in_think, self.pending[..split].to_string()));
                        self.pending.drain(..split);
                    }
                }
                break;
            }
        }
        out
    }

    fn finish(&mut self) -> Vec<(bool, String)> {
        if self.pending.is_empty() { Vec::new() } else { vec![(self.in_think, std::mem::take(&mut self.pending))] }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::TestHttpServer;
    use crate::private_file::TempDir;
    use std::sync::Mutex;

    struct FakeStudio {
        reject_first_play: AtomicBool,
        auto_evolve: bool,
        playing: AtomicBool,
        manual_edit: AtomicBool,
        active_code: Mutex<String>,
        played: Mutex<Vec<String>>,
        played_cycles: Mutex<Vec<Option<u32>>>,
    }

    impl FakeStudio {
        fn new(reject_first_play: bool, auto_evolve: bool) -> Self {
            Self {
                reject_first_play: AtomicBool::new(reject_first_play),
                auto_evolve,
                playing: AtomicBool::new(false),
                manual_edit: AtomicBool::new(false),
                active_code: Mutex::new(String::new()),
                played: Mutex::new(Vec::new()),
                played_cycles: Mutex::new(Vec::new()),
            }
        }
    }

    impl ToolExecutor for FakeStudio {
        fn state_snapshot(&self, clear_manual_edit: bool) -> Result<Value, String> {
            let manual = if clear_manual_edit {
                self.manual_edit.swap(false, Ordering::SeqCst)
            } else {
                self.manual_edit.load(Ordering::SeqCst)
            };
            Ok(json!({
                "playbackState": if self.playing.load(Ordering::Relaxed) { "playing" } else { "stopped" },
                "title": "Warehouse 4AM",
                "bpm": 132,
                "activeCode": self.active_code.lock().unwrap().clone(),
                "autoEvolve": self.auto_evolve,
                "manualEditSinceLastTool": manual,
                "clock": { "beatsPerBar": 4, "sessionElapsedSeconds": 12, "currentPatternBars": 8.0 }
            }))
        }

        fn play_pattern(
            &self,
            code: &str,
            title: Option<&str>,
            _transition: TransitionKind,
            cycles: Option<u32>,
        ) -> Result<String, String> {
            if self.reject_first_play.swap(false, Ordering::SeqCst) {
                return Err("Unknown sound names: \"sawtoth\" (did you mean \"sawtooth\"?)".to_string());
            }
            self.playing.store(true, Ordering::Relaxed);
            *self.active_code.lock().unwrap() = code.to_string();
            self.played.lock().unwrap().push(code.to_string());
            self.played_cycles.lock().unwrap().push(cycles);
            Ok(format!("Playing \"{}\".", title.unwrap_or("Untitled")))
        }
    }

    #[test]
    fn dj_tools_exposes_only_single_play_tool() {
        let tools = dj_tools();
        let arr = tools.as_array().expect("tools array");
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["function"]["name"], "play");
    }

    #[test]
    fn agent_repairs_rejected_sound_and_plays_over_sse() {
        let server = TestHttpServer::new();
        let addr = server.addr();
        let handle = std::thread::spawn(move || {
            // 1. /v1/models discovery
            let req = server.recv();
            let models = json!({ "data": [{ "id": "inkling-2-mini", "meta": { "n_ctx": 32768 } }] });
            req.respond(200, "application/json", models.to_string().as_bytes());

            // 2. Round 1: play with typo -> rejected immediately with zero sleep
            let req = server.recv();
            let sse1 = concat!(
                "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"function\":{\"name\":\"play\",\"arguments\":\"{\\\"code\\\":\\\"note(\\\\\\\"c2\\\\\\\").s(\\\\\\\"sawtoth\\\\\\\")\\\",\\\"title\\\":\\\"Acid Test\\\"}\"}}]}}]}\n\n",
                "data: [DONE]\n\n"
            );
            req.respond(200, "text/event-stream", sse1.as_bytes());

            // 3. Round 2: fixed play -> accepted (autoEvolve is false so returns immediately)
            let req = server.recv();
            let sse2 = concat!(
                "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c2\",\"function\":{\"name\":\"play\",\"arguments\":\"{\\\"code\\\":\\\"note(\\\\\\\"c2\\\\\\\").s(\\\\\\\"sawtooth\\\\\\\")\\\",\\\"title\\\":\\\"Acid Test\\\"}\"}}]}}]}\n\n",
                "data: [DONE]\n\n"
            );
            req.respond(200, "text/event-stream", sse2.as_bytes());

            // 4. Round 3: final concise commentary with <think> block
            let req = server.recv();
            let sse3 = concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"<think>Fixed typo.</think>Dropping Acid Test at 132 BPM.\"}}]}\n\n",
                "data: [DONE]\n\n"
            );
            req.respond(200, "text/event-stream", sse3.as_bytes());
        });

        let dir = TempDir::new().unwrap();
        let loc = ModelLocator::for_test(dir.path().to_path_buf(), "/bin/true".to_string())
            .with_explicit_url(format!("http://{addr}"));
        let studio = FakeStudio::new(true, false);
        let control = SessionControl::with_sleep_scale(0.005);
        let mut events = Vec::new();
        run_turn(&loc, Vec::new(), "Play acid techno", &studio, &control, &mut |ev| events.push(ev));

        assert_eq!(studio.played.lock().unwrap().as_slice(), &["note(\"c2\").s(\"sawtooth\")"]);
        assert!(events.iter().any(|e| matches!(e, AgentEvent::ThinkingDelta(t) if t.contains("Fixed typo"))));
        assert!(events.iter().any(|e| matches!(e, AgentEvent::Done { reply, .. } if reply.contains("Acid Test"))));
        handle.join().unwrap();
    }

    #[test]
    fn live_dj_play_holds_wakes_on_steer_and_evolves_in_one_tool_per_section() {
        let server = TestHttpServer::new();
        let addr = server.addr();
        let control = SessionControl::with_sleep_scale(0.05);
        let control_for_steer = control.clone();

        let handle = std::thread::spawn(move || {
            // 1. /v1/models
            let req = server.recv();
            let models = json!({ "data": [{ "id": "qa-dj", "meta": { "n_ctx": 32768 } }] });
            req.respond(200, "application/json", models.to_string().as_bytes());

            // 2. Round 1: play opening pattern (omit hold_bars; autoEvolve=true defaults to 16 bars!)
            let req = server.recv();
            let sse1 = concat!(
                "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"function\":{\"name\":\"play\",\"arguments\":\"{\\\"code\\\":\\\"stack(s(\\\\\\\"bd*4\\\\\\\")).cpm(132/4)\\\",\\\"title\\\":\\\"Opening\\\",\\\"note\\\":\\\"Groove settling\\\"}\"}}]}}]}\n\n",
                "data: [DONE]\n\n"
            );
            req.respond(200, "text/event-stream", sse1.as_bytes());

            // 3. Round 2: inspect tool result (must carry user_steer & userMessage) and play evolved acid pattern with hold_bars: 0
            let req = server.recv();
            let body = String::from_utf8_lossy(&req.body).into_owned();
            assert!(body.contains("user_steer"), "play wake result should report user_steer: {body}");
            assert!(body.contains("more acid now"), "play wake result should carry steer prompt: {body}");
            let sse2 = concat!(
                "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c2\",\"function\":{\"name\":\"play\",\"arguments\":\"{\\\"code\\\":\\\"stack(s(\\\\\\\"bd*4\\\\\\\"), note(\\\\\\\"c2\\\\\\\").s(\\\\\\\"sawtooth\\\\\\\")).cpm(132/4)\\\",\\\"title\\\":\\\"Acid Lift\\\",\\\"transition\\\":\\\"blend\\\",\\\"hold_bars\\\":0}\"}}]}}]}\n\n",
                "data: [DONE]\n\n"
            );
            req.respond(200, "text/event-stream", sse2.as_bytes());

            // 4. Round 3: wrap up
            let req = server.recv();
            let sse3 = "data: {\"choices\":[{\"delta\":{\"content\":\"Dropped Acid Lift.\"}}]}\n\ndata: [DONE]\n\n";
            req.respond(200, "text/event-stream", sse3.as_bytes());
        });

        let dir = TempDir::new().unwrap();
        let loc = ModelLocator::for_test(dir.path().to_path_buf(), "/bin/true".to_string())
            .with_explicit_url(format!("http://{addr}"));
        let studio = FakeStudio::new(false, true);

        let mut steered = false;
        let mut saw_sleep_tick = false;
        run_turn(&loc, Vec::new(), "Start warehouse techno", &studio, &control, &mut |ev| {
            if let AgentEvent::SleepTick { bars, .. } = ev {
                saw_sleep_tick = true;
                assert_eq!(bars, Some(DEFAULT_SLEEP_BARS));
                if !steered {
                    steered = true;
                    control_for_steer.steer("more acid now");
                }
            }
        });

        assert!(saw_sleep_tick);
        let played = studio.played.lock().unwrap();
        assert_eq!(played.len(), 2);
        assert!(played[0].contains("bd*4"));
        assert!(played[1].contains("sawtooth"));
        handle.join().unwrap();
    }

    #[test]
    fn play_without_code_holds_active_groove_and_errors_when_stopped() {
        let studio = FakeStudio::new(false, true);
        let control = SessionControl::with_sleep_scale(0.005);

        // When stopped, omitting `code` returns a clear error.
        let out = execute_play_tool(&json!({ "hold_bars": 8 }), &studio, &control, &mut |_| {});
        assert!(matches!(out, PlayOutcome::Completed { ok: false, slept: false, .. }));

        // Once playing, omitting `code` holds without mutating active playback.
        studio.playing.store(true, Ordering::Relaxed);
        *studio.active_code.lock().unwrap() = "s(\"bd*4\").cpm(132/4)".to_string();
        let out = execute_play_tool(&json!({ "hold_bars": 8, "note": "Keep riding" }), &studio, &control, &mut |_| {});
        match out {
            PlayOutcome::Completed { ok, slept, output, .. } => {
                assert!(ok && slept);
                assert!(!output.contains('\n'), "tool wake output should be compact JSON: {output}");
                let parsed: Value = serde_json::from_str(&output).expect("valid compact JSON");
                assert_eq!(parsed["held"], json!(true));
                assert!(studio.played.lock().unwrap().is_empty());
            }
            PlayOutcome::Aborted => panic!("unexpected abort"),
        }
    }

    #[test]
    fn stamp_prompt_includes_active_code_and_consumes_manual_edit_flag() {
        let studio = FakeStudio::new(false, true);
        studio.playing.store(true, Ordering::Relaxed);
        studio.manual_edit.store(true, Ordering::SeqCst);
        *studio.active_code.lock().unwrap() = "stack(s(\"bd*4\")).cpm(132/4)".to_string();

        let stamped = stamp_prompt_with_state("More acid", &studio);
        assert!(stamped.contains("Active code:"));
        assert!(stamped.contains("stack(s(\"bd*4\")).cpm(132/4)"));
        assert!(stamped.contains("manually edited"));
        // Flag was consumed once stamped into the prompt.
        assert!(!studio.manual_edit.load(Ordering::SeqCst));
    }

    #[test]
    fn stamp_prompt_reports_bounded_set_log_tail_with_total_count() {
        struct TailStudio;
        impl ToolExecutor for TailStudio {
            fn state_snapshot(&self, _clear_manual_edit: bool) -> Result<Value, String> {
                let tail: Vec<Value> = (16..=35)
                    .map(|i| json!({ "title": format!("Section {i}"), "bpm": 130, "playedSeconds": 30 }))
                    .collect();
                Ok(json!({
                    "playbackState": "playing",
                    "title": "Section 35",
                    "bpm": 130,
                    "activeCode": "s(\"bd*4\").cpm(130/4)",
                    "autoEvolve": true,
                    "manualEditSinceLastTool": false,
                    "clock": {
                        "beatsPerBar": 4,
                        "sessionElapsedSeconds": 1050,
                        "currentPatternBars": 16.0,
                        "transitionsPlayed": 35,
                        "setLogTotal": 35,
                        "setLog": tail,
                    }
                }))
            }
            fn play_pattern(
                &self,
                _: &str,
                _: Option<&str>,
                _: TransitionKind,
                _: Option<u32>,
            ) -> Result<String, String> {
                Ok("ok".to_string())
            }
        }
        let stamped = stamp_prompt_with_state("Keep building", &TailStudio);
        assert!(stamped.contains("Recent set (last 20 of 35): Section 16"), "got: {stamped}");
        assert!(stamped.contains("Section 35 (130 BPM, 30s)"));
    }

    #[test]
    fn missing_local_model_emits_model_unavailable_event() {
        let dir = TempDir::new().unwrap();
        let loc = ModelLocator::for_test(dir.path().to_path_buf(), "/bin/false".to_string());
        let studio = FakeStudio::new(false, true);
        let control = SessionControl::with_sleep_scale(0.01);
        let mut unavailable = false;
        run_turn(&loc, Vec::new(), "Play dub techno", &studio, &control, &mut |ev| {
            if matches!(ev, AgentEvent::ModelUnavailable(_)) {
                unavailable = true;
            }
        });
        assert!(unavailable, "expected ModelUnavailable when no local model server is reachable");
    }

    #[test]
    fn compact_session_history_shrinks_old_outputs_and_preserves_initial_prompt() {
        let pretty_wake = serde_json::to_string_pretty(&json!({
            "played": "Playing \"Opening\".",
            "bars": 16,
            "wokenBy": "user_steer",
            "userMessage": "bring in acid 303 bass",
            "state": { "activeCode": "x".repeat(4000) }
        }))
        .unwrap();
        let mut history = vec![
            json!({ "role": "user", "content": "Dark warehouse techno" }),
            json!({ "role": "assistant", "content": null, "tool_calls": [{ "id": "c1", "type": "function", "function": { "name": "play", "arguments": "{}" } }] }),
            json!({ "role": "tool", "tool_call_id": "c1", "content": pretty_wake.clone() }),
            json!({ "role": "assistant", "content": null, "tool_calls": [{ "id": "c2", "type": "function", "function": { "name": "play", "arguments": "{}" } }] }),
            json!({ "role": "tool", "tool_call_id": "c2", "content": "Playing 2" }),
            json!({ "role": "assistant", "content": null, "tool_calls": [{ "id": "c3", "type": "function", "function": { "name": "play", "arguments": "{}" } }] }),
            json!({ "role": "tool", "tool_call_id": "c3", "content": "Playing 3" }),
            json!({ "role": "assistant", "content": null, "tool_calls": [{ "id": "c4", "type": "function", "function": { "name": "play", "arguments": "{}" } }] }),
            json!({ "role": "tool", "tool_call_id": "c4", "content": "Playing 4" }),
        ];

        // When total history already fits the context budget, nothing is compacted.
        let mut within_budget = history.clone();
        compact_session_history(&mut within_budget, 50_000);
        assert_eq!(within_budget[2]["content"], pretty_wake);

        // When total history exceeds budget, older pretty-printed JSON payloads are summarized
        // with structured fields rather than losing userMessage to "{".
        compact_session_history(&mut history, 1200);
        assert_eq!(history[0]["content"], "Dark warehouse techno");
        let serialized_len: usize = history.iter().map(|m| m.to_string().len()).sum();
        assert!(serialized_len <= 1200, "compacted history should fit budget (got {serialized_len})");
        let c1_content = history[2]["content"].as_str().unwrap();
        assert!(c1_content.contains("Playing \"Opening\"."), "missing played summary: {c1_content}");
        assert!(c1_content.contains("user_steer"), "missing wokenBy summary: {c1_content}");
        assert!(c1_content.contains("bring in acid 303 bass"), "missing userMessage: {c1_content}");
    }

    #[test]
    fn compact_session_history_runs_linearly_on_large_sessions_and_handles_multi_user_turns() {
        let mut history = Vec::with_capacity(2_005);
        history.push(json!({ "role": "user", "content": "Opening warehouse set" }));
        for i in 0..1_000 {
            let call_id = format!("c{i}");
            history.push(json!({
                "role": "assistant",
                "content": null,
                "tool_calls": [{ "id": call_id, "type": "function", "function": { "name": "play", "arguments": "{}" } }]
            }));
            history.push(json!({
                "role": "tool",
                "tool_call_id": call_id,
                "content": json!({
                    "played": format!("Playing \"Section {i}\"."),
                    "bars": 16,
                    "wokenBy": "elapsed",
                    "state": { "activeCode": "x".repeat(400) }
                }).to_string()
            }));
        }

        let start = Instant::now();
        compact_session_history(&mut history, 10_000);
        let elapsed = start.elapsed();
        assert!(elapsed < Duration::from_millis(500), "O(N) compaction took too long: {elapsed:?}");

        assert_eq!(history[0]["content"], "Opening warehouse set");
        let serialized_len: usize = history.iter().map(json_serialized_len).sum();
        assert!(serialized_len <= 10_000, "compacted history exceeded budget: {serialized_len}");
        assert!(history.len() >= 3);

        // Multi-user-turn dropping advances past earlier user prompts while preserving at least 4 messages.
        let mut multi = vec![
            json!({ "role": "user", "content": "vibe 1 ".repeat(60) }),
            json!({ "role": "assistant", "content": "ok 1 ".repeat(60) }),
            json!({ "role": "user", "content": "vibe 2 ".repeat(60) }),
            json!({ "role": "assistant", "content": "ok 2 ".repeat(60) }),
            json!({ "role": "user", "content": "vibe 3" }),
            json!({ "role": "assistant", "content": "ok 3" }),
            json!({ "role": "user", "content": "vibe 4" }),
            json!({ "role": "assistant", "content": "ok 4" }),
        ];
        compact_session_history(&mut multi, 300);
        assert_eq!(multi[0]["content"], "vibe 3");
        assert_eq!(multi.len(), 4);
    }

    #[test]
    fn abort_immediately_shuts_down_stalled_prefill_and_releases_model_hold() {
        use std::fs::{self, OpenOptions};
        use std::net::TcpListener;
        use std::sync::mpsc;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (connected_tx, connected_rx) = mpsc::channel::<()>();
        let (done_tx, done_rx) = mpsc::channel::<()>();

        let server_thread = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                // Read POST request headers, then stall indefinitely (simulating slow prefill).
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let _ = connected_tx.send(());
                // Hold the socket open until the client shuts it down or test finishes.
                let _ = done_rx.recv_timeout(Duration::from_secs(5));
            }
        });

        // Set up an active OmarchyLocal model so run_turn acquires a real flock(LOCK_SH) ModelHold.
        let dir = TempDir::new().unwrap();
        let state_dir = dir.path().join(".local/state/omarchy/agent-local");
        let cfg_dir = dir.path().join(".config/omarchy/agent-local");
        fs::create_dir_all(&state_dir).unwrap();
        fs::create_dir_all(&cfg_dir).unwrap();
        fs::write(
            state_dir.join("status.json"),
            json!({
                "models": {
                    "qwen3.5-9b": {
                        "kind": "text",
                        "name": "Qwen 3.5",
                        "ctx": 32768,
                        "endpoint": format!("http://{addr}/v1"),
                        "unit": "active"
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        let hold_path = state_dir.join("holds/qwen3.5-9b");

        let loc = ModelLocator::for_test(dir.path().to_path_buf(), "/bin/true".to_string());
        let studio = Arc::new(FakeStudio::new(false, false));
        let control = SessionControl::with_sleep_scale(0.01);
        let control_worker = control.clone();
        let studio_worker = studio.clone();

        let worker = std::thread::spawn(move || {
            let mut events = Vec::new();
            run_turn(&loc, Vec::new(), "Play techno", studio_worker.as_ref(), &control_worker, &mut |ev| {
                events.push(ev);
            });
            events
        });

        connected_rx.recv_timeout(Duration::from_secs(3)).expect("client should connect and send prefill request");

        // While the request is stalled mid-prefill, ModelHold must hold LOCK_SH (blocking LOCK_EX).
        let probe = OpenOptions::new().create(true).append(true).open(&hold_path).unwrap();
        assert!(
            matches!(probe.try_lock(), Err(fs::TryLockError::WouldBlock)),
            "ModelHold should pin LOCK_SH while request is in flight"
        );

        let abort_start = Instant::now();
        control.abort();
        let events = worker.join().expect("worker thread should exit cleanly");
        let abort_elapsed = abort_start.elapsed();

        let _ = done_tx.send(());
        server_thread.join().unwrap();

        assert!(
            abort_elapsed < Duration::from_millis(500),
            "abort should immediately interrupt stalled prefill socket (took {abort_elapsed:?})"
        );
        assert!(events.iter().any(|e| matches!(e, AgentEvent::Aborted)), "expected Aborted event, got {events:?}");

        // ModelHold must be dropped immediately on abort, releasing LOCK_SH.
        probe.try_lock().expect("ModelHold LOCK_SH should be released immediately after abort");
    }

    #[test]
    fn abort_immediately_shuts_down_stalled_mid_sse_stream_without_returning_done() {
        use std::net::TcpListener;
        use std::sync::mpsc;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (done_tx, done_rx) = mpsc::channel::<()>();

        let server_thread = std::thread::spawn(move || {
            // 1. /v1/models discovery
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let body = json!({ "data": [{ "id": "mock-sse", "meta": { "n_ctx": 32768 } }] }).to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
            // 2. /v1/chat/completions: emit one SSE delta, then stall mid-stream.
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 8192];
                let _ = stream.read(&mut buf);
                let headers = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
                let first_event = "data: {\"choices\":[{\"delta\":{\"content\":\"Starting groove now\"}}]}\n\n";
                let _ = stream.write_all(headers.as_bytes());
                let _ = stream.write_all(first_event.as_bytes());
                let _ = stream.flush();
                let _ = done_rx.recv_timeout(Duration::from_secs(5));
            }
        });

        let dir = TempDir::new().unwrap();
        let loc = ModelLocator::for_test(dir.path().to_path_buf(), "/bin/true".to_string())
            .with_explicit_url(format!("http://{addr}"));
        let studio = Arc::new(FakeStudio::new(false, false));
        let control = SessionControl::with_sleep_scale(0.01);
        let control_worker = control.clone();
        let studio_worker = studio.clone();
        let (delta_tx, delta_rx) = mpsc::channel::<String>();

        let worker = std::thread::spawn(move || {
            let mut events = Vec::new();
            run_turn(&loc, Vec::new(), "Start dub techno", studio_worker.as_ref(), &control_worker, &mut |ev| {
                if let AgentEvent::TextDelta(t) = &ev {
                    let _ = delta_tx.send(t.clone());
                }
                events.push(ev);
            });
            events
        });

        let first = delta_rx.recv_timeout(Duration::from_secs(3)).expect("should receive first SSE token delta");
        assert!(first.starts_with("Starting"), "unexpected first delta: {first:?}");

        let abort_start = Instant::now();
        control.abort();
        let events = worker.join().expect("worker should exit cleanly");
        let abort_elapsed = abort_start.elapsed();

        let _ = done_tx.send(());
        server_thread.join().unwrap();

        assert!(
            abort_elapsed < Duration::from_millis(500),
            "abort should interrupt stalled SSE read_line immediately (took {abort_elapsed:?})"
        );
        assert!(events.iter().any(|e| matches!(e, AgentEvent::Aborted)), "expected Aborted, got {events:?}");
        assert!(!events.iter().any(|e| matches!(e, AgentEvent::Done { .. })), "must not treat shutdown EOF as Done");
    }

    #[test]
    fn abort_immediately_shuts_down_stalled_https_tls_handshake() {
        use std::net::TcpListener;
        use std::sync::mpsc;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (connected_tx, connected_rx) = mpsc::channel::<()>();
        let (done_tx, done_rx) = mpsc::channel::<()>();

        let server_thread = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                // Read TLS ClientHello bytes, then stall before ServerHello.
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let _ = connected_tx.send(());
                let _ = done_rx.recv_timeout(Duration::from_secs(5));
            }
        });

        let model = DiscoveredModel {
            url: format!("https://{addr}/v1"),
            api_key: None,
            model_id: "paired-tls".to_string(),
            display_name: "Paired TLS".to_string(),
            context: 32_768,
            source: crate::model::ModelSource::OmarchyPaired { recipe: "host/paired".to_string() },
        };
        let tools = dj_tools();
        let messages = vec![json!({ "role": "user", "content": "Play house" })];
        let control = SessionControl::with_sleep_scale(0.01);
        let control_worker = control.clone();

        let worker = std::thread::spawn(move || {
            stream_round(&model, &messages, &tools, true, None, &control_worker, &mut |_| {})
        });

        connected_rx.recv_timeout(Duration::from_secs(3)).expect("TLS client should connect");
        let abort_start = Instant::now();
        control.abort();
        let res = worker.join().expect("worker thread should exit");
        let abort_elapsed = abort_start.elapsed();

        let _ = done_tx.send(());
        server_thread.join().unwrap();

        assert!(
            abort_elapsed < Duration::from_millis(500),
            "abort should interrupt stalled HTTPS/TLS handshake immediately (took {abort_elapsed:?})"
        );
        assert!(matches!(res, Err(RoundErr::Aborted)));
    }

    #[test]
    fn resolve_sleep_duration_honors_unclamped_bars_seconds_tempos_and_meters() {
        // 64 bars at 76 BPM ambient preset = 202.105s (no longer clipped to 180s).
        let ambient = json!({ "bpm": 76, "clock": { "beatsPerBar": 4 } });
        let (secs, bars) = resolve_sleep_duration(Some(64), None, &ambient);
        assert_eq!(bars, Some(64));
        assert!((secs - (64.0 * 60.0 / 76.0 * 4.0)).abs() < 1e-6);

        // 2 bars at 168 BPM jungle = 2.857s (no longer stretched to 4s).
        let jungle = json!({ "bpm": 168, "clock": { "beatsPerBar": 4 } });
        let (secs, bars) = resolve_sleep_duration(Some(2), None, &jungle);
        assert_eq!(bars, Some(2));
        assert!((secs - (2.0 * 60.0 / 168.0 * 4.0)).abs() < 1e-6);

        // 128 bars and 300s holds are not capped at 64 bars / 180s.
        let techno = json!({ "bpm": 120, "clock": { "beatsPerBar": 4 } });
        assert_eq!(resolve_sleep_duration(Some(128), None, &techno), (256.0, Some(128)));
        assert_eq!(resolve_sleep_duration(None, Some(300.0), &techno), (300.0, Some(150)));

        // Slow drone (<40 BPM), fast breakcore (>260 BPM), and compound meters (9/8, 12/8).
        let drone = json!({ "bpm": 30, "clock": { "beatsPerBar": 4 } });
        assert_eq!(resolve_sleep_duration(Some(16), None, &drone), (128.0, Some(16)));
        let breakcore = json!({ "bpm": 300, "clock": { "beatsPerBar": 4 } });
        assert!((resolve_sleep_duration(Some(16), None, &breakcore).0 - 12.8).abs() < 1e-6);
        let nine_eight = json!({ "bpm": 120, "clock": { "beatsPerBar": 9 } });
        assert_eq!(resolve_sleep_duration(Some(4), None, &nine_eight), (18.0, Some(4)));
        let twelve_eight = json!({ "bpm": 120, "clock": { "beatsPerBar": 12 } });
        assert_eq!(resolve_sleep_duration(Some(4), None, &twelve_eight), (24.0, Some(4)));
    }

    #[test]
    fn wait_for_respects_short_and_long_durations_without_clamping() {
        let control = SessionControl::with_sleep_scale(0.0005);
        let (short_secs, short_reason) = control.wait_for(1.0, |_| {});
        assert_eq!(short_reason, WakeReason::Elapsed);
        assert!((short_secs - 1.0).abs() < 1e-6);

        let (long_secs, long_reason) = control.wait_for(250.0, |_| {});
        assert_eq!(long_reason, WakeReason::Elapsed);
        assert!((long_secs - 250.0).abs() < 1e-6);
    }

    #[test]
    fn execute_play_tool_passes_large_cycles_and_rejects_invalid_cycles() {
        let studio = FakeStudio::new(false, false);
        let control = SessionControl::with_sleep_scale(0.005);

        let out = execute_play_tool(
            &json!({ "code": "s(\"bd*4\").cpm(120/4)", "transition": "blend", "cycles": 64 }),
            &studio,
            &control,
            &mut |_| {},
        );
        assert!(matches!(out, PlayOutcome::Completed { ok: true, .. }));
        assert_eq!(studio.played_cycles.lock().unwrap().as_slice(), &[Some(64)]);

        let bad = execute_play_tool(
            &json!({ "code": "s(\"bd*4\").cpm(120/4)", "cycles": 0 }),
            &studio,
            &control,
            &mut |_| {},
        );
        assert!(matches!(bad, PlayOutcome::Completed { ok: false, .. }));
    }

    #[test]
    #[ignore = "live: queries running local model at 127.0.0.1:9931"]
    fn live_local_model_composes_valid_strudel_set() {
        struct CaptureStudio {
            playing: AtomicBool,
            patterns: Mutex<Vec<(String, String)>>,
        }
        impl ToolExecutor for CaptureStudio {
            fn state_snapshot(&self, _clear_manual_edit: bool) -> Result<Value, String> {
                let n = self.patterns.lock().unwrap().len();
                Ok(json!({
                    "playbackState": if self.playing.load(Ordering::Relaxed) { "playing" } else { "stopped" },
                    "title": if n == 0 { "Warehouse 4AM" } else { "Active Section" },
                    "bpm": 132,
                    "autoEvolve": n < 2,
                    "clock": {
                        "localTime": "23:40",
                        "timeOfDay": "night",
                        "beatsPerBar": 4,
                        "barDurationSeconds": 1.82,
                        "sessionElapsedSeconds": n * 32,
                        "currentPatternElapsedSeconds": if n > 0 { 32 } else { 0 },
                        "currentPatternBars": if n > 0 { 16.0 } else { 0.0 },
                        "transitionsPlayed": n,
                    }
                }))
            }
            fn play_pattern(
                &self,
                code: &str,
                title: Option<&str>,
                _transition: TransitionKind,
                _cycles: Option<u32>,
            ) -> Result<String, String> {
                self.playing.store(true, Ordering::Relaxed);
                self.patterns.lock().unwrap().push((title.unwrap_or("Untitled").into(), code.into()));
                Ok(format!("Playing \"{}\".", title.unwrap_or("Untitled")))
            }
        }

        let loc = ModelLocator::from_env();
        let studio = CaptureStudio { playing: AtomicBool::new(false), patterns: Mutex::new(Vec::new()) };
        let control = SessionControl::with_sleep_scale(0.005);
        let control_wake = control.clone();
        let mut tool_log = Vec::new();
        let mut final_reply = String::new();
        let mut sleeps_seen = 0usize;
        run_turn(
            &loc,
            Vec::new(),
            "DJ a 132 BPM dark warehouse acid techno session: play an opening pattern holding 16 bars, then blend into an evolved acid lift.",
            &studio,
            &control,
            &mut |ev| match ev {
                AgentEvent::ToolStart { summary } => tool_log.push(summary),
                AgentEvent::SleepDone => {
                    sleeps_seen += 1;
                    if sleeps_seen >= 2 {
                        control_wake.wake(WakeReason::AutoEvolveDisabled);
                    }
                }
                AgentEvent::SleepTick { .. } if sleeps_seen >= 1 && studio.patterns.lock().unwrap().len() >= 2 => {
                    control_wake.wake(WakeReason::AutoEvolveDisabled);
                }
                AgentEvent::Done { reply, .. } => final_reply = reply,
                AgentEvent::Error(e) => panic!("live agent error: {e}"),
                _ => {}
            },
        );
        let pats = studio.patterns.lock().unwrap();
        eprintln!("Tools called: {tool_log:?}");
        eprintln!("Sleeps completed: {sleeps_seen}");
        eprintln!("Reply: {final_reply}");
        for (title, code) in pats.iter() {
            eprintln!("--- {title} ---\n{code}\n");
        }
        assert!(pats.len() >= 2, "live local model should play opening and evolved pattern (got {})", pats.len());
        assert!(sleeps_seen >= 1, "live local model should hold between transitions");
    }
}
