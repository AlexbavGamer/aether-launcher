//! Java runtime download through `InstanceManager`, against a
//! local fixture server (same pattern as `install_vanilla.rs`):
//! `install_java_runtime` installs a fake runtime, `list_java_runtimes`
//! finds it, and `managed_java_installations` — the selection path
//! the launcher uses (managed runtimes only, never the computer's
//! own Java) — includes it with the right major version. A second
//! test installs the runtime an instance's version JSON asks for
//! (`javaVersion.component`). A third test plays the instance with
//! no Java installed: the launch downloads the runtime and starts
//! the game with it.

use std::collections::HashMap;
use std::io::Write;
use std::sync::Arc;

use instance_manager::{CreateInstanceInput, InstanceManager, job_manager::NoopSink};
use java_manager::JavaSource;
use java_runtime::JavaRuntimeManager;
use launcher_config::AppConfig;
use liblzma::write::XzEncoder;
use serde_json::json;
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

fn xz_compress(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut encoder = XzEncoder::new(&mut out, 6);
        encoder.write_all(payload).unwrap();
        encoder.finish().unwrap();
    }
    out
}

fn fake_java_script(version: &str) -> Vec<u8> {
    // A game launch carries the game's main class among its
    // arguments; probes (`-version`) do not. The script logs only
    // game launches, next to itself, so a test can prove the game
    // actually ran with this Java.
    format!(
        "#!/bin/sh\n\
      if [ \"$1\" = \"-XshowSettings:properties\" ]; then\n\
      echo \"os.arch = amd64\" >&2\n\
      fi\n\
      echo \"openjdk version \\\"{version}\\\"\" >&2\n\
      echo \"OpenJDK Runtime Environment Temurin-{version}+8\" >&2\n\
      case \"$*\" in\n\
      *net.minecraft*) echo \"$@\" >> \"$(dirname \"$0\")/launched.log\" ;;\n\
      esac\n\
      exit 0\n"
    )
    .into_bytes()
}

/// Manifest + payloads for one fake runtime component, served
/// under the given paths; returns the index entry for it. The
/// fake `java` reports `java_version` (e.g. `"17.0.2"` or
/// `"1.8.0_422"`) so probing detects the right major.
fn runtime_index_entry(
    server: &FixtureServer,
    version_name: &str,
    java_version: &str,
    manifest_path: &str,
    bin_java_path: &str,
    bin_tool_path: &str,
) -> serde_json::Value {
    let java_bytes = fake_java_script(java_version);
    let tool_bytes = b"tool payload".to_vec();
    let tool_xz = xz_compress(&tool_bytes);
    let base = &server.base_url;
    // The executable entry must match what `java_executable_path`
    // looks for on this platform (`bin/java.exe` on Windows,
    // `bin/java` elsewhere). The Windows agent's fix (commit
    // 84011918) served `bin/java.exe` unconditionally, which broke
    // this test on Linux: the install "succeeded" but no
    // `bin/java` existed. The symlink entry only exists off
    // Windows (a `link` entry has nothing to link to on Windows).
    let java_entry = if cfg!(target_os = "windows") {
        "bin/java.exe"
    } else {
        "bin/java"
    };
    let mut files = serde_json::Map::new();
    files.insert("bin".to_string(), json!({"type": "directory"}));
    files.insert(
        java_entry.to_string(),
        json!({
            "type": "file", "executable": true,
            "downloads": {"raw": {
                "sha1": sha1_hex(&java_bytes), "size": java_bytes.len(),
                "url": format!("{base}{bin_java_path}")}}
        }),
    );
    if !cfg!(target_os = "windows") {
        files.insert(
            "bin/java-link".to_string(),
            json!({"type": "link", "target": "java"}),
        );
    }
    files.insert(
        "bin/tool".to_string(),
        json!({
            "type": "file",
            "downloads": {"lzma": {
                "sha1": sha1_hex(&tool_xz), "size": tool_xz.len(),
                "url": format!("{base}{bin_tool_path}")}}
        }),
    );
    // The real jre-legacy manifest lists one empty file,
    // `lib/security/trusted.libraries` (size 0, SHA-1 of zero
    // bytes). Every fixture runtime carries it so the install
    // path is proven to create a 0-byte file instead of
    // rejecting the manifest.
    files.insert("lib/security".to_string(), json!({"type": "directory"}));
    files.insert(
        "lib/security/trusted.libraries".to_string(),
        json!({
            "type": "file",
            "downloads": {"raw": {
                "sha1": java_runtime::index::EMPTY_CONTENT_SHA1, "size": 0,
                "url": format!("{base}/trusted-libraries")}}
        }),
    );
    let manifest = json!({ "files": files });
    let manifest_bytes = serde_json::to_vec(&manifest).unwrap();
    server.serve(manifest_path, manifest_bytes.clone());
    server.serve(bin_java_path, java_bytes);
    server.serve(bin_tool_path, tool_xz);
    server.serve("/trusted-libraries", Vec::new());
    json!({
        "availability": {"group": 1, "progress": 100},
        "manifest": {
            "sha1": sha1_hex(&manifest_bytes), "size": manifest_bytes.len(),
            "url": format!("{base}{manifest_path}")},
        "version": {"name": version_name, "released": "2024-01-01T00:00:00+00:00"}
    })
}

/// Serve index + manifest + payloads for the fake gamma (Java 17)
/// and jre-legacy (Java 8) runtimes.
fn build_runtime_fixtures(server: &FixtureServer) {
    let platform_key = if cfg!(target_os = "windows") {
        "windows-x64"
    } else {
        "linux"
    };
    let index = json!({
        platform_key: {
            "java-runtime-gamma": [runtime_index_entry(
                server, "17.0.2-test", "17.0.2",
                "/gamma-manifest.json", "/bin-java", "/bin-tool",
            )],
            "jre-legacy": [runtime_index_entry(
                server, "1.8.0_422-test", "1.8.0_422",
                "/legacy-manifest.json", "/legacy-bin-java", "/legacy-bin-tool",
            )],
        }
    });
    server.serve("/index.json", serde_json::to_vec(&index).unwrap());
}

async fn setup(name: &str, server: &FixtureServer) -> (std::path::PathBuf, InstanceManager) {
    let root = std::env::temp_dir().join(format!("stratus-install-java-it-{name}"));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let config = AppConfig {
        data_root: Some(root.clone()),
        ..AppConfig::default()
    };
    let jobs = instance_manager::JobManager::with_noop_sink(config.database_path()).unwrap();
    let runtime_manager = Arc::new(JavaRuntimeManager::with_index_url(
        root.clone(),
        format!("{}/index.json", server.base_url),
        true,
    ));
    let manager = InstanceManager::new(config, jobs, Arc::new(NoopSink))
        .with_java_runtime_manager(runtime_manager);
    (root, manager)
}

#[tokio::test]
async fn install_java_runtime_via_manager() {
    let server = FixtureServer::start().await;
    build_runtime_fixtures(&server);
    let (root, manager) = setup("manager", &server).await;
    assert!(manager.list_java_runtimes().is_empty());

    let installed = manager
        .install_java_runtime("java-runtime-gamma")
        .await
        .unwrap();
    assert_eq!(installed.component, "java-runtime-gamma");
    assert_eq!(installed.version, "17.0.2-test");
    assert!(installed.java_executable.is_file());
    // The fixture manifest carries the real jre-legacy empty
    // file (`lib/security/trusted.libraries`, size 0): the
    // install must create it on disk instead of rejecting the
    // manifest — this is what broke the Java 8 download on
    // Windows (build 481ad600).
    let empty = installed.path.join("lib/security/trusted.libraries");
    assert!(
        empty.is_file(),
        "empty runtime file missing: {}",
        empty.display()
    );
    assert_eq!(std::fs::metadata(&empty).unwrap().len(), 0);

    // Listed, and visible to the managed-only Java selection the
    // launcher uses (system Javas never enter this list).
    assert_eq!(manager.list_java_runtimes().len(), 1);
    let installations = java_manager::managed_java_installations(&root);
    let managed = installations
        .iter()
        .find(|i| i.source == JavaSource::Managed)
        .expect("managed runtime must be detected");
    assert_eq!(managed.version_major, 17);
    assert_eq!(managed.vendor, java_manager::JavaVendor::Temurin);
    assert_eq!(managed.executable, installed.java_executable);

    // The installed runtime is a valid selection for Java 17.
    let platform = launcher_core::Platform::current();
    assert!(
        java_manager::select_best_java(&installations, 17, platform)
            .map(|i| i.source == JavaSource::Managed)
            .unwrap_or(false)
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn install_java_runtime_for_instance() {
    let server = FixtureServer::start().await;
    build_runtime_fixtures(&server);
    let (root, manager) = setup("for-instance", &server).await;
    let instance = manager
        .create_instance(CreateInstanceInput {
            name: "Java Test".to_string(),
            game_version: "1.21.1".to_string(),
            loader: None,
            memory_min_mb: None,
            memory_max_mb: None,
            resolution: None,
            java_executable: None,
        })
        .await
        .unwrap();
    // Pretend Vanilla 1.21.1 is installed: write the version JSON
    // the launcher reads (only the fields it parses matter here)
    // at the shared `meta/` root.
    let version_dir = root.join("meta").join("versions").join("1.21.1");
    std::fs::create_dir_all(&version_dir).unwrap();
    let version_json = json!({
        "id": "1.21.1",
        "type": "release",
        "mainClass": "net.minecraft.client.main.Main",
        "javaVersion": {"component": "java-runtime-gamma", "majorVersion": 17},
        "downloads": {"client": {
            "sha1": sha1_hex(b"client"), "size": 6,
            "url": "https://example.com/client.jar"}},
        "libraries": [],
        "arguments": {"jvm": [], "game": []}
    });
    std::fs::write(
        version_dir.join("1.21.1.json"),
        serde_json::to_vec(&version_json).unwrap(),
    )
    .unwrap();

    let installed = manager
        .install_java_runtime_for_instance(instance.id)
        .await
        .unwrap();
    assert_eq!(installed.component, "java-runtime-gamma");
    assert_eq!(installed.version, "17.0.2-test");
    let _ = std::fs::remove_dir_all(&root);
}

/// Jogar with no Java installed: the launch downloads the Mojang
/// runtime the version asks for (inside the `Launch` job, with
/// progress) and starts the game with it — no Java from the
/// computer is involved at any point.
#[tokio::test]
#[cfg(unix)]
async fn launch_downloads_missing_java_runtime() {
    let server = FixtureServer::start().await;
    build_runtime_fixtures(&server);
    let (root, manager) = setup("launch-downloads-java", &server).await;
    let instance = manager
        .create_instance(CreateInstanceInput {
            name: "Launch Java Test".to_string(),
            game_version: "1.21.1".to_string(),
            loader: None,
            memory_min_mb: None,
            memory_max_mb: None,
            resolution: None,
            java_executable: None,
        })
        .await
        .unwrap();
    // Pretend Vanilla 1.21.1 is installed: write the version JSON
    // the launcher reads (only the fields it parses matter here)
    // at the shared `meta/` root, plus the client JAR.
    let version_dir = root.join("meta").join("versions").join("1.21.1");
    std::fs::create_dir_all(&version_dir).unwrap();
    let version_json = json!({
        "id": "1.21.1",
        "type": "release",
        "mainClass": "net.minecraft.client.main.Main",
        "javaVersion": {"component": "java-runtime-gamma", "majorVersion": 17},
        "downloads": {"client": {
            "sha1": sha1_hex(b"client"), "size": 6,
            "url": "https://example.com/client.jar"}},
        "libraries": [],
        "arguments": {"jvm": [], "game": []}
    });
    std::fs::write(
        version_dir.join("1.21.1.json"),
        serde_json::to_vec(&version_json).unwrap(),
    )
    .unwrap();
    std::fs::write(version_dir.join("1.21.1.jar"), b"fake client jar").unwrap();
    // Mark the instance installed in instance.json, then
    // reconcile so the SQLite index agrees with the file.
    let json_path = std::path::PathBuf::from(&instance.game_directory).join("instance.json");
    let mut disk: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&json_path).unwrap()).unwrap();
    disk["install_status"] = json!("installed");
    std::fs::write(&json_path, serde_json::to_string_pretty(&disk).unwrap()).unwrap();
    manager.reconcile_on_startup().unwrap();
    assert!(manager.list_java_runtimes().is_empty());

    let _job = manager
        .launch_instance_on_server(instance.id, None)
        .await
        .unwrap();
    // The fake Java exits at once; wait for the launch to settle.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let status = manager.launch_status(instance.id).await.unwrap();
        if !status.running && status.exit_code.is_some() {
            assert_eq!(status.exit_code, Some(0));
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "game did not exit in time"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    // The runtime was downloaded during the launch...
    let runtimes = manager.list_java_runtimes();
    assert_eq!(runtimes.len(), 1);
    assert_eq!(runtimes[0].component, "java-runtime-gamma");
    // ...and the game actually ran with it (the fake Java logs
    // invocations that carry the game's main class).
    let log = runtimes[0]
        .java_executable
        .parent()
        .unwrap()
        .join("launched.log");
    assert!(log.is_file(), "fake Java was never run with the game");
    let _ = std::fs::remove_dir_all(&root);
}

/// Regression for the 1.8.9 exit-code-1 reports: with Java 17
/// (and only 17) installed, Jogar on 1.8.9 launched the game on
/// Java 17 — which "satisfied" the 8 requirement — and LWJGL 2
/// died. Now Java 8 is exact: the launch must download jre-legacy
/// and run the game with it, never with the Java 17 that is
/// already there. The version JSON has no `javaVersion` (like the
/// real 1.8.9), so the required major is 8 by default.
#[tokio::test]
#[cfg(unix)]
async fn launch_189_downloads_java_8_not_java_17() {
    let server = FixtureServer::start().await;
    build_runtime_fixtures(&server);
    let (root, manager) = setup("launch-189-java8", &server).await;
    // The user's machine state: Java 17 already installed, no Java 8.
    let gamma = manager
        .install_java_runtime("java-runtime-gamma")
        .await
        .unwrap();
    assert_eq!(gamma.component, "java-runtime-gamma");
    let instance = manager
        .create_instance(CreateInstanceInput {
            name: "Launch 1.8.9 Test".to_string(),
            game_version: "1.8.9".to_string(),
            loader: None,
            memory_min_mb: None,
            memory_max_mb: None,
            resolution: None,
            java_executable: None,
        })
        .await
        .unwrap();
    // Pretend Vanilla 1.8.9 is installed, with no `javaVersion`
    // in the version JSON (the real 1.8.9 has none).
    let version_dir = root.join("meta").join("versions").join("1.8.9");
    std::fs::create_dir_all(&version_dir).unwrap();
    let version_json = json!({
        "id": "1.8.9",
        "type": "release",
        "mainClass": "net.minecraft.client.main.Main",
        "downloads": {"client": {
            "sha1": sha1_hex(b"client"), "size": 6,
            "url": "https://example.com/client.jar"}},
        "libraries": [],
        "arguments": {"jvm": [], "game": []}
    });
    std::fs::write(
        version_dir.join("1.8.9.json"),
        serde_json::to_vec(&version_json).unwrap(),
    )
    .unwrap();
    std::fs::write(version_dir.join("1.8.9.jar"), b"fake client jar").unwrap();
    let json_path = std::path::PathBuf::from(&instance.game_directory).join("instance.json");
    let mut disk: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&json_path).unwrap()).unwrap();
    disk["install_status"] = json!("installed");
    std::fs::write(&json_path, serde_json::to_string_pretty(&disk).unwrap()).unwrap();
    manager.reconcile_on_startup().unwrap();

    let _job = manager
        .launch_instance_on_server(instance.id, None)
        .await
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let status = manager.launch_status(instance.id).await.unwrap();
        if !status.running && status.exit_code.is_some() {
            assert_eq!(status.exit_code, Some(0));
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "game did not exit in time"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    // jre-legacy was downloaded during the launch, next to gamma.
    let runtimes = manager.list_java_runtimes();
    assert_eq!(runtimes.len(), 2);
    let legacy = runtimes
        .iter()
        .find(|r| r.component == "jre-legacy")
        .expect("jre-legacy must have been downloaded");
    assert_eq!(legacy.version, "1.8.0_422-test");
    // ...and the game ran with the Java 8 fake, not the Java 17 one.
    let legacy_log = legacy
        .java_executable
        .parent()
        .unwrap()
        .join("launched.log");
    assert!(legacy_log.is_file(), "game never ran on the Java 8 runtime");
    let gamma_log = gamma.java_executable.parent().unwrap().join("launched.log");
    assert!(
        !gamma_log.is_file(),
        "game ran on Java 17 instead of the downloaded Java 8"
    );
    let _ = std::fs::remove_dir_all(&root);
}
