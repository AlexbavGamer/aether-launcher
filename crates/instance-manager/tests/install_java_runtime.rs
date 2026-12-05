//! Java runtime download through `InstanceManager`, against a
//! local fixture server (same pattern as `install_vanilla.rs`):
//! `install_java_runtime` installs a fake runtime, `list_java_runtimes`
//! finds it, and `java_installations()` — the selection path the
//! launcher uses — includes the managed runtime with the right
//! major version. A second test installs the runtime an instance's
//! version JSON asks for (`javaVersion.component`).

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

fn fake_java_script() -> Vec<u8> {
    b"#!/bin/sh\n\
      if [ \"$1\" = \"-XshowSettings:properties\" ]; then\n\
      echo \"os.arch = amd64\" >&2\n\
      fi\n\
      echo \"openjdk version \\\"17.0.2\\\"\" >&2\n\
      echo \"OpenJDK Runtime Environment Temurin-17.0.2+8\" >&2\n\
      exit 0\n"
        .to_vec()
}

/// Serve index + manifest + payloads for one fake gamma runtime.
fn build_runtime_fixtures(server: &FixtureServer) {
    let java_bytes = fake_java_script();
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
                "url": format!("{base}/bin-java")}}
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
                "url": format!("{base}/bin-tool")}}
        }),
    );
    let manifest = json!({ "files": files });
    let manifest_bytes = serde_json::to_vec(&manifest).unwrap();
    let platform_key = if cfg!(target_os = "windows") {
        "windows-x64"
    } else {
        "linux"
    };
    let index = json!({
        platform_key: {
            "java-runtime-gamma": [{
                "availability": {"group": 1, "progress": 100},
                "manifest": {
                    "sha1": sha1_hex(&manifest_bytes), "size": manifest_bytes.len(),
                    "url": format!("{base}/gamma-manifest.json")},
                "version": {"name": "17.0.2-test", "released": "2024-01-01T00:00:00+00:00"}
            }]
        }
    });
    server.serve("/index.json", serde_json::to_vec(&index).unwrap());
    server.serve("/gamma-manifest.json", manifest_bytes);
    server.serve("/bin-java", java_bytes);
    server.serve("/bin-tool", tool_xz);
}

async fn setup(name: &str, server: &FixtureServer) -> (std::path::PathBuf, InstanceManager) {
    let root = std::env::temp_dir().join(format!("aether-install-java-it-{name}"));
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

    // Listed, and visible to Java selection as a managed runtime.
    assert_eq!(manager.list_java_runtimes().len(), 1);
    let installations = manager.java_installations();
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
    // the launcher reads (only the fields it parses matter here).
    let version_dir = std::path::PathBuf::from(&instance.game_directory)
        .join(".minecraft")
        .join("versions")
        .join("1.21.1");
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
