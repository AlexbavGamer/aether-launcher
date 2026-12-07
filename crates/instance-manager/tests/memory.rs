//! Automatic memory: `set_instance_memory` validation +
//! persistence, `suggest_instance_memory` from real mods on
//! disk, and `record_session_memory` + `memory_measurement`
//! round-trip. No real game, no network.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use instance_manager::{
    CreateInstanceInput, InstanceManager, JobManager, MemoryVerdict, job_manager::NoopSink,
    memory::record_session_memory,
};
use launcher_config::AppConfig;
use launcher_core::Instance;

fn setup(name: &str) -> (PathBuf, PathBuf, InstanceManager) {
    let root =
        std::env::temp_dir().join(format!("stratus-memory-it-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let config = AppConfig {
        data_root: Some(root.clone()),
        ..AppConfig::default()
    };
    let db_path = config.database_path();
    let jobs = JobManager::with_noop_sink(config.database_path()).unwrap();
    let manager = InstanceManager::new(config, jobs, Arc::new(NoopSink));
    (root, db_path, manager)
}

async fn create_instance(manager: &InstanceManager) -> Instance {
    manager
        .create_instance(CreateInstanceInput {
            name: "Memory Test".to_string(),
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

#[tokio::test]
async fn set_instance_memory_persists_and_validates() {
    let (root, _, manager) = setup("set");
    let instance = create_instance(&manager).await;
    assert_eq!(instance.memory_min_mb, 512);
    assert_eq!(instance.memory_max_mb, 4096);

    let updated = manager
        .set_instance_memory(instance.id, 1024, 8192)
        .await
        .unwrap();
    assert_eq!(updated.memory_min_mb, 1024);
    assert_eq!(updated.memory_max_mb, 8192);

    // Persisted: a fresh read and the JSON on disk show it.
    let reloaded = manager.get_instance(instance.id).unwrap();
    assert_eq!(
        (reloaded.memory_min_mb, reloaded.memory_max_mb),
        (1024, 8192)
    );
    let json: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(Path::new(&instance.game_directory).join("instance.json"))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(json["memory_min_mb"], 1024);
    assert_eq!(json["memory_max_mb"], 8192);

    // Validation mirrors instance creation: min below 256,
    // max below min, max above 65536.
    assert!(
        manager
            .set_instance_memory(instance.id, 128, 4096)
            .await
            .is_err()
    );
    assert!(
        manager
            .set_instance_memory(instance.id, 4096, 1024)
            .await
            .is_err()
    );
    assert!(
        manager
            .set_instance_memory(instance.id, 512, 70000)
            .await
            .is_err()
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn suggest_memory_counts_real_mods() {
    let (root, _, manager) = setup("suggest");
    let instance = create_instance(&manager).await;

    // No mods: Vanilla base only.
    let suggestion = manager.suggest_instance_memory(instance.id).unwrap();
    assert_eq!(suggestion.mod_count, 0);
    assert_eq!(suggestion.max_mb, 1024);

    // Three fake mod jars totalling 6 MiB in minecraft/mods.
    let mods_dir = Path::new(&instance.game_directory)
        .join("minecraft")
        .join("mods");
    std::fs::create_dir_all(&mods_dir).unwrap();
    for i in 0..3 {
        std::fs::write(
            mods_dir.join(format!("mod{i}.jar")),
            vec![0u8; 2 * 1024 * 1024],
        )
        .unwrap();
    }
    let suggestion = manager.suggest_instance_memory(instance.id).unwrap();
    assert_eq!(suggestion.mod_count, 3);
    assert_eq!(suggestion.mods_total_mb, 6);
    // 1024 + 3*20 + 6/2 = 1087 -> 1280 (256-rounded).
    assert_eq!(suggestion.max_mb, 1280);
    assert!(suggestion.reason.contains("3 mods"));
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn measurement_round_trips_through_record() {
    let (root, db_path, manager) = setup("measure");
    let instance = create_instance(&manager).await;

    // No session measured yet: honest absence.
    assert!(manager.memory_measurement(instance.id).unwrap().is_none());

    record_session_memory(
        &db_path,
        Path::new(&instance.game_directory),
        3800,
        4096,
        false,
    )
    .unwrap();
    let measurement = manager
        .memory_measurement(instance.id)
        .unwrap()
        .expect("measurement recorded");
    assert_eq!(measurement.peak_mb, 3800);
    assert_eq!(measurement.xmx_mb, 4096);
    assert_eq!(measurement.verdict, MemoryVerdict::Increase);
    assert_eq!(measurement.suggested_max_mb, 4864);
    assert!(!measurement.partial);

    // A zero peak means nothing was sampled: not recorded, the
    // previous measurement stays.
    record_session_memory(
        &db_path,
        Path::new(&instance.game_directory),
        0,
        4096,
        false,
    )
    .unwrap();
    let measurement = manager
        .memory_measurement(instance.id)
        .unwrap()
        .expect("previous measurement kept");
    assert_eq!(measurement.peak_mb, 3800);

    // A partial (re-attached) session is recorded as such.
    record_session_memory(
        &db_path,
        Path::new(&instance.game_directory),
        1200,
        8192,
        true,
    )
    .unwrap();
    let measurement = manager
        .memory_measurement(instance.id)
        .unwrap()
        .expect("partial measurement recorded");
    assert_eq!(measurement.verdict, MemoryVerdict::Decrease);
    assert!(measurement.partial);
    let _ = std::fs::remove_dir_all(&root);
}
