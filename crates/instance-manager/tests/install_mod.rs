//! End-to-end `install_mod` against a local fixture server:
//! Modrinth versions + the mod JAR itself, all served locally
//! — no Modrinth, no real Java. Covers the happy path
//! (download with SHA-1 validation, install through
//! `mod_manager::add_mod`, duplicate refused), the
//! Minecraft-version compatibility check, the Vanilla
//! (no loader) refusal, and a version whose file has no
//! download URL (blocked distribution).

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use instance_manager::{CreateInstanceInput, InstanceManager, job_manager::NoopSink};
use launcher_config::AppConfig;
use launcher_core::{Loader, LoaderType};
use modpack_manager::{ModpackManager, ProviderKind};
use provider_modrinth::ModrinthClient;
use serde_json::{Value, json};
use sha1::{Digest, Sha1};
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

fn sha1_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha1::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// A minimal Fabric mod JAR: a ZIP with `fabric.mod.json`.
fn fake_mod_jar_bytes() -> Vec<u8> {
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut buf);
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("fabric.mod.json", options).unwrap();
        zip.write_all(br#"{"id":"coolmod","version":"1.0.0","name":"Cool Mod"}"#)
            .unwrap();
        zip.finish().unwrap();
    }
    buf.into_inner()
}

async fn setup(name: &str, server: &FixtureServer) -> (PathBuf, InstanceManager) {
    let root = std::env::temp_dir().join(format!("aether-mod-it-{name}"));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let config = AppConfig {
        data_root: Some(root.clone()),
        ..AppConfig::default()
    };
    let jobs = instance_manager::JobManager::with_noop_sink(config.database_path()).unwrap();
    let modrinth = Arc::new(ModrinthClient::with_options(server.base_url.clone(), true));
    let pm = Arc::new(ModpackManager::new().with_provider(modrinth));
    let manager = InstanceManager::new(config, jobs, Arc::new(NoopSink))
        .with_modpack_manager(pm)
        .with_install_overrides(true, None);
    (root, manager)
}

/// The exact versions URL `install_mod` asks for: the instance
/// is Fabric 1.21.1, so the provider filters by both.
fn versions_path() -> String {
    "/v2/project/coolmod/version?game_versions=%5B%221.21.1%22%5D&loaders=%5B%22fabric%22%5D"
        .to_string()
}

fn versions_json(game_versions: &[&str], file: Value) -> Vec<u8> {
    serde_json::to_vec(&json!([{
        "id": "v1", "project_id": "coolmod", "name": "Cool Mod 1.0.0",
        "version_number": "1.0.0", "game_versions": game_versions, "loaders": ["fabric"],
        "files": [file]
    }]))
    .unwrap()
}

fn file_json(url: Option<&str>, sha1: &str, size: u64) -> Value {
    let mut file = json!({
        "hashes": {"sha1": sha1},
        "filename": "coolmod-1.0.0.jar", "primary": true, "size": size
    });
    if let Some(url) = url {
        file["url"] = json!(url);
    }
    file
}

async fn create_instance(
    manager: &InstanceManager,
    loader: Option<Loader>,
) -> launcher_core::Instance {
    manager
        .create_instance(CreateInstanceInput {
            name: "Teste".to_string(),
            game_version: "1.21.1".to_string(),
            loader,
            memory_min_mb: None,
            memory_max_mb: None,
            resolution: None,
            java_executable: None,
        })
        .await
        .unwrap()
}

fn fabric_loader() -> Loader {
    Loader {
        kind: LoaderType::Fabric,
        version: "0.16.9".to_string(),
    }
}

#[tokio::test]
async fn install_mod_happy_path_and_duplicate_refused() {
    let server = FixtureServer::start().await;
    let jar = fake_mod_jar_bytes();
    let sha1 = sha1_hex(&jar);
    server.serve("/files/coolmod-1.0.0.jar", jar.clone());
    server.serve(
        &versions_path(),
        versions_json(
            &["1.21.1"],
            file_json(
                Some(&format!("{}/files/coolmod-1.0.0.jar", server.base_url)),
                &sha1,
                jar.len() as u64,
            ),
        ),
    );
    let (root, manager) = setup("happy", &server).await;
    let instance = create_instance(&manager, Some(fabric_loader())).await;

    let installed = manager
        .install_mod(instance.id, ProviderKind::Modrinth, "coolmod", "v1")
        .await
        .unwrap();
    assert_eq!(installed.file_name, "coolmod-1.0.0.jar");
    assert_eq!(installed.name, "Cool Mod");
    assert!(installed.enabled);
    assert!(
        Path::new(&instance.game_directory)
            .join(".minecraft")
            .join("mods")
            .join("coolmod-1.0.0.jar")
            .is_file()
    );
    assert_eq!(manager.list_mods(instance.id).unwrap().len(), 1);

    // The same mod again is refused, before any re-download.
    let err = manager
        .install_mod(instance.id, ProviderKind::Modrinth, "coolmod", "v1")
        .await
        .unwrap_err();
    assert!(err.to_string().contains("already installed"), "{err}");
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn install_mod_rejects_incompatible_minecraft_version() {
    let server = FixtureServer::start().await;
    let jar = fake_mod_jar_bytes();
    let sha1 = sha1_hex(&jar);
    server.serve(
        &versions_path(),
        versions_json(
            &["1.20.1"],
            file_json(
                Some(&format!("{}/files/coolmod-1.0.0.jar", server.base_url)),
                &sha1,
                jar.len() as u64,
            ),
        ),
    );
    let (root, manager) = setup("incompatible", &server).await;
    let instance = create_instance(&manager, Some(fabric_loader())).await;

    let err = manager
        .install_mod(instance.id, ProviderKind::Modrinth, "coolmod", "v1")
        .await
        .unwrap_err();
    assert!(err.to_string().contains("1.20.1"), "{err}");
    assert!(
        !Path::new(&instance.game_directory)
            .join(".minecraft")
            .join("mods")
            .join("coolmod-1.0.0.jar")
            .exists()
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn install_mod_rejects_vanilla_instance() {
    let server = FixtureServer::start().await;
    let (root, manager) = setup("vanilla", &server).await;
    let instance = create_instance(&manager, None).await;

    let err = manager
        .install_mod(instance.id, ProviderKind::Modrinth, "coolmod", "v1")
        .await
        .unwrap_err();
    assert!(err.to_string().contains("no loader"), "{err}");
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn install_mod_rejects_version_without_download_url() {
    // A version whose file carries no URL (a CurseForge author
    // blocked distribution) fails honestly instead of
    // downloading nothing.
    let server = FixtureServer::start().await;
    let jar = fake_mod_jar_bytes();
    let sha1 = sha1_hex(&jar);
    server.serve(
        &versions_path(),
        versions_json(&["1.21.1"], file_json(None, &sha1, jar.len() as u64)),
    );
    let (root, manager) = setup("blocked", &server).await;
    let instance = create_instance(&manager, Some(fabric_loader())).await;

    let err = manager
        .install_mod(instance.id, ProviderKind::Modrinth, "coolmod", "v1")
        .await
        .unwrap_err();
    assert!(err.to_string().contains("cannot be downloaded"), "{err}");
    let _ = std::fs::remove_dir_all(&root);
}
