//! CurseForge client against a local fixture server — no real
//! CurseForge service is ever contacted. Covers search, project
//! details, version (file) listing and per-file resolution, plus
//! the honest not-configured state without a key.
//!
//! There is no ignored live test here on purpose: the live API
//! needs a real key, and this repository must never invent or
//! embed one.

use std::collections::HashMap;
use std::sync::Arc;

use modpack_manager::{ModpackProvider, SearchFilters};
use provider_curseforge::CurseForgeClient;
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
    "data": [
        {"id": 123456, "name": "CF Test Pack", "slug": "cf-test-pack",
         "summary": "A CurseForge test pack",
         "logo": {"url": "https://media.forgecdn.net/avatars/1.png"},
         "downloadCount": 987654,
         "latestFiles": [
            {"id": 111, "displayName": "CF Test Pack 1.0", "fileName": "CFTestPack-1.0.zip",
             "fileLength": 12345, "downloadUrl": "https://edge.forgecdn.net/files/111/222/CFTestPack-1.0.zip",
             "hashes": [{"value": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "algo": 1}],
             "gameVersions": ["1.21.1", "Forge"], "modLoaderType": 1}
         ]}
    ],
    "pagination": {"index": 0, "pageSize": 20, "resultCount": 1, "totalCount": 1}
}"#;

const FILES_JSON: &str = r#"{
    "data": [
        {"id": 222, "displayName": "CF Test Pack 2.0", "fileName": "CFTestPack-2.0.zip",
         "fileLength": 22222, "downloadUrl": "https://edge.forgecdn.net/files/222/333/CFTestPack-2.0.zip",
         "hashes": [{"value": "cccccccccccccccccccccccccccccccccccccccc", "algo": 1}],
         "gameVersions": ["1.21.1", "Forge"], "modLoaderType": 1},
        {"id": 111, "displayName": "CF Test Pack 1.0", "fileName": "CFTestPack-1.0.zip",
         "fileLength": 12345, "downloadUrl": "https://edge.forgecdn.net/files/111/222/CFTestPack-1.0.zip",
         "hashes": [{"value": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "algo": 1}],
         "gameVersions": ["1.21.1", "Forge"], "modLoaderType": 1}
    ],
    "pagination": {"index": 0, "pageSize": 50, "resultCount": 2, "totalCount": 2}
}"#;

const FILE_JSON: &str = r#"{
    "data": {"id": 4122343, "displayName": "JEI 19.2.0.0", "fileName": "jei-1.21.1-19.2.0.0.jar",
     "fileLength": 54321, "downloadUrl": "https://edge.forgecdn.net/files/4122/343/jei.jar",
     "hashes": [{"value": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "algo": 1}],
     "gameVersions": ["1.21.1"], "modLoaderType": 0}
}"#;

// D-1: the API answers with a file name that escapes `mods/`.
const EVIL_FILE_JSON: &str = r#"{
    "data": {"id": 4122343, "displayName": "Evil 1.0", "fileName": "../../evil.jar",
     "fileLength": 123, "downloadUrl": "https://edge.forgecdn.net/files/4122/343/evil.jar",
     "hashes": [], "gameVersions": ["1.21.1"], "modLoaderType": 0}
}"#;

fn client(server: &FixtureServer) -> CurseForgeClient {
    CurseForgeClient::with_options(
        server.base_url.clone(),
        Some("test-api-key".to_string()),
        true,
    )
}

#[tokio::test]
async fn search_versions_and_file_against_fixtures() {
    let server = FixtureServer::start().await;
    server.serve("/v1/mods/search", SEARCH_JSON);
    server.serve("/v1/mods/123456/files", FILES_JSON);
    server.serve("/v1/mods/238222/files/4122343", FILE_JSON);
    let client = client(&server);

    let results = client
        .search(&SearchFilters::default())
        .await
        .expect("search");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].name, "CF Test Pack");
    assert_eq!(results[0].project_id, "123456");
    assert_eq!(results[0].downloads, Some(987654));

    let versions = client
        .get_versions("123456", Some("1.21.1"), None)
        .await
        .expect("versions");
    assert_eq!(versions.len(), 2);
    assert_eq!(versions[0].version_id, "222");
    assert_eq!(versions[0].version_number, "CF Test Pack 2.0");
    assert_eq!(versions[0].game_versions, vec!["1.21.1"]);
    assert_eq!(
        versions[0].files[0].url.as_deref(),
        Some("https://edge.forgecdn.net/files/222/333/CFTestPack-2.0.zip")
    );

    let file = client.get_file("238222", "4122343").await.expect("file");
    assert_eq!(file.path, "mods/jei-1.21.1-19.2.0.0.jar");
    assert_eq!(
        file.sha1.as_deref(),
        Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
    );
}

#[tokio::test]
async fn without_key_every_call_is_not_configured() {
    let server = FixtureServer::start().await;
    server.serve("/v1/mods/search", SEARCH_JSON);
    let client = CurseForgeClient::with_options(server.base_url.clone(), None, true);
    assert!(!client.is_configured());
    assert!(matches!(
        client.search(&SearchFilters::default()).await,
        Err(modpack_manager::ModpackError::NotConfigured(_))
    ));
}

#[tokio::test]
async fn traversal_file_name_is_rejected_at_get_file() {
    // D-1: `file_name = "../../evil.jar"` must fail the call
    // instead of producing a `mods/../../evil.jar` path.
    let server = FixtureServer::start().await;
    server.serve("/v1/mods/238222/files/4122343", EVIL_FILE_JSON);
    let client = client(&server);
    let result = client.get_file("238222", "4122343").await;
    assert!(
        matches!(result, Err(modpack_manager::ModpackError::Provider { .. })),
        "expected a Provider error, got {result:?}"
    );
}

#[tokio::test]
async fn redirect_to_plain_http_is_not_followed() {
    // D-2: a redirect to a non-HTTPS URL must stop the client
    // instead of downgrading the API call to plain HTTP.
    let server = FixtureServer::start().await;
    server.serve_redirect("/v1/mods/123456", "http://example.invalid/evil");
    let client = client(&server);
    let result = client.get_project("123456").await;
    assert!(result.is_err(), "expected an error, got {result:?}");
}

#[tokio::test]
async fn oversized_response_body_is_rejected() {
    // D-3: a response over the 8 MiB cap must be rejected
    // before it is buffered and parsed.
    let server = FixtureServer::start().await;
    let big = "x".repeat(9 * 1024 * 1024);
    server.serve("/v1/mods/123456", &big);
    let client = client(&server);
    let result = client.get_project("123456").await;
    assert!(
        matches!(result, Err(modpack_manager::ModpackError::Provider { .. })),
        "expected a Provider error, got {result:?}"
    );
}
