//! ATLauncher provider.
//!
//! Uses the public ATLauncher API v1 (`api.atlauncher.com`, no
//! key) exactly as documented at
//! <https://wiki.atlauncher.com/api-docs/v1/>:
//!
//! - `GET /v1/packs/full/public` — every public pack with its
//!   versions (`version`, `minecraft`, `published`). The v1
//!   REST API has **no search endpoint** and no icon or
//!   download-count fields, so search fetches this list and
//!   filters by name/description locally, and summaries carry
//!   no icon or download count (reported honestly, never
//!   invented). (Search *does* exist in the V2 GraphQL beta;
//!   the stable v1 list is used instead — see docs/07.)
//! - `GET /v1/pack/{safeName}` — one pack with its versions.
//! - `GET /v1/pack/{safeName}/{version}` — one version
//!   (only used to confirm the version exists; the install
//!   manifest comes from `Configs.json`).
//! - The install manifest is the pack's `Configs.json` from
//!   the ATLauncher download server
//!   (`download.nodecdn.net/containers/atl/packs/{safeName}/versions/{version}/Configs.json`),
//!   parsed by `modpack_manager::parse_atlauncher_configs`;
//!   the pack's configs ship as a separate `Configs.zip` from
//!   the same server (see `InstallPlan.overrides_archive`).
//!
//! Public reads need no key, but the docs require a valid
//! User-Agent (app name + contact info), so this client sends
//! one. The documented public rate limit is 60 req/min; this
//! client enforces it with a minimum 1 s interval between
//! requests (shared by every clone of the client) and retries
//! a 429 up to 3 times, honouring `Retry-After`. `get_file`
//! is unsupported by design: ATLauncher manifests carry direct
//! download URLs, so no per-file API call is ever needed.
//! Nothing here is copied from another launcher.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use modpack_manager::{
    ATLAUNCHER_DOWNLOAD_BASE, InstallPlan, ModpackError, ModpackProvider, ModpackSummary,
    ModpackVersion, ProviderKind, Result, SearchFilters, parse_atlauncher_configs,
};
use serde::Deserialize;
use tracing::{info, warn};

/// Official ATLauncher API base URL.
pub const ATLAUNCHER_API_BASE: &str = "https://api.atlauncher.com";

/// Maximum size of an API response body (D-3). ATLauncher
/// answers are small JSON documents; anything larger is not a
/// legitimate API response.
pub const MAX_API_RESPONSE_BYTES: u64 = 8 * 1024 * 1024;

/// Minimum interval between ATLauncher requests: the documented
/// public limit is 60 requests/minute, so one request per
/// second stays inside it with margin for clock skew.
pub const MIN_REQUEST_INTERVAL: Duration = Duration::from_secs(1);

/// How many times a 429 response is retried (after waiting out
/// `Retry-After`) before the request fails.
pub const MAX_429_RETRIES: u32 = 3;

/// Longest `Retry-After` wait honoured on a 429 (the API
/// normally answers in seconds; a longer ask is capped
/// instead of stalling the UI for minutes).
pub const MAX_RETRY_AFTER: Duration = Duration::from_secs(60);

/// Minimum interval between requests, shared by every clone
/// of the client: the limit is per launcher, not per client
/// instance, so clones must share one clock.
#[derive(Debug)]
struct RateLimiter {
    interval: Duration,
    next_allowed: tokio::sync::Mutex<std::time::Instant>,
}

impl RateLimiter {
    fn new(interval: Duration) -> Self {
        Self {
            interval,
            next_allowed: tokio::sync::Mutex::new(std::time::Instant::now()),
        }
    }

    /// Wait until the next request is allowed, then reserve the
    /// following slot. Sequential calls keep a steady cadence
    /// of at most one request per `interval`.
    async fn acquire(&self) {
        let mut next = self.next_allowed.lock().await;
        let now = std::time::Instant::now();
        if *next > now {
            tokio::time::sleep(*next - now).await;
        }
        *next = (*next).max(std::time::Instant::now()) + self.interval;
    }
}

/// User-Agent sent on every request. The ATLauncher API docs
/// require a valid User-Agent with app name and contact info.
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

/// ATLauncher API client. Cheap to clone; the HTTP client and
/// the rate limiter are shared.
#[derive(Debug, Clone)]
pub struct ATLauncherClient {
    client: reqwest::Client,
    base_url: String,
    download_base: String,
    allow_insecure: bool,
    rate_limiter: Arc<RateLimiter>,
}

impl Default for ATLauncherClient {
    fn default() -> Self {
        Self::new()
    }
}

impl ATLauncherClient {
    /// Production constructor: official API, HTTPS only.
    pub fn new() -> Self {
        Self::with_options(
            ATLAUNCHER_API_BASE.to_string(),
            ATLAUNCHER_DOWNLOAD_BASE.to_string(),
            false,
        )
    }

    /// Test/dev constructor with custom base URLs (e.g. a local
    /// fixture server). `allow_insecure` must be true for
    /// `http://` loopback URLs. Uses the default request
    /// interval (`MIN_REQUEST_INTERVAL`).
    pub fn with_options(base_url: String, download_base: String, allow_insecure: bool) -> Self {
        Self::with_rate_limit(
            base_url,
            download_base,
            allow_insecure,
            MIN_REQUEST_INTERVAL,
        )
    }

    /// Test/dev constructor with custom base URLs and a custom
    /// minimum interval between requests. Tests use a tiny
    /// interval so the suite stays fast; production uses
    /// `MIN_REQUEST_INTERVAL`.
    pub fn with_rate_limit(
        base_url: String,
        download_base: String,
        allow_insecure: bool,
        min_interval: Duration,
    ) -> Self {
        let client = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(std::time::Duration::from_secs(30))
            .redirect(redirect_policy(allow_insecure))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            client,
            base_url: base_url.trim_end_matches('/').to_string(),
            download_base: download_base.trim_end_matches('/').to_string(),
            allow_insecure,
            rate_limiter: Arc::new(RateLimiter::new(min_interval)),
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
            provider: "atlauncher".to_string(),
            url: url.to_string(),
            message: "refusing non-HTTPS url".to_string(),
        })
    }

    async fn get_json<T: serde::de::DeserializeOwned>(&self, url: &str) -> Result<T> {
        let response = self.send(url).await?;
        self.read_envelope_response(response, url).await
    }

    /// GET a JSON *document* that is not wrapped in the API
    /// envelope (the `Configs.json` file on the download
    /// server). Same status and size-cap handling as the
    /// envelope responses.
    async fn get_text(&self, url: &str) -> Result<String> {
        let response = self.send(url).await?;
        let status = response.status();
        if status.as_u16() == 404 {
            return Err(ModpackError::NotFound(url.to_string()));
        }
        if status.as_u16() == 429 {
            return Err(ModpackError::Provider {
                provider: "atlauncher".to_string(),
                message: "ATLauncher rate limit reached (HTTP 429) — try again later".to_string(),
            });
        }
        if !status.is_success() {
            return Err(ModpackError::Http {
                provider: "atlauncher".to_string(),
                url: url.to_string(),
                status: status.as_u16(),
            });
        }
        let bytes = read_capped_body(response, url).await?;
        String::from_utf8(bytes).map_err(|e| ModpackError::Provider {
            provider: "atlauncher".to_string(),
            message: format!("invalid UTF-8 response from {url}: {e}"),
        })
    }

    /// One GET, rate-limited and 429-aware: wait for the next
    /// allowed slot, send, and — on a 429 — wait out
    /// `Retry-After` (capped) and retry, up to
    /// `MAX_429_RETRIES` times. A 429 that survives the
    /// retries is returned for the caller to report honestly.
    async fn send(&self, url: &str) -> Result<reqwest::Response> {
        self.check_url(url)?;
        let mut attempts = 0;
        loop {
            self.rate_limiter.acquire().await;
            let response =
                self.client
                    .get(url)
                    .send()
                    .await
                    .map_err(|e| ModpackError::Network {
                        provider: "atlauncher".to_string(),
                        url: url.to_string(),
                        message: e.to_string(),
                    })?;
            if response.status().as_u16() == 429 && attempts < MAX_429_RETRIES {
                attempts += 1;
                let wait = retry_after(&response).unwrap_or(Duration::from_secs(1));
                let wait = wait.min(MAX_RETRY_AFTER);
                warn!(
                    provider = "atlauncher",
                    url = %url,
                    attempt = attempts,
                    wait_secs = wait.as_secs(),
                    "ATLauncher rate limited (429); retrying after Retry-After"
                );
                tokio::time::sleep(wait).await;
                continue;
            }
            return Ok(response);
        }
    }

    async fn read_envelope_response<T: serde::de::DeserializeOwned>(
        &self,
        response: reqwest::Response,
        url: &str,
    ) -> Result<T> {
        let status = response.status();
        if status.as_u16() == 404 {
            return Err(ModpackError::NotFound(url.to_string()));
        }
        if status.as_u16() == 429 {
            // Survived the retries in `send`: report the limit
            // honestly instead of a bare HTTP status.
            return Err(ModpackError::Provider {
                provider: "atlauncher".to_string(),
                message: "ATLauncher rate limit reached (HTTP 429) — try again later".to_string(),
            });
        }
        if !status.is_success() {
            return Err(ModpackError::Http {
                provider: "atlauncher".to_string(),
                url: url.to_string(),
                status: status.as_u16(),
            });
        }
        let bytes = read_capped_body(response, url).await?;
        let envelope: Envelope<T> =
            serde_json::from_slice(&bytes).map_err(|e| ModpackError::Provider {
                provider: "atlauncher".to_string(),
                message: format!("invalid response from {url}: {e}"),
            })?;
        if envelope.error || envelope.code != 200 {
            return Err(ModpackError::Provider {
                provider: "atlauncher".to_string(),
                message: format!(
                    "ATLauncher API error (code {}): {}",
                    envelope.code,
                    envelope.message.as_deref().unwrap_or("unknown error")
                ),
            });
        }
        envelope.data.ok_or_else(|| ModpackError::Provider {
            provider: "atlauncher".to_string(),
            message: format!("ATLauncher API returned no data for {url}"),
        })
    }

    async fn get_pack(&self, safe_name: &str) -> Result<AtlPack> {
        let url = format!("{}/v1/pack/{safe_name}", self.base_url);
        let pack: AtlPack = self.get_json(&url).await?;
        // A pack without a safe name cannot be identified or
        // installed — an incomplete response, not a pack.
        if pack.safe_name.trim().is_empty() {
            return Err(ModpackError::Provider {
                provider: "atlauncher".to_string(),
                message: format!("ATLauncher returned a pack without a safe name for {url}"),
            });
        }
        Ok(pack)
    }
}

/// `Retry-After` (seconds) from a 429 response, when the
/// header is present and parses. A date-valued header is not
/// honoured (the API sends seconds); the caller falls back to
/// a 1 s wait.
fn retry_after(response: &reqwest::Response) -> Option<Duration> {
    response
        .headers()
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()
        .map(Duration::from_secs)
}

/// Read a response body with a hard size cap (D-3): reject the
/// body as soon as it grows past [`MAX_API_RESPONSE_BYTES`]
/// instead of buffering an unbounded response in memory.
async fn read_capped_body(mut response: reqwest::Response, url: &str) -> Result<Vec<u8>> {
    if let Some(len) = response.content_length()
        && len > MAX_API_RESPONSE_BYTES
    {
        return Err(ModpackError::Provider {
            provider: "atlauncher".to_string(),
            message: format!(
                "response from {url} declares {len} bytes, over the {MAX_API_RESPONSE_BYTES} byte limit"
            ),
        });
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| ModpackError::Network {
        provider: "atlauncher".to_string(),
        url: url.to_string(),
        message: e.to_string(),
    })? {
        body.extend_from_slice(&chunk);
        if body.len() as u64 > MAX_API_RESPONSE_BYTES {
            return Err(ModpackError::Provider {
                provider: "atlauncher".to_string(),
                message: format!(
                    "response from {url} is over the {MAX_API_RESPONSE_BYTES} byte limit"
                ),
            });
        }
    }
    Ok(body)
}

/// The ATLauncher v1 envelope: every response carries
/// `error`, `code`, `message` and the payload in `data`.
#[derive(Debug, Deserialize)]
struct Envelope<T> {
    #[serde(default)]
    error: bool,
    #[serde(default)]
    code: u16,
    #[serde(default)]
    message: Option<String>,
    // No `#[serde(default)]` here: deriving Deserialize for
    // `Option<T>` with a default would require `T: Default`.
    data: Option<T>,
}

#[derive(Debug, Deserialize)]
struct AtlPack {
    #[serde(default)]
    name: String,
    #[serde(rename = "safeName", default)]
    safe_name: String,
    #[serde(default)]
    versions: Vec<AtlPackVersion>,
    #[serde(default)]
    description: Option<String>,
}

#[derive(Debug, Deserialize)]
struct AtlPackVersion {
    #[serde(default)]
    version: String,
    #[serde(default)]
    minecraft: Option<String>,
    /// `published` in the real v1 API is a Unix timestamp
    /// (integer seconds), not the ISO string the first fixtures
    /// assumed — the very first pack (`MoonQuest` 0.17.0,
    /// `published: 1394492435`) broke search with `invalid
    /// type: integer ..., expected a string`. Integers become
    /// RFC 3339 UTC strings (the shape the other providers
    /// return in `date_published`); strings pass through.
    #[serde(default, deserialize_with = "de_published")]
    published: Option<String>,
}

/// Deserialize `published` as either a Unix timestamp
/// (integer, the real v1 shape), a float timestamp, or an ISO
/// string.
fn de_published<'de, D>(deserializer: D) -> std::result::Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Raw {
        Int(i64),
        Float(f64),
        Str(String),
    }
    let raw = Option::<Raw>::deserialize(deserializer)?;
    Ok(match raw {
        None => None,
        Some(Raw::Int(epoch)) => Some(epoch_to_rfc3339(epoch)),
        Some(Raw::Float(epoch)) => Some(epoch_to_rfc3339(epoch as i64)),
        Some(Raw::Str(text)) => Some(text),
    })
}

/// Unix epoch seconds as RFC 3339 UTC (the shape the other
/// providers return in `date_published`); unparseable epochs
/// fall back to the raw number as a string.
fn epoch_to_rfc3339(epoch: i64) -> String {
    chrono::DateTime::from_timestamp(epoch, 0)
        .map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
        .unwrap_or_else(|| epoch.to_string())
}

fn pack_to_summary(pack: &AtlPack) -> ModpackSummary {
    let mut game_versions: Vec<String> = Vec::new();
    for version in &pack.versions {
        if let Some(mc) = &version.minecraft
            && !game_versions.contains(mc)
        {
            game_versions.push(mc.clone());
        }
    }
    ModpackSummary {
        provider: ProviderKind::ATLauncher,
        project_id: pack.safe_name.clone(),
        slug: Some(pack.safe_name.clone()),
        // A pack without a display name still has its safe
        // name (validated non-empty by `get_pack` for single
        // packs; search skips nameless packs before this).
        name: if pack.name.trim().is_empty() {
            pack.safe_name.clone()
        } else {
            pack.name.clone()
        },
        summary: pack.description.clone(),
        // The v1 API publishes no icon and no download count.
        icon_url: None,
        downloads: None,
        game_versions,
        // The loader is only known from Configs.json at
        // install time, not from the pack listing.
        loaders: Vec::new(),
        legacy: false,
    }
}

fn pack_version_to_version(pack: &AtlPack, version: &AtlPackVersion) -> ModpackVersion {
    ModpackVersion {
        provider: ProviderKind::ATLauncher,
        project_id: pack.safe_name.clone(),
        version_id: version.version.clone(),
        version_number: version.version.clone(),
        name: Some(version.version.clone()),
        game_versions: version
            .minecraft
            .clone()
            .map(|mc| vec![mc])
            .unwrap_or_default(),
        // The loader is only known from Configs.json at
        // install time.
        loaders: Vec::new(),
        // ATLauncher versions have no single archive; the
        // files come from Configs.json at install time.
        files: Vec::new(),
        date_published: version.published.clone(),
    }
}

#[async_trait]
impl ModpackProvider for ATLauncherClient {
    fn kind(&self) -> ProviderKind {
        ProviderKind::ATLauncher
    }

    fn is_configured(&self) -> bool {
        // Public API, no key.
        true
    }

    async fn search(&self, filters: &SearchFilters) -> Result<Vec<ModpackSummary>> {
        if filters.project_type == modpack_manager::ProjectKind::Mod {
            // ATLauncher is modpack-only.
            return Ok(Vec::new());
        }
        let url = format!("{}/v1/packs/full/public", self.base_url);
        let packs: Vec<AtlPack> = self.get_json(&url).await?;
        let query = filters.query.trim().to_ascii_lowercase();
        let tokens: Vec<&str> = query.split_whitespace().collect();
        let limit = filters.limit_or_default() as usize;
        let offset = filters.offset_or_default() as usize;
        // The v1 API has no search endpoint: filter locally.
        // Every query token must match (token-AND, so "resonant
        // rise" and "rise resonant" both find Resonant Rise),
        // against name, safe name and description. A pack
        // without a safe name cannot be identified or installed,
        // so it is skipped instead of surfacing with an empty
        // project id. Name matches rank before
        // description-only matches; the API order is kept
        // inside each group.
        let mut ranked: Vec<(bool, ModpackSummary)> = packs
            .iter()
            .filter(|pack| {
                if pack.safe_name.trim().is_empty() {
                    return false;
                }
                if !tokens.is_empty() {
                    let haystack = format!(
                        "{} {} {}",
                        pack.name,
                        pack.safe_name,
                        pack.description.as_deref().unwrap_or("")
                    )
                    .to_ascii_lowercase();
                    if !tokens.iter().all(|token| haystack.contains(token)) {
                        return false;
                    }
                }
                if let Some(mc) = &filters.game_version
                    && !pack
                        .versions
                        .iter()
                        .any(|v| v.minecraft.as_deref() == Some(mc.as_str()))
                {
                    return false;
                }
                true
            })
            .map(|pack| {
                let name_matches = tokens.iter().all(|token| {
                    format!("{} {}", pack.name, pack.safe_name)
                        .to_ascii_lowercase()
                        .contains(token)
                });
                (name_matches, pack_to_summary(pack))
            })
            .collect();
        ranked.sort_by_key(|(name_matches, _)| !name_matches);
        let results: Vec<ModpackSummary> = ranked
            .into_iter()
            .map(|(_, summary)| summary)
            .skip(offset)
            .take(limit)
            .collect();
        info!(
            provider = "atlauncher",
            query = %filters.query,
            results = results.len(),
            "modpacks searched"
        );
        Ok(results)
    }

    async fn get_project(&self, project_id: &str) -> Result<ModpackSummary> {
        let pack = self.get_pack(project_id).await?;
        Ok(pack_to_summary(&pack))
    }

    async fn get_versions(
        &self,
        project_id: &str,
        game_version: Option<&str>,
        _loader: Option<launcher_core::LoaderType>,
    ) -> Result<Vec<ModpackVersion>> {
        // The loader filter is ignored: the loader of an
        // ATLauncher version is only known from its
        // Configs.json, fetched at install time.
        let pack = self.get_pack(project_id).await?;
        Ok(pack
            .versions
            .iter()
            .filter(|v| {
                // A version without a version string cannot be
                // identified or installed — an incomplete
                // response, not a version.
                if v.version.trim().is_empty() {
                    return false;
                }
                game_version.is_none_or(|mc| v.minecraft.as_deref() == Some(mc))
            })
            .map(|v| pack_version_to_version(&pack, v))
            .collect())
    }

    async fn get_file(
        &self,
        _project_id: &str,
        _file_id: &str,
    ) -> Result<modpack_manager::ModpackFile> {
        Err(ModpackError::Unsupported(
            "ATLauncher manifests carry direct download URLs; no per-file API call is needed"
                .to_string(),
        ))
    }

    async fn install_manifest(&self, project_id: &str, version_id: &str) -> Result<InstallPlan> {
        let pack = self.get_pack(project_id).await?;
        let configs_url = format!(
            "{}/packs/{project_id}/versions/{version_id}/Configs.json",
            self.download_base
        );
        let text = self.get_text(&configs_url).await?;
        let (manifest, overrides_archive) =
            parse_atlauncher_configs(&text, project_id, &pack.name)?;
        if manifest.version.as_deref() != Some(version_id) {
            warn!(
                provider = "atlauncher",
                pack = %project_id,
                requested = %version_id,
                manifest_version = ?manifest.version,
                "Configs.json version differs from the requested version"
            );
        }
        Ok(InstallPlan {
            manifest,
            overrides_archive,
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
                                r#"{"error":true,"code":404,"message":"not found","data":null}"#
                                    .to_string(),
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

    fn client(server: &FixtureServer) -> ATLauncherClient {
        // A 1 ms interval keeps the suite fast; the limiter
        // itself is tested separately with a real interval.
        ATLauncherClient::with_rate_limit(
            server.base_url.clone(),
            server.base_url.clone(),
            true,
            Duration::from_millis(1),
        )
    }

    const PACKS_JSON: &str = r#"{"error":false,"code":200,"message":null,"data":[
        {"id":1,"name":"Resonant Rise","safeName":"ResonantRise","type":"public",
         "description":"A kitchen sink pack","versions":[
            {"version":"5.0.0-pre.3","minecraft":"1.12.2","published":1394492435},
            {"version":"4.0.0","minecraft":"1.12.2","published":1393246055}]},
        {"id":2,"name":"Crazy Craft","safeName":"CrazyCraft","type":"public",
         "description":"Chaos","versions":[
            {"version":"4.0.0","minecraft":"1.12.2","published":1388534400}]}
    ]}"#;

    const PACK_JSON: &str = r#"{"error":false,"code":200,"message":null,"data":
        {"id":1,"name":"Resonant Rise","safeName":"ResonantRise","type":"public",
         "description":"A kitchen sink pack","versions":[
            {"version":"5.0.0-pre.3","minecraft":"1.12.2","published":1394492435},
            {"version":"4.0.0","minecraft":"1.12.2","published":1393246055}]}
    }"#;

    const CONFIGS_JSON: &str = r#"{
        "version": "5.0.0-pre.3",
        "minecraft": "1.12.2",
        "loader": {"type": "forge", "metadata": {"version": "14.23.5.2847"}},
        "mods": [
            {"name": "jei", "url": "packs/ResonantRise/files/5.x/jei.jar", "file": "jei.jar", "download": "server", "md5": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "filesize": 1234, "type": "mods"}
        ],
        "configs": {"filesize": 15300039, "sha1": "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee"}
    }"#;

    fn routes() -> HashMap<String, String> {
        let mut routes = HashMap::new();
        routes.insert("/v1/packs/full/public".to_string(), PACKS_JSON.to_string());
        routes.insert("/v1/pack/ResonantRise".to_string(), PACK_JSON.to_string());
        routes.insert(
            "/packs/ResonantRise/versions/5.0.0-pre.3/Configs.json".to_string(),
            CONFIGS_JSON.to_string(),
        );
        routes
    }

    #[tokio::test]
    async fn search_filters_by_query_locally() {
        let server = FixtureServer::start(routes()).await;
        let results = client(&server)
            .search(&SearchFilters {
                query: "resonant".to_string(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].project_id, "ResonantRise");
        assert_eq!(results[0].name, "Resonant Rise");
        // No icon or download count in the v1 API.
        assert!(results[0].icon_url.is_none());
        assert!(results[0].downloads.is_none());
        assert_eq!(results[0].game_versions, vec!["1.12.2"]);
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
    async fn search_slices_by_offset_and_limit() {
        // The v1 API has no pagination: page 2 of size 1
        // skips the first pack (Resonant Rise) and returns
        // the second (Crazy Craft).
        let server = FixtureServer::start(routes()).await;
        let results = client(&server)
            .search(&SearchFilters {
                limit: Some(1),
                offset: Some(1),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].name, "Crazy Craft");
    }

    #[tokio::test]
    async fn get_project_maps_pack() {
        let server = FixtureServer::start(routes()).await;
        let pack = client(&server).get_project("ResonantRise").await.unwrap();
        assert_eq!(pack.name, "Resonant Rise");
        assert_eq!(pack.slug.as_deref(), Some("ResonantRise"));
        assert_eq!(pack.game_versions, vec!["1.12.2"]);
    }

    #[tokio::test]
    async fn get_versions_lists_pack_versions() {
        let server = FixtureServer::start(routes()).await;
        let versions = client(&server)
            .get_versions("ResonantRise", None, None)
            .await
            .unwrap();
        assert_eq!(versions.len(), 2);
        assert_eq!(versions[0].version_id, "5.0.0-pre.3");
        assert_eq!(versions[0].game_versions, vec!["1.12.2"]);
        assert!(versions[0].files.is_empty());
        let filtered = client(&server)
            .get_versions("ResonantRise", Some("1.21.1"), None)
            .await
            .unwrap();
        assert!(filtered.is_empty());
    }

    /// Regression: the real v1 API sends `published` as a Unix
    /// timestamp (integer), not the ISO string the first
    /// fixtures assumed — the first pack in the real list
    /// (`MoonQuest` 0.17.0, `published: 1394492435`) failed
    /// search with `invalid type: integer ..., expected a
    /// string`. Integers become RFC 3339 UTC strings.
    #[tokio::test]
    async fn published_integer_timestamp_becomes_rfc3339() {
        let mut routes = HashMap::new();
        routes.insert(
            "/v1/pack/MoonQuest".to_string(),
            r#"{"error":false,"code":200,"message":null,"data":
                {"id":1,"name":"MoonQuest","safeName":"MoonQuest","type":"public",
                 "description":"Questing","versions":[
                    {"version":"0.17.0","minecraft":"1.6.4","published":1394492435},
                    {"version":"0.16.0","minecraft":"1.6.4","published":1393246055}]}
            }"#
            .to_string(),
        );
        let server = FixtureServer::start(routes).await;
        let versions = client(&server)
            .get_versions("MoonQuest", None, None)
            .await
            .unwrap();
        assert_eq!(versions.len(), 2);
        assert_eq!(
            versions[0].date_published.as_deref(),
            Some("2014-03-10T23:00:35Z")
        );
        assert_eq!(
            versions[1].date_published.as_deref(),
            Some("2014-02-24T12:47:35Z")
        );
    }

    #[tokio::test]
    async fn published_string_passes_through() {
        let mut routes = HashMap::new();
        routes.insert(
            "/v1/pack/ResonantRise".to_string(),
            r#"{"error":false,"code":200,"message":null,"data":
                {"id":1,"name":"Resonant Rise","safeName":"ResonantRise","type":"public",
                 "description":"A kitchen sink pack","versions":[
                    {"version":"5.0.0-pre.3","minecraft":"1.12.2","published":"2024-01-02T00:00:00Z"}]}
            }"#
            .to_string(),
        );
        let server = FixtureServer::start(routes).await;
        let versions = client(&server)
            .get_versions("ResonantRise", None, None)
            .await
            .unwrap();
        assert_eq!(
            versions[0].date_published.as_deref(),
            Some("2024-01-02T00:00:00Z")
        );
    }

    #[tokio::test]
    async fn install_manifest_parses_configs_json() {
        let server = FixtureServer::start(routes()).await;
        let plan = client(&server)
            .install_manifest("ResonantRise", "5.0.0-pre.3")
            .await
            .unwrap();
        assert_eq!(plan.manifest.name, "Resonant Rise");
        assert_eq!(plan.manifest.game_version, "1.12.2");
        assert_eq!(plan.manifest.files.len(), 1);
        assert_eq!(plan.manifest.files[0].path, "mods/jei.jar");
        let archive = plan.overrides_archive.expect("Configs.zip archive");
        assert!(archive.url.ends_with("/Configs.zip"));
        assert_eq!(archive.size, Some(15300039));
    }

    #[tokio::test]
    async fn unknown_pack_is_not_found() {
        let server = FixtureServer::start(routes()).await;
        assert!(matches!(
            client(&server).get_project("Nope").await,
            Err(ModpackError::NotFound(_))
        ));
    }

    #[tokio::test]
    async fn get_file_is_unsupported() {
        let client = ATLauncherClient::new();
        assert!(matches!(
            client.get_file("1", "2").await,
            Err(ModpackError::Unsupported(_))
        ));
    }

    #[tokio::test]
    async fn search_matches_tokens_and_safe_name() {
        // Token-AND: "rise resonant" finds Resonant Rise even
        // though the words are out of order, and the safe name
        // is searchable too ("crazycraft" matches Crazy Craft).
        let server = FixtureServer::start(routes()).await;
        let results = client(&server)
            .search(&SearchFilters {
                query: "rise resonant".to_string(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].project_id, "ResonantRise");
        let results = client(&server)
            .search(&SearchFilters {
                query: "crazycraft".to_string(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].name, "Crazy Craft");
        // Every token must match: "resonant chaos" matches
        // nothing (no pack has both words).
        let results = client(&server)
            .search(&SearchFilters {
                query: "resonant chaos".to_string(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(results.is_empty());
    }

    #[tokio::test]
    async fn search_skips_packs_without_safe_name() {
        // A pack without a safe name cannot be identified or
        // installed — an incomplete response must not surface
        // with an empty project id.
        let mut routes = HashMap::new();
        routes.insert(
            "/v1/packs/full/public".to_string(),
            r#"{"error":false,"code":200,"message":null,"data":[
                {"id":1,"name":"Nameless","safeName":"","type":"public","description":"No safe name","versions":[]},
                {"id":2,"name":"Resonant Rise","safeName":"ResonantRise","type":"public","description":"A kitchen sink pack","versions":[]}
            ]}"#
            .to_string(),
        );
        let server = FixtureServer::start(routes).await;
        let results = client(&server)
            .search(&SearchFilters::default())
            .await
            .unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].project_id, "ResonantRise");
    }

    #[tokio::test]
    async fn get_versions_skips_empty_versions() {
        // A version entry without a version string is an
        // incomplete response, not a version.
        let mut routes = HashMap::new();
        routes.insert(
            "/v1/pack/ResonantRise".to_string(),
            r#"{"error":false,"code":200,"message":null,"data":
                {"id":1,"name":"Resonant Rise","safeName":"ResonantRise","type":"public",
                 "description":"A kitchen sink pack","versions":[
                    {"version":"","minecraft":"1.12.2","published":1394492435},
                    {"version":"4.0.0","minecraft":"1.12.2","published":1393246055}]}
            }"#
            .to_string(),
        );
        let server = FixtureServer::start(routes).await;
        let versions = client(&server)
            .get_versions("ResonantRise", None, None)
            .await
            .unwrap();
        assert_eq!(versions.len(), 1);
        assert_eq!(versions[0].version_id, "4.0.0");
    }

    #[tokio::test]
    async fn published_float_timestamp_becomes_rfc3339() {
        let mut routes = HashMap::new();
        routes.insert(
            "/v1/pack/ResonantRise".to_string(),
            r#"{"error":false,"code":200,"message":null,"data":
                {"id":1,"name":"Resonant Rise","safeName":"ResonantRise","type":"public",
                 "description":"A kitchen sink pack","versions":[
                    {"version":"5.0.0","minecraft":"1.12.2","published":1394492435.0}]}
            }"#
            .to_string(),
        );
        let server = FixtureServer::start(routes).await;
        let versions = client(&server)
            .get_versions("ResonantRise", None, None)
            .await
            .unwrap();
        assert_eq!(
            versions[0].date_published.as_deref(),
            Some("2014-03-10T23:00:35Z")
        );
    }

    #[tokio::test]
    async fn rate_limiter_spaces_requests() {
        // Two sequential searches with a 250 ms interval must
        // take at least ~200 ms (margin for scheduler slop).
        let server = FixtureServer::start(routes()).await;
        let client = ATLauncherClient::with_rate_limit(
            server.base_url.clone(),
            server.base_url.clone(),
            true,
            Duration::from_millis(250),
        );
        let start = std::time::Instant::now();
        client.search(&SearchFilters::default()).await.unwrap();
        client.search(&SearchFilters::default()).await.unwrap();
        assert!(
            start.elapsed() >= Duration::from_millis(200),
            "two searches took {:?}, the limiter did not space them",
            start.elapsed()
        );
    }

    #[tokio::test]
    async fn rate_limit_429_retries_after_retry_after() {
        // The first request answers 429 with `Retry-After: 0`;
        // the client retries once and succeeds.
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(AtomicUsize::new(0));
        let seen_clone = Arc::clone(&seen);
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let seen = Arc::clone(&seen_clone);
                tokio::spawn(async move {
                    let mut buf = [0u8; 8192];
                    let Ok(_) = socket.read(&mut buf).await else {
                        return;
                    };
                    let n = seen.fetch_add(1, Ordering::SeqCst) + 1;
                    let (status, headers, body) = if n == 1 {
                        (
                            "429 Too Many Requests",
                            "Retry-After: 0\r\n",
                            r#"{"error":true,"code":429,"message":"slow down","data":null}"#,
                        )
                    } else {
                        ("200 OK", "", PACKS_JSON)
                    };
                    let response = format!(
                        "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                });
            }
        });
        let client = ATLauncherClient::with_rate_limit(
            format!("http://127.0.0.1:{}", addr.port()),
            format!("http://127.0.0.1:{}", addr.port()),
            true,
            Duration::from_millis(1),
        );
        let results = client.search(&SearchFilters::default()).await.unwrap();
        assert_eq!(results.len(), 2);
        assert_eq!(seen.load(Ordering::SeqCst), 2);
    }
}
