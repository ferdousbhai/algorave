//! Command-line interface & agent skill installer for Algorave (matching Lastbook's CLI pattern).
//!
//! Commands run before GTK starts: JSON on stdout (Markdown for `guide` and `skill`), 1-line error
//! on stderr, exit `0` on success and `1` on failure. Only `algorave` / `algorave open` launches the window.

use crate::agent::{AgentEvent, SessionControl, ToolExecutor, TransitionKind, run_turn};
use crate::control::{DEFAULT_TIMEOUT, is_running, not_running_hint, play_timeout, send_request, socket_path};
use crate::model::ModelLocator;
use crate::omarchy_agent::{DefaultOmarchyAgent, discover_default_omarchy_agent, run_omarchy_agent_turn};
use crate::presets::{catalog, extract_bpm, match_offline_preset};
use crate::private_file::atomic_write;
use crate::skills::{SKILLS, find_skill, topic_list};
use crate::store::{DjBackend, Store};
use serde_json::{Value, json};
use std::fs;
use std::io::{self, IsTerminal, Read, Write};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub const HELP: &str = "algorave — native live-coding Strudel studio & time-aware DJ for Omarchy and macOS (JSON CLI)

Commands:
  open                                                    open the studio window (GTK 4 on Omarchy, Algorave.app on macOS)
  status                                                  studio window state and local model / agent availability
  state                                                   live pattern, title, BPM, local clock, elapsed time, bars, setLog
  play [--title NAME] [--transition blend|handoff|cut] [--cycles N] [CODE | -]
                                                          validate and play/crossfade Strudel code in the running studio
  sleep [--bars N | --seconds S] [--note TEXT]            wait in real time with studio countdown; wakes on steer/skip
  validate [CODE | -]                                     validate Strudel code against the live sound registry (dry-run)
  dj [--backend auto|local|cloud] [--once] [--stream-json] [PROMPT | -]
                                                          ask the AI DJ (local model -> coding agent -> presets) to compose & play
  stop                                                    silence playback
  guide [genres|vocabulary|composition|transitions]
                                                          print built-in Strudel & Algorave craft guides (works offline)
  presets [--q QUERY] [--limit N] [--with-code]           list curated vibes and verified presets as JSON (works offline)
  skill [install|uninstall]                               print the agent SKILL.md, or install/remove ~/.agents/skills/algorave

Run `algorave <command> --help` for flags and examples.
With no command (or `open`), algorave opens its native studio window.
Exit codes: 0 on success, 1 on any error (1-line error on stderr with `Try:` hint).";

const SKILL_MD: &str = include_str!("../skills/algorave/SKILL.md");
const SKILL_MARKER: &str = ".managed-by-algorave";
const MAX_PRESETS_LIMIT: usize = 100;

#[derive(Debug, PartialEq, Eq)]
pub enum Start {
    Window,
    Help,
    Version,
    Command(Vec<String>),
}

pub fn parse_start(args: &[String]) -> Start {
    match args.first().map(String::as_str) {
        None => Start::Window,
        Some("open") if args.len() == 1 => Start::Window,
        Some("-h" | "--help" | "help") if args.len() == 1 => Start::Help,
        Some("-V" | "--version") if args.len() == 1 => Start::Version,
        Some(_) => Start::Command(args.to_vec()),
    }
}

/// Dispatches one CLI command and returns the process exit code (`0` or `1`).
pub fn run_command(args: &[String]) -> i32 {
    let Some((cmd, rest)) = args.split_first() else {
        return 0;
    };
    if cmd != "skill" {
        ensure_skill();
    }
    match cmd.as_str() {
        "-h" | "--help" | "help" => {
            if let Some(sub) = rest.first().and_then(|s| subcommand_help(s)) {
                println!("{sub}");
            } else {
                println!("{HELP}");
            }
            0
        }
        "-V" | "--version" => {
            println!("algorave {}", env!("CARGO_PKG_VERSION"));
            0
        }
        "open" => run_open(rest),
        "skill" => run_skill(rest),
        "guide" => run_guide(rest),
        "presets" => run_presets(rest),
        "status" => run_status(rest),
        "state" => run_simple_rpc("state", rest),
        "stop" => run_simple_rpc("stop", rest),
        "validate" => run_validate(rest),
        "play" => run_play(rest),
        "sleep" => run_sleep(rest),
        "dj" => run_dj(rest),
        other => fail(unknown_command_message(other)),
    }
}

fn has_help_flag(args: &[String]) -> bool {
    args.iter().any(|a| a == "-h" || a == "--help")
}

pub fn subcommand_help(cmd: &str) -> Option<&'static str> {
    match cmd {
        "open" => Some(
            "Usage: algorave open\nLaunch the native Algorave studio window (GTK 4 on Omarchy, Algorave.app on macOS; takes no arguments).",
        ),
        "status" => Some(
            "Usage: algorave status\nReturn JSON with running studio state, socket path, local model, and discovered coding agent.",
        ),
        "state" => Some(
            "Usage: algorave state\nReturn live code, title, BPM, playbackState, clock, bars, setLog, and manualEditSinceLastTool.",
        ),
        "stop" => Some("Usage: algorave stop\nSilence playback immediately in the running studio window."),
        "validate" => Some(
            "Usage: algorave validate [CODE | -]\nValidate a Strudel expression against the live sound registry without playing audio (dry-run).\nExample: algorave validate 'stack(s(\"bd*4\")).cpm(128/4)'",
        ),
        "play" => Some(
            "Usage: algorave play [--title NAME] [--transition blend|handoff|cut] [--cycles N] [CODE | -]\nValidate and play/crossfade Strudel code in the running studio (use `-` to read stdin).\nExample: algorave play --title \"Opening\" --transition cut 'stack(s(\"bd*4\")).cpm(128/4)'",
        ),
        "sleep" => Some(
            "Usage: algorave sleep [--bars N | --seconds S] [--note TEXT]\nWait in real musical time with a live studio countdown; wakes on listener steer/skip/stop.\nExample: algorave sleep --bars 16 --note \"Letting groove breathe\"",
        ),
        "dj" => Some(
            "Usage: algorave dj [--backend auto|local|cloud] [--once] [--stream-json] [--session-id ID] [--history-file PATH] [PROMPT | -]\nAsk the built-in AI DJ (local model -> coding agent -> offline presets) to compose and play in the running studio.\nExample: algorave dj --once \"132 BPM dark Berlin warehouse techno\"",
        ),
        "guide" => Some(
            "Usage: algorave guide [genres|vocabulary|composition|transitions]\nPrint built-in Strudel craft guides offline (no arguments lists all topics).\nExample: algorave guide genres",
        ),
        "presets" => Some(
            "Usage: algorave presets [--q QUERY] [--limit N] [--with-code]\nList curated vibes and verified presets as compact JSON offline (pass --with-code to include Strudel code).\nExample: algorave presets --q techno --limit 5",
        ),
        "skill" => Some(
            "Usage: algorave skill [install|uninstall]\nPrint the bundled SKILL.md, or install/remove ~/.agents/skills/algorave.",
        ),
        _ => None,
    }
}

pub fn unknown_command_message(cmd: &str) -> String {
    match cmd.to_ascii_lowercase().as_str() {
        "list" | "vibes" | "patterns" | "songs" | "tracks" => {
            format!("unknown command {cmd:?}. Try: algorave presets")
        }
        "show" | "info" | "now" | "current" | "get" => {
            format!("unknown command {cmd:?}. Try: algorave state")
        }
        "start" | "run" | "launch" => {
            format!("unknown command {cmd:?}. Try: algorave open")
        }
        "pause" | "mute" | "hush" | "silence" | "quiet" => {
            format!("unknown command {cmd:?}. Try: algorave stop")
        }
        "wait" | "hold" => {
            format!("unknown command {cmd:?}. Try: algorave sleep --bars 16")
        }
        "compose" | "ask" | "prompt" | "vibe" | "evolve" => {
            format!("unknown command {cmd:?}. Try: algorave dj --once \"dark Berlin warehouse techno\"")
        }
        "check" | "lint" | "test" | "dry-run" => {
            format!("unknown command {cmd:?}. Try: algorave validate 'stack(s(\"bd*4\")).cpm(128/4)'")
        }
        "docs" | "doc" | "topics" | "genres" | "vocabulary" | "vocab" | "composition" | "transitions" => {
            format!("unknown command {cmd:?}. Try: algorave guide genres")
        }
        _ => format!(
            "unknown command {cmd:?}. Valid: open, status, state, play, sleep, validate, dj, stop, guide, presets, skill. Try: algorave --help"
        ),
    }
}

fn format_cli_error(msg: &str) -> String {
    let mut out = String::new();
    for line in msg.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if !out.is_empty() {
            if out.ends_with(':') {
                out.push(' ');
            } else {
                out.push_str("; ");
            }
        }
        out.push_str(line);
    }
    if out.is_empty() { "error".to_string() } else { out }
}

fn fail(msg: impl AsRef<str>) -> i32 {
    eprintln!("algorave: {}", format_cli_error(msg.as_ref()));
    1
}

fn print_json(val: &Value) -> i32 {
    match serde_json::to_string_pretty(val) {
        Ok(s) => {
            println!("{s}");
            0
        }
        Err(e) => fail(format!("failed serializing JSON: {e}")),
    }
}

#[derive(Debug, PartialEq, Eq)]
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub enum MacAppTarget {
    Bundle(PathBuf),
    AppName(String),
}

/// Resolves the macOS `Algorave.app` launch target in priority order:
/// 1. `ALGORAVE_APP` explicit path or app name
/// 2. Enclosing `.app` bundle when invoked via `Algorave.app/Contents/Helpers/algorave`
/// 3. `/Applications/Algorave.app`
/// 4. `~/Applications/Algorave.app`
/// 5. LaunchServices app name `"Algorave"` (`open -a Algorave`)
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub fn resolve_macos_app_target(
    explicit: Option<&str>,
    exe_path: Option<&Path>,
    home: Option<&Path>,
    apps_dir: &Path,
) -> MacAppTarget {
    if let Some(raw) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        let p = Path::new(raw);
        if raw.contains('/') || p.extension().is_some_and(|e| e == "app") {
            return MacAppTarget::Bundle(p.to_path_buf());
        }
        return MacAppTarget::AppName(raw.to_string());
    }
    if let Some(exe) = exe_path {
        for ancestor in exe.ancestors().skip(1) {
            if ancestor.extension().is_some_and(|e| e == "app") && ancestor.is_dir() {
                return MacAppTarget::Bundle(ancestor.to_path_buf());
            }
        }
    }
    let system_app = apps_dir.join("Algorave.app");
    if system_app.is_dir() {
        return MacAppTarget::Bundle(system_app);
    }
    if let Some(h) = home {
        let user_app = h.join("Applications").join("Algorave.app");
        if user_app.is_dir() {
            return MacAppTarget::Bundle(user_app);
        }
    }
    MacAppTarget::AppName("Algorave".to_string())
}

#[cfg(not(target_os = "linux"))]
pub fn open_window() -> i32 {
    let explicit = std::env::var("ALGORAVE_APP").ok();
    let exe = std::env::current_exe().ok();
    let home = crate::xdg::home_dir();
    let target =
        resolve_macos_app_target(explicit.as_deref(), exe.as_deref(), home.as_deref(), Path::new("/Applications"));
    let mut cmd = std::process::Command::new("/usr/bin/open");
    match &target {
        MacAppTarget::Bundle(path) => {
            cmd.arg(path);
        }
        MacAppTarget::AppName(name) => {
            cmd.args(["-a", name]);
        }
    }
    match cmd.output() {
        Ok(out) if out.status.success() => 0,
        Ok(out) => {
            let detail = String::from_utf8_lossy(&out.stderr).trim().to_string();
            let why = if detail.is_empty() { format!("exit {}", out.status.code().unwrap_or(-1)) } else { detail };
            fail(format!("could not launch Algorave.app ({why}). Try: open -a Algorave"))
        }
        Err(e) => fail(format!("could not run /usr/bin/open ({e}). Try: open -a Algorave")),
    }
}

fn run_open(args: &[String]) -> i32 {
    if has_help_flag(args) {
        println!("{}", subcommand_help("open").unwrap());
        return 0;
    }
    #[cfg(not(target_os = "linux"))]
    if args.is_empty() {
        return open_window();
    }
    fail("open takes no arguments. Try: algorave open")
}

fn suggest_guide_command(input: &str) -> &'static str {
    let lo = input.trim().to_ascii_lowercase();
    if lo.starts_with("voc") || lo.contains("sound") || lo.contains("sample") || lo.contains("drum") {
        "algorave guide vocabulary"
    } else if lo.starts_with("comp") || lo.contains("mix") {
        "algorave guide composition"
    } else if lo.starts_with("tran") || lo.contains("fade") || lo.contains("arc") {
        "algorave guide transitions"
    } else if lo.starts_with("pre") || lo.contains("example") {
        "algorave presets --with-code"
    } else {
        "algorave guide genres"
    }
}

fn resolve_guide_args(args: &[String]) -> Result<String, String> {
    match args {
        [] => {
            Ok(format!("# Built-In Algorave Guides\n\n{}\n\nRun `algorave guide <topic>` to read one.\n", topic_list()))
        }
        [topic] => match find_skill(topic) {
            Some(skill) => Ok(skill.body.to_string()),
            None => {
                let names: Vec<&str> = SKILLS.iter().map(|s| s.topic).collect();
                let suggestion = suggest_guide_command(topic);
                Err(format!("unknown guide {topic:?} (available: {}). Try: {suggestion}", names.join(", ")))
            }
        },
        _ => {
            Err("usage: algorave guide [genres|vocabulary|composition|transitions]. Try: algorave guide genres"
                .to_string())
        }
    }
}

fn run_guide(args: &[String]) -> i32 {
    if has_help_flag(args) {
        println!("{}", subcommand_help("guide").unwrap());
        return 0;
    }
    match resolve_guide_args(args) {
        Ok(text) => {
            print!("{text}");
            0
        }
        Err(e) => fail(e),
    }
}

fn build_presets_response(args: &[String]) -> Result<Value, String> {
    let mut query: Option<String> = None;
    let mut limit: Option<usize> = None;
    let mut with_code = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--q" => {
                let Some(val) = args.get(i + 1) else {
                    return Err("--q requires a search term. Try: algorave presets --q techno".to_string());
                };
                query = Some(val.trim().to_ascii_lowercase());
                i += 2;
            }
            "--query" => {
                return Err(
                    "unknown flag \"--query\". Valid flags: --q, --limit, --with-code. Try: algorave presets --q techno"
                        .to_string(),
                );
            }
            "--limit" => {
                let Some(val) = args.get(i + 1) else {
                    return Err(format!(
                        "--limit requires a number (1..={MAX_PRESETS_LIMIT}). Try: algorave presets --limit 5"
                    ));
                };
                match val.parse::<usize>() {
                    Ok(n) if (1..=MAX_PRESETS_LIMIT).contains(&n) => limit = Some(n),
                    _ => {
                        return Err(format!(
                            "invalid --limit {val:?} (expected 1..={MAX_PRESETS_LIMIT}). Try: algorave presets --limit 5"
                        ));
                    }
                }
                i += 2;
            }
            "--with-code" => {
                with_code = true;
                i += 1;
            }
            "--full" => {
                return Err(
                    "unknown flag \"--full\". Valid flags: --q, --limit, --with-code. Try: algorave presets --with-code"
                        .to_string(),
                );
            }
            other => {
                return Err(format!(
                    "unknown argument {other:?}. Valid flags: --q, --limit, --with-code. Try: algorave presets --limit 5"
                ));
            }
        }
    }

    let c = catalog();
    let matched_vibes: Vec<Value> = c
        .vibes
        .iter()
        .filter(|v| {
            query.as_ref().is_none_or(|q| {
                q.is_empty()
                    || v.id.to_ascii_lowercase().contains(q)
                    || v.title.to_ascii_lowercase().contains(q)
                    || v.subtitle.to_ascii_lowercase().contains(q)
                    || v.tag.to_ascii_lowercase().contains(q)
                    || v.prompt.to_ascii_lowercase().contains(q)
            })
        })
        .map(|v| {
            json!({
                "id": v.id,
                "title": v.title,
                "subtitle": v.subtitle,
                "bpm": v.bpm,
                "tag": v.tag,
            })
        })
        .collect();

    let matched_patterns: Vec<Value> = c
        .patterns
        .iter()
        .filter(|p| {
            query.as_ref().is_none_or(|q| {
                q.is_empty()
                    || p.id.to_ascii_lowercase().contains(q)
                    || p.title.to_ascii_lowercase().contains(q)
                    || p.mood.to_ascii_lowercase().contains(q)
                    || p.bpm.to_string().contains(q)
            })
        })
        .map(|p| {
            if with_code {
                json!({ "id": p.id, "title": p.title, "mood": p.mood, "bpm": p.bpm, "code": p.code })
            } else {
                json!({ "id": p.id, "title": p.title, "mood": p.mood, "bpm": p.bpm })
            }
        })
        .collect();

    let total_vibes = matched_vibes.len();
    let total_patterns = matched_patterns.len();
    let vibes = match limit {
        Some(n) => matched_vibes.into_iter().take(n).collect(),
        None => matched_vibes,
    };
    let patterns = match limit {
        Some(n) => matched_patterns.into_iter().take(n).collect(),
        None => matched_patterns,
    };
    let truncated = vibes.len() < total_vibes || patterns.len() < total_patterns;
    let hint = if patterns.is_empty() && vibes.is_empty() {
        "No matches (0). Try: algorave presets".to_string()
    } else if truncated {
        format!(
            "Showing {} of {} patterns. Pass --limit {} to see all{}.",
            patterns.len(),
            total_patterns,
            total_patterns.max(total_vibes),
            if with_code { "" } else { " or --with-code for Strudel code" }
        )
    } else if !with_code {
        "Pass --with-code for full Strudel code.".to_string()
    } else {
        format!("Showing {} of {} patterns.", patterns.len(), total_patterns)
    };

    Ok(json!({
        "vibes": vibes,
        "patterns": patterns,
        "shown": patterns.len(),
        "total": total_patterns,
        "truncated": truncated,
        "hint": hint,
    }))
}

fn run_presets(args: &[String]) -> i32 {
    if has_help_flag(args) {
        println!("{}", subcommand_help("presets").unwrap());
        return 0;
    }
    match build_presets_response(args) {
        Ok(v) => print_json(&v),
        Err(e) => fail(e),
    }
}

fn run_status(args: &[String]) -> i32 {
    if has_help_flag(args) {
        println!("{}", subcommand_help("status").unwrap());
        return 0;
    }
    if !args.is_empty() {
        return fail("status takes no arguments. Try: algorave status");
    }
    let sock = socket_path();
    let running = is_running(&sock);
    let model = match ModelLocator::from_env().discover() {
        Ok(m) => json!({
            "available": true,
            "model": m.display_name,
            "modelId": m.model_id,
            "url": m.url,
            "context": m.context,
        }),
        Err(reason) => json!({
            "available": false,
            "reason": reason,
        }),
    };
    let default_agent = match discover_default_omarchy_agent() {
        Some(a) => json!({
            "available": true,
            "id": a.kind.id(),
            "name": a.display_name(),
        }),
        None => json!({ "available": false }),
    };
    let prefs = Store::open_default().load_prefs();
    let mut payload = json!({
        "running": running,
        "platform": std::env::consts::OS,
        "socket": sock.display().to_string(),
        "djBackend": prefs.dj_backend.as_str(),
        "localModel": model,
        "defaultAgent": default_agent,
        "defaultOmarchyAgent": default_agent,
    });
    if !running {
        payload["hint"] = json!(format!("Studio window is not running. Try: {}", not_running_hint()));
    }
    print_json(&payload)
}

fn run_simple_rpc(cmd: &str, args: &[String]) -> i32 {
    if has_help_flag(args)
        && let Some(h) = subcommand_help(cmd)
    {
        println!("{h}");
        return 0;
    }
    if !args.is_empty() {
        return fail(format!("{cmd} takes no arguments. Try: algorave {cmd}"));
    }
    let sock = socket_path();
    match send_request(&sock, &json!({ "cmd": cmd }), Some(DEFAULT_TIMEOUT)) {
        Ok(res) => print_json(&res),
        Err(e) => fail(e),
    }
}

fn read_code_arg(arg: Option<&str>, cmd: &str) -> Result<String, String> {
    let example = if cmd == "validate" {
        "algorave validate 'stack(s(\"bd*4\")).cpm(128/4)'"
    } else {
        "algorave play --title \"Opening\" --transition cut 'stack(s(\"bd*4\")).cpm(128/4)'"
    };
    let unchanged = if cmd == "play" { " Nothing was played." } else { "" };
    match arg {
        None if io::stdin().is_terminal() => {
            Err(format!("missing Strudel code argument (or pass `-` to read stdin).{unchanged} Try: {example}"))
        }
        Some("-") | None => {
            let mut buf = String::new();
            io::stdin().read_to_string(&mut buf).map_err(|e| format!("failed reading stdin: {e}"))?;
            let trimmed = buf.trim().to_string();
            if trimmed.is_empty() {
                Err(format!("missing Strudel code (stdin was empty).{unchanged} Try: {example}"))
            } else {
                Ok(trimmed)
            }
        }
        Some(code) => {
            let trimmed = code.trim();
            if trimmed.is_empty() {
                Err(format!("Strudel code must not be empty.{unchanged} Try: {example}"))
            } else {
                Ok(trimmed.to_string())
            }
        }
    }
}

fn run_validate(args: &[String]) -> i32 {
    if has_help_flag(args) {
        println!("{}", subcommand_help("validate").unwrap());
        return 0;
    }
    if args.len() > 1 {
        return fail(
            "validate takes at most one code argument (or `-` for stdin). Try: algorave validate 'stack(s(\"bd*4\")).cpm(128/4)'",
        );
    }
    if let Some(first) = args.first()
        && first.starts_with('-')
        && first != "-"
    {
        return fail(format!("unknown flag {first:?}. Try: algorave validate --help"));
    }
    let code = match read_code_arg(args.first().map(String::as_str), "validate") {
        Ok(c) => c,
        Err(e) => return fail(e),
    };
    let sock = socket_path();
    match send_request(&sock, &json!({ "cmd": "validate", "code": code }), Some(DEFAULT_TIMEOUT)) {
        Ok(res) => {
            let valid = res.get("valid").and_then(Value::as_bool).unwrap_or(false);
            let _ = print_json(&res);
            if valid { 0 } else { 1 }
        }
        Err(e) => fail(e),
    }
}

#[derive(Debug)]
struct PlayArgs {
    title: Option<String>,
    transition: String,
    cycles: Option<u32>,
    code_arg: Option<String>,
}

fn parse_play_args(args: &[String]) -> Result<PlayArgs, String> {
    let mut title: Option<String> = None;
    let mut transition = "blend".to_string();
    let mut cycles: Option<u32> = None;
    let mut code_arg: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--title" => {
                let Some(val) = args.get(i + 1) else {
                    return Err(
                        "--title requires a value. Nothing was played. Try: algorave play --title \"Opening\" 'CODE'"
                            .to_string(),
                    );
                };
                title = Some(val.clone());
                i += 2;
            }
            "--transition" => {
                let Some(val) = args.get(i + 1) else {
                    return Err("--transition requires blend, handoff, or cut. Nothing was played. Try: algorave play --transition blend 'CODE'".to_string());
                };
                if !matches!(val.as_str(), "blend" | "handoff" | "cut") {
                    return Err(format!(
                        "invalid --transition {val:?} (expected blend, handoff, or cut). Nothing was played. Try: algorave play --transition blend 'CODE'"
                    ));
                }
                transition = val.clone();
                i += 2;
            }
            "--cycles" => {
                let Some(val) = args.get(i + 1) else {
                    return Err("--cycles requires a positive integer. Nothing was played. Try: algorave play --cycles 4 'CODE'".to_string());
                };
                match val.parse::<u32>() {
                    Ok(n) if n >= 1 => cycles = Some(n),
                    _ => {
                        return Err("--cycles must be a positive integer (>= 1). Nothing was played. Try: algorave play --cycles 4 'CODE'".to_string());
                    }
                }
                i += 2;
            }
            "--bpm" => {
                return Err(
                    "unknown flag \"--bpm\" (set tempo in Strudel with .cpm(BPM/4)). Nothing was played. Try: algorave play --title \"Set\" 'stack(s(\"bd*4\")).cpm(128/4)'".to_string()
                );
            }
            "--dry-run" => {
                return Err(
                    "unknown flag \"--dry-run\" (use `validate` to check code without playing audio). Nothing was played. Try: algorave validate 'CODE'".to_string()
                );
            }
            "-" if code_arg.is_none() => {
                code_arg = Some("-".to_string());
                i += 1;
            }
            other if other.starts_with('-') => {
                return Err(format!(
                    "unknown flag {other:?} (valid: --title, --transition, --cycles). Nothing was played. Try: algorave play --help"
                ));
            }
            other if code_arg.is_none() => {
                code_arg = Some(other.to_string());
                i += 1;
            }
            other => {
                return Err(format!(
                    "unexpected argument {other:?} (quote Strudel code as one argument or pipe via `-`). Nothing was played. Try: algorave play --help"
                ));
            }
        }
    }

    Ok(PlayArgs { title, transition, cycles, code_arg })
}

fn run_play(args: &[String]) -> i32 {
    if has_help_flag(args) {
        println!("{}", subcommand_help("play").unwrap());
        return 0;
    }
    let parsed = match parse_play_args(args) {
        Ok(p) => p,
        Err(e) => return fail(e),
    };
    let code = match read_code_arg(parsed.code_arg.as_deref(), "play") {
        Ok(c) => c,
        Err(e) => return fail(e),
    };
    let sock = socket_path();
    let mut req = json!({
        "cmd": "play",
        "code": code,
        "transition": parsed.transition,
    });
    if let Some(t) = parsed.title {
        req["title"] = json!(t);
    }
    if let Some(c) = parsed.cycles {
        req["cycles"] = json!(c);
    }
    let timeout = play_timeout(&parsed.transition, parsed.cycles);
    match send_request(&sock, &req, Some(timeout)) {
        Ok(res) => print_json(&res),
        Err(e) => fail(e),
    }
}

fn parse_sleep_args(args: &[String]) -> Result<Value, String> {
    let mut bars: Option<u32> = None;
    let mut seconds: Option<f64> = None;
    let mut note: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--bars" => {
                let Some(val) = args.get(i + 1) else {
                    return Err("--bars requires a positive integer. Try: algorave sleep --bars 16".to_string());
                };
                match val.parse::<u32>() {
                    Ok(n) if n >= 1 => bars = Some(n),
                    _ => {
                        return Err(
                            "--bars must be a positive integer (>= 1). Try: algorave sleep --bars 16".to_string()
                        );
                    }
                }
                i += 2;
            }
            "--seconds" => {
                let Some(val) = args.get(i + 1) else {
                    return Err("--seconds requires a positive number. Try: algorave sleep --seconds 30".to_string());
                };
                match val.parse::<f64>() {
                    Ok(n) if n.is_finite() && n > 0.0 && Duration::try_from_secs_f64(n).is_ok() => seconds = Some(n),
                    _ => {
                        return Err(
                            "--seconds must be a positive finite number. Try: algorave sleep --seconds 30".to_string()
                        );
                    }
                }
                i += 2;
            }
            "--note" => {
                let Some(val) = args.get(i + 1) else {
                    return Err("--note requires text. Try: algorave sleep --bars 16 --note \"Groove\"".to_string());
                };
                note = Some(val.clone());
                i += 2;
            }
            other => {
                return Err(format!(
                    "unknown flag {other:?} (valid: --bars, --seconds, --note). Try: algorave sleep --bars 16"
                ));
            }
        }
    }

    let mut req = json!({ "cmd": "sleep" });
    if let Some(b) = bars {
        req["bars"] = json!(b);
    }
    if let Some(s) = seconds {
        req["seconds"] = json!(s);
    }
    if let Some(n) = note {
        req["note"] = json!(n);
    }
    Ok(req)
}

fn run_sleep(args: &[String]) -> i32 {
    if has_help_flag(args) {
        println!("{}", subcommand_help("sleep").unwrap());
        return 0;
    }
    let req = match parse_sleep_args(args) {
        Ok(r) => r,
        Err(e) => return fail(e),
    };
    let sock = socket_path();
    match send_request(&sock, &req, None) {
        Ok(res) => print_json(&res),
        Err(e) => fail(e),
    }
}

// ── Cross-Platform AI DJ Runner (`algorave dj`) ──────────────────────────────

#[derive(Debug, PartialEq, Eq)]
struct DjArgs {
    backend: Option<DjBackend>,
    once: bool,
    stream_json: bool,
    session_id: Option<String>,
    history_file: Option<PathBuf>,
    prompt_arg: Option<String>,
}

fn parse_dj_args(args: &[String]) -> Result<DjArgs, String> {
    let mut backend: Option<DjBackend> = None;
    let mut once = false;
    let mut stream_json = false;
    let mut session_id: Option<String> = None;
    let mut history_file: Option<PathBuf> = None;
    let mut prompt_arg: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--backend" => {
                let Some(val) = args.get(i + 1) else {
                    return Err("--backend requires auto, local, or cloud. Try: algorave dj --backend auto \"techno\""
                        .to_string());
                };
                backend = match val.trim().to_ascii_lowercase().as_str() {
                    "auto" => Some(DjBackend::Auto),
                    "local" => Some(DjBackend::Local),
                    "cloud" => Some(DjBackend::Cloud),
                    _ => {
                        return Err(format!(
                            "invalid --backend {val:?} (expected auto, local, or cloud). Try: algorave dj --backend auto \"techno\""
                        ));
                    }
                };
                i += 2;
            }
            "--once" => {
                once = true;
                i += 1;
            }
            "--stream-json" => {
                stream_json = true;
                i += 1;
            }
            "--session-id" => {
                let Some(val) = args.get(i + 1) else {
                    return Err("--session-id requires a value. Try: algorave dj --help".to_string());
                };
                if !val.trim().is_empty() {
                    session_id = Some(val.trim().to_string());
                }
                i += 2;
            }
            "--history-file" => {
                let Some(val) = args.get(i + 1) else {
                    return Err("--history-file requires a path. Try: algorave dj --help".to_string());
                };
                history_file = Some(PathBuf::from(val));
                i += 2;
            }
            "--" => {
                i += 1;
                if i < args.len() {
                    if prompt_arg.is_some() {
                        return Err(format!(
                            "unexpected argument {:?} (quote prompt as one argument or pipe via `-`). Try: algorave dj \"dark berlin techno\"",
                            args[i]
                        ));
                    }
                    prompt_arg = Some(args[i].clone());
                    i += 1;
                }
                if i < args.len() {
                    return Err(format!(
                        "unexpected argument {:?} (quote prompt as one argument or pipe via `-`). Try: algorave dj \"dark berlin techno\"",
                        args[i]
                    ));
                }
            }
            "-" if prompt_arg.is_none() => {
                prompt_arg = Some("-".to_string());
                i += 1;
            }
            other if other.starts_with('-') => {
                return Err(format!(
                    "unknown flag {other:?} (valid: --backend, --once, --stream-json, --session-id, --history-file). Try: algorave dj --help"
                ));
            }
            other if prompt_arg.is_none() => {
                prompt_arg = Some(other.to_string());
                i += 1;
            }
            other => {
                return Err(format!(
                    "unexpected argument {other:?} (quote prompt as one argument or pipe via `-`). Try: algorave dj \"dark berlin techno\""
                ));
            }
        }
    }

    Ok(DjArgs { backend, once, stream_json, session_id, history_file, prompt_arg })
}

fn read_prompt_arg(arg: Option<&str>) -> Result<String, String> {
    let example = "algorave dj --once \"132 BPM dark Berlin warehouse techno\"";
    match arg {
        None if io::stdin().is_terminal() => {
            Err(format!("missing DJ prompt argument (or pass `-` to read stdin). Try: {example}"))
        }
        Some("-") | None => {
            let mut buf = String::new();
            io::stdin().read_to_string(&mut buf).map_err(|e| format!("failed reading stdin: {e}"))?;
            let trimmed = buf.trim().to_string();
            if trimmed.is_empty() {
                Err(format!("missing DJ prompt (stdin was empty). Try: {example}"))
            } else {
                Ok(trimmed)
            }
        }
        Some(prompt) => {
            let trimmed = prompt.trim();
            if trimmed.is_empty() {
                Err(format!("DJ prompt must not be empty. Try: {example}"))
            } else {
                Ok(trimmed.to_string())
            }
        }
    }
}

struct SocketToolExecutor {
    sock: PathBuf,
    once: bool,
}

impl ToolExecutor for SocketToolExecutor {
    fn state_snapshot(&self, _clear_manual_edit: bool) -> Result<Value, String> {
        let mut state = send_request(&self.sock, &json!({ "cmd": "state" }), Some(DEFAULT_TIMEOUT))?;
        if self.once {
            state["autoEvolve"] = json!(false);
        }
        Ok(state)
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
        let mut req = json!({
            "cmd": "play",
            "code": code,
            "transition": transition.as_str(),
        });
        if let Some(t) = title {
            req["title"] = json!(t);
        }
        if let Some(c) = cycles {
            req["cycles"] = json!(c);
        }
        let res = send_request(&self.sock, &req, Some(play_timeout(transition.as_str(), cycles)))?;
        let msg = res.get("message").and_then(Value::as_str).unwrap_or("Playing.").to_string();
        let mut state = res.get("state").cloned();
        if self.once
            && let Some(st) = state.as_mut()
        {
            st["autoEvolve"] = json!(false);
        }
        Ok((msg, state))
    }

    fn hold_sleep(&self, bars: Option<u32>, seconds: Option<f64>, note: &str) -> Option<Result<Value, String>> {
        if self.once {
            return Some(Ok(json!({
                "sleptSeconds": 0.0,
                "requestedSeconds": 0.0,
                "wokenBy": "auto_evolve_disabled",
            })));
        }
        let mut req = json!({ "cmd": "sleep" });
        if let Some(b) = bars {
            req["bars"] = json!(b);
        }
        if let Some(s) = seconds {
            req["seconds"] = json!(s);
        }
        if !note.trim().is_empty() {
            req["note"] = json!(note.trim());
        }
        Some(send_request(&self.sock, &req, None))
    }
}

static DJ_SIGNAL_ABORT: AtomicBool = AtomicBool::new(false);

extern "C" fn on_dj_signal(_sig: libc::c_int) {
    DJ_SIGNAL_ABORT.store(true, Ordering::Release);
}

fn emit_stream_json(val: &Value) {
    if let Ok(line) = serde_json::to_string(val) {
        let mut out = io::stdout().lock();
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    }
}

fn emit_agent_stream_event(ev: &AgentEvent) {
    match ev {
        AgentEvent::Status(text) => emit_stream_json(&json!({ "type": "status", "text": text })),
        AgentEvent::ThinkingDelta(delta) => emit_stream_json(&json!({ "type": "thinking", "delta": delta })),
        AgentEvent::TextDelta(delta) => emit_stream_json(&json!({ "type": "text", "delta": delta })),
        AgentEvent::ToolStart { summary } => emit_stream_json(&json!({ "type": "tool_start", "summary": summary })),
        AgentEvent::ToolEnd { ok, summary } => {
            emit_stream_json(&json!({ "type": "tool_end", "ok": ok, "summary": summary }));
        }
        AgentEvent::SleepTick { remaining_secs, bars, note } => {
            emit_stream_json(&json!({
                "type": "sleep_tick",
                "remainingSeconds": remaining_secs,
                "bars": bars,
                "note": note,
            }));
        }
        AgentEvent::SleepDone => emit_stream_json(&json!({ "type": "sleep_done" })),
        AgentEvent::Aborted => emit_stream_json(&json!({ "type": "aborted" })),
        AgentEvent::Error(err) => emit_stream_json(&json!({ "type": "error", "error": err })),
        AgentEvent::HistoryUpdate(_) | AgentEvent::ModelUnavailable(_) | AgentEvent::Done { .. } => {}
    }
}

fn load_history_file(path: Option<&Path>) -> Vec<Value> {
    let Some(p) = path else { return Vec::new() };
    let Ok(raw) = fs::read_to_string(p) else { return Vec::new() };
    serde_json::from_str::<Vec<Value>>(&raw).unwrap_or_default()
}

fn save_history_file(path: Option<&Path>, history: &[Value]) {
    if let Some(p) = path
        && let Ok(bytes) = serde_json::to_vec(history)
    {
        let _ = atomic_write(p, &bytes);
    }
}

fn play_offline_preset_via_socket(sock: &Path, prompt: &str, studio_state: &Value) -> Result<Value, String> {
    let prev_title = studio_state.get("title").and_then(Value::as_str).unwrap_or("");
    let playing = studio_state.get("playbackState").and_then(Value::as_str) == Some("playing");
    let prev_bpm = studio_state
        .get("bpm")
        .and_then(Value::as_u64)
        .and_then(|b| u16::try_from(b).ok())
        .or_else(|| studio_state.get("activeCode").and_then(Value::as_str).and_then(extract_bpm));
    let exclude = if playing && !prev_title.is_empty() { Some(prev_title) } else { None };
    let matched = match_offline_preset(prompt, exclude);
    let transition = if !playing {
        "cut"
    } else if prev_bpm.is_some_and(|b| b.abs_diff(matched.bpm) <= 4) {
        "blend"
    } else {
        "handoff"
    };
    let req = json!({
        "cmd": "play",
        "code": matched.code,
        "title": matched.title,
        "transition": transition,
    });
    let res = send_request(sock, &req, Some(play_timeout(transition, None)))?;
    let reply = format!("No local model or coding agent — playing preset \"{}\" ({} BPM).", matched.title, matched.bpm);
    Ok(json!({
        "backend": "preset",
        "model": "Offline · presets",
        "preset": { "id": matched.id, "title": matched.title, "bpm": matched.bpm },
        "reply": reply,
        "state": res.get("state").cloned().unwrap_or(Value::Null),
    }))
}

#[allow(clippy::too_many_arguments)]
fn run_dj_with(
    sock: &Path,
    locator: &ModelLocator,
    fallback_agent: Option<DefaultOmarchyAgent>,
    backend: DjBackend,
    once: bool,
    stream_json: bool,
    session_id: Option<&str>,
    history_file: Option<&Path>,
    prompt: &str,
    control: &Arc<SessionControl>,
) -> Result<Value, String> {
    let mut studio_state = send_request(sock, &json!({ "cmd": "state" }), Some(DEFAULT_TIMEOUT))?;
    if once {
        studio_state["autoEvolve"] = json!(false);
    }

    let mut history = load_history_file(history_file);
    let executor = SocketToolExecutor { sock: sock.to_path_buf(), once };

    let try_cloud_reason: Option<String> = if backend == DjBackend::Cloud {
        Some("No coding agent available for cloud DJ mode.".to_string())
    } else {
        let mut unavailable: Option<String> = None;
        let mut finished: Option<(String, String, Vec<Value>)> = None;
        let mut failed: Option<String> = None;
        let mut aborted = false;

        run_turn(locator, history.clone(), prompt, &executor, control, &mut |ev| {
            if stream_json {
                emit_agent_stream_event(&ev);
            }
            match ev {
                AgentEvent::ModelUnavailable(reason) => unavailable = Some(reason),
                AgentEvent::HistoryUpdate(updated) => {
                    history = updated;
                    save_history_file(history_file, &history);
                }
                AgentEvent::Done { reply, model, history: final_hist } => {
                    finished = Some((reply, model, final_hist));
                }
                AgentEvent::Aborted => aborted = true,
                AgentEvent::Error(err) => failed = Some(err),
                _ => {}
            }
        });

        if let Some((reply, model, final_hist)) = finished {
            save_history_file(history_file, &final_hist);
            let out = json!({
                "backend": "local",
                "model": model,
                "reply": reply,
            });
            if stream_json {
                emit_stream_json(&json!({
                    "type": "done",
                    "backend": "local",
                    "model": out["model"],
                    "reply": out["reply"],
                }));
            }
            return Ok(out);
        }
        if aborted || control.is_aborted() {
            return Err("aborted".to_string());
        }
        if let Some(err) = failed {
            return Err(err);
        }
        match unavailable {
            Some(reason) if backend == DjBackend::Local => {
                let fallback = play_offline_preset_via_socket(sock, prompt, &studio_state)?;
                if stream_json {
                    emit_stream_json(&json!({
                        "type": "done",
                        "backend": "preset",
                        "model": fallback["model"],
                        "reply": fallback["reply"],
                        "reason": reason,
                    }));
                }
                return Ok(fallback);
            }
            other => other,
        }
    };

    if try_cloud_reason.is_some() {
        if control.is_aborted() {
            return Err("aborted".to_string());
        }
        if let Some(agent) = fallback_agent {
            let display = agent.display_name().to_string();
            let algorave_bin = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("algorave"));
            match run_omarchy_agent_turn(
                &agent,
                prompt,
                &studio_state,
                &algorave_bin,
                sock,
                session_id,
                control,
                &mut |ev| {
                    if stream_json {
                        emit_agent_stream_event(&ev);
                    }
                },
            ) {
                Ok(res) => {
                    let mut out = json!({
                        "backend": "cloud",
                        "model": display,
                        "reply": res.reply,
                    });
                    if let Some(sid) = res.session_id {
                        out["sessionId"] = json!(sid);
                    }
                    if stream_json {
                        let mut done = json!({
                            "type": "done",
                            "backend": "cloud",
                            "model": out["model"],
                            "reply": out["reply"],
                        });
                        if let Some(sid) = out.get("sessionId") {
                            done["sessionId"] = sid.clone();
                        }
                        emit_stream_json(&done);
                    }
                    return Ok(out);
                }
                Err(err) if err == "aborted" || control.is_aborted() => {
                    if stream_json {
                        emit_stream_json(&json!({ "type": "aborted" }));
                    }
                    return Err("aborted".to_string());
                }
                Err(err) => {
                    if stream_json {
                        emit_stream_json(&json!({ "type": "error", "error": err }));
                    }
                    return Err(err);
                }
            }
        }

        let fallback = play_offline_preset_via_socket(sock, prompt, &studio_state)?;
        if stream_json {
            emit_stream_json(&json!({
                "type": "done",
                "backend": "preset",
                "model": fallback["model"],
                "reply": fallback["reply"],
            }));
        }
        return Ok(fallback);
    }

    Err("AI DJ turn ended without a result.".to_string())
}

fn run_dj(args: &[String]) -> i32 {
    if has_help_flag(args) {
        println!("{}", subcommand_help("dj").unwrap());
        return 0;
    }
    let parsed = match parse_dj_args(args) {
        Ok(p) => p,
        Err(e) => return fail(e),
    };
    let prompt = match read_prompt_arg(parsed.prompt_arg.as_deref()) {
        Ok(p) => p,
        Err(e) => return fail(e),
    };

    let backend = parsed.backend.unwrap_or_else(|| Store::open_default().load_prefs().dj_backend);
    let sock = socket_path();
    let locator = ModelLocator::from_env();
    let fallback_agent = discover_default_omarchy_agent();
    let control = SessionControl::new();

    DJ_SIGNAL_ABORT.store(false, Ordering::Release);
    // SAFETY: `on_dj_signal` only performs an async-signal-safe atomic store.
    unsafe {
        libc::signal(libc::SIGTERM, on_dj_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGINT, on_dj_signal as *const () as libc::sighandler_t);
    }
    let watch_done = Arc::new(AtomicBool::new(false));
    let watch_done_bg = Arc::clone(&watch_done);
    let watch_ctrl = Arc::clone(&control);
    let watcher = std::thread::spawn(move || {
        while !watch_done_bg.load(Ordering::Acquire) {
            if DJ_SIGNAL_ABORT.load(Ordering::Acquire) {
                watch_ctrl.abort();
                break;
            }
            std::thread::sleep(Duration::from_millis(40));
        }
    });

    let res = run_dj_with(
        &sock,
        &locator,
        fallback_agent,
        backend,
        parsed.once,
        parsed.stream_json,
        parsed.session_id.as_deref(),
        parsed.history_file.as_deref(),
        &prompt,
        &control,
    );

    watch_done.store(true, Ordering::Release);
    let _ = watcher.join();

    match res {
        Ok(val) => {
            if parsed.stream_json {
                0
            } else {
                print_json(&val)
            }
        }
        Err(e) => {
            if parsed.stream_json && e != "aborted" {
                emit_stream_json(&json!({ "type": "error", "error": e }));
            }
            fail(e)
        }
    }
}

// ── Agent Skill Installer (exact Lastbook convention) ────────────────────────

fn home_dir() -> io::Result<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::other("HOME is not set"))
}

fn declined_path(home: &Path) -> PathBuf {
    let cfg = if cfg!(test) { None } else { std::env::var_os("XDG_CONFIG_HOME").filter(|c| !c.is_empty()) };
    cfg.map(PathBuf::from).unwrap_or_else(|| home.join(".config")).join("algorave/skill-declined")
}

fn skill_links(home: &Path) -> [PathBuf; 2] {
    let codex = if cfg!(test) { None } else { std::env::var_os("CODEX_HOME").filter(|c| !c.is_empty()) };
    let codex_dir = codex.map(PathBuf::from).unwrap_or_else(|| home.join(".codex"));
    [codex_dir.join("skills/algorave"), home.join(".claude/skills/algorave")]
}

fn is_real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
}

fn is_regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
}

fn ensure_regular_or_missing(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(m) if !m.is_file() => Err(io::Error::other(format!("{} exists and is not a regular file", path.display()))),
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn install_skill_in(home: &Path) -> io::Result<Value> {
    let shared = home.join(".agents/skills/algorave");
    match fs::symlink_metadata(&shared) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => fs::create_dir_all(&shared)?,
        Err(e) => return Err(e),
        Ok(m) if !m.is_dir() => {
            return Err(io::Error::other(format!(
                "{} exists and is not a directory; move it away first",
                shared.display()
            )));
        }
        Ok(_) => {
            if !is_regular_file(&shared.join(SKILL_MARKER)) && fs::read_dir(&shared)?.next().is_some() {
                return Err(io::Error::other(format!(
                    "{} already exists and is not managed by Algorave; move it away first",
                    shared.display()
                )));
            }
        }
    }
    let skill_path = shared.join("SKILL.md");
    let marker_path = shared.join(SKILL_MARKER);
    ensure_regular_or_missing(&skill_path)?;
    ensure_regular_or_missing(&marker_path)?;
    atomic_write(&skill_path, SKILL_MD.as_bytes()).map_err(io::Error::other)?;
    atomic_write(&marker_path, b"").map_err(io::Error::other)?;

    let mut links = Vec::new();
    for entry in skill_links(home) {
        if entry.symlink_metadata().is_err()
            && let Some(parent) = entry.parent()
        {
            fs::create_dir_all(parent)?;
            symlink(&shared, &entry)?;
            links.push(entry);
        }
    }
    let _ = fs::remove_file(declined_path(home));
    Ok(json!({ "installed": skill_path, "links": links }))
}

fn uninstall_skill_in(home: &Path) -> io::Result<Value> {
    let shared = home.join(".agents/skills/algorave");
    let mut removed = Vec::new();
    if is_real_dir(&shared) && is_regular_file(&shared.join(SKILL_MARKER)) {
        for entry in skill_links(home) {
            if fs::read_link(&entry).is_ok_and(|to| to == shared) {
                fs::remove_file(&entry)?;
                removed.push(entry);
            }
        }
        if is_regular_file(&shared.join("SKILL.md")) {
            fs::remove_file(shared.join("SKILL.md"))?;
        }
        fs::remove_file(shared.join(SKILL_MARKER))?;
        let _ = fs::remove_dir(&shared);
        removed.push(shared);
    }
    let mark = declined_path(home);
    if let Some(parent) = mark.parent() {
        fs::create_dir_all(parent)?;
    }
    atomic_write(&mark, b"").map_err(io::Error::other)?;
    Ok(json!({ "removed": removed }))
}

fn run_skill(args: &[String]) -> i32 {
    if has_help_flag(args) {
        println!("{}", subcommand_help("skill").unwrap());
        return 0;
    }
    let run = |what: &str, f: fn(&Path) -> io::Result<Value>| match home_dir().and_then(|h| f(&h)) {
        Ok(v) => print_json(&v),
        Err(e) => fail(format!("could not {what} the skill: {e}. Try: algorave skill")),
    };
    match args {
        [] => {
            print!("{SKILL_MD}");
            0
        }
        [a] if a == "install" => run("install", install_skill_in),
        [a] if a == "uninstall" => run("remove", uninstall_skill_in),
        _ => fail("unknown skill subcommand. Nothing was changed. Try: algorave skill install"),
    }
}

/// Refreshes an already-installed Algorave skill if managed by Algorave; never installs unsolicited.
pub fn ensure_skill() {
    if let Ok(home) = home_dir() {
        ensure_skill_in(&home);
    }
}

fn ensure_skill_in(home: &Path) {
    if declined_path(home).exists() {
        return;
    }
    let shared = home.join(".agents/skills/algorave");
    let skill = shared.join("SKILL.md");
    if is_real_dir(&shared)
        && is_regular_file(&shared.join(SKILL_MARKER))
        && is_regular_file(&skill)
        && fs::read(&skill).is_ok_and(|now| now != SKILL_MD.as_bytes())
    {
        let _ = atomic_write(&skill, SKILL_MD.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::private_file::TempDir;

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_window_help_version_and_commands() {
        assert_eq!(parse_start(&[]), Start::Window);
        assert_eq!(parse_start(&args(&["open"])), Start::Window);
        assert_eq!(parse_start(&args(&["--help"])), Start::Help);
        assert_eq!(parse_start(&args(&["--version"])), Start::Version);
        assert_eq!(parse_start(&args(&["help", "play"])), Start::Command(args(&["help", "play"])));
        assert_eq!(parse_start(&args(&["open", "--help"])), Start::Command(args(&["open", "--help"])));
        assert_eq!(parse_start(&args(&["state"])), Start::Command(args(&["state"])));
        assert_eq!(parse_start(&args(&["skill", "install"])), Start::Command(args(&["skill", "install"])));
    }

    #[test]
    fn format_cli_error_preserves_multiline_validation_details_on_one_line() {
        let multi = "Pattern rejected — fix these and call play again:\n- Unknown sound names: \"sawtoth\" (did you mean \"sawtooth\"?)\n- Pattern is empty.";
        let formatted = format_cli_error(multi);
        assert!(!formatted.contains('\n'));
        assert!(formatted.contains("sawtoth"));
        assert!(formatted.contains("sawtooth"));
        assert!(formatted.contains("Pattern is empty."));
        assert_eq!(
            formatted,
            "Pattern rejected — fix these and call play again: - Unknown sound names: \"sawtoth\" (did you mean \"sawtooth\"?); - Pattern is empty."
        );
        assert_eq!(format_cli_error("   \n\t "), "error");
    }

    #[test]
    fn self_healing_unknown_commands_and_subcommand_help_work() {
        assert!(unknown_command_message("list").contains("Try: algorave presets"));
        assert!(unknown_command_message("show").contains("Try: algorave state"));
        assert!(unknown_command_message("pause").contains("Try: algorave stop"));
        assert!(unknown_command_message("wait").contains("Try: algorave sleep --bars 16"));
        assert!(unknown_command_message("check").contains("Try: algorave validate"));
        assert!(unknown_command_message("genres").contains("Try: algorave guide genres"));
        assert!(unknown_command_message("bogus").contains("Try: algorave --help"));

        for cmd in ["open", "status", "state", "stop", "validate", "play", "sleep", "dj", "guide", "presets", "skill"] {
            let h = subcommand_help(cmd).expect("subcommand help missing");
            assert!(h.contains("Usage:"), "{cmd} help should start with Usage");
            assert!(!h.contains('\x1b'), "{cmd} help must contain no ANSI");
        }
        assert!(unknown_command_message("compose").contains("Try: algorave dj"));
        assert_eq!(run_open(&args(&["--help"])), 0);
        assert_eq!(run_open(&args(&["extra"])), 1);
    }

    #[test]
    fn resolves_macos_app_bundle_and_fallbacks_deterministically() {
        let dir = TempDir::new().unwrap();
        let apps = dir.path().join("Applications");
        let home = dir.path().join("home");
        fs::create_dir_all(&apps).unwrap();
        fs::create_dir_all(&home).unwrap();

        // Fallback to LaunchServices app name when no bundle exists.
        assert_eq!(
            resolve_macos_app_target(None, Some(Path::new("/usr/local/bin/algorave")), Some(&home), &apps),
            MacAppTarget::AppName("Algorave".to_string())
        );

        // User ~/Applications/Algorave.app discovered next.
        let user_app = home.join("Applications/Algorave.app");
        fs::create_dir_all(&user_app).unwrap();
        assert_eq!(
            resolve_macos_app_target(None, Some(Path::new("/usr/local/bin/algorave")), Some(&home), &apps),
            MacAppTarget::Bundle(user_app.clone())
        );

        // System /Applications/Algorave.app beats ~/Applications.
        let sys_app = apps.join("Algorave.app");
        fs::create_dir_all(&sys_app).unwrap();
        assert_eq!(
            resolve_macos_app_target(None, Some(Path::new("/usr/local/bin/algorave")), Some(&home), &apps),
            MacAppTarget::Bundle(sys_app)
        );

        // Enclosing .app bundle of Helpers/algorave wins over /Applications.
        let custom_app = dir.path().join("Custom/Algorave.app");
        let helper_exe = custom_app.join("Contents/Helpers/algorave");
        fs::create_dir_all(helper_exe.parent().unwrap()).unwrap();
        assert_eq!(
            resolve_macos_app_target(None, Some(&helper_exe), Some(&home), &apps),
            MacAppTarget::Bundle(custom_app)
        );

        // Explicit ALGORAVE_APP override wins over everything.
        assert_eq!(
            resolve_macos_app_target(Some("/opt/Algorave.app"), Some(&helper_exe), Some(&home), &apps),
            MacAppTarget::Bundle(PathBuf::from("/opt/Algorave.app"))
        );
        assert_eq!(
            resolve_macos_app_target(Some("Algorave Beta"), Some(&helper_exe), Some(&home), &apps),
            MacAppTarget::AppName("Algorave Beta".to_string())
        );
    }

    #[test]
    fn dj_args_parser_and_offline_socket_fallback_work_end_to_end() {
        use crate::control::ControlServer;
        use std::sync::Mutex;

        let parsed = parse_dj_args(&args(&["--backend", "local", "--once", "--stream-json", "acid rave"])).unwrap();
        assert_eq!(parsed.backend, Some(DjBackend::Local));
        assert!(parsed.once);
        assert!(parsed.stream_json);
        assert_eq!(parsed.prompt_arg.as_deref(), Some("acid rave"));

        let bad = parse_dj_args(&args(&["--backend", "mars", "acid"])).unwrap_err();
        assert!(bad.contains("Try: algorave dj"));

        // `--` stops flag parsing so hyphen-prefixed prompts like "-5 BPM, darker bass" work.
        let dash_prompt = parse_dj_args(&args(&["--once", "--", "-5 BPM, darker bass"])).unwrap();
        assert!(dash_prompt.once);
        assert_eq!(dash_prompt.prompt_arg.as_deref(), Some("-5 BPM, darker bass"));

        // Offline preset fallback plays the matching preset over the control socket.
        let dir = TempDir::new().unwrap();
        let sock = dir.path().join("control.sock");
        let played_title = Arc::new(Mutex::new(String::new()));
        let played_ref = Arc::clone(&played_title);
        let _srv = ControlServer::start(
            sock.clone(),
            Arc::new(move |req| match req.get("cmd").and_then(Value::as_str) {
                Some("state") => Ok(json!({
                    "playbackState": "stopped",
                    "title": "",
                    "bpm": 120,
                    "activeCode": "",
                    "autoEvolve": true,
                })),
                Some("play") => {
                    let title = req.get("title").and_then(Value::as_str).unwrap_or("").to_string();
                    *played_ref.lock().unwrap() = title.clone();
                    Ok(json!({
                        "message": format!("Playing \"{title}\"."),
                        "state": { "playbackState": "playing", "title": title }
                    }))
                }
                _ => Err("unexpected".to_string()),
            }),
        )
        .unwrap();

        let loc = ModelLocator::for_test(dir.path().to_path_buf(), "/bin/true".to_string());
        let ctrl = SessionControl::with_sleep_scale(0.01);
        let out =
            run_dj_with(&sock, &loc, None, DjBackend::Auto, true, false, None, None, "squelching 303 acid", &ctrl)
                .unwrap();
        assert_eq!(out["backend"], json!("preset"));
        assert_eq!(out["preset"]["id"], json!("acid-basement"));
        assert_eq!(*played_title.lock().unwrap(), "Acid 303 Basement");
    }

    #[test]
    fn presets_output_is_compact_by_default_and_supports_filter_limit_empty_state() {
        let default_val = build_presets_response(&[]).unwrap();
        let default_json = serde_json::to_string(&default_val).unwrap();
        let full_val = build_presets_response(&args(&["--with-code"])).unwrap();
        let full_json = serde_json::to_string(&full_val).unwrap();
        assert!(default_val["patterns"].as_array().unwrap().len() >= 12);
        assert!(default_val["patterns"][0].get("code").is_none());
        assert!(full_val["patterns"][0].get("code").is_some());
        assert!(default_json.len() * 2 < full_json.len(), "default presets should omit code blobs to stay compact");
        assert!(!default_json.contains('\x1b'));

        let limited = build_presets_response(&args(&["--limit", "3"])).unwrap();
        assert_eq!(limited["patterns"].as_array().unwrap().len(), 3);
        assert_eq!(limited["shown"], json!(3));
        assert_eq!(limited["truncated"], json!(true));
        assert!(limited["hint"].as_str().unwrap().contains("Showing 3 of"));

        let filtered = build_presets_response(&args(&["--q", "acid", "--with-code"])).unwrap();
        assert!(!filtered["patterns"].as_array().unwrap().is_empty());
        assert!(filtered["patterns"][0]["code"].as_str().unwrap().contains(".cpm("));

        let empty = build_presets_response(&args(&["--q", "zzznomatch999"])).unwrap();
        assert_eq!(empty["patterns"].as_array().unwrap().len(), 0);
        assert_eq!(empty["shown"], json!(0));
        assert!(empty["hint"].as_str().unwrap().contains("No matches (0)"));
        assert!(empty["hint"].as_str().unwrap().contains("Try: algorave presets"));

        let bad_lim = build_presets_response(&args(&["--limit", "0"])).unwrap_err();
        assert!(bad_lim.contains("Try: algorave presets"));
        let bad_flag = build_presets_response(&args(&["--bogus"])).unwrap_err();
        assert!(bad_flag.contains("Try: algorave presets"));
        let legacy_query = build_presets_response(&args(&["--query", "acid"])).unwrap_err();
        assert!(legacy_query.contains("Try: algorave presets --q techno"));
        let legacy_full = build_presets_response(&args(&["--full"])).unwrap_err();
        assert!(legacy_full.contains("Try: algorave presets --with-code"));
        assert!(!default_val["hint"].as_str().unwrap().contains("guide presets"));
    }

    #[test]
    fn play_sleep_and_guide_errors_are_self_healing_with_try_hints() {
        let bpm_err = parse_play_args(&args(&["--bpm", "130"])).unwrap_err();
        assert!(bpm_err.contains(".cpm("));
        assert!(bpm_err.contains("Nothing was played"));
        assert!(bpm_err.contains("Try: algorave play"));

        let dry_err = parse_play_args(&args(&["--dry-run"])).unwrap_err();
        assert!(dry_err.contains("Nothing was played"));
        assert!(dry_err.contains("Try: algorave validate"));

        let trans_err = parse_play_args(&args(&["--transition", "fade"])).unwrap_err();
        assert!(trans_err.contains("Nothing was played"));
        assert!(trans_err.contains("Try: algorave play --transition blend"));

        let cyc_err = parse_play_args(&args(&["--cycles", "0"])).unwrap_err();
        assert!(cyc_err.contains("Nothing was played"));
        assert!(cyc_err.contains("Try: algorave play --cycles 4"));

        let sleep_err = parse_sleep_args(&args(&["--bars", "0"])).unwrap_err();
        assert!(sleep_err.contains("Try: algorave sleep --bars 16"));

        let sleep_flag = parse_sleep_args(&args(&["--duration", "10"])).unwrap_err();
        assert!(sleep_flag.contains("Try: algorave sleep --bars 16"));

        let guide_list = resolve_guide_args(&[]).unwrap();
        assert!(!guide_list.contains("presets"));

        let guide_presets = resolve_guide_args(&args(&["presets"])).unwrap_err();
        assert!(guide_presets.contains("Try: algorave presets --with-code"));

        let guide_vocab = resolve_guide_args(&args(&["vocab"])).unwrap_err();
        assert!(guide_vocab.contains("Try: algorave guide vocabulary"));

        let guide_trans = resolve_guide_args(&args(&["trans"])).unwrap_err();
        assert!(guide_trans.contains("Try: algorave guide transitions"));
    }

    #[test]
    fn bundled_skill_has_quick_reference_and_canonical_commands() {
        assert!(SKILL_MD.contains("## Quick Reference"));
        for cmd in [
            "algorave status",
            "algorave state",
            "algorave guide",
            "algorave presets",
            "algorave validate",
            "algorave play",
            "algorave sleep",
            "algorave dj",
            "algorave stop",
            "algorave open",
        ] {
            assert!(SKILL_MD.contains(cmd), "SKILL.md missing {cmd}");
        }
    }

    #[test]
    fn skill_install_refresh_and_uninstall_preserve_third_party_skills() {
        let dir = TempDir::new().unwrap();
        let home = dir.path();

        // Unsolicited ensure_skill does not install.
        ensure_skill_in(home);
        assert!(!home.join(".agents/skills/algorave/SKILL.md").exists());

        // Explicit install writes SKILL.md, marker, and links.
        let res = install_skill_in(home).unwrap();
        assert!(res["installed"].as_str().unwrap().ends_with("SKILL.md"));
        assert!(home.join(".agents/skills/algorave/SKILL.md").is_file());
        assert!(home.join(".agents/skills/algorave/.managed-by-algorave").is_file());
        assert!(home.join(".codex/skills/algorave").symlink_metadata().is_ok());
        assert!(home.join(".claude/skills/algorave").symlink_metadata().is_ok());

        // Stale content refreshes automatically via ensure_skill_in.
        fs::write(home.join(".agents/skills/algorave/SKILL.md"), "old").unwrap();
        ensure_skill_in(home);
        assert_eq!(fs::read_to_string(home.join(".agents/skills/algorave/SKILL.md")).unwrap(), SKILL_MD);

        // Uninstall removes everything and writes declined marker.
        let _ = uninstall_skill_in(home).unwrap();
        assert!(!home.join(".agents/skills/algorave/SKILL.md").exists());
        assert!(declined_path(home).exists());

        // Foreign skill without marker is refused rather than overwritten.
        let shared = home.join(".agents/skills/algorave");
        fs::create_dir_all(&shared).unwrap();
        fs::write(shared.join("SKILL.md"), "user custom").unwrap();
        assert!(install_skill_in(home).is_err());

        // Symlinked skill directory is never followed on install, refresh, or uninstall.
        let sym_home = TempDir::new().unwrap();
        let outside = sym_home.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("SKILL.md"), "outside").unwrap();
        fs::write(outside.join(SKILL_MARKER), "").unwrap();
        let link = sym_home.path().join(".agents/skills/algorave");
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        symlink(&outside, &link).unwrap();
        ensure_skill_in(sym_home.path());
        assert_eq!(fs::read_to_string(outside.join("SKILL.md")).unwrap(), "outside");
        assert!(install_skill_in(sym_home.path()).is_err());
        let _ = uninstall_skill_in(sym_home.path()).unwrap();
        assert_eq!(fs::read_to_string(outside.join("SKILL.md")).unwrap(), "outside");
    }
}
