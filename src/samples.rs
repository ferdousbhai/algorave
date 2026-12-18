//! Local asset and commit-pinned Strudel sample server for the `algorave://app` URI scheme.
//!
//! Static engine assets (`index.html`, `engine.js`, `superdough-worklets.js`) and the four
//! sample manifests (`dirt.json`, `machines.json`, `piano.json`, `aliases.json`) are embedded
//! in the binary so the sound registry initializes instantaneously and offline.
//! Individual WAV/MP3/FLAC samples are fetched on demand from commit-pinned GitHub URLs and
//! cached atomically in `$XDG_CACHE_HOME/algorave/samples/`.

use crate::model::{llm_http_agent, sample_http_agent};
use crate::store::atomic_write;
use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

pub const ORIGIN: &str = "algorave://app";

const DIRT_SAMPLES_COMMIT: &str = "c74fc80f8db8038f6a33648ffef5ac00a07ad402";
const DOUGH_SAMPLES_COMMIT: &str = "9eacfc86ec4393e68a463ff52b01c19cfaa77f38";
const DRUM_MACHINES_COMMIT: &str = "15eac73c5e878550f91d864a4863e014799403f1";
const RAW_GITHUB: &str = "https://raw.githubusercontent.com";

const MAX_SAMPLE_BYTES: u64 = 16 * 1024 * 1024;
const SAMPLE_FETCH_TIMEOUT: Duration = Duration::from_secs(20);
const SAMPLE_FETCH_RETRIES: usize = 2;
const MAX_RETRY_AFTER: Duration = Duration::from_secs(5);

const ENGINE_INDEX_HTML: &[u8] = include_bytes!("../engine/dist/index.html");
const ENGINE_JS: &[u8] = include_bytes!("../engine/dist/engine.js");
const WORKLET_JS: &[u8] = include_bytes!("../engine/dist/superdough-worklets.js");

const MANIFEST_DIRT: &[u8] = include_bytes!("../data/manifests/dirt.json");
const MANIFEST_MACHINES: &[u8] = include_bytes!("../data/manifests/machines.json");
const MANIFEST_PIANO: &[u8] = include_bytes!("../data/manifests/piano.json");
const MANIFEST_ALIASES: &[u8] = include_bytes!("../data/manifests/aliases.json");

pub struct AssetResponse {
    pub bytes: Vec<u8>,
    pub mime: &'static str,
}

struct InFlightFetch {
    result: Mutex<Option<Result<Vec<u8>, String>>>,
    ready: Condvar,
}

impl InFlightFetch {
    fn new() -> Self {
        Self { result: Mutex::new(None), ready: Condvar::new() }
    }

    fn complete(&self, res: Result<Vec<u8>, String>) {
        let mut guard = self.result.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            *guard = Some(res);
            self.ready.notify_all();
        }
    }

    fn wait(&self) -> Result<Vec<u8>, String> {
        let guard = self.result.lock().unwrap_or_else(|e| e.into_inner());
        let guard = self.ready.wait_while(guard, |opt| opt.is_none()).unwrap_or_else(|e| e.into_inner());
        guard.clone().unwrap_or_else(|| Err("Sample fetch aborted.".to_string()))
    }
}

struct InFlightGuard {
    map: Arc<Mutex<HashMap<String, Arc<InFlightFetch>>>>,
    key: String,
    slot: Arc<InFlightFetch>,
    finished: bool,
}

impl InFlightGuard {
    fn finish(mut self, res: Result<Vec<u8>, String>) -> Result<Vec<u8>, String> {
        self.finished = true;
        self.map.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.key);
        self.slot.complete(res.clone());
        res
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if !self.finished {
            self.map.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.key);
            self.slot.complete(Err("Sample fetch cancelled.".to_string()));
        }
    }
}

#[derive(Clone)]
pub struct SampleCache {
    cache_root: PathBuf,
    offline_only: bool,
    upstream_base: String,
    in_flight: Arc<Mutex<HashMap<String, Arc<InFlightFetch>>>>,
}

impl SampleCache {
    pub fn open_default() -> Self {
        let root = dirs::cache_dir().unwrap_or_else(|| PathBuf::from("/tmp")).join("algorave").join("samples");
        let offline_only = std::env::var("ALGORAVE_OFFLINE_SAMPLES").is_ok_and(|v| v == "1");
        Self {
            cache_root: root,
            offline_only,
            upstream_base: RAW_GITHUB.to_string(),
            in_flight: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    #[cfg(test)]
    pub fn for_test(cache_root: PathBuf, upstream_base: String, offline_only: bool) -> Self {
        Self { cache_root, offline_only, upstream_base, in_flight: Arc::new(Mutex::new(HashMap::new())) }
    }

    /// Look up a built-in embedded engine asset or manifest without allocating.
    pub fn resolve_embedded(raw_path: &str) -> Option<(&'static [u8], &'static str)> {
        let path = raw_path.split(['?', '#']).next().unwrap_or("/");
        match path {
            "/" | "/index.html" => Some((ENGINE_INDEX_HTML, "text/html; charset=utf-8")),
            "/engine.js" => Some((ENGINE_JS, "text/javascript; charset=utf-8")),
            "/superdough-worklets.js" => Some((WORKLET_JS, "text/javascript; charset=utf-8")),
            "/samples/manifests/dirt.json" => Some((MANIFEST_DIRT, "application/json")),
            "/samples/manifests/machines.json" => Some((MANIFEST_MACHINES, "application/json")),
            "/samples/manifests/piano.json" => Some((MANIFEST_PIANO, "application/json")),
            "/samples/manifests/aliases.json" => Some((MANIFEST_ALIASES, "application/json")),
            _ => None,
        }
    }

    /// Resolve a path under `algorave://app` (starting with `/`).
    pub fn resolve(&self, raw_path: &str) -> Result<AssetResponse, String> {
        if let Some((bytes, mime)) = Self::resolve_embedded(raw_path) {
            return Ok(AssetResponse { bytes: bytes.to_vec(), mime });
        }
        let path = raw_path.split(['?', '#']).next().unwrap_or("/");
        self.resolve_sample(path)
    }

    fn resolve_sample(&self, path: &str) -> Result<AssetResponse, String> {
        let Some(rest) = path.strip_prefix("/samples/") else {
            return Err(format!("Unknown asset path: {path}"));
        };
        let Some((pack, encoded_rel)) = rest.split_once('/') else {
            return Err(format!("Missing sample pack in {path}"));
        };
        let decoded_rel =
            percent_decode(encoded_rel).ok_or_else(|| "Invalid percent encoding in sample path".to_string())?;
        let safe_segments = sanitize_relative_segments(&decoded_rel)?;

        let upstream_prefix = match pack {
            "dirt" => format!("{}/tidalcycles/Dirt-Samples/{DIRT_SAMPLES_COMMIT}", self.upstream_base),
            "machines" => format!("{}/ritchse/tidal-drum-machines/{DRUM_MACHINES_COMMIT}/machines", self.upstream_base),
            "piano" => format!("{}/felixroos/dough-samples/{DOUGH_SAMPLES_COMMIT}/piano", self.upstream_base),
            _ => return Err(format!("Unknown sample pack: {pack}")),
        };

        let mut cache_path = self.cache_root.join(pack);
        for seg in &safe_segments {
            cache_path.push(seg);
        }
        let mime = audio_mime(&cache_path);

        if let Ok(cached) = fs::read(&cache_path)
            && !cached.is_empty()
        {
            return Ok(AssetResponse { bytes: cached, mime });
        }

        if self.offline_only {
            return Err(format!("Sample not cached locally (offline mode): {pack}/{decoded_rel}"));
        }

        let encoded_upstream_path =
            safe_segments.iter().map(|s| percent_encode_segment(s)).collect::<Vec<_>>().join("/");
        let url = format!("{upstream_prefix}/{encoded_upstream_path}");

        // Singleflight: coalesce concurrent fetches of the same sample URL onto one HTTP GET.
        let leader_slot = {
            let mut map = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = map.get(&url) {
                Err(Arc::clone(existing))
            } else {
                // Re-check disk cache under the singleflight lock in case a previous leader just landed it.
                if let Ok(cached) = fs::read(&cache_path)
                    && !cached.is_empty()
                {
                    return Ok(AssetResponse { bytes: cached, mime });
                }
                let slot = Arc::new(InFlightFetch::new());
                map.insert(url.clone(), Arc::clone(&slot));
                Ok(slot)
            }
        };

        let slot = match leader_slot {
            Ok(slot) => slot,
            Err(waiter) => return Ok(AssetResponse { bytes: waiter.wait()?, mime }),
        };
        let guard = InFlightGuard { map: Arc::clone(&self.in_flight), key: url.clone(), slot, finished: false };

        let label = format!("{pack}/{decoded_rel}");
        let res = fetch_sample_bytes(&url, &label).inspect(|bytes| {
            let _ = atomic_write(&cache_path, bytes);
        });
        let bytes = guard.finish(res)?;
        Ok(AssetResponse { bytes, mime })
    }
}

fn is_loopback_url(url: &str) -> bool {
    let rest = url.strip_prefix("http://").or_else(|| url.strip_prefix("https://")).unwrap_or(url);
    let authority = rest.split('/').next().unwrap_or("");
    let host = if let Some(ipv6) = authority.strip_prefix('[') {
        ipv6.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    };
    host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "::1"
}

fn fetch_sample_bytes(url: &str, label: &str) -> Result<Vec<u8>, String> {
    let agent = if is_loopback_url(url) { llm_http_agent() } else { sample_http_agent() };
    let mut last_err = String::new();
    for attempt in 0..=SAMPLE_FETCH_RETRIES {
        let req = agent.get(url).config().timeout_global(Some(SAMPLE_FETCH_TIMEOUT)).build();
        match req.call() {
            Ok(mut resp) => {
                let status = resp.status().as_u16();
                if status == 200 {
                    let mut bytes = Vec::new();
                    match resp.body_mut().as_reader().take(MAX_SAMPLE_BYTES + 1).read_to_end(&mut bytes) {
                        Ok(_) if bytes.len() as u64 > MAX_SAMPLE_BYTES => {
                            return Err("Sample exceeds size limit.".to_string());
                        }
                        Ok(_) => return Ok(bytes),
                        Err(e) => {
                            last_err = format!("Read sample {label}: {e}");
                        }
                    }
                } else {
                    last_err = format!("Upstream returned HTTP {status} for {label}");
                    let retryable = status == 429 || (500..600).contains(&status);
                    if !retryable || attempt == SAMPLE_FETCH_RETRIES {
                        return Err(last_err);
                    }
                    let delay = resp
                        .headers()
                        .get("retry-after")
                        .and_then(|v| v.to_str().ok())
                        .and_then(|s| s.trim().parse::<u64>().ok())
                        .map(|secs| Duration::from_secs(secs).min(MAX_RETRY_AFTER))
                        .unwrap_or_else(|| Duration::from_millis(200 * (attempt as u64 + 1)));
                    std::thread::sleep(delay);
                    continue;
                }
            }
            Err(e) => {
                last_err = format!("Failed fetching sample {label}: {e}");
            }
        }
        if attempt < SAMPLE_FETCH_RETRIES {
            std::thread::sleep(Duration::from_millis(200 * (attempt as u64 + 1)));
        }
    }
    Err(last_err)
}

fn sanitize_relative_segments(rel: &str) -> Result<Vec<String>, String> {
    if rel.is_empty() || rel.len() > 500 || rel.starts_with('/') || rel.contains('\\') {
        return Err("Unsafe sample path.".to_string());
    }
    let mut out = Vec::new();
    for seg in rel.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.chars().any(|c| c.is_control() || c == '\0') {
            return Err("Unsafe sample path segment.".to_string());
        }
        out.push(seg.to_string());
    }
    if out.is_empty() {
        return Err("Empty sample path.".to_string());
    }
    Ok(out)
}

fn audio_mime(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("wav") => "audio/wav",
        Some("mp3") => "audio/mpeg",
        Some("flac") => "audio/flac",
        Some("ogg") | Some("oga") => "audio/ogg",
        Some("m4a") | Some("mp4") => "audio/mp4",
        Some("json") => "application/json",
        _ => "application/octet-stream",
    }
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = from_hex(bytes[i + 1])?;
            let lo = from_hex(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn from_hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_encode_segment(seg: &str) -> String {
    let mut out = String::with_capacity(seg.len());
    for b in seg.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn serves_embedded_engine_and_manifests_offline() {
        let dir = TempDir::new().unwrap();
        let cache = SampleCache::for_test(dir.path().to_path_buf(), "http://127.0.0.1:1".into(), true);
        assert!(cache.resolve("/index.html").unwrap().bytes.len() > 50);
        assert!(cache.resolve("/engine.js").unwrap().bytes.len() > 50_000);
        assert!(cache.resolve("/superdough-worklets.js").unwrap().bytes.len() > 5_000);
        assert!(cache.resolve("/samples/manifests/dirt.json").unwrap().bytes.len() > 10_000);
        assert!(cache.resolve("/samples/manifests/machines.json").unwrap().bytes.len() > 10_000);
        assert!(cache.resolve("/samples/manifests/piano.json").unwrap().bytes.len() > 100);
        assert!(cache.resolve("/samples/manifests/aliases.json").unwrap().bytes.len() > 100);
    }

    #[test]
    fn rejects_path_traversal_and_unknown_packs() {
        let dir = TempDir::new().unwrap();
        let cache = SampleCache::for_test(dir.path().to_path_buf(), "http://127.0.0.1:1".into(), true);
        for bad in [
            "/samples/dirt/../etc/passwd",
            "/samples/dirt/%2e%2e/secret.wav",
            "/samples/dirt/a\\b.wav",
            "/samples/unknown/bd.wav",
            "/etc/passwd",
        ] {
            assert!(cache.resolve(bad).is_err(), "should reject {bad}");
        }
    }

    #[test]
    fn fetches_once_and_caches_sample_to_disk() {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let addr = server.server_addr().to_ip().unwrap();
        let handle = std::thread::spawn(move || {
            let req = server.recv().unwrap();
            let resp = tiny_http::Response::from_data(b"RIFFWAVEFAKE".to_vec());
            let _ = req.respond(resp);
        });

        let dir = TempDir::new().unwrap();
        let cache = SampleCache::for_test(dir.path().to_path_buf(), format!("http://{addr}"), false);
        let first = cache.resolve("/samples/dirt/bd/BT0A0A7.wav").unwrap();
        assert_eq!(first.bytes, b"RIFFWAVEFAKE");
        assert_eq!(first.mime, "audio/wav");
        handle.join().unwrap();

        // Second request must be served purely from disk cache even in offline mode.
        let offline = SampleCache::for_test(dir.path().to_path_buf(), "http://127.0.0.1:1".into(), true);
        let second = offline.resolve("/samples/dirt/bd/BT0A0A7.wav").unwrap();
        assert_eq!(second.bytes, b"RIFFWAVEFAKE");
    }

    #[test]
    fn singleflight_coalesces_concurrent_requests_for_same_sample() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = Arc::clone(&hits);
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let addr = server.server_addr().to_ip().unwrap();
        let handle = std::thread::spawn(move || {
            while let Ok(Some(req)) = server.recv_timeout(Duration::from_millis(300)) {
                hits_srv.fetch_add(1, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(60));
                let _ = req.respond(tiny_http::Response::from_data(b"SINGLEFLIGHT".to_vec()));
            }
        });

        let dir = TempDir::new().unwrap();
        let cache = SampleCache::for_test(dir.path().to_path_buf(), format!("http://{addr}"), false);
        let barrier = Arc::new(std::sync::Barrier::new(6));
        let workers: Vec<_> = (0..6)
            .map(|_| {
                let c = cache.clone();
                let b = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    b.wait();
                    c.resolve("/samples/dirt/bd/BT0A0A7.wav").unwrap().bytes
                })
            })
            .collect();

        for w in workers {
            assert_eq!(w.join().unwrap(), b"SINGLEFLIGHT");
        }
        handle.join().unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 1, "expected exactly one upstream fetch");
    }
}
