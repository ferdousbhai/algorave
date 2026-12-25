//! Self-contained HTTP/1.1 client over plain TCP and system `libcurl` TLS (`crate::curl`),
//! with streaming abort support, HTTP/1.1 keep-alive connection pooling, and redirect handling.

use std::fmt::Write as _;
use std::io::{self, BufRead, BufReader, IoSlice, Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const MAX_HEAD_BYTES: usize = 64 * 1024;
const MAX_HEADERS: usize = 128;
const MAX_CHUNK_LINE_BYTES: usize = 4 * 1024;
const MAX_REDIRECTS: usize = 5;
const POOL_IDLE_TTL: Duration = Duration::from_secs(45);
const POOL_MAX_IDLE: usize = 12;

// ── Cross-thread Abort signal ────────────────────────────────────────────────

type AbortCallback = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct AbortState {
    aborted: bool,
    next_id: u64,
    callbacks: Vec<(u64, AbortCallback)>,
}

#[derive(Default)]
struct AbortInner {
    aborted: AtomicBool,
    state: Mutex<AbortState>,
}

/// Shared cancellation handle whose `abort()` immediately invokes registered socket shutdowns.
#[derive(Clone, Default)]
pub struct Abort {
    inner: Arc<AbortInner>,
}

/// Unregisters its abort callback when dropped.
pub(crate) struct AbortGuard {
    abort: Abort,
    id: u64,
}

impl Drop for AbortGuard {
    fn drop(&mut self) {
        let mut st = self.abort.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.callbacks.retain(|(id, _)| *id != self.id);
    }
}

impl Abort {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_aborted(&self) -> bool {
        self.inner.aborted.load(Ordering::Acquire)
    }

    pub fn abort(&self) {
        let callbacks = {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.aborted {
                return;
            }
            st.aborted = true;
            self.inner.aborted.store(true, Ordering::Release);
            std::mem::take(&mut st.callbacks)
        };
        for (_, cb) in callbacks {
            cb();
        }
    }

    pub(crate) fn on_abort(&self, callback: impl FnOnce() + Send + 'static) -> AbortGuard {
        let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let id = st.next_id;
        st.next_id += 1;
        if st.aborted {
            drop(st);
            callback();
        } else {
            st.callbacks.push((id, Box::new(callback)));
        }
        AbortGuard { abort: self.clone(), id }
    }
}

// ── URL parsing & validation ─────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Eq)]
struct ParsedUrl {
    tls: bool,
    host: String,
    port: u16,
    host_header: String,
    target: String,
}

impl ParsedUrl {
    fn parse(raw: &str) -> io::Result<Self> {
        let (tls, default_port, rest) = if let Some(r) = raw.strip_prefix("https://") {
            (true, 443u16, r)
        } else if let Some(r) = raw.strip_prefix("http://") {
            (false, 80u16, r)
        } else {
            return Err(bad("unsupported URL scheme (expected http:// or https://)"));
        };
        let rest = rest.split('#').next().unwrap_or(rest);
        let (authority, target) = match rest.find(['/', '?']) {
            Some(pos) => {
                let (a, t) = rest.split_at(pos);
                let target = if t.starts_with('/') { t.to_string() } else { format!("/{t}") };
                (a, target)
            }
            None => (rest, "/".to_string()),
        };
        if authority.is_empty() || authority.contains('@') {
            return Err(bad("invalid URL authority"));
        }
        let (host, port) = if let Some(after_bracket) = authority.strip_prefix('[') {
            let close = after_bracket.find(']').ok_or_else(|| bad("unclosed IPv6 bracket"))?;
            let host = &after_bracket[..close];
            let suffix = &after_bracket[close + 1..];
            let port = if suffix.is_empty() {
                default_port
            } else if let Some(p) = suffix.strip_prefix(':') {
                p.parse::<u16>().map_err(|_| bad("invalid port"))?
            } else {
                return Err(bad("invalid IPv6 authority"));
            };
            (host.to_string(), port)
        } else if let Some((h, p)) = authority.rsplit_once(':') {
            let port = p.parse::<u16>().map_err(|_| bad("invalid port"))?;
            (h.to_string(), port)
        } else {
            (authority.to_string(), default_port)
        };
        if host.is_empty() || has_crlf_or_nul(&host) || host.bytes().any(|b| b.is_ascii_whitespace()) {
            return Err(bad("invalid URL host"));
        }
        let bare = if host.contains(':') { format!("[{host}]") } else { host.clone() };
        let host_header = if port == default_port { bare } else { format!("{bare}:{port}") };
        Ok(Self { tls, host, port, host_header, target })
    }

    fn resolve_redirect(&self, location: &str) -> io::Result<Self> {
        let loc = location.trim();
        if loc.is_empty() {
            return Err(bad("empty redirect location"));
        }
        if loc.starts_with("http://") || loc.starts_with("https://") {
            return Self::parse(loc);
        }
        if let Some(net_path) = loc.strip_prefix("//") {
            let scheme = if self.tls { "https://" } else { "http://" };
            return Self::parse(&format!("{scheme}{net_path}"));
        }
        let target = if loc.starts_with('/') {
            loc.split('#').next().unwrap_or(loc).to_string()
        } else {
            let base_path = self.target.split('?').next().unwrap_or("/");
            let dir = match base_path.rfind('/') {
                Some(idx) => &base_path[..=idx],
                None => "/",
            };
            let clean = loc.split('#').next().unwrap_or(loc);
            format!("{dir}{clean}")
        };
        Ok(Self {
            tls: self.tls,
            host: self.host.clone(),
            port: self.port,
            host_header: self.host_header.clone(),
            target,
        })
    }

    fn same_origin(&self, other: &Self) -> bool {
        self.tls == other.tls && self.port == other.port && self.host.eq_ignore_ascii_case(&other.host)
    }
}

fn bad(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_string())
}

fn has_crlf_or_nul(text: &str) -> bool {
    text.bytes().any(|b| matches!(b, b'\r' | b'\n' | b'\0'))
}

fn validate_outgoing(method: &str, target: &str, host: &str, headers: &[(&str, &str)]) -> io::Result<()> {
    if method.is_empty()
        || !method.bytes().all(|b| b.is_ascii_uppercase())
        || target.is_empty()
        || !target.starts_with('/')
        || target.bytes().any(|b| b <= b' ' || b == 0x7f)
        || host.is_empty()
        || has_crlf_or_nul(host)
        || host.bytes().any(|b| b.is_ascii_whitespace())
    {
        return Err(bad("invalid outgoing HTTP request line or host"));
    }
    for (name, value) in headers {
        if name.is_empty() || name.bytes().any(|b| b <= b' ' || b == b':' || b == 0x7f) || has_crlf_or_nul(value) {
            return Err(bad("invalid outgoing HTTP header"));
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
const TCP_KEEPIDLE_OPT: libc::c_int = libc::TCP_KEEPALIVE;
#[cfg(not(target_os = "macos"))]
const TCP_KEEPIDLE_OPT: libc::c_int = libc::TCP_KEEPIDLE;

#[cfg(target_os = "macos")]
const POLL_RDHUP: libc::c_short = 0;
#[cfg(not(target_os = "macos"))]
const POLL_RDHUP: libc::c_short = libc::POLLRDHUP;

fn enable_tcp_keepalive(socket: &TcpStream) {
    let fd = socket.as_raw_fd();
    let one: libc::c_int = 1;
    let idle: libc::c_int = 30;
    let interval: libc::c_int = 10;
    let count: libc::c_int = 3;
    let len = size_of::<libc::c_int>() as libc::socklen_t;
    // SAFETY: `fd` is a valid open socket owned by `socket` and each optval points to a `c_int`.
    unsafe {
        let _ = libc::setsockopt(fd, libc::SOL_SOCKET, libc::SO_KEEPALIVE, (&raw const one).cast(), len);
        let _ = libc::setsockopt(fd, libc::IPPROTO_TCP, TCP_KEEPIDLE_OPT, (&raw const idle).cast(), len);
        let _ = libc::setsockopt(fd, libc::IPPROTO_TCP, libc::TCP_KEEPINTVL, (&raw const interval).cast(), len);
        let _ = libc::setsockopt(fd, libc::IPPROTO_TCP, libc::TCP_KEEPCNT, (&raw const count).cast(), len);
    }
}

/// Per-phase timeouts and optional overall deadline for an HTTP request.
#[derive(Clone, Copy, Default)]
pub struct Timeouts {
    pub connect: Option<Duration>,
    pub read: Option<Duration>,
    pub write: Option<Duration>,
    pub deadline: Option<Instant>,
}

impl Timeouts {
    pub(crate) fn effective(self, phase: Option<Duration>) -> io::Result<Option<Duration>> {
        let Some(dl) = self.deadline else {
            return Ok(phase);
        };
        let Some(rem) = dl.checked_duration_since(Instant::now()) else {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "request timed out"));
        };
        Ok(Some(match phase {
            Some(t) => t.min(rem),
            None => rem,
        }))
    }
}

// ── Connection & HTTP/1.1 wire framing ───────────────────────────────────────

enum Connection {
    Plain(TcpStream),
    Tls(crate::curl::Stream),
}

impl Connection {
    fn open(url: &ParsedUrl, timeouts: Timeouts, use_proxy: bool, abort: Option<&Abort>) -> io::Result<Self> {
        if abort.is_some_and(Abort::is_aborted) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "request aborted"));
        }
        if url.tls {
            return Ok(Self::Tls(crate::curl::connect(&url.host, url.port, timeouts, use_proxy, abort)?));
        }
        let eff_connect = timeouts.effective(timeouts.connect)?;
        let socket = if let Ok(ip) = url.host.parse::<IpAddr>() {
            connect_tcp(&[SocketAddr::new(ip, url.port)], eff_connect)?
        } else {
            let addrs: Vec<SocketAddr> = (url.host.as_str(), url.port).to_socket_addrs()?.collect();
            connect_tcp(&addrs, eff_connect)?
        };
        socket.set_nodelay(true)?;
        let conn = Self::Plain(socket);
        conn.apply_timeouts(timeouts)?;
        Ok(conn)
    }

    fn socket(&self) -> &TcpStream {
        match self {
            Self::Plain(s) => s,
            Self::Tls(s) => s.socket(),
        }
    }

    fn apply_timeouts(&self, timeouts: Timeouts) -> io::Result<()> {
        if timeouts.read.is_none() && timeouts.deadline.is_none() {
            enable_tcp_keepalive(self.socket());
        }
        match self {
            Self::Plain(socket) => {
                socket.set_read_timeout(timeouts.effective(timeouts.read)?)?;
                socket.set_write_timeout(timeouts.effective(timeouts.write)?)?;
                Ok(())
            }
            Self::Tls(stream) => {
                stream.set_timeouts(timeouts);
                Ok(())
            }
        }
    }

    fn write_request(&mut self, head: &[u8], body: Option<&[u8]>) -> io::Result<()> {
        match (self, body) {
            (Self::Plain(socket), Some(body)) => write_both(socket, head, body),
            (Self::Plain(socket), None) => socket.write_all(head),
            (Self::Tls(tls), Some(body)) if body.len() <= 16_384 => {
                let mut combined = Vec::with_capacity(head.len() + body.len());
                combined.extend_from_slice(head);
                combined.extend_from_slice(body);
                tls.write_all(&combined)
            }
            (Self::Tls(tls), Some(body)) => {
                tls.write_all(head)?;
                tls.write_all(body)
            }
            (Self::Tls(tls), None) => tls.write_all(head),
        }
    }
}

impl Read for Connection {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Plain(s) => s.read(buf),
            Self::Tls(s) => s.read(buf),
        }
    }
}

impl Write for Connection {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Plain(s) => s.write(buf),
            Self::Tls(s) => s.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Plain(s) => s.flush(),
            Self::Tls(s) => s.flush(),
        }
    }
}

fn connect_tcp(addresses: &[SocketAddr], timeout: Option<Duration>) -> io::Result<TcpStream> {
    let mut last = io::Error::new(io::ErrorKind::NotFound, "host resolved to no addresses");
    for addr in addresses {
        let res = match timeout {
            Some(t) => TcpStream::connect_timeout(addr, t),
            None => TcpStream::connect(addr),
        };
        match res {
            Ok(stream) => return Ok(stream),
            Err(err) => last = err,
        }
    }
    Err(last)
}

fn write_both(stream: &mut TcpStream, mut head: &[u8], mut body: &[u8]) -> io::Result<()> {
    while !head.is_empty() || !body.is_empty() {
        let written = if head.is_empty() {
            stream.write(body)
        } else if body.is_empty() {
            stream.write(head)
        } else {
            stream.write_vectored(&[IoSlice::new(head), IoSlice::new(body)])
        };
        match written {
            Ok(0) => return Err(io::Error::new(io::ErrorKind::WriteZero, "failed writing HTTP request")),
            Ok(n) => {
                if n >= head.len() {
                    body = &body[n - head.len()..];
                    head = &[];
                } else {
                    head = &head[n..];
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn read_line_bounded<R: Read>(
    reader: &mut BufReader<R>,
    out: &mut Vec<u8>,
    max: usize,
    label: &str,
) -> io::Result<usize> {
    let mut added = 0;
    loop {
        let available = match reader.fill_buf() {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        };
        if available.is_empty() {
            return Ok(added);
        }
        let (take, done) = match available.iter().position(|&b| b == b'\n') {
            Some(pos) => (pos + 1, true),
            None => (available.len(), false),
        };
        if out.len() + take > max {
            return Err(bad(label));
        }
        out.extend_from_slice(&available[..take]);
        reader.consume(take);
        added += take;
        if done {
            return Ok(added);
        }
    }
}

fn read_head(reader: &mut BufReader<Connection>) -> io::Result<Vec<u8>> {
    let mut head = Vec::new();
    loop {
        let before = head.len();
        if read_line_bounded(reader, &mut head, MAX_HEAD_BYTES, "HTTP response head too large")? == 0 {
            if before == 0 {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "connection closed before response head"));
            }
            return Err(bad("connection closed mid-head"));
        }
        let line = &head[before..];
        if line == b"\r\n" || line == b"\n" {
            return Ok(head);
        }
    }
}

struct ParsedHead {
    minor: u8,
    status: u16,
    headers: Vec<(String, String)>,
}

fn parse_response_head(raw: &[u8]) -> io::Result<ParsedHead> {
    let text = std::str::from_utf8(raw).map_err(|_| bad("non-UTF-8 HTTP response head"))?;
    let mut lines = text.split('\n');
    let status_line = lines.next().ok_or_else(|| bad("missing HTTP status line"))?.trim_end_matches('\r');
    let rest = status_line.strip_prefix("HTTP/1.").ok_or_else(|| bad("unsupported HTTP version"))?;
    let mut bytes = rest.bytes();
    let minor = match bytes.next() {
        Some(b'0') => 0u8,
        Some(b'1') => 1u8,
        _ => return Err(bad("unsupported HTTP minor version")),
    };
    if bytes.next() != Some(b' ') {
        return Err(bad("malformed HTTP status line"));
    }
    let after_ver = &rest[2..];
    let code_str = after_ver.split(' ').next().unwrap_or("");
    if code_str.len() != 3 || !code_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad("malformed HTTP status code"));
    }
    let status: u16 = code_str.parse().map_err(|_| bad("malformed HTTP status code"))?;

    let mut headers = Vec::new();
    for raw_line in lines {
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() {
            break;
        }
        if headers.len() >= MAX_HEADERS {
            return Err(bad("too many HTTP response headers"));
        }
        let (name, value) = line.split_once(':').ok_or_else(|| bad("malformed HTTP header line"))?;
        if name.is_empty() || name.bytes().any(|b| b <= b' ' || b == 0x7f) {
            return Err(bad("invalid HTTP header name"));
        }
        headers.push((name.to_ascii_lowercase(), value.trim_matches([' ', '\t']).to_string()));
    }
    Ok(ParsedHead { minor, status, headers })
}

fn read_non_1xx_head(reader: &mut BufReader<Connection>) -> io::Result<ParsedHead> {
    for _ in 0..4 {
        let raw = read_head(reader)?;
        let parsed = parse_response_head(&raw)?;
        if (100..200).contains(&parsed.status) && parsed.status != 101 {
            continue;
        }
        return Ok(parsed);
    }
    Err(bad("too many informational HTTP responses"))
}

fn header_value<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

fn connection_header_has(headers: &[(String, String)], token: &str) -> bool {
    headers
        .iter()
        .filter(|(k, _)| k == "connection")
        .flat_map(|(_, v)| v.split(','))
        .any(|part| part.trim().eq_ignore_ascii_case(token))
}

fn reject_unsupported_encoding(headers: &[(String, String)]) -> io::Result<()> {
    if let Some(enc) = header_value(headers, "content-encoding") {
        let trimmed = enc.trim();
        if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("identity") {
            return Err(bad(&format!("unsupported Content-Encoding: {trimmed}")));
        }
    }
    Ok(())
}

enum Framing {
    Length(u64),
    Chunked { left: u64, done: bool },
    UntilClose,
}

fn determine_framing(method: &str, status: u16, headers: &[(String, String)]) -> io::Result<Framing> {
    if method == "HEAD" || (100..200).contains(&status) || status == 204 || status == 304 {
        return Ok(Framing::Length(0));
    }
    if headers
        .iter()
        .filter(|(k, _)| k == "transfer-encoding")
        .flat_map(|(_, v)| v.split(','))
        .any(|part| part.trim().eq_ignore_ascii_case("chunked"))
    {
        return Ok(Framing::Chunked { left: 0, done: false });
    }
    let mut content_len: Option<u64> = None;
    for (_, val) in headers.iter().filter(|(k, _)| k == "content-length") {
        let parsed: u64 = val.trim().parse().map_err(|_| bad("bad Content-Length header"))?;
        if let Some(prev) = content_len
            && prev != parsed
        {
            return Err(bad("conflicting Content-Length headers"));
        }
        content_len = Some(parsed);
    }
    Ok(match content_len {
        Some(len) => Framing::Length(len),
        None => Framing::UntilClose,
    })
}

/// Streaming HTTP/1.1 response body reader respecting `Content-Length`, chunked transfer encoding,
/// or read-until-close framing.
pub struct Body {
    reader: BufReader<Connection>,
    framing: Framing,
    deadline: Option<Instant>,
}

impl Body {
    fn check_deadline(&self) -> io::Result<()> {
        let Some(dl) = self.deadline else {
            return Ok(());
        };
        let Some(rem) = dl.checked_duration_since(Instant::now()) else {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "request timed out"));
        };
        if let Connection::Plain(socket) = self.reader.get_ref() {
            let _ = socket.set_read_timeout(Some(rem));
        }
        Ok(())
    }

    fn next_chunk_size(&mut self) -> io::Result<u64> {
        let mut raw = Vec::new();
        if read_line_bounded(&mut self.reader, &mut raw, MAX_CHUNK_LINE_BYTES, "bad chunk size")? == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "chunk size missing"));
        }
        let line = std::str::from_utf8(&raw).map_err(|_| bad("bad chunk size"))?;
        let hex = line.trim().split(';').next().unwrap_or("");
        if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(bad("bad chunk size"));
        }
        u64::from_str_radix(hex, 16).map_err(|_| bad("bad chunk size"))
    }
}

impl Read for Body {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        self.check_deadline()?;
        match &mut self.framing {
            Framing::UntilClose => self.reader.read(buf),
            Framing::Length(left) => {
                if *left == 0 {
                    return Ok(0);
                }
                let want = buf.len().min(usize::try_from(*left).unwrap_or(usize::MAX));
                let n = self.reader.read(&mut buf[..want])?;
                if n == 0 {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "response body truncated"));
                }
                *left -= n as u64;
                Ok(n)
            }
            Framing::Chunked { done: true, .. } => Ok(0),
            Framing::Chunked { left, .. } if *left == 0 => {
                let size = self.next_chunk_size()?;
                if size == 0 {
                    let mut trailers = Vec::new();
                    loop {
                        let before = trailers.len();
                        if read_line_bounded(&mut self.reader, &mut trailers, MAX_HEAD_BYTES, "trailers too large")?
                            == 0
                        {
                            break;
                        }
                        let line = &trailers[before..];
                        if line == b"\r\n" || line == b"\n" {
                            break;
                        }
                    }
                    self.framing = Framing::Chunked { left: 0, done: true };
                    return Ok(0);
                }
                self.framing = Framing::Chunked { left: size, done: false };
                self.read(buf)
            }
            Framing::Chunked { left, .. } => {
                let want = buf.len().min(usize::try_from(*left).unwrap_or(usize::MAX));
                let n = self.reader.read(&mut buf[..want])?;
                if n == 0 {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "chunk ended early"));
                }
                *left -= n as u64;
                if *left == 0 {
                    let mut crlf = [0u8; 2];
                    self.reader.read_exact(&mut crlf)?;
                    if crlf != *b"\r\n" {
                        return Err(bad("bad chunk terminator"));
                    }
                }
                Ok(n)
            }
        }
    }
}

// ── Streaming request API ────────────────────────────────────────────────────

pub struct Request<'a> {
    pub method: &'a str,
    pub url: &'a str,
    pub headers: &'a [(&'a str, &'a str)],
    pub body: Option<&'a [u8]>,
    pub timeouts: Timeouts,
    pub use_proxy: bool,
    pub abort: Option<&'a Abort>,
}

pub struct Response {
    pub status: u16,
    headers: Vec<(String, String)>,
    pub body: Body,
    _abort: Option<AbortGuard>,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        header_value(&self.headers, name)
    }
}

/// Sends one streaming HTTP/1.1 request (`Connection: close`) and returns the parsed head and
/// streaming `Body`. Any `Abort` signal closes the socket immediately across threads.
pub fn send(req: Request<'_>) -> io::Result<Response> {
    let parsed = ParsedUrl::parse(req.url)?;
    validate_outgoing(req.method, &parsed.target, &parsed.host_header, req.headers)?;

    let mut conn = Connection::open(&parsed, req.timeouts, req.use_proxy, req.abort)?;

    let guard = match req.abort {
        Some(abort) => {
            let handle = conn.socket().try_clone()?;
            Some(abort.on_abort(move || {
                let _ = handle.shutdown(Shutdown::Both);
            }))
        }
        None => None,
    };

    let head = build_request_head(req.method, &parsed, "close", req.headers, req.body);
    conn.write_request(head.as_bytes(), req.body)?;

    let mut reader = BufReader::new(conn);
    let parsed_head = read_non_1xx_head(&mut reader)?;
    reject_unsupported_encoding(&parsed_head.headers)?;
    let framing = determine_framing(req.method, parsed_head.status, &parsed_head.headers)?;

    Ok(Response {
        status: parsed_head.status,
        headers: parsed_head.headers,
        body: Body { reader, framing, deadline: req.timeouts.deadline },
        _abort: guard,
    })
}

fn build_request_head(
    method: &str,
    url: &ParsedUrl,
    connection: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
) -> String {
    let mut head = format!(
        "{method} {} HTTP/1.1\r\nhost: {}\r\nconnection: {connection}\r\naccept-encoding: identity\r\n",
        url.target, url.host_header
    );
    for (name, value) in headers {
        let _ = write!(head, "{name}: {value}\r\n");
    }
    if let Some(body) = body {
        let _ = write!(head, "content-length: {}\r\n", body.len());
    }
    head.push_str("\r\n");
    head
}

// ── Pooled HTTP/1.1 Keep-Alive client (sample fetches & model probes) ────────

pub struct BytesResponse {
    pub status: u16,
    headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl BytesResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        header_value(&self.headers, name)
    }
}

fn pooled_conn_alive(reader: &BufReader<Connection>) -> bool {
    if !reader.buffer().is_empty() {
        return false;
    }
    let fd = reader.get_ref().socket().as_raw_fd();
    let mut pfd = libc::pollfd { fd, events: libc::POLLIN | POLL_RDHUP, revents: 0 };
    // SAFETY: `fd` is owned by `reader` for this non-blocking check.
    let ready = unsafe { libc::poll(&raw mut pfd, 1, 0) };
    if ready == 0 {
        return true;
    }
    if ready < 0 || pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL | POLL_RDHUP) != 0 {
        return false;
    }
    if pfd.revents & libc::POLLIN != 0 {
        let mut byte = [0u8; 1];
        // SAFETY: Non-blocking peek of one byte without consuming it.
        let n = unsafe { libc::recv(fd, byte.as_mut_ptr().cast(), 1, libc::MSG_PEEK | libc::MSG_DONTWAIT) };
        if n == 0 {
            return false;
        }
        if n > 0 {
            return matches!(reader.get_ref(), Connection::Tls(_));
        }
        return io::Error::last_os_error().kind() == io::ErrorKind::WouldBlock;
    }
    true
}

fn is_stale_reuse_error(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::UnexpectedEof
            | io::ErrorKind::BrokenPipe
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
    )
}

#[derive(Clone, PartialEq, Eq)]
struct PoolKey {
    host: String,
    port: u16,
    tls: bool,
    use_proxy: bool,
}

struct PooledEntry {
    key: PoolKey,
    idle_since: Instant,
    reader: BufReader<Connection>,
}

struct KeepAlivePool {
    idle: Mutex<Vec<PooledEntry>>,
}

impl KeepAlivePool {
    fn new() -> Self {
        Self { idle: Mutex::new(Vec::new()) }
    }

    fn take(&self, key: &PoolKey) -> Option<BufReader<Connection>> {
        let mut idle = self.idle.lock().unwrap_or_else(|e| e.into_inner());
        idle.retain(|e| e.idle_since.elapsed() < POOL_IDLE_TTL && pooled_conn_alive(&e.reader));
        idle.iter().rposition(|e| &e.key == key).map(|idx| idle.remove(idx).reader)
    }

    fn put(&self, key: PoolKey, reader: BufReader<Connection>) {
        if !pooled_conn_alive(&reader) {
            return;
        }
        let mut idle = self.idle.lock().unwrap_or_else(|e| e.into_inner());
        idle.retain(|e| e.idle_since.elapsed() < POOL_IDLE_TTL && pooled_conn_alive(&e.reader));
        if idle.len() >= POOL_MAX_IDLE {
            idle.remove(0);
        }
        idle.push(PooledEntry { key, idle_since: Instant::now(), reader });
    }
}

fn shared_pool() -> &'static KeepAlivePool {
    static POOL: OnceLock<KeepAlivePool> = OnceLock::new();
    POOL.get_or_init(KeepAlivePool::new)
}

/// Sends a pooled keep-alive HTTP/1.1 `GET` request (following up to 5 redirects), reading up to
/// `max_bytes` of body and failing visibly if the response exceeds `max_bytes`.
pub fn get_pooled(
    url: &str,
    headers: &[(&str, &str)],
    timeouts: Timeouts,
    use_proxy: bool,
    max_bytes: u64,
) -> io::Result<BytesResponse> {
    let initial = ParsedUrl::parse(url)?;
    let mut current = initial.clone();

    for hop in 0..=MAX_REDIRECTS {
        let same_origin = current.same_origin(&initial);
        let filtered: Vec<(&str, &str)> =
            headers.iter().copied().filter(|(k, _)| same_origin || !k.eq_ignore_ascii_case("authorization")).collect();

        let resp = get_once(&current, &filtered, timeouts, use_proxy, max_bytes)?;
        if matches!(resp.status, 301 | 302 | 303 | 307 | 308)
            && let Some(loc) = resp.header("location")
        {
            if hop == MAX_REDIRECTS {
                return Err(bad("too many HTTP redirects"));
            }
            let next = current.resolve_redirect(loc)?;
            if current.tls && !next.tls {
                return Err(bad("refused insecure HTTPS-to-HTTP redirect"));
            }
            current = next;
            continue;
        }
        return Ok(resp);
    }

    Err(bad("too many HTTP redirects"))
}

fn get_once(
    url: &ParsedUrl,
    headers: &[(&str, &str)],
    timeouts: Timeouts,
    use_proxy: bool,
    max_bytes: u64,
) -> io::Result<BytesResponse> {
    validate_outgoing("GET", &url.target, &url.host_header, headers)?;
    let head = build_request_head("GET", url, "keep-alive", headers, None);
    let key = PoolKey { host: url.host.clone(), port: url.port, tls: url.tls, use_proxy };
    let pool = shared_pool();

    for attempt in 0..2 {
        let cached = if attempt == 0 { pool.take(&key) } else { None };
        let reused = cached.is_some();
        let mut reader = match cached {
            Some(existing) => {
                existing.get_ref().apply_timeouts(timeouts)?;
                existing
            }
            None => BufReader::new(Connection::open(url, timeouts, use_proxy, None)?),
        };

        let head_res =
            reader.get_mut().write_request(head.as_bytes(), None).and_then(|()| read_non_1xx_head(&mut reader));
        let parsed_head = match head_res {
            Ok(h) => h,
            Err(err) if reused && attempt == 0 && is_stale_reuse_error(&err) => continue,
            Err(err) => return Err(err),
        };

        reject_unsupported_encoding(&parsed_head.headers)?;
        let framing = determine_framing("GET", parsed_head.status, &parsed_head.headers)?;
        let peer_closes = if parsed_head.minor == 0 {
            !connection_header_has(&parsed_head.headers, "keep-alive")
        } else {
            connection_header_has(&parsed_head.headers, "close")
        };
        let reusable_framing = !matches!(framing, Framing::UntilClose);
        let mut body_reader = Body { reader, framing, deadline: timeouts.deadline };
        let mut bytes = Vec::new();
        (&mut body_reader).take(max_bytes.saturating_add(1)).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > max_bytes {
            return Err(bad(&format!("response exceeded {max_bytes}-byte limit")));
        }

        let complete = matches!(&body_reader.framing, Framing::Length(0) | Framing::Chunked { done: true, .. });
        if reusable_framing && !peer_closes && complete {
            pool.put(key, body_reader.reader);
        }

        return Ok(BytesResponse { status: parsed_head.status, headers: parsed_head.headers, body: bytes });
    }

    Err(io::Error::other("HTTP request retry exhausted"))
}

// ── Minimal loopback HTTP/1.1 test server ────────────────────────────────────

#[cfg(test)]
pub(crate) struct TestHttpServer {
    listener: std::net::TcpListener,
    addr: SocketAddr,
}

#[cfg(test)]
pub(crate) struct TestHttpRequest {
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    stream: TcpStream,
}

#[cfg(test)]
impl TestHttpServer {
    pub(crate) fn new() -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback test server");
        let addr = listener.local_addr().expect("local addr");
        Self { listener, addr }
    }

    pub(crate) fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub(crate) fn recv(&self) -> TestHttpRequest {
        let (stream, _) = self.listener.accept().expect("accept test request");
        read_test_request(stream)
    }

    pub(crate) fn recv_timeout(&self, timeout: Duration) -> Option<TestHttpRequest> {
        let ms = libc::c_int::try_from(timeout.as_millis().max(1)).unwrap_or(libc::c_int::MAX);
        let mut pfd = libc::pollfd { fd: self.listener.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: `pfd` holds the valid listener fd owned by `self`.
        let ready = unsafe { libc::poll(&raw mut pfd, 1, ms) };
        if ready <= 0 {
            return None;
        }
        let (stream, _) = self.listener.accept().ok()?;
        Some(read_test_request(stream))
    }
}

#[cfg(test)]
fn read_test_request(stream: TcpStream) -> TestHttpRequest {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let mut reader = BufReader::new(stream);
    let mut head = Vec::new();
    loop {
        let before = head.len();
        if read_line_bounded(&mut reader, &mut head, MAX_HEAD_BYTES, "test request head").unwrap_or(0) == 0 {
            break;
        }
        let line = &head[before..];
        if line == b"\r\n" || line == b"\n" {
            break;
        }
    }
    let head_str = String::from_utf8_lossy(&head);
    let headers: Vec<(String, String)> = head_str
        .lines()
        .skip(1)
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    let content_len: usize =
        headers.iter().find(|(k, _)| k == "content-length").and_then(|(_, v)| v.parse().ok()).unwrap_or(0);
    let mut body = vec![0u8; content_len];
    if content_len > 0 {
        let _ = reader.read_exact(&mut body);
    }
    TestHttpRequest { headers, body, stream: reader.into_inner() }
}

#[cfg(test)]
impl TestHttpRequest {
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        let target = name.to_ascii_lowercase();
        self.headers.iter().find(|(k, _)| k == &target).map(|(_, v)| v.as_str())
    }

    pub(crate) fn respond(mut self, status: u16, content_type: &str, body: &[u8]) {
        let reason = match status {
            200 => "OK",
            302 => "Found",
            404 => "Not Found",
            _ => "Status",
        };
        let head = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = write_both(&mut self.stream, head.as_bytes(), body);
        let _ = self.stream.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn parses_urls_and_resolves_redirects() {
        let u = ParsedUrl::parse("https://raw.githubusercontent.com/a/b?x=1#frag").unwrap();
        assert!(u.tls);
        assert_eq!(u.host, "raw.githubusercontent.com");
        assert_eq!(u.port, 443);
        assert_eq!(u.host_header, "raw.githubusercontent.com");
        assert_eq!(u.target, "/a/b?x=1");

        let rel = u.resolve_redirect("c.wav").unwrap();
        assert_eq!(rel.target, "/a/c.wav");
        let abs = u.resolve_redirect("/other/d.wav").unwrap();
        assert_eq!(abs.target, "/other/d.wav");

        let v6 = ParsedUrl::parse("http://[::1]:9931/v1/models").unwrap();
        assert!(!v6.tls);
        assert_eq!(v6.host, "::1");
        assert_eq!(v6.port, 9931);
        assert_eq!(v6.host_header, "[::1]:9931");
    }

    #[test]
    fn decodes_chunked_transfer_encoding_and_ignores_100_continue() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 2048];
            let _ = s.read(&mut buf);
            s.write_all(
                b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n5\r\nhello\r\n6;ext=1\r\n world\r\n0\r\n\r\n",
            )
            .unwrap();
        });

        let timeouts = Timeouts {
            connect: Some(Duration::from_secs(2)),
            read: Some(Duration::from_secs(2)),
            write: Some(Duration::from_secs(2)),
            deadline: None,
        };
        let resp = get_pooled(&format!("http://{addr}/chunked"), &[], timeouts, false, 1024).unwrap();
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, b"hello world");
        srv.join().unwrap();
    }

    #[test]
    fn follows_redirects_and_reuses_keep_alive_connections() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(s.try_clone().unwrap());
            // Serve 2 requests over the same persistent HTTP/1.1 socket.
            for idx in 0..2 {
                let mut head = Vec::new();
                loop {
                    let before = head.len();
                    if read_line_bounded(&mut reader, &mut head, MAX_HEAD_BYTES, "req").unwrap() == 0 {
                        break;
                    }
                    if &head[before..] == b"\r\n" {
                        break;
                    }
                }
                let resp = if idx == 0 {
                    "HTTP/1.1 302 Found\r\nLocation: /final\r\nContent-Length: 0\r\n\r\n".to_string()
                } else {
                    "HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\ndone".to_string()
                };
                s.write_all(resp.as_bytes()).unwrap();
                s.flush().unwrap();
            }
        });

        let timeouts = Timeouts {
            connect: Some(Duration::from_secs(2)),
            read: Some(Duration::from_secs(2)),
            write: Some(Duration::from_secs(2)),
            deadline: None,
        };
        let resp = get_pooled(&format!("http://{addr}/start"), &[], timeouts, false, 1024).unwrap();
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, b"done");
        srv.join().unwrap();
    }

    #[test]
    fn enforces_max_bytes_limit() {
        let server = TestHttpServer::new();
        let addr = server.addr();
        let srv = std::thread::spawn(move || {
            server.recv().respond(200, "application/octet-stream", b"123456");
        });

        let timeouts = Timeouts {
            connect: Some(Duration::from_secs(2)),
            read: Some(Duration::from_secs(2)),
            write: Some(Duration::from_secs(2)),
            deadline: None,
        };
        let err = get_pooled(&format!("http://{addr}/big"), &[], timeouts, false, 4)
            .err()
            .expect("should reject body exceeding max_bytes");
        assert!(err.to_string().contains("exceeded 4-byte limit"));
        srv.join().unwrap();
    }

    #[test]
    fn streams_chunked_sse_incrementally_and_aborts_immediately() {
        use std::sync::mpsc;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (done_tx, done_rx) = mpsc::channel::<()>();
        let srv = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 2048];
            let _ = s.read(&mut buf);
            let chunk = b"data: hello\n\n";
            let frame = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{}\r\n",
                chunk.len(),
                std::str::from_utf8(chunk).unwrap()
            );
            s.write_all(frame.as_bytes()).unwrap();
            s.flush().unwrap();
            let _ = done_rx.recv_timeout(Duration::from_secs(5));
        });

        let abort = Abort::new();
        let resp = send(Request {
            method: "POST",
            url: &format!("http://{addr}/v1/chat/completions"),
            headers: &[("Content-Type", "application/json")],
            body: Some(b"{}"),
            timeouts: Timeouts {
                connect: Some(Duration::from_secs(2)),
                read: Some(Duration::from_secs(5)),
                write: Some(Duration::from_secs(2)),
                deadline: None,
            },
            use_proxy: false,
            abort: Some(&abort),
        })
        .unwrap();
        assert_eq!(resp.status, 200);

        let mut reader = BufReader::new(resp.body);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert_eq!(line, "data: hello\n");
        line.clear();
        reader.read_line(&mut line).unwrap();
        assert_eq!(line, "\n");

        let abort_bg = abort.clone();
        let killer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            abort_bg.abort();
        });
        let start = Instant::now();
        line.clear();
        let next = reader.read_line(&mut line);
        assert!(start.elapsed() < Duration::from_millis(500));
        assert!(next.is_err() || matches!(next, Ok(0)));
        assert!(abort.is_aborted());

        killer.join().unwrap();
        let _ = done_tx.send(());
        srv.join().unwrap();
    }
}
