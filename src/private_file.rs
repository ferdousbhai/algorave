//! Owner-private atomic file writes (`O_CREAT|O_EXCL`, mode `0600`) and test temp dirs.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn unique_suffix() -> String {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("{}.{}.{}", std::process::id(), nanos, seq)
}

/// Atomically replaces `path` with `bytes` via an exclusive mode-`0600` sibling temporary file
/// and one `rename(2)`, creating parent directories when needed.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|e| format!("create dir {}: {e}", parent.display()))?;
    }

    let mut attempts = 0u8;
    let (tmp, mut file) = loop {
        let mut candidate = path.as_os_str().to_os_string();
        candidate.push(format!(".{}.tmp", unique_suffix()));
        let candidate = std::path::PathBuf::from(candidate);
        match OpenOptions::new().write(true).create_new(true).mode(0o600).open(&candidate) {
            Ok(file) => break (candidate, file),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && attempts < 16 => {
                attempts += 1;
            }
            Err(e) => return Err(format!("create temp file {}: {e}", candidate.display())),
        }
    };

    if let Err(e) = file.write_all(bytes) {
        drop(file);
        let _ = fs::remove_file(&tmp);
        return Err(format!("write temp file: {e}"));
    }
    let _ = file.sync_all();
    drop(file);

    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("rename {} -> {}: {e}", tmp.display(), path.display())
    })
}

/// RAII temporary directory (mode `0700`) for unit and integration tests.
#[cfg(test)]
pub struct TempDir {
    path: std::path::PathBuf,
}

#[cfg(test)]
impl TempDir {
    pub fn new() -> io::Result<Self> {
        use std::os::unix::fs::DirBuilderExt;
        let base = std::env::temp_dir();
        for _ in 0..32 {
            let candidate = base.join(format!("algorave-test-{}", unique_suffix()));
            match fs::DirBuilder::new().mode(0o700).create(&candidate) {
                Ok(()) => return Ok(Self { path: candidate }),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::new(io::ErrorKind::AlreadyExists, "failed to allocate unique temp dir"))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(test)]
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn temp_dir_creates_private_dir_and_removes_on_drop() {
        let path = {
            let dir = TempDir::new().unwrap();
            let mode = fs::metadata(dir.path()).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700);
            fs::write(dir.path().join("probe"), b"ok").unwrap();
            dir.path().to_path_buf()
        };
        assert!(!path.exists());
    }

    #[test]
    fn atomic_write_sets_mode_0600_and_handles_extensionless_paths() {
        let dir = TempDir::new().unwrap();
        let target = dir.path().join("noext");
        atomic_write(&target, b"hello").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"hello");
        let mode = fs::metadata(&target).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
}
