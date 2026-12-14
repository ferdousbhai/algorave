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

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(20);
const SLEEP_TIMEOUT: Duration = Duration::from_secs(210);

/// Returns the private control socket path (`ALGORAVE_SOCKET`, else `$XDG_RUNTIME_DIR/algorave/control.sock`).
pub fn socket_path() -> PathBuf {
    if let Ok(explicit) = std::env::var("ALGORAVE_SOCKET")
        && !explicit.trim().is_empty()
    {
        return PathBuf::from(explicit);
    }
    if let Some(runtime) = dirs::runtime_dir() {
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
pub fn send_request(path: &Path, request: &Value, is_sleep: bool) -> Result<Value, String> {
    let mut stream = UnixStream::connect(path).map_err(|_| {
        "studio window is not running (launch it with `algorave` or `nohup algorave >/dev/null 2>&1 &`)".to_string()
    })?;
    let timeout = if is_sleep { SLEEP_TIMEOUT } else { DEFAULT_TIMEOUT };
    let _ = stream.set_read_timeout(Some(timeout));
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
pub struct ControlServer {
    path: PathBuf,
    stop: Arc<AtomicBool>,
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
        listener.set_nonblocking(true).map_err(|e| format!("set_nonblocking: {e}"))?;

        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = stop.clone();
        std::thread::spawn(move || {
            while !stop_flag.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let handler = handler.clone();
                        std::thread::spawn(move || handle_client(stream, handler));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(40));
                    }
                    Err(_) => break,
                }
            }
        });

        Ok(Self { path, stop })
    }
}

impl Drop for ControlServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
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
    use tempfile::TempDir;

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
            let ok = send_request(&sock, &json!({ "cmd": "ping" }), false).unwrap();
            assert_eq!(ok["pong"], json!(true));
            let err = send_request(&sock, &json!({ "cmd": "nope" }), false).unwrap_err();
            assert!(err.contains("unknown cmd"));
        }
        assert!(!sock.exists(), "socket should be removed when ControlServer drops");
    }
}
