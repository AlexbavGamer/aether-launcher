//! CurseForge provider (Phase 6, docs/07).
//!
//! Uses the CurseForge Core API v1 (`api.curseforge.com`) as
//! documented at <https://docs.curseforge.com/rest-api/>:
//!
//! - `GET /v1/mods/search` with `gameId=432` (Minecraft) and
//!   `classId=4471` (modpacks) or `classId=6` (mods —
//!   `SearchFilters.project_type` picks the class), optional
//!   `gameVersion` / `modLoaderType` filters and `searchFilter`
//!   for the query.
//! - `GET /v1/mods/{id}` for project details.
//! - `GET /v1/mods/{id}/files` for the pack's versions (each
//!   file is one published version of the pack; its
//!   `downloadUrl` is the pack ZIP).
//! - `GET /v1/mods/{id}/files/{fileId}` to resolve one file a
//!   CurseForge manifest references (project/file ids).
//!
//! Every request carries `x-api-key`. The key is **never**
//! invented or embedded: it comes from the environment
//! (`CURSEFORGE_API_KEY`) or the app config
//! (`providers.curseforge_api_key`), and without it the client
//! reports `NotConfigured` — search, versions and file
//! resolution are unavailable, while ZIP import keeps working.
//! The key is never logged.
//!
//! Share links (`curseforge.com/minecraft/share/{code}`) are
//! **not** implemented: the observed `shared-profile` endpoint
//! is undocumented and unconfirmed (docs/07, ADR-007). ZIP
//! import is the supported fallback.

use async_trait::async_trait;
use launcher_core::{LoaderType, is_valid_game_version};
use modpack_manager::{
    ModpackError, ModpackFile, ModpackProvider, ModpackSummary, ModpackVersion, ProviderKind,
    Result, SearchFilters, curseforge_file_path, provider_file, validate_provider_file_name,
};
use serde::Deserialize;
use tracing::{info, warn};

/// Official CurseForge Core API base URL.
pub const CURSEFORGE_API_BASE: &str = "https://api.curseforge.com";
/// Minecraft game id in the CurseForge API.
pub const MINECRAFT_GAME_ID: u32 = 432;
/// Modpacks class id in the CurseForge API.
pub const MODPACKS_CLASS_ID: u32 = 4471;
/// Mods class id in the CurseForge API.
pub const MODS_CLASS_ID: u32 = 6;

/// Maximum size of an API response body (D-3). CurseForge
/// answers are small JSON documents; anything larger is not a
/// legitimate API response.
pub const MAX_API_RESPONSE_BYTES: u64 = 8 * 1024 * 1024;
/// Files fetched per page from the versions endpoint.
const PAGE_SIZE: u32 = 50;
/// Cap on versions collected across pages of `get_versions`.
const MAX_VERSIONS: usize = 500;

/// Environment variable holding the CurseForge Core API key.
pub const CURSEFORGE_API_KEY_ENV: &str = "CURSEFORGE_API_KEY";

/// CurseForge Core API client. Cheap to clone; the HTTP client
/// is shared. `api_key` is `None` when no key is configured —
/// the client then reports `NotConfigured` on every call.
#[derive(Clone)]
pub struct CurseForgeClient {
    client: reqwest::Client,
    base_url: String,
    api_key: Option<String>,
    allow_insecure: bool,
}

// S-9: manual `Debug` — the derived one would print the API key
// in clear text in any log that formats the client.
impl std::fmt::Debug for CurseForgeClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CurseForgeClient")
            .field("base_url", &self.base_url)
            .field("api_key", &self.api_key.as_ref().map(|_| "[redacted]"))
            .field("allow_insecure", &self.allow_insecure)
            .finish_non_exhaustive()
    }
}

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

impl CurseForgeClient {
    /// Client with an explicit key (`None` = not configured).
    pub fn new(api_key: Option<String>) -> Self {
        Self::with_options(CURSEFORGE_API_BASE.to_string(), api_key, false)
    }

    /// Client reading the key from `CURSEFORGE_API_KEY` when set.
    pub fn from_env() -> Self {
        Self::new(
            std::env::var(CURSEFORGE_API_KEY_ENV)
                .ok()
                .filter(|k| !k.trim().is_empty()),
        )
    }

    /// Test/dev constructor with a custom base URL (e.g. a local
    /// fixture server). `allow_insecure` must be true for
    /// `http://` loopback URLs.
    pub fn with_options(base_url: String, api_key: Option<String>, allow_insecure: bool) -> Self {
        let client = reqwest::Client::builder()
            .user_agent("StratusLauncher/0.1.0")
            .timeout(std::time::Duration::from_secs(30))
            .redirect(redirect_policy(allow_insecure))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            client,
            base_url: base_url.trim_end_matches('/').to_string(),
            api_key: api_key
                .map(|k| k.trim().to_string())
                .filter(|k| !k.is_empty()),
            allow_insecure,
        }
    }

    fn check_configured(&self) -> Result<()> {
        if self.is_configured() {
            Ok(())
        } else {
            Err(ModpackError::NotConfigured(
                "CurseForge needs an API key: set CURSEFORGE_API_KEY or \
                 providers.curseforge_api_key in config.json (get one at \
                 console.curseforge.com)"
                    .to_string(),
            ))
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
            provider: "curseforge".to_string(),
            url: url.to_string(),
            message: "refusing non-HTTPS url".to_string(),
        })
    }

    async fn get_json<T: serde::de::DeserializeOwned>(&self, url: &str) -> Result<T> {
        self.check_configured()?;
        self.check_url(url)?;
        let key = self.api_key.clone().unwrap_or_default();
        let response = self
            .client
            .get(url)
            .header("x-api-key", key)
            .header("Accept", "application/json")
            .send()
            .await
            .map_err(|e| ModpackError::Network {
                provider: "curseforge".to_string(),
                url: url.to_string(),
                message: e.to_string(),
            })?;
        let status = response.status();
        if status.as_u16() == 404 {
            return Err(ModpackError::NotFound(url.to_string()));
        }
        if status.as_u16() == 403 {
            return Err(ModpackError::Provider {
                provider: "curseforge".to_string(),
                message: "CurseForge rejected the API key (HTTP 403) — \
                          check that the key is valid and approved"
                    .to_string(),
            });
        }
        if status.as_u16() == 429 {
            return Err(ModpackError::Provider {
                provider: "curseforge".to_string(),
                message: "CurseForge rate limit reached (HTTP 429) — try again later".to_string(),
            });
        }
        if !status.is_success() {
            return Err(ModpackError::Http {
                provider: "curseforge".to_string(),
                url: url.to_string(),
                status: status.as_u16(),
            });
        }
        let bytes = read_capped_body(response, url).await?;
        serde_json::from_slice(&bytes).map_err(|e| ModpackError::Provider {
            provider: "curseforge".to_string(),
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
            provider: "curseforge".to_string(),
            message: format!(
                "response from {url} declares {len} bytes, over the {MAX_API_RESPONSE_BYTES} byte limit"
            ),
        });
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| ModpackError::Network {
        provider: "curseforge".to_string(),
        url: url.to_string(),
        message: e.to_string(),
    })? {
        if body.len() as u64 + chunk.len() as u64 > MAX_API_RESPONSE_BYTES {
            return Err(ModpackError::Provider {
                provider: "curseforge".to_string(),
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
impl ModpackProvider for CurseForgeClient {
    fn kind(&self) -> ProviderKind {
        ProviderKind::CurseForge
    }

    fn is_configured(&self) -> bool {
        self.api_key.is_some()
    }

    async fn search(&self, filters: &SearchFilters) -> Result<Vec<ModpackSummary>> {
        let class_id = match filters.project_type {
            modpack_manager::ProjectKind::Modpack => MODPACKS_CLASS_ID,
            modpack_manager::ProjectKind::Mod => MODS_CLASS_ID,
        };
        let mut url = format!(
            "{}/v1/mods/search?gameId={MINECRAFT_GAME_ID}&classId={class_id}&pageSize={}&index={}",
            self.base_url,
            filters.limit_or_default(),
            filters.offset_or_default()
        );
        if !filters.query.trim().is_empty() {
            url.push_str(&format!("&searchFilter={}", url_encode(&filters.query)));
        }
        if let Some(game_version) = &filters.game_version {
            url.push_str(&format!("&gameVersion={}", url_encode(game_version)));
        }
        if let Some(loader) = filters.loader {
            url.push_str(&format!("&modLoaderType={}", loader_type_id(loader)));
        }
        // Empty query = browse: most downloaded first.
        // With a query: popularity (relevance-ish) first.
        let sort_field = if filters.query.trim().is_empty() {
            6
        } else {
            2
        };
        url.push_str(&format!("&sortField={sort_field}&sortOrder=desc"));
        let response: SearchResponse = self.get_json(&url).await?;
        let summaries = response
            .data
            .into_iter()
            .map(|m| m.into_summary())
            .collect::<Vec<_>>();
        info!(
            provider = "curseforge",
            query = %filters.query,
            results = summaries.len(),
            "curseforge search complete"
        );
        Ok(summaries)
    }

    async fn get_project(&self, project_id: &str) -> Result<ModpackSummary> {
        let url = format!("{}/v1/mods/{project_id}", self.base_url);
        let response: ModResponse = self.get_json(&url).await?;
        response
            .data
            .ok_or_else(|| {
                ModpackError::NotFound(format!("CurseForge mod {project_id} returned no data"))
            })
            .map(|data| data.into_summary())
    }

    async fn get_versions(
        &self,
        project_id: &str,
        game_version: Option<&str>,
        loader: Option<LoaderType>,
    ) -> Result<Vec<ModpackVersion>> {
        // The files endpoint is paginated (50 per page): walk
        // the pages until a short page, so a version beyond the
        // first page is findable. The old code fetched only the
        // first page, so `prepare_import` failed honestly ("was
        // not found") for any version past the first 50. Cap the
        // walk at 500 versions so a pathological listing cannot
        // loop forever.
        let mut all: Vec<ModpackVersion> = Vec::new();
        let mut index = 0u32;
        loop {
            let mut url = format!(
                "{}/v1/mods/{project_id}/files?pageSize={PAGE_SIZE}&index={index}",
                self.base_url
            );
            if let Some(game_version) = game_version {
                url.push_str(&format!("&gameVersion={}", url_encode(game_version)));
            }
            if let Some(loader) = loader {
                url.push_str(&format!("&modLoaderType={}", loader_type_id(loader)));
            }
            let response: ModFilesResponse = self.get_json(&url).await?;
            let page_len = response.data.len();
            all.extend(
                response
                    .data
                    .into_iter()
                    .map(|f| f.into_version(project_id)),
            );
            if page_len < PAGE_SIZE as usize || all.len() >= MAX_VERSIONS {
                break;
            }
            index += PAGE_SIZE;
        }
        Ok(all)
    }

    async fn get_file(&self, project_id: &str, file_id: &str) -> Result<ModpackFile> {
        let url = format!("{}/v1/mods/{project_id}/files/{file_id}", self.base_url);
        let response: ModFileResponse = self.get_json(&url).await?;
        response
            .data
            .ok_or_else(|| {
                ModpackError::NotFound(format!(
                    "CurseForge file {file_id} of mod {project_id} returned no data"
                ))
            })?
            .into_modpack_file()
    }
}

/// CurseForge `ModLoaderType` ids.
fn loader_type_id(loader: LoaderType) -> u32 {
    match loader {
        LoaderType::Forge => 1,
        LoaderType::Fabric => 4,
        LoaderType::Quilt => 5,
        LoaderType::NeoForge => 6,
    }
}

fn loader_from_type_id(id: u32) -> Option<LoaderType> {
    match id {
        1 => Some(LoaderType::Forge),
        4 => Some(LoaderType::Fabric),
        5 => Some(LoaderType::Quilt),
        6 => Some(LoaderType::NeoForge),
        _ => None,
    }
}

fn loader_from_name(name: &str) -> Option<LoaderType> {
    match name.to_ascii_lowercase().as_str() {
        "forge" => Some(LoaderType::Forge),
        "fabric" => Some(LoaderType::Fabric),
        "quilt" => Some(LoaderType::Quilt),
        "neoforge" | "neo-forge" => Some(LoaderType::NeoForge),
        _ => None,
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

// ----------------------------------------------------------------
// Raw API shapes (only the fields Stratus uses).
// ----------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct ModFilesResponse {
    #[serde(default)]
    data: Vec<FileData>,
}

#[derive(Debug, Deserialize)]
struct ModFileResponse {
    /// `None` when the API answers 200 with no file (an
    /// incomplete response): the caller reports NotFound
    /// instead of failing deserialization.
    data: Option<FileData>,
}

#[derive(Debug, Deserialize)]
struct ModResponse {
    /// `None` when the API answers 200 with no project (an
    /// incomplete response): the caller reports NotFound
    /// instead of failing deserialization.
    data: Option<ModData>,
}

#[derive(Debug, Deserialize)]
struct SearchResponse {
    #[serde(default)]
    data: Vec<ModData>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModData {
    #[serde(default)]
    id: u64,
    #[serde(default)]
    name: String,
    #[serde(default)]
    slug: Option<String>,
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    logo: Option<LogoData>,
    #[serde(default)]
    download_count: Option<u64>,
    #[serde(default)]
    latest_files: Vec<FileData>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LogoData {
    #[serde(default)]
    url: Option<String>,
}

impl ModData {
    fn into_summary(self) -> ModpackSummary {
        let mut game_versions: Vec<String> = Vec::new();
        let mut loaders: Vec<LoaderType> = Vec::new();
        for file in &self.latest_files {
            for version in &file.game_versions {
                if is_valid_game_version(version) && !game_versions.contains(version) {
                    game_versions.push(version.clone());
                }
                if let Some(loader) = loader_from_name(version) {
                    if !loaders.contains(&loader) {
                        loaders.push(loader);
                    }
                }
            }
            if let Some(loader) = loader_from_type_id(file.mod_loader_type) {
                if !loaders.contains(&loader) {
                    loaders.push(loader);
                }
            }
        }
        ModpackSummary {
            provider: ProviderKind::CurseForge,
            project_id: self.id.to_string(),
            slug: self.slug,
            name: self.name,
            summary: self.summary.filter(|s| !s.trim().is_empty()),
            icon_url: self
                .logo
                .and_then(|l| l.url)
                .filter(|s| !s.trim().is_empty()),
            downloads: self.download_count,
            game_versions,
            loaders,
            legacy: false,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileData {
    #[serde(default)]
    id: u64,
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    file_name: String,
    #[serde(default)]
    file_length: Option<u64>,
    #[serde(default)]
    download_url: Option<String>,
    #[serde(default)]
    hashes: Vec<HashData>,
    #[serde(default)]
    game_versions: Vec<String>,
    #[serde(default)]
    mod_loader_type: u32,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HashData {
    #[serde(default)]
    value: String,
    /// 1 = SHA-1, 2 = MD5.
    #[serde(default)]
    algo: u32,
}

impl FileData {
    /// Direct CDN URL as the fallback when the API omits
    /// `downloadUrl` (`null`) — e.g. NightfallCraft files
    /// (project 1354886, file 9330272), which are downloadable
    /// only through the CDN / web page. The canonical shape is
    /// `https://edge.forgecdn.net/files/{id/1000}/{id%1000}/{fileName}`
    /// with the file name percent-encoded. Empty/invalid names
    /// yield `None`, so a bogus synthesized URL is never built.
    fn synthesized_download_url(&self) -> Option<String> {
        let name = validate_provider_file_name(&self.file_name)?;
        let mut encoded = String::with_capacity(name.len());
        for byte in name.bytes() {
            match byte {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    encoded.push(byte as char)
                }
                _ => encoded.push_str(&format!("%{byte:02X}")),
            }
        }
        Some(format!(
            "https://edge.forgecdn.net/files/{}/{}/{encoded}",
            self.id / 1000,
            self.id % 1000
        ))
    }

    /// The `downloadUrl` the API reports, or the synthesized
    /// CDN URL as fallback when it is missing/empty.
    fn resolved_download_url(&self) -> Option<String> {
        self.download_url
            .as_ref()
            .filter(|u| !u.trim().is_empty())
            .cloned()
            .or_else(|| self.synthesized_download_url())
    }

    fn sha1(&self) -> Option<String> {
        self.hashes
            .iter()
            .find(|h| h.algo == 1)
            .map(|h| h.value.to_ascii_lowercase())
            .filter(|v| v.len() == 40 && v.chars().all(|c| c.is_ascii_hexdigit()))
    }

    fn game_versions(&self) -> Vec<String> {
        self.game_versions
            .iter()
            .filter(|v| is_valid_game_version(v))
            .cloned()
            .collect()
    }

    fn loaders(&self) -> Vec<LoaderType> {
        let mut loaders: Vec<LoaderType> = Vec::new();
        if let Some(loader) = loader_from_type_id(self.mod_loader_type) {
            loaders.push(loader);
        }
        for version in &self.game_versions {
            if let Some(loader) = loader_from_name(version) {
                if !loaders.contains(&loader) {
                    loaders.push(loader);
                }
            }
        }
        loaders
    }

    fn into_version(self, project_id: &str) -> ModpackVersion {
        let display_name = self.display_name.clone();
        let name = if display_name.trim().is_empty() {
            None
        } else {
            Some(display_name.clone())
        };
        let game_versions = self.game_versions();
        let loaders = self.loaders();
        // D-1: the file name comes from the API and is untrusted.
        // A version whose file name is unsafe keeps no file at
        // all — the importer reports "no downloadable file"
        // instead of ever joining the name into a path.
        let files = match validate_provider_file_name(&self.file_name) {
            Some(_) => vec![provider_file(
                self.file_name.clone(),
                self.resolved_download_url(),
                self.sha1(),
                self.file_length,
            )],
            None => {
                warn!(
                    file_name = %self.file_name,
                    "CurseForge version has an unsafe file name; dropping the file"
                );
                Vec::new()
            }
        };
        ModpackVersion {
            provider: ProviderKind::CurseForge,
            project_id: project_id.to_string(),
            version_id: self.id.to_string(),
            version_number: display_name,
            name,
            game_versions,
            loaders,
            files,
            // CurseForge does not report a publish time in the
            // file payloads used here; the updater only relies
            // on dates for Modrinth versions.
            date_published: None,
        }
    }

    fn into_modpack_file(self) -> Result<ModpackFile> {
        let sha1 = self.sha1();
        let download_url = self.resolved_download_url();
        let file_length = self.file_length;
        // D-1: `curseforge_file_path` validates the API-supplied
        // file name before it becomes `mods/<name>`.
        let path = curseforge_file_path(&self.file_name)?;
        Ok(provider_file(path, download_url, sha1, file_length))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    const FILE_JSON: &str = r#"{
        "data": {"id": 4122343, "displayName": "JEI 19.2.0.0", "fileName": "jei-1.21.1-19.2.0.0.jar",
         "fileLength": 54321, "downloadUrl": "https://edge.forgecdn.net/files/4122/343/jei.jar",
         "hashes": [{"value": "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB", "algo": 1}],
         "gameVersions": ["1.21.1"], "modLoaderType": 0}
    }"#;

    #[test]
    fn search_response_maps() {
        let response: SearchResponse = serde_json::from_str(SEARCH_JSON).unwrap();
        let summary = response.data.into_iter().next().unwrap().into_summary();
        assert_eq!(summary.project_id, "123456");
        assert_eq!(summary.name, "CF Test Pack");
        assert_eq!(summary.downloads, Some(987654));
        assert_eq!(summary.game_versions, vec!["1.21.1"]);
        assert_eq!(summary.loaders, vec![LoaderType::Forge]);
    }

    #[test]
    fn file_response_maps_to_modpack_file() {
        let response: ModFileResponse = serde_json::from_str(FILE_JSON).unwrap();
        let file = response.data.unwrap().into_modpack_file().unwrap();
        assert_eq!(file.path, "mods/jei-1.21.1-19.2.0.0.jar");
        assert_eq!(
            file.url.as_deref(),
            Some("https://edge.forgecdn.net/files/4122/343/jei.jar")
        );
        assert_eq!(
            file.sha1.as_deref(),
            Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
        );
        assert_eq!(file.size, Some(54321));
    }

    #[test]
    fn null_download_url_synthesizes_cdn_url() {
        // NightfallCraft (project 1354886, file 9330272): the API
        // lists `downloadUrl: null` for every file, so the import
        // fell through to "não retornou URL". The fallback is the
        // canonical CDN URL with a percent-encoded file name.
        let file = FileData {
            id: 9330272,
            display_name: "The Casket of Reveries -2.2.9.8.zip".to_string(),
            file_name: "The Casket of Reveries -2.2.9.8.zip".to_string(),
            file_length: Some(161365),
            download_url: None,
            hashes: vec![HashData {
                value: "c46b4adb92ba617d7c38bfac9539031d3618b7e1".to_string(),
                algo: 1,
            }],
            game_versions: vec!["1.20.1".to_string(), "Forge".to_string()],
            mod_loader_type: 1,
        };
        assert_eq!(
            file.synthesized_download_url().as_deref(),
            Some(
                "https://edge.forgecdn.net/files/9330/272/The%20Casket%20of%20Reveries%20-2.2.9.8.zip"
            )
        );
        let version = file.into_version("1354886");
        assert_eq!(version.files.len(), 1);
        assert_eq!(
            version.files[0].url.as_deref(),
            Some(
                "https://edge.forgecdn.net/files/9330/272/The%20Casket%20of%20Reveries%20-2.2.9.8.zip"
            )
        );
        // An API-provided URL still wins over the synthesized one.
        let reported = FileData {
            id: 4122343,
            display_name: "JEI".to_string(),
            file_name: "jei.jar".to_string(),
            file_length: None,
            download_url: Some("https://edge.forgecdn.net/files/4122/343/jei.jar".to_string()),
            hashes: Vec::new(),
            game_versions: Vec::new(),
            mod_loader_type: 0,
        };
        assert_eq!(
            reported.resolved_download_url().as_deref(),
            Some("https://edge.forgecdn.net/files/4122/343/jei.jar")
        );
        // An unsafe file name never yields a synthesized URL.
        let evil = FileData {
            id: 9330272,
            display_name: "evil".to_string(),
            file_name: "../../evil.zip".to_string(),
            file_length: None,
            download_url: None,
            hashes: Vec::new(),
            game_versions: Vec::new(),
            mod_loader_type: 0,
        };
        assert_eq!(evil.synthesized_download_url(), None);
    }

    #[test]
    fn traversal_file_name_is_rejected() {
        // D-1: a provider-supplied `fileName` of `../../evil.jar`
        // must never become `mods/../../evil.jar`.
        let evil = FileData {
            id: 1,
            display_name: "Evil".to_string(),
            file_name: "../../evil.jar".to_string(),
            file_length: None,
            download_url: Some("https://edge.forgecdn.net/files/1/evil.jar".to_string()),
            hashes: Vec::new(),
            game_versions: vec!["1.21.1".to_string()],
            mod_loader_type: 0,
        };
        assert!(evil.into_modpack_file().is_err());

        let evil_version = FileData {
            id: 2,
            display_name: "Evil 1.0".to_string(),
            file_name: "..\\evil.zip".to_string(),
            file_length: None,
            download_url: Some("https://edge.forgecdn.net/files/2/evil.zip".to_string()),
            hashes: Vec::new(),
            game_versions: vec!["1.21.1".to_string()],
            mod_loader_type: 0,
        };
        let version = evil_version.into_version("123");
        assert!(version.files.is_empty());
    }

    #[test]
    fn debug_redacts_the_api_key() {
        // S-9: formatting the client must never leak the key.
        let client = CurseForgeClient::new(Some("secret-key-123".to_string()));
        let rendered = format!("{client:?}");
        assert!(!rendered.contains("secret-key-123"), "{rendered}");
        assert!(rendered.contains("[redacted]"), "{rendered}");
    }

    #[test]
    fn loader_type_ids() {
        assert_eq!(loader_type_id(LoaderType::Fabric), 4);
        assert_eq!(loader_type_id(LoaderType::NeoForge), 6);
        assert_eq!(loader_from_type_id(5), Some(LoaderType::Quilt));
        assert_eq!(loader_from_type_id(0), None);
    }

    #[tokio::test]
    async fn search_uses_mods_class_for_mod_projects() {
        // A mod search must ask for classId=6 (mods), not 4471
        // (modpacks), and map the mod hit with its versions and
        // loader.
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
                "data": [
                    {"id": 999, "name": "CF Cool Mod", "slug": "cf-cool-mod",
                     "summary": "A CurseForge mod",
                     "logo": {"url": "https://media.forgecdn.net/avatars/2.png"},
                     "downloadCount": 555,
                     "latestFiles": [
                        {"id": 777, "displayName": "CF Cool Mod 1.0", "fileName": "cfcoolmod-1.0.jar",
                         "fileLength": 4321, "downloadUrl": "https://edge.forgecdn.net/files/777/cfcoolmod-1.0.jar",
                         "hashes": [{"value": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "algo": 1}],
                         "gameVersions": ["1.21.1", "Fabric"], "modLoaderType": 4}
                     ]}
                ],
                "pagination": {"index": 0, "pageSize": 20, "resultCount": 1, "totalCount": 1}
            }))
            .unwrap();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.write_all(&body).await;
        });
        let client = CurseForgeClient::with_options(
            format!("http://127.0.0.1:{}", addr.port()),
            Some("test-key".to_string()),
            true,
        );
        let filters = SearchFilters {
            project_type: modpack_manager::ProjectKind::Mod,
            query: "cool".to_string(),
            ..Default::default()
        };
        let results = client.search(&filters).await.unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].name, "CF Cool Mod");
        assert_eq!(results[0].project_id, "999");
        assert_eq!(results[0].game_versions, vec!["1.21.1"]);
        assert_eq!(results[0].loaders, vec![LoaderType::Fabric]);
        let target = seen.lock().unwrap().clone();
        assert!(target.contains("classId=6"), "{target}");
        assert!(!target.contains("classId=4471"), "{target}");
    }

    #[tokio::test]
    async fn search_sends_offset_as_index() {
        // Pagination: page 2 of size 20 asks for index=20;
        // the default (no offset) asks for index=0.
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
                    "data": [],
                    "pagination": {"index": 0, "pageSize": 20, "resultCount": 0, "totalCount": 0}
                }))
                .unwrap();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.write_all(&body).await;
            });
            let client = CurseForgeClient::with_options(
                format!("http://127.0.0.1:{}", addr.port()),
                Some("test-key".to_string()),
                true,
            );
            let filters = SearchFilters {
                offset,
                ..Default::default()
            };
            let results = client.search(&filters).await.unwrap();
            assert!(results.is_empty());
            seen.lock().unwrap().clone()
        }

        let target = search_with_offset(Some(20)).await;
        assert!(target.contains("index=20"), "{target}");
        let target = search_with_offset(None).await;
        assert!(target.contains("index=0"), "{target}");
    }

    #[tokio::test]
    async fn unconfigured_client_reports_not_configured() {
        let client = CurseForgeClient::new(None);
        assert!(!client.is_configured());
        assert!(matches!(
            client.search(&SearchFilters::default()).await,
            Err(ModpackError::NotConfigured(_))
        ));
        assert!(matches!(
            client.get_file("1", "2").await,
            Err(ModpackError::NotConfigured(_))
        ));
    }

    #[tokio::test]
    async fn null_data_is_not_found_not_a_parse_error() {
        // An incomplete response (200 with `"data": null`)
        // must report NotFound instead of failing
        // deserialization with an opaque "invalid response".
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 8192];
                    let Ok(_) = socket.read(&mut buf).await else {
                        return;
                    };
                    let body = br#"{"data":null}"#;
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                    let _ = socket.write_all(body).await;
                });
            }
        });
        let client = CurseForgeClient::with_options(
            format!("http://127.0.0.1:{}", addr.port()),
            Some("test-key".to_string()),
            true,
        );
        assert!(matches!(
            client.get_project("123").await,
            Err(ModpackError::NotFound(_))
        ));
        assert!(matches!(
            client.get_file("123", "456").await,
            Err(ModpackError::NotFound(_))
        ));
    }

    #[tokio::test]
    async fn get_versions_walks_past_the_first_page() {
        // Regression test: get_versions used to fetch only the
        // first 50 files, so a version past the first page was
        // "not found" at import time. The fixture server answers
        // 50 files on page 0 and 1 file on page 1.
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 8192];
                    let Ok(n) = socket.read(&mut buf).await else {
                        return;
                    };
                    let request = String::from_utf8_lossy(&buf[..n]).to_string();
                    let target = request.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let index: usize = target
                        .split("index=")
                        .nth(1)
                        .and_then(|s| s.split('&').next())
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(0);
                    let count = if index == 0 { 50 } else { 1 };
                    let data: Vec<serde_json::Value> = (0..count)
                        .map(|i| {
                            serde_json::json!({
                                "id": index + i + 1,
                                "displayName": format!("Pack {}", index + i + 1),
                                "fileName": format!("pack-{}.zip", index + i + 1),
                                "fileLength": 1000,
                                "downloadUrl": format!("https://edge.forgecdn.net/files/{}.zip", index + i + 1),
                                "hashes": [],
                                "gameVersions": ["1.21.1"],
                                "modLoaderType": 0
                            })
                        })
                        .collect();
                    let body = serde_json::to_vec(&serde_json::json!({"data": data})).unwrap();
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                    let _ = socket.write_all(&body).await;
                });
            }
        });
        let client = CurseForgeClient::with_options(
            format!("http://127.0.0.1:{}", addr.port()),
            Some("test-key".to_string()),
            true,
        );
        let versions = client.get_versions("123456", None, None).await.unwrap();
        assert_eq!(versions.len(), 51);
        assert_eq!(versions.first().unwrap().version_id, "1");
        assert_eq!(versions.last().unwrap().version_id, "51");
    }
}
