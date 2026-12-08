//! Technic provider.
//!
//! Uses two public APIs (no key), exactly as documented and
//! as used by the Platform itself:
//!
//! - **Technic Platform API** (`api.technicpack.net`) — pack
//!   metadata. A `?build=` query parameter is **mandatory**
//!   (a bare request returns 401); this client sends
//!   `build=stratus-launcher`:
//!   - `GET /modpack/{slug}?build=` — one pack
//!     (`displayName`, `description`, `minecraft`, `version`,
//!     `installs`, `runs`, `icon`/`logo`/`background`, `solder`
//!     — the Solder base URL — and `url`, a direct single-zip
//!     URL for packs without Solder).
//!   - `GET /search?build=&q=` — packs matching a query
//!     (items carry only `id`, `name`, `slug`, `url`,
//!     `iconUrl` — no description or install counts).
//!   - `GET /trending?build=` — the browse list, used when
//!     the query is empty (same item shape as search).
//! - **Solder** (per-pack, docs at
//!   <https://docs.solder.io/api/read/modpacks/> and
//!   <https://docs.solder.io/api/read/builds/>) — versions and
//!   files, at the `solder` URL the Platform pack reports
//!   (default `https://solder.technicpack.net/api/`):
//!   - `GET {solder}/modpack/{slug}` — `recommended`,
//!     `latest`, `builds[]` (oldest first — this client
//!     reverses them so versions come newest first).
//!   - `GET {solder}/modpack/{slug}/{version}` — the
//!     build object (`minecraft`, `forge`, `mods[]` with per
//!     -mod ZIP `url` + `md5` + `filesize`), parsed by
//!     `modpack_manager::parse_technic_build`.
//!
//! `get_file` is unsupported by design: Solder manifests
//! carry direct download URLs, so no per-file API call is
//! ever needed.
//!
//! **Single-zip packs** (no Solder, `url` set) have one
//! version — the pack's `version` — whose install is the zip
//! itself, extracted over the game directory. The Platform
//! API reports no loader for these packs, so the loader used
//! to be unknown and the instance launched as Vanilla with
//! the pack's mods ignored — the `bin/modpack.jar` inside
//! the zip sat unused. The loader is now identified from the
//! zip itself (`modpack_manager::inspect_technic_zip_file`):
//! `bin/modpack.jar` is the Forge jar (the version comes
//! from the installer jar's `install_profile.json` when
//! present; a universal jar ≤1.12.2 carries no version, so
//! only the Forge kind is known) and `bin/version.json` is
//! the Fabric case (loader, main class and arguments). The
//! inspection runs after the archive is downloaded, in the
//! import preparation — see `inspect_technic_zip_file`.
//! Nothing here is copied from another launcher.

use async_trait::async_trait;
use modpack_manager::{
    InstallArchive, InstallPlan, ModpackError, ModpackProvider, ModpackSummary, ModpackVersion,
    ProviderKind, Result, SearchFilters, parse_technic_build,
};
use serde::Deserialize;
use tracing::info;

/// Official Technic Platform API base URL.
pub const TECHNIC_API_BASE: &str = "https://api.technicpack.net";

/// The `build` identifier sent on every Platform request.
/// The Platform requires it (a request without it is
/// rejected with 401); it identifies the calling launcher.
pub const TECHNIC_BUILD: &str = "stratus-launcher";

/// Maximum size of an API response body (D-3). Technic
/// answers are small JSON documents; anything larger is not a
/// legitimate API response.
pub const MAX_API_RESPONSE_BYTES: u64 = 8 * 1024 * 1024;

/// User-Agent sent on every request.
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

/// Technic API client. Cheap to clone; the HTTP client is shared.
#[derive(Debug, Clone)]
pub struct TechnicClient {
    client: reqwest::Client,
    base_url: String,
    allow_insecure: bool,
}

impl Default for TechnicClient {
    fn default() -> Self {
        Self::new()
    }
}

impl TechnicClient {
    /// Production constructor: official API, HTTPS only.
    pub fn new() -> Self {
        Self::with_options(TECHNIC_API_BASE.to_string(), false)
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
        if self.allow_insecure {
            // Loopback `http://` is the test exception (local
            // fixture servers have no TLS) — but the host must
            // be exactly a loopback host. A plain prefix match
            // would also accept `http://127.0.0.1.evil.com/...`:
            // plain HTTP to an attacker host.
            if let Ok(parsed) = reqwest::Url::parse(url) {
                if parsed.scheme() == "http"
                    && matches!(
                        parsed.host_str(),
                        Some("127.0.0.1") | Some("localhost") | Some("[::1]")
                    )
                {
                    return Ok(());
                }
            }
        }
        Err(ModpackError::Network {
            provider: "technic".to_string(),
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
                provider: "technic".to_string(),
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
                provider: "technic".to_string(),
                url: url.to_string(),
                message: e.to_string(),
            })?;
        let status = response.status();
        if status.as_u16() == 404 {
            return Err(ModpackError::NotFound(url.to_string()));
        }
        if status.as_u16() == 429 {
            return Err(ModpackError::Provider {
                provider: "technic".to_string(),
                message: "Technic rate limit reached (HTTP 429) — try again later".to_string(),
            });
        }
        if !status.is_success() {
            return Err(ModpackError::Http {
                provider: "technic".to_string(),
                url: url.to_string(),
                status: status.as_u16(),
            });
        }
        let bytes = read_capped_body(response, url).await?;
        String::from_utf8(bytes).map_err(|e| ModpackError::Provider {
            provider: "technic".to_string(),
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
                provider: "technic".to_string(),
                message: "Technic rate limit reached (HTTP 429) — try again later".to_string(),
            });
        }
        if !status.is_success() {
            return Err(ModpackError::Http {
                provider: "technic".to_string(),
                url: url.to_string(),
                status: status.as_u16(),
            });
        }
        let bytes = read_capped_body(response, url).await?;
        serde_json::from_slice(&bytes).map_err(|e| ModpackError::Provider {
            provider: "technic".to_string(),
            message: format!("invalid response from {url}: {e}"),
        })
    }

    async fn get_pack(&self, slug: &str) -> Result<TechnicPack> {
        let url = format!("{}/modpack/{slug}?build={TECHNIC_BUILD}", self.base_url);
        let response = self
            .client
            .get(&url)
            .send()
            .await
            .map_err(|e| ModpackError::Network {
                provider: "technic".to_string(),
                url: url.clone(),
                message: e.to_string(),
            })?;
        self.read_json_response(response, &url).await
    }

    /// Solder builds for a pack, newest first. The Solder API
    /// lists builds oldest first.
    async fn get_solder_builds(&self, solder_base: &str, slug: &str) -> Result<Vec<String>> {
        let base = solder_base.trim_end_matches('/');
        let url = format!("{base}/modpack/{slug}");
        let response: SolderPack = self.get_json(&url).await?;
        let mut builds = response.builds;
        builds.reverse();
        Ok(builds)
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
            provider: "technic".to_string(),
            message: format!(
                "response from {url} declares {len} bytes, over the {MAX_API_RESPONSE_BYTES} byte limit"
            ),
        });
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| ModpackError::Network {
        provider: "technic".to_string(),
        url: url.to_string(),
        message: e.to_string(),
    })? {
        body.extend_from_slice(&chunk);
        if body.len() as u64 > MAX_API_RESPONSE_BYTES {
            return Err(ModpackError::Provider {
                provider: "technic".to_string(),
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

#[derive(Debug, Deserialize)]
struct TechnicPack {
    #[serde(default)]
    name: String,
    #[serde(rename = "displayName", default)]
    display_name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    minecraft: Option<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    installs: Option<u64>,
    #[serde(default)]
    icon: Option<TechnicImage>,
    #[serde(default)]
    solder: Option<String>,
    /// Direct single-zip URL for packs without Solder
    /// (`null` for Solder packs).
    #[serde(default)]
    url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TechnicImage {
    #[serde(default)]
    url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TechnicSearchResponse {
    #[serde(default)]
    modpacks: Vec<TechnicSearchItem>,
}

#[derive(Debug, Deserialize)]
struct TechnicSearchItem {
    #[serde(default)]
    name: String,
    #[serde(default)]
    slug: Option<String>,
    #[serde(rename = "iconUrl", default)]
    icon_url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SolderPack {
    #[serde(default)]
    builds: Vec<String>,
}

fn pack_to_summary(pack: &TechnicPack) -> ModpackSummary {
    ModpackSummary {
        provider: ProviderKind::Technic,
        project_id: pack.name.clone(),
        slug: Some(pack.name.clone()),
        name: pack
            .display_name
            .clone()
            .unwrap_or_else(|| pack.name.clone()),
        summary: pack.description.clone(),
        icon_url: pack.icon.as_ref().and_then(|i| i.url.clone()),
        downloads: pack.installs,
        game_versions: pack
            .minecraft
            .clone()
            .map(|mc| vec![mc])
            .unwrap_or_default(),
        // The loader is only known from the Solder build at
        // install time.
        loaders: Vec::new(),
        legacy: false,
    }
}

#[async_trait]
impl ModpackProvider for TechnicClient {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Technic
    }

    fn is_configured(&self) -> bool {
        // Public API, no key.
        true
    }

    async fn search(&self, filters: &SearchFilters) -> Result<Vec<ModpackSummary>> {
        if filters.project_type == modpack_manager::ProjectKind::Mod {
            // Technic is modpack-only.
            return Ok(Vec::new());
        }
        let query = filters.query.trim();
        let limit = filters.limit_or_default() as usize;
        let offset = filters.offset_or_default() as usize;
        let response: TechnicSearchResponse = if query.is_empty() {
            let url = format!("{}/trending?build={TECHNIC_BUILD}", self.base_url);
            let response =
                self.client
                    .get(&url)
                    .send()
                    .await
                    .map_err(|e| ModpackError::Network {
                        provider: "technic".to_string(),
                        url: url.clone(),
                        message: e.to_string(),
                    })?;
            self.read_json_response(response, &url).await?
        } else {
            let url = format!(
                "{}/search?build={TECHNIC_BUILD}&q={}",
                self.base_url,
                url_encode(query)
            );
            let response =
                self.client
                    .get(&url)
                    .send()
                    .await
                    .map_err(|e| ModpackError::Network {
                        provider: "technic".to_string(),
                        url: url.clone(),
                        message: e.to_string(),
                    })?;
            self.read_json_response(response, &url).await?
        };
        // Search/trending items carry no Minecraft version or
        // loader, so game_version/loader filters cannot apply
        // here (they apply at version level instead).
        let results: Vec<ModpackSummary> = response
            .modpacks
            .into_iter()
            .filter_map(|item| {
                let slug = item.slug?;
                Some(ModpackSummary {
                    provider: ProviderKind::Technic,
                    project_id: slug.clone(),
                    slug: Some(slug),
                    name: item.name,
                    summary: None,
                    icon_url: item.icon_url,
                    downloads: None,
                    game_versions: Vec::new(),
                    loaders: Vec::new(),
                    legacy: false,
                })
            })
            .collect();
        // The search/trending endpoints have no pagination:
        // slice locally.
        let results: Vec<ModpackSummary> = results.into_iter().skip(offset).take(limit).collect();
        info!(
            provider = "technic",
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
        // The loader filter is ignored: the loader of a
        // Technic version is only known from its Solder build,
        // fetched at install time.
        let pack = self.get_pack(project_id).await?;
        if let Some(mc) = game_version
            && pack.minecraft.as_deref() != Some(mc)
        {
            return Ok(Vec::new());
        }
        let game_versions = pack
            .minecraft
            .clone()
            .map(|mc| vec![mc])
            .unwrap_or_default();
        match pack.solder.as_deref().filter(|s| !s.trim().is_empty()) {
            Some(solder) => {
                let builds = self.get_solder_builds(solder, &pack.name).await?;
                Ok(builds
                    .into_iter()
                    .map(|build| ModpackVersion {
                        provider: ProviderKind::Technic,
                        project_id: pack.name.clone(),
                        version_id: build.clone(),
                        version_number: build.clone(),
                        name: Some(build),
                        game_versions: game_versions.clone(),
                        loaders: Vec::new(),
                        // Solder versions have no single
                        // archive; the files come from the
                        // build manifest at install time.
                        files: Vec::new(),
                        date_published: None,
                    })
                    .collect())
            }
            None => {
                // Single-zip pack: one version, the pack's
                // `version`, installed from the zip URL.
                let Some(version) = pack.version.clone() else {
                    return Ok(Vec::new());
                };
                Ok(vec![ModpackVersion {
                    provider: ProviderKind::Technic,
                    project_id: pack.name.clone(),
                    version_id: version.clone(),
                    version_number: version.clone(),
                    name: Some(version),
                    game_versions,
                    loaders: Vec::new(),
                    files: Vec::new(),
                    date_published: None,
                }])
            }
        }
    }

    async fn get_file(
        &self,
        _project_id: &str,
        _file_id: &str,
    ) -> Result<modpack_manager::ModpackFile> {
        Err(ModpackError::Unsupported(
            "Technic manifests carry direct download URLs; no per-file API call is needed"
                .to_string(),
        ))
    }

    async fn install_manifest(&self, project_id: &str, version_id: &str) -> Result<InstallPlan> {
        let pack = self.get_pack(project_id).await?;
        let display_name = pack
            .display_name
            .clone()
            .unwrap_or_else(|| pack.name.clone());
        match pack.solder.as_deref().filter(|s| !s.trim().is_empty()) {
            Some(solder) => {
                let base = solder.trim_end_matches('/');
                let url = format!("{base}/modpack/{}/{}", pack.name, version_id);
                let text = self.get_text(&url).await?;
                let manifest = parse_technic_build(&text, &display_name, version_id)?;
                Ok(InstallPlan {
                    manifest,
                    overrides_archive: None,
                })
            }
            None => {
                // Single-zip pack: install the zip itself.
                let Some(url) = pack.url.clone() else {
                    return Err(ModpackError::Unsupported(format!(
                        "Technic pack '{project_id}' has neither a Solder server nor a direct download URL"
                    )));
                };
                // Same rule as `check_url` (HTTPS, or loopback
                // `http://` when the client allows insecure),
                // but keeping this branch's `Unsupported` error
                // for a pack that simply has no usable URL.
                self.check_url(&url).map_err(|_| {
                    ModpackError::Unsupported(format!(
                        "Technic pack '{project_id}' has no HTTPS download URL"
                    ))
                })?;
                let game_version = pack.minecraft.clone().unwrap_or_default();
                if game_version.is_empty() {
                    return Err(ModpackError::Manifest(format!(
                        "Technic pack '{project_id}' has no minecraft version"
                    )));
                }
                Ok(InstallPlan {
                    manifest: modpack_manager::ParsedModpack {
                        format: modpack_manager::ModpackFormat::Technic,
                        name: display_name,
                        version: Some(version_id.to_string()),
                        game_version,
                        loader: None,
                        files: Vec::new(),
                        overrides_dir: String::new(),
                        modlist_names: Vec::new(),
                    },
                    overrides_archive: Some(InstallArchive {
                        url,
                        sha1: None,
                        size: None,
                    }),
                })
            }
        }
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

    #[test]
    fn check_url_rejects_loopback_prefix_spoof() {
        // Even with `allow_insecure`, only exact loopback
        // hosts may use plain `http://` — a prefix match would
        // also accept `http://127.0.0.1.evil.com/...`.
        let insecure = TechnicClient::with_options("http://127.0.0.1:9".to_string(), true);
        assert!(
            insecure
                .check_url("https://cdn.example.com/pack.zip")
                .is_ok()
        );
        assert!(insecure.check_url("http://127.0.0.1:8080/pack.zip").is_ok());
        assert!(insecure.check_url("http://localhost:8080/pack.zip").is_ok());
        assert!(insecure.check_url("http://[::1]:8080/pack.zip").is_ok());
        assert!(
            insecure
                .check_url("http://127.0.0.1.evil.com/pack.zip")
                .is_err()
        );
        assert!(
            insecure
                .check_url("http://localhost.evil.com/pack.zip")
                .is_err()
        );
        assert!(insecure.check_url("http://example.com/pack.zip").is_err());
        // Production client: no `http://` at all.
        let strict = TechnicClient::new();
        assert!(strict.check_url("https://cdn.example.com/pack.zip").is_ok());
        assert!(strict.check_url("http://127.0.0.1:8080/pack.zip").is_err());
    }

    impl FixtureServer {
        async fn start(routes: HashMap<String, String>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let base_url = format!("http://127.0.0.1:{}", addr.port());
            let routes = Arc::new(routes);
            let base_url_for_server = base_url.clone();
            tokio::spawn(async move {
                loop {
                    let Ok((mut socket, _)) = listener.accept().await else {
                        return;
                    };
                    let routes = Arc::clone(&routes);
                    let base_url = base_url_for_server.clone();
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
                            None => ("404 Not Found", r#"{"error":"not found"}"#.to_string()),
                        };
                        // Fixture bodies may contain `{BASE_URL}`
                        // (the Solder URL comes from the pack
                        // object, so it must point at this
                        // server); expand it to the real base.
                        let body = body.replace("{BASE_URL}", &base_url);
                        let response = format!(
                            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = socket.write_all(response.as_bytes()).await;
                    });
                }
            });
            Self { base_url }
        }
    }

    fn client(server: &FixtureServer) -> TechnicClient {
        TechnicClient::with_options(server.base_url.clone(), true)
    }

    fn routes() -> HashMap<String, String> {
        let mut routes = HashMap::new();
        routes.insert(
            "/search".to_string(),
            r#"{"modpacks":[
                {"id":1,"name":"tekkit-2","slug":"tekkit-2","url":null,"iconUrl":"https://cdn.example.com/icon.png"},
                {"id":2,"name":"hexit","slug":"hexit","url":null,"iconUrl":"https://cdn.example.com/hexit.png"}
            ]}"#
            .to_string(),
        );
        routes.insert(
            "/trending".to_string(),
            r#"{"modpacks":[
                {"id":1,"name":"tekkit-2","slug":"tekkit-2","url":null,"iconUrl":"https://cdn.example.com/icon.png"}
            ]}"#
            .to_string(),
        );
        routes.insert(
            "/modpack/tekkit-2".to_string(),
            r#"{"id":1935271,"name":"tekkit-2","displayName":"Tekkit 2","minecraft":"1.12.2","version":"1.2.6","installs":552634,"runs":2641745,"description":"Tekkit","icon":{"url":"https://cdn.example.com/icon.png"},"solder":"{BASE_URL}/solder/","url":null}"#
                .to_string(),
        );
        routes.insert(
            "/modpack/single-zip".to_string(),
            r#"{"id":9,"name":"single-zip","displayName":"Single Zip Pack","minecraft":"1.12.2","version":"1.0.0","installs":10,"icon":{"url":"https://cdn.example.com/icon.png"},"solder":null,"url":"https://cdn.example.com/pack.zip"}"#
                .to_string(),
        );
        routes.insert(
            "/solder/modpack/tekkit-2".to_string(),
            r#"{"name":"tekkit-2","display_name":"Tekkit 2","recommended":"1.2.6","latest":"1.2.6","builds":["1.0.0","1.2.6"]}"#
                .to_string(),
        );
        routes.insert(
            "/solder/modpack/tekkit-2/1.2.6".to_string(),
            r#"{"minecraft":"1.12.2","forge":null,"java":"1.8","memory":3072,"mods":[
                {"name":"forge","version":"14.23.5.2860","md5":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","url":"https://cdn.example.com/forge.zip","filesize":9999},
                {"name":"additionalbanners-1.12.2-1.1.77.zip","version":"1.1.77","md5":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","url":"https://cdn.example.com/additionalbanners.zip","filesize":64853}
            ]}"#
            .to_string(),
        );
        routes
    }

    #[tokio::test]
    async fn search_uses_search_endpoint_with_query() {
        let server = FixtureServer::start(routes()).await;
        let results = client(&server)
            .search(&SearchFilters {
                query: "tekkit".to_string(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].project_id, "tekkit-2");
        assert_eq!(results[0].name, "tekkit-2");
        // Search items carry no description or downloads.
        assert!(results[0].summary.is_none());
        assert!(results[0].downloads.is_none());
    }

    #[tokio::test]
    async fn search_empty_query_uses_trending() {
        let server = FixtureServer::start(routes()).await;
        let results = client(&server)
            .search(&SearchFilters::default())
            .await
            .unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].project_id, "tekkit-2");
    }

    #[tokio::test]
    async fn search_slices_by_offset_and_limit() {
        // The search/trending endpoints have no pagination:
        // page 2 of size 1 skips the first hit (tekkit-2)
        // and returns the second (hexit).
        let server = FixtureServer::start(routes()).await;
        let results = client(&server)
            .search(&SearchFilters {
                query: "tekkit".to_string(),
                limit: Some(1),
                offset: Some(1),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].project_id, "hexit");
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
        let pack = client(&server).get_project("tekkit-2").await.unwrap();
        assert_eq!(pack.name, "Tekkit 2");
        assert_eq!(pack.downloads, Some(552634));
        assert_eq!(pack.game_versions, vec!["1.12.2"]);
    }

    #[tokio::test]
    async fn get_versions_lists_solder_builds_newest_first() {
        let server = FixtureServer::start(routes()).await;
        let versions = client(&server)
            .get_versions("tekkit-2", None, None)
            .await
            .unwrap();
        assert_eq!(versions.len(), 2);
        // Solder lists oldest first; the client reverses.
        assert_eq!(versions[0].version_id, "1.2.6");
        assert_eq!(versions[1].version_id, "1.0.0");
        assert_eq!(versions[0].game_versions, vec!["1.12.2"]);
    }

    #[tokio::test]
    async fn get_versions_single_zip_pack_has_one_version() {
        let server = FixtureServer::start(routes()).await;
        let versions = client(&server)
            .get_versions("single-zip", None, None)
            .await
            .unwrap();
        assert_eq!(versions.len(), 1);
        assert_eq!(versions[0].version_id, "1.0.0");
    }

    #[tokio::test]
    async fn install_manifest_parses_solder_build() {
        let server = FixtureServer::start(routes()).await;
        let plan = client(&server)
            .install_manifest("tekkit-2", "1.2.6")
            .await
            .unwrap();
        assert_eq!(plan.manifest.name, "Tekkit 2");
        assert_eq!(plan.manifest.game_version, "1.12.2");
        // The `forge` mod is the loader, not a file.
        assert_eq!(plan.manifest.files.len(), 1);
        assert_eq!(
            plan.manifest.files[0].path,
            "mods/additionalbanners-1.12.2-1.1.77.zip"
        );
        assert!(plan.overrides_archive.is_none());
    }

    #[tokio::test]
    async fn install_manifest_single_zip_pack_uses_zip_url() {
        let server = FixtureServer::start(routes()).await;
        let plan = client(&server)
            .install_manifest("single-zip", "1.0.0")
            .await
            .unwrap();
        assert_eq!(plan.manifest.name, "Single Zip Pack");
        assert!(plan.manifest.files.is_empty());
        let archive = plan.overrides_archive.expect("zip archive");
        assert_eq!(archive.url, "https://cdn.example.com/pack.zip");
        assert!(archive.sha1.is_none());
    }

    #[tokio::test]
    async fn unknown_pack_is_not_found() {
        let server = FixtureServer::start(routes()).await;
        assert!(matches!(
            client(&server).get_project("nope").await,
            Err(ModpackError::NotFound(_))
        ));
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
        let client = TechnicClient::with_options(format!("http://127.0.0.1:{}", addr.port()), true);
        let err = client.search(&SearchFilters::default()).await.unwrap_err();
        assert!(
            matches!(err, ModpackError::Provider { ref message, .. } if message.contains("429")),
            "{err}"
        );
    }

    #[tokio::test]
    async fn get_file_is_unsupported() {
        let client = TechnicClient::new();
        assert!(matches!(
            client.get_file("1", "2").await,
            Err(ModpackError::Unsupported(_))
        ));
    }
}
