//! Crash evidence: file logging support, a panic hook, an
//! allocation-error hook, and clean-shutdown / heartbeat
//! tracking so a previous session that died without a trace
//! is still diagnosable on the next start.
//!
//! The launcher used to log only to stdout/stderr, which do not
//! exist for the installed `.exe` on Windows (`windows_subsystem
//! = "windows"`), and installed no panic hook — so a process
//! death (panic on the wrong thread, out-of-memory abort) left
//! no trace at all and the user only saw the app close "without
//! any error". This module fixes the evidence gap with no new
//! dependencies (plain `std` plus the `chrono`/`serde`/
//! `serde_json`/`uuid` the crate already has):
//!
//! - [`RotatingFileWriter`]: an append writer for the log file
//!   that rotates by size, so the log can never fill the disk.
//! - [`install_panic_hook`]: records every panic — message,
//!   location, thread and a backtrace — in
//!   `<data-root>/logs/crash-<millis>.log`, then chains to the
//!   previous hook (so the message still reaches stderr when
//!   there is one).
//! - [`install_alloc_error_hook`] + [`ReportingAllocator`]:
//!   records allocation failures in
//!   `<data-root>/logs/alloc-error-<millis>.log`. A panic
//!   hook cannot see these — the runtime aborts the process
//!   instead of unwinding — so this is the only trace an
//!   out-of-memory death leaves. Stable Rust has no
//!   allocation-error hook API, so the reporting is done by a
//!   thin global-allocator wrapper over `System`, installed
//!   with `#[global_allocator]` in the desktop binary. The
//!   failure path allocates nothing and takes no lock: it
//!   formats into a stack buffer and writes the file directly.
//! - Shutdown marker + heartbeat ([`mark_clean_shutdown`],
//!   [`write_heartbeat`], [`check_unexpected_exit`]): every
//!   run starts "unclean" and only marks itself clean when the
//!   event loop exits normally; each job stage change records
//!   the last step in `last-step.json`. On startup, a heartbeat
//!   without a clean-shutdown marker means the previous session
//!   died unexpectedly, and a report is written to
//!   `unexpected-exit-<millis>.log`.
//!
//! The hooks write their reports with plain `std::fs` calls,
//! never through the log writer: a panic can happen while the
//! log writer's lock is held, and a hook must never block on
//! it. Backtraces contain function names and addresses only —
//! never variable values — and the launcher never logs tokens,
//! so neither file can leak credentials.

use std::alloc::Layout;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Milliseconds since the Unix epoch (best effort: 0 on clock
/// failure).
fn now_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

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

/// Directory recorded for allocation-failure reporting. A
/// `OnceLock` (not a `Mutex`): after initialisation `get()` is
/// a lock-free atomic load, so the failure path never blocks
/// on a lock that a dying thread might be holding.
static ALLOC_ERROR_LOGS_DIR: OnceLock<PathBuf> = OnceLock::new();

/// Guard so a failure inside the report path itself cannot
/// recurse: once a report is attempted, further failures stay
/// silent. The process is about to abort anyway; one report is
/// enough. Never reset.
static REPORTING_ALLOC_FAILURE: AtomicBool = AtomicBool::new(false);

/// Install allocation-failure reporting: record the directory
/// the [`ReportingAllocator`] global allocator writes its
/// `alloc-error-<millis>.log` to when an allocation fails.
///
/// When an allocation fails the runtime aborts the process
/// instead of unwinding, so the panic hook never runs — this
/// report is the only trace an out-of-memory death leaves.
/// Safe to call more than once: the first directory wins.
///
/// Note: stable Rust has no allocation-error hook API —
/// `std::alloc::set_alloc_error_hook` is nightly-only
/// (`alloc_error_hook`, rust-lang/rust#51245) and cannot be
/// used by this stable-only project — so the reporting is done
/// by the global allocator wrapper below instead of a hook.
/// Install it with `#[global_allocator]` in the desktop binary
/// crate; this function on its own only records the directory.
pub fn install_alloc_error_hook(logs_dir: &Path) {
    let _ = ALLOC_ERROR_LOGS_DIR.set(logs_dir.to_path_buf());
}

/// Global allocator that reports allocation failures before
/// returning null. A thin passthrough over [`std::alloc::System`]:
/// every successful allocation behaves exactly as before, and
/// only a failed one writes a report (via
/// [`write_alloc_error_report`], which allocates nothing
/// itself). After the report the caller still aborts through
/// the usual `handle_alloc_error` path — the allocator never
/// aborts or panics here.
///
/// Install in the desktop binary crate:
///
/// ```ignore
/// #[global_allocator]
/// static GLOBAL: launcher_core::crash_log::ReportingAllocator =
///     launcher_core::crash_log::ReportingAllocator;
/// ```
pub struct ReportingAllocator;

unsafe impl std::alloc::GlobalAlloc for ReportingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the layout comes from the caller, exactly as
        // `System::alloc` requires; the wrapper adds no
        // constraints of its own.
        let ptr = unsafe { std::alloc::System.alloc(layout) };
        if ptr.is_null() {
            report_alloc_failure(layout);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr`/`layout` are the pair a previous `alloc`
        // returned, as `System::dealloc` requires.
        unsafe { std::alloc::System.dealloc(ptr, layout) };
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: same contract as `System::realloc`.
        let new_ptr = unsafe { std::alloc::System.realloc(ptr, layout, new_size) };
        if new_ptr.is_null() {
            let failed = Layout::from_size_align(new_size, layout.align()).unwrap_or(layout);
            report_alloc_failure(failed);
        }
        new_ptr
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: same contract as `System::alloc_zeroed`.
        let ptr = unsafe { std::alloc::System.alloc_zeroed(layout) };
        if ptr.is_null() {
            report_alloc_failure(layout);
        }
        ptr
    }
}

fn report_alloc_failure(layout: Layout) {
    if REPORTING_ALLOC_FAILURE.swap(true, Ordering::SeqCst) {
        return;
    }
    if let Some(dir) = ALLOC_ERROR_LOGS_DIR.get() {
        let _ = write_alloc_error_report(dir, &layout);
    }
}

/// A `core::fmt::Write` target over a fixed stack buffer. Text
/// past the end of the buffer is silently dropped — a crash
/// report must never fail because it is too long.
struct StackBuf<'a> {
    buf: &'a mut [u8],
    len: usize,
}

impl core::fmt::Write for StackBuf<'_> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let bytes = s.as_bytes();
        let space = self.buf.len().saturating_sub(self.len);
        let n = bytes.len().min(space);
        self.buf[self.len..self.len + n].copy_from_slice(&bytes[..n]);
        self.len += n;
        Ok(())
    }
}

/// Write the allocation-failure report to
/// `<logs_dir>/alloc-error-<millis>.log`.
///
/// This function is the testable unit of the failure path (the
/// [`ReportingAllocator`] only forwards to it). It performs **no heap
/// allocation** of its own: the report and the full file path
/// are formatted into stack buffers with `core::fmt`, the file
/// is opened directly with `OpenOptions`, and the write is
/// flushed and synced. Best effort throughout — any failure
/// just returns the error, and the hook (and the runtime abort
/// after it) never panics here.
///
/// Note: `std::fs` itself may do a minimal internal allocation
/// when opening a path by name; that is outside this code's
/// control, and an open failure is silently swallowed.
pub fn write_alloc_error_report(logs_dir: &Path, layout: &Layout) -> io::Result<()> {
    use core::fmt::Write as _;

    let millis = now_millis();
    // Bind the handle first: `name()` borrows from it, and a
    // temporary would be dropped before the report is built.
    // `name()` itself borrows — no allocation. Do not
    // `.to_string()` it here: this function runs on the
    // allocation-failure path and must not allocate.
    let current_thread = std::thread::current();
    let thread_name = current_thread.name().unwrap_or("<unnamed>");

    let mut report = [0u8; 1024];
    let report_len = {
        let mut out = StackBuf {
            buf: &mut report,
            len: 0,
        };
        let _ = write!(
            out,
            "Aether Launcher ran out of memory (allocation failure)\n\
             time: {millis} ms since epoch\n\
             thread: {thread_name}\n\
             allocation: {} bytes, align {}\n\
             \n\
             The process aborted after this report was written. If \
             the crash repeats, please send this file and aether.log \
             (same folder) with the bug report.\n",
            layout.size(),
            layout.align()
        );
        out.len
    };
    let report = &report[..report_len];

    // Full path in a stack buffer: `PathBuf::join` would
    // allocate, and the failure path must not.
    let dir = logs_dir
        .to_str()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "logs dir is not UTF-8"))?;
    let mut path = [0u8; 1024];
    let path_len = {
        let mut path_out = StackBuf {
            buf: &mut path,
            len: 0,
        };
        let _ = write!(
            path_out,
            "{dir}{}alloc-error-{millis}.log",
            std::path::MAIN_SEPARATOR
        );
        path_out.len
    };
    let path_str = std::str::from_utf8(&path[..path_len])
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path is not UTF-8"))?;
    let _ = std::fs::create_dir_all(logs_dir);
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(Path::new(path_str))?;
    file.write_all(report)?;
    file.flush()?;
    let _ = file.sync_all();
    Ok(())
}

/// The last job step the app was working on, kept in
/// `last-step.json` so the next start can tell where a
/// previous session died.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastStep {
    pub job_id: Uuid,
    pub job_kind: String,
    pub stage: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<Uuid>,
    pub timestamp: DateTime<Utc>,
}

/// Path of the heartbeat file.
pub fn heartbeat_path(logs_dir: &Path) -> PathBuf {
    logs_dir.join("last-step.json")
}

/// Path of the clean-shutdown marker file.
pub fn shutdown_marker_path(logs_dir: &Path) -> PathBuf {
    logs_dir.join("shutdown-clean")
}

/// Record the current job step in `last-step.json`, overwriting
/// the previous one. Best effort is the caller's job: errors
/// are returned, and a heartbeat must never fail the job that
/// reported the step.
pub fn write_heartbeat(logs_dir: &Path, step: &LastStep) -> io::Result<()> {
    let _ = std::fs::create_dir_all(logs_dir);
    let text = serde_json::to_string(step).map_err(io::Error::other)?;
    std::fs::write(heartbeat_path(logs_dir), text)
}

/// Read the last recorded job step, if any. `None` when the
/// file is missing or unreadable.
pub fn read_heartbeat(logs_dir: &Path) -> Option<LastStep> {
    let text = std::fs::read_to_string(heartbeat_path(logs_dir)).ok()?;
    serde_json::from_str(&text).ok()
}

/// Mark this run as having shut down cleanly. Called once, on
/// the event loop's `Exit` — never on `ExitRequested`, which
/// can be prevented and is not a clean shutdown.
pub fn mark_clean_shutdown(logs_dir: &Path) -> io::Result<()> {
    let _ = std::fs::create_dir_all(logs_dir);
    let millis = now_millis();
    std::fs::write(
        shutdown_marker_path(logs_dir),
        format!("clean shutdown at {millis} ms since epoch\n"),
    )
}

/// Remove the clean-shutdown marker, if any. Every run starts
/// "unclean" by default; only a real clean exit recreates it.
pub fn remove_shutdown_marker(logs_dir: &Path) {
    let _ = std::fs::remove_file(shutdown_marker_path(logs_dir));
}

/// Outcome of the startup unexpected-exit check: a one-line
/// summary (for the log) and the full report text (also written
/// to the unexpected-exit file).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnexpectedExit {
    pub summary: String,
    pub report: String,
}

/// Check whether the previous session ended unexpectedly: a
/// heartbeat exists but no clean-shutdown marker. When it did,
/// write `unexpected-exit-<millis>.log` with the last step and
/// return the report (the caller logs the summary). `None` when
/// the previous session shut down cleanly or never started a
/// job. The heartbeat file is left alone — the current run
/// overwrites it as its jobs progress.
pub fn check_unexpected_exit(logs_dir: &Path) -> Option<UnexpectedExit> {
    if shutdown_marker_path(logs_dir).exists() {
        return None;
    }
    let step = read_heartbeat(logs_dir)?;
    let millis = now_millis();
    let step_json = serde_json::to_string(&step).unwrap_or_default();
    let report = format!(
        "Aether Launcher: previous session ended unexpectedly\n\
         time: {millis} ms since epoch\n\
         last step: {step_json}\n\
         \n\
         The app was working on job {} ({}), stage \"{}\", when \
         it stopped without a clean shutdown. If this repeats, \
         please send this file and aether.log (same folder) with \
         the bug report.\n",
        step.job_id, step.job_kind, step.stage
    );
    let path = logs_dir.join(format!("unexpected-exit-{millis}.log"));
    let _ = std::fs::write(&path, &report);
    let summary = format!(
        "previous session ended unexpectedly during job {} ({}), stage \"{}\"; report: {}",
        step.job_id,
        step.job_kind,
        step.stage,
        path.display()
    );
    Some(UnexpectedExit { summary, report })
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

    fn sample_step() -> LastStep {
        LastStep {
            job_id: Uuid::parse_str("123e4567-e89b-12d3-a456-426614174000").unwrap(),
            job_kind: "install_modpack".to_string(),
            stage: "Baixando mods".to_string(),
            instance_id: Some(Uuid::parse_str("123e4567-e89b-12d3-a456-426614174001").unwrap()),
            timestamp: Utc::now(),
        }
    }

    #[test]
    fn alloc_error_report_is_written_without_a_real_oom() {
        // The allocator failure path is only exercised by a real
        // allocation failure; test the report function directly
        // with a fake layout instead of trying to provoke an OOM.
        let dir = temp_dir("aether-crash-log-alloc");
        let logs = dir.join("logs");
        std::fs::create_dir_all(&logs).unwrap();
        let layout = Layout::from_size_align(1_234_567, 16).unwrap();
        write_alloc_error_report(&logs, &layout).unwrap();
        let mut found = false;
        for entry in std::fs::read_dir(&logs).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with("alloc-error-") && name.ends_with(".log") {
                let text = std::fs::read_to_string(entry.path()).unwrap();
                assert!(text.contains("1234567"), "size missing in {text}");
                assert!(text.contains("16"), "align missing in {text}");
                assert!(text.contains("allocation failure"));
                found = true;
            }
        }
        assert!(found, "no alloc-error report in {logs:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reporting_allocator_passes_through_and_returns_null_on_failure() {
        use std::alloc::GlobalAlloc;

        // Small allocation: behaves exactly like `System`.
        let layout = Layout::from_size_align(64, 8).unwrap();
        let ptr = unsafe { ReportingAllocator.alloc(layout) };
        assert!(!ptr.is_null());
        unsafe {
            std::ptr::write_bytes(ptr, 0xAB, 64);
            assert_eq!(std::ptr::read(ptr), 0xAB);
            ReportingAllocator.dealloc(ptr, layout);
        }
        // `alloc_zeroed` and `realloc` pass through too.
        let ptr = unsafe { ReportingAllocator.alloc_zeroed(layout) };
        assert!(!ptr.is_null());
        unsafe {
            assert_eq!(std::ptr::read(ptr), 0);
            let bigger = Layout::from_size_align(128, 8).unwrap();
            let ptr2 = ReportingAllocator.realloc(ptr, layout, 128);
            assert!(!ptr2.is_null());
            ReportingAllocator.dealloc(ptr2, bigger);
        }
        // An impossible allocation returns null instead of
        // aborting or panicking — and writes no report when no
        // directory was recorded (the failure path is best
        // effort and must never crash the process itself).
        let huge = Layout::from_size_align(isize::MAX as usize, 1).unwrap();
        let ptr = unsafe { ReportingAllocator.alloc(huge) };
        assert!(ptr.is_null());
    }

    #[test]
    fn heartbeat_round_trip() {
        let dir = temp_dir("aether-crash-log-heartbeat");
        let logs = dir.join("logs");
        let step = sample_step();
        write_heartbeat(&logs, &step).unwrap();
        assert_eq!(read_heartbeat(&logs).unwrap(), step);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clean_shutdown_marker_round_trip() {
        let dir = temp_dir("aether-crash-log-marker");
        let logs = dir.join("logs");
        assert!(!shutdown_marker_path(&logs).exists());
        mark_clean_shutdown(&logs).unwrap();
        assert!(shutdown_marker_path(&logs).exists());
        remove_shutdown_marker(&logs);
        assert!(!shutdown_marker_path(&logs).exists());
        // Removing an absent marker is a no-op, not an error.
        remove_shutdown_marker(&logs);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unexpected_exit_reported_only_when_unclean() {
        let dir = temp_dir("aether-crash-log-unexpected");
        let logs = dir.join("logs");
        // No heartbeat at all: nothing to report.
        assert!(check_unexpected_exit(&logs).is_none());

        // Heartbeat + no marker: previous session died mid-job.
        let step = sample_step();
        write_heartbeat(&logs, &step).unwrap();
        let found = check_unexpected_exit(&logs).expect("expected a report");
        assert!(found.summary.contains("Baixando mods"));
        assert!(found.summary.contains("install_modpack"));
        let mut report_files = 0;
        for entry in std::fs::read_dir(&logs).unwrap() {
            let name = entry.unwrap().file_name().to_string_lossy().to_string();
            if name.starts_with("unexpected-exit-") && name.ends_with(".log") {
                report_files += 1;
            }
        }
        assert_eq!(report_files, 1);
        // The check leaves the heartbeat in place: the current
        // run overwrites it as its jobs progress.
        assert_eq!(read_heartbeat(&logs).unwrap(), step);

        // Heartbeat + clean marker: the previous session shut
        // down cleanly, so there is nothing to report.
        mark_clean_shutdown(&logs).unwrap();
        assert!(check_unexpected_exit(&logs).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
