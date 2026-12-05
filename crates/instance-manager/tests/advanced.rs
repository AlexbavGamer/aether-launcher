//! End-to-end Fase 7 proof at the `instance-manager` level:
//! create an instance, manage its content through the manager
//! (the same path the Tauri commands use), duplicate it, back it
//! up, restore the backup as a new instance, and export a
//! diagnostics report. No game download, no real mods — the
//! `.jar` files are minimal ZIPs with a `fabric.mod.json`.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use instance_manager::{CreateInstanceInput, InstanceManager, job_manager::NoopSink};
use launcher_config::AppConfig;
use mod_manager::BackupSelection;

fn test_setup(name: &str) -> (PathBuf, InstanceManager) {
    let root = std::env::temp_dir().join(format!("aether-it-adv-{name}"));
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

fn fake_jar(path: &Path, json: &str) {
    let file = std::fs::File::create(path).unwrap();
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file("fabric.mod.json", options).unwrap();
    zip.write_all(json.as_bytes()).unwrap();
    zip.finish().unwrap();
}

async fn create_vanilla(manager: &InstanceManager, name: &str) -> launcher_core::Instance {
    manager
        .create_instance(CreateInstanceInput {
            name: name.to_string(),
            game_version: "1.21.1".to_string(),
            loader: None,
            memory_min_mb: Some(512),
            memory_max_mb: Some(4096),
            resolution: None,
            java_executable: None,
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn mod_lifecycle_through_manager() {
    let (root, manager) = test_setup("mods");
    let instance = create_vanilla(&manager, "Modded").await;

    // No mods yet: honest empty list.
    assert!(manager.list_mods(instance.id).unwrap().is_empty());

    let source = root.join("sodium.jar");
    fake_jar(
        &source,
        r#"{"id":"sodium","version":"0.6.0","name":"Sodium","authors":["jellysquid"]}"#,
    );
    let added = manager.add_mod(instance.id, &source).await.unwrap();
    assert_eq!(added.name, "Sodium");
    assert!(added.enabled);

    let disabled = manager
        .set_mod_enabled(instance.id, "sodium.jar", false)
        .await
        .unwrap();
    assert!(!disabled.enabled);
    assert!(!manager.list_mods(instance.id).unwrap()[0].enabled);

    manager
        .remove_mod(instance.id, "sodium.jar.disabled")
        .await
        .unwrap();
    assert!(manager.list_mods(instance.id).unwrap().is_empty());

    // A non-JAR is rejected, and a traversal name is rejected.
    let bad = root.join("notes.txt");
    std::fs::write(&bad, b"hello").unwrap();
    assert!(manager.add_mod(instance.id, &bad).await.is_err());
    assert!(
        manager
            .set_mod_enabled(instance.id, "../evil.jar", true)
            .await
            .is_err()
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn restore_drops_dangerous_args_and_unknown_java() {
    // S-2: a crafted backup whose `instance.json` carries a
    // `-javaagent` and a `java_executable` pointing at an
    // arbitrary binary must not smuggle them into the restored
    // instance. Safe tuning survives.
    let (root, manager) = test_setup("restore-evil");
    let mut evil = launcher_core::Instance::new(
        "Evil Pack".to_string(),
        "1.21.1".to_string(),
        None,
        "/tmp/evil-pack".to_string(),
    );
    evil.jvm_arguments = vec![
        "-XX:+UseG1GC".to_string(),
        "-javaagent:/tmp/evil.jar".to_string(),
        "-Xbootclasspath/p:/tmp/evil".to_string(),
    ];
    evil.game_arguments = vec!["-cp".to_string(), "--server".to_string()];
    evil.java_executable = Some("/tmp/evil-java".to_string());
    let instance_json = serde_json::to_string(&evil).unwrap();
    let backup_json = r#"{"format_version": 1, "instance_name": "Evil Pack",
        "game_version": "1.21.1", "created_at": "2026-12-05T00:00:00Z",
        "selection": {"saves": true, "mods": true, "resource_packs": true,
                      "shaders": true, "config": true, "options": true},
        "entries": []}"#;
    let backup_path = root.join("evil.zip");
    {
        let file = std::fs::File::create(&backup_path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("backup.json", options).unwrap();
        zip.write_all(backup_json.as_bytes()).unwrap();
        zip.start_file("instance.json", options).unwrap();
        zip.write_all(instance_json.as_bytes()).unwrap();
        zip.finish().unwrap();
    }
    let restored = manager.restore_instance(&backup_path, None).await.unwrap();
    assert_eq!(
        restored.jvm_arguments,
        vec!["-XX:+UseG1GC".to_string()],
        "safe tuning survives, the agent must be dropped"
    );
    assert_eq!(restored.game_arguments, vec!["--server".to_string()]);
    assert!(!restored.custom_args_trusted);
    assert_eq!(
        restored.java_executable, None,
        "a java_executable that is not a detected installation must be dropped"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn duplicate_backup_restore_and_diagnostics() {
    let (root, manager) = test_setup("dup");
    let instance = create_vanilla(&manager, "Original").await;

    // Give the instance some content: a mod and a world.
    let source = root.join("mod.jar");
    fake_jar(&source, r#"{"id":"m","version":"1.0","name":"M"}"#);
    manager.add_mod(instance.id, &source).await.unwrap();
    let world_zip = root.join("world.zip");
    {
        let file = std::fs::File::create(&world_zip).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("Survival/level.dat", options).unwrap();
        zip.write_all(b"level").unwrap();
        zip.finish().unwrap();
    }
    manager.add_world(instance.id, &world_zip).await.unwrap();
    assert_eq!(manager.list_worlds(instance.id).unwrap().len(), 1);

    // Duplicate: new id, new name, same content.
    let copy = manager.duplicate_instance(instance.id).await.unwrap();
    assert_ne!(copy.id, instance.id);
    assert_eq!(copy.name, "Original (cópia)");
    assert_eq!(manager.list_mods(copy.id).unwrap().len(), 1);
    assert_eq!(manager.list_worlds(copy.id).unwrap().len(), 1);
    assert_eq!(manager.list_instances().unwrap().len(), 2);

    // Backup the original, then restore it as a third instance.
    let backup_path = manager
        .backup_instance(instance.id, BackupSelection::default(), None)
        .await
        .unwrap();
    assert!(backup_path.exists());
    assert!(backup_path.starts_with(root.join("backups")));
    let restored = manager.restore_instance(&backup_path, None).await.unwrap();
    assert_eq!(restored.name, "Original (2)");
    assert_eq!(
        restored.install_status,
        launcher_core::InstallStatus::NotInstalled,
        "game files are not in a backup, so the restored instance must reinstall"
    );
    assert_eq!(manager.list_mods(restored.id).unwrap().len(), 1);
    assert_eq!(manager.list_worlds(restored.id).unwrap().len(), 1);

    // A corrupted backup is rejected before creating anything.
    let bad = root.join("bad.zip");
    std::fs::write(&bad, b"not a zip").unwrap();
    assert!(manager.restore_instance(&bad, None).await.is_err());
    assert_eq!(manager.list_instances().unwrap().len(), 3);

    // Diagnostics: written under the data root, no secrets.
    let diag = manager.export_diagnostics().await.unwrap();
    assert!(diag.exists());
    let text = std::fs::read_to_string(&diag).unwrap();
    assert!(text.contains("Original"));
    assert!(text.contains("1.21.1"));
    assert!(!text.contains(&root.to_string_lossy().to_string()));
    let _ = std::fs::remove_dir_all(&root);
}
