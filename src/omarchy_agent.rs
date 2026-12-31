//! Fallback runner for a local coding-agent CLI (`agy`, `claude`, `codex`, `opencode`, `pi`)
//! when no local OpenAI-compatible model server is running.
//!
//! On Omarchy, honors `~/.config/omarchy/defaults/agent` (`omarchy default agent <name>`) and
//! account homes. On macOS or any non-Omarchy host without an Omarchy config file, cleanly
//! discovers installed `agy`, `claude`, or `codex` (and `opencode`/`pi`) from `PATH` and standard
//! Homebrew/user binary directories, driving the live studio over `algorave` CLI + Unix socket.

use crate::agent::{AgentEvent, SessionControl, local_clock_info};
use serde_json::Value;
use std::env;
use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const DISABLED_VALUES: &[&str] = &["none", "off", "false", "0", "disabled"];
const AUTO_DISCOVERY_ORDER: &[OmarchyAgentKind] = &[
    OmarchyAgentKind::Agy,
    OmarchyAgentKind::Claude,
    OmarchyAgentKind::Codex,
    OmarchyAgentKind::OpenCode,
    OmarchyAgentKind::Pi,
];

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

    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub fn badge_label(&self) -> String {
        format!("{} (default)", self.kind.display_name())
    }
}

/// Discovers the configured agent (`ALGORAVE_DEFAULT_AGENT`, else `~/.config/omarchy/defaults/agent`,
/// else auto-discovered `agy` / `claude` / `codex` on `PATH` on macOS or non-Omarchy hosts).
pub fn discover_default_omarchy_agent() -> Option<DefaultOmarchyAgent> {
    let home = crate::xdg::home_dir()?;
    let explicit_agent = env::var("ALGORAVE_DEFAULT_AGENT").ok();
    let explicit_cmd = env::var("ALGORAVE_DEFAULT_AGENT_CMD").ok();
    discover_default_agent_in(&home, explicit_agent.as_deref(), explicit_cmd.as_deref(), &default_search_paths(&home))
}

#[cfg(test)]
pub fn discover_default_omarchy_agent_in(
    home: &Path,
    explicit_agent: Option<&str>,
    explicit_cmd: Option<&str>,
) -> Option<DefaultOmarchyAgent> {
    discover_default_agent_in(home, explicit_agent, explicit_cmd, &default_search_paths(home))
}

pub fn discover_default_agent_in(
    home: &Path,
    explicit_agent: Option<&str>,
    explicit_cmd: Option<&str>,
    search_paths: &[PathBuf],
) -> Option<DefaultOmarchyAgent> {
    if let Some(val) = explicit_agent.map(str::trim).filter(|s| !s.is_empty()) {
        if DISABLED_VALUES.iter().any(|d| val.eq_ignore_ascii_case(d)) || val.eq_ignore_ascii_case("local") {
            return None;
        }
        let kind = OmarchyAgentKind::parse(val)?;
        let binary = resolve_agent_binary(kind, explicit_cmd, search_paths)?;
        return Some(build_agent(kind, binary));
    }

    let omarchy_default_path = home.join(".config/omarchy/defaults/agent");
    if let Ok(contents) = fs::read_to_string(&omarchy_default_path) {
        let raw_agent = contents.trim();
        if raw_agent.is_empty()
            || raw_agent.eq_ignore_ascii_case("local")
            || DISABLED_VALUES.iter().any(|d| raw_agent.eq_ignore_ascii_case(d))
        {
            return None;
        }
        let kind = OmarchyAgentKind::parse(raw_agent)?;
        let binary = resolve_agent_binary(kind, explicit_cmd, search_paths)?;
        return Some(build_agent(kind, binary));
    }

    // Non-Omarchy / macOS fallback: discover installed CLI agents (`agy`, `claude`, `codex`, ...).
    for &kind in AUTO_DISCOVERY_ORDER {
        if let Some(binary) = find_in_dir_list(kind.binary_name(), search_paths) {
            return Some(build_agent(kind, binary));
        }
    }
    None
}

fn build_agent(kind: OmarchyAgentKind, binary: PathBuf) -> DefaultOmarchyAgent {
    let account_home = match kind {
        OmarchyAgentKind::Claude | OmarchyAgentKind::Codex => resolve_account_home(kind.id()),
        _ => None,
    };
    DefaultOmarchyAgent { kind, binary, account_home }
}

fn resolve_agent_binary(
    kind: OmarchyAgentKind,
    explicit_cmd: Option<&str>,
    search_paths: &[PathBuf],
) -> Option<PathBuf> {
    if let Some(cmd) = explicit_cmd.map(str::trim).filter(|s| !s.is_empty()) {
        let p = PathBuf::from(cmd);
        if is_executable_file(&p) {
            return Some(p);
        }
        return find_in_dir_list(cmd, search_paths);
    }
    find_in_dir_list(kind.binary_name(), search_paths)
}

fn default_search_paths(home: &Path) -> Vec<PathBuf> {
    let mut dirs_to_check: Vec<PathBuf> = Vec::new();
    let omarchy_accounts = home.join(".local/state/omarchy/agent-accounts/bin");
    if omarchy_accounts.is_dir() {
        dirs_to_check.push(omarchy_accounts);
    }
    let omarchy_bin = PathBuf::from("/usr/share/omarchy/bin");
    if omarchy_bin.is_dir() {
        dirs_to_check.push(omarchy_bin);
    }
    if let Some(path_var) = env::var_os("PATH") {
        dirs_to_check.extend(env::split_paths(&path_var));
    }
    for extra in [
        home.join(".local/bin"),
        home.join(".npm-global/bin"),
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ] {
        if extra.is_dir() && !dirs_to_check.contains(&extra) {
            dirs_to_check.push(extra);
        }
    }
    dirs_to_check
}

fn is_executable_file(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
}

fn find_in_dir_list(bin: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    for dir in dirs {
        let candidate = dir.join(bin);
        if is_executable_file(&candidate) {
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
    let mut cmd = build_command(agent, &prompt, prior_session_id, algorave_bin, socket_path);
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0);

    on_event(AgentEvent::Status(format!("Composing on {}…", agent.display_name())));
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

fn build_command(
    agent: &DefaultOmarchyAgent,
    prompt: &str,
    session_id: Option<&str>,
    algorave_bin: &Path,
    socket_path: &Path,
) -> Command {
    let mut cmd = Command::new(&agent.binary);
    cmd.env("ALGORAVE_SOCKET", socket_path);
    let mut paths: Vec<PathBuf> = Vec::new();
    if let Some(dir) = algorave_bin.parent().filter(|p| !p.as_os_str().is_empty()) {
        paths.push(dir.to_path_buf());
    }
    if let Some(dir) = agent.binary.parent().filter(|p| !p.as_os_str().is_empty())
        && !paths.iter().any(|p| p == dir)
    {
        paths.push(dir.to_path_buf());
    }
    for extra in ["/usr/share/omarchy/bin", "/opt/homebrew/bin", "/usr/local/bin"] {
        let p = PathBuf::from(extra);
        if p.is_dir() && !paths.contains(&p) {
            paths.push(p);
        }
    }
    if let Some(existing) = env::var_os("PATH") {
        for dir in env::split_paths(&existing) {
            if !paths.contains(&dir) {
                paths.push(dir);
            }
        }
    }
    if let Ok(joined) = env::join_paths(paths) {
        cmd.env("PATH", joined);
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
        r#"You are the live-coding algorave DJ running inside the native Algorave studio window. The studio window is ALREADY open and connected on ALGORAVE_SOCKET — NEVER launch a new window.

Control playback exclusively through `{bin}` shell commands (all output JSON):
- `{bin} state` (live active code, BPM, local clock, elapsed seconds, bars played, setLog)
- `{bin} play --title "NAME" --transition blend|handoff|cut -` (pipe pure Strudel code on stdin; validates against live sound registry and plays immediately)
- `{bin} sleep --bars 16 --note "Short cue"` (let the groove breathe in real time; wakes early with `wokenBy` and `userMessage` if the listener steers or clicks Next)
- `{bin} stop` (silence playback)

Rules:
1. Pure single Strudel expression only: no `const`/`let`/`var`, no semicolons, no `setcpm()`, no `$:`, end outer `stack(...)` with `.cpm(bpm/4)` (or `/3`). If `~/.agents/skills/algorave/references/genres.md` exists, read it once for tested blueprints (and `composition.md`/`transitions.md` for craft); otherwise stick strictly to verified synths (`sine`, `triangle`, `sawtooth`, `square`, `pulse`, `supersaw`, `sbd`, `z_square`, `z_triangle`, `z_sawtooth`, `piano`), banks (`RolandTR909`, `RolandTR808`, `RolandTR707`, `RolandTR727`, `LinnDrum`, `EmuSP12`), and Dirt-Samples (`breaks165`, `jungbass`, `bass1`, `bass3`, `jvbass`, `pluck`, `pad`, `gtr`, `sax`, `metal`, `perc`, `crackle`, `birds`, `birds3`).
2. Start music fast: call `{bin} play` with an opening groove first.
3. If `autoEvolve` is true, act as a live time-aware DJ: call `{bin} sleep --bars 16` (or `24`) so the groove breathes, inspect `wokenBy`, `userMessage`, `state.clock`, and `manualEditSinceLastTool`, lock key & BPM across `--transition blend` (for chapter swaps, blend in high-passed `.hpf(280)` incoming hooks first, then swap low-end on the downbeat), and repeat until `wokenBy` is `"stopped"` or `autoEvolve` is `false`.
4. Zero-fatigue mix & macro-form: write 4–8 bar contours with bar-4/bar-8 turnarounds (`.mask("<1 1 1 1 1 1 1 [1 0]>/8")`, `.lastOf(8, ...)`), high-pass non-bass layers (`.hpf(200..350)`), roll off harsh highs (`.lpf`), darken reverbs (`.roomlp(2000).roomfade(2)`), add micro-humanization (`.swingBy`, `.late(perlin.range(0, .008))`, `.add(note(perlin.range(-0.05, 0.05)))`, `.velocity`), and use soft attacks + `.tremolosync(2..6).tremolodepth(.16)` for focus/relaxing sets. Share at most 3 orbits (`orbit(1)` drums, `orbit(2)` bass/chords, `orbit(3)` wet synths/FX) with `roomsize <= 4`.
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
    for sub in ["state", "play", "sleep", "validate", "stop"] {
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
    fn discovers_installed_cli_agents_on_non_omarchy_hosts_in_priority_order() {
        let dir = TempDir::new().unwrap();
        let home = dir.path().join("home");
        let bin_dir = dir.path().join("bin");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&bin_dir).unwrap();
        let search = vec![bin_dir.clone()];

        // Empty PATH and no Omarchy config -> None cleanly.
        assert!(discover_default_agent_in(&home, None, None, &search).is_none());

        // Non-executable file with matching name is ignored.
        let non_exec = bin_dir.join("codex");
        fs::write(&non_exec, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&non_exec, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(discover_default_agent_in(&home, None, None, &search).is_none());

        // Executable codex discovered without ~/.config/omarchy/defaults/agent.
        fs::set_permissions(&non_exec, fs::Permissions::from_mode(0o755)).unwrap();
        let found_codex = discover_default_agent_in(&home, None, None, &search).unwrap();
        assert_eq!(found_codex.kind, OmarchyAgentKind::Codex);
        assert_eq!(found_codex.binary, non_exec);

        // Claude takes precedence over codex.
        let claude_bin = bin_dir.join("claude");
        fs::write(&claude_bin, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&claude_bin, fs::Permissions::from_mode(0o755)).unwrap();
        let found_claude = discover_default_agent_in(&home, None, None, &search).unwrap();
        assert_eq!(found_claude.kind, OmarchyAgentKind::Claude);

        // Agy takes precedence over claude and codex.
        let agy_bin = bin_dir.join("agy");
        fs::write(&agy_bin, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&agy_bin, fs::Permissions::from_mode(0o755)).unwrap();
        let found_agy = discover_default_agent_in(&home, None, None, &search).unwrap();
        assert_eq!(found_agy.kind, OmarchyAgentKind::Agy);

        // Explicit disable overrides PATH auto-discovery.
        assert!(discover_default_agent_in(&home, Some("none"), None, &search).is_none());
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
