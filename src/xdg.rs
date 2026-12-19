//! Freedesktop XDG user directory resolution without third-party crates.

use std::ffi::{CStr, OsStr};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// Resolves the current user's home directory (`$HOME`, falling back to `getpwuid_r(getuid())`).
pub fn home_dir() -> Option<PathBuf> {
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(home));
    }
    passwd_home_dir()
}

/// `$XDG_DATA_HOME` if set to an absolute path, otherwise `$HOME/.local/share`.
pub fn data_local_dir() -> Option<PathBuf> {
    base_dir_from(std::env::var_os("XDG_DATA_HOME").as_deref(), home_dir().as_deref(), ".local/share")
}

/// `$XDG_CACHE_HOME` if set to an absolute path, otherwise `$HOME/.cache`.
pub fn cache_dir() -> Option<PathBuf> {
    base_dir_from(std::env::var_os("XDG_CACHE_HOME").as_deref(), home_dir().as_deref(), ".cache")
}

/// `$XDG_RUNTIME_DIR` if set to an absolute path.
pub fn runtime_dir() -> Option<PathBuf> {
    let val = std::env::var_os("XDG_RUNTIME_DIR")?;
    let path = Path::new(&val);
    path.is_absolute().then(|| path.to_path_buf())
}

fn base_dir_from(env_val: Option<&OsStr>, home: Option<&Path>, fallback: &str) -> Option<PathBuf> {
    if let Some(raw) = env_val {
        let path = Path::new(raw);
        if path.is_absolute() {
            return Some(path.to_path_buf());
        }
    }
    home.map(|h| h.join(fallback))
}

fn passwd_home_dir() -> Option<PathBuf> {
    // SAFETY: `getuid` has no preconditions.
    let uid = unsafe { libc::getuid() };
    let mut pwd = std::mem::MaybeUninit::<libc::passwd>::zeroed();
    let mut buf = vec![0u8; 4096];
    let mut result: *mut libc::passwd = std::ptr::null_mut();
    loop {
        // SAFETY: `pwd`, `buf`, and `result` are valid writable pointers for `getpwuid_r`.
        let rc =
            unsafe { libc::getpwuid_r(uid, pwd.as_mut_ptr(), buf.as_mut_ptr().cast(), buf.len(), &raw mut result) };
        if rc == libc::ERANGE && buf.len() < 1024 * 1024 {
            buf.resize(buf.len() * 2, 0);
            continue;
        }
        if rc != 0 || result.is_null() {
            return None;
        }
        // SAFETY: `getpwuid_r` succeeded with non-null `result` pointing into `pwd` / `buf`.
        let dir_ptr = unsafe { (*result).pw_dir };
        if dir_ptr.is_null() {
            return None;
        }
        // SAFETY: `pw_dir` is a valid NUL-terminated C string owned by `buf`.
        let bytes = unsafe { CStr::from_ptr(dir_ptr) }.to_bytes();
        return (!bytes.is_empty()).then(|| PathBuf::from(OsStr::from_bytes(bytes)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xdg_base_dir_requires_absolute_env_and_falls_back_to_home() {
        let home = Path::new("/home/dj");
        assert_eq!(
            base_dir_from(Some(OsStr::new("/var/cache/custom")), Some(home), ".cache"),
            Some(PathBuf::from("/var/cache/custom"))
        );
        assert_eq!(
            base_dir_from(Some(OsStr::new("relative/cache")), Some(home), ".cache"),
            Some(PathBuf::from("/home/dj/.cache"))
        );
        assert_eq!(
            base_dir_from(Some(OsStr::new("")), Some(home), ".local/share"),
            Some(PathBuf::from("/home/dj/.local/share"))
        );
        assert_eq!(base_dir_from(None, Some(home), ".local/share"), Some(PathBuf::from("/home/dj/.local/share")));
        assert_eq!(base_dir_from(None, None, ".cache"), None);
    }

    #[test]
    fn home_dir_resolves_to_existing_absolute_path() {
        let home = home_dir().expect("home_dir should resolve on Linux");
        assert!(home.is_absolute());
    }
}
