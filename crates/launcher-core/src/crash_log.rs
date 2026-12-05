//! Crash evidence: file logging support and a panic hook.
//!
//! The launcher used to log only to stdout/stderr, which do not
//! exist for the installed `.exe` on Windows (`windows_subsystem
//! = "windows"`), and installed no panic hook — so a process
//! death (panic on the wrong thread, out-of-memory abort) left
//! no trace at all and the user only saw the app close "without
//! any error". This module fixes the evidence gap with no new
//! dependencies (plain `std`):
//!
//! - [`RotatingFileWriter`]: an append writer for the log file
//!   that rotates by size, so the log can never fill the disk.
//! - [`install_panic_hook`]: records every panic — message,
//!   location, thread and a backtrace — in
//!   `<data-root>/logs/crash-<millis>.log`, then chains to the
//!   previous hook (so the message still reaches stderr when
//!   there is one).
//!
//! The hook writes its report with a plain `std::fs::write`,
//! never through the log writer: a panic can happen while the
//! log writer's lock is held, and the hook must never block on
//! it. Backtraces contain function names and addresses only —
//! never variable values — and the launcher never logs tokens,
//! so neither file can leak credentials.

use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Maximum size of one log file before rotation (10 MiB).
pub const MAX_LOG_FILE_BYTES: u64 = 10 << 20;
/// Rotated log files kept (`aether.log.1`, `aether.log.2`).
pub const MAX_ROTATED_LOG_FILES: usize = 2;

/// Directory holding the log file and the crash reports.
pub fn logs_dir(data_root: &Path) -> PathBuf {
    data_root.join("logs")
}

/// Create the logs directory (best effort is the caller's job).
pub fn ensure_logs_dir(data_root: &Path) -> io::Result<PathBuf> {
    let dir = logs_dir(data_root);
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Append writer for the log file, rotating by size. When the
/// current file would grow past `max_bytes`, it is renamed to
/// `<path>.1` (the previous `.1` becomes `.2`, the previous
/// `.2` is dropped) and a fresh file is started. A single write
/// larger than `max_bytes` is written whole into the fresh file
/// instead of being split.
pub struct RotatingFileWriter {
    path: PathBuf,
    max_bytes: u64,
    file: Option<File>,
}

impl RotatingFileWriter {
    pub fn new(path: PathBuf, max_bytes: u64) -> Self {
        Self {
            path,
            max_bytes,
            file: None,
        }
    }

    fn open(&mut self) -> io::Result<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = File::options().create(true).append(true).open(&self.path)?;
        self.file = Some(file);
        Ok(())
    }

    fn rotate(&mut self) -> io::Result<()> {
        drop(self.file.take());
        // Shift the old rotations down, oldest is dropped.
        for n in (1..=MAX_ROTATED_LOG_FILES).rev() {
            let from = rotated_path(&self.path, n);
            let to = rotated_path(&self.path, n + 1);
            if n == MAX_ROTATED_LOG_FILES {
                let _ = std::fs::remove_file(&from);
            } else if from.exists() {
                let _ = std::fs::rename(&from, &to);
            }
        }
        if self.path.exists() {
            let _ = std::fs::rename(&self.path, rotated_path(&self.path, 1));
        }
        self.open()
    }
}

fn rotated_path(path: &Path, n: usize) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(format!(".{n}"));
    path.with_file_name(name)
}

impl Write for RotatingFileWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.file.is_none() {
            self.open()?;
        }
        let len = self
            .file
            .as_ref()
            .and_then(|f| f.metadata().ok())
            .map(|m| m.len())
            .unwrap_or(0);
        if len > 0 && len + buf.len() as u64 > self.max_bytes {
            self.rotate()?;
        }
        match self.file.as_mut() {
            Some(file) => file.write(buf),
            None => Err(io::Error::other("log file could not be opened")),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self.file.as_mut() {
            Some(file) => file.flush(),
            None => Ok(()),
        }
    }
}

/// Install a panic hook that writes a crash report to
/// `<logs_dir>/crash-<millis>.log` and then runs the previous
/// hook. Safe to call more than once: each call chains to the
/// hook installed before it.
pub fn install_panic_hook(logs_dir: &Path) {
    let logs_dir = logs_dir.to_path_buf();
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        write_crash_report(&logs_dir, info);
        previous(info);
    }));
}

fn write_crash_report(logs_dir: &Path, info: &std::panic::PanicHookInfo<'_>) {
    // Best effort throughout: a hook that panics aborts the
    // process, and a hook that blocks hides the crash.
    let _ = std::fs::create_dir_all(logs_dir);
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let path = logs_dir.join(format!("crash-{millis}.log"));
    let message = info
        .payload()
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| info.payload().downcast_ref::<String>().map(String::as_str))
        .unwrap_or("<no panic message>");
    let location = info
        .location()
        .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
        .unwrap_or_else(|| "<unknown location>".to_string());
    let thread = std::thread::current()
        .name()
        .unwrap_or("<unnamed>")
        .to_string();
    let when = chrono::Utc::now().format("%Y-%m-%d %H:%M:%S UTC");
    let backtrace = std::backtrace::Backtrace::force_capture();
    let text = format!(
        "Aether Launcher crashed\n\
         time: {when}\n\
         thread: {thread}\n\
         location: {location}\n\
         message: {message}\n\
         \n\
         backtrace:\n{backtrace}\n\
         \n\
         If the crash repeats, please send this file and \
         aether.log (same folder) with the bug report.\n"
    );
    let _ = std::fs::write(&path, text);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn log_writer_rotates_by_size() {
        let dir = temp_dir("aether-crash-log-rotate");
        let path = dir.join("aether.log");
        let mut writer = RotatingFileWriter::new(path.clone(), 50);
        writer.write_all(&[b'a'; 30]).unwrap();
        writer.write_all(&[b'b'; 30]).unwrap();
        writer.write_all(&[b'c'; 30]).unwrap();
        writer.flush().unwrap();
        drop(writer);
        // Two rotations happened: current + .1 + .2 all exist,
        // none of them over the cap by more than one write.
        assert!(path.exists());
        assert!(rotated_path(&path, 1).exists());
        assert!(rotated_path(&path, 2).exists());
        assert!(!rotated_path(&path, 3).exists());
        assert!(std::fs::metadata(&path).unwrap().len() <= 50);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn panic_hook_writes_a_crash_report() {
        let dir = temp_dir("aether-crash-log-hook");
        let logs = dir.join("logs");
        std::fs::create_dir_all(&logs).unwrap();
        let previous = std::panic::take_hook();
        install_panic_hook(&logs);
        let result = std::panic::catch_unwind(|| {
            panic!("aether-test-panic-unique-9f31");
        });
        assert!(result.is_err());
        // Restore the hook this test installed so other tests
        // are not affected.
        std::panic::set_hook(previous);
        let mut found = false;
        for entry in std::fs::read_dir(&logs).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with("crash-") && name.ends_with(".log") {
                let text = std::fs::read_to_string(entry.path()).unwrap();
                if text.contains("aether-test-panic-unique-9f31") {
                    assert!(text.contains("panicked") || text.contains("message:"));
                    assert!(text.contains("backtrace:"));
                    found = true;
                }
            }
        }
        assert!(found, "no crash report with the panic message in {logs:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
