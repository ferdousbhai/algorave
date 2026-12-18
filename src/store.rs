//! Atomic local persistence for saved user patterns and studio preferences.

use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct SavedPattern {
    pub id: String,
    pub title: String,
    pub code: String,
    pub updated_at: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct AmbientSettings {
    pub rain: f64,
    pub brown: f64,
    pub pink: f64,
    pub white: f64,
}

impl Default for AmbientSettings {
    fn default() -> Self {
        Self { rain: 0.0, brown: 0.0, pink: 0.0, white: 0.0 }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum DjBackend {
    #[default]
    Auto,
    Local,
    Cloud,
}

impl DjBackend {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Local => "local",
            Self::Cloud => "cloud",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct StudioPrefs {
    #[serde(default = "default_true")]
    pub auto_evolve: bool,
    #[serde(default)]
    pub dj_backend: DjBackend,
    #[serde(default = "default_gain")]
    pub master_gain: f64,
    #[serde(default)]
    pub ambient: AmbientSettings,
    #[serde(default)]
    pub last_title: String,
    #[serde(default)]
    pub last_code: String,
    #[serde(default)]
    pub last_vibe: String,
}

fn default_true() -> bool {
    true
}

fn default_gain() -> f64 {
    0.9
}

impl Default for StudioPrefs {
    fn default() -> Self {
        Self {
            auto_evolve: true,
            dj_backend: DjBackend::Auto,
            master_gain: 0.9,
            ambient: AmbientSettings::default(),
            last_title: String::new(),
            last_code: String::new(),
            last_vibe: String::new(),
        }
    }
}

#[derive(Clone)]
pub struct Store {
    data_dir: PathBuf,
}

impl Store {
    pub fn open_default() -> Self {
        let base = dirs::data_local_dir().unwrap_or_else(|| PathBuf::from(".")).join("algorave");
        Self { data_dir: base }
    }

    #[cfg(test)]
    pub fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }

    fn library_path(&self) -> PathBuf {
        self.data_dir.join("library.json")
    }

    fn prefs_path(&self) -> PathBuf {
        self.data_dir.join("session.json")
    }

    pub fn load_library(&self) -> Vec<SavedPattern> {
        let Ok(raw) = fs::read_to_string(self.library_path()) else {
            return Vec::new();
        };
        let mut items: Vec<SavedPattern> = serde_json::from_str(&raw).unwrap_or_default();
        items.sort_by_key(|a| std::cmp::Reverse(a.updated_at));
        items
    }

    pub fn save_pattern(&self, title: &str, code: &str) -> Result<SavedPattern, String> {
        let clean_code = code.trim();
        if clean_code.is_empty() {
            return Err("Cannot save an empty pattern.".to_string());
        }
        let clean_title = title.trim();
        let final_title = if clean_title.is_empty() { "Untitled Pattern" } else { clean_title };
        let now = unix_millis();
        let mut items = self.load_library();

        if let Some(existing) = items.iter_mut().find(|p| p.title.eq_ignore_ascii_case(final_title)) {
            existing.title = final_title.to_string();
            existing.code = clean_code.to_string();
            existing.updated_at = now;
            let saved = existing.clone();
            items.sort_by_key(|a| std::cmp::Reverse(a.updated_at));
            self.write_library(&items)?;
            return Ok(saved);
        }

        let item = SavedPattern {
            id: format!("pat-{now}"),
            title: final_title.to_string(),
            code: clean_code.to_string(),
            updated_at: now,
        };
        items.insert(0, item.clone());
        self.write_library(&items)?;
        Ok(item)
    }

    pub fn delete_pattern(&self, id: &str) -> Result<Option<SavedPattern>, String> {
        let mut items = self.load_library();
        let Some(pos) = items.iter().position(|p| p.id == id) else {
            return Ok(None);
        };
        let removed = items.remove(pos);
        self.write_library(&items)?;
        Ok(Some(removed))
    }

    pub fn restore_pattern(&self, item: SavedPattern) -> Result<(), String> {
        let mut items = self.load_library();
        items.retain(|p| p.id != item.id);
        items.push(item);
        items.sort_by_key(|a| std::cmp::Reverse(a.updated_at));
        self.write_library(&items)
    }

    fn write_library(&self, items: &[SavedPattern]) -> Result<(), String> {
        let encoded = serde_json::to_vec_pretty(items).map_err(|e| e.to_string())?;
        atomic_write(&self.library_path(), &encoded)
    }

    pub fn load_prefs(&self) -> StudioPrefs {
        let Ok(raw) = fs::read_to_string(self.prefs_path()) else {
            return StudioPrefs::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    pub fn save_prefs(&self, prefs: &StudioPrefs) -> Result<(), String> {
        let encoded = serde_json::to_vec_pretty(prefs).map_err(|e| e.to_string())?;
        atomic_write(&self.prefs_path(), &encoded)
    }
}

struct PrefsWriterState {
    pending: Option<StudioPrefs>,
    writing: bool,
}

/// Serializes off-UI-thread preference saves and coalesces rapid updates while
/// guaranteeing synchronous flushes (e.g. on window close) never race a background write.
pub struct PrefsWriter {
    store: Store,
    state: Mutex<PrefsWriterState>,
    idle: Condvar,
}

impl PrefsWriter {
    pub fn new(store: Store) -> Arc<Self> {
        Arc::new(Self {
            store,
            state: Mutex::new(PrefsWriterState { pending: None, writing: false }),
            idle: Condvar::new(),
        })
    }

    pub fn save_async(self: &Arc<Self>, prefs: StudioPrefs) {
        let should_spawn = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.pending = Some(prefs);
            if st.writing {
                false
            } else {
                st.writing = true;
                true
            }
        };
        if should_spawn {
            self.spawn_drain();
        }
    }

    pub fn save_sync(self: &Arc<Self>, prefs: &StudioPrefs) -> Result<(), String> {
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.pending = None;
            st = self.idle.wait_while(st, |s| s.writing).unwrap_or_else(|e| e.into_inner());
            st.writing = true;
        }
        let res = self.store.save_prefs(prefs);
        let should_spawn = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.pending.is_some() {
                true
            } else {
                st.writing = false;
                self.idle.notify_all();
                false
            }
        };
        if should_spawn {
            self.spawn_drain();
        }
        res
    }

    fn spawn_drain(self: &Arc<Self>) {
        let writer = Arc::clone(self);
        std::thread::spawn(move || {
            loop {
                let next = {
                    let mut st = writer.state.lock().unwrap_or_else(|e| e.into_inner());
                    match st.pending.take() {
                        Some(prefs) => prefs,
                        None => {
                            st.writing = false;
                            writer.idle.notify_all();
                            return;
                        }
                    }
                };
                let _ = writer.store.save_prefs(&next);
            }
        });
    }
}

pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create dir {}: {e}", parent.display()))?;
    }
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("tmp.{}.{}.{}", std::process::id(), unix_millis(), seq));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(|e| format!("create temp file {}: {e}", tmp.display()))?;
    file.write_all(bytes).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("write temp file: {e}")
    })?;
    file.sync_all().ok();
    drop(file);
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("rename {} -> {}: {e}", tmp.display(), path.display())
    })
}

pub fn pattern_filename(title: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in title.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
        if slug.len() >= 48 {
            break;
        }
    }
    let trimmed = slug.trim_matches('-');
    let base = if trimmed.is_empty() { "algorave-pattern" } else { trimmed };
    format!("{base}.strudel")
}

fn unix_millis() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn save_update_delete_and_restore_library_atomically() {
        let dir = TempDir::new().unwrap();
        let store = Store::new(dir.path().to_path_buf());
        assert!(store.load_library().is_empty());

        let saved = store.save_pattern("Warehouse Test", "s(\"bd*4\")").unwrap();
        assert_eq!(store.load_library().len(), 1);
        assert_eq!(store.load_library()[0].title, "Warehouse Test");

        let updated = store.save_pattern("warehouse test", "s(\"bd*4, hh*8\")").unwrap();
        assert_eq!(updated.id, saved.id);
        assert_eq!(store.load_library().len(), 1);
        assert!(store.load_library()[0].code.contains("hh*8"));

        let removed = store.delete_pattern(&saved.id).unwrap().unwrap();
        assert!(store.load_library().is_empty());

        store.restore_pattern(removed).unwrap();
        assert_eq!(store.load_library().len(), 1);
    }

    #[test]
    fn prefs_round_trip() {
        let dir = TempDir::new().unwrap();
        let store = Store::new(dir.path().to_path_buf());
        let mut prefs = store.load_prefs();
        assert!(prefs.auto_evolve);
        assert_eq!(prefs.dj_backend, DjBackend::Auto);
        prefs.auto_evolve = false;
        prefs.dj_backend = DjBackend::Cloud;
        prefs.ambient.rain = 0.45;
        prefs.master_gain = 0.75;
        store.save_prefs(&prefs).unwrap();
        assert_eq!(store.load_prefs(), prefs);
    }

    #[test]
    fn filename_slugifies_cleanly() {
        assert_eq!(pattern_filename("Warehouse 4AM!"), "warehouse-4am.strudel");
        assert_eq!(pattern_filename("   "), "algorave-pattern.strudel");
    }

    #[test]
    fn atomic_write_handles_concurrent_same_millisecond_writes() {
        let dir = TempDir::new().unwrap();
        let target = dir.path().join("concurrent.json");
        let handles: Vec<_> = (0..8)
            .map(|t| {
                let path = target.clone();
                std::thread::spawn(move || {
                    for i in 0..25 {
                        let body = format!("{{\"t\":{t},\"i\":{i}}}");
                        atomic_write(&path, body.as_bytes()).unwrap();
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        let final_raw = fs::read_to_string(&target).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&final_raw).unwrap();
        assert!(parsed.get("t").is_some());
    }

    #[test]
    fn prefs_writer_coalesces_async_and_flushes_sync_in_order() {
        let dir = TempDir::new().unwrap();
        let store = Store::new(dir.path().to_path_buf());
        let writer = PrefsWriter::new(store.clone());

        for step in 1..=20 {
            let prefs = StudioPrefs { master_gain: f64::from(step) / 20.0, ..Default::default() };
            writer.save_async(prefs);
        }
        let final_prefs = StudioPrefs { master_gain: 0.42, last_title: "Final".to_string(), ..Default::default() };
        writer.save_sync(&final_prefs).unwrap();

        assert_eq!(store.load_prefs(), final_prefs);
    }
}
