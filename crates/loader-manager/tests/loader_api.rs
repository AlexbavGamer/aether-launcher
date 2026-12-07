//! Loader adapters against a local fixture server — no real
//! Fabric/Quilt/Forge/NeoForge service is ever contacted. Covers
//! version listing for all four loaders, profile fetching for
//! Fabric/Quilt, the Forge/NeoForge Prism Meta path, the `.sha1`
//! sidecar lookup and the disk cache.

use std::collections::HashMap;
use std::sync::Arc;

use loader_manager::{LoaderEndpoints, LoaderManager, LoaderVersion, error::LoaderError};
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

fn manager_for(server: &FixtureServer, name: &str) -> LoaderManager {
    let dir = std::env::temp_dir().join(format!("stratus-loader-it-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    let base = server.base_url.clone();
    LoaderManager::with_options(
        dir,
        LoaderEndpoints {
            fabric_meta: base.clone(),
            quilt_meta: base.clone(),
            prism_meta: base,
        },
        true,
    )
}

fn versions(list: &[LoaderVersion]) -> Vec<&str> {
    list.iter().map(|v| v.version.as_str()).collect()
}

#[tokio::test]
async fn fabric_list_and_profile_from_fixtures() {
    let server = FixtureServer::start().await;
    server.serve(
        "/v2/versions/loader/1.21.1",
        include_bytes!("../../../tests/fixtures/loaders/fabric-list-1.21.1.json").to_vec(),
    );
    // The fixture profile points at the real maven; rewrite its
    // library URLs to the fixture server so no real download
    // happens in this test.
    let profile = include_str!("../../../tests/fixtures/loaders/fabric-profile-1.21.1-0.16.9.json")
        .replace(
            "https://maven.fabricmc.net/",
            &format!("{}/", server.base_url),
        );
    server.serve(
        "/v2/versions/loader/1.21.1/0.16.9/profile/json",
        profile.into_bytes(),
    );
    let manager = manager_for(&server, "fabric");

    let list = manager
        .list_versions(launcher_core::LoaderType::Fabric, "1.21.1")
        .await
        .unwrap();
    assert_eq!(versions(&list), vec!["0.20.1", "0.20.0", "0.19.5"]);
    assert!(list[0].stable);
    assert_eq!(list[0].min_java_version, Some(8));

    // Second call hits the disk cache (the server is still up,
    // but the cache path is exercised by the fresh-cache check).
    let cached = manager
        .list_versions(launcher_core::LoaderType::Fabric, "1.21.1")
        .await
        .unwrap();
    assert_eq!(cached, list);

    let profile = manager
        .fetch_profile(launcher_core::LoaderType::Fabric, "1.21.1", "0.16.9")
        .await
        .unwrap();
    assert_eq!(profile.id, "fabric-loader-0.16.9-1.21.1");
    assert_eq!(profile.inherits_from, "1.21.1");
    assert_eq!(profile.libraries.len(), 8);

    // Unknown game version: the fixture server 404s, which the
    // adapter maps to an empty list (not a network error).
    let empty = manager
        .list_versions(launcher_core::LoaderType::Fabric, "9.99.9")
        .await
        .unwrap();
    assert!(empty.is_empty());

    // Unknown loader version: 404 becomes NotFound.
    let err = manager
        .fetch_profile(launcher_core::LoaderType::Fabric, "1.21.1", "9.9.9")
        .await
        .unwrap_err();
    assert!(matches!(err, LoaderError::NotFound(_)));
    let _ = std::fs::remove_dir_all(manager.cache_dir());
}

#[tokio::test]
async fn quilt_list_and_profile_from_fixtures() {
    let server = FixtureServer::start().await;
    server.serve(
        "/v3/versions/loader/1.21.1",
        include_bytes!("../../../tests/fixtures/loaders/quilt-list-1.21.1.json").to_vec(),
    );
    let profile = include_str!("../../../tests/fixtures/loaders/quilt-profile-1.21.1-0.27.1.json")
        .replace(
            "https://maven.fabricmc.net/",
            &format!("{}/", server.base_url),
        )
        .replace(
            "https://maven.quiltmc.org/repository/release/",
            &format!("{}/", server.base_url),
        );
    server.serve(
        "/v3/versions/loader/1.21.1/0.27.1/profile/json",
        profile.into_bytes(),
    );
    // A .sha1 sidecar for one library (the installer uses it when
    // the profile carries no hash).
    server.serve(
        "/org/quiltmc/quilt-loader/0.27.1/quilt-loader-0.27.1.jar.sha1",
        b"0123456789abcdef0123456789abcdef01234567".to_vec(),
    );
    let manager = manager_for(&server, "quilt");

    let list = manager
        .list_versions(launcher_core::LoaderType::Quilt, "1.21.1")
        .await
        .unwrap();
    assert_eq!(
        versions(&list),
        vec!["0.20.0-beta.9", "0.20.0-beta.7", "0.20.0-beta.8"]
    );
    assert!(!list[0].stable);
    assert_eq!(list[0].min_java_version, None);

    let profile = manager
        .fetch_profile(launcher_core::LoaderType::Quilt, "1.21.1", "0.27.1")
        .await
        .unwrap();
    assert_eq!(profile.id, "quilt-loader-0.27.1-1.21.1");
    assert_eq!(profile.libraries.len(), 11);

    let sha1 = manager
        .fetch_library_sha1(&format!(
            "{}/org/quiltmc/quilt-loader/0.27.1/quilt-loader-0.27.1.jar",
            server.base_url
        ))
        .await;
    assert_eq!(
        sha1.as_deref(),
        Some("0123456789abcdef0123456789abcdef01234567")
    );
    // Missing sidecar: None, not an error.
    let missing = manager
        .fetch_library_sha1(&format!(
            "{}/org/quiltmc/nope/1/nope-1.jar",
            server.base_url
        ))
        .await;
    assert_eq!(missing, None);
    let _ = std::fs::remove_dir_all(manager.cache_dir());
}

#[tokio::test]
async fn forge_list_and_profile_from_prism_meta() {
    let server = FixtureServer::start().await;
    server.serve(
        "/net.minecraftforge/index.json",
        include_bytes!("../../../tests/fixtures/loaders/forge-meta-index.json").to_vec(),
    );
    server.serve(
        "/net.minecraftforge/47.2.0.json",
        include_bytes!("../../../tests/fixtures/loaders/forge-meta-47.2.0.json").to_vec(),
    );
    let manager = manager_for(&server, "forge");

    let list = manager
        .list_versions(launcher_core::LoaderType::Forge, "1.20.1")
        .await
        .unwrap();
    // Newest first.
    assert_eq!(versions(&list), vec!["47.4.28", "47.3.0", "47.2.0"]);
    // 47.4.28 is the 1.20.1 recommended build in the fixture.
    assert!(list[0].recommended);
    assert!(!list[2].recommended);

    let list_1211 = manager
        .list_versions(launcher_core::LoaderType::Forge, "1.21.1")
        .await
        .unwrap();
    assert_eq!(versions(&list_1211), vec!["52.1.21", "52.1.20"]);

    // No Forge for this game version in the index.
    let empty = manager
        .list_versions(launcher_core::LoaderType::Forge, "1.19.4")
        .await
        .unwrap();
    assert!(empty.is_empty());

    // The Meta version JSON normalizes to a launchable profile:
    // ForgeWrapper main class, 30 SHA-1-verified libraries, no
    // installer involved.
    let profile = manager
        .fetch_profile(launcher_core::LoaderType::Forge, "1.20.1", "47.2.0")
        .await
        .unwrap();
    assert_eq!(profile.id, "1.20.1-forge-47.2.0");
    assert_eq!(profile.inherits_from, "1.20.1");
    assert_eq!(
        profile.main_class,
        "io.github.zekerzhayard.forgewrapper.installer.Main"
    );
    assert_eq!(profile.libraries.len(), 30);

    // Unknown loader version: 404 becomes NotFound.
    let err = manager
        .fetch_profile(launcher_core::LoaderType::Forge, "1.20.1", "9.9.9")
        .await
        .unwrap_err();
    assert!(matches!(err, LoaderError::NotFound(_)));

    // Classic Forge (pre-1.13) installs from the Meta too:
    // LaunchWrapper main class, the tweak class list, 19
    // libraries with full downloads, no `mavenFiles`.
    server.serve(
        "/net.minecraftforge/14.23.5.2860.json",
        include_bytes!("../../../tests/fixtures/loaders/forge-meta-14.23.5.2860.json").to_vec(),
    );
    let legacy = manager
        .fetch_profile(launcher_core::LoaderType::Forge, "1.12.2", "14.23.5.2860")
        .await
        .unwrap();
    assert_eq!(legacy.id, "1.12.2-forge-14.23.5.2860");
    assert_eq!(legacy.inherits_from, "1.12.2");
    assert_eq!(legacy.main_class, "net.minecraft.launchwrapper.Launch");
    assert_eq!(
        legacy.tweakers,
        vec!["net.minecraftforge.fml.common.launcher.FMLTweaker"]
    );
    assert_eq!(legacy.libraries.len(), 19);
    assert!(legacy.maven_files.is_empty());
    assert!(legacy.arguments.game.is_empty());

    // Older than 1.7: the Meta install is still not supported —
    // an honest Unsupported error, not a silent fallback.
    let err = manager
        .fetch_profile(launcher_core::LoaderType::Forge, "1.6.4", "9.11.1.1345")
        .await
        .unwrap_err();
    assert!(matches!(err, LoaderError::Unsupported(_)));
    let _ = std::fs::remove_dir_all(manager.cache_dir());
}

#[tokio::test]
async fn neoforge_list_and_profile_from_prism_meta() {
    let server = FixtureServer::start().await;
    server.serve(
        "/net.neoforged/index.json",
        include_bytes!("../../../tests/fixtures/loaders/neoforge-meta-index.json").to_vec(),
    );
    server.serve(
        "/net.neoforged/21.1.133.json",
        include_bytes!("../../../tests/fixtures/loaders/neoforge-meta-21.1.133.json").to_vec(),
    );
    let manager = manager_for(&server, "neoforge");

    let list = manager
        .list_versions(launcher_core::LoaderType::NeoForge, "1.21.1")
        .await
        .unwrap();
    assert_eq!(versions(&list), vec!["21.1.133", "21.1.130", "21.1.128"]);
    assert!(list.iter().all(|v| v.stable));

    // 26.3 only matches the beta in the fixture.
    let list_263 = manager
        .list_versions(launcher_core::LoaderType::NeoForge, "26.3")
        .await
        .unwrap();
    assert_eq!(versions(&list_263), vec!["26.3.0.75-beta"]);
    assert!(!list_263[0].stable);

    // No NeoForge for this game version.
    let empty = manager
        .list_versions(launcher_core::LoaderType::NeoForge, "1.19.4")
        .await
        .unwrap();
    assert!(empty.is_empty());

    let profile = manager
        .fetch_profile(launcher_core::LoaderType::NeoForge, "1.21.1", "21.1.133")
        .await
        .unwrap();
    assert_eq!(profile.id, "neoforge-21.1.133");
    assert_eq!(profile.inherits_from, "1.21.1");
    assert_eq!(
        profile.main_class,
        "io.github.zekerzhayard.forgewrapper.installer.Main"
    );
    assert_eq!(profile.libraries.len(), 45);
    let _ = std::fs::remove_dir_all(manager.cache_dir());
}

/// The Meta is unreachable: listing and profile fetch fail
/// honestly with a Network error — no installer fallback, no
/// invented data.
#[tokio::test]
async fn prism_meta_unreachable_fails_honestly() {
    // A port with nothing listening on it.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let base = format!("http://127.0.0.1:{port}");
    let dir = std::env::temp_dir().join("stratus-loader-it-meta-down");
    let _ = std::fs::remove_dir_all(&dir);
    let manager = LoaderManager::with_options(
        dir.clone(),
        LoaderEndpoints {
            fabric_meta: base.clone(),
            quilt_meta: base.clone(),
            prism_meta: base,
        },
        true,
    );

    let err = manager
        .list_versions(launcher_core::LoaderType::Forge, "1.20.1")
        .await
        .unwrap_err();
    assert!(matches!(err, LoaderError::Network { .. }), "{err}");

    let err = manager
        .fetch_profile(launcher_core::LoaderType::Forge, "1.20.1", "47.2.0")
        .await
        .unwrap_err();
    assert!(matches!(err, LoaderError::Network { .. }), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Live check against the real loader APIs. Ignored by default:
/// it needs network and the upstreams to be up.
/// `cargo test -p loader-manager --test loader_api -- --ignored live_loader_apis`
#[tokio::test]
#[ignore]
async fn live_loader_apis() {
    let dir = std::env::temp_dir().join("stratus-loader-it-live");
    let _ = std::fs::remove_dir_all(&dir);
    let manager = LoaderManager::new(dir.clone());
    let fabric = manager
        .list_versions(launcher_core::LoaderType::Fabric, "1.21.1")
        .await
        .unwrap();
    assert!(!fabric.is_empty());
    assert!(fabric.iter().any(|v| v.stable));
    let profile = manager
        .fetch_profile(
            launcher_core::LoaderType::Fabric,
            "1.21.1",
            &fabric[0].version,
        )
        .await
        .unwrap();
    assert_eq!(profile.inherits_from, "1.21.1");
    assert!(!profile.libraries.is_empty());

    let quilt = manager
        .list_versions(launcher_core::LoaderType::Quilt, "1.21.1")
        .await
        .unwrap();
    assert!(!quilt.is_empty());

    let forge = manager
        .list_versions(launcher_core::LoaderType::Forge, "1.20.1")
        .await
        .unwrap();
    assert!(!forge.is_empty());
    assert!(forge.iter().any(|v| v.recommended));

    let neoforge = manager
        .list_versions(launcher_core::LoaderType::NeoForge, "1.21.1")
        .await
        .unwrap();
    assert!(!neoforge.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}
