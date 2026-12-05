//! Modrinth client against a local fixture server — no real
//! Modrinth service is ever contacted (except the ignored live
//! test). Covers search (empty query = most downloaded,
//! query + filters), project details and versions.

use std::collections::HashMap;
use std::sync::Arc;

use modpack_manager::{ModpackProvider, SearchFilters};
use provider_modrinth::ModrinthClient;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// Minimal HTTP server: `GET <path>` (query ignored) -> bytes
/// from the route map.
struct FixtureServer {
    base_url: String,
    routes: Arc<std::sync::Mutex<HashMap<String, Vec<u8>>>>,
    redirects: Arc<std::sync::Mutex<HashMap<String, String>>>,
}

impl FixtureServer {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let routes = Arc::new(std::sync::Mutex::new(HashMap::<String, Vec<u8>>::new()));
        let redirects = Arc::new(std::sync::Mutex::new(HashMap::<String, String>::new()));
        let r = routes.clone();
        let d = redirects.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let r = r.clone();
                let d = d.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 8192];
                    let Ok(n) = socket.read(&mut buf).await else {
                        return;
                    };
                    let request = String::from_utf8_lossy(&buf[..n]).to_string();
                    let target = request.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let path = target.split('?').next().unwrap_or("/").to_string();
                    let redirect = d.lock().unwrap().get(&path).cloned();
                    if let Some(location) = redirect {
                        let response = format!(
                            "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        );
                        let _ = socket.write_all(response.as_bytes()).await;
                        return;
                    }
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
            redirects,
        }
    }

    fn serve(&self, path: &str, body: &str) {
        self.routes
            .lock()
            .unwrap()
            .insert(path.to_string(), body.as_bytes().to_vec());
    }

    fn serve_redirect(&self, path: &str, location: &str) {
        self.redirects
            .lock()
            .unwrap()
            .insert(path.to_string(), location.to_string());
    }
}

const SEARCH_JSON: &str = r#"{
    "hits": [
        {"project_id": "abc123", "slug": "test-pack", "title": "Test Pack",
         "description": "A test pack", "icon_url": "https://cdn.modrinth.com/icon.png",
         "downloads": 123456, "project_type": "modpack",
         "versions": ["1.21.1"], "categories": ["fabric", "adventure"]},
        {"project_id": "zzz999", "slug": "other-pack", "title": "Other Pack",
         "description": "Another pack", "downloads": 999,
         "project_type": "modpack", "versions": ["1.20.1"], "categories": ["forge"]}
    ],
    "offset": 0, "limit": 20, "total_hits": 2
}"#;

const PROJECT_JSON: &str = r#"{
    "id": "abc123", "slug": "test-pack", "title": "Test Pack",
    "description": "A test pack", "icon_url": "https://cdn.modrinth.com/icon.png",
    "downloads": 123456, "game_versions": ["1.21.1"], "loaders": ["fabric"]
}"#;

const VERSIONS_JSON: &str = r#"[
    {"id": "v2", "project_id": "abc123", "name": "Test Pack 2.0",
     "version_number": "2.0.0", "game_versions": ["1.21.1"], "loaders": ["fabric"],
     "files": [{"hashes": {"sha1": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},
                "url": "https://cdn.modrinth.com/data/abc123/test-pack-2.0.0.mrpack",
                "filename": "test-pack-2.0.0.mrpack", "primary": true, "size": 4242}]},
    {"id": "v1", "project_id": "abc123", "name": "Test Pack 1.0",
     "version_number": "1.0.0", "game_versions": ["1.21.1"], "loaders": ["fabric"],
     "files": [{"hashes": {"sha1": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"},
                "url": "https://cdn.modrinth.com/data/abc123/test-pack-1.0.0.mrpack",
                "filename": "test-pack-1.0.0.mrpack", "primary": true, "size": 1111}]}
]"#;

#[tokio::test]
async fn search_project_and_versions_against_fixtures() {
    let server = FixtureServer::start().await;
    server.serve("/v2/search", SEARCH_JSON);
    server.serve("/v2/project/abc123", PROJECT_JSON);
    server.serve("/v2/project/abc123/version", VERSIONS_JSON);
    let client = ModrinthClient::with_options(server.base_url.clone(), true);
    assert!(client.is_configured());

    let results = client
        .search(&SearchFilters::default())
        .await
        .expect("search");
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].name, "Test Pack");
    assert_eq!(results[0].downloads, Some(123456));

    let project = client.get_project("abc123").await.expect("project");
    assert_eq!(project.slug.as_deref(), Some("test-pack"));
    assert_eq!(project.game_versions, vec!["1.21.1"]);

    let versions = client
        .get_versions(
            "abc123",
            Some("1.21.1"),
            Some(launcher_core::LoaderType::Fabric),
        )
        .await
        .expect("versions");
    assert_eq!(versions.len(), 2);
    assert_eq!(versions[0].version_number, "2.0.0");
    assert_eq!(versions[0].files.len(), 1);
    assert_eq!(
        versions[0].files[0].url.as_deref(),
        Some("https://cdn.modrinth.com/data/abc123/test-pack-2.0.0.mrpack")
    );
    assert_eq!(versions[0].files[0].size, Some(4242));
}

#[tokio::test]
async fn missing_project_is_not_found() {
    let server = FixtureServer::start().await;
    let client = ModrinthClient::with_options(server.base_url.clone(), true);
    assert!(matches!(
        client.get_project("does-not-exist").await,
        Err(modpack_manager::ModpackError::NotFound(_))
    ));
}

#[tokio::test]
async fn traversal_filename_is_dropped_from_versions() {
    // D-1 (Modrinth equivalent): a version file whose
    // `filename` is `../../evil.mrpack` must not survive into
    // `ModpackVersion.files`.
    const EVIL_VERSIONS_JSON: &str = r#"[
        {"id": "v1", "project_id": "abc123", "name": "Evil 1.0",
         "version_number": "1.0.0", "game_versions": ["1.21.1"], "loaders": ["fabric"],
         "files": [{"hashes": {"sha1": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},
                    "url": "https://cdn.modrinth.com/data/abc123/evil.mrpack",
                    "filename": "../../evil.mrpack", "size": 999}]}
    ]"#;
    let server = FixtureServer::start().await;
    server.serve("/v2/project/abc123/version", EVIL_VERSIONS_JSON);
    let client = ModrinthClient::with_options(server.base_url.clone(), true);
    let versions = client
        .get_versions("abc123", None, None)
        .await
        .expect("versions");
    assert_eq!(versions.len(), 1);
    assert!(versions[0].files.is_empty());
}

#[tokio::test]
async fn redirect_to_plain_http_is_not_followed() {
    // D-2: a redirect to a non-HTTPS URL must stop the client
    // instead of downgrading the API call to plain HTTP.
    let server = FixtureServer::start().await;
    server.serve_redirect("/v2/project/abc123", "http://example.invalid/evil");
    let client = ModrinthClient::with_options(server.base_url.clone(), true);
    let result = client.get_project("abc123").await;
    assert!(result.is_err(), "expected an error, got {result:?}");
}

#[tokio::test]
async fn oversized_response_body_is_rejected() {
    // D-3: a response over the 8 MiB cap must be rejected
    // before it is buffered and parsed.
    let server = FixtureServer::start().await;
    let big = "x".repeat(9 * 1024 * 1024);
    server.serve("/v2/project/abc123", &big);
    let client = ModrinthClient::with_options(server.base_url.clone(), true);
    let result = client.get_project("abc123").await;
    assert!(
        matches!(result, Err(modpack_manager::ModpackError::Provider { .. })),
        "expected a Provider error, got {result:?}"
    );
}

/// Live check against the real Modrinth API. Ignored by default:
/// it needs network access and must not run in CI on every
/// commit. Run with `cargo test -p provider-modrinth -- --ignored live_modrinth_search`.
#[tokio::test]
#[ignore]
async fn live_modrinth_search() {
    let client = ModrinthClient::new();
    let results = client
        .search(&SearchFilters {
            query: "adventure".to_string(),
            ..Default::default()
        })
        .await
        .expect("live Modrinth search");
    assert!(!results.is_empty(), "expected at least one modpack");
    let first = &results[0];
    assert!(!first.name.trim().is_empty());
    let versions = client
        .get_versions(&first.project_id, None, None)
        .await
        .expect("live Modrinth versions");
    assert!(!versions.is_empty(), "expected at least one version");
    assert!(!versions[0].files.is_empty(), "expected a pack file");
}
