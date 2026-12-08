//! End-to-end Vanilla install against a local fixture server:
//! manifest + version JSON + client JAR + libraries + natives +
//! asset index + asset objects, all served locally — no Mojang, no
//! full game download. Covers the happy path (transactional
//! promotion + installed_files records) and a hash-mismatch failure
//! (nothing promoted, instance marked Failed).

use std::collections::HashMap;
use std::io::Write;
use std::sync::Arc;

use instance_manager::{CreateInstanceInput, InstanceManager, job_manager::NoopSink};
use launcher_config::AppConfig;
use launcher_core::{InstallStatus, JobState};
use serde_json::json;
use sha1::{Digest, Sha1};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use uuid::Uuid;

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

fn natives_jar_bytes() -> Vec<u8> {
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut buf);
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("liblwjgl.so", options).unwrap();
        zip.write_all(b"native-bytes").unwrap();
        zip.start_file("META-INF/MANIFEST.MF", options).unwrap();
        zip.write_all(b"Manifest-Version: 1.0").unwrap();
        zip.finish().unwrap();
    }
    buf.into_inner()
}

/// Windows counterpart of `natives_jar_bytes`: same layout, `lwjgl.dll`
/// instead of `liblwjgl.so`, so the fixture is installable on Windows too.
fn natives_windows_jar_bytes() -> Vec<u8> {
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut buf);
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("lwjgl.dll", options).unwrap();
        zip.write_all(b"native-bytes").unwrap();
        zip.start_file("META-INF/MANIFEST.MF", options).unwrap();
        zip.write_all(b"Manifest-Version: 1.0").unwrap();
        zip.finish().unwrap();
    }
    buf.into_inner()
}

/// Platform-dependent expectations of the fixture: the Windows-only
/// library is downloaded on Windows (its rule allows only Windows),
/// so the install records one more file there.
fn expected_file_count() -> usize {
    if cfg!(target_os = "windows") { 9 } else { 8 }
}

fn natives_jar_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "lwjgl-3.3.3-natives-windows.jar"
    } else {
        "lwjgl-3.3.3-natives-linux.jar"
    }
}

fn natives_file_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "lwjgl.dll"
    } else {
        "liblwjgl.so"
    }
}

/// Build the whole fixture world for one server: returns the
/// manifest bytes. `client_bytes` is what the server serves at
/// /client.jar, while the metadata carries the sha1 of
/// `client_bytes_for_hash` — equal in the happy path, different in
/// the failure test. With `duplicate_asset_hash`, the asset index
/// lists a third object sharing the first object's hash — the real
/// 1.21.1 index does this for 23 hashes, and before the dedup fix
/// the install failed at the end on the UNIQUE constraint in
/// `installed_files`.
fn build_fixtures(
    server: &FixtureServer,
    client_bytes: &[u8],
    client_bytes_for_hash: &[u8],
    duplicate_asset_hash: bool,
) -> Vec<u8> {
    let base = &server.base_url;
    let logging = b"logging-jar-bytes".to_vec();
    let lwjgl = b"lwjgl-jar-bytes".to_vec();
    let natives = natives_jar_bytes();
    let natives_win = natives_windows_jar_bytes();
    let windows_only = b"windows-jar-bytes".to_vec();
    let asset_a = b"asset-a-bytes".to_vec();
    let asset_b = b"asset-b-bytes".to_vec();
    let hash_a = sha1_hex(&asset_a);
    let hash_b = sha1_hex(&asset_b);

    let mut objects = serde_json::Map::new();
    objects.insert(
        "icons/icon_16x16.png".to_string(),
        json!({"hash": hash_a, "size": asset_a.len()}),
    );
    objects.insert(
        "minecraft/lang/en_us.json".to_string(),
        json!({"hash": hash_b, "size": asset_b.len()}),
    );
    if duplicate_asset_hash {
        objects.insert(
            "icons/icon_32x32.png".to_string(),
            json!({"hash": hash_a, "size": asset_a.len()}),
        );
    }
    let index = json!({ "objects": objects });
    let index_bytes = serde_json::to_vec(&index).unwrap();

    let version = json!({
        "id": "1.21.1",
        "type": "release",
        "mainClass": "net.minecraft.client.main.Main",
        "assets": "1.21",
        "assetIndex": {
            "id": "1.21",
            "sha1": sha1_hex(&index_bytes),
            "size": index_bytes.len(),
            "totalSize": index_bytes.len(),
            "url": format!("{base}/assets.json"),
        },
        "downloads": {
            "client": {
                "sha1": sha1_hex(client_bytes_for_hash),
                "size": client_bytes.len(),
                "url": format!("{base}/client.jar"),
            },
        },
        "javaVersion": {"component": "java-runtime-alpha", "majorVersion": 21},
        "libraries": [
            {
                "name": "com.mojang:logging:1.4.0",
                "downloads": {"artifact": {
                    "path": "com/mojang/logging/1.4.0/logging-1.4.0.jar",
                    "sha1": sha1_hex(&logging), "size": logging.len(),
                    "url": format!("{base}/logging.jar"),
                }},
            },
            {
                "name": "org.lwjgl:lwjgl:3.3.3",
                "downloads": {
                    "artifact": {
                        "path": "org/lwjgl/lwjgl/3.3.3/lwjgl-3.3.3.jar",
                        "sha1": sha1_hex(&lwjgl), "size": lwjgl.len(),
                        "url": format!("{base}/lwjgl.jar"),
                    },
                    "classifiers": {
                        "natives-linux": {
                            "path": "org/lwjgl/lwjgl/3.3.3/lwjgl-3.3.3-natives-linux.jar",
                            "sha1": sha1_hex(&natives), "size": natives.len(),
                            "url": format!("{base}/lwjgl-natives.jar"),
                        },
                        "natives-windows": {
                            "path": "org/lwjgl/lwjgl/3.3.3/lwjgl-3.3.3-natives-windows.jar",
                            "sha1": sha1_hex(&natives_win), "size": natives_win.len(),
                            "url": format!("{base}/lwjgl-natives-win.jar"),
                        },
                    },
                },
                "natives": {"linux": "natives-linux", "windows": "natives-windows"},
                "extract": {"exclude": ["META-INF/"]},
            },
            {
                "name": "com.example:windows-only:1.0.0",
                "downloads": {"artifact": {
                    "path": "com/example/windows-only/1.0.0/windows-only-1.0.0.jar",
                    "sha1": sha1_hex(&windows_only), "size": windows_only.len(),
                    "url": format!("{base}/windows-only.jar"),
                }},
                "rules": [{"action": "allow", "os": {"name": "windows"}}],
            },
        ],
        "arguments": {"jvm": [], "game": []},
    });
    let version_bytes = serde_json::to_vec(&version).unwrap();
    let manifest = json!({
        "latest": {"release": "1.21.1", "snapshot": "1.21.1"},
        "versions": [{
            "id": "1.21.1", "type": "release",
            "url": format!("{base}/1.21.1.json"),
            "time": "2024-08-08T08:19:00+00:00",
            "releaseTime": "2024-08-08T08:23:23+00:00",
            "sha1": sha1_hex(&version_bytes),
            "complianceLevel": 1,
        }],
    });
    let manifest_bytes = serde_json::to_vec(&manifest).unwrap();

    server.serve("/version_manifest_v2.json", manifest_bytes.clone());
    server.serve("/1.21.1.json", version_bytes);
    server.serve("/assets.json", index_bytes);
    server.serve("/client.jar", client_bytes.to_vec());
    server.serve("/logging.jar", logging);
    server.serve("/lwjgl.jar", lwjgl);
    server.serve("/lwjgl-natives.jar", natives);
    server.serve("/lwjgl-natives-win.jar", natives_win);
    server.serve("/windows-only.jar", windows_only);
    server.serve(&format!("/resources/{}/{}", &hash_a[..2], hash_a), asset_a);
    server.serve(&format!("/resources/{}/{}", &hash_b[..2], hash_b), asset_b);
    manifest_bytes
}

async fn setup(name: &str, server: &FixtureServer) -> (std::path::PathBuf, InstanceManager) {
    let root = std::env::temp_dir().join(format!("stratus-install-it-{name}"));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let config = AppConfig {
        data_root: Some(root.clone()),
        ..AppConfig::default()
    };
    let jobs = instance_manager::JobManager::with_noop_sink(config.database_path()).unwrap();
    let cache_dir = config.effective_data_root().join("cache");
    let vm = Arc::new(version_manager::VersionManager::with_manifest_url(
        cache_dir,
        format!("{}/version_manifest_v2.json", server.base_url),
        true,
    ));
    let manager = InstanceManager::new(config, jobs, Arc::new(NoopSink))
        .with_version_manager(vm)
        .with_install_overrides(true, Some(format!("{}/resources", server.base_url)));
    (root, manager)
}

async fn wait_for_job(manager: &InstanceManager, job_id: Uuid) -> launcher_core::Job {
    wait_for_job_with_timeout(manager, job_id, 300, 100).await
}

async fn wait_for_job_with_timeout(
    manager: &InstanceManager,
    job_id: Uuid,
    attempts: u32,
    interval_ms: u64,
) -> launcher_core::Job {
    for _ in 0..attempts {
        let job = manager.jobs().get(job_id).await.unwrap();
        if job.state.is_terminal() {
            return job;
        }
        tokio::time::sleep(std::time::Duration::from_millis(interval_ms)).await;
    }
    panic!("job {job_id} did not finish in time");
}

async fn create_vanilla(manager: &InstanceManager) -> launcher_core::Instance {
    manager
        .create_instance(CreateInstanceInput {
            name: "Vanilla Test".to_string(),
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
async fn install_vanilla_happy_path() {
    let server = FixtureServer::start().await;
    let client = b"fake-client-jar-bytes".to_vec();
    build_fixtures(&server, &client, &client, false);
    let (root, manager) = setup("happy", &server).await;

    // The manifest is reachable through the manager.
    let versions = manager.get_game_versions().await.unwrap();
    assert_eq!(versions.len(), 1);
    assert_eq!(versions[0].id, "1.21.1");

    let instance = create_vanilla(&manager).await;
    assert_eq!(instance.install_status, InstallStatus::NotInstalled);

    let job = manager.install_vanilla(instance.id).await.unwrap();
    assert_eq!(job.kind, launcher_core::JobType::InstallGame);
    let job = wait_for_job(&manager, job.id).await;
    assert_eq!(job.state, JobState::Completed, "job error: {:?}", job.error);
    // Progress was reported in bytes.
    assert!(job.progress.is_some());

    let installed = manager.get_instance(instance.id).unwrap();
    assert_eq!(installed.install_status, InstallStatus::Installed);
    assert!(installed.installed_at.is_some());

    // Shared layout: the instance directory holds only the
    // game directory — no versions/ or libraries/ inside it.
    let instance_dir = root.join("instances").join("vanilla-test");
    assert!(!instance_dir.join(".minecraft").exists());
    assert!(!instance_dir.join("versions").exists());
    assert!(!instance_dir.join("libraries").exists());
    assert!(instance_dir.join("minecraft").is_dir());
    let meta = root.join("meta").join("versions").join("1.21.1");
    let libs = root.join("libraries");
    let assets_dir = root.join("assets");
    assert_eq!(std::fs::read(meta.join("1.21.1.jar")).unwrap(), client);
    let version_json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(meta.join("1.21.1.json")).unwrap()).unwrap();
    assert_eq!(version_json["id"], "1.21.1");
    assert!(
        libs.join("com/mojang/logging/1.4.0/logging-1.4.0.jar")
            .exists()
    );
    assert!(libs.join("org/lwjgl/lwjgl/3.3.3/lwjgl-3.3.3.jar").exists());
    assert!(
        libs.join("org/lwjgl/lwjgl/3.3.3")
            .join(natives_jar_name())
            .exists()
    );
    // The Windows-only library is filtered out by its rule on Linux,
    // and downloaded on Windows.
    if cfg!(target_os = "windows") {
        assert!(
            libs.join("com/example/windows-only/1.0.0/windows-only-1.0.0.jar")
                .exists()
        );
    } else {
        assert!(!libs.join("com/example/windows-only").exists());
    }
    // Natives extracted, META-INF excluded.
    let natives = meta.join("1.21.1-natives").join(natives_file_name());
    assert_eq!(std::fs::read(natives).unwrap(), b"native-bytes");
    assert!(!meta.join("1.21.1-natives/META-INF").exists());
    // Assets by hash.
    assert!(assets_dir.join("indexes/1.21.json").exists());
    let asset_files: Vec<_> = walkdir(&assets_dir.join("objects"));
    assert_eq!(asset_files.len(), 2);

    // installed_files: client + 2 artifacts + 1 native + index + 2 assets
    // + version json (8); on Windows the windows-only artifact adds one.
    let conn = launcher_storage::open(&manager.config().database_path()).unwrap();
    let files = launcher_storage::installed_files::list_for_instance(&conn, &instance.id).unwrap();
    assert_eq!(files.len(), expected_file_count(), "files: {files:?}");
    assert!(files.iter().any(|f| f.kind == "client_jar"));
    assert!(files.iter().any(|f| f.kind == "version_json"));
    // Shared rows are relative to the data root, not the instance.
    assert!(
        files
            .iter()
            .any(|f| f.relative_path == "meta/versions/1.21.1/1.21.1.jar")
    );
    assert!(
        files
            .iter()
            .any(|f| f.relative_path == "meta/versions/1.21.1/1.21.1.json")
    );

    // No staging leftovers.
    assert!(!root.join("staging").join(instance.id.to_string()).exists());
    let _ = std::fs::remove_dir_all(&root);
}

/// The real 1.21.1 asset index lists 23 hashes under two object
/// names each. Before the dedup fix, the install downloaded
/// everything and then failed at the very end with
/// "UNIQUE constraint failed: installed_files.instance_id,
/// installed_files.kind, installed_files.relative_path", leaving
/// the instance NotInstalled. The same instance must install on
/// retry after the fix — `record_all` clears the old rows first
/// and downloads re-validate by hash.
#[tokio::test]
async fn install_vanilla_duplicate_asset_hash() {
    let server = FixtureServer::start().await;
    let client = b"fake-client-jar-bytes".to_vec();
    build_fixtures(&server, &client, &client, true);
    let (root, manager) = setup("dupasset", &server).await;

    let instance = create_vanilla(&manager).await;
    let job = manager.install_vanilla(instance.id).await.unwrap();
    let job = wait_for_job(&manager, job.id).await;
    assert_eq!(job.state, JobState::Completed, "job error: {:?}", job.error);

    let installed = manager.get_instance(instance.id).unwrap();
    assert_eq!(installed.install_status, InstallStatus::Installed);

    // One file on disk per unique hash, one asset row per hash —
    // same totals as the happy path (8 rows on Linux, 9 on Windows),
    // no duplicate.
    let asset_files: Vec<_> = walkdir(&root.join("assets").join("objects"));
    assert_eq!(asset_files.len(), 2);
    let conn = launcher_storage::open(&manager.config().database_path()).unwrap();
    let files = launcher_storage::installed_files::list_for_instance(&conn, &instance.id).unwrap();
    assert_eq!(files.len(), expected_file_count(), "files: {files:?}");
    assert_eq!(files.iter().filter(|f| f.kind == "asset").count(), 2);
    let _ = std::fs::remove_dir_all(&root);
}

fn walkdir(path: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                out.extend(walkdir(&p));
            } else {
                out.push(p);
            }
        }
    }
    out
}

#[tokio::test]
async fn install_vanilla_hash_mismatch_fails_without_promoting() {
    let server = FixtureServer::start().await;
    let served = b"tampered-client-bytes".to_vec();
    let expected = b"real-client-bytes".to_vec();
    build_fixtures(&server, &served, &expected, false);
    let (root, manager) = setup("hashfail", &server).await;

    let instance = create_vanilla(&manager).await;
    let job = manager.install_vanilla(instance.id).await.unwrap();
    let job = wait_for_job(&manager, job.id).await;
    assert_eq!(job.state, JobState::Failed);
    assert_eq!(job.error.as_ref().unwrap().code, "install_failed");

    let failed = manager.get_instance(instance.id).unwrap();
    assert_eq!(failed.install_status, InstallStatus::Failed);
    assert!(failed.install_error.is_some());

    // Nothing was promoted: no client JAR in the shared roots.
    assert!(
        !root
            .join("meta")
            .join("versions")
            .join("1.21.1")
            .join("1.21.1.jar")
            .exists()
    );
    let conn = launcher_storage::open(&manager.config().database_path()).unwrap();
    assert!(
        launcher_storage::installed_files::list_for_instance(&conn, &instance.id)
            .unwrap()
            .is_empty()
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// Phase 5: a Vanilla install is the prerequisite step for a
/// loader instance too — the loader itself is installed
/// afterwards with `install_loader`. The Vanilla install must
/// succeed and leave the loader selected but not installed.
#[tokio::test]
async fn install_vanilla_allows_loader_instances() {
    let server = FixtureServer::start().await;
    build_fixtures(&server, b"x", b"x", false);
    let (root, manager) = setup("loader", &server).await;
    let instance = manager
        .create_instance(CreateInstanceInput {
            name: "Fabric Test".to_string(),
            game_version: "1.21.1".to_string(),
            loader: Some(launcher_core::Loader {
                kind: launcher_core::LoaderType::Fabric,
                version: "0.16.9".to_string(),
            }),
            memory_min_mb: None,
            memory_max_mb: None,
            resolution: None,
            java_executable: None,
        })
        .await
        .unwrap();
    let job = manager.install_vanilla(instance.id).await.unwrap();
    wait_for_job(&manager, job.id).await;
    let job = manager.jobs().get(job.id).await.unwrap();
    assert_eq!(job.state, JobState::Completed);
    let installed = manager.get_instance(instance.id).unwrap();
    assert_eq!(installed.install_status, InstallStatus::Installed);
    // The loader is still only selected, not installed.
    assert_eq!(installed.loader_install_status, InstallStatus::NotInstalled);
    assert_eq!(
        installed.loader.as_ref().unwrap().version,
        "0.16.9".to_string()
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// Live install of the real 1.21.1 against Mojang's servers.
/// Ignored by default: it downloads the full game (client JAR,
/// libraries, natives and ~all assets, hundreds of MB) and needs
/// network + Mojang to be up. Run explicitly to prove the pipeline
/// against the real provider:
/// `cargo test -p instance-manager --test install_vanilla -- --ignored install_real_1_21_1`
#[tokio::test]
#[ignore]
async fn install_real_1_21_1() {
    let root = std::env::temp_dir().join("stratus-install-real-1-21-1");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let config = AppConfig {
        data_root: Some(root.clone()),
        ..AppConfig::default()
    };
    let jobs = instance_manager::JobManager::with_noop_sink(config.database_path()).unwrap();
    let manager = InstanceManager::new(config, jobs, Arc::new(NoopSink));

    let versions = manager.get_game_versions().await.unwrap();
    assert!(versions.iter().any(|v| v.id == "1.21.1"));

    let instance = create_vanilla(&manager).await;
    let job = manager.install_vanilla(instance.id).await.unwrap();
    // Up to 30 minutes: assets are the long tail.
    let job = wait_for_job_with_timeout(&manager, job.id, 1800, 1000).await;
    assert_eq!(job.state, JobState::Completed, "job error: {:?}", job.error);

    let installed = manager.get_instance(instance.id).unwrap();
    assert_eq!(installed.install_status, InstallStatus::Installed);
    assert!(root.join("meta/versions/1.21.1/1.21.1.jar").exists());
    assert!(root.join("meta/versions/1.21.1/1.21.1.json").exists());
    assert!(root.join("libraries").exists());
    assert!(root.join("assets/objects").exists());
    let conn = launcher_storage::open(&manager.config().database_path()).unwrap();
    let files = launcher_storage::installed_files::list_for_instance(&conn, &instance.id).unwrap();
    assert!(!files.is_empty(), "expected installed_files rows");
    let _ = std::fs::remove_dir_all(&root);
}
