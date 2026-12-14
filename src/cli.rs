//! Command-line interface & agent skill installer for Algorave (matching Lastbook's CLI pattern).
//!
//! Commands run before GTK starts: JSON on stdout (Markdown for `guide` and `skill`), 1-line error
//! on stderr, exit `0` on success and `1` on failure. Only `algorave` / `algorave open` launches the window.

use crate::control::{is_running, send_request, socket_path};
use crate::model::ModelLocator;
use crate::omarchy_agent::discover_default_omarchy_agent;
use crate::presets::{catalog, format_presets_for_agent};
use crate::skills::{SKILLS, find_skill, topic_list};
use crate::store::atomic_write;
use serde_json::{Value, json};
use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

pub const HELP: &str = "algorave — native Omarchy live-coding Strudel studio & time-aware DJ (JSON CLI)

Commands:
  open                                                    open the studio window (same as `algorave` alone)
  status                                                  studio window state and local model availability
  state                                                   live pattern, title, BPM, local clock, elapsed time, bars, queue, setLog
  play [--title NAME] [--transition blend|handoff|cut] [--cycles N] [CODE | -]
                                                          validate and play/crossfade Strudel code in the running studio
  sleep [--bars N | --seconds S] [--note TEXT]            wait in real time with studio countdown; wakes on steer/skip
  queue [--mode replace|append] [--file PATH | -]         validate and queue JSON sections [{title, code, minutes}]
  validate [CODE | -]                                     validate Strudel code against the live sound registry
  stop                                                    silence playback and clear queue
  guide [genres|vocabulary|composition|transitions|presets]
                                                          print built-in Strudel & Algorave craft guides (works offline)
  presets                                                 list curated vibes and verified presets as JSON (works offline)
  skill [install|uninstall]                               print the agent SKILL.md, or install/remove ~/.agents/skills/algorave

With no command (or `open`), algorave opens its native GTK 4 window.
Exit codes: 0 on success, 1 on any error (1-line error on stderr).";

const SKILL_MD: &str = include_str!("../skills/algorave/SKILL.md");
const SKILL_MARKER: &str = ".managed-by-algorave";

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
        Some("-h" | "--help" | "help") => Start::Help,
        Some("-V" | "--version") => Start::Version,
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
        "skill" => run_skill(rest),
        "guide" => run_guide(rest),
        "presets" => run_presets(rest),
        "status" => run_status(rest),
        "state" => run_simple_rpc("state", rest),
        "stop" => run_simple_rpc("stop", rest),
        "validate" => run_validate(rest),
        "play" => run_play(rest),
        "sleep" => run_sleep(rest),
        "queue" => run_queue(rest),
        other => {
            eprintln!("algorave: unknown command {other:?} (see: algorave --help)");
            1
        }
    }
}

fn fail(msg: impl AsRef<str>) -> i32 {
    eprintln!("algorave: {}", msg.as_ref().lines().next().unwrap_or("error"));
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

fn run_guide(args: &[String]) -> i32 {
    match args {
        [] => {
            println!(
                "# Built-In Algorave Guides\n\n{}\n- `presets`: Full Strudel code of built-in verified presets.\n\nRun `algorave guide <topic>` to read one.",
                topic_list()
            );
            0
        }
        [topic] if topic.eq_ignore_ascii_case("presets") => {
            print!("{}", format_presets_for_agent());
            0
        }
        [topic] => match find_skill(topic) {
            Some(skill) => {
                print!("{}", skill.body);
                0
            }
            None => {
                let names: Vec<&str> = SKILLS.iter().map(|s| s.topic).chain(std::iter::once("presets")).collect();
                fail(format!("unknown guide {topic:?} (available: {})", names.join(", ")))
            }
        },
        _ => fail("usage: algorave guide [genres|vocabulary|composition|transitions|presets]"),
    }
}

fn run_presets(args: &[String]) -> i32 {
    if !args.is_empty() {
        return fail("usage: algorave presets");
    }
    let c = catalog();
    print_json(&json!({ "vibes": c.vibes, "patterns": c.patterns }))
}

fn run_status(args: &[String]) -> i32 {
    if !args.is_empty() {
        return fail("usage: algorave status");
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
    print_json(&json!({
        "running": running,
        "socket": sock.display().to_string(),
        "localModel": model,
        "defaultOmarchyAgent": default_agent,
    }))
}

fn run_simple_rpc(cmd: &str, args: &[String]) -> i32 {
    if !args.is_empty() {
        return fail(format!("usage: algorave {cmd}"));
    }
    let sock = socket_path();
    match send_request(&sock, &json!({ "cmd": cmd }), false) {
        Ok(res) => print_json(&res),
        Err(e) => fail(e),
    }
}

fn read_code_arg(arg: Option<&str>) -> Result<String, String> {
    match arg {
        Some("-") | None => {
            let mut buf = String::new();
            io::stdin().read_to_string(&mut buf).map_err(|e| format!("failed reading stdin: {e}"))?;
            let trimmed = buf.trim().to_string();
            if trimmed.is_empty() {
                Err("expected Strudel code argument or non-empty stdin".to_string())
            } else {
                Ok(trimmed)
            }
        }
        Some(code) => {
            let trimmed = code.trim();
            if trimmed.is_empty() { Err("Strudel code must not be empty".to_string()) } else { Ok(trimmed.to_string()) }
        }
    }
}

fn run_validate(args: &[String]) -> i32 {
    if args.len() > 1 {
        return fail("usage: algorave validate [CODE | -]");
    }
    let code = match read_code_arg(args.first().map(String::as_str)) {
        Ok(c) => c,
        Err(e) => return fail(e),
    };
    let sock = socket_path();
    match send_request(&sock, &json!({ "cmd": "validate", "code": code }), false) {
        Ok(res) => {
            let valid = res.get("valid").and_then(Value::as_bool).unwrap_or(false);
            let _ = print_json(&res);
            if valid { 0 } else { 1 }
        }
        Err(e) => fail(e),
    }
}

fn run_play(args: &[String]) -> i32 {
    let mut title: Option<String> = None;
    let mut transition = "blend".to_string();
    let mut cycles: Option<u32> = None;
    let mut code_arg: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--title" => {
                let Some(val) = args.get(i + 1) else {
                    return fail("--title requires a value");
                };
                title = Some(val.clone());
                i += 2;
            }
            "--transition" => {
                let Some(val) = args.get(i + 1) else {
                    return fail("--transition requires blend, handoff, or cut");
                };
                if !matches!(val.as_str(), "blend" | "handoff" | "cut") {
                    return fail(format!("invalid --transition {val:?} (expected blend, handoff, or cut)"));
                }
                transition = val.clone();
                i += 2;
            }
            "--cycles" => {
                let Some(val) = args.get(i + 1) else {
                    return fail("--cycles requires an integer (1..32)");
                };
                match val.parse::<u32>() {
                    Ok(n) if (1..=32).contains(&n) => cycles = Some(n),
                    _ => return fail("--cycles must be an integer from 1 to 32"),
                }
                i += 2;
            }
            "-" if code_arg.is_none() => {
                code_arg = Some("-".to_string());
                i += 1;
            }
            other if other.starts_with('-') => {
                return fail(format!("unknown flag {other:?} (see: algorave --help)"));
            }
            other if code_arg.is_none() => {
                code_arg = Some(other.to_string());
                i += 1;
            }
            other => {
                return fail(format!("unexpected argument {other:?} (see: algorave --help)"));
            }
        }
    }

    let code = match read_code_arg(code_arg.as_deref()) {
        Ok(c) => c,
        Err(e) => return fail(e),
    };
    let sock = socket_path();
    let mut req = json!({
        "cmd": "play",
        "code": code,
        "transition": transition,
    });
    if let Some(t) = title {
        req["title"] = json!(t);
    }
    if let Some(c) = cycles {
        req["cycles"] = json!(c);
    }
    match send_request(&sock, &req, false) {
        Ok(res) => print_json(&res),
        Err(e) => fail(e),
    }
}

fn run_sleep(args: &[String]) -> i32 {
    let mut bars: Option<u32> = None;
    let mut seconds: Option<f64> = None;
    let mut note: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--bars" => {
                let Some(val) = args.get(i + 1) else {
                    return fail("--bars requires an integer (2..64)");
                };
                match val.parse::<u32>() {
                    Ok(n) if (2..=64).contains(&n) => bars = Some(n),
                    _ => return fail("--bars must be an integer from 2 to 64"),
                }
                i += 2;
            }
            "--seconds" => {
                let Some(val) = args.get(i + 1) else {
                    return fail("--seconds requires a number (4..180)");
                };
                match val.parse::<f64>() {
                    Ok(n) if n.is_finite() && (4.0..=180.0).contains(&n) => seconds = Some(n),
                    _ => return fail("--seconds must be a number from 4 to 180"),
                }
                i += 2;
            }
            "--note" => {
                let Some(val) = args.get(i + 1) else {
                    return fail("--note requires text");
                };
                note = Some(val.clone());
                i += 2;
            }
            other => {
                return fail(format!(
                    "unknown flag {other:?} (usage: algorave sleep [--bars N | --seconds S] [--note TEXT])"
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
    let sock = socket_path();
    match send_request(&sock, &req, true) {
        Ok(res) => print_json(&res),
        Err(e) => fail(e),
    }
}

fn run_queue(args: &[String]) -> i32 {
    let mut mode = "replace".to_string();
    let mut file: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--mode" => {
                let Some(val) = args.get(i + 1) else {
                    return fail("--mode requires replace or append");
                };
                if !matches!(val.as_str(), "replace" | "append") {
                    return fail(format!("invalid --mode {val:?} (expected replace or append)"));
                }
                mode = val.clone();
                i += 2;
            }
            "--file" => {
                let Some(val) = args.get(i + 1) else {
                    return fail("--file requires a path");
                };
                file = Some(val.clone());
                i += 2;
            }
            "-" if file.is_none() => {
                file = Some("-".to_string());
                i += 1;
            }
            other => {
                return fail(format!(
                    "unknown argument {other:?} (usage: algorave queue [--mode replace|append] [--file PATH | -])"
                ));
            }
        }
    }

    let raw = match file.as_deref() {
        Some("-") | None => {
            let mut s = String::new();
            if let Err(e) = io::stdin().read_to_string(&mut s) {
                return fail(format!("failed reading stdin: {e}"));
            }
            s
        }
        Some(path) => match fs::read_to_string(path) {
            Ok(s) => s,
            Err(e) => return fail(format!("failed reading {path}: {e}")),
        },
    };

    let parsed: Value = match serde_json::from_str(raw.trim()) {
        Ok(v) => v,
        Err(e) => return fail(format!("invalid JSON sections: {e}")),
    };
    let sections = match parsed {
        Value::Array(arr) => Value::Array(arr),
        Value::Object(mut obj) => match obj.remove("sections") {
            Some(Value::Array(arr)) => Value::Array(arr),
            _ => return fail("queue JSON must be an array of {title, code, minutes?} or {\"sections\": [...]}"),
        },
        _ => return fail("queue JSON must be an array of {title, code, minutes?}"),
    };

    let sock = socket_path();
    match send_request(&sock, &json!({ "cmd": "queue", "mode": mode, "sections": sections }), false) {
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

fn install_skill_in(home: &Path) -> io::Result<Value> {
    let shared = home.join(".agents/skills/algorave");
    if shared.join("SKILL.md").exists() && !shared.join(SKILL_MARKER).is_file() {
        return Err(io::Error::other(format!(
            "{} already exists and is not managed by Algorave; move it away first",
            shared.display()
        )));
    }
    fs::create_dir_all(&shared)?;
    atomic_write(&shared.join("SKILL.md"), SKILL_MD.as_bytes()).map_err(io::Error::other)?;
    atomic_write(&shared.join(SKILL_MARKER), b"").map_err(io::Error::other)?;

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
    Ok(json!({ "installed": shared.join("SKILL.md"), "links": links }))
}

fn uninstall_skill_in(home: &Path) -> io::Result<Value> {
    let shared = home.join(".agents/skills/algorave");
    let mut removed = Vec::new();
    if shared.join(SKILL_MARKER).is_file() {
        for entry in skill_links(home) {
            if fs::read_link(&entry).is_ok_and(|to| to == shared) {
                fs::remove_file(&entry)?;
                removed.push(entry);
            }
        }
        match fs::remove_file(shared.join("SKILL.md")) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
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
    let run = |what: &str, f: fn(&Path) -> io::Result<Value>| match home_dir().and_then(|h| f(&h)) {
        Ok(v) => print_json(&v),
        Err(e) => fail(format!("could not {what} the skill: {e}")),
    };
    match args {
        [] => {
            print!("{SKILL_MD}");
            0
        }
        [a] if a == "install" => run("install", install_skill_in),
        [a] if a == "uninstall" => run("remove", uninstall_skill_in),
        _ => fail("usage: algorave skill [install|uninstall]"),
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
    if shared.join(SKILL_MARKER).is_file()
        && skill.is_file()
        && fs::read(&skill).is_ok_and(|now| now != SKILL_MD.as_bytes())
    {
        let _ = atomic_write(&skill, SKILL_MD.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_window_help_version_and_commands() {
        assert_eq!(parse_start(&[]), Start::Window);
        assert_eq!(parse_start(&args(&["open"])), Start::Window);
        assert_eq!(parse_start(&args(&["--help"])), Start::Help);
        assert_eq!(parse_start(&args(&["--version"])), Start::Version);
        assert_eq!(parse_start(&args(&["state"])), Start::Command(args(&["state"])));
        assert_eq!(parse_start(&args(&["skill", "install"])), Start::Command(args(&["skill", "install"])));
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
    }
}
