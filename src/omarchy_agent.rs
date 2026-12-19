//! Fallback runner for Omarchy's configured default agent (`~/.config/omarchy/defaults/agent` /
//! `omarchy default agent <name>`) when no local OpenAI-compatible model server is running.
//!
//! Uses the exact headless streaming CLI flags and account-home conventions as Omarchy's
//! own `vibes-server.mjs` (`agy`, `claude`, `codex`, `opencode`, `pi`) and instructs the agent
//! to control the live Algorave studio directly through the `algorave` CLI + private Unix socket.

use crate::agent::{AgentEvent, SessionControl, local_clock_info};
use serde_json::Value;
use std::env;
use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const DISABLED_VALUES: &[&str] = &["none", "off", "false", "0", "disabled"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OmarchyAgentKind {
    Agy,
    Claude,
    Codex,
    OpenCode,
    Pi,
}

impl OmarchyAgentKind {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "agy" | "antigravity" | "antigravity-cli" | "gemini" | "gemini-cli" => Some(Self::Agy),
            "claude" | "claude-code" => Some(Self::Claude),
            "codex" => Some(Self::Codex),
            "opencode" | "open-code" => Some(Self::OpenCode),
            "pi" => Some(Self::Pi),
            _ => None,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Agy => "agy",
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::OpenCode => "opencode",
            Self::Pi => "pi",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Agy => "Antigravity",
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
            Self::OpenCode => "OpenCode",
            Self::Pi => "Pi",
        }
    }

    pub fn binary_name(self) -> &'static str {
        self.id()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DefaultOmarchyAgent {
    pub kind: OmarchyAgentKind,
    pub binary: PathBuf,
    pub account_home: Option<PathBuf>,
}

impl DefaultOmarchyAgent {
    pub fn display_name(&self) -> &'static str {
        self.kind.display_name()
    }

    pub fn badge_label(&self) -> String {
        format!("{} (default)", self.kind.display_name())
    }
}

/// Discovers the configured Omarchy default agent (`ALGORAVE_DEFAULT_AGENT`, else
/// `~/.config/omarchy/defaults/agent`) when installed and supported in headless streaming mode.
pub fn discover_default_omarchy_agent() -> Option<DefaultOmarchyAgent> {
    let home = crate::xdg::home_dir()?;
    let explicit_agent = env::var("ALGORAVE_DEFAULT_AGENT").ok();
    let explicit_cmd = env::var("ALGORAVE_DEFAULT_AGENT_CMD").ok();
    discover_default_omarchy_agent_in(&home, explicit_agent.as_deref(), explicit_cmd.as_deref())
}

pub fn discover_default_omarchy_agent_in(
    home: &Path,
    explicit_agent: Option<&str>,
    explicit_cmd: Option<&str>,
) -> Option<DefaultOmarchyAgent> {
    let raw_agent = if let Some(val) = explicit_agent.map(str::trim).filter(|s| !s.is_empty()) {
        if DISABLED_VALUES.iter().any(|d| val.eq_ignore_ascii_case(d)) {
            return None;
        }
        val.to_string()
    } else {
        let path = home.join(".config/omarchy/defaults/agent");
        fs::read_to_string(path).ok()?.trim().to_string()
    };

    if raw_agent.is_empty() || raw_agent.eq_ignore_ascii_case("local") {
        return None;
    }
    let kind = OmarchyAgentKind::parse(&raw_agent)?;

    let binary = if let Some(cmd) = explicit_cmd.map(str::trim).filter(|s| !s.is_empty()) {
        let p = PathBuf::from(cmd);
        if p.is_file() { p } else { find_in_paths(cmd, home)? }
    } else {
        find_in_paths(kind.binary_name(), home)?
    };

    let account_home = match kind {
        OmarchyAgentKind::Claude | OmarchyAgentKind::Codex => resolve_account_home(kind.id()),
        _ => None,
    };

    Some(DefaultOmarchyAgent { kind, binary, account_home })
}

fn find_in_paths(bin: &str, home: &Path) -> Option<PathBuf> {
    let mut dirs_to_check: Vec<PathBuf> =
        vec![home.join(".local/state/omarchy/agent-accounts/bin"), PathBuf::from("/usr/share/omarchy/bin")];
    if let Some(path_var) = env::var_os("PATH") {
        dirs_to_check.extend(env::split_paths(&path_var));
    }
    for dir in dirs_to_check {
        let candidate = dir.join(bin);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn resolve_account_home(agent_id: &str) -> Option<PathBuf> {
    let helper = Path::new("/usr/share/omarchy/bin/omarchy-agent-account-home");
    if !helper.is_file() {
        return None;
    }
    let out = Command::new(helper).arg(agent_id).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let trimmed = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if trimmed.is_empty() { None } else { Some(PathBuf::from(trimmed)) }
}

pub struct OmarchyAgentResult {
    pub reply: String,
    pub session_id: Option<String>,
}

/// Runs one headless streaming turn on Omarchy's default agent, driving the live Algorave studio
/// via `algorave_bin` and `socket_path`.
#[allow(clippy::too_many_arguments)]
pub fn run_omarchy_agent_turn(
    agent: &DefaultOmarchyAgent,
    user_prompt: &str,
    studio_state: &Value,
    algorave_bin: &Path,
    socket_path: &Path,
    prior_session_id: Option<&str>,
    control: &Arc<SessionControl>,
    on_event: &mut dyn FnMut(AgentEvent),
) -> Result<OmarchyAgentResult, String> {
    if control.is_aborted() {
        return Err("aborted".to_string());
    }

    let prompt = build_dj_prompt(user_prompt, studio_state, algorave_bin, prior_session_id.is_none());
    let mut cmd = build_command(agent, &prompt, prior_session_id, socket_path);
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0);

    on_event(AgentEvent::Status(format!("Composing on {} (Omarchy default)…", agent.display_name())));
    let mut child = cmd.spawn().map_err(|e| format!("Could not start {}: {e}", agent.display_name()))?;
    let pid = child.id();

    let finished = Arc::new(AtomicBool::new(false));
    let finished_watcher = finished.clone();
    let control_watcher = control.clone();
    std::thread::spawn(move || {
        while !finished_watcher.load(Ordering::Relaxed) {
            if control_watcher.is_aborted() {
                kill_process_group(pid);
                return;
            }
            std::thread::sleep(Duration::from_millis(80));
        }
    });

    let stderr_handle = child.stderr.take().map(|mut err| {
        std::thread::spawn(move || {
            let mut s = String::new();
            let _ = std::io::Read::read_to_string(&mut err, &mut s);
            s
        })
    });

    let mut parse_ctx = StreamParseCtx {
        session_id: prior_session_id.map(str::to_string),
        reply: String::new(),
        saw_delta: false,
        saw_msg_text: false,
        saw_msg_thinking: false,
        last_agy_step: None,
    };

    if let Some(stdout) = child.stdout.take() {
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        loop {
            if control.is_aborted() {
                kill_process_group(pid);
                break;
            }
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => parse_agent_line(agent.kind, line.trim(), &mut parse_ctx, on_event),
                Err(_) => break,
            }
        }
    }

    let status = child.wait();
    finished.store(true, Ordering::Relaxed);
    let stderr_text = stderr_handle.and_then(|h| h.join().ok()).unwrap_or_default();

    if control.is_aborted() {
        return Err("aborted".to_string());
    }

    match status {
        Ok(st) if st.success() => {
            Ok(OmarchyAgentResult { reply: parse_ctx.reply.trim().to_string(), session_id: parse_ctx.session_id })
        }
        Ok(st) => {
            let detail = stderr_text.lines().find(|l| !l.trim().is_empty()).unwrap_or("exited with error").trim();
            Err(format!("{} stopped (exit {}): {}", agent.display_name(), st.code().unwrap_or(-1), detail))
        }
        Err(e) => Err(format!("Failed waiting for {}: {e}", agent.display_name())),
    }
}

fn kill_process_group(pid: u32) {
    let pgid = format!("-{pid}");
    let _ = Command::new("kill").args(["-TERM", &pgid]).status();
    let deadline = Instant::now() + Duration::from_millis(250);
    while Instant::now() < deadline {
        if Command::new("kill").args(["-0", &pgid]).status().is_ok_and(|s| !s.success()) {
            return;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let _ = Command::new("kill").args(["-KILL", &pgid]).status();
}

fn build_command(agent: &DefaultOmarchyAgent, prompt: &str, session_id: Option<&str>, socket_path: &Path) -> Command {
    let mut cmd = Command::new(&agent.binary);
    cmd.env("ALGORAVE_SOCKET", socket_path);
    if let Some(dir) = agent.binary.parent() {
        let mut paths = vec![dir.to_path_buf(), PathBuf::from("/usr/share/omarchy/bin")];
        if let Some(existing) = env::var_os("PATH") {
            paths.extend(env::split_paths(&existing));
        }
        if let Ok(joined) = env::join_paths(paths) {
            cmd.env("PATH", joined);
        }
    }

    match agent.kind {
        OmarchyAgentKind::Agy => {
            cmd.args(["--dangerously-skip-permissions", "--print", prompt, "--output-format", "stream-json"]);
            if let Some(sid) = session_id {
                cmd.args(["--conversation", sid]);
            }
        }
        OmarchyAgentKind::Claude => {
            if let Some(home) = &agent.account_home {
                cmd.env("CLAUDE_CONFIG_DIR", home);
            }
            cmd.args([
                "--permission-mode",
                "auto",
                "--print",
                "--output-format",
                "stream-json",
                "--verbose",
                "--include-partial-messages",
            ]);
            if let Some(sid) = session_id {
                cmd.args(["--resume", sid]);
            }
            cmd.args(["--", prompt]);
        }
        OmarchyAgentKind::Codex => {
            if let Some(home) = &agent.account_home {
                cmd.env("CODEX_HOME", home);
            }
            cmd.args(["exec", "--dangerously-bypass-approvals-and-sandbox", "--json"]);
            if let Some(sid) = session_id {
                cmd.args(["resume", sid]);
            }
            cmd.args(["--", prompt]);
        }
        OmarchyAgentKind::OpenCode => {
            cmd.args(["run", "--format", "json"]);
            if let Some(sid) = session_id {
                cmd.args(["--session", sid]);
            }
            cmd.arg(prompt);
        }
        OmarchyAgentKind::Pi => {
            cmd.args(["--print", "--mode", "json"]);
            if let Some(sid) = session_id {
                cmd.args(["--session", sid]);
            }
            cmd.arg(prompt);
        }
    }
    cmd
}

fn build_dj_prompt(user_prompt: &str, state: &Value, algorave_bin: &Path, is_first_turn: bool) -> String {
    let bin = algorave_bin.display();
    let (hhmm, tod) = local_clock_info();
    let playback = state.get("playbackState").and_then(Value::as_str).unwrap_or("stopped");
    let title = state.get("title").and_then(Value::as_str).unwrap_or("");
    let bpm = state.get("bpm").and_then(Value::as_u64);
    let auto_evolve = state.get("autoEvolve").and_then(Value::as_bool).unwrap_or(true);
    let elapsed = state.get("clock").and_then(|c| c.get("sessionElapsedSeconds")).and_then(Value::as_u64).unwrap_or(0);

    let mut ctx_line = format!("[Local time: {hhmm} ({tod}) · playback: {playback}");
    if !title.is_empty() && playback != "stopped" {
        ctx_line.push_str(&format!(" \"{title}\""));
    }
    if let Some(b) = bpm {
        ctx_line.push_str(&format!(" · {b} BPM"));
    }
    if elapsed > 0 {
        ctx_line.push_str(&format!(" · set elapsed: {}m {:02}s", elapsed / 60, elapsed % 60));
    }
    ctx_line.push_str(&format!(" · autoEvolve: {auto_evolve}]"));

    if !is_first_turn {
        return format!("{ctx_line}\nListener request: {user_prompt}");
    }

    format!(
        r#"You are the live-coding algorave DJ running inside the native Omarchy Algorave studio window. The studio window is ALREADY open and connected on ALGORAVE_SOCKET — NEVER launch a new window.

Control playback exclusively through `{bin}` shell commands (all output JSON):
- `{bin} guide genres` (read once before composing; also `vocabulary`, `composition`, `transitions`, `presets`)
- `{bin} state` (live active code, BPM, local clock, elapsed seconds, bars played, setLog)
- `{bin} play --title "NAME" --transition blend|handoff|cut -` (pipe pure Strudel code on stdin; validates against live sound registry and plays immediately)
- `{bin} sleep --bars 16 --note "Short cue"` (let the groove breathe in real time; wakes early with `wokenBy` and `userMessage` if the listener steers or clicks Next)
- `{bin} stop` (silence playback)

Rules:
1. Pure single Strudel expression only: no `const`/`let`/`var`, no semicolons, no `setcpm()`, no `$:`, end outer `stack(...)` with `.cpm(bpm/4)` (or `/3`).
2. Start music fast: call `{bin} play` with an opening groove first.
3. If `autoEvolve` is true, act as a live time-aware DJ: call `{bin} sleep --bars 16` (or `24`) so the groove breathes, then inspect its JSON output (`wokenBy`, `userMessage`, `state.clock`, `manualEditSinceLastTool`), smoothly evolve 1-2 layers with `{bin} play --transition blend -`, and repeat until `wokenBy` is `"stopped"` or `autoEvolve` is `false`.
4. Share at most 3 orbits (`orbit(1)` drums, `orbit(2)` bass, `orbit(3)` shared wet synths/FX) and keep `roomsize <= 4` so the mix stays clean and audio CPU stays low.
5. Keep your spoken response ultra-short (1-2 sentences).

{ctx_line}
Listener request: {user_prompt}"#
    )
}

struct StreamParseCtx {
    session_id: Option<String>,
    reply: String,
    saw_delta: bool,
    saw_msg_text: bool,
    saw_msg_thinking: bool,
    last_agy_step: Option<i64>,
}

fn parse_agent_line(
    kind: OmarchyAgentKind,
    line: &str,
    ctx: &mut StreamParseCtx,
    on_event: &mut dyn FnMut(AgentEvent),
) {
    if line.is_empty() {
        return;
    }
    let Ok(obj) = serde_json::from_str::<Value>(line) else {
        return;
    };

    match kind {
        OmarchyAgentKind::Agy => {
            if let Some(cid) = obj.get("conversation_id").and_then(Value::as_str) {
                ctx.session_id = Some(cid.to_string());
            }
            if obj.get("event").and_then(Value::as_str) == Some("step_update")
                && let Some(s) = obj.get("step_update")
            {
                if let Some(cid) = s.get("conversation_id").and_then(Value::as_str) {
                    ctx.session_id = Some(cid.to_string());
                }
                let step_type = s.get("step_type").and_then(Value::as_str).unwrap_or("");
                if let Some(thought) = s
                    .get("thought_delta")
                    .or_else(|| s.get("thinking_delta"))
                    .and_then(Value::as_str)
                    .filter(|t| !t.is_empty())
                {
                    on_event(AgentEvent::ThinkingDelta(thought.to_string()));
                }
                if step_type == "agent_response" {
                    if let Some(delta) = s.get("text_delta").and_then(Value::as_str).filter(|t| !t.is_empty()) {
                        let idx = s.get("step_index").and_then(Value::as_i64);
                        if idx.is_some() && idx != ctx.last_agy_step {
                            if ctx.last_agy_step.is_some() && !ctx.reply.is_empty() {
                                ctx.reply.push(' ');
                            }
                            ctx.last_agy_step = idx;
                        }
                        ctx.saw_delta = true;
                        ctx.reply.push_str(delta);
                        on_event(AgentEvent::TextDelta(delta.to_string()));
                    }
                } else if let Some(tname) = s.get("tool_name").and_then(Value::as_str) {
                    let state = s.get("state").and_then(Value::as_str).unwrap_or("");
                    let label = format_cli_tool_label(tname, s.get("tool_info").and_then(|ti| ti.get("parameters")));
                    if state == "DONE" {
                        on_event(AgentEvent::ToolEnd { ok: true, summary: label });
                    } else {
                        on_event(AgentEvent::ToolStart { summary: label });
                    }
                }
            } else if obj.get("event").and_then(Value::as_str) == Some("result")
                && let Some(res) = obj.get("result")
            {
                if let Some(cid) = res.get("conversation_id").and_then(Value::as_str) {
                    ctx.session_id = Some(cid.to_string());
                }
                if !ctx.saw_delta
                    && let Some(resp) = res.get("response").and_then(Value::as_str)
                {
                    ctx.reply.push_str(resp);
                    on_event(AgentEvent::TextDelta(resp.to_string()));
                }
            }
        }
        OmarchyAgentKind::Claude => {
            if let Some(sid) = obj.get("session_id").and_then(Value::as_str) {
                ctx.session_id = Some(sid.to_string());
            }
            match obj.get("type").and_then(Value::as_str) {
                Some("stream_event") => {
                    if let Some(ev) = obj.get("event") {
                        match ev.get("type").and_then(Value::as_str) {
                            Some("message_start") => {
                                ctx.saw_msg_text = false;
                                ctx.saw_msg_thinking = false;
                            }
                            Some("content_block_start") => {
                                if let Some(b) = ev.get("content_block")
                                    && b.get("type").and_then(Value::as_str) == Some("tool_use")
                                {
                                    let name = b.get("name").and_then(Value::as_str).unwrap_or("tool");
                                    on_event(AgentEvent::ToolStart { summary: format_cli_tool_label(name, None) });
                                }
                            }
                            Some("content_block_delta") => {
                                if let Some(d) = ev.get("delta") {
                                    if let Some(t) = d.get("thinking").and_then(Value::as_str) {
                                        ctx.saw_msg_thinking = true;
                                        on_event(AgentEvent::ThinkingDelta(t.to_string()));
                                    } else if let Some(t) = d.get("text").and_then(Value::as_str) {
                                        ctx.saw_delta = true;
                                        ctx.saw_msg_text = true;
                                        ctx.reply.push_str(t);
                                        on_event(AgentEvent::TextDelta(t.to_string()));
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Some("assistant") => {
                    if let Some(blocks) = obj.get("message").and_then(|m| m.get("content")).and_then(Value::as_array) {
                        for b in blocks {
                            match b.get("type").and_then(Value::as_str) {
                                Some("text") if !ctx.saw_msg_text => {
                                    if let Some(t) = b.get("text").and_then(Value::as_str) {
                                        ctx.saw_delta = true;
                                        ctx.reply.push_str(t);
                                        on_event(AgentEvent::TextDelta(t.to_string()));
                                    }
                                }
                                Some("tool_use") => {
                                    let name = b.get("name").and_then(Value::as_str).unwrap_or("tool");
                                    let label = format_cli_tool_label(name, b.get("input"));
                                    on_event(AgentEvent::ToolStart { summary: label });
                                }
                                _ => {}
                            }
                        }
                    }
                    ctx.saw_msg_text = false;
                    ctx.saw_msg_thinking = false;
                }
                Some("user") => {
                    if let Some(blocks) = obj.get("message").and_then(|m| m.get("content")).and_then(Value::as_array) {
                        for b in blocks {
                            if b.get("type").and_then(Value::as_str) == Some("tool_result") {
                                let ok = !b.get("is_error").and_then(Value::as_bool).unwrap_or(false);
                                on_event(AgentEvent::ToolEnd { ok, summary: "Done".to_string() });
                            }
                        }
                    }
                }
                Some("result") => {
                    if !ctx.saw_delta
                        && let Some(r) = obj.get("result").and_then(Value::as_str)
                    {
                        ctx.reply.push_str(r);
                        on_event(AgentEvent::TextDelta(r.to_string()));
                    }
                }
                _ => {}
            }
        }
        OmarchyAgentKind::Codex => {
            if let Some(tid) = obj.get("thread_id").and_then(Value::as_str) {
                ctx.session_id = Some(tid.to_string());
            }
            if let Some(item) = obj.get("item") {
                let completed = obj.get("type").and_then(Value::as_str) == Some("item.completed");
                match item.get("type").and_then(Value::as_str) {
                    Some("reasoning") => {
                        if let Some(t) = item.get("text").and_then(Value::as_str) {
                            on_event(AgentEvent::ThinkingDelta(t.to_string()));
                        }
                    }
                    Some("agent_message") => {
                        if let Some(t) = item.get("text").and_then(Value::as_str) {
                            ctx.saw_delta = true;
                            ctx.reply = t.to_string();
                            on_event(AgentEvent::TextDelta(t.to_string()));
                        }
                    }
                    Some("command_execution") => {
                        let cmd_str = item.get("command").and_then(Value::as_str).unwrap_or("command");
                        let label = summarize_algorave_cmd(cmd_str);
                        if completed {
                            let ok = item.get("exit_code").and_then(Value::as_i64).unwrap_or(0) == 0;
                            on_event(AgentEvent::ToolEnd { ok, summary: label });
                        } else {
                            on_event(AgentEvent::ToolStart { summary: label });
                        }
                    }
                    _ => {}
                }
            }
        }
        OmarchyAgentKind::OpenCode => {
            if let Some(sid) = obj
                .get("sessionID")
                .or_else(|| obj.get("session_id"))
                .or_else(|| obj.get("session"))
                .and_then(Value::as_str)
            {
                ctx.session_id = Some(sid.to_string());
            }
            let part = obj.get("part");
            let ty = obj
                .get("type")
                .and_then(Value::as_str)
                .or_else(|| part.and_then(|p| p.get("type")).and_then(Value::as_str));
            match ty {
                Some("reasoning") => {
                    if let Some(t) =
                        obj.get("delta").or_else(|| part.and_then(|p| p.get("text"))).and_then(Value::as_str)
                    {
                        on_event(AgentEvent::ThinkingDelta(t.to_string()));
                    }
                }
                Some("tool_use" | "tool") => {
                    let st = part.and_then(|p| p.get("state"));
                    let status = st.and_then(|s| s.get("status")).and_then(Value::as_str).unwrap_or("");
                    let name = part
                        .and_then(|p| p.get("tool"))
                        .or_else(|| obj.get("tool"))
                        .and_then(Value::as_str)
                        .unwrap_or("tool");
                    let label = format_cli_tool_label(name, st.and_then(|s| s.get("input")));
                    if status == "completed" || status == "error" {
                        on_event(AgentEvent::ToolEnd { ok: status != "error", summary: label });
                    } else {
                        on_event(AgentEvent::ToolStart { summary: label });
                    }
                }
                _ => {
                    if let Some(t) = obj
                        .get("delta")
                        .or_else(|| obj.get("text"))
                        .or_else(|| part.and_then(|p| p.get("text")))
                        .and_then(Value::as_str)
                    {
                        ctx.saw_delta = true;
                        ctx.reply.push_str(t);
                        on_event(AgentEvent::TextDelta(t.to_string()));
                    }
                }
            }
        }
        OmarchyAgentKind::Pi => {
            if obj.get("type").and_then(Value::as_str) == Some("session")
                && let Some(sid) = obj.get("id").and_then(Value::as_str)
            {
                ctx.session_id = Some(sid.to_string());
            }
            match obj.get("type").and_then(Value::as_str) {
                Some("message_update") => {
                    if let Some(ev) = obj.get("assistantMessageEvent") {
                        match ev.get("type").and_then(Value::as_str) {
                            Some("thinking_delta") => {
                                if let Some(d) = ev.get("delta").and_then(Value::as_str) {
                                    on_event(AgentEvent::ThinkingDelta(d.to_string()));
                                }
                            }
                            Some("text_delta") => {
                                if let Some(d) = ev.get("delta").and_then(Value::as_str) {
                                    ctx.saw_delta = true;
                                    ctx.reply.push_str(d);
                                    on_event(AgentEvent::TextDelta(d.to_string()));
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Some("tool_execution_start") => {
                    let name =
                        obj.get("toolName").or_else(|| obj.get("name")).and_then(Value::as_str).unwrap_or("tool");
                    let label = format_cli_tool_label(name, obj.get("args").or_else(|| obj.get("input")));
                    on_event(AgentEvent::ToolStart { summary: label });
                }
                Some("tool_execution_end") => {
                    let ok = !obj.get("isError").and_then(Value::as_bool).unwrap_or(false);
                    on_event(AgentEvent::ToolEnd { ok, summary: "Done".to_string() });
                }
                _ => {}
            }
        }
    }
}

fn format_cli_tool_label(name: &str, input: Option<&Value>) -> String {
    if let Some(cmd) = input.and_then(|v| {
        v.get("command").or_else(|| v.get("cmd")).or_else(|| v.get("CommandLine")).and_then(Value::as_str)
    }) {
        return summarize_algorave_cmd(cmd);
    }
    let clean = name.trim();
    if clean.len() > 26 { format!("{}…", &clean[..25]) } else { clean.to_string() }
}

fn summarize_algorave_cmd(cmd: &str) -> String {
    for sub in ["guide", "state", "play", "sleep", "validate", "stop"] {
        if cmd.contains(&format!("algorave {sub}")) || cmd.contains(&format!("algorave\" {sub}")) {
            return format!("algorave {sub}");
        }
    }
    let first = cmd.split_whitespace().take(3).collect::<Vec<_>>().join(" ");
    if first.chars().count() > 28 {
        let mut s: String = first.chars().take(27).collect();
        s.push('…');
        s
    } else if first.is_empty() {
        "command".to_string()
    } else {
        first
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::private_file::TempDir;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn discovers_default_omarchy_agent_and_skips_local_or_disabled() {
        let dir = TempDir::new().unwrap();
        let home = dir.path();
        let defaults = home.join(".config/omarchy/defaults");
        fs::create_dir_all(&defaults).unwrap();
        let fake_bin = dir.path().join("fake-agy");
        fs::write(&fake_bin, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&fake_bin, fs::Permissions::from_mode(0o755)).unwrap();

        fs::write(defaults.join("agent"), "agy\n").unwrap();
        let found = discover_default_omarchy_agent_in(home, None, Some(fake_bin.to_str().unwrap())).unwrap();
        assert_eq!(found.kind, OmarchyAgentKind::Agy);
        assert_eq!(found.badge_label(), "Antigravity (default)");

        // Local default is skipped (handled by Tier 1 local discovery).
        fs::write(defaults.join("agent"), "local\n").unwrap();
        assert!(discover_default_omarchy_agent_in(home, None, Some(fake_bin.to_str().unwrap())).is_none());

        // Explicit disable overrides file.
        fs::write(defaults.join("agent"), "claude\n").unwrap();
        assert!(discover_default_omarchy_agent_in(home, Some("none"), Some(fake_bin.to_str().unwrap())).is_none());
    }

    #[test]
    fn runs_mock_agy_stream_json_captures_session_and_streams_events() {
        let dir = TempDir::new().unwrap();
        let script = dir.path().join("mock-agy");
        fs::write(
            &script,
            r#"#!/bin/sh
echo '{"event":"step_update","step_update":{"conversation_id":"conv-42","step_index":1,"step_type":"tool","tool_name":"run_command","tool_info":{"parameters":{"CommandLine":"algorave play --title Acid"}},"state":"RUNNING"}}'
echo '{"event":"step_update","step_update":{"conversation_id":"conv-42","step_index":1,"step_type":"tool","tool_name":"run_command","tool_info":{"parameters":{"CommandLine":"algorave play --title Acid"}},"state":"DONE"}}'
echo '{"event":"step_update","step_update":{"conversation_id":"conv-42","step_index":2,"step_type":"agent_response","text_delta":"Playing acid groove at 132 BPM."}}'
echo '{"event":"result","result":{"conversation_id":"conv-42","response":"Playing acid groove at 132 BPM."}}'
"#,
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

        let agent = DefaultOmarchyAgent { kind: OmarchyAgentKind::Agy, binary: script, account_home: None };
        let control = SessionControl::with_sleep_scale(0.01);
        let mut tools = Vec::new();
        let mut text = String::new();
        let res = run_omarchy_agent_turn(
            &agent,
            "Play acid techno",
            &serde_json::json!({ "playbackState": "stopped", "autoEvolve": true }),
            Path::new("/usr/bin/algorave"),
            &dir.path().join("control.sock"),
            None,
            &control,
            &mut |ev| match ev {
                AgentEvent::ToolStart { summary } => tools.push(summary),
                AgentEvent::TextDelta(d) => text.push_str(&d),
                _ => {}
            },
        )
        .unwrap();

        assert_eq!(res.session_id.as_deref(), Some("conv-42"));
        assert_eq!(res.reply, "Playing acid groove at 132 BPM.");
        assert_eq!(text, "Playing acid groove at 132 BPM.");
        assert_eq!(tools, vec!["algorave play".to_string()]);
    }
}
