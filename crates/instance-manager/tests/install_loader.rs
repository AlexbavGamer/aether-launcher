//! End-to-end loader installs against a local fixture server:
//! Mojang manifest + Vanilla install + loader meta APIs + Maven
//! jars, all served locally — no Mojang, no loader service, no
//! real Java. Covers the Fabric happy path (install + launch
//! with the merged profile), Quilt (hash-less libraries verified
//! via the maven `.sha1` sidecar), Forge/NeoForge install via
//! the Prism Meta (index + version JSON, library download with
//! hash validation, `mavenFiles` download + Vanilla client jar
//! copy to the Maven path the ForgeWrapper expects, Meta missing
//! / bad profile / hash mismatch / missing `mavenFiles` failing
//! honestly, and the classic pre-1.13 Forge install (LaunchWrapper
//! + `+tweakers`, no `mavenFiles`, no installer jar),
//!   manual-install verification, removal, and the launch guards.
//!
//! Unix-only: the fake java is a shell script.

#![cfg(unix)]

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use instance_manager::{CreateInstanceInput, InstanceManager, job_manager::NoopSink};
use launcher_config::AppConfig;
use launcher_core::{InstallStatus, JobState, LoaderType};
use loader_manager::{LoaderEndpoints, LoaderManager};
use serde_json::{Value, json};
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

/// Fake `java`: answers `-version` / `-XshowSettings:properties`
/// like a Temurin 21 JVM, and otherwise behaves as the game —
/// echoes its arguments to stdout, prints a line to stderr.
fn fake_java(dir: &Path, major: u32) -> PathBuf {
    let exe = dir.join("java");
    let script = format!(
        "#!/bin/sh\n\
         if [ \"$1\" = \"-version\" ]; then\n\
         echo 'openjdk version \"{major}.0.2\"' >&2\n\
         echo 'OpenJDK Runtime Environment Temurin-{major}.0.2+13' >&2\n\
         exit 0\n\
         fi\n\
         if [ \"$1\" = \"-XshowSettings:properties\" ]; then\n\
         echo 'os.arch = amd64' >&2\n\
         echo 'openjdk version \"{major}.0.2\"' >&2\n\
         exit 0\n\
         fi\n\
         echo \"fake-game stdout: $@\"\n\
         echo \"fake-game stderr\" >&2\n\
         exit 0\n"
    );
    let mut file = std::fs::File::create(&exe).unwrap();
    file.write_all(script.as_bytes()).unwrap();
    drop(file);
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    exe
}

/// The data root for an instance (`<data-root>/instances/<slug>`).
fn data_root_of(instance: &launcher_core::Instance) -> PathBuf {
    Path::new(&instance.game_directory)
        .parent()
        .and_then(|p| p.parent())
        .unwrap()
        .to_path_buf()
}

/// Mark an instance's game as installed by hand (same shape as
/// the `verify_forge_install_after_manual_install` test): the
/// Vanilla version JSON for `mc_version` with the given Java
/// requirement, plus the instance record in `instance.json`
/// and SQLite. Used for game versions the fixture manifest
/// does not know (1.20.1, 1.12.2).
async fn mark_vanilla_installed(
    manager: &InstanceManager,
    instance: &launcher_core::Instance,
    java_major: u32,
) {
    let mut installed = instance.clone();
    installed.install_status = InstallStatus::Installed;
    installed.touch();
    let mc_version = installed.game_version.clone();
    let version_dir = manager
        .config()
        .effective_data_root()
        .join("meta")
        .join("versions")
        .join(&mc_version);
    std::fs::create_dir_all(&version_dir).unwrap();
    let vanilla: Value = json!({
        "id": mc_version, "type": "release",
        "mainClass": "net.minecraft.client.main.Main",
        "downloads": {"client": {
            "sha1": "0000000000000000000000000000000000000000",
            "size": 1,
            "url": "https://example.invalid/client.jar",
        }},
        "javaVersion": {"component": "java-runtime-alpha", "majorVersion": java_major},
        "libraries": [],
    });
    std::fs::write(
        version_dir.join(format!("{mc_version}.json")),
        serde_json::to_string(&vanilla).unwrap(),
    )
    .unwrap();
    // The loader install copies the Vanilla client jar to the
    // Maven path the ForgeWrapper expects, so the hand-installed
    // Vanilla base needs a client jar too (fake bytes — the copy
    // is a local file copy, never hash-checked against Mojang).
    std::fs::write(
        version_dir.join(format!("{mc_version}.jar")),
        format!("fake-client-jar-bytes-{mc_version}"),
    )
    .unwrap();
    let config_path = Path::new(&installed.game_directory).join("instance.json");
    std::fs::write(
        &config_path,
        serde_json::to_string_pretty(&installed).unwrap(),
    )
    .unwrap();
    let conn = launcher_storage::open(&manager.config().database_path()).unwrap();
    launcher_storage::instances::update(&conn, &installed).unwrap();
}

/// Put the fake Java 21 first on PATH so the loader install's
/// Java validation finds it (this VM has no real Java), and also
/// install it as a managed runtime under `<root>/java/` so
/// launches — which only ever use managed runtimes — find it
/// without downloading a real one from Mojang.
fn install_fake_java_on_path(root: &Path) -> PathBuf {
    let java_dir = root.join("fake-java");
    std::fs::create_dir_all(&java_dir).unwrap();
    let java = fake_java(&java_dir, 21);
    let old_path = std::env::var("PATH").unwrap_or_default();
    // SAFETY: tests in this binary all install an equivalent fake
    // Java 21, so the process-wide PATH change cannot alter what
    // any test observes — provided the fake-Java directories stay
    // on disk for the whole run. That is why tests in this file
    // must NOT delete their temp root at the end (only `setup`
    // deletes it, at the start of the next run with the same
    // name): a test deleting its own root would leave the PATH
    // entries of still-running tests pointing at a deleted
    // directory, and their launches would fail with "Java
    // executable does not exist".
    unsafe {
        std::env::set_var(
            "PATH",
            format!("{}:{}", java_dir.to_string_lossy(), old_path),
        );
    }
    // Managed copy: the version JSONs in this file ask for
    // `java-runtime-alpha`, so the runtime lives under that
    // component; the marker is what makes the directory count as
    // an installed runtime.
    let managed_bin = root
        .join("java")
        .join("java-runtime-alpha")
        .join("21.0.2-test")
        .join("bin");
    std::fs::create_dir_all(&managed_bin).unwrap();
    let _ = fake_java(&managed_bin, 21);
    std::fs::write(
        managed_bin.join("..").join(".stratus-runtime.json"),
        r#"{"component":"java-runtime-alpha","version":"21.0.2-test","released":"2024-01-01T00:00:00+00:00","manifest_sha1":"a9993e364706816aba3e25717850c26c9cd0d89d"}"#,
    )
    .unwrap();
    java
}

/// Maven path of an artifact, e.g.
/// `org/ow2/asm/asm/9.7.1/asm-9.7.1.jar`. A classifier becomes
/// `artifact-version-classifier.jar`, and an `@extension`
/// becomes `artifact-version.extension`.
///
/// This delegates to the production derivation
/// (`loader_manager::maven::maven_path`) so the fixture server
/// serves files at the paths the real install uses: a local
/// copy of the derivation used to silently serve the `@zip`
/// processor inputs at the wrong Maven path (the bug that made
/// the MCP_DATA processor fail at launch with "Input does not
/// exist" while the install "passed").
fn maven_path(name: &str) -> String {
    loader_manager::maven::maven_path(name).expect("fixture artifact is a Maven coordinate")
}

/// Build the Vanilla fixture world (manifest + version JSON +
/// client JAR + libraries + natives + asset index + objects).
fn build_vanilla_fixtures(server: &FixtureServer) {
    let base = &server.base_url;
    let client = b"fake-client-jar-bytes".to_vec();
    let logging = b"logging-jar-bytes".to_vec();
    let lwjgl = b"lwjgl-jar-bytes".to_vec();
    let natives = natives_jar_bytes();
    let asset_a = b"asset-a-bytes".to_vec();
    let asset_b = b"asset-b-bytes".to_vec();
    let hash_a = sha1_hex(&asset_a);
    let hash_b = sha1_hex(&asset_b);

    let index = json!({
        "objects": {
            "icons/icon_16x16.png": {"hash": hash_a, "size": asset_a.len()},
            "minecraft/lang/en_us.json": {"hash": hash_b, "size": asset_b.len()},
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
        "arguments": {
            "jvm": [
                "-Djava.library.path=${natives_directory}",
                "-cp",
                "${classpath}"
            ],
            "game": ["--username", "${auth_player_name}"]
        },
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
    server.serve(
        "/version_manifest_v2.json",
        serde_json::to_vec(&manifest).unwrap(),
    );
    server.serve("/1.21.1.json", version_bytes);
    server.serve("/assets.json", index_bytes);
    server.serve("/client.jar", client);
    server.serve("/logging.jar", logging);
    server.serve("/lwjgl.jar", lwjgl);
    server.serve("/lwjgl-natives.jar", natives);
    server.serve(&format!("/resources/{}/{}", &hash_a[..2], hash_a), asset_a);
    server.serve(&format!("/resources/{}/{}", &hash_b[..2], hash_b), asset_b);
}

/// Serve a loader profile from a fixture, rewriting its library
/// URLs to the fixture server and each library's hash/size to
/// match the fake jar bytes served at its Maven path.
///
/// `sidecars`: for libraries without an upstream hash (Quilt),
/// serve a `<jar>.sha1` sidecar — except for the library named
/// in `skip_sidecar`, which exercises the unverified path.
fn serve_loader_profile(
    server: &FixtureServer,
    profile_path: &str,
    profile_fixture: &str,
    sidecars: bool,
    skip_sidecar: Option<&str>,
) -> Value {
    let base = server.base_url.clone();
    let mut profile: Value = serde_json::from_str(profile_fixture).unwrap();
    let libraries = profile["libraries"].as_array_mut().unwrap();
    for library in libraries.iter_mut() {
        let name = library["name"].as_str().unwrap().to_string();
        let path = maven_path(&name);
        let bytes = format!("fake-jar-bytes-{name}").into_bytes();
        let hash = sha1_hex(&bytes);
        server.serve(&format!("/{path}"), bytes.clone());
        if sidecars && skip_sidecar != Some(name.as_str()) {
            server.serve(&format!("/{path}.sha1"), hash.clone().into_bytes());
        }
        // Point the library at the fixture server and make its
        // hash/size match the fake bytes.
        if library.get("url").is_some() {
            library["url"] = Value::String(format!("{base}/"));
        }
        if library.get("sha1").is_some() {
            library["sha1"] = Value::String(hash);
        }
        if library.get("size").is_some() {
            library["size"] = Value::Number(bytes.len().into());
        }
    }
    let bytes = serde_json::to_vec(&profile).unwrap();
    server.serve(profile_path, bytes);
    profile
}

fn serve_fabric(server: &FixtureServer) {
    // The trimmed list fixture does not contain 0.16.9 (the
    // profile fixture's version); add it so the version
    // validation in the installer can find it.
    let mut list: Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/loaders/fabric-list-1.21.1.json"
    ))
    .unwrap();
    list.as_array_mut().unwrap().push(json!({
        "loader": {"version": "0.16.9", "stable": true, "maven": "net.fabricmc:fabric-loader:0.16.9"},
        "intermediary": {"version": "1.21.1", "stable": true},
        "launcherMeta": {"min_java_version": 8},
    }));
    server.serve(
        "/v2/versions/loader/1.21.1",
        serde_json::to_vec(&list).unwrap(),
    );
    serve_loader_profile(
        server,
        "/v2/versions/loader/1.21.1/0.16.9/profile/json",
        include_str!("../../../tests/fixtures/loaders/fabric-profile-1.21.1-0.16.9.json"),
        false,
        None,
    );
}

fn serve_quilt(server: &FixtureServer) {
    // Same as Fabric: the trimmed list lacks 0.27.1.
    let mut list: Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/loaders/quilt-list-1.21.1.json"
    ))
    .unwrap();
    list.as_array_mut().unwrap().push(json!({
        "loader": {"version": "0.27.1", "stable": true, "maven": "org.quiltmc:quilt-loader:0.27.1"},
    }));
    server.serve(
        "/v3/versions/loader/1.21.1",
        serde_json::to_vec(&list).unwrap(),
    );
    serve_loader_profile(
        server,
        "/v3/versions/loader/1.21.1/0.27.1/profile/json",
        include_str!("../../../tests/fixtures/loaders/quilt-profile-1.21.1-0.27.1.json"),
        true,
        // One library without a sidecar: installed unverified.
        Some("org.quiltmc:quilt-loader:0.27.1"),
    );
}

/// Serve a Prism Meta version document, rewriting each
/// library's URL to the fixture server and its hash/size to
/// match the fake jar bytes served at its Maven path (same idea
/// as `serve_loader_profile`, for the Meta document shape:
/// `libraries[].downloads.artifact.{sha1,size,url}`).
/// The `mavenFiles` (installer jar + installer tooling) are
/// rewritten the same way — the install downloads them too.
/// `mutate` lets a test tamper with the served document (wrong
/// hash, wrong game version) before it is served.
fn serve_meta_profile(
    server: &FixtureServer,
    meta_path: &str,
    meta_fixture: &str,
    mutate: impl FnOnce(&mut Value),
) {
    let base = server.base_url.clone();
    let mut meta: Value = serde_json::from_str(meta_fixture).unwrap();
    for key in ["libraries", "mavenFiles"] {
        let Some(list) = meta.get_mut(key).and_then(|v| v.as_array_mut()) else {
            continue;
        };
        for library in list.iter_mut() {
            let name = library["name"].as_str().unwrap().to_string();
            let path = maven_path(&name);
            let bytes = format!("fake-jar-bytes-{name}").into_bytes();
            let hash = sha1_hex(&bytes);
            server.serve(&format!("/{path}"), bytes.clone());
            let artifact = &mut library["downloads"]["artifact"];
            artifact["url"] = Value::String(format!("{base}/{path}"));
            artifact["sha1"] = Value::String(hash);
            artifact["size"] = Value::Number(bytes.len().into());
        }
    }
    mutate(&mut meta);
    server.serve(meta_path, serde_json::to_vec(&meta).unwrap());
}

fn serve_forge_index(server: &FixtureServer) {
    server.serve(
        "/net.minecraftforge/index.json",
        include_bytes!("../../../tests/fixtures/loaders/forge-meta-index.json").to_vec(),
    );
}

fn serve_forge_profile(server: &FixtureServer) {
    serve_meta_profile(
        server,
        "/net.minecraftforge/47.2.0.json",
        include_str!("../../../tests/fixtures/loaders/forge-meta-47.2.0.json"),
        |_| {},
    );
}

fn serve_forge(server: &FixtureServer) {
    serve_forge_index(server);
    serve_forge_profile(server);
}

fn serve_neoforge_index(server: &FixtureServer) {
    server.serve(
        "/net.neoforged/index.json",
        include_bytes!("../../../tests/fixtures/loaders/neoforge-meta-index.json").to_vec(),
    );
}

fn serve_neoforge_profile(server: &FixtureServer) {
    serve_meta_profile(
        server,
        "/net.neoforged/21.1.133.json",
        include_str!("../../../tests/fixtures/loaders/neoforge-meta-21.1.133.json"),
        |_| {},
    );
}

fn serve_neoforge(server: &FixtureServer) {
    serve_neoforge_index(server);
    serve_neoforge_profile(server);
}

/// Teach the fixture manifest a second game version (1.20.1):
/// the manifest entry + the version JSON the version manager
/// fetches for the Java-requirement check. The Vanilla fixture
/// only knows 1.21.1, and the Forge tests install on 1.20.1.
fn serve_1201_manifest(server: &FixtureServer) {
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
    let root = std::env::temp_dir().join(format!("stratus-loader-it-{name}"));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    install_fake_java_on_path(&root);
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
    let base = server.base_url.clone();
    let lm = Arc::new(LoaderManager::with_options(
        cache_dir,
        LoaderEndpoints {
            fabric_meta: base.clone(),
            quilt_meta: base.clone(),
            prism_meta: base,
        },
        true,
    ));
    let manager = InstanceManager::new(config, jobs, Arc::new(NoopSink))
        .with_version_manager(vm)
        .with_loader_manager(lm)
        .with_install_overrides(true, Some(format!("{}/resources", server.base_url)));
    (root, manager)
}

async fn wait_for_job(manager: &InstanceManager, job_id: Uuid) -> launcher_core::Job {
    for _ in 0..300 {
        let job = manager.jobs().get(job_id).await.unwrap();
        if job.state.is_terminal() {
            return job;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("job {job_id} did not finish in time");
}

async fn install_vanilla(manager: &InstanceManager, instance_id: Uuid) {
    let job = manager.install_vanilla(instance_id).await.unwrap();
    let job = wait_for_job(manager, job.id).await;
    assert_eq!(job.state, JobState::Completed, "job error: {:?}", job.error);
}

async fn create_instance(
    manager: &InstanceManager,
    name: &str,
    loader: Option<launcher_core::Loader>,
) -> launcher_core::Instance {
    manager
        .create_instance(CreateInstanceInput {
            name: name.to_string(),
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

#[tokio::test]
async fn fabric_install_happy_path_and_launch() {
    let server = FixtureServer::start().await;
    build_vanilla_fixtures(&server);
    serve_fabric(&server);
    let (root, manager) = setup("fabric", &server).await;

    // The loader versions come from the fixture meta API.
    let versions = manager
        .get_loader_versions(LoaderType::Fabric, "1.21.1")
        .await
        .unwrap();
    assert_eq!(versions.len(), 4);
    assert_eq!(versions[0].version, "0.20.1");
    assert!(versions.iter().any(|v| v.version == "0.16.9"));

    let instance = create_instance(
        &manager,
        "Fabric Test",
        Some(launcher_core::Loader {
            kind: LoaderType::Fabric,
            version: "0.16.9".to_string(),
        }),
    )
    .await;
    install_vanilla(&manager, instance.id).await;

    let job = manager
        .install_loader(instance.id, LoaderType::Fabric, "0.16.9".to_string())
        .await
        .unwrap();
    assert_eq!(job.kind, launcher_core::JobType::InstallLoader);
    let job = wait_for_job(&manager, job.id).await;
    assert_eq!(job.state, JobState::Completed, "job error: {:?}", job.error);

    let installed = manager.get_instance(instance.id).unwrap();
    assert_eq!(installed.loader_install_status, InstallStatus::Installed);
    assert!(installed.loader_install_error.is_none());
    let meta = root.join("meta").join("versions");
    let libs = root.join("libraries");
    let profile_path = meta
        .join("fabric-loader-0.16.9-1.21.1")
        .join("fabric-loader-0.16.9-1.21.1.json");
    assert!(profile_path.exists(), "loader profile was not promoted");
    let profile: Value =
        serde_json::from_str(&std::fs::read_to_string(&profile_path).unwrap()).unwrap();
    assert_eq!(
        profile["mainClass"],
        "net.fabricmc.loader.impl.launch.knot.KnotClient"
    );
    assert_eq!(profile["inheritsFrom"], "1.21.1");
    assert!(libs.join("org/ow2/asm/asm/9.7.1/asm-9.7.1.jar").exists());
    // Loader files recorded alongside the Vanilla ones.
    let conn = launcher_storage::open(&manager.config().database_path()).unwrap();
    let files = launcher_storage::installed_files::list_for_instance(&conn, &instance.id).unwrap();
    assert!(files.iter().any(|f| f.kind == "loader_profile"));
    assert!(files.iter().any(|f| f.kind == "loader_library"));
    assert!(files.iter().any(|f| f.kind == "client_jar"));

    // Launch uses the merged profile: KnotClient as the main
    // class and the Fabric libraries on the classpath.
    let job = manager.launch_instance(instance.id).await.unwrap();
    let job = wait_for_job(&manager, job.id).await;
    assert_eq!(job.state, JobState::Completed, "job error: {:?}", job.error);
    let logs = manager.game_logs(instance.id).await;
    assert!(!logs.is_empty(), "no game logs captured");
    let stdout = logs
        .iter()
        .find(|l| l.line.contains("fake-game stdout:"))
        .map(|l| l.line.clone())
        .expect("no stdout line in game logs");
    assert!(
        stdout.contains("net.fabricmc.loader.impl.launch.knot.KnotClient"),
        "merged main class missing from launch: {stdout}"
    );
    assert!(
        stdout.contains("asm-9.7.1.jar"),
        "fabric library missing from classpath: {stdout}"
    );
    assert!(
        stdout.contains("--username"),
        "game arguments missing: {stdout}"
    );
}

#[tokio::test]
async fn quilt_install_uses_sidecar_hashes() {
    let server = FixtureServer::start().await;
    build_vanilla_fixtures(&server);
    serve_quilt(&server);
    let (root, manager) = setup("quilt", &server).await;

    let versions = manager
        .get_loader_versions(LoaderType::Quilt, "1.21.1")
        .await
        .unwrap();
    assert_eq!(versions.len(), 4);
    assert!(versions.iter().any(|v| v.version == "0.27.1"));

    let instance = create_instance(
        &manager,
        "Quilt Test",
        Some(launcher_core::Loader {
            kind: LoaderType::Quilt,
            version: "0.27.1".to_string(),
        }),
    )
    .await;
    install_vanilla(&manager, instance.id).await;

    let job = manager
        .install_loader(instance.id, LoaderType::Quilt, "0.27.1".to_string())
        .await
        .unwrap();
    let job = wait_for_job(&manager, job.id).await;
    assert_eq!(job.state, JobState::Completed, "job error: {:?}", job.error);
    let installed = manager.get_instance(instance.id).unwrap();
    assert_eq!(installed.loader_install_status, InstallStatus::Installed);
    // The persisted profile now carries real hashes, including
    // for the library that had no sidecar (hash computed from
    // the downloaded file).
    let profile_path =
        root.join("meta/versions/quilt-loader-0.27.1-1.21.1/quilt-loader-0.27.1-1.21.1.json");
    let profile: Value =
        serde_json::from_str(&std::fs::read_to_string(&profile_path).unwrap()).unwrap();
    for library in profile["libraries"].as_array().unwrap() {
        let sha1 = library["downloads"]["artifact"]["sha1"].as_str().unwrap();
        assert_eq!(
            sha1.len(),
            40,
            "library {} has no recorded sha1",
            library["name"]
        );
        assert!(library["downloads"]["artifact"]["size"].as_u64().unwrap() > 0);
    }
}

#[tokio::test]
async fn install_loader_requires_vanilla_first() {
    let server = FixtureServer::start().await;
    build_vanilla_fixtures(&server);
    serve_fabric(&server);
    let (_root, manager) = setup("needs-vanilla", &server).await;
    let instance = create_instance(
        &manager,
        "Fabric Test",
        Some(launcher_core::Loader {
            kind: LoaderType::Fabric,
            version: "0.16.9".to_string(),
        }),
    )
    .await;
    let err = manager
        .install_loader(instance.id, LoaderType::Fabric, "0.16.9".to_string())
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("Vanilla"),
        "unexpected error: {err}"
    );
}

#[tokio::test]
async fn install_loader_rejects_unknown_version() {
    let server = FixtureServer::start().await;
    build_vanilla_fixtures(&server);
    serve_fabric(&server);
    let (_root, manager) = setup("unknown-version", &server).await;
    let instance = create_instance(
        &manager,
        "Fabric Test",
        Some(launcher_core::Loader {
            kind: LoaderType::Fabric,
            version: "0.16.9".to_string(),
        }),
    )
    .await;
    install_vanilla(&manager, instance.id).await;
    let job = manager
        .install_loader(instance.id, LoaderType::Fabric, "9.9.9".to_string())
        .await
        .unwrap();
    let job = wait_for_job(&manager, job.id).await;
    assert_eq!(job.state, JobState::Failed);
    let failed = manager.get_instance(instance.id).unwrap();
    assert_eq!(failed.loader_install_status, InstallStatus::Failed);
    assert!(failed.loader_install_error.is_some());
}

#[tokio::test]
async fn forge_install_via_prism_meta() {
    let server = FixtureServer::start().await;
    build_vanilla_fixtures(&server);
    serve_1201_manifest(&server);
    serve_forge(&server);
    let (root, manager) = setup("forge-install", &server).await;

    let versions = manager
        .get_loader_versions(LoaderType::Forge, "1.20.1")
        .await
        .unwrap();
    assert_eq!(versions.len(), 3);
    assert!(versions[0].recommended);

    let instance = manager
        .create_instance(CreateInstanceInput {
            name: "Forge Test".to_string(),
            game_version: "1.20.1".to_string(),
            loader: Some(launcher_core::Loader {
                kind: LoaderType::Forge,
                version: "47.2.0".to_string(),
            }),
            memory_min_mb: None,
            memory_max_mb: None,
            resolution: None,
            java_executable: None,
        })
        .await
        .unwrap();
    // The Vanilla fixture only knows 1.21.1; mark 1.20.1
    // installed by hand so the install has a Vanilla base.
    mark_vanilla_installed(&manager, &instance, 21).await;

    let job = manager
        .install_loader(instance.id, LoaderType::Forge, "47.2.0".to_string())
        .await
        .unwrap();
    let job = wait_for_job(&manager, job.id).await;
    assert_eq!(job.state, JobState::Completed, "job error: {:?}", job.error);

    let installed = manager.get_instance(instance.id).unwrap();
    assert_eq!(installed.loader_install_status, InstallStatus::Installed);
    assert!(installed.loader_install_error.is_none());
    let meta = root.join("meta").join("versions");
    let libs = root.join("libraries");
    let profile_path = meta
        .join("1.20.1-forge-47.2.0")
        .join("1.20.1-forge-47.2.0.json");
    assert!(profile_path.exists(), "loader profile was not promoted");
    let profile: Value =
        serde_json::from_str(&std::fs::read_to_string(&profile_path).unwrap()).unwrap();
    // The Meta publishes ForgeWrapper as the launch class.
    assert_eq!(
        profile["mainClass"],
        "io.github.zekerzhayard.forgewrapper.installer.Main"
    );
    assert_eq!(profile["inheritsFrom"], "1.20.1");
    // The Meta's game arguments are filtered: loader-specific
    // arguments kept, the standard Vanilla ones (already
    // supplied by the Vanilla base) dropped.
    let game_args: Vec<&str> = profile["arguments"]["game"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap())
        .collect();
    assert!(game_args.contains(&"--launchTarget"));
    assert!(game_args.contains(&"forgeclient"));
    assert!(!game_args.contains(&"--username"));
    assert!(
        libs.join("cpw/mods/securejarhandler/2.1.10/securejarhandler-2.1.10.jar")
            .exists(),
        "meta library was not promoted"
    );
    // The installer jar and the installer tooling (`mavenFiles`)
    // are downloaded to their Maven paths — without them the
    // ForgeWrapper cannot launch ("Unable to detect the forge
    // installer!").
    assert!(
        libs.join("net/minecraftforge/forge/1.20.1-47.2.0/forge-1.20.1-47.2.0-installer.jar")
            .exists(),
        "installer jar was not promoted"
    );
    assert!(
        libs.join("net/minecraftforge/installertools/1.3.0/installertools-1.3.0.jar")
            .exists(),
        "installertools were not promoted"
    );
    // The `@zip` processor input (mcp_config) lands at the
    // Maven path the installer expects — not at the old derived
    // `…@zip/mcp_config-…@zip.jar` location — and the persisted
    // profile records it in `mavenFiles`, so a later verify can
    // check it from disk instead of crashing at launch.
    assert!(
        libs.join("de/oceanlabs/mcp/mcp_config/1.20.1-20230612.114412/mcp_config-1.20.1-20230612.114412.zip")
            .exists(),
        "mcp_config zip was not promoted"
    );
    assert!(
        !libs.join("de/oceanlabs/mcp/mcp_config/1.20.1-20230612.114412@zip/mcp_config-1.20.1-20230612.114412@zip.jar")
            .exists(),
        "mcp_config zip was downloaded to the wrong (derived) path"
    );
    let maven_files = profile["mavenFiles"]
        .as_array()
        .expect("persisted profile has no mavenFiles");
    assert!(
        maven_files.iter().any(|f| f["downloads"]["artifact"]["path"].as_str()
            == Some("de/oceanlabs/mcp/mcp_config/1.20.1-20230612.114412/mcp_config-1.20.1-20230612.114412.zip")),
        "persisted profile does not record mcp_config in mavenFiles"
    );
    // The Vanilla client jar is copied to the Maven path the
    // ForgeWrapper detector expects (not `versions/<mc>/<mc>.jar`).
    assert!(
        libs.join("com/mojang/minecraft/1.20.1/minecraft-1.20.1-client.jar")
            .exists(),
        "client jar copy was not promoted"
    );
    // Loader files recorded alongside the Vanilla ones.
    let conn = launcher_storage::open(&manager.config().database_path()).unwrap();
    let files = launcher_storage::installed_files::list_for_instance(&conn, &instance.id).unwrap();
    assert!(files.iter().any(|f| f.kind == "loader_profile"));
    assert!(files.iter().any(|f| f.kind == "loader_library"));
    assert!(
        files.iter().any(|f| f.kind == "loader_maven_file"),
        "installer files were not recorded"
    );
    assert!(
        files.iter().any(|f| f.kind == "loader_minecraft_client"),
        "client jar copy was not recorded"
    );
    // Staging is removed on success.
    assert!(
        !root
            .join("staging")
            .join(instance.id.to_string())
            .join("loader")
            .exists(),
        "staging should be removed after a successful install"
    );
}

#[tokio::test]
async fn forge_install_1_12_2_via_prism_meta() {
    // Classic Forge now installs from the Meta: LaunchWrapper +
    // `+tweakers`, 19 libraries with full downloads, no
    // `mavenFiles`, no installer jar, no client jar copy.
    let server = FixtureServer::start().await;
    build_vanilla_fixtures(&server);
    // The trimmed Meta index has no 1.12.2 versions; serve a
    // minimal index entry so the version validation can find
    // the build.
    server.serve(
        "/net.minecraftforge/index.json",
        br#"{"formatVersion": 1, "name": "Forge", "uid": "net.minecraftforge", "versions": [{"version": "14.23.5.2860", "releaseTime": "2018-12-18T00:00:00Z", "requires": [{"uid": "net.minecraft", "equals": "1.12.2"}], "conflicts": [], "sha256": "0000000000000000000000000000000000000000000000000000000000000000"}]}"#.to_vec(),
    );
    // The real 1.12.2 Meta document, verbatim: the fixture
    // server rewrites every download URL to itself and serves
    // fake bytes with matching hashes.
    serve_meta_profile(
        &server,
        "/net.minecraftforge/14.23.5.2860.json",
        include_str!("../../../tests/fixtures/loaders/forge-meta-14.23.5.2860.json"),
        |_| {},
    );
    // The fixture manifest only knows 1.21.1: teach it 1.12.2
    // so the Java-requirement check can read the version.
    let version_1122 = json!({
        "id": "1.12.2", "type": "release",
        "mainClass": "net.minecraft.client.main.Main",
        "downloads": {"client": {
            "sha1": "0000000000000000000000000000000000000000",
            "size": 1,
            "url": "https://example.invalid/client.jar",
        }},
        "javaVersion": {"component": "jre-legacy", "majorVersion": 8},
        "libraries": [],
    });
    server.serve("/1.12.2.json", serde_json::to_vec(&version_1122).unwrap());
    let manifest = json!({
        "latest": {"release": "1.21.1", "snapshot": "1.21.1"},
        "versions": [
            {"id": "1.21.1", "type": "release",
             "url": format!("{}/1.21.1.json", server.base_url),
             "time": "2024-08-08T08:19:00+00:00",
             "releaseTime": "2024-08-08T08:23:23+00:00"},
            {"id": "1.12.2", "type": "release",
             "url": format!("{}/1.12.2.json", server.base_url),
             "time": "2017-09-18T08:39:00+00:00",
             "releaseTime": "2017-09-18T08:39:00+00:00"},
        ],
    });
    server.serve(
        "/version_manifest_v2.json",
        serde_json::to_vec(&manifest).unwrap(),
    );
    let (root, manager) = setup("forge-1122", &server).await;

    let instance = manager
        .create_instance(CreateInstanceInput {
            name: "Forge Test".to_string(),
            game_version: "1.12.2".to_string(),
            loader: Some(launcher_core::Loader {
                kind: LoaderType::Forge,
                version: "14.23.5.2860".to_string(),
            }),
            memory_min_mb: None,
            memory_max_mb: None,
            resolution: None,
            java_executable: None,
        })
        .await
        .unwrap();
    mark_vanilla_installed(&manager, &instance, 8).await;

    let job = manager
        .install_loader(instance.id, LoaderType::Forge, "14.23.5.2860".to_string())
        .await
        .unwrap();
    let job = wait_for_job(&manager, job.id).await;
    assert_eq!(job.state, JobState::Completed, "job error: {:?}", job.error);

    let installed = manager.get_instance(instance.id).unwrap();
    assert_eq!(installed.loader_install_status, InstallStatus::Installed);
    assert!(installed.loader_install_error.is_none());
    let meta = root.join("meta").join("versions");
    let libs = root.join("libraries");
    let profile_path = meta
        .join("1.12.2-forge-14.23.5.2860")
        .join("1.12.2-forge-14.23.5.2860.json");
    assert!(profile_path.exists(), "loader profile was not promoted");
    let profile: Value =
        serde_json::from_str(&std::fs::read_to_string(&profile_path).unwrap()).unwrap();
    // The Meta publishes LaunchWrapper as the launch class, with
    // the tweak class list — no ForgeWrapper, no installer jar.
    assert_eq!(profile["mainClass"], "net.minecraft.launchwrapper.Launch");
    assert_eq!(profile["inheritsFrom"], "1.12.2");
    assert_eq!(
        profile["+tweakers"],
        json!(["net.minecraftforge.fml.common.launcher.FMLTweaker"])
    );
    assert!(
        profile
            .get("mavenFiles")
            .is_none_or(|v| v.as_array().is_some_and(|a| a.is_empty())),
        "classic Forge has no installer files: {:?}",
        profile.get("mavenFiles")
    );
    assert!(
        libs.join("net/minecraft/launchwrapper/1.12/launchwrapper-1.12.jar")
            .exists(),
        "launchwrapper was not promoted"
    );
    assert!(
        libs.join(
            "net/minecraftforge/forge/1.12.2-14.23.5.2860/forge-1.12.2-14.23.5.2860-universal.jar"
        )
        .exists(),
        "forge universal was not promoted"
    );
    // No installer jar and no client jar copy: the classic flow
    // has no `mavenFiles`, so there is nothing to copy.
    assert!(
        !libs
            .join("com/mojang/minecraft/1.12.2/minecraft-1.12.2-client.jar")
            .exists(),
        "classic Forge must not copy the client jar to a Maven path"
    );
    // Loader files recorded alongside the Vanilla ones.
    let conn = launcher_storage::open(&manager.config().database_path()).unwrap();
    let files = launcher_storage::installed_files::list_for_instance(&conn, &instance.id).unwrap();
    assert!(files.iter().any(|f| f.kind == "loader_profile"));
    assert!(files.iter().any(|f| f.kind == "loader_library"));
    assert!(
        !files.iter().any(|f| f.kind == "loader_maven_file"),
        "classic Forge records no installer files"
    );
    assert!(
        !files.iter().any(|f| f.kind == "loader_minecraft_client"),
        "classic Forge records no client jar copy"
    );
    // Staging is removed on success.
    assert!(
        !root
            .join("staging")
            .join(instance.id.to_string())
            .join("loader")
            .exists(),
        "staging should be removed after a successful install"
    );
}

#[tokio::test]
async fn forge_install_meta_version_missing_fails_honestly() {
    let server = FixtureServer::start().await;
    build_vanilla_fixtures(&server);
    serve_1201_manifest(&server);
    // The index lists 47.2.0, but the version document is not
    // served: the Meta 404s and the install fails honestly.
    serve_forge_index(&server);
    let (root, manager) = setup("forge-meta-missing", &server).await;

    let instance = manager
        .create_instance(CreateInstanceInput {
            name: "Forge Test".to_string(),
            game_version: "1.20.1".to_string(),
            loader: Some(launcher_core::Loader {
                kind: LoaderType::Forge,
                version: "47.2.0".to_string(),
            }),
            memory_min_mb: None,
            memory_max_mb: None,
            resolution: None,
            java_executable: None,
        })
        .await
        .unwrap();
    mark_vanilla_installed(&manager, &instance, 21).await;

    let job = manager
        .install_loader(instance.id, LoaderType::Forge, "47.2.0".to_string())
        .await
        .unwrap();
    let job = wait_for_job(&manager, job.id).await;
    assert_eq!(job.state, JobState::Failed);
    let message = job.error.as_ref().unwrap().message.clone();
    assert!(
        message.contains("loader version not found"),
        "message: {message}"
    );
    let failed = manager.get_instance(instance.id).unwrap();
    assert_eq!(failed.loader_install_status, InstallStatus::Failed);
    assert!(!root.join("meta/versions/1.20.1-forge-47.2.0").exists());
}

#[tokio::test]
async fn forge_install_library_hash_mismatch_is_not_promoted() {
    let server = FixtureServer::start().await;
    build_vanilla_fixtures(&server);
    serve_1201_manifest(&server);
    serve_forge_index(&server);
    // One library's published SHA-1 does not match the bytes
    // served for it: the download must fail and nothing may be
    // promoted.
    serve_meta_profile(
        &server,
        "/net.minecraftforge/47.2.0.json",
        include_str!("../../../tests/fixtures/loaders/forge-meta-47.2.0.json"),
        |meta| {
            meta["libraries"][0]["downloads"]["artifact"]["sha1"] =
                Value::String("0000000000000000000000000000000000000000".to_string());
        },
    );
    let (root, manager) = setup("forge-meta-bad-hash", &server).await;

    let instance = manager
        .create_instance(CreateInstanceInput {
            name: "Forge Test".to_string(),
            game_version: "1.20.1".to_string(),
            loader: Some(launcher_core::Loader {
                kind: LoaderType::Forge,
                version: "47.2.0".to_string(),
            }),
            memory_min_mb: None,
            memory_max_mb: None,
            resolution: None,
            java_executable: None,
        })
        .await
        .unwrap();
    mark_vanilla_installed(&manager, &instance, 21).await;

    let job = manager
        .install_loader(instance.id, LoaderType::Forge, "47.2.0".to_string())
        .await
        .unwrap();
    let job = wait_for_job(&manager, job.id).await;
    assert_eq!(job.state, JobState::Failed);
    let message = job.error.as_ref().unwrap().message.clone();
    assert!(message.contains("hash mismatch"), "message: {message}");
    let failed = manager.get_instance(instance.id).unwrap();
    assert_eq!(failed.loader_install_status, InstallStatus::Failed);
    assert!(!root.join("meta/versions/1.20.1-forge-47.2.0").exists());
}

#[tokio::test]
async fn forge_install_bad_meta_profile_is_not_promoted() {
    let server = FixtureServer::start().await;
    build_vanilla_fixtures(&server);
    serve_1201_manifest(&server);
    serve_forge_index(&server);
    // The Meta version document claims a different game
    // version than the one requested: the profile must be
    // rejected before anything is downloaded or promoted.
    serve_meta_profile(
        &server,
        "/net.minecraftforge/47.2.0.json",
        include_str!("../../../tests/fixtures/loaders/forge-meta-47.2.0.json"),
        |meta| {
            meta["requires"][0]["equals"] = Value::String("1.19.4".to_string());
        },
    );
    let (root, manager) = setup("forge-meta-bad-profile", &server).await;

    let instance = manager
        .create_instance(CreateInstanceInput {
            name: "Forge Test".to_string(),
            game_version: "1.20.1".to_string(),
            loader: Some(launcher_core::Loader {
                kind: LoaderType::Forge,
                version: "47.2.0".to_string(),
            }),
            memory_min_mb: None,
            memory_max_mb: None,
            resolution: None,
            java_executable: None,
        })
        .await
        .unwrap();
    mark_vanilla_installed(&manager, &instance, 21).await;

    let job = manager
        .install_loader(instance.id, LoaderType::Forge, "47.2.0".to_string())
        .await
        .unwrap();
    let job = wait_for_job(&manager, job.id).await;
    assert_eq!(job.state, JobState::Failed);
    let message = job.error.as_ref().unwrap().message.clone();
    assert!(
        message.contains("not for Minecraft 1.20.1"),
        "message: {message}"
    );
    let failed = manager.get_instance(instance.id).unwrap();
    assert_eq!(failed.loader_install_status, InstallStatus::Failed);
    assert!(!root.join("meta/versions/1.20.1-forge-47.2.0").exists());
}

#[tokio::test]
async fn forge_install_meta_without_maven_files_fails_honestly() {
    let server = FixtureServer::start().await;
    build_vanilla_fixtures(&server);
    serve_1201_manifest(&server);
    serve_forge_index(&server);
    // The Meta document has libraries but no `mavenFiles`: the
    // ForgeWrapper would have no installer jar to detect, so the
    // install must fail at fetch time — not produce an install
    // that only crashes at launch.
    serve_meta_profile(
        &server,
        "/net.minecraftforge/47.2.0.json",
        include_str!("../../../tests/fixtures/loaders/forge-meta-47.2.0.json"),
        |meta| {
            meta.as_object_mut().unwrap().remove("mavenFiles");
        },
    );
    let (root, manager) = setup("forge-meta-no-maven-files", &server).await;

    let instance = manager
        .create_instance(CreateInstanceInput {
            name: "Forge Test".to_string(),
            game_version: "1.20.1".to_string(),
            loader: Some(launcher_core::Loader {
                kind: LoaderType::Forge,
                version: "47.2.0".to_string(),
            }),
            memory_min_mb: None,
            memory_max_mb: None,
            resolution: None,
            java_executable: None,
        })
        .await
        .unwrap();
    mark_vanilla_installed(&manager, &instance, 21).await;

    let job = manager
        .install_loader(instance.id, LoaderType::Forge, "47.2.0".to_string())
        .await
        .unwrap();
    let job = wait_for_job(&manager, job.id).await;
    assert_eq!(job.state, JobState::Failed);
    let message = job.error.as_ref().unwrap().message.clone();
    assert!(message.contains("mavenFiles"), "message: {message}");
    let failed = manager.get_instance(instance.id).unwrap();
    assert_eq!(failed.loader_install_status, InstallStatus::Failed);
    assert!(!root.join("meta/versions/1.20.1-forge-47.2.0").exists());
}

#[tokio::test]
async fn neoforge_install_via_prism_meta() {
    let server = FixtureServer::start().await;
    build_vanilla_fixtures(&server);
    serve_neoforge(&server);
    let (root, manager) = setup("neoforge-install", &server).await;

    let versions = manager
        .get_loader_versions(LoaderType::NeoForge, "1.21.1")
        .await
        .unwrap();
    assert_eq!(
        versions
            .iter()
            .map(|v| v.version.as_str())
            .collect::<Vec<_>>(),
        vec!["21.1.133", "21.1.130", "21.1.128"]
    );

    let instance = manager
        .create_instance(CreateInstanceInput {
            name: "NeoForge Test".to_string(),
            game_version: "1.21.1".to_string(),
            loader: Some(launcher_core::Loader {
                kind: LoaderType::NeoForge,
                version: "21.1.133".to_string(),
            }),
            memory_min_mb: None,
            memory_max_mb: None,
            resolution: None,
            java_executable: None,
        })
        .await
        .unwrap();
    install_vanilla(&manager, instance.id).await;
    let job = manager
        .install_loader(instance.id, LoaderType::NeoForge, "21.1.133".to_string())
        .await
        .unwrap();
    let job = wait_for_job(&manager, job.id).await;
    assert_eq!(job.state, JobState::Completed, "job error: {:?}", job.error);
    let installed = manager.get_instance(instance.id).unwrap();
    assert_eq!(installed.loader_install_status, InstallStatus::Installed);
    let meta = root.join("meta").join("versions");
    let libs = root.join("libraries");
    let profile_path = meta
        .join("neoforge-21.1.133")
        .join("neoforge-21.1.133.json");
    assert!(profile_path.exists(), "loader profile was not promoted");
    let profile: Value =
        serde_json::from_str(&std::fs::read_to_string(&profile_path).unwrap()).unwrap();
    assert_eq!(
        profile["mainClass"],
        "io.github.zekerzhayard.forgewrapper.installer.Main"
    );
    assert_eq!(profile["inheritsFrom"], "1.21.1");
    assert!(
        libs.join("org/ow2/asm/asm/9.7/asm-9.7.jar").exists(),
        "meta library was not promoted"
    );
    // Installer jar, installer tooling and the client jar copy
    // at its Maven path — the ForgeWrapper's launch inputs.
    assert!(
        libs.join("net/neoforged/neoforge/21.1.133/neoforge-21.1.133-installer.jar")
            .exists(),
        "installer jar was not promoted"
    );
    assert!(
        libs.join("net/neoforged/installertools/installertools/2.1.2/installertools-2.1.2.jar")
            .exists(),
        "installertools were not promoted"
    );
    assert!(
        libs.join("com/mojang/minecraft/1.21.1/minecraft-1.21.1-client.jar")
            .exists(),
        "client jar copy was not promoted"
    );
    // The `@zip` processor input (neoform) lands at the Maven
    // path the installer expects — the live report's failure
    // was exactly this file missing there — and the persisted
    // profile records it in `mavenFiles`, so a later verify can
    // check it from disk instead of crashing at launch.
    assert!(
        libs.join(
            "net/neoforged/neoform/1.21.1-20240808.144430/neoform-1.21.1-20240808.144430.zip"
        )
        .exists(),
        "neoform zip was not promoted"
    );
    assert!(
        !libs.join("net/neoforged/neoform/1.21.1-20240808.144430@zip/neoform-1.21.1-20240808.144430@zip.jar")
            .exists(),
        "neoform zip was downloaded to the wrong (derived) path"
    );
    let maven_files = profile["mavenFiles"]
        .as_array()
        .expect("persisted profile has no mavenFiles");
    assert!(
        maven_files.iter().any(|f| f["downloads"]["artifact"]["path"].as_str()
            == Some("net/neoforged/neoform/1.21.1-20240808.144430/neoform-1.21.1-20240808.144430.zip")),
        "persisted profile does not record neoform in mavenFiles"
    );
    let conn = launcher_storage::open(&manager.config().database_path()).unwrap();
    let files = launcher_storage::installed_files::list_for_instance(&conn, &instance.id).unwrap();
    assert!(files.iter().any(|f| f.kind == "loader_maven_file"));
    assert!(files.iter().any(|f| f.kind == "loader_minecraft_client"));

    // Launch uses the merged profile: ForgeWrapper as the main
    // class and the NeoForge libraries on the classpath.
    let job = manager.launch_instance(instance.id).await.unwrap();
    let job = wait_for_job(&manager, job.id).await;
    assert_eq!(job.state, JobState::Completed, "job error: {:?}", job.error);
    let logs = manager.game_logs(instance.id).await;
    let stdout = logs
        .iter()
        .find(|l| l.line.contains("fake-game stdout:"))
        .map(|l| l.line.clone())
        .expect("no stdout line in game logs");
    assert!(
        stdout.contains("io.github.zekerzhayard.forgewrapper.installer.Main"),
        "merged main class missing from launch: {stdout}"
    );
    assert!(
        stdout.contains("asm-9.7.jar"),
        "neoforge library missing from classpath: {stdout}"
    );
}

/// Write a Forge loader profile on disk (as a manual install
/// or a leftover profile would leave it), then verify it: the
/// profile from the real fixture (hashes rewritten to match the
/// fake library bytes) plus the fake library files on disk.
fn write_manual_forge_install(root: &Path, instance: &launcher_core::Instance) {
    let data_root = data_root_of(instance);
    let meta = data_root.join("meta").join("versions");
    let libs = data_root.join("libraries");
    let profile_id = "1.20.1-forge-47.2.0";
    let version_dir = meta.join(profile_id);
    std::fs::create_dir_all(&version_dir).unwrap();
    let mut profile: Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/loaders/forge-version-1.20.1-47.2.0.json"
    ))
    .unwrap();
    for library in profile["libraries"].as_array_mut().unwrap() {
        let name = library["name"].as_str().unwrap().to_string();
        let Some(artifact) = library
            .get_mut("downloads")
            .and_then(|d| d.get_mut("artifact"))
        else {
            continue;
        };
        let path = artifact["path"].as_str().unwrap().to_string();
        let bytes = format!("fake-jar-bytes-{name}").into_bytes();
        let dest = libs.join(&path);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&dest, &bytes).unwrap();
        artifact["sha1"] = Value::String(sha1_hex(&bytes));
        artifact["size"] = Value::Number(bytes.len().into());
    }
    std::fs::write(
        version_dir.join(format!("{profile_id}.json")),
        serde_json::to_string_pretty(&profile).unwrap(),
    )
    .unwrap();
    let _ = root;
}

#[tokio::test]
async fn verify_forge_install_after_manual_install() {
    let server = FixtureServer::start().await;
    build_vanilla_fixtures(&server);
    serve_forge(&server);
    let (root, manager) = setup("forge-verify", &server).await;

    let instance = manager
        .create_instance(CreateInstanceInput {
            name: "Forge Test".to_string(),
            game_version: "1.20.1".to_string(),
            loader: Some(launcher_core::Loader {
                kind: LoaderType::Forge,
                version: "47.2.0".to_string(),
            }),
            memory_min_mb: None,
            memory_max_mb: None,
            resolution: None,
            java_executable: None,
        })
        .await
        .unwrap();
    // The Vanilla fixture only knows 1.21.1; install the game
    // tree by hand for 1.20.1 (same shape, version JSON from the
    // test fixtures) so `verify` has a Vanilla base to check
    // against. The version JSON is only read for its Java
    // requirement here.
    let mut installed = instance.clone();
    installed.install_status = InstallStatus::Installed;
    installed.touch();
    let data_root = data_root_of(&installed);
    let meta = data_root.join("meta").join("versions");
    let libs = data_root.join("libraries");
    let version_dir = meta.join("1.20.1");
    std::fs::create_dir_all(&version_dir).unwrap();
    let vanilla: Value = json!({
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
    std::fs::write(
        version_dir.join("1.20.1.json"),
        serde_json::to_string(&vanilla).unwrap(),
    )
    .unwrap();
    let config_path = Path::new(&installed.game_directory).join("instance.json");
    std::fs::write(
        &config_path,
        serde_json::to_string_pretty(&installed).unwrap(),
    )
    .unwrap();
    let conn = launcher_storage::open(&manager.config().database_path()).unwrap();
    launcher_storage::instances::update(&conn, &installed).unwrap();

    // Before the manual install, verification fails honestly.
    let err = manager
        .verify_loader_install(instance.id)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("no loader profile"),
        "unexpected error: {err}"
    );

    // A Forge profile on disk (simulated here) is verified.
    write_manual_forge_install(&root, &installed);
    let verified = manager.verify_loader_install(instance.id).await.unwrap();
    assert_eq!(verified.loader_install_status, InstallStatus::Installed);

    // A missing library is caught.
    let missing_lib = libs.join("cpw/mods/securejarhandler/2.1.10/securejarhandler-2.1.10.jar");
    std::fs::remove_file(&missing_lib).unwrap();
    let mut broken = manager.get_instance(instance.id).unwrap();
    broken.loader_install_status = InstallStatus::NotInstalled;
    broken.touch();
    let conn = launcher_storage::open(&manager.config().database_path()).unwrap();
    launcher_storage::instances::update(&conn, &broken).unwrap();
    std::fs::write(&config_path, serde_json::to_string_pretty(&broken).unwrap()).unwrap();
    let err = manager
        .verify_loader_install(instance.id)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("missing"),
        "unexpected error: {err}"
    );
}

#[tokio::test]
async fn verify_forge_install_missing_installer_jar_fails() {
    let server = FixtureServer::start().await;
    build_vanilla_fixtures(&server);
    serve_1201_manifest(&server);
    serve_forge_index(&server);
    serve_meta_profile(
        &server,
        "/net.minecraftforge/47.2.0.json",
        include_str!("../../../tests/fixtures/loaders/forge-meta-47.2.0.json"),
        |_| {},
    );
    let (root, manager) = setup("forge-verify-no-installer", &server).await;

    let instance = manager
        .create_instance(CreateInstanceInput {
            name: "Forge Test".to_string(),
            game_version: "1.20.1".to_string(),
            loader: Some(launcher_core::Loader {
                kind: LoaderType::Forge,
                version: "47.2.0".to_string(),
            }),
            memory_min_mb: None,
            memory_max_mb: None,
            resolution: None,
            java_executable: None,
        })
        .await
        .unwrap();
    mark_vanilla_installed(&manager, &instance, 21).await;
    let job = manager
        .install_loader(instance.id, LoaderType::Forge, "47.2.0".to_string())
        .await
        .unwrap();
    let job = wait_for_job(&manager, job.id).await;
    assert_eq!(job.state, JobState::Completed);

    // The fixture server serves over plain HTTP, but
    // `validate_installed_profile` re-parses the persisted
    // profile and requires HTTPS library URLs (real Meta URLs
    // are HTTPS). Rewrite the recorded URLs to a dummy HTTPS
    // origin so verification reaches the wrapper check — the
    // thing under test here is the missing installer jar, not
    // the URL scheme.
    let data_root = data_root_of(&instance);
    let meta = data_root.join("meta").join("versions");
    let libs = data_root.join("libraries");
    let profile_path = meta
        .join("1.20.1-forge-47.2.0")
        .join("1.20.1-forge-47.2.0.json");
    let mut profile: Value =
        serde_json::from_str(&std::fs::read_to_string(&profile_path).unwrap()).unwrap();
    fn rewrite_urls(value: &mut Value) {
        match value {
            Value::Object(map) => {
                for (key, v) in map.iter_mut() {
                    if key == "url" {
                        if let Value::String(url) = v {
                            if let Some(rest) = url.strip_prefix("http://127.0.0.1:") {
                                if let Some((_port, path)) = rest.split_once('/') {
                                    *url = format!("https://example.invalid/{path}");
                                }
                            }
                        }
                    } else {
                        rewrite_urls(v);
                    }
                }
            }
            Value::Array(items) => {
                for item in items {
                    rewrite_urls(item);
                }
            }
            _ => {}
        }
    }
    rewrite_urls(&mut profile);
    std::fs::write(
        &profile_path,
        serde_json::to_string_pretty(&profile).unwrap(),
    )
    .unwrap();

    // The old, broken shape: a ForgeWrapper profile on disk
    // with no installer jar — the install that used to "pass"
    // and only crash at launch. Verification must catch it.
    std::fs::remove_file(
        libs.join("net/minecraftforge/forge/1.20.1-47.2.0/forge-1.20.1-47.2.0-installer.jar"),
    )
    .unwrap();
    let mut broken = manager.get_instance(instance.id).unwrap();
    broken.loader_install_status = InstallStatus::NotInstalled;
    broken.touch();
    let conn = launcher_storage::open(&manager.config().database_path()).unwrap();
    launcher_storage::instances::update(&conn, &broken).unwrap();
    let config_path = Path::new(&instance.game_directory).join("instance.json");
    std::fs::write(&config_path, serde_json::to_string_pretty(&broken).unwrap()).unwrap();
    let err = manager
        .verify_loader_install(instance.id)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("installer"),
        "unexpected error: {err}"
    );
    let _ = root;
}

#[tokio::test]
async fn verify_neoforge_install_missing_neoform_fails() {
    let server = FixtureServer::start().await;
    build_vanilla_fixtures(&server);
    serve_neoforge(&server);
    let (root, manager) = setup("neoforge-verify-no-neoform", &server).await;

    let instance = manager
        .create_instance(CreateInstanceInput {
            name: "NeoForge Test".to_string(),
            game_version: "1.21.1".to_string(),
            loader: Some(launcher_core::Loader {
                kind: LoaderType::NeoForge,
                version: "21.1.133".to_string(),
            }),
            memory_min_mb: None,
            memory_max_mb: None,
            resolution: None,
            java_executable: None,
        })
        .await
        .unwrap();
    install_vanilla(&manager, instance.id).await;
    let job = manager
        .install_loader(instance.id, LoaderType::NeoForge, "21.1.133".to_string())
        .await
        .unwrap();
    let job = wait_for_job(&manager, job.id).await;
    assert_eq!(job.state, JobState::Completed, "job error: {:?}", job.error);

    // The fixture server serves over plain HTTP, but
    // `validate_installed_profile` re-parses the persisted
    // profile and requires HTTPS library URLs (real Meta URLs
    // are HTTPS). Rewrite the recorded URLs to a dummy HTTPS
    // origin so verification reaches the wrapper check — the
    // thing under test here is the missing neoform zip, not the
    // URL scheme. The rewrite is recursive, so it covers the
    // `mavenFiles` entries too.
    let data_root = data_root_of(&instance);
    let meta = data_root.join("meta").join("versions");
    let libs = data_root.join("libraries");
    let profile_path = meta
        .join("neoforge-21.1.133")
        .join("neoforge-21.1.133.json");
    let mut profile: Value =
        serde_json::from_str(&std::fs::read_to_string(&profile_path).unwrap()).unwrap();
    fn rewrite_urls(value: &mut Value) {
        match value {
            Value::Object(map) => {
                for (key, v) in map.iter_mut() {
                    if key == "url" {
                        if let Value::String(url) = v {
                            if let Some(rest) = url.strip_prefix("http://127.0.0.1:") {
                                if let Some((_port, path)) = rest.split_once('/') {
                                    *url = format!("https://example.invalid/{path}");
                                }
                            }
                        }
                    } else {
                        rewrite_urls(v);
                    }
                }
            }
            Value::Array(items) => {
                for item in items {
                    rewrite_urls(item);
                }
            }
            _ => {}
        }
    }
    rewrite_urls(&mut profile);
    std::fs::write(
        &profile_path,
        serde_json::to_string_pretty(&profile).unwrap(),
    )
    .unwrap();

    // The live report's shape: installer jar and client jar
    // present, but the `@zip` processor input (neoform) missing
    // — the install that used to "pass" and only crash at launch
    // with "Input does not exist". Verification must catch it.
    std::fs::remove_file(
        libs.join(
            "net/neoforged/neoform/1.21.1-20240808.144430/neoform-1.21.1-20240808.144430.zip",
        ),
    )
    .unwrap();
    let mut broken = manager.get_instance(instance.id).unwrap();
    broken.loader_install_status = InstallStatus::NotInstalled;
    broken.touch();
    let conn = launcher_storage::open(&manager.config().database_path()).unwrap();
    launcher_storage::instances::update(&conn, &broken).unwrap();
    let config_path = Path::new(&instance.game_directory).join("instance.json");
    std::fs::write(&config_path, serde_json::to_string_pretty(&broken).unwrap()).unwrap();
    let err = manager
        .verify_loader_install(instance.id)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("neoform"),
        "unexpected error: {err}"
    );
    let _ = root;
}

#[tokio::test]
async fn remove_loader_and_launch_guards() {
    let server = FixtureServer::start().await;
    build_vanilla_fixtures(&server);
    serve_fabric(&server);
    let (root, manager) = setup("remove", &server).await;

    let instance = create_instance(
        &manager,
        "Fabric Test",
        Some(launcher_core::Loader {
            kind: LoaderType::Fabric,
            version: "0.16.9".to_string(),
        }),
    )
    .await;
    install_vanilla(&manager, instance.id).await;

    // Launch is refused while the loader is only selected.
    let err = manager.launch_instance(instance.id).await.unwrap_err();
    assert!(
        err.to_string().contains("install the loader"),
        "unexpected error: {err}"
    );

    let job = manager
        .install_loader(instance.id, LoaderType::Fabric, "0.16.9".to_string())
        .await
        .unwrap();
    let job = wait_for_job(&manager, job.id).await;
    assert_eq!(job.state, JobState::Completed, "job error: {:?}", job.error);

    // A second install of the same loader is refused.
    let err = manager
        .install_loader(instance.id, LoaderType::Fabric, "0.16.9".to_string())
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("already installed"),
        "unexpected error: {err}"
    );

    // Removal drops the loader and its profile; Vanilla stays.
    let removed = manager.remove_loader(instance.id).await.unwrap();
    assert!(removed.loader.is_none());
    assert_eq!(removed.loader_install_status, InstallStatus::NotInstalled);
    assert_eq!(removed.install_status, InstallStatus::Installed);
    assert!(
        !root
            .join("meta/versions/fabric-loader-0.16.9-1.21.1")
            .exists()
    );
    let conn = launcher_storage::open(&manager.config().database_path()).unwrap();
    let files = launcher_storage::installed_files::list_for_instance(&conn, &instance.id).unwrap();
    assert!(!files.iter().any(|f| f.kind.starts_with("loader_")));
    assert!(files.iter().any(|f| f.kind == "client_jar"));

    // After removal the instance launches as Vanilla again.
    let job = manager.launch_instance(instance.id).await.unwrap();
    let job = wait_for_job(&manager, job.id).await;
    assert_eq!(job.state, JobState::Completed, "job error: {:?}", job.error);
    let logs = manager.game_logs(instance.id).await;
    let stdout = logs
        .iter()
        .find(|l| l.line.contains("fake-game stdout:"))
        .map(|l| l.line.clone())
        .expect("no stdout line in game logs");
    assert!(stdout.contains("net.minecraft.client.main.Main"));
}
