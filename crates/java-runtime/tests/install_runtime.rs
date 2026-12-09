//! End-to-end runtime install against a local fixture server:
//! index + release manifest + file payloads, all served locally —
//! no Mojang, no real runtime download. Covers the happy path
//! (raw file, lzma-only file, symlink, executable bit, marker,
//! second install reusing the installed runtime), a hash mismatch
//! (nothing promoted) and a manifest whose symlink escapes the
//! runtime directory (rejected before any download).

use std::collections::HashMap;
use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use java_runtime::{InstalledRuntime, JavaRuntimeManager};
use launcher_core::{Arch, Os, Platform};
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

/// A fake `java`: a shell script answering `-version` the way a
/// real JVM does, so `java-manager` can probe the installed
/// runtime in the instance-manager integration test.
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

/// Executable name inside `bin/` for this platform; the manager
/// only treats a runtime as installed when that file exists.
fn java_exe_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "java.exe"
    } else {
        "java"
    }
}

/// Serve index + manifest + payloads for one fake gamma runtime.
fn build_fixtures(server: &FixtureServer, manifest_override: Option<serde_json::Value>) {
    let java_bytes = fake_java_script();
    let tool_bytes = b"tool payload, tool payload".to_vec();
    let tool_xz = xz_compress(&tool_bytes);
    let data_bytes = b"runtime data file".to_vec();
    let base = &server.base_url;

    let java_name = format!("bin/{}", java_exe_name());
    let link_name = "bin/java-link";
    let manifest = manifest_override.unwrap_or_else(|| {
        json!({
            "files": {
                "bin": {"type": "directory"},
                java_name: {
                    "type": "file", "executable": true,
                    "downloads": {"raw": {
                        "sha1": sha1_hex(&java_bytes), "size": java_bytes.len(),
                        "url": format!("{base}/bin-java")}}
                },
                "bin/tool": {
                    "type": "file",
                    "downloads": {"lzma": {
                        "sha1": sha1_hex(&tool_xz), "size": tool_xz.len(),
                        "url": format!("{base}/bin-tool")}}
                },
                "lib/data.txt": {
                    "type": "file",
                    "downloads": {"raw": {
                        "sha1": sha1_hex(&data_bytes), "size": data_bytes.len(),
                        "url": format!("{base}/data")}}
                },
                link_name: {"type": "link", "target": java_exe_name()}
            }
        })
    });
    let manifest_bytes = serde_json::to_vec(&manifest).unwrap();

    let index = json!({
        "linux": {
            "java-runtime-gamma": [{
                "availability": {"group": 1, "progress": 100},
                "manifest": {
                    "sha1": sha1_hex(&manifest_bytes), "size": manifest_bytes.len(),
                    "url": format!("{base}/gamma-manifest.json")},
                "version": {"name": "17.0.2-test", "released": "2024-01-01T00:00:00+00:00"}
            }]
        }
    });
    let index_bytes = serde_json::to_vec(&index).unwrap();

    server.serve("/index.json", index_bytes);
    server.serve("/gamma-manifest.json", manifest_bytes);
    server.serve("/bin-java", java_bytes);
    server.serve("/bin-tool", tool_xz);
    server.serve("/data", data_bytes);
}

fn platform() -> Platform {
    Platform {
        os: Os::Linux,
        arch: Arch::X86_64,
    }
}

fn tmp_root(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("stratus-java-runtime-it-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn manager_for(root: &std::path::Path, server: &FixtureServer) -> JavaRuntimeManager {
    JavaRuntimeManager::with_index_url(
        root.to_path_buf(),
        format!("{}/index.json", server.base_url),
        true,
    )
}

#[tokio::test]
async fn install_runtime_happy_path() {
    let server = FixtureServer::start().await;
    build_fixtures(&server, None);
    let root = tmp_root("happy");
    let manager = manager_for(&root, &server);
    let cancel = AtomicBool::new(false);

    let installed: InstalledRuntime = manager
        .install_runtime("java-runtime-gamma", platform(), |_| {}, &cancel)
        .await
        .unwrap();
    assert_eq!(installed.component, "java-runtime-gamma");
    assert_eq!(installed.version, "17.0.2-test");
    assert_eq!(installed.version_major(), Some(17));
    assert_eq!(
        installed.path,
        root.join("java")
            .join("java-runtime-gamma")
            .join("17.0.2-test")
    );

    // Raw file: exact bytes, executable bit set.
    let java = installed.path.join("bin").join(java_exe_name());
    assert_eq!(std::fs::read(&java).unwrap(), fake_java_script());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_ne!(
            std::fs::metadata(&java).unwrap().permissions().mode() & 0o111,
            0
        );
    }
    // Lzma-only file: decompressed to the original payload.
    assert_eq!(
        std::fs::read(installed.path.join("bin").join("tool")).unwrap(),
        b"tool payload, tool payload"
    );
    assert_eq!(
        std::fs::read(installed.path.join("lib").join("data.txt")).unwrap(),
        b"runtime data file"
    );
    // Symlink inside the runtime, pointing at its sibling.
    let link = installed.path.join("bin").join("java-link");
    assert_eq!(
        std::fs::read_link(&link).unwrap(),
        std::path::PathBuf::from(java_exe_name())
    );
    // Marker + listing.
    assert!(manager.is_installed("java-runtime-gamma", "17.0.2-test"));
    assert_eq!(manager.list_runtimes().len(), 1);
    assert_eq!(
        manager.find_runtime("java-runtime-gamma").unwrap().version,
        "17.0.2-test"
    );
    assert_eq!(
        manager.find_runtime_for_major(17).unwrap().version,
        "17.0.2-test"
    );

    // Second install: already installed, no re-download needed
    // (the fixture server is left alone — the call succeeds off
    // the cached index and the valid marker).
    let again = manager
        .install_runtime("java-runtime-gamma", platform(), |_| {}, &cancel)
        .await
        .unwrap();
    assert_eq!(again, installed);
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn install_runtime_hash_mismatch_promotes_nothing() {
    let server = FixtureServer::start().await;
    let java_bytes = fake_java_script();
    let java_name = format!("bin/{}", java_exe_name());
    let bad_manifest = json!({
        "files": {
            java_name: {
                "type": "file", "executable": true,
                "downloads": {"raw": {
                    // Hash of other bytes: the served file fails.
                    "sha1": sha1_hex(b"different bytes"), "size": java_bytes.len(),
                    "url": format!("{}/bin-java", server.base_url)}}
            }
        }
    });
    build_fixtures(&server, Some(bad_manifest));
    let root = tmp_root("hash");
    let manager = manager_for(&root, &server);
    let cancel = AtomicBool::new(false);
    let err = manager
        .install_runtime("java-runtime-gamma", platform(), |_| {}, &cancel)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("hash mismatch"), "{err}");
    assert!(
        !root
            .join("java")
            .join("java-runtime-gamma")
            .join("17.0.2-test")
            .exists()
    );
    assert!(manager.list_runtimes().is_empty());
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn install_runtime_escaping_symlink_is_rejected() {
    let server = FixtureServer::start().await;
    let java_bytes = fake_java_script();
    let java_name = format!("bin/{}", java_exe_name());
    let evil_manifest = json!({
        "files": {
            java_name: {
                "type": "file",
                "downloads": {"raw": {
                    "sha1": sha1_hex(&java_bytes), "size": java_bytes.len(),
                    "url": format!("{}/bin-java", server.base_url)}}
            },
            "bin/evil": {"type": "link", "target": "../../evil"}
        }
    });
    build_fixtures(&server, Some(evil_manifest));
    let root = tmp_root("escape");
    let manager = manager_for(&root, &server);
    let cancel = AtomicBool::new(false);
    assert!(
        manager
            .install_runtime("java-runtime-gamma", platform(), |_| {}, &cancel)
            .await
            .is_err()
    );
    assert!(
        !root
            .join("java")
            .join("java-runtime-gamma")
            .join("17.0.2-test")
            .exists()
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// Live check against the real Mojang index. Ignored by default:
/// it needs network and Mojang to be up. No runtime is
/// downloaded, only the index is fetched.
#[tokio::test]
#[ignore]
async fn live_index_fetch() {
    let dir = tmp_root("live");
    let manager = JavaRuntimeManager::new(dir.clone());
    let index = manager.fetch_index().await.unwrap();
    let release = index
        .select_release(platform(), "java-runtime-gamma")
        .unwrap();
    assert!(!release.version.name.is_empty());
    assert!(!release.manifest.url.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}
