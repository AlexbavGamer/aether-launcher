//! End-to-end Phase 1 proof: create an instance, reload it from
//! SQLite + instance.json, rename it, list jobs, delete it, and
//! confirm the data is gone. This is the same path the Tauri
//! commands use, without needing a window.

use std::sync::Arc;

use instance_manager::{
    CreateInstanceInput, InstanceManager, RenameInstanceInput, job_manager::NoopSink,
};
use launcher_config::AppConfig;
use launcher_core::{JobState, Loader, LoaderType};
use uuid::Uuid;

fn test_setup(name: &str) -> (std::path::PathBuf, InstanceManager) {
    // Use a plain temp path under the OS temp dir; each test
    // removes it at the end.
    let root = std::env::temp_dir().join(format!("aether-it-{name}"));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let config = AppConfig {
        data_root: Some(root.clone()),
        ..AppConfig::default()
    };
    let jobs = instance_manager::JobManager::with_noop_sink(config.database_path()).unwrap();
    let manager = InstanceManager::new(config, jobs, Arc::new(NoopSink));
    (root, manager)
}

#[tokio::test]
async fn crud_persists_across_reload() {
    let (root, manager) = test_setup("crud");
    let created = manager
        .create_instance(CreateInstanceInput {
            name: "Vanilla Test".to_string(),
            game_version: "1.21.1".to_string(),
            loader: None,
            memory_min_mb: Some(512),
            memory_max_mb: Some(4096),
            resolution: None,
            java_executable: None,
        })
        .await
        .unwrap();
    assert_eq!(created.name, "Vanilla Test");
    assert_eq!(created.schema_version, 1);

    // instance.json exists on disk and parses back.
    let config_path = root
        .join("instances")
        .join("vanilla-test")
        .join("instance.json");
    assert!(config_path.exists());
    let from_disk: launcher_core::Instance =
        serde_json::from_str(&std::fs::read_to_string(config_path).unwrap()).unwrap();
    assert_eq!(from_disk.id, created.id);

    // A fresh manager over the same data root sees the same instance.
    let config2 = AppConfig {
        data_root: Some(root.clone()),
        ..AppConfig::default()
    };
    let jobs2 = instance_manager::JobManager::with_noop_sink(config2.database_path()).unwrap();
    let manager2 = InstanceManager::new(config2, jobs2, Arc::new(NoopSink));
    let listed = manager2.list_instances().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, created.id);

    // Rename moves the directory and updates the index.
    let renamed = manager2
        .rename_instance(RenameInstanceInput {
            id: created.id,
            new_name: "Vanilla Renamed".to_string(),
        })
        .await
        .unwrap();
    assert_eq!(renamed.name, "Vanilla Renamed");
    assert!(root.join("instances").join("vanilla-renamed").exists());
    assert!(!root.join("instances").join("vanilla-test").exists());

    // The create job completed and is listed.
    let jobs = manager2.jobs().list().await;
    assert!(
        jobs.iter().any(|j| j.state == JobState::Completed),
        "expected a completed job, got {jobs:?}"
    );

    // Delete removes the directory and the row.
    manager2.delete_instance(created.id).await.unwrap();
    assert_eq!(manager2.list_instances().unwrap().len(), 0);
    assert!(!root.join("instances").join("vanilla-renamed").exists());
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn validation_rejects_bad_input() {
    let (root, manager) = test_setup("validation");
    let bad_version = manager
        .create_instance(CreateInstanceInput {
            name: "Bad".to_string(),
            game_version: "not-a-version".to_string(),
            loader: None,
            memory_min_mb: None,
            memory_max_mb: None,
            resolution: None,
            java_executable: None,
        })
        .await;
    assert!(bad_version.is_err());

    let empty_name = manager
        .create_instance(CreateInstanceInput {
            name: "   ".to_string(),
            game_version: "1.21.1".to_string(),
            loader: None,
            memory_min_mb: None,
            memory_max_mb: None,
            resolution: None,
            java_executable: None,
        })
        .await;
    assert!(empty_name.is_err());

    let bad_memory = manager
        .create_instance(CreateInstanceInput {
            name: "Bad Memory".to_string(),
            game_version: "1.21.1".to_string(),
            loader: Some(Loader {
                kind: LoaderType::Fabric,
                version: "0.16.9".to_string(),
            }),
            memory_min_mb: Some(8192),
            memory_max_mb: Some(1024),
            resolution: None,
            java_executable: None,
        })
        .await;
    assert!(bad_memory.is_err());
    assert_eq!(manager.list_instances().unwrap().len(), 0);

    // Unknown ids fail cleanly instead of panicking.
    assert!(manager.get_instance(Uuid::new_v4()).is_err());
    assert!(manager.delete_instance(Uuid::new_v4()).await.is_err());
    let _ = std::fs::remove_dir_all(&root);
}
