//! Re-attach to a game that outlived the launcher.
//!
//! The game is a child process of the launcher, but it is *not*
//! killed when the launcher exits (PrismLauncher-style: the game
//! survives the launcher). The running game is therefore tracked
//! only in memory (`LaunchRegistry`), and a restart used to make
//! the launcher forget a game that was still open — it reported
//! "not running" and let the user start a second copy of the same
//! instance in the same game directory.
//!
//! This module re-finds such a game by PID. The PID alone is not
//! trusted: PIDs are reused, so the process must also match the
//! start time recorded at launch, be a `java`/`javaw` executable,
//! and belong to the instance's game directory (its `--gameDir`
//! argument, or its working directory — the game is always started
//! with the game directory as its working directory, so both hold
//! for a real launch). Anything else is rejected and the caller
//! treats the record as stale.
//!
//! The attached handle has no log pipes (they died with the
//! previous launcher process): `logs()` stays empty and no live
//! `game-log` events arrive. The exit code is likewise unknown —
//! the monitor can only tell that the process is gone, so it
//! reports `GameEvent::Exited { code: None, .. }`. The live log
//! of an attached game is still readable on disk
//! (`<game-dir>/logs/latest.log`).

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[cfg(unix)]
use sysinfo::Signal;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, RefreshKind, System, UpdateKind};
use tokio::sync::{Mutex, mpsc};
use tracing::{info, warn};

use crate::{GameEvent, GameHandle, LaunchError, Result};

/// What a re-attach expects to find: the game process as it was
/// recorded at launch time.
#[derive(Debug, Clone)]
pub struct AttachExpectation {
    /// OS process id of the game.
    pub pid: u32,
    /// The instance's game directory (the `--gameDir` value and
    /// the process working directory at launch).
    pub game_dir: String,
    /// `start_time()` of the process (seconds since the Unix
    /// epoch), read right after the spawn. Guards against PID
    /// reuse: a different process that later got the same PID
    /// started at a different time.
    pub started_at_unix: u64,
}

/// Start time of a process (seconds since the Unix epoch), or
/// `None` when the process does not exist. Used at launch time to
/// record the value `AttachExpectation` later checks.
pub fn process_start_time(pid: u32) -> Option<u64> {
    snapshot_process(pid, 25).map(|snapshot| snapshot.start_time)
}

/// Re-attach to a game that is still running, after the launcher
/// restarted. Verifies the process (see the module docs) and
/// returns a [`GameHandle`] that behaves like a normal launch
/// handle — `is_running()`, `stop()`, exit reporting — except
/// that it carries no log buffer and no exit code.
pub async fn attach_game(
    expectation: AttachExpectation,
    on_event: Arc<dyn Fn(GameEvent) + Send + Sync>,
) -> Result<Arc<GameHandle>> {
    verify_process(&expectation)?;

    let (stop_tx, stop_rx) = mpsc::channel::<()>(1);
    let finished = Arc::new(AtomicBool::new(false));
    let exit_code = Arc::new(Mutex::new(None));
    let stopped_by_user = Arc::new(AtomicBool::new(false));
    let logs = Arc::new(Mutex::new(VecDeque::new()));
    let peak_memory_mb = Arc::new(Mutex::new(0u64));
    let handle = Arc::new(GameHandle {
        pid: Some(expectation.pid),
        stop_tx,
        finished: Arc::clone(&finished),
        exit_code: Arc::clone(&exit_code),
        stopped_by_user: Arc::clone(&stopped_by_user),
        logs: Arc::clone(&logs),
        peak_memory_mb: Arc::clone(&peak_memory_mb),
    });
    info!(
        pid = expectation.pid,
        game_dir = %expectation.game_dir,
        "re-attached to a running game"
    );
    tokio::spawn(run_attach_monitor(
        expectation.pid,
        stop_rx,
        finished,
        exit_code,
        stopped_by_user,
        peak_memory_mb,
        on_event,
    ));
    Ok(handle)
}

/// The anti-PID-reuse check. Every condition must hold; the first
/// failure rejects the process.
fn verify_process(expectation: &AttachExpectation) -> Result<()> {
    let snapshot = snapshot_process(expectation.pid, 25)
        .filter(|snapshot| snapshot.status != sysinfo::ProcessStatus::Zombie)
        .ok_or(LaunchError::NotRunning)?;
    if snapshot.start_time != expectation.started_at_unix {
        return Err(LaunchError::Validation(format!(
            "process {} started at a different time than recorded (PID reused?)",
            expectation.pid
        )));
    }
    let exe_name = snapshot
        .exe
        .as_ref()
        .and_then(|exe| exe.file_name())
        .map(|name| name.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if !exe_name.starts_with("java") {
        return Err(LaunchError::Validation(format!(
            "process {} is not a Java process (executable: {exe_name})",
            expectation.pid
        )));
    }
    let game_dir = normalize_path(&expectation.game_dir);
    let in_cmdline = snapshot
        .cmd
        .iter()
        .any(|arg| normalize_path(&arg.to_string_lossy()).contains(game_dir.as_str()));
    let is_working_dir = snapshot
        .cwd
        .as_ref()
        .map(|cwd| normalize_path(&cwd.to_string_lossy()) == game_dir)
        .unwrap_or(false);
    if !in_cmdline && !is_working_dir {
        return Err(LaunchError::Validation(format!(
            "process {} does not belong to game directory {}",
            expectation.pid, expectation.game_dir
        )));
    }
    Ok(())
}

/// Owned snapshot of one process, taken through sysinfo.
struct ProcessSnapshot {
    start_time: u64,
    exe: Option<std::path::PathBuf>,
    cmd: Vec<std::ffi::OsString>,
    cwd: Option<std::path::PathBuf>,
    status: sysinfo::ProcessStatus,
    /// RSS in MiB at snapshot time.
    memory_mb: u64,
}

/// Read one process, retrying briefly when it is not visible
/// yet. A process can be momentarily unreadable right after it
/// spawns (and, under parallel load, a single scan can miss it),
/// but a process that is really gone stays gone — so a miss is
/// only conclusive after the retries. Without this, the record
/// written at launch could miss a live game, an attach could
/// wrongly reject one, and the monitor could report an exit for
/// a game that is still running.
fn snapshot_process(pid: u32, attempts: u32) -> Option<ProcessSnapshot> {
    for attempt in 0..attempts {
        let system = refresh_process(pid);
        if let Some(process) = system.process(Pid::from_u32(pid)) {
            return Some(ProcessSnapshot {
                start_time: process.start_time(),
                exe: process.exe().map(|exe| exe.to_path_buf()),
                cmd: process.cmd().to_vec(),
                cwd: process.cwd().map(|cwd| cwd.to_path_buf()),
                status: process.status(),
                memory_mb: process.memory() / 1024 / 1024,
            });
        }
        if attempt + 1 < attempts {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    None
}

/// Refresh just one process (cmdline, executable, working
/// directory, start time). A fresh `System` per call keeps this
/// free of shared state; it runs once per second at most.
fn refresh_process(pid: u32) -> System {
    let mut system = System::new_with_specifics(
        RefreshKind::nothing().with_processes(ProcessRefreshKind::nothing()),
    );
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[Pid::from_u32(pid)]),
        true,
        ProcessRefreshKind::nothing()
            .with_cmd(UpdateKind::Always)
            .with_exe(UpdateKind::Always)
            .with_cwd(UpdateKind::Always)
            .with_memory(),
    );
    system
}

/// Case- and separator-insensitive path comparison: Windows paths
/// may arrive with either separator and any casing.
fn normalize_path(path: &str) -> String {
    path.replace('\\', "/").to_lowercase()
}

/// Poll the attached process once a second; when it disappears,
/// mark the handle finished and report the exit (code unknown).
/// `stop()` sends SIGTERM on Unix (SIGKILL after 5 s) and kills
/// the process on other platforms. Memory is sampled every 5 s
/// (same interval as a normal launch) into `peak_memory_mb`; a
/// re-attached peak only covers the session tail, which the
/// instance record marks as partial.
async fn run_attach_monitor(
    pid: u32,
    mut stop_rx: mpsc::Receiver<()>,
    finished: Arc<AtomicBool>,
    exit_code: Arc<Mutex<Option<i32>>>,
    stopped_by_user: Arc<AtomicBool>,
    peak_memory_mb: Arc<Mutex<u64>>,
    on_event: Arc<dyn Fn(GameEvent) + Send + Sync>,
) {
    let mut stop_closed = false;
    let mut kill_deadline: Option<Instant> = None;
    let mut force_killed = false;
    let mut ticks: u64 = 0;
    loop {
        tokio::select! {
            msg = stop_rx.recv(), if !stop_closed => {
                match msg {
                    Some(()) => {
                        if kill_deadline.is_none() {
                            stopped_by_user.store(true, Ordering::SeqCst);
                            kill_game(pid, false);
                            kill_deadline = Some(Instant::now() + Duration::from_secs(5));
                        }
                    }
                    None => stop_closed = true,
                }
            }
            _ = tokio::time::sleep(Duration::from_secs(1)) => {
                ticks += 1;
                // One snapshot serves both the liveness check and
                // the memory sample, so the process is refreshed
                // once per second, not twice.
                let snapshot = snapshot_process(pid, 3);
                let alive = snapshot
                    .as_ref()
                    .map(|s| s.status != sysinfo::ProcessStatus::Zombie)
                    .unwrap_or(false);
                if !alive {
                    break;
                }
                if ticks % crate::MEMORY_SAMPLE_INTERVAL_SECS == 0 {
                    if let Some(snapshot) = snapshot {
                        let mut peak = peak_memory_mb.lock().await;
                        if snapshot.memory_mb > *peak {
                            *peak = snapshot.memory_mb;
                        }
                    }
                }
                if let Some(deadline) = kill_deadline {
                    if Instant::now() >= deadline && !force_killed {
                        warn!(pid, "game did not stop after SIGTERM, killing");
                        kill_game(pid, true);
                        force_killed = true;
                    }
                }
            }
        }
    }
    *exit_code.lock().await = None;
    finished.store(true, Ordering::SeqCst);
    info!(pid, "attached game process exited");
    on_event(GameEvent::Exited {
        code: None,
        stopped_by_user: stopped_by_user.load(Ordering::SeqCst),
    });
}

/// Ask the process to exit. `force` is SIGKILL on Unix
/// (TerminateProcess elsewhere); otherwise SIGTERM on Unix so
/// the JVM shuts down and saves state.
fn kill_game(pid: u32, force: bool) {
    let system = refresh_process(pid);
    let Some(process) = system.process(Pid::from_u32(pid)) else {
        return;
    };
    if force {
        let _ = process.kill();
    } else {
        #[cfg(unix)]
        let _ = process.kill_with(Signal::Term);
        #[cfg(not(unix))]
        let _ = process.kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // Unix-only import: `Path` is only used by the `#[cfg(unix)]`
    // helpers below; without this gate the Windows clippy run
    // flags it as an unused import (same CI run 47610537823).
    #[cfg(unix)]
    use std::path::Path;

    /// A fake `java`: a copy of `sleep` renamed to `java`, so the
    /// executable name matches a real launch while the process
    /// just sleeps. Its working directory is the game directory,
    /// like a real launch.
    ///
    /// The child is a direct child of the test process, so after
    /// the kill it briefly becomes a zombie until reaped — the
    /// monitor treats zombies as gone (it checks the process
    /// status in its snapshot), the
    /// same way a game reparented to init disappears from
    /// `/proc` once init reaps it.
    ///
    /// Unix-only helper: only the `#[cfg(unix)]` tests use it, so
    /// without this gate the Windows clippy run flags it as dead
    /// code (CI run 47610537823).
    #[cfg(unix)]
    fn fake_java_game(dir: &Path, game_dir: &Path) -> std::process::Child {
        let java = dir.join("java");
        if !java.exists() {
            std::fs::copy("/usr/bin/sleep", &java).unwrap();
        }
        // Spawning a just-copied executable can transiently fail
        // under parallel load (ETXTBSY); retry briefly.
        for _ in 0..10 {
            match std::process::Command::new(&java)
                .arg("30")
                .current_dir(game_dir)
                .spawn()
            {
                Ok(child) => return child,
                Err(_) => std::thread::sleep(Duration::from_millis(20)),
            }
        }
        std::process::Command::new(&java)
            .arg("30")
            .current_dir(game_dir)
            .spawn()
            .unwrap()
    }

    /// Unix-only helper (see `fake_java_game`): without this gate
    /// the Windows clippy run flags it as dead code.
    #[cfg(unix)]
    fn temp_dir(name: &str) -> std::path::PathBuf {
        // Unique per test-process run: a previous run's detached
        // `sleep` may still hold its `java` copy, and overwriting
        // a running executable fails with ETXTBSY.
        let dir =
            std::env::temp_dir().join(format!("stratus-attach-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Unix-only helper (see `fake_java_game`): without this gate
    /// the Windows clippy run flags it as dead code.
    #[cfg(unix)]
    fn expectation_for(child: &std::process::Child, game_dir: &Path) -> AttachExpectation {
        let pid = child.id();
        let started = process_start_time(pid).expect("spawned process must be visible");
        AttachExpectation {
            pid,
            game_dir: game_dir.to_string_lossy().to_string(),
            started_at_unix: started,
        }
    }

    fn noop_event() -> Arc<dyn Fn(GameEvent) + Send + Sync> {
        Arc::new(|_| {})
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn attach_positive_and_stop() {
        let dir = temp_dir("positive");
        let game_dir = dir.join("minecraft");
        std::fs::create_dir_all(&game_dir).unwrap();
        let mut child = fake_java_game(&dir, &game_dir);
        let expectation = expectation_for(&child, &game_dir);
        let handle = attach_game(expectation, noop_event()).await.unwrap();
        assert!(handle.is_running().await);
        assert_eq!(handle.exit_code().await, None);
        handle.stop().await.unwrap();
        for _ in 0..100 {
            if !handle.is_running().await {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(!handle.is_running().await, "stop() must end the game");
        assert_eq!(handle.exit_code().await, None);
        // Reap the child (it is a zombie by now, killed by the
        // monitor) so no `sleep` is left behind.
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn attach_missing_pid_fails() {
        // u32::MAX is never a live PID.
        let expectation = AttachExpectation {
            pid: u32::MAX,
            game_dir: "/tmp/stratus-no-such-game".to_string(),
            started_at_unix: 1,
        };
        let err = attach_game(expectation, noop_event()).await.unwrap_err();
        assert!(matches!(err, LaunchError::NotRunning));
    }

    #[tokio::test]
    async fn attach_wrong_start_time_fails() {
        // The current test process exists for sure; only its
        // recorded start time is wrong, so the start-time check
        // (and not the existence check) must reject it.
        let pid = std::process::id();
        let started = process_start_time(pid).expect("own process must be visible");
        let expectation = AttachExpectation {
            pid,
            game_dir: "/tmp/stratus-no-such-game".to_string(),
            started_at_unix: started.saturating_add(3600),
        };
        let err = attach_game(expectation, noop_event()).await.unwrap_err();
        assert!(
            matches!(err, LaunchError::Validation(_)),
            "wrong start time must fail validation, got {err:?}"
        );
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn attach_wrong_game_dir_fails() {
        let dir = temp_dir("wrong-dir");
        let game_dir = dir.join("minecraft");
        std::fs::create_dir_all(&game_dir).unwrap();
        let other_dir = dir.join("elsewhere");
        std::fs::create_dir_all(&other_dir).unwrap();
        let mut child = fake_java_game(&dir, &game_dir);
        // Correct PID and start time, but the game directory
        // does not match the process (neither cmdline nor cwd).
        let expectation = expectation_for(&child, &other_dir);
        let err = attach_game(expectation, noop_event()).await.unwrap_err();
        assert!(
            matches!(err, LaunchError::Validation(_)),
            "wrong game dir must fail validation, got {err:?}"
        );
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn normalize_path_is_case_and_separator_insensitive() {
        assert_eq!(
            normalize_path("C:\\Users\\Alex\\AppData\\Roaming\\stratus-launcher"),
            "c:/users/alex/appdata/roaming/stratus-launcher"
        );
    }
}
