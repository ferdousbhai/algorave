//! Private owner-only Unix domain socket bridge between the running Algorave GTK window
//! and external `algorave` CLI commands (for scripts and coding agent harnesses).

use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(20);
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const MAX_CONTROL_LINE_BYTES: usize = 4 * 1024 * 1024;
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

/// Returns the private control socket path:
/// 1. `ALGORAVE_SOCKET` if explicitly set and non-empty
/// 2. `$XDG_RUNTIME_DIR/algorave/control.sock` when `XDG_RUNTIME_DIR` is set to an absolute path
/// 3. `<temp_dir>/algorave-<uid>/control.sock` (`$TMPDIR` or macOS `_CS_DARWIN_USER_TEMP_DIR` / `/tmp`)
///
/// Matches Swift `AlgoraveCore.ControlSocket.defaultPath()` byte-for-byte so `Algorave.app`
/// and the `algorave` CLI agree in Finder, LaunchAgents, Terminal, and Ghost E2B.
pub fn socket_path() -> PathBuf {
    let explicit = std::env::var("ALGORAVE_SOCKET").ok();
    let runtime = crate::xdg::runtime_dir();
    let temp = platform_temp_dir();
    // SAFETY: `getuid` has no preconditions.
    let uid = unsafe { libc::getuid() };
    resolve_socket_path(explicit.as_deref(), runtime.as_deref(), &temp, uid)
}

pub fn resolve_socket_path(explicit: Option<&str>, runtime_dir: Option<&Path>, temp_dir: &Path, uid: u32) -> PathBuf {
    if let Some(raw) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return PathBuf::from(raw);
    }
    if let Some(runtime) = runtime_dir
        && runtime.is_absolute()
    {
        return runtime.join("algorave").join("control.sock");
    }
    normalize_temp_base(temp_dir).join(format!("algorave-{uid}")).join("control.sock")
}

fn normalize_temp_base(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    let trimmed = raw.trim_end_matches('/');
    if trimmed.is_empty() { PathBuf::from("/") } else { PathBuf::from(trimmed) }
}

fn platform_temp_dir() -> PathBuf {
    if let Some(raw) = std::env::var_os("TMPDIR") {
        let path = Path::new(&raw);
        if path.is_absolute() {
            return normalize_temp_base(path);
        }
    }
    #[cfg(target_os = "macos")]
    if let Some(darwin_tmp) = darwin_user_temp_dir() {
        return normalize_temp_base(&darwin_tmp);
    }
    normalize_temp_base(&std::env::temp_dir())
}

#[cfg(target_os = "macos")]
fn darwin_user_temp_dir() -> Option<PathBuf> {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let mut buf = vec![0u8; libc::PATH_MAX as usize];
    // SAFETY: `buf` is valid writable storage of `buf.len()` bytes for POSIX `confstr`.
    let len = unsafe { libc::confstr(libc::_CS_DARWIN_USER_TEMP_DIR, buf.as_mut_ptr().cast(), buf.len()) };
    if len == 0 || len > buf.len() {
        return None;
    }
    let slice = &buf[..len.saturating_sub(1)];
    if slice.is_empty() {
        return None;
    }
    let path = PathBuf::from(OsStr::from_bytes(slice));
    path.is_absolute().then_some(path)
}

pub fn not_running_hint() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "algorave open && sleep 1 && algorave status"
    }
    #[cfg(not(target_os = "macos"))]
    {
        "nohup algorave >/dev/null 2>&1 & sleep 1 && algorave status"
    }
}

/// Checks whether a live Algorave studio window is currently accepting control commands.
pub fn is_running(path: &Path) -> bool {
    UnixStream::connect(path).is_ok()
}

/// Sends one JSON command to the running Algorave studio window and reads the JSON response.
/// Pass `None` for `read_timeout` on interruptible waits (`sleep`) whose lifetime is governed
/// by the studio (EOF is still returned immediately if the studio exits).
pub fn send_request(path: &Path, request: &Value, read_timeout: Option<Duration>) -> Result<Value, String> {
    let mut stream = UnixStream::connect(path)
        .map_err(|_| format!("studio window is not running (nothing played/changed). Try: {}", not_running_hint()))?;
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

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub type RequestHandler = Arc<dyn Fn(Value) -> Result<Value, String> + Send + Sync>;

/// RAII listener bound by the running Algorave studio window.
/// Uses blocking `accept()` (zero idle wakeups) woken cleanly by self-connect on `Drop`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub struct ControlServer {
    path: PathBuf,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
impl ControlServer {
    pub fn start(path: PathBuf, handler: RequestHandler) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create socket dir {}: {e}", parent.display()))?;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }

        // Remove stale socket left by an earlier crashed instance (only if it is a socket and nobody is listening).
        if let Ok(meta) = fs::symlink_metadata(&path) {
            if !meta.file_type().is_socket() {
                return Err(format!("refusing to replace non-socket path {}", path.display()));
            }
            if UnixStream::connect(&path).is_ok() {
                return Err(format!("another Algorave studio is already listening on {}", path.display()));
            }
            let _ = fs::remove_file(&path);
        }

        let listener = UnixListener::bind(&path).map_err(|e| format!("bind {}: {e}", path.display()))?;
        if let Err(e) = fs::set_permissions(&path, fs::Permissions::from_mode(0o600)) {
            let _ = fs::remove_file(&path);
            return Err(format!("chmod 0600 {}: {e}", path.display()));
        }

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

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn handle_client(mut stream: UnixStream, handler: RequestHandler) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

    let mut line = String::new();
    let read_res = {
        let mut reader = BufReader::new((&stream).take((MAX_CONTROL_LINE_BYTES + 1) as u64));
        reader.read_line(&mut line)
    };
    let response = match read_res {
        Ok(0) => return,
        Ok(n) if n > MAX_CONTROL_LINE_BYTES => {
            json!({ "ok": false, "error": "control request exceeds size limit" })
        }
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

    #[test]
    fn control_server_sets_owner_only_permissions_and_refuses_non_socket() {
        let dir = TempDir::new().unwrap();
        // Keep socket path short to fit inside macOS's 104-byte sockaddr_un.sun_path limit.
        let sock_dir = dir.path().join("d");
        let sock = sock_dir.join("s");
        {
            let _srv = ControlServer::start(sock.clone(), Arc::new(|_| Ok(json!({ "ok": true })))).unwrap();
            let dir_mode = fs::metadata(&sock_dir).unwrap().permissions().mode() & 0o777;
            let sock_mode = fs::metadata(&sock).unwrap().permissions().mode() & 0o777;
            assert_eq!(dir_mode, 0o700);
            assert_eq!(sock_mode, 0o600);
        }

        let regular = dir.path().join("f");
        fs::write(&regular, b"keep me").unwrap();
        let err = ControlServer::start(regular.clone(), Arc::new(|_| Ok(json!({})))).err().unwrap();
        assert!(err.contains("non-socket"), "unexpected error: {err}");
        assert_eq!(fs::read(&regular).unwrap(), b"keep me");
    }

    #[test]
    fn resolve_socket_path_matches_cross_platform_contract() {
        let tmp = Path::new("/var/folders/ab/cd12345/T/");
        assert_eq!(
            resolve_socket_path(Some(" /tmp/custom.sock "), Some(Path::new("/run/user/1000")), tmp, 501),
            PathBuf::from("/tmp/custom.sock")
        );
        assert_eq!(
            resolve_socket_path(None, Some(Path::new("/run/user/1000")), tmp, 1000),
            PathBuf::from("/run/user/1000/algorave/control.sock")
        );
        // Without XDG_RUNTIME_DIR (macOS default): strips trailing slash and uses numeric UID.
        assert_eq!(
            resolve_socket_path(None, None, tmp, 501),
            PathBuf::from("/var/folders/ab/cd12345/T/algorave-501/control.sock")
        );
        assert_eq!(
            resolve_socket_path(Some(""), None, Path::new("/tmp"), 501),
            PathBuf::from("/tmp/algorave-501/control.sock")
        );
    }
}
