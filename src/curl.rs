//! HTTPS transport backed by the system `libcurl` (`libcurl.so.4`): connects, verifies the
//! TLS certificate against the system trust store and hostname, supports cross-thread instant
//! abort during both TLS handshake (`CURLOPT_SOCKOPTFUNCTION`) and active I/O, and exposes a
//! standard `Read + Write` byte stream for `http.rs`.

use crate::http::{Abort, AbortGuard, Timeouts};
use std::ffi::{CStr, CString, c_char, c_int, c_long, c_void};
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::os::fd::{AsRawFd, BorrowedFd};
use std::sync::{Mutex, Once};
use std::time::Instant;

#[repr(C)]
struct Easy {
    _opaque: [u8; 0],
}

#[link(name = "curl")]
unsafe extern "C" {
    fn curl_global_init(flags: c_long) -> c_int;
    fn curl_easy_init() -> *mut Easy;
    fn curl_easy_setopt(easy: *mut Easy, option: c_int, ...) -> c_int;
    fn curl_easy_perform(easy: *mut Easy) -> c_int;
    fn curl_easy_getinfo(easy: *mut Easy, info: c_int, ...) -> c_int;
    fn curl_easy_recv(easy: *mut Easy, buffer: *mut c_void, length: usize, received: *mut usize) -> c_int;
    fn curl_easy_send(easy: *mut Easy, buffer: *const c_void, length: usize, sent: *mut usize) -> c_int;
    fn curl_easy_cleanup(easy: *mut Easy);
    fn curl_easy_strerror(code: c_int) -> *const c_char;
}

// Stable ABI constants from <curl/curl.h>.
const GLOBAL_DEFAULT: c_long = 3;
const OPT_NOPROGRESS: c_int = 43;
const OPT_SSL_VERIFYPEER: c_int = 64;
const OPT_SSL_VERIFYHOST: c_int = 81;
const OPT_HTTP_VERSION: c_int = 84;
const OPT_NOSIGNAL: c_int = 99;
const OPT_CONNECT_ONLY: c_int = 141;
const OPT_CONNECTTIMEOUT_MS: c_int = 156;
const OPT_URL: c_int = 10002;
const OPT_PROXY: c_int = 10004;
const OPT_ERRORBUFFER: c_int = 10010;
const OPT_XFERINFODATA: c_int = 10057;
const OPT_SOCKOPTDATA: c_int = 10149;
const OPT_SOCKOPTFUNCTION: c_int = 20148;
const OPT_XFERINFOFUNCTION: c_int = 20219;
const INFO_ACTIVESOCKET: c_int = 0x500000 + 44;
const HTTP_VERSION_1_1: c_long = 2;
const SOCKOPT_OK: c_int = 0;
const SOCKOPT_ERROR: c_int = 1;
const E_OK: c_int = 0;
const E_OPERATION_TIMEDOUT: c_int = 28;
const E_AGAIN: c_int = 81;
const ERROR_SIZE: usize = 256;

/// A TLS connection established and owned by `libcurl`, exposing `Read + Write` and the
/// cloned underlying `TcpStream` for polling and cross-thread shutdown.
pub(crate) struct Stream {
    easy: *mut Easy,
    said: Box<[c_char; ERROR_SIZE]>,
    socket: Option<TcpStream>,
    timeouts: Mutex<Timeouts>,
}

// The `Easy` handle is only mutated via `&mut Stream` (single owner); shared `&Stream` access
// only touches `socket` and the timeout mutexes.
unsafe impl Send for Stream {}
unsafe impl Sync for Stream {}

impl Drop for Stream {
    fn drop(&mut self) {
        // SAFETY: `self.easy` was allocated by `curl_easy_init` and is cleaned up once here.
        unsafe { curl_easy_cleanup(self.easy) };
    }
}

struct ConnectAbort<'a> {
    abort: &'a Abort,
    guards: Mutex<Vec<AbortGuard>>,
}

extern "C" fn on_xferinfo(clientp: *mut c_void, _: i64, _: i64, _: i64, _: i64) -> c_int {
    // SAFETY: `clientp` points to `ConnectAbort` alive for the entire `curl_easy_perform` call.
    c_int::from(unsafe { &*clientp.cast::<ConnectAbort<'_>>() }.abort.is_aborted())
}

extern "C" fn on_sockopt(clientp: *mut c_void, curlfd: c_int, _purpose: c_int) -> c_int {
    // SAFETY: `clientp` points to `ConnectAbort` alive for the entire `curl_easy_perform` call.
    let ctx = unsafe { &*clientp.cast::<ConnectAbort<'_>>() };
    if ctx.abort.is_aborted() {
        return SOCKOPT_ERROR;
    }
    if curlfd >= 0 {
        // Clone the socket before connect/TLS handshake so `Abort::abort()` immediately wakes
        // a stalled TCP connect or TLS handshake via `shutdown(SHUT_RDWR)` without waiting for
        // libcurl's ~1 Hz progress timer.
        // SAFETY: `curlfd` is an open socket descriptor owned by libcurl during this callback.
        if let Ok(owned) = unsafe { BorrowedFd::borrow_raw(curlfd) }.try_clone_to_owned() {
            let handle = TcpStream::from(owned);
            let guard = ctx.abort.on_abort(move || {
                let _ = handle.shutdown(Shutdown::Both);
            });
            ctx.guards.lock().unwrap_or_else(|e| e.into_inner()).push(guard);
        }
    }
    if ctx.abort.is_aborted() { SOCKOPT_ERROR } else { SOCKOPT_OK }
}

struct ClearCallbacks(*mut Easy);

impl Drop for ClearCallbacks {
    fn drop(&mut self) {
        // SAFETY: Disarm borrowed pointers on `easy` before `ConnectAbort` goes out of scope.
        unsafe {
            curl_easy_setopt(self.0, OPT_NOPROGRESS, 1 as c_long);
            curl_easy_setopt(self.0, OPT_XFERINFOFUNCTION, std::ptr::null::<c_void>());
            curl_easy_setopt(self.0, OPT_XFERINFODATA, std::ptr::null::<c_void>());
            curl_easy_setopt(self.0, OPT_SOCKOPTFUNCTION, std::ptr::null::<c_void>());
            curl_easy_setopt(self.0, OPT_SOCKOPTDATA, std::ptr::null::<c_void>());
        }
    }
}

/// Connect to `host:port` over TLS with full system certificate verification.
/// When `use_proxy` is `false`, system proxy environment variables are explicitly disabled.
pub(crate) fn connect(
    host: &str,
    port: u16,
    timeouts: Timeouts,
    use_proxy: bool,
    abort: Option<&Abort>,
) -> io::Result<Stream> {
    if abort.is_some_and(Abort::is_aborted) {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "request aborted"));
    }

    static INIT: Once = Once::new();
    INIT.call_once(|| {
        // SAFETY: Process-wide libcurl initialization, invoked once before any handle is created.
        unsafe { curl_global_init(GLOBAL_DEFAULT) };
    });

    // SAFETY: `curl_global_init` has completed.
    let easy = unsafe { curl_easy_init() };
    if easy.is_null() {
        return Err(io::Error::other("TLS is unavailable: libcurl returned no handle"));
    }

    let mut stream = Stream { easy, said: Box::new([0; ERROR_SIZE]), socket: None, timeouts: Mutex::new(timeouts) };

    let url_text = if host.contains(':') && !host.starts_with('[') {
        format!("https://[{host}]:{port}/")
    } else {
        format!("https://{host}:{port}/")
    };
    let url =
        CString::new(url_text).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "host contains NUL byte"))?;

    let effective_connect = timeouts.effective(timeouts.connect)?;
    let timeout_ms = effective_connect.map_or(0, |d| c_long::try_from(d.as_millis().max(1)).unwrap_or(c_long::MAX));

    // Declare `abort_ctx` before `_clear` so `_clear` drops first and disarms libcurl pointers.
    let abort_ctx = abort.map(|abort| ConnectAbort { abort, guards: Mutex::new(Vec::new()) });

    // SAFETY: All option IDs match <curl/curl.h> types; `stream.said` lives on heap in `stream`,
    // `url` and `c""` are copied by libcurl, and `abort_ctx` is disarmed by `_clear` before return.
    unsafe {
        curl_easy_setopt(easy, OPT_ERRORBUFFER, stream.said.as_mut_ptr());
        curl_easy_setopt(easy, OPT_URL, url.as_ptr());
        curl_easy_setopt(easy, OPT_SSL_VERIFYPEER, 1 as c_long);
        curl_easy_setopt(easy, OPT_SSL_VERIFYHOST, 2 as c_long);
        curl_easy_setopt(easy, OPT_CONNECT_ONLY, 1 as c_long);
        curl_easy_setopt(easy, OPT_HTTP_VERSION, HTTP_VERSION_1_1);
        curl_easy_setopt(easy, OPT_NOSIGNAL, 1 as c_long);
        curl_easy_setopt(easy, OPT_CONNECTTIMEOUT_MS, timeout_ms);
        if !use_proxy {
            curl_easy_setopt(easy, OPT_PROXY, c"".as_ptr());
        }
        if let Some(ctx) = abort_ctx.as_ref() {
            let ptr: *const ConnectAbort<'_> = ctx;
            curl_easy_setopt(
                easy,
                OPT_XFERINFOFUNCTION,
                on_xferinfo as extern "C" fn(*mut c_void, i64, i64, i64, i64) -> c_int,
            );
            curl_easy_setopt(easy, OPT_XFERINFODATA, ptr);
            curl_easy_setopt(
                easy,
                OPT_SOCKOPTFUNCTION,
                on_sockopt as extern "C" fn(*mut c_void, c_int, c_int) -> c_int,
            );
            curl_easy_setopt(easy, OPT_SOCKOPTDATA, ptr);
            curl_easy_setopt(easy, OPT_NOPROGRESS, 0 as c_long);
        }
    }

    let _clear = abort_ctx.as_ref().map(|_| ClearCallbacks(easy));
    // SAFETY: `easy` is fully configured and all callback pointers remain valid until `_clear` drops.
    let rc = unsafe { curl_easy_perform(easy) };
    drop(_clear);
    drop(abort_ctx);

    if rc != E_OK {
        return Err(stream.error(rc));
    }

    let mut descriptor: c_int = -1;
    // SAFETY: `descriptor` is a valid writable `c_int` matching `CURLINFO_ACTIVESOCKET`.
    let info_rc = unsafe { curl_easy_getinfo(easy, INFO_ACTIVESOCKET, &raw mut descriptor) };
    if info_rc != E_OK || descriptor < 0 {
        return Err(io::Error::other("TLS is unavailable: libcurl kept no socket"));
    }

    // SAFETY: `descriptor` is a valid open socket owned by `easy`; cloning gives us our own fd.
    let owned = unsafe { BorrowedFd::borrow_raw(descriptor) }.try_clone_to_owned()?;
    stream.socket = Some(TcpStream::from(owned));
    Ok(stream)
}

impl Stream {
    pub(crate) fn socket(&self) -> &TcpStream {
        self.socket.as_ref().expect("connected libcurl stream holds a socket")
    }

    pub(crate) fn set_timeouts(&self, timeouts: Timeouts) {
        *self.timeouts.lock().unwrap_or_else(|e| e.into_inner()) = timeouts;
    }

    fn error(&self, code: c_int) -> io::Error {
        // SAFETY: `self.said` is a NUL-terminated buffer written by libcurl (or zeroed).
        let said = unsafe { CStr::from_ptr(self.said.as_ptr()) }.to_string_lossy();
        let message = match said.trim() {
            // SAFETY: `curl_easy_strerror` returns a static NUL-terminated C string.
            "" => unsafe { CStr::from_ptr(curl_easy_strerror(code)) }.to_string_lossy().into_owned(),
            non_empty => non_empty.to_string(),
        };
        let kind = if code == E_OPERATION_TIMEDOUT { io::ErrorKind::TimedOut } else { io::ErrorKind::Other };
        io::Error::new(kind, message)
    }

    fn wait(&self, events: libc::c_short, for_write: bool) -> io::Result<()> {
        let timeouts = *self.timeouts.lock().unwrap_or_else(|e| e.into_inner());
        let phase = if for_write { timeouts.write } else { timeouts.read };
        let effective = timeouts.effective(phase)?;
        let start = Instant::now();
        let mut pfd = libc::pollfd { fd: self.socket().as_raw_fd(), events, revents: 0 };
        loop {
            let ms = match effective {
                None => -1,
                Some(limit) => {
                    let Some(rem) = limit.checked_sub(start.elapsed()) else {
                        return Err(io::Error::new(io::ErrorKind::TimedOut, "timed out"));
                    };
                    c_int::try_from(rem.as_millis().max(1)).unwrap_or(c_int::MAX)
                }
            };
            pfd.revents = 0;
            // SAFETY: `pfd` points to one valid `pollfd` with a live socket fd owned by `self`.
            match unsafe { libc::poll(&raw mut pfd, 1, ms) } {
                0 => return Err(io::Error::new(io::ErrorKind::TimedOut, "timed out")),
                -1 => {
                    let err = io::Error::last_os_error();
                    if err.kind() != io::ErrorKind::Interrupted {
                        return Err(err);
                    }
                }
                _ => {
                    if pfd.revents & (libc::POLLERR | libc::POLLNVAL) != 0 {
                        return Err(io::Error::new(io::ErrorKind::BrokenPipe, "socket closed"));
                    }
                    return Ok(());
                }
            }
        }
    }
}

impl Read for Stream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        loop {
            let mut received = 0;
            self.said[0] = 0;
            // SAFETY: `self.easy` is connected and `buffer` is writable for `buffer.len()` bytes.
            match unsafe { curl_easy_recv(self.easy, buffer.as_mut_ptr().cast(), buffer.len(), &raw mut received) } {
                E_OK => return Ok(received),
                E_AGAIN => self.wait(libc::POLLIN, false)?,
                code => return Err(self.error(code)),
            }
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        loop {
            let mut sent = 0;
            self.said[0] = 0;
            // SAFETY: `self.easy` is connected and `buffer` is readable for `buffer.len()` bytes.
            match unsafe { curl_easy_send(self.easy, buffer.as_ptr().cast(), buffer.len(), &raw mut sent) } {
                E_OK => return Ok(sent),
                E_AGAIN => self.wait(libc::POLLOUT, true)?,
                code => return Err(self.error(code)),
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
