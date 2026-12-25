//! Local OpenAI-compatible model discovery matching Ghost & Lastbook:
//! 1. `ALGORAVE_LLM_URL` explicit override (or disable via `none`/`off`/`0`)
//! 2. `omarchy-local-ai` (`~/.local/state/omarchy/agent-local/{status,network}.json`,
//!    pinned `~/.config/omarchy/defaults/local-model`, with `start` + RAII `hold`)
//! 3. `LITERT_LM_BASE_URL` (default `http://127.0.0.1:9379/v1`, LiteRT-LM on macOS/ANE)
//! 4. `LLAMA_BASE_URL`
//! 5. Local loopback defaults (`127.0.0.1:9379`, `127.0.0.1:9931`, `127.0.0.1:8080`)
//!
//! Decision-only servers (whose `/v1/models` `output_modalities` lack `text`/`chat`) are skipped.

use crate::http;
use crate::xdg;
use serde_json::Value;
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const DEFAULT_CONTEXT_WINDOW: u64 = 32_768;
const DEFAULT_LITERT_LM_URL: &str = "http://127.0.0.1:9379/v1";
const DEFAULT_LLAMA_INKLING_URL: &str = "http://127.0.0.1:9931/v1";
const DEFAULT_LLAMA_FALLBACK_URL: &str = "http://127.0.0.1:8080/v1";
const DISABLED_VALUES: &[&str] = &["none", "off", "false", "0", "disabled"];
const TCP_PROBE_TIMEOUT: Duration = Duration::from_millis(150);
const HTTP_PROBE_TIMEOUT: Duration = Duration::from_millis(800);
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub const SAMPLE_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
pub const LLM_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
pub const LLM_IDLE_READ_TIMEOUT: Duration = Duration::from_secs(120);
pub const LLM_WRITE_TIMEOUT: Duration = Duration::from_secs(15);
// Defensive memory bounds for local/proxy OpenAI JSON replies (matching MAX_SAMPLE_BYTES in samples.rs).
pub const MAX_MODELS_RESPONSE_BYTES: u64 = 16 * 1024 * 1024;
pub const MAX_CHAT_RESPONSE_BYTES: u64 = 16 * 1024 * 1024;

/// Reads a UTF-8 HTTP response body up to `max_bytes`, failing visibly on overflow
/// instead of silently truncating JSON mid-stream.
pub fn read_bounded_utf8(mut reader: impl Read, max_bytes: u64, label: &str) -> Result<String, String> {
    let mut bytes = Vec::new();
    reader.by_ref().take(max_bytes.saturating_add(1)).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > max_bytes {
        return Err(format!("{label} exceeded {max_bytes}-byte limit"));
    }
    String::from_utf8(bytes).map_err(|e| format!("{label} is not valid UTF-8: {e}"))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelSource {
    OmarchyLocal { recipe: String, active: bool },
    OmarchyPaired { recipe: String },
    LocalServer,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredModel {
    pub url: String,
    pub api_key: Option<String>,
    pub model_id: String,
    pub display_name: String,
    pub context: u64,
    pub source: ModelSource,
}

impl DiscoveredModel {
    pub fn is_inkling(&self) -> bool {
        self.model_id.to_ascii_lowercase().contains("inkling")
            || self.display_name.to_ascii_lowercase().contains("inkling")
    }

    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub fn badge_label(&self) -> String {
        match &self.source {
            ModelSource::OmarchyLocal { active: false, .. } => format!("{} (idle)", self.display_name),
            ModelSource::OmarchyPaired { .. } => format!("{} (paired)", self.display_name),
            _ => self.display_name.clone(),
        }
    }
}

/// Keeps an `omarchy-local-ai` model held as in-use for the duration of an agent turn
/// via a shared `flock(LOCK_SH)` on `$HOME/.local/state/omarchy/agent-local/holds/<rid>`.
/// Dropping closes the file descriptor (never unlinking the hold file) so the kernel
/// releases the shared lock immediately and automatically on crash.
pub struct ModelHold {
    _file: Option<File>,
}

impl ModelHold {
    pub fn none() -> Self {
        Self { _file: None }
    }

    fn acquire_in(home: &Path, recipe: &str) -> Self {
        Self { _file: acquire_hold_file(home, recipe) }
    }
}

fn is_valid_recipe_id(rid: &str) -> bool {
    !rid.is_empty()
        && rid
            .split(['.', '-'])
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()))
}

fn acquire_hold_file(home: &Path, recipe: &str) -> Option<File> {
    if !is_valid_recipe_id(recipe) {
        return None;
    }
    let holds_dir = home.join(".local/state/omarchy/agent-local/holds");
    fs::create_dir_all(&holds_dir).ok()?;
    let file = OpenOptions::new().create(true).append(true).open(holds_dir.join(recipe)).ok()?;
    file.lock_shared().ok()?;
    Some(file)
}

#[derive(Clone, Debug)]
pub struct ModelLocator {
    home: PathBuf,
    omarchy_cmd: String,
    explicit_url: Option<String>,
    explicit_model: Option<String>,
    explicit_key: Option<String>,
    litert_lm_base_url: Option<String>,
    litert_lm_api_key: Option<String>,
    llama_base_url: Option<String>,
    llama_api_key: Option<String>,
    probe_defaults: bool,
}

impl ModelLocator {
    pub fn from_env() -> Self {
        Self {
            home: xdg::home_dir().unwrap_or_else(|| PathBuf::from("/")),
            omarchy_cmd: "omarchy-local-ai".to_string(),
            explicit_url: env::var("ALGORAVE_LLM_URL").ok(),
            explicit_model: env::var("ALGORAVE_LLM_MODEL").ok(),
            explicit_key: env::var("ALGORAVE_LLM_API_KEY").ok(),
            litert_lm_base_url: env::var("LITERT_LM_BASE_URL").ok(),
            litert_lm_api_key: env::var("LITERT_LM_API_KEY").ok(),
            llama_base_url: env::var("LLAMA_BASE_URL").ok(),
            llama_api_key: env::var("LLAMA_API_KEY").ok(),
            probe_defaults: true,
        }
    }

    #[cfg(test)]
    pub fn for_test(home: PathBuf, omarchy_cmd: String) -> Self {
        Self {
            home,
            omarchy_cmd,
            explicit_url: None,
            explicit_model: None,
            explicit_key: None,
            litert_lm_base_url: None,
            litert_lm_api_key: None,
            llama_base_url: None,
            llama_api_key: None,
            probe_defaults: false,
        }
    }

    #[cfg(test)]
    pub fn with_explicit_url(mut self, url: impl Into<String>) -> Self {
        self.explicit_url = Some(url.into());
        self
    }

    #[cfg(test)]
    pub fn with_litert_lm_base_url(mut self, url: impl Into<String>) -> Self {
        self.litert_lm_base_url = Some(url.into());
        self
    }

    #[cfg(test)]
    pub fn with_litert_lm_api_key(mut self, key: impl Into<String>) -> Self {
        self.litert_lm_api_key = Some(key.into());
        self
    }

    #[cfg(test)]
    pub fn with_llama_base_url(mut self, url: impl Into<String>) -> Self {
        self.llama_base_url = Some(url.into());
        self
    }

    /// Fast, non-intrusive probe used by the header status pill and before starting a turn.
    pub fn discover(&self) -> Result<DiscoveredModel, String> {
        let want_model = self.explicit_model.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let explicit_key = self.explicit_key.as_deref().and_then(valid_key);
        let litert_key = explicit_key.clone().or_else(|| self.litert_lm_api_key.as_deref().and_then(valid_key));
        let llama_key = explicit_key.clone().or_else(|| self.llama_api_key.as_deref().and_then(valid_key));

        if let Some(raw) = self.explicit_url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            if is_disabled(raw) {
                return Err("Local AI DJ is disabled via ALGORAVE_LLM_URL.".to_string());
            }
            let base = normalize_v1_url(raw);
            return probe_openai_server(&base, llama_key.or(litert_key), want_model)
                .map_err(|why| format!("Could not reach ALGORAVE_LLM_URL ({base}): {why}"));
        }

        if let Some(omarchy) = self.discover_omarchy_local_ai() {
            return Ok(omarchy);
        }

        let mut candidates: Vec<(String, Option<String>)> = Vec::new();
        let mut push_candidate = |url: &str, key: Option<String>| {
            let norm = normalize_v1_url(url);
            if !candidates.iter().any(|(u, _)| u == &norm) {
                candidates.push((norm, key));
            }
        };

        let mut litert_disabled = false;
        if let Some(raw) = self.litert_lm_base_url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            if is_disabled(raw) {
                litert_disabled = true;
            } else {
                push_candidate(raw, litert_key.clone());
            }
        }
        let mut llama_disabled = false;
        if let Some(raw) = self.llama_base_url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            if is_disabled(raw) {
                llama_disabled = true;
            } else {
                push_candidate(raw, llama_key.clone());
            }
        }
        if self.probe_defaults {
            #[cfg(target_os = "macos")]
            {
                if !litert_disabled {
                    push_candidate(DEFAULT_LITERT_LM_URL, litert_key.clone());
                }
                if !llama_disabled {
                    push_candidate(DEFAULT_LLAMA_INKLING_URL, llama_key.clone());
                    push_candidate(DEFAULT_LLAMA_FALLBACK_URL, llama_key.clone());
                }
            }
            #[cfg(not(target_os = "macos"))]
            {
                if !llama_disabled {
                    push_candidate(DEFAULT_LLAMA_INKLING_URL, llama_key.clone());
                }
                if !litert_disabled {
                    push_candidate(DEFAULT_LITERT_LM_URL, litert_key.clone());
                }
                if !llama_disabled {
                    push_candidate(DEFAULT_LLAMA_FALLBACK_URL, llama_key.clone());
                }
            }
        }

        let mut saw_decision_only = false;
        let mut last_err = None;
        for (base, key) in &candidates {
            match probe_openai_server(base, key.clone(), want_model) {
                Ok(model) => return Ok(model),
                Err(why) => {
                    if why.contains("decision-only") {
                        saw_decision_only = true;
                    }
                    last_err = Some(why);
                }
            }
        }

        if saw_decision_only {
            return Err(
                "Only a decision-only model server was found; start a chat model (e.g. LiteRT-LM on 127.0.0.1:9379, `omarchy models use best text`, or Inkling on 127.0.0.1:9931)."
                    .to_string(),
            );
        }
        let detail = last_err.map(|e| format!(" ({e})")).unwrap_or_default();
        #[cfg(target_os = "macos")]
        {
            Err(format!(
                "No local chat model found. Start `litert-lm serve --host 127.0.0.1 --port 9379` or a local OpenAI-compatible server (or set ALGORAVE_LLM_URL){detail}."
            ))
        }
        #[cfg(not(target_os = "macos"))]
        {
            Err(format!(
                "No local chat model found. Run `omarchy models use best text` or start a local llama-server on 127.0.0.1:9931 or LiteRT-LM on 127.0.0.1:9379{detail}."
            ))
        }
    }

    /// Resolve a ready endpoint, starting & holding an `omarchy-local-ai` local model when needed.
    pub fn acquire(&self, on_loading: &mut dyn FnMut(&str)) -> Result<(DiscoveredModel, ModelHold), String> {
        let mut model = self.discover()?;
        if let ModelSource::OmarchyLocal { ref recipe, active } = model.source {
            let recipe = recipe.clone();
            if !active {
                on_loading(&format!("Starting {}…", model.display_name));
                let out = Command::new(&self.omarchy_cmd)
                    .args(["start", &recipe])
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .output()
                    .map_err(|e| format!("Could not run {}: {e}", self.omarchy_cmd))?;
                if !out.status.success() {
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    let why = stderr
                        .lines()
                        .chain(stdout.lines())
                        .rev()
                        .find(|l| !l.trim().is_empty())
                        .unwrap_or("start failed");
                    return Err(format!("Omarchy model {} did not start: {}", model.display_name, why.trim()));
                }
                if let Some(refreshed) = self.discover_omarchy_local_ai() {
                    model = refreshed;
                }
            }
            let hold = ModelHold::acquire_in(&self.home, &recipe);
            return Ok((model, hold));
        }
        Ok((model, ModelHold::none()))
    }

    fn discover_omarchy_local_ai(&self) -> Option<DiscoveredModel> {
        let state_dir = self.home.join(".local/state/omarchy/agent-local");
        let config_dir = self.home.join(".config/omarchy/agent-local");
        let pinned_path = self.home.join(".config/omarchy/defaults/local-model");

        let pinned = fs::read_to_string(&pinned_path).ok().map(|s| s.trim().to_string()).unwrap_or_default();
        let status = read_json(&state_dir.join("status.json"));
        let network = read_json(&state_dir.join("network.json"));

        if pinned.contains('/') {
            return resolve_remote_model(&pinned, network.as_ref()?, &config_dir);
        }

        if let Some(status_val) = status.as_ref()
            && let Some(models) = status_val.get("models").and_then(Value::as_object)
        {
            let pick = |recipe: &str| {
                models.get(recipe).and_then(|entry| build_local_omarchy_model(recipe, entry, &config_dir))
            };
            let all = || models.iter().filter_map(|(r, e)| build_local_omarchy_model(r, e, &config_dir));

            if !pinned.is_empty()
                && let Some(m) = pick(&pinned)
            {
                return Some(m);
            }
            if let Some(last) = status_val.get("last").and_then(Value::as_str)
                && let Some(m) = pick(last)
            {
                return Some(m);
            }
            if let Some(active) = all().find(|m| matches!(m.source, ModelSource::OmarchyLocal { active: true, .. })) {
                return Some(active);
            }
            if let Some(first) = all().next() {
                return Some(first);
            }
        }

        if let Some(net_val) = network.as_ref()
            && let Some(models) = net_val.get("models").and_then(Value::as_object)
        {
            for recipe in models.keys() {
                if recipe.contains('/')
                    && let Some(m) = resolve_remote_model(recipe, net_val, &config_dir)
                {
                    return Some(m);
                }
            }
        }

        None
    }
}

fn build_local_omarchy_model(recipe: &str, entry: &Value, config_dir: &Path) -> Option<DiscoveredModel> {
    let kind = entry.get("kind").and_then(Value::as_str).unwrap_or("text");
    let unit = entry.get("unit").and_then(Value::as_str).unwrap_or_default();
    if kind != "text" || matches!(unit, "installing" | "removing") {
        return None;
    }
    let context = entry.get("ctx").and_then(Value::as_u64)?;
    let endpoint = entry.get("endpoint").and_then(Value::as_str)?.trim();
    if endpoint.is_empty() {
        return None;
    }
    let name = entry.get("name").and_then(Value::as_str).unwrap_or(recipe).to_string();
    let api_key = read_key(&config_dir.join("key")).filter(|k| k != "none");
    Some(DiscoveredModel {
        url: normalize_v1_url(endpoint),
        api_key,
        model_id: recipe.to_string(),
        display_name: name,
        context,
        source: ModelSource::OmarchyLocal { recipe: recipe.to_string(), active: unit == "active" },
    })
}

fn resolve_remote_model(full_recipe: &str, network: &Value, config_dir: &Path) -> Option<DiscoveredModel> {
    let (host, recipe) = full_recipe.split_once('/')?;
    let entry = network.get("models")?.get(full_recipe)?;
    if entry.get("kind").and_then(Value::as_str).unwrap_or("text") != "text" {
        return None;
    }
    let context = entry.get("ctx").and_then(Value::as_u64)?;
    let endpoint = entry.get("endpoint").and_then(Value::as_str)?.trim();
    if endpoint.is_empty() {
        return None;
    }
    let remote_meta = read_json(&config_dir.join("remotes").join(format!("{host}.json")));
    let keyless = remote_meta.as_ref().and_then(|m| m.get("keyless")).and_then(Value::as_bool).unwrap_or(false);
    let api_key = if keyless {
        None
    } else {
        let key = read_key(&config_dir.join("remotes").join(format!("{host}.key")))?;
        Some(key)
    };
    let name = entry.get("name").and_then(Value::as_str).unwrap_or(recipe).to_string();
    Some(DiscoveredModel {
        url: normalize_v1_url(endpoint),
        api_key,
        model_id: recipe.to_string(),
        display_name: name,
        context,
        source: ModelSource::OmarchyPaired { recipe: full_recipe.to_string() },
    })
}

fn probe_openai_server(
    base_url: &str,
    api_key: Option<String>,
    want_model: Option<&str>,
) -> Result<DiscoveredModel, String> {
    let models_url = format!("{}/models", base_url.trim_end_matches('/'));
    let auth_header = api_key.as_deref().map(|key| format!("Bearer {key}"));
    let mut headers: Vec<(&str, &str)> = vec![("Accept", "application/json")];
    if let Some(auth) = auth_header.as_deref() {
        headers.push(("Authorization", auth));
    }
    let resp = http::get_pooled(
        &models_url,
        &headers,
        http::Timeouts {
            connect: Some(TCP_PROBE_TIMEOUT),
            read: Some(HTTP_PROBE_TIMEOUT),
            write: Some(HTTP_PROBE_TIMEOUT),
            deadline: Some(Instant::now() + HTTP_PROBE_TIMEOUT),
        },
        false,
        MAX_MODELS_RESPONSE_BYTES,
    )
    .map_err(|e| e.to_string())?;
    let body = String::from_utf8(resp.body).map_err(|e| format!("/models response is not valid UTF-8: {e}"))?;

    let payload: Value = serde_json::from_str(&body).map_err(|_| "invalid /models JSON".to_string())?;
    let items = payload
        .get("data")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .or_else(|| payload.get("models").and_then(Value::as_array))
        .ok_or_else(|| "no models reported".to_string())?;

    let chat_models: Vec<(String, String, u64)> = items
        .iter()
        .filter(|entry| is_chat_model(entry))
        .filter_map(|entry| {
            let id = entry
                .get("id")
                .or_else(|| entry.get("name"))
                .or_else(|| entry.get("model"))
                .and_then(Value::as_str)?
                .trim()
                .to_string();
            if id.is_empty() {
                return None;
            }
            let display = entry
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&id)
                .to_string();
            let ctx = extract_context_window(entry).unwrap_or(DEFAULT_CONTEXT_WINDOW);
            Some((id, display, ctx))
        })
        .collect();

    if chat_models.is_empty() {
        return Err("decision-only model server".to_string());
    }

    let chosen = if let Some(wanted) = want_model {
        chat_models
            .iter()
            .find(|(id, name, _)| id == wanted || name == wanted)
            .cloned()
            .ok_or_else(|| format!("model \"{wanted}\" not offered by {base_url}"))?
    } else {
        chat_models[0].clone()
    };

    Ok(DiscoveredModel {
        url: base_url.to_string(),
        api_key,
        model_id: chosen.0,
        display_name: chosen.1,
        context: chosen.2,
        source: ModelSource::LocalServer,
    })
}

fn is_chat_model(entry: &Value) -> bool {
    let mods = entry
        .get("architecture")
        .and_then(|a| a.get("output_modalities"))
        .or_else(|| entry.get("output_modalities"))
        .and_then(Value::as_array);
    if let Some(arr) = mods
        && !arr.is_empty()
    {
        return arr.iter().filter_map(Value::as_str).any(|m| {
            let lower = m.to_ascii_lowercase();
            lower == "text" || lower == "chat"
        });
    }
    true
}

fn extract_context_window(entry: &Value) -> Option<u64> {
    entry
        .get("meta")
        .and_then(|m| m.get("n_ctx"))
        .and_then(Value::as_u64)
        .or_else(|| entry.get("n_ctx").and_then(Value::as_u64))
        .or_else(|| entry.get("contextWindow").and_then(Value::as_u64))
        .or_else(|| entry.get("meta").and_then(|m| m.get("n_ctx_train")).and_then(Value::as_u64))
        .filter(|&c| c >= 1024)
}

pub fn normalize_v1_url(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    let with_scheme = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else {
        format!("http://{trimmed}")
    };
    let after_scheme =
        with_scheme.strip_prefix("https://").or_else(|| with_scheme.strip_prefix("http://")).unwrap_or(&with_scheme);
    if !after_scheme.contains('/') { format!("{with_scheme}/v1") } else { with_scheme }
}

fn is_disabled(raw: &str) -> bool {
    DISABLED_VALUES.iter().any(|v| raw.eq_ignore_ascii_case(v))
}

fn valid_key(raw: &str) -> Option<String> {
    let t = raw.trim();
    (!t.is_empty() && !t.chars().any(char::is_control)).then(|| t.to_string())
}

fn read_key(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    valid_key(&text)
}

fn read_json(path: &Path) -> Option<Value> {
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::TestHttpServer;
    use crate::private_file::TempDir;
    use serde_json::json;

    #[test]
    fn normalizes_urls_to_v1() {
        assert_eq!(normalize_v1_url("http://127.0.0.1:9931"), "http://127.0.0.1:9931/v1");
        assert_eq!(normalize_v1_url("http://127.0.0.1:9931/v1/"), "http://127.0.0.1:9931/v1");
        assert_eq!(normalize_v1_url("127.0.0.1:8080"), "http://127.0.0.1:8080/v1");
        assert_eq!(
            normalize_v1_url("https://spark.tail.ts.net/local-ai/big/v1"),
            "https://spark.tail.ts.net/local-ai/big/v1"
        );
    }

    #[test]
    fn discovers_omarchy_local_ai_models_and_skips_image_or_installing() {
        let dir = TempDir::new().unwrap();
        let state = dir.path().join(".local/state/omarchy/agent-local");
        let cfg = dir.path().join(".config/omarchy/agent-local");
        fs::create_dir_all(&state).unwrap();
        fs::create_dir_all(&cfg).unwrap();
        fs::write(cfg.join("key"), "secret-key\n").unwrap();
        fs::write(
            state.join("status.json"),
            json!({
                "models": {
                    "img": { "kind": "image", "name": "Img", "ctx": null, "endpoint": "http://127.0.0.1:11435/v1", "unit": "active" },
                    "busy": { "kind": "text", "name": "Busy", "ctx": 32768, "endpoint": "http://127.0.0.1:11436/v1", "unit": "installing" },
                    "qwen": { "kind": "text", "name": "Qwen 3", "ctx": 65536, "endpoint": "http://127.0.0.1:11437/v1", "unit": "active" }
                },
                "last": "img"
            })
            .to_string(),
        )
        .unwrap();

        let loc = ModelLocator::for_test(dir.path().to_path_buf(), "/bin/true".to_string());
        let found = loc.discover().unwrap();
        assert_eq!(found.model_id, "qwen");
        assert_eq!(found.display_name, "Qwen 3");
        assert_eq!(found.context, 65536);
        assert_eq!(found.api_key.as_deref(), Some("secret-key"));
        assert_eq!(found.source, ModelSource::OmarchyLocal { recipe: "qwen".into(), active: true });
    }

    #[test]
    fn probes_mock_openai_server_and_skips_decision_only() {
        let server = TestHttpServer::new();
        let addr = server.addr();
        let handle = std::thread::spawn(move || {
            for idx in 0..2 {
                let req = server.recv();
                let body = if idx == 0 {
                    json!({
                        "data": [{
                            "id": "ghost-decision-0.8b",
                            "architecture": { "output_modalities": ["decisions"] }
                        }]
                    })
                } else {
                    json!({
                        "data": [{
                            "id": "inkling-2-mini",
                            "architecture": { "output_modalities": ["text"] },
                            "meta": { "n_ctx": 32768 }
                        }]
                    })
                };
                req.respond(200, "application/json", body.to_string().as_bytes());
            }
        });

        let dir = TempDir::new().unwrap();
        let url = format!("http://{addr}");
        let loc = ModelLocator::for_test(dir.path().to_path_buf(), "/bin/true".to_string()).with_llama_base_url(&url);

        let err = loc.discover().unwrap_err();
        assert!(err.contains("decision-only"), "expected decision-only error, got: {err}");

        let ok = loc.discover().unwrap();
        assert_eq!(ok.model_id, "inkling-2-mini");
        assert!(ok.is_inkling());
        assert_eq!(ok.context, 32768);
        handle.join().unwrap();
    }

    #[test]
    fn read_bounded_utf8_reports_overflow_visibly_instead_of_truncating() {
        assert_eq!(read_bounded_utf8("hello".as_bytes(), 5, "test body").unwrap(), "hello");
        // Overflow even when max_bytes falls inside a multi-byte UTF-8 character.
        let err = read_bounded_utf8("aé".as_bytes(), 2, "test body").unwrap_err();
        assert!(err.contains("exceeded 2-byte limit"), "unexpected error: {err}");
    }

    #[test]
    fn probes_large_models_catalog_above_one_mib() {
        let server = TestHttpServer::new();
        let addr = server.addr();
        let handle = std::thread::spawn(move || {
            let req = server.recv();
            let mut models = Vec::with_capacity(6_000);
            for idx in 0..6_000 {
                models.push(json!({
                    "id": format!("router/model-{idx:05}-with-long-metadata-entry"),
                    "architecture": { "output_modalities": ["text"] },
                    "description": "x".repeat(160),
                    "meta": { "n_ctx": 32768 }
                }));
            }
            let body = json!({ "data": models }).to_string();
            assert!(body.len() > 1_048_576, "test payload should exceed old 1 MiB cap");
            req.respond(200, "application/json", body.as_bytes());
        });

        let dir = TempDir::new().unwrap();
        let url = format!("http://{addr}");
        let loc = ModelLocator::for_test(dir.path().to_path_buf(), "/bin/true".to_string()).with_explicit_url(&url);
        let found = loc.discover().unwrap();
        assert_eq!(found.model_id, "router/model-00000-with-long-metadata-entry");
        handle.join().unwrap();
    }

    #[test]
    fn direct_flock_hold_matches_omarchy_local_ai_abi() {
        let dir = TempDir::new().unwrap();
        let hold_path = dir.path().join(".local/state/omarchy/agent-local/holds/qwen3.5-9b");

        // Reject malformed recipe IDs that could traverse outside holds/.
        assert!(!is_valid_recipe_id("../escape"));
        assert!(!is_valid_recipe_id(""));
        assert!(!is_valid_recipe_id("BadCase"));
        assert!(is_valid_recipe_id("qwen3.5-9b"));

        let hold = ModelHold::acquire_in(dir.path(), "qwen3.5-9b");
        assert!(hold._file.is_some());
        assert!(hold_path.exists());

        // Exclusive non-blocking lock (as used by `omarchy models stop --unless-used`) must block.
        let probe_ex = OpenOptions::new().create(true).append(true).open(&hold_path).unwrap();
        assert!(matches!(probe_ex.try_lock(), Err(fs::TryLockError::WouldBlock)));

        // Another shared lock (second app using the same model) must succeed.
        let probe_sh = OpenOptions::new().create(true).append(true).open(&hold_path).unwrap();
        probe_sh.try_lock_shared().unwrap();
        drop(probe_sh);

        // Dropping ModelHold releases LOCK_SH without unlinking the hold file.
        drop(hold);
        assert!(hold_path.exists());
        probe_ex.try_lock().unwrap();
    }

    #[test]
    fn discovers_litert_lm_endpoint_and_falls_back_to_llama_when_disabled() {
        let litert = TestHttpServer::new();
        let litert_addr = litert.addr();
        let litert_handle = std::thread::spawn(move || {
            let req = litert.recv();
            assert_eq!(req.header("authorization"), Some("Bearer litert-secret"));
            let body = json!({
                "data": [{
                    "id": "gemma-4-e2b-it",
                    "name": "Gemma 4 E2B (LiteRT-LM)",
                    "architecture": { "output_modalities": ["text"] },
                    "meta": { "n_ctx": 32768 }
                }]
            });
            req.respond(200, "application/json", body.to_string().as_bytes());
        });

        let llama = TestHttpServer::new();
        let llama_addr = llama.addr();
        let llama_handle = std::thread::spawn(move || {
            let req = llama.recv();
            let body = json!({
                "data": [{
                    "id": "llama-local",
                    "architecture": { "output_modalities": ["text"] }
                }]
            });
            req.respond(200, "application/json", body.to_string().as_bytes());
        });

        let dir = TempDir::new().unwrap();
        let loc = ModelLocator::for_test(dir.path().to_path_buf(), "/bin/true".to_string())
            .with_litert_lm_base_url(format!("http://{litert_addr}"))
            .with_litert_lm_api_key("litert-secret")
            .with_llama_base_url(format!("http://{llama_addr}"));
        let found = loc.discover().unwrap();
        assert_eq!(found.model_id, "gemma-4-e2b-it");
        assert_eq!(found.display_name, "Gemma 4 E2B (LiteRT-LM)");
        assert_eq!(found.api_key.as_deref(), Some("litert-secret"));
        litert_handle.join().unwrap();

        // LITERT_LM_BASE_URL=none skips LiteRT-LM cleanly and discovers LLAMA_BASE_URL.
        let loc_skip = ModelLocator::for_test(dir.path().to_path_buf(), "/bin/true".to_string())
            .with_litert_lm_base_url("none")
            .with_llama_base_url(format!("http://{llama_addr}"));
        let fallback = loc_skip.discover().unwrap();
        assert_eq!(fallback.model_id, "llama-local");
        llama_handle.join().unwrap();
    }
}
