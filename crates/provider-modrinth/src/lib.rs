//! Modrinth provider (Phase 6, docs/07).
//!
//! Uses the public Modrinth API v2 (`api.modrinth.com`, no key)
//! exactly as documented at <https://docs.modrinth.com/>:
//!
//! - `GET /v2/search` with `facets=[["project_type:modpack"]]`
//!   (or `project_type:mod` for a mod search —
//!   `SearchFilters.project_type` picks the facet and the hit
//!   filter) plus `versions:{mc}` / `categories:{loader}`
//!   facets when the caller filters, `index=downloads` for an
//!   empty query (browse most popular) and `index=relevance`
//!   otherwise.
//! - `GET /v2/project/{id}` for project details.
//! - `GET /v2/project/{id}/version` with `game_versions` /
//!   `loaders` JSON-array query parameters for versions. The
//!   version's files come back with the author's `primary` file
//!   first — that is the install candidate for a mod.
//!
//! Rate limit is 300 requests/minute; this client sends a
//! descriptive `User-Agent` as the docs request. `get_file` is
//! unsupported by design: Modrinth manifests carry direct
//! download URLs, so no per-file API call is ever needed.
//! Nothing here is copied from another launcher.

use async_trait::async_trait;
use launcher_core::LoaderType;
use modpack_manager::{
    ModpackError, ModpackFile, ModpackProvider, ModpackSummary, ModpackVersion, ProviderKind,
    Result, SearchFilters, validate_provider_file_name,
};
use serde::Deserialize;
use tracing::{info, warn};

/// Official Modrinth API base URL.
pub const MODRINTH_API_BASE: &str = "https://api.modrinth.com";

/// Maximum size of an API response body (D-3). Modrinth
/// answers are small JSON documents; anything larger is not a
/// legitimate API response.
pub const MAX_API_RESPONSE_BYTES: u64 = 8 * 1024 * 1024;

/// Redirect policy for the API client (D-2): follow a redirect
/// only when it stays on HTTPS (or, in test/dev mode, on a
/// loopback `http://` URL), and stop after 10 hops. The reqwest
/// default follows up to 10 redirects including an https→http
/// downgrade, which would let a compromised CDN serve API
/// responses over plain HTTP.
fn redirect_policy(allow_insecure: bool) -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() > 10 {
            return attempt.error("too many redirects");
        }
        let url = attempt.url();
        if url.scheme() == "https" {
            return attempt.follow();
        }
        if allow_insecure
            && matches!(
                url.host_str(),
                Some("127.0.0.1") | Some("localhost") | Some("[::1]")
            )
        {
            return attempt.follow();
        }
        attempt.stop()
    })
}

/// Modrinth API client. Cheap to clone; the HTTP client is shared.
#[derive(Debug, Clone)]
pub struct ModrinthClient {
    client: reqwest::Client,
    base_url: String,
    allow_insecure: bool,
}

impl Default for ModrinthClient {
    fn default() -> Self {
        Self::new()
    }
}

impl ModrinthClient {
    /// Production constructor: official API, HTTPS only.
    pub fn new() -> Self {
        Self::with_options(MODRINTH_API_BASE.to_string(), false)
    }

    /// Test/dev constructor with a custom base URL (e.g. a local
    /// fixture server). `allow_insecure` must be true for
    /// `http://` loopback URLs.
    pub fn with_options(base_url: String, allow_insecure: bool) -> Self {
        let client = reqwest::Client::builder()
            .user_agent("StratusLauncher/0.1.0")
            .timeout(std::time::Duration::from_secs(30))
            .redirect(redirect_policy(allow_insecure))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            client,
            base_url: base_url.trim_end_matches('/').to_string(),
            allow_insecure,
        }
    }

    fn check_url(&self, url: &str) -> Result<()> {
        if url.starts_with("https://") {
            return Ok(());
        }
        if self.allow_insecure
            && (url.starts_with("http://127.0.0.1")
                || url.starts_with("http://localhost")
                || url.starts_with("http://[::1]"))
        {
            return Ok(());
        }
        Err(ModpackError::Network {
            provider: "modrinth".to_string(),
            url: url.to_string(),
            message: "refusing non-HTTPS url".to_string(),
        })
    }

    async fn get_json<T: serde::de::DeserializeOwned>(&self, url: &str) -> Result<T> {
        self.check_url(url)?;
        let response = self
            .client
            .get(url)
            .send()
            .await
            .map_err(|e| ModpackError::Network {
                provider: "modrinth".to_string(),
                url: url.to_string(),
                message: e.to_string(),
            })?;
        self.read_json_response(response, url).await
    }

    /// POST a JSON body and parse a JSON response (same status
    /// and size-cap handling as `get_json`).
    async fn post_json<B: serde::Serialize, T: serde::de::DeserializeOwned>(
        &self,
        url: &str,
        body: &B,
    ) -> Result<T> {
        self.check_url(url)?;
        let response =
            self.client
                .post(url)
                .json(body)
                .send()
                .await
                .map_err(|e| ModpackError::Network {
                    provider: "modrinth".to_string(),
                    url: url.to_string(),
                    message: e.to_string(),
                })?;
        self.read_json_response(response, url).await
    }

    async fn read_json_response<T: serde::de::DeserializeOwned>(
        &self,
        response: reqwest::Response,
        url: &str,
    ) -> Result<T> {
        let status = response.status();
        if status.as_u16() == 404 {
            return Err(ModpackError::NotFound(url.to_string()));
        }
        if status.as_u16() == 429 {
            return Err(ModpackError::Provider {
                provider: "modrinth".to_string(),
                message: "Modrinth rate limit reached (HTTP 429) — try again later".to_string(),
            });
        }
        if !status.is_success() {
            return Err(ModpackError::Http {
                provider: "modrinth".to_string(),
                url: url.to_string(),
                status: status.as_u16(),
            });
        }
        let bytes = read_capped_body(response, url).await?;
        serde_json::from_slice(&bytes).map_err(|e| ModpackError::Provider {
            provider: "modrinth".to_string(),
            message: format!("invalid response from {url}: {e}"),
        })
    }
}

/// Read a response body with a hard size cap (D-3): reject the
/// body as soon as it grows past [`MAX_API_RESPONSE_BYTES`]
/// instead of buffering an unbounded response in memory.
async fn read_capped_body(mut response: reqwest::Response, url: &str) -> Result<Vec<u8>> {
    if let Some(len) = response.content_length()
        && len > MAX_API_RESPONSE_BYTES
    {
        return Err(ModpackError::Provider {
            provider: "modrinth".to_string(),
            message: format!(
                "response from {url} declares {len} bytes, over the {MAX_API_RESPONSE_BYTES} byte limit"
            ),
        });
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| ModpackError::Network {
        provider: "modrinth".to_string(),
        url: url.to_string(),
        message: e.to_string(),
    })? {
        if body.len() as u64 + chunk.len() as u64 > MAX_API_RESPONSE_BYTES {
            return Err(ModpackError::Provider {
                provider: "modrinth".to_string(),
                message: format!(
                    "response from {url} is over the {MAX_API_RESPONSE_BYTES} byte limit"
                ),
            });
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

#[async_trait]
impl ModpackProvider for ModrinthClient {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Modrinth
    }

    fn is_configured(&self) -> bool {
        true
    }

    async fn search(&self, filters: &SearchFilters) -> Result<Vec<ModpackSummary>> {
        let project_type = filters.project_type.as_str();
        let mut facets: Vec<Vec<String>> = vec![vec![format!("project_type:{project_type}")]];
        if let Some(game_version) = &filters.game_version {
            facets.push(vec![format!("versions:{game_version}")]);
        }
        if let Some(loader) = filters.loader {
            facets.push(vec![format!("categories:{}", loader.as_str())]);
        }
        let facets_json = serde_json::to_string(&facets).map_err(|e| ModpackError::Provider {
            provider: "modrinth".to_string(),
            message: e.to_string(),
        })?;
        let index = if filters.query.trim().is_empty() {
            "downloads"
        } else {
            "relevance"
        };
        let url = format!(
            "{}/v2/search?query={}&facets={}&limit={}&offset={}&index={}",
            self.base_url,
            url_encode(&filters.query),
            url_encode(&facets_json),
            filters.limit_or_default(),
            filters.offset_or_default(),
            index
        );
        let response: SearchResponse = self.get_json(&url).await?;
        let summaries = response
            .hits
            .into_iter()
            .filter(|hit| hit.project_type == filters.project_type.as_str())
            .map(|hit| hit.into_summary())
            .collect::<Vec<_>>();
        info!(
            provider = "modrinth",
            query = %filters.query,
            results = summaries.len(),
            "modrinth search complete"
        );
        Ok(summaries)
    }

    async fn get_project(&self, project_id: &str) -> Result<ModpackSummary> {
        let url = format!("{}/v2/project/{project_id}", self.base_url);
        let project: ProjectResponse = self.get_json(&url).await?;
        Ok(project.into_summary())
    }

    async fn get_versions(
        &self,
        project_id: &str,
        game_version: Option<&str>,
        loader: Option<LoaderType>,
    ) -> Result<Vec<ModpackVersion>> {
        let mut url = format!("{}/v2/project/{project_id}/version", self.base_url);
        let mut params: Vec<String> = Vec::new();
        if let Some(game_version) = game_version {
            let value =
                serde_json::to_string(&[game_version]).map_err(|e| ModpackError::Provider {
                    provider: "modrinth".to_string(),
                    message: e.to_string(),
                })?;
            params.push(format!("game_versions={}", url_encode(&value)));
        }
        if let Some(loader) = loader {
            let value =
                serde_json::to_string(&[loader.as_str()]).map_err(|e| ModpackError::Provider {
                    provider: "modrinth".to_string(),
                    message: e.to_string(),
                })?;
            params.push(format!("loaders={}", url_encode(&value)));
        }
        if !params.is_empty() {
            url.push('?');
            url.push_str(&params.join("&"));
        }
        let versions: Vec<VersionResponse> = self.get_json(&url).await?;
        Ok(versions
            .into_iter()
            .map(|v| v.into_version(project_id))
            .collect())
    }

    async fn get_file(&self, _project_id: &str, _file_id: &str) -> Result<ModpackFile> {
        Err(ModpackError::Unsupported(
            "Modrinth manifests carry direct download URLs, so there is no per-file API lookup"
                .to_string(),
        ))
    }

    /// Identify files by SHA-1 (`POST /v2/version_files`,
    /// one request for all hashes). The response maps each
    /// known hash to its full version object, including the
    /// project id — hashes the API does not know are simply
    /// absent from the map, which the caller reports as
    /// "unknown origin" rather than an error.
    async fn versions_by_hash(
        &self,
        sha1s: &[String],
    ) -> Result<std::collections::HashMap<String, ModpackVersion>> {
        if sha1s.is_empty() {
            return Ok(std::collections::HashMap::new());
        }
        let url = format!("{}/v2/version_files", self.base_url);
        let body = serde_json::json!({
            "hashes": sha1s,
            "algorithm": "sha1",
        });
        let found: std::collections::HashMap<String, VersionResponse> =
            self.post_json(&url, &body).await?;
        Ok(found
            .into_iter()
            .map(|(hash, version)| {
                let project_id = version.project_id.clone();
                (hash, version.into_version(&project_id))
            })
            .collect())
    }
}

fn url_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn parse_loader(value: &str) -> Option<LoaderType> {
    match value {
        "fabric" => Some(LoaderType::Fabric),
        "quilt" => Some(LoaderType::Quilt),
        "forge" => Some(LoaderType::Forge),
        "neoforge" => Some(LoaderType::NeoForge),
        _ => None,
    }
}

// ----------------------------------------------------------------
// Raw API shapes (only the fields Stratus uses; unknown fields
// are ignored, so additive API changes do not break parsing).
// ----------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct SearchResponse {
    #[serde(default)]
    hits: Vec<SearchHit>,
}

#[derive(Debug, Deserialize)]
struct SearchHit {
    project_id: String,
    #[serde(default)]
    slug: Option<String>,
    #[serde(default)]
    title: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    icon_url: Option<String>,
    #[serde(default)]
    downloads: Option<u64>,
    #[serde(default)]
    project_type: String,
    #[serde(default)]
    versions: Vec<String>,
    #[serde(default)]
    categories: Vec<String>,
}

impl SearchHit {
    fn into_summary(self) -> ModpackSummary {
        ModpackSummary {
            provider: ProviderKind::Modrinth,
            project_id: self.project_id,
            slug: self.slug,
            name: self.title,
            summary: self.description.filter(|s| !s.trim().is_empty()),
            icon_url: self.icon_url.filter(|s| !s.trim().is_empty()),
            downloads: self.downloads,
            game_versions: self.versions,
            loaders: self
                .categories
                .iter()
                .filter_map(|c| parse_loader(c))
                .collect(),
            legacy: false,
        }
    }
}

#[derive(Debug, Deserialize)]
struct ProjectResponse {
    #[serde(default)]
    id: String,
    #[serde(default)]
    slug: Option<String>,
    #[serde(default)]
    title: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    icon_url: Option<String>,
    #[serde(default)]
    downloads: Option<u64>,
    #[serde(default)]
    game_versions: Vec<String>,
    #[serde(default)]
    loaders: Vec<String>,
}

impl ProjectResponse {
    fn into_summary(self) -> ModpackSummary {
        ModpackSummary {
            provider: ProviderKind::Modrinth,
            project_id: self.id,
            slug: self.slug,
            name: self.title,
            summary: self.description.filter(|s| !s.trim().is_empty()),
            icon_url: self.icon_url.filter(|s| !s.trim().is_empty()),
            downloads: self.downloads,
            game_versions: self.game_versions,
            loaders: self
                .loaders
                .iter()
                .filter_map(|l| parse_loader(l))
                .collect(),
            legacy: false,
        }
    }
}

#[derive(Debug, Deserialize)]
struct VersionResponse {
    #[serde(default)]
    id: String,
    /// Present on the version-files endpoint (and on single
    /// version lookups); empty on the project-versions list,
    /// where the caller supplies the project id.
    #[serde(default)]
    project_id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    version_number: String,
    /// RFC 3339 publish time, used to order versions when the
    /// installed one is not in the compatible list.
    #[serde(default)]
    date_published: Option<String>,
    #[serde(default)]
    game_versions: Vec<String>,
    #[serde(default)]
    loaders: Vec<String>,
    #[serde(default)]
    files: Vec<VersionFile>,
}

#[derive(Debug, Deserialize)]
struct VersionFile {
    #[serde(default)]
    hashes: FileHashes,
    #[serde(default)]
    url: String,
    #[serde(default)]
    filename: String,
    #[serde(default)]
    size: Option<u64>,
    /// The file the author marked as the main download for this
    /// version. Mods usually publish one file per loader here;
    /// the primary one is the install candidate.
    #[serde(default)]
    primary: bool,
}

#[derive(Debug, Default, Deserialize)]
struct FileHashes {
    #[serde(default)]
    sha1: Option<String>,
}

impl VersionResponse {
    fn into_version(self, project_id: &str) -> ModpackVersion {
        ModpackVersion {
            provider: ProviderKind::Modrinth,
            project_id: if self.project_id.is_empty() {
                project_id.to_string()
            } else {
                self.project_id
            },
            version_id: self.id,
            version_number: self.version_number,
            name: if self.name.trim().is_empty() {
                None
            } else {
                Some(self.name)
            },
            game_versions: self.game_versions,
            loaders: self
                .loaders
                .iter()
                .filter_map(|l| parse_loader(l))
                .collect(),
            date_published: self.date_published,
            files: {
                let mut files: Vec<(bool, ModpackFile)> = self
                    .files
                    .into_iter()
                    .filter_map(|f| {
                        // D-1: the file name comes from the API and is
                        // untrusted. Drop any file whose name is not a
                        // safe bare file name instead of ever joining
                        // it into a path.
                        if validate_provider_file_name(&f.filename).is_none() {
                            warn!(
                                filename = %f.filename,
                                "Modrinth version has a file with an unsafe name; dropping the file"
                            );
                            return None;
                        }
                        Some((
                            f.primary,
                            ModpackFile {
                                path: f.filename,
                                url: if f.url.trim().is_empty() {
                                    None
                                } else {
                                    Some(f.url)
                                },
                                sha1: f.hashes.sha1,
                                size: f.size,
                            },
                        ))
                    })
                    .collect();
                // The primary file is the install candidate, so it
                // goes first (stable: the API order is kept among
                // non-primary files).
                files.sort_by_key(|(primary, _)| !primary);
                files.into_iter().map(|(_, file)| file).collect()
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEARCH_JSON: &str = r#"{
        "hits": [
            {"project_id": "abc123", "slug": "test-pack", "title": "Test Pack",
             "description": "A test pack", "icon_url": "https://cdn.modrinth.com/icon.png",
             "downloads": 123456, "project_type": "modpack",
             "versions": ["1.21.1", "1.20.1"], "categories": ["fabric", "adventure"],
             "latest_version": "v1"},
            {"project_id": "def456", "slug": "a-mod", "title": "A Mod",
             "project_type": "mod", "versions": ["1.21.1"], "categories": ["fabric"]}
        ],
        "offset": 0, "limit": 20, "total_hits": 2
    }"#;

    const VERSIONS_JSON: &str = r#"[
        {"id": "v1", "project_id": "abc123", "name": "Test Pack 1.0.0",
         "version_number": "1.0.0", "game_versions": ["1.21.1"], "loaders": ["fabric"],
         "files": [{"hashes": {"sha1": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "sha512": "bb"},
                    "url": "https://cdn.modrinth.com/data/abc123/test-pack-1.0.0.mrpack",
                    "filename": "test-pack-1.0.0.mrpack", "primary": true, "size": 999}]}
    ]"#;

    #[test]
    fn search_response_maps_modpacks_only() {
        let response: SearchResponse = serde_json::from_str(SEARCH_JSON).unwrap();
        let summaries: Vec<_> = response
            .hits
            .into_iter()
            .filter(|h| h.project_type == "modpack")
            .map(|h| h.into_summary())
            .collect();
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].name, "Test Pack");
        assert_eq!(summaries[0].downloads, Some(123456));
        assert_eq!(summaries[0].game_versions, vec!["1.21.1", "1.20.1"]);
        assert_eq!(summaries[0].loaders, vec![LoaderType::Fabric]);
    }

    #[test]
    fn version_response_maps_files() {
        let versions: Vec<VersionResponse> = serde_json::from_str(VERSIONS_JSON).unwrap();
        let version = versions.into_iter().next().unwrap().into_version("abc123");
        assert_eq!(version.version_id, "v1");
        assert_eq!(version.version_number, "1.0.0");
        assert_eq!(version.game_versions, vec!["1.21.1"]);
        assert_eq!(version.files.len(), 1);
        assert_eq!(version.files[0].path, "test-pack-1.0.0.mrpack");
        assert_eq!(
            version.files[0].url.as_deref(),
            Some("https://cdn.modrinth.com/data/abc123/test-pack-1.0.0.mrpack")
        );
        assert_eq!(version.files[0].size, Some(999));
    }

    #[test]
    fn version_with_traversal_filename_drops_the_file() {
        // D-1: the Modrinth equivalent of the CurseForge case —
        // a `filename` of `../../evil.mrpack` must not survive
        // into `ModpackVersion.files`.
        let json = r#"[
            {"id": "v1", "project_id": "abc123", "name": "Evil 1.0",
             "version_number": "1.0.0", "game_versions": ["1.21.1"], "loaders": ["fabric"],
             "files": [
                {"hashes": {"sha1": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},
                 "url": "https://cdn.modrinth.com/data/abc123/evil.mrpack",
                 "filename": "../../evil.mrpack", "size": 999},
                {"hashes": {"sha1": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"},
                 "url": "https://cdn.modrinth.com/data/abc123/good.mrpack",
                 "filename": "good.mrpack", "size": 999}
             ]}
        ]"#;
        let versions: Vec<VersionResponse> = serde_json::from_str(json).unwrap();
        let version = versions.into_iter().next().unwrap().into_version("abc123");
        assert_eq!(version.files.len(), 1);
        assert_eq!(version.files[0].path, "good.mrpack");
    }

    #[test]
    fn loader_names() {
        assert_eq!(parse_loader("fabric"), Some(LoaderType::Fabric));
        assert_eq!(parse_loader("neoforge"), Some(LoaderType::NeoForge));
        assert_eq!(parse_loader("adventure"), None);
    }

    #[test]
    fn version_files_put_primary_first() {
        // The primary file is the install candidate for a mod,
        // so it must come first even when the API lists it last.
        let json = r#"[
            {"id": "v1", "project_id": "mod1", "name": "Cool Mod 1.0",
             "version_number": "1.0.0", "game_versions": ["1.21.1"], "loaders": ["fabric"],
             "files": [
                {"hashes": {"sha1": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},
                 "url": "https://cdn.modrinth.com/data/mod1/coolmod-1.0.0-fabric.jar",
                 "filename": "coolmod-1.0.0-fabric.jar", "primary": false, "size": 111},
                {"hashes": {"sha1": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"},
                 "url": "https://cdn.modrinth.com/data/mod1/coolmod-1.0.0.jar",
                 "filename": "coolmod-1.0.0.jar", "primary": true, "size": 222}
             ]}
        ]"#;
        let versions: Vec<VersionResponse> = serde_json::from_str(json).unwrap();
        let version = versions.into_iter().next().unwrap().into_version("mod1");
        assert_eq!(version.files.len(), 2);
        assert_eq!(version.files[0].path, "coolmod-1.0.0.jar");
        assert_eq!(version.files[1].path, "coolmod-1.0.0-fabric.jar");
    }

    #[tokio::test]
    async fn search_uses_mod_facet_for_mod_projects() {
        // A mod search must ask for `project_type:mod` (not
        // `modpack`) and drop modpack hits that slip through.
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let seen_clone = std::sync::Arc::clone(&seen);
        tokio::spawn(async move {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let mut buf = [0u8; 8192];
            let Ok(n) = socket.read(&mut buf).await else {
                return;
            };
            let request = String::from_utf8_lossy(&buf[..n]).to_string();
            *seen_clone.lock().unwrap() =
                request.split_whitespace().nth(1).unwrap_or("/").to_string();
            let body = serde_json::to_vec(&serde_json::json!({
                "hits": [
                    {"project_id": "mod1", "slug": "cool-mod", "title": "Cool Mod",
                     "description": "A cool mod",
                     "downloads": 999, "project_type": "mod",
                     "versions": ["1.21.1"], "categories": ["fabric"]},
                    {"project_id": "pack1", "slug": "a-pack", "title": "A Pack",
                     "project_type": "modpack", "versions": ["1.21.1"], "categories": ["fabric"]}
                ],
                "offset": 0, "limit": 20, "total_hits": 2
            }))
            .unwrap();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.write_all(&body).await;
        });
        let client =
            ModrinthClient::with_options(format!("http://127.0.0.1:{}", addr.port()), true);
        let filters = SearchFilters {
            project_type: modpack_manager::ProjectKind::Mod,
            query: "cool".to_string(),
            ..Default::default()
        };
        let results = client.search(&filters).await.unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].name, "Cool Mod");
        assert_eq!(results[0].game_versions, vec!["1.21.1"]);
        assert_eq!(results[0].loaders, vec![LoaderType::Fabric]);
        let target = seen.lock().unwrap().clone();
        assert!(target.contains("project_type%3Amod"), "{target}");
        assert!(!target.contains("project_type%3Amodpack"), "{target}");
    }

    #[tokio::test]
    async fn search_sends_offset() {
        // Pagination: page 2 of size 20 asks for offset=20;
        // the default (no offset) asks for offset=0.
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        async fn search_with_offset(offset: Option<u32>) -> String {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let seen = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
            let seen_clone = std::sync::Arc::clone(&seen);
            tokio::spawn(async move {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let mut buf = [0u8; 8192];
                let Ok(n) = socket.read(&mut buf).await else {
                    return;
                };
                let request = String::from_utf8_lossy(&buf[..n]).to_string();
                *seen_clone.lock().unwrap() =
                    request.split_whitespace().nth(1).unwrap_or("/").to_string();
                let body = serde_json::to_vec(&serde_json::json!({
                    "hits": [],
                    "offset": 0, "limit": 20, "total_hits": 0
                }))
                .unwrap();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.write_all(&body).await;
            });
            let client =
                ModrinthClient::with_options(format!("http://127.0.0.1:{}", addr.port()), true);
            let filters = SearchFilters {
                offset,
                ..Default::default()
            };
            let results = client.search(&filters).await.unwrap();
            assert!(results.is_empty());
            seen.lock().unwrap().clone()
        }

        let target = search_with_offset(Some(20)).await;
        assert!(target.contains("offset=20"), "{target}");
        let target = search_with_offset(None).await;
        assert!(target.contains("offset=0"), "{target}");
    }

    #[tokio::test]
    async fn rate_limit_is_a_provider_error() {
        // A 429 must say "rate limit" instead of surfacing as
        // a bare HTTP status.
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let mut buf = [0u8; 8192];
            let Ok(_) = socket.read(&mut buf).await else {
                return;
            };
            let body = r#"{"error":"too many requests"}"#;
            let response = format!(
                "HTTP/1.1 429 Too Many Requests\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(response.as_bytes()).await;
        });
        let client =
            ModrinthClient::with_options(format!("http://127.0.0.1:{}", addr.port()), true);
        let err = client.search(&SearchFilters::default()).await.unwrap_err();
        assert!(
            matches!(err, ModpackError::Provider { ref message, .. } if message.contains("429")),
            "{err}"
        );
    }

    #[tokio::test]
    async fn get_file_is_unsupported() {
        let client = ModrinthClient::new();
        assert!(matches!(
            client.get_file("1", "2").await,
            Err(ModpackError::Unsupported(_))
        ));
    }

    /// The version-files endpoint answers with a map from the
    /// looked-up hash to the full version object (including
    /// its project id and publish date); hashes it does not
    /// know are absent from the map.
    const VERSION_FILES_JSON: &str = r#"{
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa": {
            "id": "v1", "project_id": "abc123", "name": "Cool Mod 1.0.0",
            "version_number": "1.0.0", "date_published": "2024-01-01T00:00:00.000000Z",
            "game_versions": ["1.21.1"], "loaders": ["fabric"],
            "files": [{"hashes": {"sha1": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},
                       "url": "https://cdn.modrinth.com/data/abc123/cool-mod-1.0.0.jar",
                       "filename": "cool-mod-1.0.0.jar", "primary": true, "size": 1234}]
        }
    }"#;

    #[test]
    fn version_files_response_maps_hash_to_version() {
        let mut found: std::collections::HashMap<String, VersionResponse> =
            serde_json::from_str(VERSION_FILES_JSON).unwrap();
        assert_eq!(found.len(), 1);
        let version = found
            .remove("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
            .unwrap();
        // into_version needs the project id from the response
        // itself here (the list endpoint gets it from the URL).
        let mapped = version.into_version("");
        assert_eq!(mapped.project_id, "abc123");
        assert_eq!(mapped.version_id, "v1");
        assert_eq!(
            mapped.date_published.as_deref(),
            Some("2024-01-01T00:00:00.000000Z")
        );
        assert_eq!(mapped.files.len(), 1);
        assert_eq!(
            mapped.files[0].sha1.as_deref(),
            Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        );
    }
}
