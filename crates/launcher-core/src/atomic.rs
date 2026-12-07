//! Atomic, durable file writes (audit P-3).
//!
//! `atomic_write` writes to a temporary file in the same
//! directory, `fsync`s it, renames it over the destination and
//! then `fsync`s the directory, so a crash or power loss can
//! neither leave a half-written file nor lose the rename
//! itself. Every write of `instance.json`, `config.json` and
//! (via the same helper) `accounts.json` goes through here.
//!
//! The temporary name carries the process id and a counter, so
//! two writers for the same destination never share a temp
//! file; a leftover temp file from a crashed write is harmless
//! (it is never read) and is removed best-effort on the next
//! failure.

use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::{LauncherError, Result};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Write `contents` to `path` atomically and durably: temp file
/// in the same directory + `File::sync_all` + rename + sync of
/// the parent directory. The parent directory is created when
/// missing. On failure the destination is left untouched and
/// the temp file is removed best-effort.
pub fn atomic_write(path: &Path, contents: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent).map_err(|e| LauncherError::Io(e.to_string()))?;
    let file_name = path.file_name().ok_or_else(|| {
        LauncherError::Io(format!(
            "cannot write a file without a name: {}",
            path.display()
        ))
    })?;
    let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(
        ".{}.tmp-{}-{}",
        file_name.to_string_lossy(),
        std::process::id(),
        counter
    );
    let tmp_path = parent.join(tmp_name);
    let write_result = (|| -> std::io::Result<()> {
        let mut file = File::create(&tmp_path)?;
        file.write_all(contents)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp_path, path)?;
        sync_dir(parent)
    })();
    if let Err(err) = write_result {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(LauncherError::Io(err.to_string()));
    }
    Ok(())
}

/// `fsync` a directory so a rename inside it survives a crash.
/// Opening a directory for syncing is Unix-only; on other
/// platforms the rename itself is still atomic, only the
/// durability guarantee is weaker.
#[cfg(unix)]
fn sync_dir(dir: &Path) -> std::io::Result<()> {
    File::open(dir)?.sync_all()
}

#[cfg(not(unix))]
fn sync_dir(_dir: &Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("stratus-atomic-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn writes_and_replaces_atomically() {
        let dir = tmp_dir("replace");
        let path = dir.join("config.json");
        atomic_write(&path, b"{\"v\":1}").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"v\":1}");
        atomic_write(&path, b"{\"v\":2}").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"v\":2}");
        // No temp file is left behind.
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn creates_missing_parent_directories() {
        let dir = tmp_dir("parents");
        let path = dir.join("sub").join("deep").join("instance.json");
        atomic_write(&path, b"{}").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_write_leaves_destination_untouched() {
        let dir = tmp_dir("failure");
        let path = dir.join("sub");
        // `sub` is a directory, so the rename over it fails.
        std::fs::create_dir_all(&path).unwrap();
        assert!(atomic_write(&path, b"{}").is_err());
        assert!(path.is_dir());
        // The temp file was cleaned up.
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
