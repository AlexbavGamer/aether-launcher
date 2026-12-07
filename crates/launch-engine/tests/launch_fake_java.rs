//! Launch a fake `java` executable (a shell script) and prove the
//! engine captures stdout/stderr live, reports the exit code, and
//! can stop a running game. No real Java and no game download.
//!
//! Unix-only: the fake java is a shell script.

#![cfg(unix)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use launch_engine::{GameEvent, LaunchCommand, launch};

/// The `launch` callback plus the events it collected.
type EventCallback = Arc<dyn Fn(GameEvent) + Send + Sync>;

/// Serialise the tests that create and spawn a fake `java`.
///
/// On Linux, `fork` in a multithreaded process copies the whole
/// fd table: if one test is between `File::create` and `drop` of
/// its script while another test forks to spawn its own script,
/// the forked child briefly holds the first test's script open for
/// writing, and the first test's `execve` then fails with
/// ETXTBSY ("Text file busy"). Serialising create+spawn removes
/// the window. Production is unaffected: the launcher never writes
/// to the Java executable it is about to run.
static LAUNCH_SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Fake java: echoes its arguments to stdout, prints one line to
/// stderr, then honours `--fake-exit=N` / `--fake-sleep=N` arguments
/// (so tests control behaviour through argv, not process-global
/// environment variables, which would race between tests).
fn fake_java(dir: &Path) -> PathBuf {
    let exe = dir.join("java");
    let script = "#!/bin/sh\n\
         echo \"fake-java stdout: $@\"\n\
         echo \"fake-java stderr\" >&2\n\
         for a in \"$@\"; do\n\
           case \"$a\" in\n\
             --fake-sleep=*) sleep \"${a#--fake-sleep=}\" ;;\n\
             --fake-exit=*) exit \"${a#--fake-exit=}\" ;;\n\
           esac\n\
         done\n\
         exit 0\n";
    {
        let mut file = std::fs::File::create(&exe).unwrap();
        file.write_all(script.as_bytes()).unwrap();
        // Close explicitly before the file is ever executed: on
        // Linux, execve fails with ETXTBSY while any writer still
        // holds the file open.
        drop(file);
    }
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    exe
}

/// A fresh temp dir per test invocation: the suite runs tests in
/// parallel and may be re-run while a previous run's `sleep 60`
/// orphan is still alive, so fixed `/tmp` paths would collide.
fn fresh_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "stratus-launch-it-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn command(java: &Path, extra_args: &[&str]) -> LaunchCommand {
    let mut args = vec![
        "-Xmx4096M".to_string(),
        "net.minecraft.client.main.Main".to_string(),
    ];
    args.extend(extra_args.iter().map(|s| s.to_string()));
    LaunchCommand {
        executable: java.to_path_buf(),
        args,
        working_dir: std::env::temp_dir(),
    }
}

fn events() -> (EventCallback, Arc<Mutex<Vec<GameEvent>>>) {
    let seen: Arc<Mutex<Vec<GameEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let seen2 = Arc::clone(&seen);
    let cb: Arc<dyn Fn(GameEvent) + Send + Sync> =
        Arc::new(move |event| seen2.lock().unwrap().push(event));
    (cb, seen)
}

async fn wait_for_finish(handle: &Arc<launch_engine::GameHandle>) {
    // Stop waits up to 5 s (SIGTERM grace) before SIGKILL, so allow
    // ~10 s here.
    for _ in 0..200 {
        if !handle.is_running().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("game did not finish in time");
}

#[tokio::test]
async fn fake_java_logs_and_exit_code_are_captured() {
    let _serial = LAUNCH_SERIAL.lock().await;
    let dir = fresh_dir("ok");
    let java = fake_java(&dir);
    let (cb, seen) = events();
    let handle = launch(&command(&java, &[]), cb).await.unwrap();
    assert!(handle.pid.is_some());
    assert!(handle.is_running().await);
    wait_for_finish(&handle).await;
    assert!(!handle.is_running().await);
    assert_eq!(handle.exit_code().await, Some(0));

    let logs = handle.logs().await;
    assert_eq!(logs.len(), 2);
    assert_eq!(logs[0].stream, launch_engine::LogStream::Stdout);
    assert!(logs[0].line.contains("fake-java stdout:"));
    assert!(logs[0].line.contains("-Xmx4096M"));
    assert!(logs[0].line.contains("net.minecraft.client.main.Main"));
    assert_eq!(logs[1].stream, launch_engine::LogStream::Stderr);
    assert_eq!(logs[1].line, "fake-java stderr");

    let seen = seen.lock().unwrap();
    assert!(seen.iter().any(|e| matches!(e, GameEvent::Log(_))));
    assert!(seen.iter().any(|e| matches!(
        e,
        GameEvent::Exited {
            code: Some(0),
            stopped_by_user: false
        }
    )));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn fake_java_nonzero_exit_is_reported() {
    let _serial = LAUNCH_SERIAL.lock().await;
    let dir = fresh_dir("fail");
    let java = fake_java(&dir);
    let (cb, seen) = events();
    let handle = launch(&command(&java, &["--fake-exit=3"]), cb)
        .await
        .unwrap();
    wait_for_finish(&handle).await;
    assert_eq!(handle.exit_code().await, Some(3));
    let seen = seen.lock().unwrap();
    assert!(seen.iter().any(|e| matches!(
        e,
        GameEvent::Exited {
            code: Some(3),
            stopped_by_user: false
        }
    )));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn stop_kills_a_running_fake_java() {
    let _serial = LAUNCH_SERIAL.lock().await;
    let dir = fresh_dir("stop");
    let java = fake_java(&dir);
    let (cb, seen) = events();
    let handle = launch(&command(&java, &["--fake-sleep=60"]), cb)
        .await
        .unwrap();
    assert!(handle.is_running().await);
    tokio::time::sleep(Duration::from_millis(300)).await;
    handle.stop().await.unwrap();
    assert!(handle.stopped_by_user());
    wait_for_finish(&handle).await;
    // Terminated by a signal: no exit code, but the Exited event
    // records that the user asked for the stop.
    assert_eq!(handle.exit_code().await, None);
    let seen = seen.lock().unwrap();
    assert!(seen.iter().any(|e| matches!(
        e,
        GameEvent::Exited {
            stopped_by_user: true,
            ..
        }
    )));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn launching_a_missing_executable_fails() {
    let _serial = LAUNCH_SERIAL.lock().await;
    let (cb, _) = events();
    let err = launch(
        &LaunchCommand {
            executable: PathBuf::from("/nonexistent/java"),
            args: vec![],
            working_dir: std::env::temp_dir(),
        },
        cb,
    )
    .await
    .unwrap_err();
    assert!(matches!(err, launch_engine::LaunchError::Io(_)));
}
