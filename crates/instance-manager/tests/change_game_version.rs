//! Change an instance's Minecraft version (`change_game_version`):
//! validation (bad format, same version, version missing from the
//! Mojang manifest), the active-install guard, and the state
//! transition — game version updated, loader cleared, old
//! installed-file rows deleted, an `InstallGame` job started.
//!
//! The background install itself is not awaited here: the fixture
//! manifest serves the new version's JSON with a bogus client URL
//! on purpose, so the spawned install fails in the background
//! while the assertions below only cover the fields the installer
//! never touches (game version, loader, installed-file rows, the
//! returned job). The full install path is covered by
//! `install_loader.rs` / `launch.rs` against the complete 1.21.1
//! fixture.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use instance_manager::{CreateInstanceInput, InstanceManager, job_manager::NoopSink};
use launcher_config::AppConfig;
use launcher_core::{InstallStatus, JobType, Loader, LoaderType};
use launcher_storage::installed_files::{self, InstalledFile};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// Minimal HTTP server: `GET <path>` -> bytes from the route map.
struct FixtureServer {
    base_url: String,
    routes: Arc<std::sync::Mutex<HashMap<String, Vec<u8>>>>,
}

impl FixtureServer {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let routes = Arc::new(std::sync::Mutex::new(HashMap::<String, Vec<u8>>::new()));
        let r = routes.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let r = r.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 8192];
                    let Ok(n) = socket.read(&mut buf).await else {
                        return;
                    };
                    let request = String::from_utf8_lossy(&buf[..n]).to_string();
                    let path = request.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let (status, body) = match r.lock().unwrap().get(&path) {
                        Some(bytes) => ("200 OK", bytes.clone()),
                        None => ("404 Not Found", Vec::new()),
                    };
                    let response = format!(
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                    let _ = socket.write_all(&body).await;
                });
            }
        });
        Self {
            base_url: format!("http://127.0.0.1:{}", addr.port()),
            routes,
        }
    }

    fn serve(&self, path: &str, bytes: Vec<u8>) {
        self.routes.lock().unwrap().insert(path.to_string(), bytes);
    }
}

/// Manifest with 1.21.1 + 1.20.1. The 1.20.1 version JSON is
/// minimal (main class, bogus client URL, no libraries): enough
/// for the manifest check, and its install is expected to fail
/// in the background — these tests never await it.
fn serve_manifest(server: &FixtureServer) {
    let version_1201 = json!({
        "id": "1.20.1", "type": "release",
        "mainClass": "net.minecraft.client.main.Main",
        "downloads": {"client": {
            "sha1": "0000000000000000000000000000000000000000",
            "size": 1,
            "url": "https://example.invalid/client.jar",
        }},
        "javaVersion": {"component": "java-runtime-alpha", "majorVersion": 21},
        "libraries": [],
    });
    server.serve("/1.20.1.json", serde_json::to_vec(&version_1201).unwrap());
    let manifest = json!({
        "latest": {"release": "1.21.1", "snapshot": "1.21.1"},
        "versions": [
            {"id": "1.21.1", "type": "release",
             "url": format!("{}/1.21.1.json", server.base_url),
             "time": "2024-08-08T08:19:00+00:00",
             "releaseTime": "2024-08-08T08:23:23+00:00"},
            {"id": "1.20.1", "type": "release",
             "url": format!("{}/1.20.1.json", server.base_url),
             "time": "2023-06-07T11:07:00+00:00",
             "releaseTime": "2023-06-07T11:07:00+00:00"},
        ],
    });
    server.serve(
        "/version_manifest_v2.json",
        serde_json::to_vec(&manifest).unwrap(),
    );
}

async fn setup(name: &str, server: &FixtureServer) -> (PathBuf, InstanceManager) {
    let root = std::env::temp_dir().join(format!("stratus-change-version-it-{name}"));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let config = AppConfig {
        data_root: Some(root.clone()),
        ..AppConfig::default()
    };
    let jobs = instance_manager::JobManager::with_noop_sink(config.database_path()).unwrap();
    let cache_dir = config.effective_data_root().join("cache");
    let vm = Arc::new(version_manager::VersionManager::with_manifest_url(
        cache_dir.clone(),
        format!("{}/version_manifest_v2.json", server.base_url),
        true,
    ));
    let manager = InstanceManager::new(config, jobs, Arc::new(NoopSink))
        .with_version_manager(vm)
        .with_install_overrides(true, Some(format!("{}/resources", server.base_url)));
    (root, manager)
}

async fn create_instance(
    manager: &InstanceManager,
    name: &str,
    game_version: &str,
    loader: Option<Loader>,
) -> launcher_core::Instance {
    manager
        .create_instance(CreateInstanceInput {
            name: name.to_string(),
            game_version: game_version.to_string(),
            loader,
            memory_min_mb: None,
            memory_max_mb: None,
            resolution: None,
            java_executable: None,
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn change_game_version_rejects_invalid_version() {
    let server = FixtureServer::start().await;
    serve_manifest(&server);
    let (_root, manager) = setup("invalid", &server).await;
    let instance = create_instance(&manager, "Test", "1.21.1", None).await;
    let err = manager
        .change_game_version(instance.id, "banana")
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("not a valid Minecraft version"),
        "unexpected error: {err}"
    );
}

#[tokio::test]
async fn change_game_version_rejects_same_version() {
    let server = FixtureServer::start().await;
    serve_manifest(&server);
    let (_root, manager) = setup("same", &server).await;
    let instance = create_instance(&manager, "Test", "1.21.1", None).await;
    let err = manager
        .change_game_version(instance.id, "1.21.1")
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("already on Minecraft 1.21.1"),
        "unexpected error: {err}"
    );
}

#[tokio::test]
async fn change_game_version_rejects_unknown_version() {
    let server = FixtureServer::start().await;
    serve_manifest(&server);
    let (_root, manager) = setup("unknown", &server).await;
    let instance = create_instance(&manager, "Test", "1.21.1", None).await;
    // Valid shape, but not in the fixture manifest.
    let err = manager
        .change_game_version(instance.id, "1.20.2")
        .await
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("was not found in the version list"),
        "unexpected error: {err}"
    );
}

#[tokio::test]
async fn change_game_version_refuses_while_install_running() {
    let server = FixtureServer::start().await;
    serve_manifest(&server);
    let (_root, manager) = setup("guard", &server).await;
    let instance = create_instance(&manager, "Test", "1.21.1", None).await;
    // A stuck InstallGame job (created directly — no real
    // install needed to exercise the guard).
    let _job = manager
        .jobs()
        .create(
            JobType::InstallGame,
            Some(instance.id),
            Some("stuck install".to_string()),
        )
        .await
        .unwrap();
    let err = manager
        .change_game_version(instance.id, "1.20.1")
        .await
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("wait for the running install to finish"),
        "unexpected error: {err}"
    );
}

#[tokio::test]
async fn change_game_version_updates_record_clears_loader_and_starts_install() {
    let server = FixtureServer::start().await;
    serve_manifest(&server);
    let (root, manager) = setup("happy", &server).await;
    let loader = Loader {
        kind: LoaderType::Fabric,
        version: "0.16.9".to_string(),
    };
    let instance = create_instance(&manager, "Test", "1.21.1", Some(loader)).await;
    assert!(instance.loader.is_some());
    // A leftover installed-file row from the old version must be
    // gone after the change.
    let config = AppConfig {
        data_root: Some(root.clone()),
        ..AppConfig::default()
    };
    {
        let conn = launcher_storage::open(&config.database_path()).unwrap();
        installed_files::record_all(
            &conn,
            &instance.id,
            &[InstalledFile::new(
                instance.id,
                "version_json",
                "meta/versions/1.21.1/1.21.1.json",
                None,
                None,
            )],
        )
        .unwrap();
    }

    let job = manager
        .change_game_version(instance.id, "1.20.1")
        .await
        .unwrap();
    assert_eq!(job.kind, JobType::InstallGame);
    assert_eq!(job.instance_id, Some(instance.id));

    let updated = manager.get_instance(instance.id).unwrap();
    assert_eq!(updated.game_version, "1.20.1");
    assert!(updated.loader.is_none(), "loader must be cleared");
    assert_eq!(updated.loader_install_status, InstallStatus::NotInstalled);
    assert_eq!(updated.install_status, InstallStatus::NotInstalled);
    let conn = launcher_storage::open(&config.database_path()).unwrap();
    let rows = installed_files::list_for_instance(&conn, &instance.id).unwrap();
    assert!(
        rows.is_empty(),
        "old installed-file rows must be deleted, found {}",
        rows.len()
    );
}
