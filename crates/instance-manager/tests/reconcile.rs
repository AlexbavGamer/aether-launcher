//! Startup reconciliation (audit P-1, P-5): `instance.json` on
//! disk is the source of truth, SQLite is the index. A missing
//! index row is re-created from the JSON, a row without a
//! directory is reported (never deleted silently), and an
//! install interrupted by a crash is reset to `Failed`.

use std::sync::Arc;

use instance_manager::{CreateInstanceInput, InstanceManager, job_manager::NoopSink};
use launcher_config::AppConfig;
use launcher_core::{InstallStatus, Instance};
use launcher_storage::instances as instance_store;

fn test_setup(name: &str) -> (std::path::PathBuf, InstanceManager) {
    let root = std::env::temp_dir().join(format!("stratus-it-reconcile-{name}"));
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

fn fresh_manager(root: &std::path::Path) -> InstanceManager {
    let config = AppConfig {
        data_root: Some(root.to_path_buf()),
        ..AppConfig::default()
    };
    let jobs = instance_manager::JobManager::with_noop_sink(config.database_path()).unwrap();
    InstanceManager::new(config, jobs, Arc::new(NoopSink))
}

async fn make_instance(manager: &InstanceManager, name: &str) -> Instance {
    manager
        .create_instance(CreateInstanceInput {
            name: name.to_string(),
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

/// Write an instance record straight to disk + index (as if a
/// previous run had left it there), bypassing the manager.
fn write_record(root: &std::path::Path, instance: &Instance) {
    let dir = std::path::Path::new(&instance.game_directory);
    std::fs::create_dir_all(dir.join("minecraft")).unwrap();
    std::fs::write(
        dir.join("instance.json"),
        serde_json::to_string_pretty(instance).unwrap(),
    )
    .unwrap();
    let config = AppConfig {
        data_root: Some(root.to_path_buf()),
        ..AppConfig::default()
    };
    let conn = launcher_storage::open(&config.database_path()).unwrap();
    match instance_store::update(&conn, instance) {
        Ok(()) => {}
        Err(_) => instance_store::insert(&conn, instance).unwrap(),
    }
}

#[tokio::test]
async fn reconcile_reindexes_instance_json_missing_from_db() {
    let (root, manager) = test_setup("reindex");
    let created = make_instance(&manager, "Reindex Me").await;
    // Lose the index row, keep the directory.
    let conn = launcher_storage::open(&manager.config().database_path()).unwrap();
    instance_store::delete(&conn, &created.id.to_string()).unwrap();
    drop(conn);
    assert!(manager.list_instances().unwrap().is_empty());

    let fresh = fresh_manager(&root);
    let report = fresh.reconcile_on_startup().unwrap();
    assert_eq!(report.reindexed, vec![created.id]);
    assert!(report.orphan_rows.is_empty());
    let listed = fresh.list_instances().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, created.id);
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn reconcile_reports_orphan_row_without_directory() {
    let (root, manager) = test_setup("orphan-row");
    let created = make_instance(&manager, "Orphan Row").await;
    std::fs::remove_dir_all(&created.game_directory).unwrap();

    let fresh = fresh_manager(&root);
    let report = fresh.reconcile_on_startup().unwrap();
    assert_eq!(report.orphan_rows, vec![created.id]);
    // The row is kept: it is the only trace left of the instance.
    assert_eq!(fresh.list_instances().unwrap().len(), 1);
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn reconcile_resets_interrupted_installs() {
    let (root, manager) = test_setup("reset-installing");
    let mut created = make_instance(&manager, "Interrupted").await;
    created.install_status = InstallStatus::Installing;
    created.install_error = None;
    created.loader_install_status = InstallStatus::Installing;
    created.loader_install_error = None;
    write_record(&root, &created);

    let fresh = fresh_manager(&root);
    let report = fresh.reconcile_on_startup().unwrap();
    assert_eq!(report.reset_installing, vec![created.id]);
    assert_eq!(report.reset_loader_installing, vec![created.id]);
    let after = fresh.get_instance(created.id).unwrap();
    assert_eq!(after.install_status, InstallStatus::Failed);
    assert_eq!(after.install_error.as_deref(), Some("interrupted"));
    assert_eq!(after.loader_install_status, InstallStatus::Failed);
    assert_eq!(after.loader_install_error.as_deref(), Some("interrupted"));
    // The JSON on disk was updated too, not just the index.
    let from_disk: Instance = serde_json::from_str(
        &std::fs::read_to_string(
            std::path::Path::new(&created.game_directory).join("instance.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(from_disk.install_status, InstallStatus::Failed);
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn reconcile_keeps_installing_with_an_active_job() {
    let (root, manager) = test_setup("active-job");
    let mut created = make_instance(&manager, "Still Installing").await;
    created.install_status = InstallStatus::Installing;
    write_record(&root, &created);
    // An active (non-terminal) install job for this instance.
    manager
        .jobs()
        .create(
            launcher_core::JobType::InstallGame,
            Some(created.id),
            Some("Install Minecraft 1.21.1".to_string()),
        )
        .await
        .unwrap();

    let report = manager.reconcile_on_startup().unwrap();
    assert!(report.reset_installing.is_empty());
    assert_eq!(
        manager.get_instance(created.id).unwrap().install_status,
        InstallStatus::Installing
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn reconcile_leaves_corrupt_instance_json_alone() {
    let (root, manager) = test_setup("corrupt-json");
    let dir = root.join("instances").join("broken");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("instance.json"), "{not json").unwrap();

    let report = manager.reconcile_on_startup().unwrap();
    assert_eq!(report.orphan_dirs, vec![dir.clone()]);
    assert!(report.reindexed.is_empty());
    // The corrupt file was not deleted or overwritten.
    assert_eq!(
        std::fs::read_to_string(dir.join("instance.json")).unwrap(),
        "{not json"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// Build a legacy-layout instance on disk (as a pre-refactor
/// run would have left it): `.minecraft/` with a version JSON,
/// a library and game content — and mark it installed in the
/// record. The record is written straight to disk + index, and
/// NO `minecraft/` directory is created, so the migration takes
/// the rename fast path.
fn write_legacy_instance(root: &std::path::Path, instance: &Instance, with_version_json: bool) {
    let dir = std::path::Path::new(&instance.game_directory);
    let legacy = dir.join(".minecraft");
    if with_version_json {
        std::fs::create_dir_all(legacy.join("versions/1.21.1")).unwrap();
        let version = serde_json::json!({
            "id": "1.21.1", "type": "release",
            "mainClass": "net.minecraft.client.main.Main",
            "downloads": {"client": {
                "sha1": "0000000000000000000000000000000000000000",
                "size": 1,
                "url": "https://example.invalid/client.jar",
            }},
            "javaVersion": {"component": "java-runtime-alpha", "majorVersion": 21},
            "libraries": [],
        });
        std::fs::write(
            legacy.join("versions/1.21.1/1.21.1.json"),
            serde_json::to_string(&version).unwrap(),
        )
        .unwrap();
    }
    let lib = legacy.join("libraries/com/example/lib/1.0/lib-1.0.jar");
    std::fs::create_dir_all(lib.parent().unwrap()).unwrap();
    std::fs::write(&lib, b"fake-lib-bytes").unwrap();
    // Game content that must survive the move untouched.
    std::fs::create_dir_all(legacy.join("mods")).unwrap();
    std::fs::write(legacy.join("mods/fake-mod.jar"), b"fake-mod").unwrap();
    std::fs::create_dir_all(legacy.join("saves/world1")).unwrap();
    std::fs::write(legacy.join("saves/world1/level.dat"), b"fake-level").unwrap();
    std::fs::create_dir_all(legacy.join("config")).unwrap();
    std::fs::write(legacy.join("config/options.txt"), b"opt").unwrap();
    let mut instance = instance.clone();
    instance.install_status = InstallStatus::Installed;
    std::fs::write(
        dir.join("instance.json"),
        serde_json::to_string_pretty(&instance).unwrap(),
    )
    .unwrap();
    let config = AppConfig {
        data_root: Some(root.to_path_buf()),
        ..AppConfig::default()
    };
    let conn = launcher_storage::open(&config.database_path()).unwrap();
    match instance_store::update(&conn, &instance) {
        Ok(()) => {}
        Err(_) => instance_store::insert(&conn, &instance).unwrap(),
    }
}

#[tokio::test]
async fn reconcile_migrates_legacy_instance_layout() {
    let (root, manager) = test_setup("migrate-legacy");
    let created = make_instance(&manager, "Legacy Instance").await;
    write_legacy_instance(&root, &created, true);

    let fresh = fresh_manager(&root);
    let report = fresh.reconcile_on_startup().unwrap();
    assert_eq!(report.migrated_layouts, vec![created.id]);
    assert!(report.layout_partials.is_empty());
    assert!(report.layout_skipped.is_empty());

    // Shared files moved to the data root.
    assert!(root.join("meta/versions/1.21.1/1.21.1.json").exists());
    assert!(
        root.join("libraries/com/example/lib/1.0/lib-1.0.jar")
            .exists()
    );
    // The legacy directory is gone; the game content moved
    // to `minecraft/` byte for byte.
    let dir = std::path::Path::new(&created.game_directory);
    assert!(!dir.join(".minecraft").exists());
    assert_eq!(
        std::fs::read(dir.join("minecraft/mods/fake-mod.jar")).unwrap(),
        b"fake-mod"
    );
    assert_eq!(
        std::fs::read(dir.join("minecraft/saves/world1/level.dat")).unwrap(),
        b"fake-level"
    );
    assert_eq!(
        std::fs::read(dir.join("minecraft/config/options.txt")).unwrap(),
        b"opt"
    );
    // The instance stays installed: its version JSON is in
    // the shared location now.
    let after = fresh.get_instance(created.id).unwrap();
    assert_eq!(after.install_status, InstallStatus::Installed);
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn reconcile_marks_instance_failed_when_version_json_missing_after_migration() {
    let (root, manager) = test_setup("migrate-no-version");
    let created = make_instance(&manager, "No Version JSON").await;
    // No version JSON at all: the game content still migrates,
    // but the install cannot be trusted without it.
    write_legacy_instance(&root, &created, false);

    let fresh = fresh_manager(&root);
    let report = fresh.reconcile_on_startup().unwrap();
    assert_eq!(report.migrated_layouts, vec![created.id]);
    let dir = std::path::Path::new(&created.game_directory);
    assert!(!dir.join(".minecraft").exists());
    assert!(dir.join("minecraft/mods/fake-mod.jar").exists());
    let after = fresh.get_instance(created.id).unwrap();
    assert_eq!(after.install_status, InstallStatus::Failed);
    let error = after.install_error.expect("a reinstall hint is recorded");
    assert!(error.contains("install the game again"), "error: {error}");
    let _ = std::fs::remove_dir_all(&root);
}
