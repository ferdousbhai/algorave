//! Private owner-only Unix domain socket bridge between the running Algorave GTK window
//! and external `algorave` CLI commands (for scripts and coding agent harnesses).

use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(20);
// Strudel's scheduler clock stays at 0.5 cps (2 s/cycle); .cpm() scales pattern rate instead.
const SCHEDULER_SECS_PER_CYCLE: u64 = 2;
// Mirrors engine/src/transitions.ts defaults (DEFAULT_TRANSITION_CYCLES / HANDOFF_TRANSITION_CYCLES).
const DEFAULT_BLEND_CYCLES: u64 = 8;
const DEFAULT_HANDOFF_CYCLES: u64 = 6;
// Upper bound on lead cycles before startCycle = ceil(currentCycle + 0.25) plus scheduling jitter.
const TRANSITION_LEAD_CYCLES: u64 = 2;
// Mirrors engine/src/main.ts waitForCycle() safety margin (expectedMs * 2 + 8_000).
const ENGINE_DEADLINE_MARGIN_SECS: u64 = 8;

/// Computes the control socket read timeout for a `play` request.
/// Blocking crossfades (`blend` / `handoff`) scale with the requested cycle count to match
/// the engine's `waitForCycle()` deadline plus `DEFAULT_TIMEOUT` for validation and init overhead.
pub fn play_timeout(transition: &str, cycles: Option<u32>) -> Duration {
    if transition == "cut" {
        return DEFAULT_TIMEOUT;
    }
    let effective_cycles = match cycles {
        Some(c) => u64::from(c),
        None if transition == "handoff" => DEFAULT_HANDOFF_CYCLES,
        None => DEFAULT_BLEND_CYCLES,
    };
    let expected_secs =
        effective_cycles.saturating_add(TRANSITION_LEAD_CYCLES).saturating_mul(SCHEDULER_SECS_PER_CYCLE);
    let engine_deadline_secs =
        expected_secs.saturating_mul(2).saturating_add(ENGINE_DEADLINE_MARGIN_SECS).max(DEFAULT_TIMEOUT.as_secs());
    Duration::from_secs(engine_deadline_secs.saturating_add(DEFAULT_TIMEOUT.as_secs()))
}

/// Returns the private control socket path (`ALGORAVE_SOCKET`, else `$XDG_RUNTIME_DIR/algorave/control.sock`).
pub fn socket_path() -> PathBuf {
    if let Ok(explicit) = std::env::var("ALGORAVE_SOCKET")
        && !explicit.trim().is_empty()
    {
        return PathBuf::from(explicit);
    }
    if let Some(runtime) = crate::xdg::runtime_dir() {
        return runtime.join("algorave").join("control.sock");
    }
    let user = std::env::var("USER").unwrap_or_else(|_| "user".to_string());
    std::env::temp_dir().join(format!("algorave-{user}")).join("control.sock")
}

/// Checks whether a live Algorave studio window is currently accepting control commands.
pub fn is_running(path: &Path) -> bool {
    UnixStream::connect(path).is_ok()
}

/// Sends one JSON command to the running Algorave studio window and reads the JSON response.
/// Pass `None` for `read_timeout` on interruptible waits (`sleep`) whose lifetime is governed
/// by the studio (EOF is still returned immediately if the studio exits).
pub fn send_request(path: &Path, request: &Value, read_timeout: Option<Duration>) -> Result<Value, String> {
    let mut stream = UnixStream::connect(path).map_err(|_| {
        "studio window is not running (nothing played/changed). Try: nohup algorave >/dev/null 2>&1 & sleep 1 && algorave status".to_string()
    })?;
    let _ = stream.set_read_timeout(read_timeout);
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

    let mut line = serde_json::to_string(request).map_err(|e| format!("failed to encode request: {e}"))?;
    line.push('\n');
    stream.write_all(line.as_bytes()).map_err(|e| format!("failed writing to studio socket: {e}"))?;
    stream.flush().map_err(|e| format!("failed flushing studio socket: {e}"))?;

    let mut reader = BufReader::new(stream);
    let mut reply = String::new();
    let n = reader.read_line(&mut reply).map_err(|e| format!("failed reading studio reply: {e}"))?;
    if n == 0 {
        return Err("studio closed the control connection before replying".to_string());
    }
    let parsed: Value = serde_json::from_str(reply.trim()).map_err(|e| format!("invalid studio JSON reply: {e}"))?;
    if parsed.get("ok").and_then(Value::as_bool) == Some(true) {
        Ok(parsed.get("result").cloned().unwrap_or(Value::Null))
    } else {
        let err = parsed.get("error").and_then(Value::as_str).unwrap_or("studio request failed").to_string();
        Err(err)
    }
}

pub type RequestHandler = Arc<dyn Fn(Value) -> Result<Value, String> + Send + Sync>;

/// RAII listener bound by the running Algorave GTK window.
/// Uses blocking `accept()` (zero idle wakeups) woken cleanly by self-connect on `Drop`.
pub struct ControlServer {
    path: PathBuf,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl ControlServer {
    pub fn start(path: PathBuf, handler: RequestHandler) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create socket dir {}: {e}", parent.display()))?;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }

        // Remove stale socket left by an earlier crashed instance (only if nobody is listening).
        if path.exists() {
            if UnixStream::connect(&path).is_ok() {
                return Err(format!("another Algorave studio is already listening on {}", path.display()));
            }
            let _ = fs::remove_file(&path);
        }

        let listener = UnixListener::bind(&path).map_err(|e| format!("bind {}: {e}", path.display()))?;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));

        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = stop.clone();
        let thread = std::thread::Builder::new()
            .name("algorave-control".to_string())
            .spawn(move || {
                loop {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            if stop_flag.load(Ordering::Acquire) {
                                break;
                            }
                            let handler = handler.clone();
                            std::thread::spawn(move || handle_client(stream, handler));
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {
                            if stop_flag.load(Ordering::Acquire) {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
            })
            .map_err(|e| format!("spawn control accept thread: {e}"))?;

        Ok(Self { path, stop, thread: Some(thread) })
    }
}

impl Drop for ControlServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // Self-connect wakes the blocking accept() call immediately before unlinking the socket.
        let woke = UnixStream::connect(&self.path).is_ok();
        if let Some(handle) = self.thread.take()
            && (woke || handle.is_finished())
        {
            let _ = handle.join();
        }
        let _ = fs::remove_file(&self.path);
    }
}

fn handle_client(mut stream: UnixStream, handler: RequestHandler) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

    let mut line = String::new();
    let read_res = {
        let mut reader = BufReader::new(&stream);
        reader.read_line(&mut line)
    };
    let response = match read_res {
        Ok(0) => return,
        Ok(_) => match serde_json::from_str::<Value>(line.trim()) {
            Ok(req) => match handler(req) {
                Ok(result) => json!({ "ok": true, "result": result }),
                Err(error) => json!({ "ok": false, "error": error }),
            },
            Err(e) => json!({ "ok": false, "error": format!("invalid JSON request: {e}") }),
        },
        Err(e) => json!({ "ok": false, "error": format!("read error: {e}") }),
    };

    if let Ok(mut encoded) = serde_json::to_string(&response) {
        encoded.push('\n');
        let _ = stream.write_all(encoded.as_bytes());
        let _ = stream.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::private_file::TempDir;

    #[test]
    fn control_server_roundtrips_json_and_cleans_up_socket() {
        let dir = TempDir::new().unwrap();
        let sock = dir.path().join("control.sock");
        {
            let _srv = ControlServer::start(
                sock.clone(),
                Arc::new(|req| {
                    let cmd = req.get("cmd").and_then(Value::as_str).unwrap_or("");
                    if cmd == "ping" { Ok(json!({ "pong": true })) } else { Err("unknown cmd".to_string()) }
                }),
            )
            .unwrap();
            assert!(is_running(&sock));
            let ok = send_request(&sock, &json!({ "cmd": "ping" }), Some(DEFAULT_TIMEOUT)).unwrap();
            assert_eq!(ok["pong"], json!(true));
            let sleep_ok = send_request(&sock, &json!({ "cmd": "ping" }), None).unwrap();
            assert_eq!(sleep_ok["pong"], json!(true));
            let err = send_request(&sock, &json!({ "cmd": "nope" }), Some(DEFAULT_TIMEOUT)).unwrap_err();
            assert!(err.contains("unknown cmd"));
        }
        assert!(!sock.exists(), "socket should be removed when ControlServer drops");
    }

    #[test]
    fn control_server_blocking_accept_drops_instantly_via_self_connect() {
        let dir = TempDir::new().unwrap();
        let sock = dir.path().join("control.sock");
        let srv = ControlServer::start(sock.clone(), Arc::new(|_| Ok(json!({ "ok": true })))).unwrap();
        assert!(is_running(&sock));

        let start = std::time::Instant::now();
        drop(srv);
        let elapsed = start.elapsed();
        assert!(
            elapsed < Duration::from_millis(200),
            "blocking ControlServer drop should wake immediately via self-connect (took {elapsed:?})"
        );
        assert!(!sock.exists());

        // Even if the socket file was externally removed before drop, Drop does not deadlock.
        let sock2 = dir.path().join("removed.sock");
        let srv2 = ControlServer::start(sock2.clone(), Arc::new(|_| Ok(json!({})))).unwrap();
        fs::remove_file(&sock2).unwrap();
        let start2 = std::time::Instant::now();
        drop(srv2);
        assert!(start2.elapsed() < Duration::from_millis(200));
    }

    #[test]
    fn play_timeout_scales_with_crossfade_cycles_and_keeps_cut_fast() {
        assert_eq!(play_timeout("cut", None), DEFAULT_TIMEOUT);
        assert_eq!(play_timeout("cut", Some(64)), DEFAULT_TIMEOUT);

        let default_blend = play_timeout("blend", None);
        let default_handoff = play_timeout("handoff", None);
        assert!(default_blend > DEFAULT_TIMEOUT);
        assert!(default_handoff > DEFAULT_TIMEOUT);
        assert!(default_blend > default_handoff);

        // 16 cycles at 2 s/cycle takes ~34s; 64 cycles takes ~130s.
        let t16 = play_timeout("blend", Some(16));
        let t32 = play_timeout("blend", Some(32));
        let t64 = play_timeout("blend", Some(64));
        assert!(t16 >= Duration::from_secs(72));
        assert!(t32 > t16);
        assert!(t64 > t32);
        assert!(t64 >= Duration::from_secs(260));
    }
}
