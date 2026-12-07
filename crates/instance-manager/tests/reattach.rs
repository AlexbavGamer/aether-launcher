//! Re-attach to a game that kept running after the launcher
//! closed: write a running-game record for a real (fake-java)
//! process, re-attach, and stop it through the manager.
//!
//! Unix-only: the fake game is a copy of `sleep` renamed to
//! `java`.

#![cfg(unix)]

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use instance_manager::{CreateInstanceInput, InstanceManager, JobManager, job_manager::NoopSink};
use launcher_config::AppConfig;
use launcher_core::{Instance, JobState, JobType};
use uuid::Uuid;

fn setup(name: &str) -> (PathBuf, InstanceManager) {
    let root =
        std::env::temp_dir().join(format!("stratus-reattach-it-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let config = AppConfig {
        data_root: Some(root.clone()),
        ..AppConfig::default()
    };
    let jobs = JobManager::with_noop_sink(config.database_path()).unwrap();
    let manager = InstanceManager::new(config, jobs, Arc::new(NoopSink));
    (root, manager)
}

async fn create_instance(manager: &InstanceManager) -> Instance {
    manager
        .create_instance(CreateInstanceInput {
            name: "Reattach Test".to_string(),
            game_version: "1.21.1".to_string(),
            loader: None,
            memory_min_mb: None,
            memory_max_mb: None,
            resolution: None,
            java_executable: None,
        })
        .await
        .unwrap()
}

/// Fake game: a copy of `sleep` named `java`, running with the
/// instance's game directory as its working directory — the two
/// things the attach check looks at besides PID and start time.
fn fake_game(dir: &Path, game_dir: &Path) -> std::process::Child {
    let java = dir.join("java");
    if !java.exists() {
        std::fs::copy("/usr/bin/sleep", &java).unwrap();
    }
    // Spawning a just-copied executable can transiently fail
    // under parallel load (ETXTBSY); retry briefly.
    for _ in 0..10 {
        match std::process::Command::new(&java)
            .arg("60")
            .current_dir(game_dir)
            .spawn()
        {
            Ok(child) => return child,
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(20)),
        }
    }
    std::process::Command::new(&java)
        .arg("60")
        .current_dir(game_dir)
        .spawn()
        .unwrap()
}

fn record_path(root: &Path, id: Uuid) -> PathBuf {
    root.join("running-games").join(format!("{id}.json"))
}

fn write_record(root: &Path, instance: &Instance, pid: u32, java: &Path, game_dir: &Path) {
    let dir = root.join("running-games");
    std::fs::create_dir_all(&dir).unwrap();
    let started = launch_engine::process_start_time(pid).expect("game must be visible");
    let record = serde_json::json!({
        "instance_id": instance.id,
        "pid": pid,
        "java_executable": java.to_string_lossy(),
        "game_dir": game_dir.to_string_lossy(),
        "started_at_unix": started,
    });
    std::fs::write(
        record_path(root, instance.id),
        serde_json::to_string_pretty(&record).unwrap(),
    )
    .unwrap();
}

async fn wait_until<F, Fut>(mut check: F, what: &str)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    for _ in 0..100 {
        if check().await {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("timed out waiting for {what}");
}

#[tokio::test]
async fn reattach_running_game_then_stop() {
    let (root, manager) = setup("running");
    let instance = create_instance(&manager).await;
    let game_dir = Path::new(&instance.game_directory).join("minecraft");
    std::fs::create_dir_all(&game_dir).unwrap();
    let mut child = fake_game(&root, &game_dir);
    let pid = child.id();
    let java = root.join("java");
    write_record(&root, &instance, pid, &java, &game_dir);

    let reattached = manager.reattach_running_games().await.unwrap();
    assert_eq!(reattached, vec![instance.id]);

    let status = manager.launch_status(instance.id).await.unwrap();
    assert!(status.running, "re-attached game must report running");

    let jobs = manager.jobs().list().await;
    let job = jobs
        .iter()
        .find(|j| j.kind == JobType::Launch && j.instance_id == Some(instance.id))
        .expect("a Launch job must exist for the re-attached game");
    assert_eq!(job.state, JobState::Running);
    let job_id = job.id;

    manager.stop_instance(instance.id).await.unwrap();
    wait_until(
        || async { !manager.launch_status(instance.id).await.unwrap().running },
        "the game to stop",
    )
    .await;
    // The exit handler deletes the record (same PID).
    wait_until(
        || async { !record_path(&root, instance.id).exists() },
        "the running-game record to be deleted",
    )
    .await;
    // Stopped by the user: the job settles as Cancelled.
    let job = manager.jobs().get(job_id).await.unwrap();
    assert_eq!(job.state, JobState::Cancelled);
    let _ = child.wait();
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn reattach_drops_stale_records() {
    let (root, manager) = setup("stale");
    let instance = create_instance(&manager).await;
    // A record for a PID that does not exist.
    let dir = root.join("running-games");
    std::fs::create_dir_all(&dir).unwrap();
    let record = serde_json::json!({
        "instance_id": instance.id,
        "pid": u32::MAX,
        "java_executable": "/usr/bin/java",
        "game_dir": "/tmp/stratus-no-such-game",
        "started_at_unix": 1,
    });
    std::fs::write(
        record_path(&root, instance.id),
        serde_json::to_string_pretty(&record).unwrap(),
    )
    .unwrap();
    // A record for an instance that does not exist.
    let ghost = Uuid::new_v4();
    let record = serde_json::json!({
        "instance_id": ghost,
        "pid": 1234,
        "java_executable": "/usr/bin/java",
        "game_dir": "/tmp/stratus-no-such-game",
        "started_at_unix": 1,
    });
    std::fs::write(
        record_path(&root, ghost),
        serde_json::to_string_pretty(&record).unwrap(),
    )
    .unwrap();
    // A corrupt record.
    std::fs::write(dir.join("corrupt.json"), b"{not json").unwrap();

    let reattached = manager.reattach_running_games().await.unwrap();
    assert!(reattached.is_empty(), "nothing stale may re-attach");
    assert!(!record_path(&root, instance.id).exists());
    assert!(!record_path(&root, ghost).exists());
    assert!(!dir.join("corrupt.json").exists());
    let _ = std::fs::remove_dir_all(&root);
}
