//! End-to-end modpack import against a local fixture server:
//! Mojang manifest + version JSON + client JAR + libraries +
//! assets (same world as `install_vanilla.rs`) plus the pack's
//! own files served locally — no Mojang, no Modrinth, no
//! CurseForge, no full game download. Covers the happy path
//! (ZIP .mrpack and provider version), the CurseForge
//! manifest without an API key (files reported unavailable,
//! import still succeeds), a traversal ZIP (rejected before
//! any instance is created) and export round-trips.

use std::collections::HashMap;
use std::future::Future;
use std::io::Write;
use std::pin::Pin;
use std::sync::Arc;

use instance_manager::{
    ImportModpackRequest, ImportSource, InstanceManager, job_manager::NoopSink,
    profile_image_data_url,
};
use launcher_config::AppConfig;
use launcher_core::{InstallStatus, JobState, Loader, LoaderType};
use modpack_manager::{
    InstallArchive, InstallPlan, ModpackError, ModpackFile, ModpackFormat, ModpackManager,
    ModpackProvider, ModpackSummary, ModpackVersion, ParsedModpack, ProviderKind, SearchFilters,
};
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
    let root = std::env::temp_dir().join(format!("stratus-import-it-{name}"));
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

/// A `.mrpack` ZIP: one mod file (served by the fixture server)
/// plus overrides.
fn build_mrpack(server: &FixtureServer, mod_bytes: &[u8]) -> Vec<u8> {
    let manifest = format!(
        r#"{{
        "formatVersion": 1, "game": "minecraft", "versionId": "1.0.0",
        "name": "Integration Pack",
        "files": [
            {{"path": "mods/jei.jar",
              "hashes": {{"sha1": "{}"}},
              "downloads": ["{}/jei.jar"], "fileSize": {}}}
        ],
        "dependencies": {{"minecraft": "1.21.1"}}
    }}"#,
        sha1_hex(mod_bytes),
        server.base_url,
        mod_bytes.len()
    );
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut buf);
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("modrinth.index.json", options).unwrap();
        zip.write_all(manifest.as_bytes()).unwrap();
        zip.start_file("overrides/config/pack.cfg", options)
            .unwrap();
        zip.write_all(b"pack=true").unwrap();
        zip.start_file("overrides/options.txt", options).unwrap();
        zip.write_all(b"lang:en_us").unwrap();
        zip.finish().unwrap();
    }
    buf.into_inner()
}

fn build_cf_zip() -> Vec<u8> {
    let manifest = r#"{
        "minecraft": {"version": "1.21.1", "modLoaders": []},
        "manifestType": "minecraftModpack",
        "manifestVersion": 1,
        "name": "CF Pack",
        "version": "2.0.0",
        "author": "someone",
        "files": [
            {"projectID": 238222, "fileID": 4122343, "required": true}
        ],
        "overrides": "overrides"
    }"#;
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut buf);
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("manifest.json", options).unwrap();
        zip.write_all(manifest.as_bytes()).unwrap();
        zip.start_file("modlist.html", options).unwrap();
        zip.write_all(b"<ul><li><a href=\"https://example.com\">Just Enough Items</a></li></ul>")
            .unwrap();
        zip.start_file("overrides/config/cf.cfg", options).unwrap();
        zip.write_all(b"cf=true").unwrap();
        zip.finish().unwrap();
    }
    buf.into_inner()
}

fn build_cf_zip_with_profile_image() -> (Vec<u8>, Vec<u8>) {
    let manifest = r#"{
        "minecraft": {"version": "1.21.1", "modLoaders": []},
        "manifestType": "minecraftModpack",
        "manifestVersion": 1,
        "name": "CF Profile Pack",
        "version": "2.0.0",
        "author": "someone",
        "files": [],
        "overrides": "overrides"
    }"#;
    // A tiny stand-in for the pack's artwork (the bytes are
    // not a real PNG; the importer only checks the extension
    // and the size, and the data URL carries the bytes as-is).
    let image = b"fake-profile-png-bytes".to_vec();
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut buf);
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("manifest.json", options).unwrap();
        zip.write_all(manifest.as_bytes()).unwrap();
        zip.start_file("overrides/config/cf.cfg", options).unwrap();
        zip.write_all(b"cf=true").unwrap();
        zip.start_file("profileImage/dragonminez.png", options)
            .unwrap();
        zip.write_all(&image).unwrap();
        zip.finish().unwrap();
    }
    (buf.into_inner(), image)
}

#[tokio::test]
async fn import_curseforge_zip_preserves_profile_image() {
    let server = FixtureServer::start().await;
    build_vanilla_fixtures(&server);
    let (root, manager) = setup("cf-profile", &server).await;

    let (bytes, image) = build_cf_zip_with_profile_image();
    let zip_path = root.join("cf-profile.zip");
    std::fs::write(&zip_path, bytes).unwrap();
    let job = manager
        .import_modpack(ImportModpackRequest {
            source: ImportSource::Zip {
                zip_path: zip_path.clone(),
            },
            name: None,
        })
        .await
        .expect("import starts");
    let job = wait_for_job(&manager, job.id).await;
    assert_eq!(job.state, JobState::Completed, "job error: {:?}", job.error);

    let instances = manager.list_instances().unwrap();
    assert_eq!(instances.len(), 1);
    let instance = &instances[0];
    // The artwork lands at the instance root — never inside
    // `minecraft/`, which is game content.
    let instance_dir = root.join("instances").join("cf-profile-pack");
    let preserved = instance_dir.join("profileImage/dragonminez.png");
    assert!(preserved.is_file(), "profile image was not preserved");
    assert_eq!(std::fs::read(&preserved).unwrap(), image);
    assert!(!instance_dir.join("minecraft/profileImage").exists());
    // And the DTO resolution finds it as a data URL.
    let url = profile_image_data_url(instance).expect("profile image resolves");
    assert!(url.starts_with("data:image/png;base64,"));
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn import_mrpack_zip_happy_path() {
    let server = FixtureServer::start().await;
    build_vanilla_fixtures(&server);
    let mod_bytes = b"fake-jei-jar-bytes".to_vec();
    server.serve("/jei.jar", mod_bytes.clone());
    let (root, manager) = setup("mrpack", &server).await;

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
        .expect("import starts");
    assert_eq!(job.kind, launcher_core::JobType::InstallModpack);
    let job = wait_for_job(&manager, job.id).await;
    assert_eq!(job.state, JobState::Completed, "job error: {:?}", job.error);

    let instances = manager.list_instances().unwrap();
    assert_eq!(instances.len(), 1);
    let instance = &instances[0];
    assert_eq!(instance.name, "Integration Pack");
    assert_eq!(instance.game_version, "1.21.1");
    assert_eq!(instance.install_status, InstallStatus::Installed);
    assert!(instance.modpack.is_some());
    assert_eq!(instance.modpack.as_ref().unwrap().provider, "zip");

    let mc = root
        .join("instances")
        .join("integration-pack")
        .join("minecraft");
    assert_eq!(std::fs::read(mc.join("mods/jei.jar")).unwrap(), mod_bytes);
    assert_eq!(
        std::fs::read_to_string(mc.join("config/pack.cfg")).unwrap(),
        "pack=true"
    );
    assert!(mc.join("options.txt").exists());
    // The game files are shared, not in the instance.
    assert!(root.join("meta/versions/1.21.1/1.21.1.jar").exists());
    assert!(
        !root
            .join("instances")
            .join("integration-pack")
            .join("versions")
            .exists()
    );
    assert!(
        !root
            .join("instances")
            .join("integration-pack")
            .join("libraries")
            .exists()
    );

    let record = manager
        .get_instance_modpack(instance.id)
        .unwrap()
        .expect("modpack record");
    assert_eq!(record.name, "Integration Pack");
    assert_eq!(record.files.len(), 1);
    assert_eq!(record.files[0].path, "mods/jei.jar");
    assert!(record.unavailable.is_empty());

    // The child Vanilla install ran as its own job.
    let jobs = manager.jobs().list().await;
    assert!(
        jobs.iter().any(
            |j| j.kind == launcher_core::JobType::InstallGame && j.state == JobState::Completed
        ),
        "jobs: {jobs:?}"
    );

    // Export round-trips: Modrinth re-emits the file reference,
    // CurseForge cannot represent it (no project id) and reports
    // it as skipped.
    let outcome = manager
        .export_modpack(instance.id, ProviderKind::Modrinth, None)
        .await
        .expect("modrinth export");
    assert!(outcome.path.exists());
    assert!(outcome.skipped.is_empty());
    let exported = std::fs::read(&outcome.path).unwrap();
    let inspected = modpack_manager::inspect_archive(&exported).unwrap();
    assert_eq!(inspected.manifest.name, "Integration Pack");
    assert_eq!(inspected.manifest.files.len(), 1);

    let outcome = manager
        .export_modpack(instance.id, ProviderKind::CurseForge, None)
        .await
        .expect("curseforge export");
    assert!(outcome.path.exists());
    assert_eq!(outcome.skipped, vec!["mods/jei.jar"]);

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn import_modrinth_provider_version() {
    let server = FixtureServer::start().await;
    build_vanilla_fixtures(&server);
    let mod_bytes = b"fake-jei-jar-bytes".to_vec();
    server.serve("/jei.jar", mod_bytes.clone());
    let pack_bytes = build_mrpack(&server, &mod_bytes);
    let pack_len = pack_bytes.len();
    server.serve("/pack.mrpack", pack_bytes);
    server.serve(
        "/v2/project/abc123",
        br#"{"id": "abc123", "slug": "integration-pack", "title": "Integration Pack",
            "description": "A test pack", "downloads": 42,
            "game_versions": ["1.21.1"], "loaders": []}"#
            .to_vec(),
    );
    let versions_json = format!(
        r#"[{{"id": "v1", "project_id": "abc123", "name": "Integration Pack 1.0.0",
         "version_number": "1.0.0", "game_versions": ["1.21.1"], "loaders": [],
         "files": [{{"hashes": {{}}, "url": "{}/pack.mrpack",
                    "filename": "integration-pack-1.0.0.mrpack", "primary": true, "size": {pack_len}}}]}}]"#,
        server.base_url
    );
    server.serve("/v2/project/abc123/version", versions_json.into_bytes());

    let (root, manager) = setup("provider", &server).await;
    let modrinth = Arc::new(provider_modrinth::ModrinthClient::with_options(
        server.base_url.clone(),
        true,
    ));
    let registry = Arc::new(
        ModpackManager::new()
            .with_provider(modrinth)
            .with_provider(Arc::new(provider_curseforge::CurseForgeClient::new(None))),
    );
    let manager = manager.with_modpack_manager(registry);

    // Search works against the fixture server too.
    let results = manager
        .search_modpacks(
            ProviderKind::Modrinth,
            &modpack_manager::SearchFilters::default(),
        )
        .await;
    assert!(
        results.is_err(),
        "search route is not served in this fixture"
    );

    let job = manager
        .import_modpack(ImportModpackRequest {
            source: ImportSource::Provider {
                provider: ProviderKind::Modrinth,
                project_id: "abc123".to_string(),
                version_id: "v1".to_string(),
            },
            name: Some("From Modrinth".to_string()),
        })
        .await
        .expect("provider import starts");
    let job = wait_for_job(&manager, job.id).await;
    assert_eq!(job.state, JobState::Completed, "job error: {:?}", job.error);

    let instances = manager.list_instances().unwrap();
    assert_eq!(instances.len(), 1);
    assert_eq!(instances[0].name, "From Modrinth");
    assert_eq!(instances[0].install_status, InstallStatus::Installed);
    assert_eq!(instances[0].modpack.as_ref().unwrap().provider, "modrinth");
    let mc = root
        .join("instances")
        .join("from-modrinth")
        .join("minecraft");
    assert_eq!(std::fs::read(mc.join("mods/jei.jar")).unwrap(), mod_bytes);
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn import_curseforge_zip_without_key_reports_unavailable() {
    let server = FixtureServer::start().await;
    build_vanilla_fixtures(&server);
    let (root, manager) = setup("cf-nokey", &server).await;
    // Deterministic: an explicitly unconfigured CurseForge
    // client, regardless of the environment.
    let registry = Arc::new(
        ModpackManager::new()
            .with_provider(Arc::new(provider_modrinth::ModrinthClient::new()))
            .with_provider(Arc::new(provider_curseforge::CurseForgeClient::new(None))),
    );
    let manager = manager.with_modpack_manager(registry);
    assert_eq!(
        manager
            .provider_status()
            .iter()
            .find(|s| s.provider == ProviderKind::CurseForge)
            .map(|s| s.configured),
        Some(false)
    );

    let zip_path = root.join("cf.zip");
    std::fs::write(&zip_path, build_cf_zip()).unwrap();
    let job = manager
        .import_modpack(ImportModpackRequest {
            source: ImportSource::Zip {
                zip_path: zip_path.clone(),
            },
            name: None,
        })
        .await
        .expect("import starts");
    let job = wait_for_job(&manager, job.id).await;
    assert_eq!(job.state, JobState::Completed, "job error: {:?}", job.error);

    let instances = manager.list_instances().unwrap();
    assert_eq!(instances.len(), 1);
    let instance = &instances[0];
    // Game + overrides installed; the mod file could not be
    // resolved without a key.
    assert_eq!(instance.install_status, InstallStatus::Installed);
    let mc = root.join("instances").join("cf-pack").join("minecraft");
    assert!(!mc.join("mods").exists());
    assert_eq!(
        std::fs::read_to_string(mc.join("config/cf.cfg")).unwrap(),
        "cf=true"
    );
    let record = manager
        .get_instance_modpack(instance.id)
        .unwrap()
        .expect("modpack record");
    assert_eq!(record.unavailable.len(), 1);
    assert_eq!(
        record.unavailable[0].description,
        "CurseForge project 238222 file 4122343"
    );
    assert!(record.unavailable[0].reason.contains("API key"));
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn import_zip_with_traversal_is_rejected_before_creating() {
    let server = FixtureServer::start().await;
    build_vanilla_fixtures(&server);
    let (root, manager) = setup("traversal", &server).await;

    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut buf);
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("modrinth.index.json", options).unwrap();
        zip.write_all(
            br#"{"formatVersion": 1, "game": "minecraft", "versionId": "1.0",
                "name": "Evil", "files": [],
                "dependencies": {"minecraft": "1.21.1"}}"#,
        )
        .unwrap();
        zip.start_file("../evil.txt", options).unwrap();
        zip.write_all(b"evil").unwrap();
        zip.finish().unwrap();
    }
    let zip_path = root.join("evil.zip");
    std::fs::write(&zip_path, buf.into_inner()).unwrap();
    let result = manager
        .import_modpack(ImportModpackRequest {
            source: ImportSource::Zip {
                zip_path: zip_path.clone(),
            },
            name: None,
        })
        .await;
    assert!(result.is_err(), "traversal ZIP must be rejected");
    assert!(manager.list_instances().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn import_oversized_zip_is_rejected_without_reading_it() {
    // A sparse file over the 2 GiB limit: `set_len` allocates
    // no disk blocks, so the test is cheap — and the import
    // must refuse it from the metadata alone, without ever
    // reading the file into memory (the old code read the whole
    // archive into a `Vec<u8>` first).
    let server = FixtureServer::start().await;
    let (root, manager) = setup("oversized", &server).await;
    let zip_path = root.join("huge.mrpack");
    let file = std::fs::File::create(&zip_path).unwrap();
    file.set_len((2u64 << 30) + 1).unwrap();
    drop(file);
    let result = manager
        .import_modpack(ImportModpackRequest {
            source: ImportSource::Zip {
                zip_path: zip_path.clone(),
            },
            name: None,
        })
        .await;
    assert!(result.is_err(), "oversized archive must be rejected");
    assert!(manager.list_instances().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&root);
}

/// Fake Technic provider: a single-zip pack whose Platform
/// record carries no loader — the zip itself (served by the
/// fixture server) is the only loader evidence. The trait is
/// `#[async_trait]`, and `async-trait` is not a dev-dependency
/// of this crate, so the methods are written in the exact
/// desugared form async-trait 0.1.92 generates: one lifetime
/// per reference, each bounded by `'async_trait`, plus
/// `Self: Sync + 'async_trait`.
struct FakeTechnicProvider {
    base_url: String,
}

impl ModpackProvider for FakeTechnicProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Technic
    }

    fn is_configured(&self) -> bool {
        true
    }

    fn search<'life0, 'life1, 'async_trait>(
        &'life0 self,
        _filters: &'life1 SearchFilters,
    ) -> Pin<
        Box<
            dyn Future<Output = modpack_manager::Result<Vec<ModpackSummary>>> + Send + 'async_trait,
        >,
    >
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: Sync + 'async_trait,
    {
        Box::pin(async move { Ok(Vec::new()) })
    }

    fn get_project<'life0, 'life1, 'async_trait>(
        &'life0 self,
        _project_id: &'life1 str,
    ) -> Pin<Box<dyn Future<Output = modpack_manager::Result<ModpackSummary>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: Sync + 'async_trait,
    {
        Box::pin(async move {
            Ok(ModpackSummary {
                provider: ProviderKind::Technic,
                project_id: "test-pack".to_string(),
                slug: None,
                name: "Technic Test Pack".to_string(),
                summary: None,
                icon_url: None,
                downloads: None,
                legacy: false,
                game_versions: vec!["1.21.1".to_string()],
                loaders: Vec::new(),
            })
        })
    }

    fn get_versions<'life0, 'life1, 'life2, 'async_trait>(
        &'life0 self,
        _project_id: &'life1 str,
        _game_version: Option<&'life2 str>,
        _loader: Option<LoaderType>,
    ) -> Pin<
        Box<
            dyn Future<Output = modpack_manager::Result<Vec<ModpackVersion>>> + Send + 'async_trait,
        >,
    >
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        'life2: 'async_trait,
        Self: Sync + 'async_trait,
    {
        Box::pin(async move {
            Ok(vec![ModpackVersion {
                provider: ProviderKind::Technic,
                project_id: "test-pack".to_string(),
                version_id: "1.0.0".to_string(),
                version_number: "1.0.0".to_string(),
                name: None,
                game_versions: vec!["1.21.1".to_string()],
                loaders: Vec::new(),
                // No single downloadable file: the import goes
                // through the install manifest (single-zip path).
                files: Vec::new(),
                date_published: None,
            }])
        })
    }

    fn get_file<'life0, 'life1, 'life2, 'async_trait>(
        &'life0 self,
        project_id: &'life1 str,
        file_id: &'life2 str,
    ) -> Pin<Box<dyn Future<Output = modpack_manager::Result<ModpackFile>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        'life2: 'async_trait,
        Self: Sync + 'async_trait,
    {
        let message = format!("{project_id}/{file_id}");
        Box::pin(async move { Err(ModpackError::NotFound(message)) })
    }

    fn install_manifest<'life0, 'life1, 'life2, 'async_trait>(
        &'life0 self,
        _project_id: &'life1 str,
        version_id: &'life2 str,
    ) -> Pin<Box<dyn Future<Output = modpack_manager::Result<InstallPlan>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        'life2: 'async_trait,
        Self: Sync + 'async_trait,
    {
        let url = format!("{}/pack.zip", self.base_url);
        let version_id = version_id.to_string();
        Box::pin(async move {
            Ok(InstallPlan {
                // As the real Technic provider does for a
                // single-zip pack: no loader (the Platform API
                // reports none), the zip is the archive.
                manifest: ParsedModpack {
                    format: ModpackFormat::Technic,
                    name: "Technic Test Pack".to_string(),
                    version: Some(version_id),
                    game_version: "1.21.1".to_string(),
                    loader: None,
                    files: Vec::new(),
                    overrides_dir: String::new(),
                    modlist_names: Vec::new(),
                },
                overrides_archive: Some(InstallArchive {
                    url,
                    sha1: None,
                    size: None,
                }),
            })
        })
    }
}

/// A Technic single-zip pack: `bin/version.json` names a
/// Fabric loader (the Platform API reports no loader), plus
/// one config file to prove the archive was extracted over
/// the game directory.
fn build_technic_zip() -> Vec<u8> {
    let version_json = r#"{
        "id": "fabric-loader-0.16.9-1.21.1",
        "mainClass": "net.fabricmc.loader.impl.launch.knot.KnotClient",
        "arguments": {"game": [], "jvm": []}
    }"#;
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut buf);
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("bin/version.json", options).unwrap();
        zip.write_all(version_json.as_bytes()).unwrap();
        zip.start_file("config/technic.cfg", options).unwrap();
        zip.write_all(b"technic=true").unwrap();
        zip.finish().unwrap();
    }
    buf.into_inner()
}

/// A Technic single-zip pack with a Forge universal jar
/// (`bin/modpack.jar`) and no `bin/version.json`: the Forge
/// version cannot be determined from the archive.
fn build_technic_zip_universal() -> Vec<u8> {
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut buf);
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("bin/modpack.jar", options).unwrap();
        zip.write_all(b"fake forge universal jar").unwrap();
        zip.start_file("config/technic.cfg", options).unwrap();
        zip.write_all(b"technic=true").unwrap();
        zip.finish().unwrap();
    }
    buf.into_inner()
}

#[tokio::test]
async fn import_technic_single_zip_detects_loader_from_archive() {
    let server = FixtureServer::start().await;
    build_vanilla_fixtures(&server);
    server.serve("/pack.zip", build_technic_zip());
    let (root, manager) = setup("technic-loader", &server).await;
    let registry = Arc::new(
        ModpackManager::new().with_provider(Arc::new(FakeTechnicProvider {
            base_url: server.base_url.clone(),
        })),
    );
    let manager = manager.with_modpack_manager(registry);

    let job = manager
        .import_modpack(ImportModpackRequest {
            source: ImportSource::Provider {
                provider: ProviderKind::Technic,
                project_id: "test-pack".to_string(),
                version_id: "1.0.0".to_string(),
            },
            name: Some("Technic Test".to_string()),
        })
        .await
        .expect("provider import starts");
    // The loader is decided at prepare time, before the job
    // runs: the instance already carries it.
    let instances = manager.list_instances().unwrap();
    assert_eq!(instances.len(), 1);
    let expected = Loader {
        kind: LoaderType::Fabric,
        version: "0.16.9".to_string(),
    };
    assert_eq!(instances[0].loader, Some(expected.clone()));
    assert_eq!(instances[0].modpack.as_ref().unwrap().provider, "technic");

    let job = wait_for_job(&manager, job.id).await;
    assert_eq!(job.state, JobState::Completed, "job error: {:?}", job.error);
    let instance = manager.get_instance(instances[0].id).unwrap();
    assert_eq!(instance.loader, Some(expected.clone()));
    // The import record carries the same loader (it is what
    // the Library / export round-trip reads).
    let record = manager
        .get_instance_modpack(instance.id)
        .unwrap()
        .expect("modpack record");
    assert_eq!(record.loader, Some(expected));
    // The archive itself was extracted over the game dir.
    let mc = root
        .join("instances")
        .join("technic-test")
        .join("minecraft");
    assert_eq!(
        std::fs::read_to_string(mc.join("config/technic.cfg")).unwrap(),
        "technic=true"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// A Forge universal jar (`bin/modpack.jar`, ≤1.12.2) carries no
/// version: the import must fail with an actionable error
/// instead of installing the pack as Vanilla in silence.
#[tokio::test]
async fn import_technic_single_zip_unknown_forge_version_fails() {
    let server = FixtureServer::start().await;
    build_vanilla_fixtures(&server);
    server.serve("/pack.zip", build_technic_zip_universal());
    let (root, manager) = setup("technic-universal", &server).await;
    let registry = Arc::new(
        ModpackManager::new().with_provider(Arc::new(FakeTechnicProvider {
            base_url: server.base_url.clone(),
        })),
    );
    let manager = manager.with_modpack_manager(registry);

    let err = manager
        .import_modpack(ImportModpackRequest {
            source: ImportSource::Provider {
                provider: ProviderKind::Technic,
                project_id: "test-pack".to_string(),
                version_id: "1.0.0".to_string(),
            },
            name: Some("Technic Universal".to_string()),
        })
        .await
        .expect_err("universal Forge jar without a version must fail the import");
    let text = err.to_string();
    assert!(text.contains("Forge"), "error must name Forge: {text}");
    assert!(
        text.contains("versão"),
        "error must explain the version cannot be determined: {text}"
    );
    // No instance was created for the failed import.
    assert_eq!(manager.list_instances().unwrap().len(), 0);
    let _ = std::fs::remove_dir_all(&root);
}

/// Fake CurseForge provider: the version lists one file with
/// no download URL (the real API returns `downloadUrl: null`
/// for some files, e.g. NightfallCraft file 9330272), but
/// `get_file` resolves it to the archive served by the
/// fixture server. `install_manifest` is deliberately left at
/// the trait default (`Unsupported`): the import must never
/// take the manifest path for this provider.
struct FakeCurseForgeProvider {
    base_url: String,
    // Hash/size of the served archive: `build_cf_zip` embeds
    // timestamps, so every call builds different bytes — the
    // listing, the resolved file and the served archive must
    // all agree on one build.
    pack_sha1: String,
    pack_size: u64,
}

impl ModpackProvider for FakeCurseForgeProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::CurseForge
    }

    fn is_configured(&self) -> bool {
        true
    }

    fn search<'life0, 'life1, 'async_trait>(
        &'life0 self,
        _filters: &'life1 SearchFilters,
    ) -> Pin<
        Box<
            dyn Future<Output = modpack_manager::Result<Vec<ModpackSummary>>> + Send + 'async_trait,
        >,
    >
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: Sync + 'async_trait,
    {
        Box::pin(async move { Ok(Vec::new()) })
    }

    fn get_project<'life0, 'life1, 'async_trait>(
        &'life0 self,
        _project_id: &'life1 str,
    ) -> Pin<Box<dyn Future<Output = modpack_manager::Result<ModpackSummary>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: Sync + 'async_trait,
    {
        Box::pin(async move {
            Ok(ModpackSummary {
                provider: ProviderKind::CurseForge,
                project_id: "1354886".to_string(),
                slug: Some("nightfallcraft-the-casket-of-reveries".to_string()),
                name: "NightfallCraft - The Casket of Reveries".to_string(),
                summary: None,
                icon_url: None,
                downloads: None,
                legacy: false,
                game_versions: vec!["1.20.1".to_string()],
                loaders: vec![LoaderType::Forge],
            })
        })
    }

    fn get_versions<'life0, 'life1, 'life2, 'async_trait>(
        &'life0 self,
        _project_id: &'life1 str,
        _game_version: Option<&'life2 str>,
        _loader: Option<LoaderType>,
    ) -> Pin<
        Box<
            dyn Future<Output = modpack_manager::Result<Vec<ModpackVersion>>> + Send + 'async_trait,
        >,
    >
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        'life2: 'async_trait,
        Self: Sync + 'async_trait,
    {
        let pack_sha1 = self.pack_sha1.clone();
        let pack_size = self.pack_size;
        Box::pin(async move {
            // The listing carries the file but no download URL.
            Ok(vec![ModpackVersion {
                provider: ProviderKind::CurseForge,
                project_id: "1354886".to_string(),
                version_id: "9330272".to_string(),
                version_number: "The Casket of Reveries -2.2.9.8".to_string(),
                name: Some("The Casket of Reveries -2.2.9.8.zip".to_string()),
                game_versions: vec!["1.20.1".to_string()],
                loaders: vec![LoaderType::Forge],
                files: vec![ModpackFile {
                    path: "The Casket of Reveries -2.2.9.8.zip".to_string(),
                    url: None,
                    sha1: Some(pack_sha1),
                    size: Some(pack_size),
                }],
                date_published: None,
            }])
        })
    }

    fn get_file<'life0, 'life1, 'life2, 'async_trait>(
        &'life0 self,
        _project_id: &'life1 str,
        file_id: &'life2 str,
    ) -> Pin<Box<dyn Future<Output = modpack_manager::Result<ModpackFile>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        'life2: 'async_trait,
        Self: Sync + 'async_trait,
    {
        let url = format!("{}/cf-pack.zip", self.base_url);
        let file_id = file_id.to_string();
        let pack_sha1 = self.pack_sha1.clone();
        let pack_size = self.pack_size;
        Box::pin(async move {
            if file_id != "9330272" {
                return Err(ModpackError::NotFound(format!(
                    "CurseForge file {file_id} not found"
                )));
            }
            Ok(ModpackFile {
                path: "The Casket of Reveries -2.2.9.8.zip".to_string(),
                url: Some(url),
                sha1: Some(pack_sha1),
                size: Some(pack_size),
            })
        })
    }
}

/// A CurseForge version whose listing carries no download URL
/// must resolve the archive through `get_file` instead of
/// failing with the install-manifest error — the NightfallCraft
/// case (`downloadUrl: null` on the real API).
#[tokio::test]
async fn import_curseforge_provider_version_without_url_resolves_via_get_file() {
    let server = FixtureServer::start().await;
    build_vanilla_fixtures(&server);
    let pack = build_cf_zip();
    let pack_sha1 = sha1_hex(&pack);
    let pack_size = pack.len() as u64;
    server.serve("/cf-pack.zip", pack);
    let (root, manager) = setup("cf-nourl", &server).await;
    let registry = Arc::new(ModpackManager::new().with_provider(Arc::new(
        FakeCurseForgeProvider {
            base_url: server.base_url.clone(),
            pack_sha1,
            pack_size,
        },
    )));
    let manager = manager.with_modpack_manager(registry);

    let job = manager
        .import_modpack(ImportModpackRequest {
            source: ImportSource::Provider {
                provider: ProviderKind::CurseForge,
                project_id: "1354886".to_string(),
                version_id: "9330272".to_string(),
            },
            name: Some("NightfallCraft Test".to_string()),
        })
        .await
        .expect("provider import starts");
    let job = wait_for_job(&manager, job.id).await;
    assert_eq!(job.state, JobState::Completed, "job error: {:?}", job.error);

    let instances = manager.list_instances().unwrap();
    assert_eq!(instances.len(), 1);
    assert_eq!(instances[0].name, "NightfallCraft Test");
    assert_eq!(instances[0].install_status, InstallStatus::Installed);
    assert_eq!(
        instances[0].modpack.as_ref().unwrap().provider,
        "curseforge"
    );
    // The archive was downloaded and its overrides extracted.
    let mc = root
        .join("instances")
        .join("nightfallcraft-test")
        .join("minecraft");
    assert_eq!(
        std::fs::read_to_string(mc.join("config/cf.cfg")).unwrap(),
        "cf=true"
    );
    // The pack's own mod file is not resolved by the fake
    // provider, so it is reported unavailable — the import
    // still succeeds.
    let record = manager
        .get_instance_modpack(instances[0].id)
        .unwrap()
        .expect("modpack record");
    assert_eq!(record.unavailable.len(), 1);
    let _ = std::fs::remove_dir_all(&root);
}
