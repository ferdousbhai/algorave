//! Pure-Rust local streaming DJ agent over OpenAI-compatible `/chat/completions`.
//! Reuses Ghost's & Lastbook's proven patterns: minimalist self-documenting tools,
//! Inkling `reasoning_effort` calibration with HTTP 400 fallback, inline `<think>`
//! splitting, sliding-window context trimming, and deterministic tool_call replay.

use crate::model::{DiscoveredModel, ModelLocator, http_agent};
use crate::presets::format_presets_for_agent;
use crate::skills::{SYSTEM_PROMPT, find_skill, topic_list};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const MAX_ROUNDS_WITHOUT_SLEEP: usize = 10;
const ROUND_TIMEOUT: Duration = Duration::from_secs(180);
const MAX_ERROR_BODY: usize = 16 * 1024;
const MAX_SECTIONS_PER_SET: usize = 8;
pub const MIN_SLEEP_SECS: f64 = 4.0;
pub const MAX_SLEEP_SECS: f64 = 180.0;
pub const DEFAULT_SLEEP_BARS: u32 = 16;

#[derive(Clone, Debug, PartialEq, Eq)]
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
/// Supports instant cancellation, early "Next now" wake-up, and live steering while sleeping.
pub struct SessionControl {
    abort: AtomicBool,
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
            sleeping: AtomicBool::new(false),
            sleep_scale: sleep_scale.clamp(0.0005, 10.0),
            inner: Mutex::new(ControlInner::default()),
            cvar: Condvar::new(),
        })
    }

    pub fn is_aborted(&self) -> bool {
        self.abort.load(Ordering::Relaxed)
    }

    pub fn is_sleeping(&self) -> bool {
        self.sleeping.load(Ordering::Relaxed)
    }

    pub fn abort(&self) {
        self.abort.store(true, Ordering::Relaxed);
        if let Ok(mut g) = self.inner.lock() {
            g.wake_reason = Some(WakeReason::Stopped);
        }
        self.cvar.notify_all();
    }

    pub fn wake(&self, reason: WakeReason) {
        if let Ok(mut g) = self.inner.lock() {
            g.wake_reason = Some(reason);
        }
        self.cvar.notify_all();
    }

    pub fn steer(&self, message: impl Into<String>) {
        if let Ok(mut g) = self.inner.lock() {
            g.steer_message = Some(message.into());
        }
        self.cvar.notify_all();
    }

    /// Sleep for `logical_secs` (scaled by `sleep_scale` for tests/QA), emitting countdown ticks
    /// once per second and waking immediately on `abort`, `wake`, or `steer`.
    pub fn wait_for(&self, logical_secs: f64, mut on_tick: impl FnMut(u64)) -> (f64, WakeReason) {
        struct SleepFlag<'a>(&'a AtomicBool);
        impl Drop for SleepFlag<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Relaxed);
            }
        }

        let clamped = logical_secs.clamp(MIN_SLEEP_SECS, MAX_SLEEP_SECS);
        let scaled = (clamped * self.sleep_scale).max(0.02);
        let start = Instant::now();
        let deadline = start + Duration::from_secs_f64(scaled);

        self.sleeping.store(true, Ordering::Relaxed);
        let _guard = SleepFlag(&self.sleeping);

        let mut last_tick_rem: Option<u64> = None;
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());

        loop {
            if self.abort.load(Ordering::Relaxed) {
                let elapsed = (start.elapsed().as_secs_f64() / self.sleep_scale).min(clamped);
                return (elapsed, WakeReason::Stopped);
            }
            if let Some(msg) = guard.steer_message.take() {
                let elapsed = (start.elapsed().as_secs_f64() / self.sleep_scale).min(clamped);
                return (elapsed, WakeReason::UserSteer(msg));
            }
            if let Some(reason) = guard.wake_reason.take() {
                let elapsed = (start.elapsed().as_secs_f64() / self.sleep_scale).min(clamped);
                return (elapsed, reason);
            }

            let now = Instant::now();
            if now >= deadline {
                return (clamped, WakeReason::Elapsed);
            }

            let rem_real = deadline.saturating_duration_since(now);
            let rem_logical = (rem_real.as_secs_f64() / self.sleep_scale).ceil() as u64;
            if last_tick_rem != Some(rem_logical) {
                last_tick_rem = Some(rem_logical);
                drop(guard);
                on_tick(rem_logical);
                guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                continue;
            }

            let step = rem_real.min(Duration::from_millis(250));
            let (g, _) = self.cvar.wait_timeout(guard, step).unwrap_or_else(|e| e.into_inner());
            guard = g;
        }
    }
}

/// Returns `(HH:MM, time_of_day_label)` in the user's local timezone.
pub fn local_clock_info() -> (String, &'static str) {
    if let Ok(now) = gtk::glib::DateTime::now_local() {
        let hour = now.hour();
        let label = match hour {
            0..=4 => "late night",
            5..=7 => "early morning",
            8..=11 => "morning",
            12..=16 => "afternoon",
            17..=20 => "evening",
            _ => "night",
        };
        let hhmm = now.format("%H:%M").map(|s| s.to_string()).unwrap_or_else(|_| format!("{hour:02}:00"));
        (hhmm, label)
    } else {
        ("00:00".to_string(), "night")
    }
}

/// Computes requested wait duration (in seconds) and optional bar count from tool/CLI args and live state.
pub fn resolve_sleep_duration(bars: Option<u32>, seconds: Option<f64>, state: &Value) -> (f64, Option<u32>) {
    let bpm = state.get("bpm").and_then(Value::as_f64).filter(|b| *b >= 40.0 && *b <= 260.0).unwrap_or(120.0);
    let beats_per_bar = state
        .get("clock")
        .and_then(|c| c.get("beatsPerBar"))
        .and_then(Value::as_f64)
        .filter(|b| *b >= 2.0 && *b <= 8.0)
        .unwrap_or(4.0);
    let bar_secs = (60.0 / bpm) * beats_per_bar;

    if let Some(raw_bars) = bars {
        let clamped_bars = raw_bars.clamp(2, 64);
        let secs = (clamped_bars as f64 * bar_secs).clamp(MIN_SLEEP_SECS, MAX_SLEEP_SECS);
        return (secs, Some(clamped_bars));
    }
    if let Some(raw_secs) = seconds.filter(|s| s.is_finite()) {
        let secs = raw_secs.clamp(MIN_SLEEP_SECS, MAX_SLEEP_SECS);
        let est_bars = ((secs / bar_secs).round() as u32).max(1);
        return (secs, Some(est_bars));
    }
    let secs = (DEFAULT_SLEEP_BARS as f64 * bar_secs).clamp(MIN_SLEEP_SECS, MAX_SLEEP_SECS);
    (secs, Some(DEFAULT_SLEEP_BARS))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SetSectionSpec {
    pub code: String,
    pub title: String,
    pub minutes: f64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QueueMode {
    Replace,
    Append,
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
    fn get_state(&self) -> Result<Value, String>;
    fn play_pattern(
        &self,
        code: &str,
        title: Option<&str>,
        transition: TransitionKind,
        cycles: Option<u32>,
    ) -> Result<String, String>;
    fn queue_set(&self, sections: Vec<SetSectionSpec>, mode: QueueMode) -> Result<String, String>;
    fn stop(&self) -> Result<String, String>;
}

/// Minimalist 6-tool schema declared to the local model.
pub fn dj_tools() -> Value {
    json!([
        {
            "type": "function",
            "function": {
                "name": "read_skill",
                "description": "Read a built-in Strudel & Algorave guide: vocabulary, composition, genres, transitions, or presets.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "topic": {
                            "type": "string",
                            "enum": ["vocabulary", "composition", "genres", "transitions", "presets"]
                        }
                    },
                    "required": ["topic"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "get_state",
                "description": "Inspect active pattern code, title, BPM, playback state, local wall clock, session elapsed time, bars played, queue, and set timeline.",
                "parameters": {
                    "type": "object",
                    "properties": {},
                    "required": []
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "play_pattern",
                "description": "Validate against live Strudel sound registry and play/crossfade one Strudel expression.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "code": { "type": "string" },
                        "title": { "type": "string" },
                        "transition": { "type": "string", "enum": ["blend", "handoff", "cut"] },
                        "cycles": { "type": "integer" }
                    },
                    "required": ["code", "title"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "sleep",
                "description": "Let the active pattern breathe in real musical time before your next transition. Wakes early if the listener steers or skips, returning fresh clock/elapsed/bars state.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "bars": { "type": "integer", "description": "Musical bars to wait (4-64, e.g. 16 or 24), converted via active BPM." },
                        "seconds": { "type": "number", "description": "Explicit seconds to wait (4-180) when not specifying bars." },
                        "note": { "type": "string", "description": "Short live cue shown on the studio countdown (e.g. 'Letting the 909 pocket settle')." }
                    },
                    "required": []
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "queue_set",
                "description": "Validate all sections and queue a pre-planned multi-section set (mode: replace or append).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "mode": { "type": "string", "enum": ["replace", "append"] },
                        "sections": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "code": { "type": "string" },
                                    "title": { "type": "string" },
                                    "minutes": { "type": "number" }
                                },
                                "required": ["code", "title"]
                            }
                        }
                    },
                    "required": ["sections"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "stop",
                "description": "Stop playback and clear the active queue.",
                "parameters": {
                    "type": "object",
                    "properties": {},
                    "required": []
                }
            }
        }
    ])
}

/// Run one local DJ session (single prompt or continuous live `play_pattern -> sleep -> play_pattern` loop).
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
    let stamped = stamp_prompt_with_clock(user_prompt, executor);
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

        for (idx, (call, args, parse_err)) in parsed_calls.into_iter().enumerate() {
            if control.is_aborted() {
                return Err(LoopError::Aborted);
            }
            let start_summary = summarize_tool_call(&call.name, &args);
            on_event(AgentEvent::ToolStart { summary: start_summary });
            let (ok, mut output, end_summary, slept) = if let Some(err) = parse_err {
                (false, err.clone(), err, false)
            } else if call.name == "sleep" {
                match execute_sleep_tool(&args, executor, control, on_event) {
                    SleepOutcome::Completed { ok, output, summary, slept, stop_session } => {
                        if stop_session {
                            paused_auto_evolve = true;
                        }
                        (ok, output, summary, slept)
                    }
                    SleepOutcome::Aborted => return Err(LoopError::Aborted),
                }
            } else {
                let (ok, out, sum) = execute_tool(&call.name, &args, executor);
                (ok, out, sum, false)
            };

            if slept {
                rounds_since_sleep = 0;
            }
            if idx + 1 == total && !slept && rounds_left <= 2 {
                output.push_str(&format!(
                    "\n[Rounds left in this cycle: {rounds_left}. Play valid music and call sleep() or finish concisely.]"
                ));
            }
            on_event(AgentEvent::ToolEnd { ok, summary: end_summary });
            history.push(json!({
                "role": "tool",
                "tool_call_id": call.id,
                "content": output,
            }));
            if call.name == "play_pattern" || call.name == "queue_set" || slept {
                on_event(AgentEvent::HistoryUpdate(history.clone()));
            }
            if paused_auto_evolve {
                return Ok(("Auto-Evolve paused — holding the current pattern.".to_string(), history));
            }
        }
    }
}

enum SleepOutcome {
    Completed { ok: bool, output: String, summary: String, slept: bool, stop_session: bool },
    Aborted,
}

fn execute_sleep_tool(
    args: &Value,
    executor: &dyn ToolExecutor,
    control: &Arc<SessionControl>,
    on_event: &mut dyn FnMut(AgentEvent),
) -> SleepOutcome {
    let pre_state = match executor.get_state() {
        Ok(s) => s,
        Err(err) => {
            return SleepOutcome::Completed {
                ok: false,
                output: err.clone(),
                summary: err,
                slept: false,
                stop_session: false,
            };
        }
    };
    if pre_state.get("playbackState").and_then(Value::as_str) == Some("stopped") {
        let msg = "Nothing is playing right now — call play_pattern first before calling sleep.".to_string();
        return SleepOutcome::Completed {
            ok: false,
            output: msg.clone(),
            summary: msg,
            slept: false,
            stop_session: false,
        };
    }

    let req_bars = args.get("bars").and_then(Value::as_u64).map(|b| b as u32);
    let req_secs = args.get("seconds").and_then(Value::as_f64);
    let note = args.get("note").and_then(Value::as_str).map(str::trim).unwrap_or("").to_string();
    let (target_secs, resolved_bars) = resolve_sleep_duration(req_bars, req_secs, &pre_state);

    let (slept_secs, wake) = control.wait_for(target_secs, |remaining_secs| {
        on_event(AgentEvent::SleepTick { remaining_secs, bars: resolved_bars, note: note.clone() });
    });
    on_event(AgentEvent::SleepDone);

    if matches!(wake, WakeReason::Stopped) || control.is_aborted() {
        return SleepOutcome::Aborted;
    }

    let post_state = executor.get_state().unwrap_or(pre_state);
    let stop_session = matches!(wake, WakeReason::AutoEvolveDisabled);
    let mut payload = json!({
        "sleptSeconds": (slept_secs * 10.0).round() / 10.0,
        "requestedSeconds": (target_secs * 10.0).round() / 10.0,
        "bars": resolved_bars,
        "wokenBy": wake.as_str(),
        "state": post_state,
    });
    let summary = match &wake {
        WakeReason::Elapsed => format!("Waited {:.0}s", slept_secs.round()),
        WakeReason::UserNext => format!("Next requested after {:.0}s", slept_secs.round()),
        WakeReason::UserSteer(msg) => {
            payload["userMessage"] = json!(msg);
            format!("Steered after {:.0}s", slept_secs.round())
        }
        WakeReason::AutoEvolveDisabled => "Auto-Evolve paused".to_string(),
        WakeReason::Stopped => "Stopped".to_string(),
    };
    let text = serde_json::to_string_pretty(&payload).unwrap_or_else(|_| payload.to_string());
    SleepOutcome::Completed { ok: true, output: text, summary, slept: true, stop_session }
}

fn stamp_prompt_with_clock(user_prompt: &str, executor: &dyn ToolExecutor) -> String {
    let (hhmm, tod) = local_clock_info();
    let Ok(st) = executor.get_state() else {
        return format!("[Local time: {hhmm} ({tod})]\n{user_prompt}");
    };
    let playback = st.get("playbackState").and_then(Value::as_str).unwrap_or("stopped");
    let auto_evolve = st.get("autoEvolve").and_then(Value::as_bool).unwrap_or(true);
    let title = st.get("title").and_then(Value::as_str).unwrap_or("");
    let bpm = st.get("bpm").and_then(Value::as_u64);
    let elapsed = st.get("clock").and_then(|c| c.get("sessionElapsedSeconds")).and_then(Value::as_u64).unwrap_or(0);
    let mut header = format!("[Local time: {hhmm} ({tod}) · playback: {playback}");
    if !title.is_empty() && playback != "stopped" {
        header.push_str(&format!(" \"{title}\""));
    }
    if let Some(b) = bpm {
        header.push_str(&format!(" · {b} BPM"));
    }
    if elapsed > 0 {
        header.push_str(&format!(" · set elapsed: {}m {:02}s", elapsed / 60, elapsed % 60));
    }
    header.push_str(&format!(" · autoEvolve: {auto_evolve}]"));
    format!("{header}\n{user_prompt}")
}

fn execute_tool(name: &str, args: &Value, executor: &dyn ToolExecutor) -> (bool, String, String) {
    match name {
        "read_skill" => {
            let topic = args.get("topic").and_then(Value::as_str).unwrap_or("").trim();
            if topic.eq_ignore_ascii_case("presets") {
                let text = format_presets_for_agent();
                return (true, text, "Loaded built-in preset patterns".to_string());
            }
            match find_skill(topic) {
                Some(skill) => (true, skill.body.to_string(), format!("Read skill: {}", skill.title)),
                None => (
                    false,
                    format!(
                        "Unknown skill topic \"{topic}\". Available topics:\n{}\n- `presets`: Full Strudel code of built-in verified presets.",
                        topic_list()
                    ),
                    format!("Unknown skill \"{topic}\""),
                ),
            }
        }
        "get_state" => match executor.get_state() {
            Ok(val) => {
                let text = serde_json::to_string_pretty(&val).unwrap_or_else(|_| val.to_string());
                (true, text, "Checked studio state".to_string())
            }
            Err(err) => (false, err.clone(), err),
        },
        "play_pattern" => {
            let Some(code) = args.get("code").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) else {
                let msg = "play_pattern requires a non-empty `code` string.".to_string();
                return (false, msg.clone(), msg);
            };
            let title = args.get("title").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
            let transition = TransitionKind::parse(args.get("transition").and_then(Value::as_str));
            let cycles = args.get("cycles").and_then(Value::as_u64).map(|n| n.clamp(1, 32) as u32);
            match executor.play_pattern(code, title, transition, cycles) {
                Ok(msg) => (true, msg.clone(), msg),
                Err(err) => (false, err.clone(), short_line(&err)),
            }
        }
        "queue_set" => {
            let mode = match args.get("mode").and_then(Value::as_str) {
                Some("append") => QueueMode::Append,
                _ => QueueMode::Replace,
            };
            let Some(arr) = args.get("sections").and_then(Value::as_array) else {
                let msg = "queue_set requires a `sections` array of {code, title, minutes?}.".to_string();
                return (false, msg.clone(), msg);
            };
            if arr.is_empty() {
                let msg = "queue_set requires at least 1 section.".to_string();
                return (false, msg.clone(), msg);
            }
            if arr.len() > MAX_SECTIONS_PER_SET {
                let msg = format!("queue_set accepts at most {MAX_SECTIONS_PER_SET} sections at once.");
                return (false, msg.clone(), msg);
            }
            let mut sections = Vec::with_capacity(arr.len());
            for (idx, item) in arr.iter().enumerate() {
                let Some(code) = item.get("code").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
                else {
                    let msg = format!("Section {} is missing a non-empty `code` string.", idx + 1);
                    return (false, msg.clone(), msg);
                };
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
            match executor.queue_set(sections, mode) {
                Ok(msg) => (true, msg.clone(), msg),
                Err(err) => (false, err.clone(), short_line(&err)),
            }
        }
        "stop" => match executor.stop() {
            Ok(msg) => (true, msg.clone(), msg),
            Err(err) => (false, err.clone(), err),
        },
        other => {
            let msg = format!("Unknown tool \"{other}\".");
            (false, msg.clone(), msg)
        }
    }
}

fn summarize_tool_call(name: &str, args: &Value) -> String {
    match name {
        "read_skill" => {
            let topic = args.get("topic").and_then(Value::as_str).unwrap_or("?");
            format!("read_skill({topic})")
        }
        "get_state" => "get_state()".to_string(),
        "play_pattern" => {
            let title = args.get("title").and_then(Value::as_str).unwrap_or("pattern");
            let tr = args.get("transition").and_then(Value::as_str).unwrap_or("blend");
            format!("play_pattern(\"{title}\", {tr})")
        }
        "sleep" => {
            if let Some(bars) = args.get("bars").and_then(Value::as_u64) {
                format!("sleep({bars} bars)")
            } else if let Some(secs) = args.get("seconds").and_then(Value::as_f64) {
                format!("sleep({:.0}s)", secs.round())
            } else {
                "sleep()".to_string()
            }
        }
        "queue_set" => {
            let count = args.get("sections").and_then(Value::as_array).map_or(0, Vec::len);
            let mode = args.get("mode").and_then(Value::as_str).unwrap_or("replace");
            format!("queue_set({count} sections, {mode})")
        }
        "stop" => "stop()".to_string(),
        _ => format!("{name}()"),
    }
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

    let mut wire_messages = Vec::with_capacity(messages.len() + 1);
    wire_messages.push(json!({ "role": "system", "content": SYSTEM_PROMPT }));
    wire_messages.extend(messages.iter().cloned());

    let mut payload = json!({
        "model": model.model_id,
        "messages": wire_messages,
        "tools": tools,
        "tool_choice": "auto",
        "temperature": 0.7,
        "stream": true,
    });
    if include_stream_options {
        payload["stream_options"] = json!({ "include_usage": true });
    }
    if let Some(effort) = reasoning_effort {
        payload["reasoning_effort"] = json!(effort);
        payload["chat_template_kwargs"] = json!({ "reasoning_effort": effort });
    }

    let encoded = serde_json::to_vec(&payload).map_err(|e| RoundErr::Other(e.to_string()))?;
    let agent = http_agent(ROUND_TIMEOUT);
    let mut req =
        agent.post(&endpoint).header("Content-Type", "application/json").header("Accept", "text/event-stream");
    if let Some(key) = model.api_key.as_deref() {
        req = req.header("Authorization", &format!("Bearer {key}"));
    }

    let mut resp = req.send(&encoded[..]).map_err(|e| {
        if control.is_aborted() {
            RoundErr::Aborted
        } else {
            RoundErr::Other(format!("Could not reach local model at {endpoint}: {e}"))
        }
    })?;

    let status = resp.status().as_u16();
    if !(200..300).contains(&status) {
        let mut body = String::new();
        let _ = resp.body_mut().as_reader().take(MAX_ERROR_BODY as u64).read_to_string(&mut body);
        let lower = body.to_ascii_lowercase();
        if status == 400 && (lower.contains("reasoning_effort") || lower.contains("chat_template_kwargs")) {
            return Err(RoundErr::UnsupportedReasoningEffort);
        }
        if status == 400 && lower.contains("stream_options") {
            return Err(RoundErr::UnsupportedStreamOptions);
        }
        return Err(RoundErr::Other(extract_http_error(&body, status)));
    }

    let ctype = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_ascii_lowercase();

    if !ctype.contains("text/event-stream") {
        let mut raw = String::new();
        resp.body_mut()
            .as_reader()
            .take(4 * 1024 * 1024)
            .read_to_string(&mut raw)
            .map_err(|e| RoundErr::Other(e.to_string()))?;
        return parse_plain_json_reply(&raw, on_event);
    }

    let mut reader = BufReader::new(resp.body_mut().as_reader());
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
    let system_tokens = SYSTEM_PROMPT.len().div_ceil(3) + 600;
    let reply_reserve = (ctx / 5).clamp(1_024, 6_144);
    ctx.saturating_sub(system_tokens + reply_reserve).max(2_048).saturating_mul(3)
}

/// Compacts long live DJ sessions so KV context stays lean across dozens of transitions:
/// 1. Replaces older oversized `read_skill` / `sleep` tool outputs with compact stubs.
/// 2. Drops oldest complete assistant/tool exchanges when total serialized size exceeds `budget`,
///    always keeping the initial user vibe and the newest exchanges intact.
fn compact_session_history(history: &mut Vec<Value>, budget: usize) {
    // Stub old oversized skill docs once newer tool turns have landed.
    if history.len() > 6 {
        let cutoff = history.len() - 6;
        for msg in &mut history[..cutoff] {
            if msg["role"] == "tool"
                && let Some(content) = msg["content"].as_str()
                && content.len() > 1200
            {
                let first_line = content.lines().next().unwrap_or("prior tool output").trim();
                msg["content"] = json!(format!("[Compacted earlier tool output: {first_line}]"));
            }
        }
    }

    let total_chars = |msgs: &[Value]| -> usize { msgs.iter().map(|m| m.to_string().len()).sum() };
    while history.len() > 4 && total_chars(history) > budget {
        // Prefer dropping at the next user boundary if multiple turns exist; otherwise drop the
        // oldest assistant(tool_calls) + matching tool responses after index 0 (keeping initial prompt).
        if let Some(next_user) = history.iter().skip(1).position(|m| m["role"] == "user") {
            history.drain(..next_user + 1);
        } else if history[1]["role"] == "assistant" {
            let mut end = 2;
            while end < history.len() && history[end]["role"] == "tool" {
                end += 1;
            }
            if end < history.len() {
                history.drain(1..end);
            } else {
                break;
            }
        } else {
            history.remove(1);
        }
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
    use std::sync::Mutex;
    use tempfile::TempDir;

    struct FakeStudio {
        reject_first_play: AtomicBool,
        played: Mutex<Vec<String>>,
        queued: Mutex<Vec<(QueueMode, usize)>>,
    }

    impl ToolExecutor for FakeStudio {
        fn get_state(&self) -> Result<Value, String> {
            Ok(json!({ "playbackState": "stopped", "title": "Warehouse 4AM", "bpm": 130 }))
        }
        fn play_pattern(
            &self,
            code: &str,
            title: Option<&str>,
            _transition: TransitionKind,
            _cycles: Option<u32>,
        ) -> Result<String, String> {
            if self.reject_first_play.swap(false, Ordering::SeqCst) {
                return Err("Unknown sound names: \"sawtoth\" (did you mean \"sawtooth\"?)".to_string());
            }
            self.played.lock().unwrap().push(code.to_string());
            Ok(format!("Playing \"{}\".", title.unwrap_or("Untitled")))
        }
        fn queue_set(&self, sections: Vec<SetSectionSpec>, mode: QueueMode) -> Result<String, String> {
            let count = sections.len();
            self.queued.lock().unwrap().push((mode, count));
            Ok(format!("Queued {count} sections."))
        }
        fn stop(&self) -> Result<String, String> {
            Ok("Stopped.".to_string())
        }
    }

    #[test]
    fn agent_reads_skill_repairs_rejected_sound_and_plays_over_sse() {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let addr = server.server_addr().to_ip().unwrap();
        let handle = std::thread::spawn(move || {
            // 1. /v1/models discovery
            let req = server.recv().unwrap();
            let models = json!({ "data": [{ "id": "inkling-2-mini", "meta": { "n_ctx": 32768 } }] });
            let _ = req.respond(
                tiny_http::Response::from_string(models.to_string())
                    .with_header(tiny_http::Header::from_bytes("Content-Type", "application/json").unwrap()),
            );

            // 2. Round 1: read_skill(genres)
            let req = server.recv().unwrap();
            let sse1 = concat!(
                "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"function\":{\"name\":\"read_skill\",\"arguments\":\"{\\\"topic\\\":\\\"genres\\\"}\"}}]}}]}\n\n",
                "data: [DONE]\n\n"
            );
            let _ = req.respond(
                tiny_http::Response::from_string(sse1)
                    .with_header(tiny_http::Header::from_bytes("Content-Type", "text/event-stream").unwrap()),
            );

            // 3. Round 2: play_pattern with typo -> rejected by studio
            let req = server.recv().unwrap();
            let sse2 = concat!(
                "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c2\",\"function\":{\"name\":\"play_pattern\",\"arguments\":\"{\\\"code\\\":\\\"note(\\\\\\\"c2\\\\\\\").s(\\\\\\\"sawtoth\\\\\\\")\\\",\\\"title\\\":\\\"Acid Test\\\"}\"}}]}}]}\n\n",
                "data: [DONE]\n\n"
            );
            let _ = req.respond(
                tiny_http::Response::from_string(sse2)
                    .with_header(tiny_http::Header::from_bytes("Content-Type", "text/event-stream").unwrap()),
            );

            // 4. Round 3: fixed play_pattern -> accepted
            let req = server.recv().unwrap();
            let sse3 = concat!(
                "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c3\",\"function\":{\"name\":\"play_pattern\",\"arguments\":\"{\\\"code\\\":\\\"note(\\\\\\\"c2\\\\\\\").s(\\\\\\\"sawtooth\\\\\\\")\\\",\\\"title\\\":\\\"Acid Test\\\"}\"}}]}}]}\n\n",
                "data: [DONE]\n\n"
            );
            let _ = req.respond(
                tiny_http::Response::from_string(sse3)
                    .with_header(tiny_http::Header::from_bytes("Content-Type", "text/event-stream").unwrap()),
            );

            // 5. Round 4: final concise commentary with <think> block
            let req = server.recv().unwrap();
            let sse4 = concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"<think>Fixed typo.</think>Dropping Acid Test at 132 BPM.\"}}]}\n\n",
                "data: [DONE]\n\n"
            );
            let _ = req.respond(
                tiny_http::Response::from_string(sse4)
                    .with_header(tiny_http::Header::from_bytes("Content-Type", "text/event-stream").unwrap()),
            );
        });

        let dir = TempDir::new().unwrap();
        let loc = ModelLocator::for_test(dir.path().to_path_buf(), "/bin/true".to_string())
            .with_explicit_url(format!("http://{addr}"));
        let studio = FakeStudio {
            reject_first_play: AtomicBool::new(true),
            played: Mutex::new(Vec::new()),
            queued: Mutex::new(Vec::new()),
        };
        let control = SessionControl::with_sleep_scale(0.005);
        let mut events = Vec::new();
        run_turn(&loc, Vec::new(), "Play acid techno", &studio, &control, &mut |ev| events.push(ev));

        assert_eq!(studio.played.lock().unwrap().as_slice(), &["note(\"c2\").s(\"sawtooth\")"]);
        assert!(events.iter().any(|e| matches!(e, AgentEvent::ThinkingDelta(t) if t.contains("Fixed typo"))));
        assert!(events.iter().any(|e| matches!(e, AgentEvent::Done { reply, .. } if reply.contains("Acid Test"))));
        handle.join().unwrap();
    }

    #[test]
    fn live_dj_sleep_wakes_on_steer_and_evolves_pattern() {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let addr = server.server_addr().to_ip().unwrap();
        let control = SessionControl::with_sleep_scale(0.05);
        let control_for_steer = control.clone();

        let handle = std::thread::spawn(move || {
            // 1. /v1/models
            let req = server.recv().unwrap();
            let models = json!({ "data": [{ "id": "qa-dj", "meta": { "n_ctx": 32768 } }] });
            let _ = req.respond(
                tiny_http::Response::from_string(models.to_string())
                    .with_header(tiny_http::Header::from_bytes("Content-Type", "application/json").unwrap()),
            );

            // 2. Round 1: play opening pattern
            let req = server.recv().unwrap();
            let sse1 = concat!(
                "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"function\":{\"name\":\"play_pattern\",\"arguments\":\"{\\\"code\\\":\\\"stack(s(\\\\\\\"bd*4\\\\\\\")).cpm(132/4)\\\",\\\"title\\\":\\\"Opening\\\"}\"}}]}}]}\n\n",
                "data: [DONE]\n\n"
            );
            let _ = req.respond(
                tiny_http::Response::from_string(sse1)
                    .with_header(tiny_http::Header::from_bytes("Content-Type", "text/event-stream").unwrap()),
            );

            // 3. Round 2: sleep 16 bars (will be woken early by steer)
            let req = server.recv().unwrap();
            let sse2 = concat!(
                "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c2\",\"function\":{\"name\":\"sleep\",\"arguments\":\"{\\\"bars\\\":16,\\\"note\\\":\\\"Groove settling\\\"}\"}}]}}]}\n\n",
                "data: [DONE]\n\n"
            );
            let _ = req.respond(
                tiny_http::Response::from_string(sse2)
                    .with_header(tiny_http::Header::from_bytes("Content-Type", "text/event-stream").unwrap()),
            );

            // 4. Round 3: inspect tool result (must carry user_steer & userMessage) and play evolved acid pattern
            let mut req = server.recv().unwrap();
            let mut body = String::new();
            let _ = req.as_reader().read_to_string(&mut body);
            assert!(body.contains("user_steer"), "sleep tool result should report user_steer: {body}");
            assert!(body.contains("more acid now"), "sleep tool result should carry steer prompt: {body}");
            let sse3 = concat!(
                "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c3\",\"function\":{\"name\":\"play_pattern\",\"arguments\":\"{\\\"code\\\":\\\"stack(s(\\\\\\\"bd*4\\\\\\\"), note(\\\\\\\"c2\\\\\\\").s(\\\\\\\"sawtooth\\\\\\\")).cpm(132/4)\\\",\\\"title\\\":\\\"Acid Lift\\\",\\\"transition\\\":\\\"blend\\\"}\"}}]}}]}\n\n",
                "data: [DONE]\n\n"
            );
            let _ = req.respond(
                tiny_http::Response::from_string(sse3)
                    .with_header(tiny_http::Header::from_bytes("Content-Type", "text/event-stream").unwrap()),
            );

            // 5. Round 4: wrap up
            let req = server.recv().unwrap();
            let sse4 = "data: {\"choices\":[{\"delta\":{\"content\":\"Dropped Acid Lift.\"}}]}\n\ndata: [DONE]\n\n";
            let _ = req.respond(
                tiny_http::Response::from_string(sse4)
                    .with_header(tiny_http::Header::from_bytes("Content-Type", "text/event-stream").unwrap()),
            );
        });

        struct PlayingStudio {
            playing: AtomicBool,
            played: Mutex<Vec<String>>,
        }
        impl ToolExecutor for PlayingStudio {
            fn get_state(&self) -> Result<Value, String> {
                Ok(json!({
                    "playbackState": if self.playing.load(Ordering::Relaxed) { "playing" } else { "stopped" },
                    "title": "Opening",
                    "bpm": 132,
                    "autoEvolve": true,
                    "clock": { "beatsPerBar": 4, "sessionElapsedSeconds": 12 }
                }))
            }
            fn play_pattern(
                &self,
                code: &str,
                title: Option<&str>,
                _: TransitionKind,
                _: Option<u32>,
            ) -> Result<String, String> {
                self.playing.store(true, Ordering::Relaxed);
                self.played.lock().unwrap().push(format!("{}: {code}", title.unwrap_or("")));
                Ok(format!("Playing \"{}\".", title.unwrap_or("")))
            }
            fn queue_set(&self, _: Vec<SetSectionSpec>, _: QueueMode) -> Result<String, String> {
                Ok("Queued.".into())
            }
            fn stop(&self) -> Result<String, String> {
                Ok("Stopped.".into())
            }
        }

        let dir = TempDir::new().unwrap();
        let loc = ModelLocator::for_test(dir.path().to_path_buf(), "/bin/true".to_string())
            .with_explicit_url(format!("http://{addr}"));
        let studio = PlayingStudio { playing: AtomicBool::new(false), played: Mutex::new(Vec::new()) };

        let mut steered = false;
        let mut saw_sleep_tick = false;
        run_turn(&loc, Vec::new(), "Start warehouse techno", &studio, &control, &mut |ev| {
            if let AgentEvent::SleepTick { bars, .. } = ev {
                saw_sleep_tick = true;
                assert_eq!(bars, Some(16));
                if !steered {
                    steered = true;
                    control_for_steer.steer("more acid now");
                }
            }
        });

        assert!(saw_sleep_tick);
        let played = studio.played.lock().unwrap();
        assert_eq!(played.len(), 2);
        assert!(played[0].starts_with("Opening:"));
        assert!(played[1].starts_with("Acid Lift:"));
        handle.join().unwrap();
    }

    #[test]
    fn missing_local_model_emits_model_unavailable_event() {
        let dir = TempDir::new().unwrap();
        let loc = ModelLocator::for_test(dir.path().to_path_buf(), "/bin/false".to_string());
        let studio = FakeStudio {
            reject_first_play: AtomicBool::new(false),
            played: Mutex::new(Vec::new()),
            queued: Mutex::new(Vec::new()),
        };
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
    fn compact_session_history_shrinks_old_skills_and_preserves_initial_prompt() {
        let mut history = vec![
            json!({ "role": "user", "content": "Dark warehouse techno" }),
            json!({ "role": "assistant", "content": null, "tool_calls": [{ "id": "c1", "type": "function", "function": { "name": "read_skill", "arguments": "{\"topic\":\"genres\"}" } }] }),
            json!({ "role": "tool", "tool_call_id": "c1", "content": format!("# Genres\n{}", "x".repeat(4000)) }),
            json!({ "role": "assistant", "content": null, "tool_calls": [{ "id": "c2", "type": "function", "function": { "name": "play_pattern", "arguments": "{}" } }] }),
            json!({ "role": "tool", "tool_call_id": "c2", "content": "Playing 1" }),
            json!({ "role": "assistant", "content": null, "tool_calls": [{ "id": "c3", "type": "function", "function": { "name": "sleep", "arguments": "{}" } }] }),
            json!({ "role": "tool", "tool_call_id": "c3", "content": "Slept 30s" }),
            json!({ "role": "assistant", "content": null, "tool_calls": [{ "id": "c4", "type": "function", "function": { "name": "play_pattern", "arguments": "{}" } }] }),
            json!({ "role": "tool", "tool_call_id": "c4", "content": "Playing 2" }),
        ];
        compact_session_history(&mut history, 1200);
        assert_eq!(history[0]["content"], "Dark warehouse techno");
        let serialized_len: usize = history.iter().map(|m| m.to_string().len()).sum();
        assert!(serialized_len <= 1200, "compacted history should fit budget (got {serialized_len})");
    }

    #[test]
    #[ignore = "live: queries running local model at 127.0.0.1:9931"]
    fn live_local_model_composes_valid_strudel_set() {
        struct CaptureStudio {
            playing: AtomicBool,
            patterns: Mutex<Vec<(String, String)>>,
        }
        impl ToolExecutor for CaptureStudio {
            fn get_state(&self) -> Result<Value, String> {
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
            fn queue_set(&self, sections: Vec<SetSectionSpec>, _mode: QueueMode) -> Result<String, String> {
                self.playing.store(true, Ordering::Relaxed);
                let mut g = self.patterns.lock().unwrap();
                for s in &sections {
                    g.push((s.title.clone(), s.code.clone()));
                }
                Ok(format!("Queued {} sections.", sections.len()))
            }
            fn stop(&self) -> Result<String, String> {
                Ok("Stopped.".into())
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
            "DJ a 132 BPM dark warehouse acid techno session: play an opening pattern, sleep 16 bars, then blend into an evolved acid lift.",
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
        assert!(sleeps_seen >= 1, "live local model should pace with sleep() between transitions");
    }
}
