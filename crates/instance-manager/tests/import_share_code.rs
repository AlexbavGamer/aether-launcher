//! Share-code import end to end, against a local fixture
//! server (same world as the ZIP import tests: Mojang manifest,
//! version JSON, client JAR, libraries and assets, plus the
//! pack's own files served locally — no Mojang, no Modrinth,
//! no CurseForge, no full game download).
//!
//! Covers: import from a raw v1 code and from an `stratus://` link,
//! an invalid code creating no instance, the export ->
//! generate-code -> import round-trip preserving game version,
//! loader, files and the pack's overrides (a v2 code carries
//! `config/` along), and code generation refusing an instance
//! without a modpack record.

use std::collections::HashMap;
use std::io::Write;
use std::sync::Arc;

use instance_manager::{
    CreateInstanceInput, ImportModpackRequest, ImportSource, InstanceManager, job_manager::NoopSink,
};
use launcher_config::AppConfig;
use launcher_core::{InstallStatus, JobState, LoaderType};
use modpack_manager::{ProviderKind, ShareCodePayload, ShareFile};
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
                    let target = request.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let path = target.split('?').next().unwrap_or("/").to_string();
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

/// The Vanilla fixture world (manifest + version + client +
/// libraries + assets), served from `server`.
fn build_vanilla_fixtures(server: &FixtureServer) {
    let base = &server.base_url;
    let client = b"fake-client-jar-bytes".to_vec();
    let logging = b"logging-jar-bytes".to_vec();
    let lwjgl = b"lwjgl-jar-bytes".to_vec();
    let natives = natives_jar_bytes();
    let asset_a = b"asset-a-bytes".to_vec();
    let hash_a = sha1_hex(&asset_a);

    let index = json!({
        "objects": {
            "icons/icon_16x16.png": {"hash": hash_a, "size": asset_a.len()},
        }
    });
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
                "sha1": sha1_hex(&client),
                "size": client.len(),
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
                    },
                },
                "natives": {"linux": "natives-linux"},
                "extract": {"exclude": ["META-INF/"]},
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

    server.serve("/version_manifest_v2.json", manifest_bytes);
    server.serve("/1.21.1.json", version_bytes);
    server.serve("/assets.json", index_bytes);
    server.serve("/client.jar", client);
    server.serve("/logging.jar", logging);
    server.serve("/lwjgl.jar", lwjgl);
    server.serve("/lwjgl-natives.jar", natives);
    server.serve(&format!("/resources/{}/{}", &hash_a[..2], hash_a), asset_a);
}

async fn setup(name: &str, server: &FixtureServer) -> (std::path::PathBuf, InstanceManager) {
    let root = std::env::temp_dir().join(format!("stratus-share-code-it-{name}"));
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
    for _ in 0..600 {
        let job = manager.jobs().get(job_id).await.unwrap();
        if job.state.is_terminal() {
            return job;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("job {job_id} did not finish in time");
}

/// A `.mrpack` ZIP: one mod file (served by the fixture
/// server), a Forge loader dependency and overrides.
fn build_mrpack(server: &FixtureServer, mod_bytes: &[u8]) -> Vec<u8> {
    let manifest = format!(
        r#"{{
        "formatVersion": 1, "game": "minecraft", "versionId": "1.0.0",
        "name": "Share Pack",
        "files": [
            {{"path": "mods/jei.jar",
              "hashes": {{"sha1": "{}"}},
              "downloads": ["{}/jei.jar"], "fileSize": {}}}
        ],
        "dependencies": {{"minecraft": "1.21.1", "forge": "47.2.0"}},
        "overrides": "overrides"
    }}"#,
        sha1_hex(mod_bytes),
        server.base_url,
        mod_bytes.len()
    );
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut buf);
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("manifest.json", options).unwrap();
        zip.write_all(manifest.as_bytes()).unwrap();
        zip.start_file("overrides/config/pack.cfg", options)
            .unwrap();
        zip.write_all(b"pack=true").unwrap();
        zip.finish().unwrap();
    }
    buf.into_inner()
}

fn share_payload(server: &FixtureServer, mod_bytes: &[u8]) -> ShareCodePayload {
    ShareCodePayload {
        format_version: modpack_manager::SHARE_FORMAT_VERSION,
        name: "Shared Pack".to_string(),
        game_version: "1.21.1".to_string(),
        loader: None,
        files: vec![ShareFile {
            provider: ProviderKind::Modrinth,
            path: "mods/jei.jar".to_string(),
            sha1: Some(sha1_hex(mod_bytes)),
            size: Some(mod_bytes.len() as u64),
            url: Some(format!("{}/jei.jar", server.base_url)),
            project_id: None,
            file_id: None,
        }],
        // A v1 code: no overrides.
        overrides: Vec::new(),
    }
}

#[tokio::test]
async fn import_from_share_code_happy_path() {
    let server = FixtureServer::start().await;
    build_vanilla_fixtures(&server);
    let mod_bytes = b"fake-jei-jar-bytes".to_vec();
    server.serve("/jei.jar", mod_bytes.clone());
    let (root, manager) = setup("code", &server).await;

    let code = modpack_manager::encode_share_code(&share_payload(&server, &mod_bytes))
        .expect("encode share code");
    let job = manager
        .import_modpack_from_code(&code, None)
        .await
        .expect("code import starts");
    assert_eq!(job.kind, launcher_core::JobType::InstallModpack);
    let job = wait_for_job(&manager, job.id).await;
    assert_eq!(job.state, JobState::Completed, "job error: {:?}", job.error);

    let instances = manager.list_instances().unwrap();
    assert_eq!(instances.len(), 1);
    let instance = &instances[0];
    assert_eq!(instance.name, "Shared Pack");
    assert_eq!(instance.game_version, "1.21.1");
    assert_eq!(instance.install_status, InstallStatus::Installed);
    assert!(instance.modpack.is_some());
    assert_eq!(instance.modpack.as_ref().unwrap().provider, "share-code");

    let mc = root.join("instances").join("shared-pack").join("minecraft");
    assert_eq!(std::fs::read(mc.join("mods/jei.jar")).unwrap(), mod_bytes);
    // A v1 code import has no archive and no overrides: no
    // config directory is created.
    assert!(!mc.join("config").exists());

    let record = manager
        .get_instance_modpack(instance.id)
        .unwrap()
        .expect("modpack record");
    assert_eq!(record.source.as_deref(), Some("share-code"));
    assert_eq!(record.files.len(), 1);
    assert!(record.unavailable.is_empty());

    // The same code also imports from its stratus:// link form.
    let link = modpack_manager::share_link(&code);
    let job = manager
        .import_modpack_from_code(&link, Some("Shared Pack 2".to_string()))
        .await
        .expect("link import starts");
    let job = wait_for_job(&manager, job.id).await;
    assert_eq!(job.state, JobState::Completed, "job error: {:?}", job.error);
    assert_eq!(manager.list_instances().unwrap().len(), 2);

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn invalid_share_code_creates_no_instance() {
    let server = FixtureServer::start().await;
    build_vanilla_fixtures(&server);
    let (root, manager) = setup("invalid", &server).await;

    let mod_bytes = b"fake-jei-jar-bytes".to_vec();
    let code = modpack_manager::encode_share_code(&share_payload(&server, &mod_bytes))
        .expect("encode share code");
    let truncated = &code[..code.len() / 2];
    for bad in [
        truncated.to_string(),
        "STRATUS3-AAAA".to_string(),
        "not-a-code".to_string(),
        "stratus://modpack?code=".to_string(),
    ] {
        let result = manager.import_modpack_from_code(&bad, None).await;
        assert!(result.is_err(), "code {bad:?} must be rejected");
    }
    assert!(manager.list_instances().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn round_trip_export_generate_code_import() {
    let server = FixtureServer::start().await;
    build_vanilla_fixtures(&server);
    let mod_bytes = b"fake-jei-jar-bytes".to_vec();
    server.serve("/jei.jar", mod_bytes.clone());
    let (root, manager) = setup("roundtrip", &server).await;

    // 1. Import the .mrpack ZIP (Forge loader + overrides).
    let zip_path = root.join("pack.mrpack");
    std::fs::write(&zip_path, build_mrpack(&server, &mod_bytes)).unwrap();
    let job = manager
        .import_modpack(ImportModpackRequest {
            source: ImportSource::Zip {
                zip_path: zip_path.clone(),
            },
            name: None,
        })
        .await
        .expect("zip import starts");
    let job = wait_for_job(&manager, job.id).await;
    assert_eq!(job.state, JobState::Completed, "job error: {:?}", job.error);
    let instances = manager.list_instances().unwrap();
    assert_eq!(instances.len(), 1);
    let first = instances[0].clone();
    assert_eq!(
        first.loader.as_ref().map(|l| l.kind),
        Some(LoaderType::Forge)
    );
    assert_eq!(
        first.loader.as_ref().map(|l| l.version.as_str()),
        Some("47.2.0")
    );
    let mc_first = root.join("instances").join("share-pack").join("minecraft");
    assert_eq!(
        std::fs::read_to_string(mc_first.join("config/pack.cfg")).unwrap(),
        "pack=true"
    );

    // 2. Export it as .mrpack and re-import the export.
    let outcome = manager
        .export_modpack(first.id, ProviderKind::Modrinth, None)
        .await
        .expect("export");
    assert!(outcome.skipped.is_empty());
    let zip_path2 = root.join("exported.mrpack");
    std::fs::write(&zip_path2, std::fs::read(&outcome.path).unwrap()).unwrap();
    let job = manager
        .import_modpack(ImportModpackRequest {
            source: ImportSource::Zip {
                zip_path: zip_path2.clone(),
            },
            name: Some("Reimported Pack".to_string()),
        })
        .await
        .expect("re-import starts");
    let job = wait_for_job(&manager, job.id).await;
    assert_eq!(job.state, JobState::Completed, "job error: {:?}", job.error);
    let instances = manager.list_instances().unwrap();
    assert_eq!(instances.len(), 2);
    let second = instances
        .iter()
        .find(|i| i.name == "Reimported Pack")
        .expect("reimported instance")
        .clone();

    // 3. Generate a share code from the re-imported instance:
    // game version, loader and files are preserved — and the
    // code is v2, so the overrides the .mrpack carried
    // (`config/pack.cfg`) come along embedded in it.
    let share = manager
        .generate_modpack_share_code(second.id, true)
        .expect("generate share code");
    assert!(share.code.starts_with("STRATUS2-"));
    assert_eq!(share.file_count, 1);
    assert!(share.skipped.is_empty());
    assert_eq!(share.overrides_count, 1);
    assert!(share.skipped_overrides.is_empty());
    assert!(share.warnings.is_empty());
    let payload = modpack_manager::decode_share_code(&share.code).expect("decode share code");
    assert_eq!(payload.game_version, "1.21.1");
    assert_eq!(
        payload.loader.as_ref().map(|l| l.kind),
        Some(LoaderType::Forge)
    );
    assert_eq!(
        payload.loader.as_ref().map(|l| l.version.as_str()),
        Some("47.2.0")
    );
    assert_eq!(payload.files.len(), 1);
    assert_eq!(payload.files[0].path, "mods/jei.jar");
    assert_eq!(payload.overrides.len(), 1);
    assert_eq!(payload.overrides[0].path, "config/pack.cfg");

    // 3b. Generate without overrides from the same instance:
    // same pack and files, no embedded config — the fallback
    // for packs too big for a code with overrides.
    let share_no_overrides = manager
        .generate_modpack_share_code(second.id, false)
        .expect("generate share code without overrides");
    assert!(share_no_overrides.code.starts_with("STRATUS2-"));
    assert_eq!(share_no_overrides.file_count, 1);
    assert_eq!(share_no_overrides.overrides_count, 0);
    assert!(share_no_overrides.skipped_overrides.is_empty());
    assert!(share_no_overrides.warnings.is_empty());
    let payload_no_overrides =
        modpack_manager::decode_share_code(&share_no_overrides.code).expect("decode");
    assert!(payload_no_overrides.overrides.is_empty());
    assert_eq!(payload_no_overrides.files.len(), 1);
    assert_eq!(payload_no_overrides.files[0].path, "mods/jei.jar");

    // 4. Import from the code: same game, loader, files — and
    // the overrides the .mrpack carried come along in the v2
    // code. (A distinct name: the "Share Pack" directory
    // already exists from step 1.)
    let job = manager
        .import_modpack_from_code(&share.code, Some("Shared Again".to_string()))
        .await
        .expect("code import starts");
    let job = wait_for_job(&manager, job.id).await;
    assert_eq!(job.state, JobState::Completed, "job error: {:?}", job.error);
    let instances = manager.list_instances().unwrap();
    assert_eq!(instances.len(), 3);
    let third = instances
        .iter()
        .find(|i| i.name == "Shared Again")
        .expect("code-imported instance")
        .clone();
    assert_eq!(third.game_version, "1.21.1");
    assert_eq!(third.loader, second.loader);
    assert_eq!(third.install_status, InstallStatus::Installed);
    let mc_third = root
        .join("instances")
        .join("shared-again")
        .join("minecraft");
    assert_eq!(
        std::fs::read(mc_third.join("mods/jei.jar")).unwrap(),
        mod_bytes
    );
    assert_eq!(
        std::fs::read_to_string(mc_third.join("config/pack.cfg")).unwrap(),
        "pack=true"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn generate_code_requires_modpack_record() {
    let server = FixtureServer::start().await;
    build_vanilla_fixtures(&server);
    let (root, manager) = setup("norecord", &server).await;

    let instance = manager
        .create_instance(CreateInstanceInput {
            name: "Vanilla".to_string(),
            game_version: "1.21.1".to_string(),
            loader: None,
            memory_min_mb: None,
            memory_max_mb: None,
            resolution: None,
            java_executable: None,
        })
        .await
        .expect("create instance");
    assert!(
        manager
            .generate_modpack_share_code(instance.id, true)
            .is_err()
    );

    let _ = std::fs::remove_dir_all(&root);
}
