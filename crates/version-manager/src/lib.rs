//! Mojang version manifest and per-version metadata.
//!
//! Source of truth is the official manifest at
//! `https://launchermeta.mojang.com/mc/game/version_manifest_v2.json`.
//! Responses are cached on disk under the configured cache directory
//! so the Library can list versions offline after one successful
//! fetch, and so a transient network failure falls back to the last
//! known manifest instead of an empty screen.
//!
//! No `unwrap()` on network or file data: every failure is a
//! `VersionError`.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use metadata_parser::{VersionJson, parse_version_json_with_options};
use reqwest::StatusCode;
use reqwest::redirect::Policy;
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use thiserror::Error;
use tracing::{info, warn};

/// Official Mojang version manifest URL.
pub const MANIFEST_URL: &str = "https://launchermeta.mojang.com/mc/game/version_manifest_v2.json";

/// How long a cached manifest is treated as fresh (1 hour). After
/// that a fetch is attempted; on failure the stale cache is still
/// returned rather than erroring, and the caller is told via log.
pub const MANIFEST_CACHE_TTL: Duration = Duration::from_secs(60 * 60);

/// Maximum body size for a metadata response (manifest or version
/// JSON): 8 MiB. The real manifest is well under 1 MiB; anything
/// larger is not a Mojang metadata document.
pub const MAX_RESPONSE_BYTES: u64 = 8 << 20;

/// Redirect policy: never follow a redirect to a non-HTTPS URL
/// (the reqwest default follows https→http downgrades). With
/// `allow_insecure`, an `http://` loopback redirect is still
/// followed so local fixture servers keep working in tests.
fn redirect_policy(allow_insecure: bool) -> Policy {
    Policy::custom(move |attempt| {
        let url = attempt.url();
        if url.scheme() == "https" {
            return attempt.follow();
        }
        if allow_insecure
            && url.scheme() == "http"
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

/// Errors from the version manager.
#[derive(Debug, Error)]
pub enum VersionError {
    #[error("network error fetching {url}: {message}")]
    Network { url: String, message: String },

    #[error("unexpected HTTP status {status} fetching {url}")]
    Http { url: String, status: u16 },

    #[error("version not found: {0}")]
    NotFound(String),

    #[error("invalid manifest or metadata: {0}")]
    Parse(String),

    #[error("cache error: {0}")]
    Cache(String),

    #[error("metadata error: {0}")]
    Metadata(#[from] metadata_parser::MetadataError),
}

pub type Result<T> = std::result::Result<T, VersionError>;

/// `release` / `snapshot` / `old_alpha` / `old_beta` / `experiment`,
/// as published by Mojang.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VersionType {
    Release,
    Snapshot,
    OldAlpha,
    OldBeta,
    Experiment,
}

impl VersionType {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Release => "release",
            Self::Snapshot => "snapshot",
            Self::OldAlpha => "old_alpha",
            Self::OldBeta => "old_beta",
            Self::Experiment => "experiment",
        }
    }
}

/// One entry of the version manifest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ManifestEntry {
    pub id: String,
    #[serde(rename = "type")]
    pub version_type: VersionType,
    pub url: String,
    #[serde(default)]
    pub time: Option<String>,
    #[serde(rename = "releaseTime", default)]
    pub release_time: Option<String>,
    #[serde(default)]
    pub sha1: Option<String>,
    #[serde(rename = "complianceLevel", default)]
    pub compliance_level: Option<u32>,
}

/// The version manifest document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VersionManifest {
    pub latest: LatestVersions,
    pub versions: Vec<ManifestEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LatestVersions {
    pub release: String,
    pub snapshot: String,
}

/// What the frontend needs to list a version: no full metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameVersionSummary {
    pub id: String,
    #[serde(rename = "type")]
    pub version_type: VersionType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_time: Option<String>,
}

impl From<&ManifestEntry> for GameVersionSummary {
    fn from(entry: &ManifestEntry) -> Self {
        Self {
            id: entry.id.clone(),
            version_type: entry.version_type,
            release_time: entry.release_time.clone(),
        }
    }
}

fn parse_manifest(text: &str) -> Result<VersionManifest> {
    let manifest: VersionManifest =
        serde_json::from_str(text).map_err(|e| VersionError::Parse(e.to_string()))?;
    if manifest.versions.is_empty() {
        return Err(VersionError::Parse("manifest has no versions".to_string()));
    }
    if manifest.latest.release.trim().is_empty() {
        return Err(VersionError::Parse(
            "manifest has no latest release".to_string(),
        ));
    }
    Ok(manifest)
}

/// Fetches and caches Mojang version metadata.
#[derive(Debug, Clone)]
pub struct VersionManager {
    client: reqwest::Client,
    cache_dir: PathBuf,
    manifest_url: String,
    /// Allow `http://` loopback URLs. Only used by tests against a
    /// local fixture server; production URLs are always HTTPS.
    allow_insecure: bool,
}

impl VersionManager {
    /// Production constructor: official manifest URL, HTTPS only.
    /// Infallible: if the HTTP client cannot be built with the
    /// custom configuration, a default client is used instead.
    pub fn new(cache_dir: impl Into<PathBuf>) -> Self {
        Self::with_options(cache_dir, MANIFEST_URL.to_string(), false)
    }

    /// Test/dev constructor with a custom manifest URL (e.g. a local
    /// fixture server). `allow_insecure` must be true for `http://`.
    pub fn with_manifest_url(
        cache_dir: impl Into<PathBuf>,
        manifest_url: String,
        allow_insecure: bool,
    ) -> Self {
        Self::with_options(cache_dir, manifest_url, allow_insecure)
    }

    fn with_options(
        cache_dir: impl Into<PathBuf>,
        manifest_url: String,
        allow_insecure: bool,
    ) -> Self {
        let client = reqwest::Client::builder()
            .user_agent("StratusLauncher/0.1.0")
            .timeout(Duration::from_secs(30))
            .redirect(redirect_policy(allow_insecure))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            client,
            cache_dir: cache_dir.into(),
            manifest_url,
            allow_insecure,
        }
    }

    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    fn manifest_cache_path(&self) -> PathBuf {
        self.cache_dir.join("version_manifest_v2.json")
    }

    fn version_cache_path(&self, id: &str) -> PathBuf {
        self.cache_dir.join("versions").join(format!("{id}.json"))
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
        Err(VersionError::Network {
            url: url.to_string(),
            message: "refusing non-HTTPS url".to_string(),
        })
    }

    async fn get_text(&self, url: &str) -> Result<String> {
        self.check_url(url)?;
        let mut response =
            self.client
                .get(url)
                .send()
                .await
                .map_err(|e| VersionError::Network {
                    url: url.to_string(),
                    message: e.to_string(),
                })?;
        let status = response.status();
        if status == StatusCode::NOT_FOUND {
            return Err(VersionError::NotFound(url.to_string()));
        }
        if !status.is_success() {
            return Err(VersionError::Http {
                url: url.to_string(),
                status: status.as_u16(),
            });
        }
        // Read the body in chunks with a hard cap instead of
        // `response.text()`: an unbounded body would be fully
        // buffered in memory before anyone checked its size.
        if let Some(len) = response.content_length() {
            if len > MAX_RESPONSE_BYTES {
                return Err(VersionError::Parse(format!(
                    "response from {url} is {len} bytes, more than the limit of {MAX_RESPONSE_BYTES}"
                )));
            }
        }
        let mut body: Vec<u8> = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|e| VersionError::Network {
            url: url.to_string(),
            message: e.to_string(),
        })? {
            if body.len() as u64 + chunk.len() as u64 > MAX_RESPONSE_BYTES {
                return Err(VersionError::Parse(format!(
                    "response from {url} exceeds the limit of {MAX_RESPONSE_BYTES} bytes"
                )));
            }
            body.extend_from_slice(&chunk);
        }
        String::from_utf8(body).map_err(|e| VersionError::Network {
            url: url.to_string(),
            message: e.to_string(),
        })
    }

    /// Fetch the manifest. A fresh cache is returned without a
    /// network call; a stale cache triggers a fetch, and on network
    /// failure the stale cache is returned as a fallback. With no
    /// cache at all, a network failure is an error.
    /// Fetch the Mojang version manifest, using the on-disk cache
    /// while it is fresh (TTL) and refreshing it otherwise.
    ///
    /// Cache integrity (S-11, accepted): Mojang publishes no hash
    /// or signature for the manifest itself, so a cached copy
    /// cannot be verified against a known value — it is only
    /// re-validated by parsing (`metadata-parser`). That is
    /// acceptable because the cache lives on the user's own disk:
    /// tampering with it requires local write access, and an
    /// attacker with that access gains nothing the launcher does
    /// not already grant them. The per-version metadata the
    /// manifest points at *is* SHA-1 verified (`get_version`).
    pub async fn fetch_manifest(&self) -> Result<VersionManifest> {
        let cache_path = self.manifest_cache_path();
        if let Ok(text) = tokio::fs::read_to_string(&cache_path).await {
            if let Ok(manifest) = parse_manifest(&text) {
                if cache_is_fresh(&cache_path, MANIFEST_CACHE_TTL) {
                    return Ok(manifest);
                }
                // Stale: try to refresh, fall back to the cached copy.
                match self.refresh_manifest().await {
                    Ok(fresh) => return Ok(fresh),
                    Err(err) => {
                        warn!("manifest refresh failed, using cached copy: {err}");
                        return Ok(manifest);
                    }
                }
            }
        }
        self.refresh_manifest().await
    }

    async fn refresh_manifest(&self) -> Result<VersionManifest> {
        let text = self.get_text(&self.manifest_url).await?;
        let manifest = parse_manifest(&text)?;
        let path = self.manifest_cache_path();
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| VersionError::Cache(e.to_string()))?;
        }
        write_atomic(&path, text.as_bytes())
            .await
            .map_err(|e| VersionError::Cache(e.to_string()))?;
        info!(
            versions = manifest.versions.len(),
            "version manifest cached"
        );
        Ok(manifest)
    }

    /// Manifest entry for a version id, or `NotFound`.
    pub async fn manifest_entry(&self, id: &str) -> Result<ManifestEntry> {
        let manifest = self.fetch_manifest().await?;
        manifest
            .versions
            .iter()
            .find(|v| v.id == id)
            .cloned()
            .ok_or_else(|| VersionError::NotFound(id.to_string()))
    }

    /// All version summaries, in manifest order (newest first).
    pub async fn summaries(&self) -> Result<Vec<GameVersionSummary>> {
        let manifest = self.fetch_manifest().await?;
        Ok(manifest
            .versions
            .iter()
            .map(GameVersionSummary::from)
            .collect())
    }

    /// Release summaries, newest first (manifest order).
    pub async fn releases(&self) -> Result<Vec<GameVersionSummary>> {
        let manifest = self.fetch_manifest().await?;
        Ok(manifest
            .versions
            .iter()
            .filter(|v| v.version_type == VersionType::Release)
            .map(GameVersionSummary::from)
            .collect())
    }

    /// Snapshot summaries, newest first.
    pub async fn snapshots(&self) -> Result<Vec<GameVersionSummary>> {
        let manifest = self.fetch_manifest().await?;
        Ok(manifest
            .versions
            .iter()
            .filter(|v| v.version_type == VersionType::Snapshot)
            .map(GameVersionSummary::from)
            .collect())
    }

    pub async fn latest_release(&self) -> Result<String> {
        Ok(self.fetch_manifest().await?.latest.release)
    }

    pub async fn latest_snapshot(&self) -> Result<String> {
        Ok(self.fetch_manifest().await?.latest.snapshot)
    }

    /// Fetch, validate and cache a version's metadata JSON. The
    /// manifest's SHA-1 (when present) is verified before parsing,
    /// and the parsed document is validated by `metadata-parser`.
    /// A cached copy whose SHA-1 matches is returned without a
    /// network call.
    pub async fn get_version(&self, id: &str) -> Result<VersionJson> {
        let entry = self.manifest_entry(id).await?;
        let cache_path = self.version_cache_path(id);
        if let Ok(text) = tokio::fs::read_to_string(&cache_path).await {
            if let Some(expected) = &entry.sha1 {
                if sha1_hex(text.as_bytes()) == *expected {
                    if let Ok(parsed) = parse_version_json_with_options(&text, self.allow_insecure)
                    {
                        return Ok(parsed);
                    }
                }
            }
        }
        let text = self.get_text(&entry.url).await?;
        if let Some(expected) = &entry.sha1 {
            let actual = sha1_hex(text.as_bytes());
            if actual != *expected {
                return Err(VersionError::Parse(format!(
                    "version {id} metadata sha1 mismatch: expected {expected}, got {actual}"
                )));
            }
        }
        let parsed = parse_version_json_with_options(&text, self.allow_insecure)?;
        if let Some(parent) = cache_path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| VersionError::Cache(e.to_string()))?;
        }
        write_atomic(&cache_path, text.as_bytes())
            .await
            .map_err(|e| VersionError::Cache(e.to_string()))?;
        Ok(parsed)
    }
}

fn cache_is_fresh(path: &Path, ttl: Duration) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    let Ok(modified) = metadata.modified() else {
        return false;
    };
    SystemTime::now()
        .duration_since(modified)
        .map(|age| age < ttl)
        .unwrap_or(false)
}

/// Atomic write: temp file in the same directory, then rename.
async fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    tokio::fs::write(&tmp, bytes).await?;
    tokio::fs::rename(&tmp, path).await
}

fn sha1_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha1::new();
    hasher.update(bytes);
    hex_encode(&hasher.finalize())
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0xf) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_manifest() -> VersionManifest {
        let text = include_str!("../../../tests/fixtures/version_manifest_v2.json");
        parse_manifest(text).expect("fixture must parse")
    }

    #[test]
    fn manifest_fixture_parses() {
        let manifest = fixture_manifest();
        assert_eq!(manifest.latest.release, "1.21.1");
        assert_eq!(manifest.latest.snapshot, "1.21.2-pre1");
        assert_eq!(manifest.versions.len(), 3);
        assert_eq!(manifest.versions[1].version_type, VersionType::Release);
    }

    #[test]
    fn empty_manifest_is_rejected() {
        let err = parse_manifest(r#"{"latest":{"release":"1.21.1","snapshot":"x"},"versions":[]}"#);
        assert!(matches!(err, Err(VersionError::Parse(_))));
    }

    #[test]
    fn malformed_manifest_is_rejected() {
        assert!(parse_manifest("{oops").is_err());
    }

    #[tokio::test]
    async fn cached_manifest_is_used_without_network() {
        let dir = std::env::temp_dir().join("stratus-version-test-cache");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let manager = VersionManager::with_manifest_url(
            dir.clone(),
            "https://127.0.0.1:1/unreachable.json".to_string(),
            false,
        );
        // Seed a fresh cache file.
        let text = include_str!("../../../tests/fixtures/version_manifest_v2.json");
        std::fs::write(manager.manifest_cache_path(), text).unwrap();
        let manifest = manager.fetch_manifest().await.unwrap();
        assert_eq!(manifest.latest.release, "1.21.1");
        let releases = manager.releases().await.unwrap();
        assert_eq!(releases.len(), 2);
        assert!(
            releases
                .iter()
                .all(|r| r.version_type == VersionType::Release)
        );
        let snapshots = manager.snapshots().await.unwrap();
        assert_eq!(snapshots.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn no_cache_and_no_network_is_an_error() {
        let dir = std::env::temp_dir().join("stratus-version-test-nocache");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let manager = VersionManager::with_manifest_url(
            dir.clone(),
            "https://127.0.0.1:1/unreachable.json".to_string(),
            false,
        );
        assert!(manager.fetch_manifest().await.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Live check against the real Mojang manifest. Ignored by
    /// default: it needs network and Mojang to be up.
    #[tokio::test]
    #[ignore]
    async fn live_manifest_fetch() {
        let dir = std::env::temp_dir().join("stratus-version-test-live");
        let _ = std::fs::remove_dir_all(&dir);
        let manager = VersionManager::new(dir.clone());
        let manifest = manager.fetch_manifest().await.unwrap();
        assert!(!manifest.versions.is_empty());
        let latest = manager.latest_release().await.unwrap();
        assert!(!latest.is_empty());
        let version = manager.get_version(&latest).await.unwrap();
        assert_eq!(version.id, latest);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
