//! Command-line interface & agent skill installer for Algorave (matching Lastbook's CLI pattern).
//!
//! Commands run before GTK starts: JSON on stdout (Markdown for `guide` and `skill`), 1-line error
//! on stderr, exit `0` on success and `1` on failure. Only `algorave` / `algorave open` launches the window.

use crate::control::{DEFAULT_TIMEOUT, is_running, play_timeout, send_request, socket_path};
use crate::model::ModelLocator;
use crate::omarchy_agent::discover_default_omarchy_agent;
use crate::presets::{catalog, format_presets_for_agent};
use crate::private_file::atomic_write;
use crate::skills::{SKILLS, find_skill, topic_list};
use crate::store::Store;
use serde_json::{Value, json};
use std::fs;
use std::io::{self, IsTerminal, Read};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const HELP: &str = "algorave — native Omarchy live-coding Strudel studio & time-aware DJ (JSON CLI)

Commands:
  open                                                    open the studio window (same as `algorave` alone)
  status                                                  studio window state and local model availability
  state                                                   live pattern, title, BPM, local clock, elapsed time, bars, setLog
  play [--title NAME] [--transition blend|handoff|cut] [--cycles N] [CODE | -]
                                                          validate and play/crossfade Strudel code in the running studio
  sleep [--bars N | --seconds S] [--note TEXT]            wait in real time with studio countdown; wakes on steer/skip
  validate [CODE | -]                                     validate Strudel code against the live sound registry (dry-run)
  stop                                                    silence playback
  guide [genres|vocabulary|composition|transitions|presets]
                                                          print built-in Strudel & Algorave craft guides (works offline)
  presets [--q QUERY] [--limit N] [--with-code]           list curated vibes and verified presets as JSON (works offline)
  skill [install|uninstall]                               print the agent SKILL.md, or install/remove ~/.agents/skills/algorave

Run `algorave <command> --help` for flags and examples.
With no command (or `open`), algorave opens its native GTK 4 window.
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
        other => fail(unknown_command_message(other)),
    }
}

fn has_help_flag(args: &[String]) -> bool {
    args.iter().any(|a| a == "-h" || a == "--help")
}

pub fn subcommand_help(cmd: &str) -> Option<&'static str> {
    match cmd {
        "open" => Some("Usage: algorave open\nLaunch the native GTK 4 Algorave studio window (takes no arguments)."),
        "status" => Some(
            "Usage: algorave status\nReturn JSON with running studio state, socket path, local model, and default Omarchy agent.",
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
        "guide" => Some(
            "Usage: algorave guide [genres|vocabulary|composition|transitions|presets]\nPrint built-in Strudel craft guides offline (no arguments lists all topics).\nExample: algorave guide genres",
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
        "check" | "lint" | "test" | "dry-run" => {
            format!("unknown command {cmd:?}. Try: algorave validate 'stack(s(\"bd*4\")).cpm(128/4)'")
        }
        "docs" | "doc" | "topics" | "genres" | "vocabulary" | "vocab" | "composition" | "transitions" => {
            format!("unknown command {cmd:?}. Try: algorave guide genres")
        }
        _ => format!(
            "unknown command {cmd:?}. Valid: open, status, state, play, sleep, validate, stop, guide, presets, skill. Try: algorave --help"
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

fn run_open(args: &[String]) -> i32 {
    if has_help_flag(args) {
        println!("{}", subcommand_help("open").unwrap());
        return 0;
    }
    fail("open takes no arguments. Try: algorave open")
}

fn suggest_guide_topic(input: &str) -> &'static str {
    let lo = input.trim().to_ascii_lowercase();
    if lo.starts_with("voc") || lo.contains("sound") || lo.contains("sample") || lo.contains("drum") {
        "vocabulary"
    } else if lo.starts_with("comp") || lo.contains("mix") {
        "composition"
    } else if lo.starts_with("tran") || lo.contains("fade") || lo.contains("arc") {
        "transitions"
    } else if lo.starts_with("pre") || lo.contains("example") {
        "presets"
    } else {
        "genres"
    }
}

fn resolve_guide_args(args: &[String]) -> Result<String, String> {
    match args {
        [] => Ok(format!(
            "# Built-In Algorave Guides\n\n{}\n- `presets`: Full Strudel code of built-in verified presets.\n\nRun `algorave guide <topic>` to read one.\n",
            topic_list()
        )),
        [topic] if topic.eq_ignore_ascii_case("presets") => Ok(format_presets_for_agent()),
        [topic] => match find_skill(topic) {
            Some(skill) => Ok(skill.body.to_string()),
            None => {
                let names: Vec<&str> = SKILLS.iter().map(|s| s.topic).chain(std::iter::once("presets")).collect();
                let suggestion = suggest_guide_topic(topic);
                Err(format!(
                    "unknown guide {topic:?} (available: {}). Try: algorave guide {suggestion}",
                    names.join(", ")
                ))
            }
        },
        _ => {
            Err("usage: algorave guide [genres|vocabulary|composition|transitions|presets]. Try: algorave guide genres"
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
            "--q" | "--query" => {
                let Some(val) = args.get(i + 1) else {
                    return Err("--q requires a search term. Try: algorave presets --q techno".to_string());
                };
                query = Some(val.trim().to_ascii_lowercase());
                i += 2;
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
            "--with-code" | "--full" => {
                with_code = true;
                i += 1;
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
        "Pass --with-code or run `algorave guide presets` for full Strudel code.".to_string()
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
        "socket": sock.display().to_string(),
        "djBackend": prefs.dj_backend.as_str(),
        "localModel": model,
        "defaultOmarchyAgent": default_agent,
    });
    if !running {
        payload["hint"] =
            json!("Studio window is not running. Try: nohup algorave >/dev/null 2>&1 & sleep 1 && algorave status");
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

        for cmd in ["open", "status", "state", "stop", "validate", "play", "sleep", "guide", "presets", "skill"] {
            let h = subcommand_help(cmd).expect("subcommand help missing");
            assert!(h.contains("Usage:"), "{cmd} help should start with Usage");
            assert!(!h.contains('\x1b'), "{cmd} help must contain no ANSI");
        }
        assert_eq!(run_open(&args(&["--help"])), 0);
        assert_eq!(run_open(&args(&["extra"])), 1);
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
