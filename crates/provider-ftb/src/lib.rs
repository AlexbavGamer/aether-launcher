//! FTB (Feed The Beast) provider.
//!
//! Uses the public FTB modpacks API (no key) exactly as
//! documented in FTB's own announcement
//! <https://www.feed-the-beast.com/blog/p/ftb-api> —
//! third-party use is explicitly allowed there — and as used
//! by the API itself:
//!
//! - `GET /public/modpack/all` — the ids of every pack.
//! - `GET /public/modpack/search/{limit}?term={term}` —
//!   pack ids (plus CurseForge project ids, which are ignored:
//!   they are not FTB packs) matching a search term.
//! - `GET /public/modpack/{id}` — the pack manifest: `name`,
//!   `description`, `installs`, `art[]` (the `square` logo),
//!   `versions[]` with `targets[]` (`minecraft` + `modloader`).
//! - `GET /public/modpack/{id}/{versionId}` — the version
//!   manifest: `targets[]` and `files[]` (`path`, `name`,
//!   `url`, `sha1`, `size`, `serveronly`, `optional`),
//!   parsed by `modpack_manager::parse_ftb_version`.
//!
//! The canonical base is
//! `https://api.feed-the-beast.com/v1/modpacks/` (the old
//! `api.modpacks.ch` still responds; the new base is the one
//! FTB publishes). `get_file` is unsupported by design: FTB
//! manifests carry direct download URLs, so no per-file API
//! call is ever needed.
//!
//! **FTB Legacy.** Legacy is the pre-modpacks.ch generation
//! of packs (the old FTB Launcher's XML pack list + whole-pack
//! zips from the CreeperHost CDN). That feed is dead — the
//! documented CDN path returns 404 and the Neptune meta
//! service that used to mirror it is decommissioned — so no
//! legacy feed is implemented. But legacy packs are *not*
//! lost: the current API serves them with the same shape as
//! any other pack, marked `meta.isLegacy: true` (verified
//! live 2026-12-08: FTB Revelation, id 35, `isLegacy: true`,
//! versions with Forge targets, and its version manifest
//! `35/37` parses with the same `targets[]`/`files[]`
//! shape). This provider therefore lists and installs legacy
//! packs like any other, and surfaces the flag on the summary
//! (`ModpackSummary.legacy`) so the UI can mark them.
//! Nothing here is copied from another launcher.

use async_trait::async_trait;
use launcher_core::LoaderType;
use modpack_manager::{
    InstallPlan, ModpackError, ModpackProvider, ModpackSummary, ModpackVersion, ProviderKind,
    Result, SearchFilters, parse_ftb_version,
};
use serde::Deserialize;
use tracing::info;

/// Official FTB API base URL (canonical base published by FTB).
pub const FTB_API_BASE: &str = "https://api.feed-the-beast.com/v1/modpacks";

/// Maximum size of an API response body (D-3). FTB version
/// manifests can be large (thousands of files), so the cap is
/// higher than for the other providers — 32 MiB.
pub const MAX_API_RESPONSE_BYTES: u64 = 32 * 1024 * 1024;

/// Cap on pack manifests fetched for one search page. Search
/// filters apply *after* the manifests are fetched (the list
/// endpoints return ids only), so a filtered page fetches
/// manifests until the page is full — bounded here so a page
/// that matches almost nothing cannot fetch the whole catalog.
pub const MAX_SEARCH_MANIFEST_FETCHES: usize = 100;

/// User-Agent sent on every request (FTB asks third-party
/// clients to identify themselves).
const USER_AGENT: &str = "StratusLauncher/0.1.0 (https://github.com/AlexbavGamer/stratus-launcher)";

/// Redirect policy for the API client (D-2): follow a redirect
/// only when it stays on HTTPS (or, in test/dev mode, on a
/// loopback `http://` URL), and stop after 10 hops.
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

/// FTB API client. Cheap to clone; the HTTP client is shared.
#[derive(Debug, Clone)]
pub struct FTBClient {
    client: reqwest::Client,
    base_url: String,
    allow_insecure: bool,
}

impl Default for FTBClient {
    fn default() -> Self {
        Self::new()
    }
}

impl FTBClient {
    /// Production constructor: official API, HTTPS only.
    pub fn new() -> Self {
        Self::with_options(FTB_API_BASE.to_string(), false)
    }

    /// Test/dev constructor with a custom base URL (e.g. a local
    /// fixture server). `allow_insecure` must be true for
    /// `http://` loopback URLs.
    pub fn with_options(base_url: String, allow_insecure: bool) -> Self {
        let client = reqwest::Client::builder()
            .user_agent(USER_AGENT)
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
            provider: "ftb".to_string(),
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
                provider: "ftb".to_string(),
                url: url.to_string(),
                message: e.to_string(),
            })?;
        self.read_json_response(response, url).await
    }

    async fn get_text(&self, url: &str) -> Result<String> {
        self.check_url(url)?;
        let response = self
            .client
            .get(url)
            .send()
            .await
            .map_err(|e| ModpackError::Network {
                provider: "ftb".to_string(),
                url: url.to_string(),
                message: e.to_string(),
            })?;
        let status = response.status();
        if status.as_u16() == 404 {
            return Err(ModpackError::NotFound(url.to_string()));
        }
        if status.as_u16() == 429 {
            return Err(ModpackError::Provider {
                provider: "ftb".to_string(),
                message: "FTB rate limit reached (HTTP 429) — try again later".to_string(),
            });
        }
        if !status.is_success() {
            return Err(ModpackError::Http {
                provider: "ftb".to_string(),
                url: url.to_string(),
                status: status.as_u16(),
            });
        }
        let bytes = read_capped_body(response, url).await?;
        String::from_utf8(bytes).map_err(|e| ModpackError::Provider {
            provider: "ftb".to_string(),
            message: format!("invalid UTF-8 response from {url}: {e}"),
        })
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
                provider: "ftb".to_string(),
                message: "FTB rate limit reached (HTTP 429) — try again later".to_string(),
            });
        }
        if !status.is_success() {
            return Err(ModpackError::Http {
                provider: "ftb".to_string(),
                url: url.to_string(),
                status: status.as_u16(),
            });
        }
        let bytes = read_capped_body(response, url).await?;
        serde_json::from_slice(&bytes).map_err(|e| ModpackError::Provider {
            provider: "ftb".to_string(),
            message: format!("invalid response from {url}: {e}"),
        })
    }

    async fn get_pack(&self, pack_id: u64) -> Result<FtbPack> {
        let url = format!("{}/public/modpack/{pack_id}", self.base_url);
        let response: FtbResponse<FtbPack> = self.get_json(&url).await?;
        response.into_data(&url)
    }

    /// Fetch the pack manifests for `ids` (one request each),
    /// skipping packs that fail to load instead of failing the
    /// whole search — a search must not die because one pack
    /// in the list is broken.
    async fn get_packs(&self, ids: &[u64]) -> Vec<FtbPack> {
        let mut packs = Vec::new();
        for id in ids {
            match self.get_pack(*id).await {
                Ok(pack) => packs.push(pack),
                Err(e) => {
                    tracing::warn!(provider = "ftb", pack_id = id, error = %e, "skipping pack in search results");
                }
            }
        }
        packs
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
            provider: "ftb".to_string(),
            message: format!(
                "response from {url} declares {len} bytes, over the {MAX_API_RESPONSE_BYTES} byte limit"
            ),
        });
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| ModpackError::Network {
        provider: "ftb".to_string(),
        url: url.to_string(),
        message: e.to_string(),
    })? {
        body.extend_from_slice(&chunk);
        if body.len() as u64 > MAX_API_RESPONSE_BYTES {
            return Err(ModpackError::Provider {
                provider: "ftb".to_string(),
                message: format!(
                    "response from {url} is over the {MAX_API_RESPONSE_BYTES} byte limit"
                ),
            });
        }
    }
    Ok(body)
}

/// Percent-encode a query value (same minimal encoder as
/// the Modrinth provider: the workspace reqwest build has no
/// `query` feature).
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

/// FTB responses carry a `status` field (`"success"` or
/// `"error"`) plus the payload directly (no `data` wrapper).
#[derive(Debug, Deserialize)]
struct FtbResponse<T> {
    #[serde(default)]
    status: String,
    #[serde(flatten)]
    payload: T,
}

impl<T> FtbResponse<T> {
    fn into_data(self, url: &str) -> Result<T> {
        if self.status != "success" {
            return Err(ModpackError::Provider {
                provider: "ftb".to_string(),
                message: format!("FTB API error (status '{}') for {url}", self.status),
            });
        }
        Ok(self.payload)
    }
}

#[derive(Debug, Deserialize)]
struct FtbPackList {
    #[serde(default)]
    packs: Vec<u64>,
}

#[derive(Debug, Deserialize)]
struct FtbSearchResult {
    #[serde(default)]
    packs: Vec<u64>,
    // CurseForge project ids matching the term — not FTB
    // packs, ignored.
    #[serde(default)]
    #[allow(dead_code)]
    curseforge: Vec<u64>,
}

#[derive(Debug, Deserialize)]
struct FtbPack {
    #[serde(default)]
    id: u64,
    #[serde(default)]
    name: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    installs: Option<u64>,
    #[serde(default)]
    art: Vec<FtbArt>,
    #[serde(default)]
    versions: Vec<FtbPackVersion>,
    /// `meta.isLegacy` marks the old packs carried over into
    /// the current API (e.g. FTB Revelation, id 35).
    #[serde(default)]
    meta: Option<FtbMeta>,
}

#[derive(Debug, Deserialize)]
struct FtbMeta {
    #[serde(rename = "isLegacy", default)]
    is_legacy: bool,
}

#[derive(Debug, Deserialize)]
struct FtbArt {
    #[serde(rename = "type", default)]
    art_type: String,
    #[serde(default)]
    url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct FtbPackVersion {
    #[serde(default)]
    id: u64,
    #[serde(default)]
    name: String,
    #[serde(default)]
    updated: Option<u64>,
    #[serde(default)]
    targets: Vec<FtbTarget>,
}

#[derive(Debug, Deserialize)]
struct FtbTarget {
    #[serde(default)]
    name: String,
    #[serde(default)]
    version: String,
    #[serde(rename = "type", default)]
    target_type: String,
}

fn loader_from_target_name(name: &str) -> Option<LoaderType> {
    match name.to_ascii_lowercase().as_str() {
        "forge" => Some(LoaderType::Forge),
        "neoforge" => Some(LoaderType::NeoForge),
        "fabric" => Some(LoaderType::Fabric),
        "quilt" => Some(LoaderType::Quilt),
        _ => None,
    }
}

fn targets_to_game_versions_and_loaders(targets: &[FtbTarget]) -> (Vec<String>, Vec<LoaderType>) {
    let mut game_versions = Vec::new();
    let mut loaders = Vec::new();
    for target in targets {
        if target.target_type == "game" && target.name == "minecraft" {
            if !game_versions.contains(&target.version) {
                game_versions.push(target.version.clone());
            }
        } else if target.target_type == "modloader"
            && let Some(loader) = loader_from_target_name(&target.name)
            && !loaders.contains(&loader)
        {
            loaders.push(loader);
        }
    }
    (game_versions, loaders)
}

fn pack_to_summary(pack: &FtbPack) -> ModpackSummary {
    let mut game_versions = Vec::new();
    let mut loaders = Vec::new();
    for version in &pack.versions {
        let (gvs, lds) = targets_to_game_versions_and_loaders(&version.targets);
        for gv in gvs {
            if !game_versions.contains(&gv) {
                game_versions.push(gv);
            }
        }
        for loader in lds {
            if !loaders.contains(&loader) {
                loaders.push(loader);
            }
        }
    }
    let icon_url = pack
        .art
        .iter()
        .find(|a| a.art_type == "square")
        .and_then(|a| a.url.clone());
    ModpackSummary {
        provider: ProviderKind::FTB,
        project_id: pack.id.to_string(),
        slug: None,
        name: pack.name.clone(),
        summary: pack.description.clone(),
        icon_url,
        downloads: pack.installs,
        game_versions,
        loaders,
        legacy: pack.meta.as_ref().is_some_and(|m| m.is_legacy),
    }
}

fn pack_version_to_version(pack: &FtbPack, version: &FtbPackVersion) -> ModpackVersion {
    let (game_versions, loaders) = targets_to_game_versions_and_loaders(&version.targets);
    ModpackVersion {
        provider: ProviderKind::FTB,
        project_id: pack.id.to_string(),
        version_id: version.id.to_string(),
        version_number: version.name.clone(),
        name: Some(version.name.clone()),
        game_versions,
        loaders,
        // FTB versions have no single archive; the files come
        // from the version manifest at install time.
        files: Vec::new(),
        date_published: version.updated.map(epoch_to_rfc3339),
    }
}

/// Format Unix epoch seconds as RFC 3339 UTC
/// (`2023-11-14T22:13:20Z`) — the shape `ModpackVersion`
/// promises and the mod updater parses (`parse_date` only
/// understands RFC 3339, so the old raw epoch string never
/// ordered anything). Pure std: this crate has no chrono
/// dependency. Civil-from-days is Howard Hinnant's algorithm.
fn epoch_to_rfc3339(epoch: u64) -> String {
    let epoch = epoch as i64;
    let days = epoch.div_euclid(86_400);
    let secs = epoch.rem_euclid(86_400);
    let (hour, minute, second) = (
        (secs / 3600) as u32,
        ((secs % 3600) / 60) as u32,
        (secs % 60) as u32,
    );
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}

#[async_trait]
impl ModpackProvider for FTBClient {
    fn kind(&self) -> ProviderKind {
        ProviderKind::FTB
    }

    fn is_configured(&self) -> bool {
        // Public API, no key.
        true
    }

    async fn search(&self, filters: &SearchFilters) -> Result<Vec<ModpackSummary>> {
        if filters.project_type == modpack_manager::ProjectKind::Mod {
            // FTB is modpack-only.
            return Ok(Vec::new());
        }
        let limit = filters.limit_or_default() as usize;
        let offset = filters.offset_or_default() as usize;
        let has_filters = filters.game_version.is_some() || filters.loader.is_some();
        // The public search endpoint takes only a max-results
        // count (no offset): ask for one page past the offset
        // and slice locally. `/all` returns every id, so the
        // same slice applies there. With game-version/loader
        // filters the page must be filled *after* filtering —
        // slicing first and then filtering used to return short
        // or empty pages when the first packs did not match —
        // so ask for more ids and fetch manifests until the
        // page is full (bounded by
        // `MAX_SEARCH_MANIFEST_FETCHES`).
        let fetch_limit = if has_filters {
            MAX_SEARCH_MANIFEST_FETCHES as u32
        } else {
            (limit + offset) as u32
        };
        let ids: Vec<u64> = if filters.query.trim().is_empty() {
            let url = format!("{}/public/modpack/all", self.base_url);
            let list: FtbResponse<FtbPackList> = self.get_json(&url).await?;
            list.into_data(&url)?.packs
        } else {
            let url = format!(
                "{}/public/modpack/search/{fetch_limit}?term={}",
                self.base_url,
                url_encode(filters.query.trim())
            );
            let response =
                self.client
                    .get(&url)
                    .send()
                    .await
                    .map_err(|e| ModpackError::Network {
                        provider: "ftb".to_string(),
                        url: url.clone(),
                        message: e.to_string(),
                    })?;
            let result: FtbResponse<FtbSearchResult> =
                self.read_json_response(response, &url).await?;
            result.into_data(&url)?.packs
        };
        // One manifest fetch per pack, in list order, until the
        // requested page is full (or the ids / fetch cap run
        // out). Packs that fail to load are skipped by
        // `get_packs`, never fatal to the search.
        let wanted = offset + limit;
        let mut matched: Vec<ModpackSummary> = Vec::new();
        let mut fetched = 0usize;
        for chunk in ids.chunks(20) {
            if matched.len() >= wanted || fetched >= MAX_SEARCH_MANIFEST_FETCHES {
                break;
            }
            let packs = self.get_packs(chunk).await;
            fetched += chunk.len();
            for pack in &packs {
                let summary = pack_to_summary(pack);
                if let Some(mc) = &filters.game_version
                    && !summary.game_versions.iter().any(|v| v == mc)
                {
                    continue;
                }
                if let Some(loader) = filters.loader
                    && !summary.loaders.contains(&loader)
                {
                    continue;
                }
                matched.push(summary);
                if matched.len() >= wanted {
                    break;
                }
            }
        }
        let results: Vec<ModpackSummary> = matched.into_iter().skip(offset).take(limit).collect();
        info!(
            provider = "ftb",
            query = %filters.query,
            results = results.len(),
            "modpacks searched"
        );
        Ok(results)
    }

    async fn get_project(&self, project_id: &str) -> Result<ModpackSummary> {
        let id: u64 = project_id.parse().map_err(|_| {
            ModpackError::NotFound(format!("FTB pack id is not numeric: '{project_id}'"))
        })?;
        let pack = self.get_pack(id).await?;
        Ok(pack_to_summary(&pack))
    }

    async fn get_versions(
        &self,
        project_id: &str,
        game_version: Option<&str>,
        loader: Option<LoaderType>,
    ) -> Result<Vec<ModpackVersion>> {
        let id: u64 = project_id.parse().map_err(|_| {
            ModpackError::NotFound(format!("FTB pack id is not numeric: '{project_id}'"))
        })?;
        let pack = self.get_pack(id).await?;
        let mut versions: Vec<&FtbPackVersion> = pack
            .versions
            .iter()
            .filter(|v| {
                let (gvs, lds) = targets_to_game_versions_and_loaders(&v.targets);
                if let Some(mc) = game_version
                    && !gvs.iter().any(|gv| gv == mc)
                {
                    return false;
                }
                if let Some(loader) = loader
                    && !lds.contains(&loader)
                {
                    return false;
                }
                true
            })
            .collect();
        // Newest first, as the trait promises: the API lists
        // versions oldest first (FTB Revelation 3.2.0 → 3.7.0),
        // so sort by `updated` descending (ties: id
        // descending) instead of trusting the API order.
        versions.sort_by(|a, b| {
            b.updated
                .unwrap_or(0)
                .cmp(&a.updated.unwrap_or(0))
                .then_with(|| b.id.cmp(&a.id))
        });
        Ok(versions
            .into_iter()
            .map(|v| pack_version_to_version(&pack, v))
            .collect())
    }

    async fn get_file(
        &self,
        _project_id: &str,
        _file_id: &str,
    ) -> Result<modpack_manager::ModpackFile> {
        Err(ModpackError::Unsupported(
            "FTB manifests carry direct download URLs; no per-file API call is needed".to_string(),
        ))
    }

    async fn install_manifest(&self, project_id: &str, version_id: &str) -> Result<InstallPlan> {
        let id: u64 = project_id.parse().map_err(|_| {
            ModpackError::NotFound(format!("FTB pack id is not numeric: '{project_id}'"))
        })?;
        let pack = self.get_pack(id).await?;
        let url = format!("{}/public/modpack/{id}/{version_id}", self.base_url);
        let text = self.get_text(&url).await?;
        let manifest = parse_ftb_version(&text, &pack.name)?;
        Ok(InstallPlan {
            manifest,
            overrides_archive: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// Tiny fixture server: serves `routes[path] = body` on
    /// loopback, answering 404 JSON for anything else. Loops
    /// accepts so one test can make several requests.
    struct FixtureServer {
        base_url: String,
    }

    impl FixtureServer {
        async fn start(routes: HashMap<String, String>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let routes = Arc::new(routes);
            tokio::spawn(async move {
                loop {
                    let Ok((mut socket, _)) = listener.accept().await else {
                        return;
                    };
                    let routes = Arc::clone(&routes);
                    tokio::spawn(async move {
                        let mut buf = [0u8; 8192];
                        let Ok(n) = socket.read(&mut buf).await else {
                            return;
                        };
                        let request = String::from_utf8_lossy(&buf[..n]).to_string();
                        let path = request
                            .split_whitespace()
                            .nth(1)
                            .unwrap_or("/")
                            .split('?')
                            .next()
                            .unwrap_or("/")
                            .to_string();
                        let (status, body) = match routes.get(&path) {
                            Some(body) => ("200 OK", body.clone()),
                            None => (
                                "404 Not Found",
                                r#"{"status":"error","message":"not found"}"#.to_string(),
                            ),
                        };
                        let response = format!(
                            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = socket.write_all(response.as_bytes()).await;
                    });
                }
            });
            Self {
                base_url: format!("http://127.0.0.1:{}", addr.port()),
            }
        }
    }

    fn client(server: &FixtureServer) -> FTBClient {
        FTBClient::with_options(server.base_url.clone(), true)
    }

    const PACK_JSON: &str = r#"{"status":"success","id":5,"name":"FTB Interactions","slug":"ftb-interactions",
        "description":"A pack","installs":152149,
        "art":[{"type":"square","url":"https://cdn.example.com/logo.png","width":512,"height":512}],
        "versions":[
            {"id":89,"name":"2.0.4","updated":1700000000,"targets":[
                {"name":"minecraft","version":"1.12.2","type":"game"},
                {"name":"forge","version":"14.23.5.2847","type":"modloader"}]},
            {"id":88,"name":"2.0.3","updated":1690000000,"targets":[
                {"name":"minecraft","version":"1.12.2","type":"game"},
                {"name":"forge","version":"14.23.5.2847","type":"modloader"}]}
        ]}"#;

    const VERSION_JSON: &str = r#"{"status":"success","id":89,"name":"2.0.4",
        "targets":[
            {"name":"minecraft","version":"1.12.2","type":"game"},
            {"name":"forge","version":"14.23.5.2847","type":"modloader"}],
        "files":[
            {"path":"./mods/","name":"jei.jar","url":"https://cdn.example.com/jei.jar","sha1":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","size":1234,"type":"mod"},
            {"path":"./config/","name":"jei.cfg","url":"https://cdn.example.com/jei.cfg","sha1":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","size":42,"type":"config"}
        ]}"#;

    fn routes() -> HashMap<String, String> {
        let mut routes = HashMap::new();
        routes.insert(
            "/public/modpack/all".to_string(),
            r#"{"status":"success","total":95,"packs":[5]}"#.to_string(),
        );
        routes.insert(
            "/public/modpack/search/20".to_string(),
            r#"{"status":"success","packs":[5],"curseforge":[1],"count":1}"#.to_string(),
        );
        routes.insert("/public/modpack/5".to_string(), PACK_JSON.to_string());
        routes.insert("/public/modpack/5/89".to_string(), VERSION_JSON.to_string());
        routes
    }

    #[tokio::test]
    async fn search_by_query_fetches_pack_manifests() {
        let server = FixtureServer::start(routes()).await;
        let results = client(&server)
            .search(&SearchFilters {
                query: "interactions".to_string(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].project_id, "5");
        assert_eq!(results[0].name, "FTB Interactions");
        assert_eq!(results[0].downloads, Some(152149));
        assert_eq!(
            results[0].icon_url.as_deref(),
            Some("https://cdn.example.com/logo.png")
        );
        assert_eq!(results[0].game_versions, vec!["1.12.2"]);
        assert_eq!(results[0].loaders, vec![LoaderType::Forge]);
    }

    #[tokio::test]
    async fn search_empty_query_uses_all_list() {
        let server = FixtureServer::start(routes()).await;
        let results = client(&server)
            .search(&SearchFilters::default())
            .await
            .unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].name, "FTB Interactions");
    }

    #[tokio::test]
    async fn search_skips_offset_results() {
        // The fixture lists a single pack id: offset 1 pages
        // past it, so the page is empty (and no manifest is
        // fetched for the skipped pack).
        let server = FixtureServer::start(routes()).await;
        let results = client(&server)
            .search(&SearchFilters {
                offset: Some(1),
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(results.is_empty());
    }

    #[tokio::test]
    async fn search_returns_empty_for_mod_projects() {
        let server = FixtureServer::start(routes()).await;
        let results = client(&server)
            .search(&SearchFilters {
                project_type: modpack_manager::ProjectKind::Mod,
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(results.is_empty());
    }

    #[tokio::test]
    async fn get_project_maps_pack() {
        let server = FixtureServer::start(routes()).await;
        let pack = client(&server).get_project("5").await.unwrap();
        assert_eq!(pack.name, "FTB Interactions");
        assert_eq!(pack.downloads, Some(152149));
    }

    #[tokio::test]
    async fn get_versions_lists_pack_versions() {
        let server = FixtureServer::start(routes()).await;
        let versions = client(&server).get_versions("5", None, None).await.unwrap();
        assert_eq!(versions.len(), 2);
        assert_eq!(versions[0].version_id, "89");
        assert_eq!(versions[0].version_number, "2.0.4");
        assert_eq!(versions[0].game_versions, vec!["1.12.2"]);
        assert_eq!(versions[0].loaders, vec![LoaderType::Forge]);
        let filtered = client(&server)
            .get_versions("5", Some("1.21.1"), None)
            .await
            .unwrap();
        assert!(filtered.is_empty());
    }

    #[tokio::test]
    async fn install_manifest_parses_version_manifest() {
        let server = FixtureServer::start(routes()).await;
        let plan = client(&server).install_manifest("5", "89").await.unwrap();
        assert_eq!(plan.manifest.name, "FTB Interactions");
        assert_eq!(plan.manifest.game_version, "1.12.2");
        assert_eq!(plan.manifest.files.len(), 2);
        assert_eq!(plan.manifest.files[0].path, "mods/jei.jar");
        assert!(plan.overrides_archive.is_none());
    }

    #[tokio::test]
    async fn unknown_pack_is_not_found() {
        let server = FixtureServer::start(routes()).await;
        assert!(matches!(
            client(&server).get_project("999").await,
            Err(ModpackError::NotFound(_))
        ));
    }

    #[tokio::test]
    async fn get_file_is_unsupported() {
        let client = FTBClient::new();
        assert!(matches!(
            client.get_file("1", "2").await,
            Err(ModpackError::Unsupported(_))
        ));
    }

    #[test]
    fn epoch_seconds_become_rfc3339() {
        assert_eq!(epoch_to_rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(epoch_to_rfc3339(1_700_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(epoch_to_rfc3339(1_586_743_471), "2020-04-13T02:04:31Z");
    }

    /// FTB Revelation (id 35) is a legacy pack in the live API:
    /// `meta.isLegacy: true`, versions with Forge targets, and
    /// a version manifest with the same shape as any other
    /// pack. The provider surfaces the flag and installs the
    /// pack like any other.
    #[tokio::test]
    async fn legacy_pack_is_listed_and_flagged() {
        let mut routes = HashMap::new();
        routes.insert(
            "/public/modpack/all".to_string(),
            r#"{"status":"success","total":1,"packs":[35]}"#.to_string(),
        );
        routes.insert(
            "/public/modpack/35".to_string(),
            r#"{"status":"success","id":35,"name":"FTB Revelation","description":"A pack",
                "installs":1049665,
                "art":[{"type":"square","url":"https://cdn.example.com/logo.png"}],
                "versions":[{"id":37,"name":"3.2.0","updated":1585743471,"targets":[
                    {"name":"minecraft","version":"1.12.2","type":"game"},
                    {"name":"forge","version":"14.23.5.2846","type":"modloader"}]}],
                "meta":{"isLegacy":true}}"#
                .to_string(),
        );
        let server = FixtureServer::start(routes).await;
        let results = client(&server)
            .search(&SearchFilters::default())
            .await
            .unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].name, "FTB Revelation");
        assert!(results[0].legacy);
        let versions = client(&server)
            .get_versions("35", None, None)
            .await
            .unwrap();
        assert_eq!(versions.len(), 1);
        assert_eq!(versions[0].version_number, "3.2.0");
        assert_eq!(versions[0].loaders, vec![LoaderType::Forge]);
        // The publish date is RFC 3339 now, so the updater can
        // parse it (the old raw epoch string never parsed).
        assert_eq!(
            versions[0].date_published.as_deref(),
            Some("2020-04-01T12:17:51Z")
        );
    }

    /// Regression: the live API lists versions oldest first
    /// (Revelation 3.2.0 → 3.7.0), but the trait promises
    /// newest first — sort by `updated` descending.
    #[tokio::test]
    async fn get_versions_is_newest_first() {
        let mut routes = HashMap::new();
        routes.insert(
            "/public/modpack/6".to_string(),
            r#"{"status":"success","id":6,"name":"Old First Pack","versions":[
                {"id":1,"name":"1.0","updated":1000000000,"targets":[
                    {"name":"minecraft","version":"1.12.2","type":"game"}]},
                {"id":2,"name":"2.0","updated":1700000000,"targets":[
                    {"name":"minecraft","version":"1.12.2","type":"game"}]}
            ]}"#
            .to_string(),
        );
        let server = FixtureServer::start(routes).await;
        let versions = client(&server).get_versions("6", None, None).await.unwrap();
        assert_eq!(versions.len(), 2);
        assert_eq!(versions[0].version_number, "2.0");
        assert_eq!(versions[1].version_number, "1.0");
        assert_eq!(
            versions[0].date_published.as_deref(),
            Some("2023-11-14T22:13:20Z")
        );
    }

    /// Regression: filtering used to happen *after* slicing the
    /// page, so a page whose first packs did not match came
    /// back short or empty even when later packs matched. The
    /// filter must fill the page first.
    #[tokio::test]
    async fn search_filter_fills_the_page() {
        let mut routes = HashMap::new();
        routes.insert(
            "/public/modpack/all".to_string(),
            r#"{"status":"success","total":2,"packs":[5,6]}"#.to_string(),
        );
        routes.insert(
            "/public/modpack/5".to_string(),
            r#"{"status":"success","id":5,"name":"Old Pack","versions":[
                {"id":89,"name":"1.0","updated":1700000000,"targets":[
                    {"name":"minecraft","version":"1.12.2","type":"game"},
                    {"name":"forge","version":"14.23.5.2847","type":"modloader"}]}
            ]}"#
            .to_string(),
        );
        routes.insert(
            "/public/modpack/6".to_string(),
            r#"{"status":"success","id":6,"name":"New Pack","versions":[
                {"id":90,"name":"1.0","updated":1700000000,"targets":[
                    {"name":"minecraft","version":"1.21.1","type":"game"},
                    {"name":"fabric","version":"0.16.9","type":"modloader"}]}
            ]}"#
            .to_string(),
        );
        let server = FixtureServer::start(routes).await;
        // Only pack 6 matches 1.21.1, and it is second in the
        // list: the old slice-then-filter code returned an
        // empty page here.
        let results = client(&server)
            .search(&SearchFilters {
                game_version: Some("1.21.1".to_string()),
                limit: Some(1),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].name, "New Pack");
        assert_eq!(results[0].loaders, vec![LoaderType::Fabric]);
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
            let body = r#"{"status":"error","message":"rate limited"}"#;
            let response = format!(
                "HTTP/1.1 429 Too Many Requests\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(response.as_bytes()).await;
        });
        let client = FTBClient::with_options(format!("http://127.0.0.1:{}", addr.port()), true);
        let err = client.search(&SearchFilters::default()).await.unwrap_err();
        assert!(
            matches!(err, ModpackError::Provider { ref message, .. } if message.contains("429")),
            "{err}"
        );
    }
}
