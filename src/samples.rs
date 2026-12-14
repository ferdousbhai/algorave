//! Local asset and commit-pinned Strudel sample server for the `algorave://app` URI scheme.
//!
//! Static engine assets (`index.html`, `engine.js`, `superdough-worklets.js`) and the four
//! sample manifests (`dirt.json`, `machines.json`, `piano.json`, `aliases.json`) are embedded
//! in the binary so the sound registry initializes instantaneously and offline.
//! Individual WAV/MP3/FLAC samples are fetched on demand from commit-pinned GitHub URLs and
//! cached atomically in `$XDG_CACHE_HOME/algorave/samples/`.

use crate::model::http_agent;
use crate::store::atomic_write;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const ORIGIN: &str = "algorave://app";

const DIRT_SAMPLES_COMMIT: &str = "c74fc80f8db8038f6a33648ffef5ac00a07ad402";
const DOUGH_SAMPLES_COMMIT: &str = "9eacfc86ec4393e68a463ff52b01c19cfaa77f38";
const DRUM_MACHINES_COMMIT: &str = "15eac73c5e878550f91d864a4863e014799403f1";
const RAW_GITHUB: &str = "https://raw.githubusercontent.com";

const MAX_SAMPLE_BYTES: u64 = 16 * 1024 * 1024;
const SAMPLE_FETCH_TIMEOUT: Duration = Duration::from_secs(20);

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

#[derive(Clone)]
pub struct SampleCache {
    cache_root: PathBuf,
    offline_only: bool,
    upstream_base: String,
}

impl SampleCache {
    pub fn open_default() -> Self {
        let root = dirs::cache_dir().unwrap_or_else(|| PathBuf::from("/tmp")).join("algorave").join("samples");
        let offline_only = std::env::var("ALGORAVE_OFFLINE_SAMPLES").is_ok_and(|v| v == "1");
        Self { cache_root: root, offline_only, upstream_base: RAW_GITHUB.to_string() }
    }

    #[cfg(test)]
    pub fn for_test(cache_root: PathBuf, upstream_base: String, offline_only: bool) -> Self {
        Self { cache_root, offline_only, upstream_base }
    }

    /// Resolve a path under `algorave://app` (starting with `/`).
    pub fn resolve(&self, raw_path: &str) -> Result<AssetResponse, String> {
        let path = raw_path.split(['?', '#']).next().unwrap_or("/");
        match path {
            "/" | "/index.html" => {
                Ok(AssetResponse { bytes: ENGINE_INDEX_HTML.to_vec(), mime: "text/html; charset=utf-8" })
            }
            "/engine.js" => Ok(AssetResponse { bytes: ENGINE_JS.to_vec(), mime: "text/javascript; charset=utf-8" }),
            "/superdough-worklets.js" => {
                Ok(AssetResponse { bytes: WORKLET_JS.to_vec(), mime: "text/javascript; charset=utf-8" })
            }
            "/samples/manifests/dirt.json" => {
                Ok(AssetResponse { bytes: MANIFEST_DIRT.to_vec(), mime: "application/json" })
            }
            "/samples/manifests/machines.json" => {
                Ok(AssetResponse { bytes: MANIFEST_MACHINES.to_vec(), mime: "application/json" })
            }
            "/samples/manifests/piano.json" => {
                Ok(AssetResponse { bytes: MANIFEST_PIANO.to_vec(), mime: "application/json" })
            }
            "/samples/manifests/aliases.json" => {
                Ok(AssetResponse { bytes: MANIFEST_ALIASES.to_vec(), mime: "application/json" })
            }
            _ => self.resolve_sample(path),
        }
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

        let agent = http_agent(SAMPLE_FETCH_TIMEOUT);
        let mut resp =
            agent.get(&url).call().map_err(|e| format!("Failed fetching sample {pack}/{decoded_rel}: {e}"))?;
        let status = resp.status().as_u16();
        if status != 200 {
            return Err(format!("Upstream returned HTTP {status} for {pack}/{decoded_rel}"));
        }
        let mut bytes = Vec::new();
        resp.body_mut()
            .as_reader()
            .take(MAX_SAMPLE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("Read sample {pack}/{decoded_rel}: {e}"))?;
        if bytes.len() as u64 > MAX_SAMPLE_BYTES {
            return Err("Sample exceeds size limit.".to_string());
        }

        let _ = atomic_write(&cache_path, &bytes);
        Ok(AssetResponse { bytes, mime })
    }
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
}
