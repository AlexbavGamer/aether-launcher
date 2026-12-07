//! Mod loader adapters: Fabric, Quilt, Forge and NeoForge
//! (Phase 5, docs/06, ADR-004/006).
//!
//! Each loader has an isolated adapter (one module per loader)
//! because no two loaders share an installation mechanism:
//!
//! - **Fabric** — meta API (`meta.fabricmc.net`): list loader
//!   versions for a game version, fetch the ready-made profile
//!   JSON (`inheritsFrom` + KnotClient main class + libraries
//!   with hash/size). Fully automated install.
//! - **Quilt** — meta API (`meta.quiltmc.org`): same shape as
//!   Fabric, but profiles carry no hash/size — the installer
//!   verifies through the maven `.sha1` sidecar when it can.
//! - **Forge** — Prism Meta (`meta.prismlauncher.org/v1`,
//!   package `net.minecraftforge`): version list from the
//!   index, ready-made profile per version (main class,
//!   libraries with SHA-1/size, game arguments) **plus** the
//!   installer jar and installer tooling from the Meta's
//!   `mavenFiles`. The game launches *through* the ForgeWrapper
//!   (see `forgewrapper`): the wrapper runs the Forge
//!   installer's own code at first launch. The official
//!   standalone installer is never invoked.
//! - **NeoForge** — Prism Meta, package `net.neoforged`
//!   (versions encode the game version: `21.1.x` is Minecraft
//!   1.21.1). Same shape as Forge.
//!
//! The Prism Meta is a third-party dependency: it publishes
//! the version data, while the libraries themselves are
//! downloaded from the official Mavens (and, for the
//! ForgeWrapper launcher jar, Prism's own file host — see
//! `meta.rs`). If the Meta is down or a version is not listed
//! there, the install fails honestly; there is no installer
//! fallback.
//!
//! Nothing here is copied from another launcher: the adapters
//! follow the loaders' public APIs and metadata formats. No
//! `unwrap()` on external data; errors are `LoaderError`
//! (thiserror); version lists are cached on disk (1 h TTL, stale
//! fallback) like the Mojang manifest in `version-manager`.

pub mod error;
pub mod fabric;
pub mod forge;
pub mod forgewrapper;
pub mod http;
pub mod maven;
pub mod meta;
pub mod model;
pub mod neoforge;
pub mod profile;
pub mod quilt;

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use launcher_core::LoaderType;
use tracing::{info, warn};

use crate::error::Result;
use crate::http::Http;

pub use error::LoaderError;
pub use forgewrapper::{
    FORGEWRAPPER_MAIN_CLASS, LAUNCHWRAPPER_MAIN_CLASS, check_wrapper_prerequisites,
    installer_library, installer_maven_path, minecraft_client_maven_path,
};
pub use model::{LoaderProfile, LoaderVersion, merge_into_version, profile_id};
pub use profile::{parse_loader_profile, sha1_hex};

/// Official Fabric meta API base URL.
pub const FABRIC_META_BASE: &str = "https://meta.fabricmc.net";
/// Official Quilt meta API base URL.
pub const QUILT_META_BASE: &str = "https://meta.quiltmc.org";
/// Prism Meta base URL (Forge/NeoForge version data).
pub const PRISM_META_BASE: &str = "https://meta.prismlauncher.org/v1";

/// How long a cached loader version list is treated as fresh
/// (1 hour, like the Mojang manifest). After that a fetch is
/// attempted; on failure the stale cache is still returned
/// rather than erroring.
pub const VERSION_LIST_CACHE_TTL: Duration = Duration::from_secs(60 * 60);

/// Maximum loader versions returned for one game version. The
/// upstream lists are long (Fabric publishes hundreds of loader
/// builds); the UI shows a dropdown, so the newest 100 are
/// enough and the oldest are still reachable by typing the
/// version in the create form.
pub const MAX_LISTED_VERSIONS: usize = 100;

/// Upstream base URLs. Only used by tests, to point the adapters
/// at a local fixture server.
#[derive(Debug, Clone)]
pub struct LoaderEndpoints {
    pub fabric_meta: String,
    pub quilt_meta: String,
    pub prism_meta: String,
}

impl Default for LoaderEndpoints {
    fn default() -> Self {
        Self {
            fabric_meta: FABRIC_META_BASE.to_string(),
            quilt_meta: QUILT_META_BASE.to_string(),
            prism_meta: PRISM_META_BASE.to_string(),
        }
    }
}

/// Fetches loader metadata from the official APIs, with a disk
/// cache for version lists. Cheap to clone; the HTTP client is
/// shared.
#[derive(Debug, Clone)]
pub struct LoaderManager {
    http: Http,
    cache_dir: PathBuf,
    endpoints: LoaderEndpoints,
}

impl LoaderManager {
    /// Production constructor: official endpoints, HTTPS only.
    pub fn new(cache_dir: impl Into<PathBuf>) -> Self {
        Self::with_options(cache_dir, LoaderEndpoints::default(), false)
    }

    /// Test/dev constructor with custom endpoints (e.g. a local
    /// fixture server). `allow_insecure` must be true for
    /// `http://` loopback URLs.
    pub fn with_options(
        cache_dir: impl Into<PathBuf>,
        endpoints: LoaderEndpoints,
        allow_insecure: bool,
    ) -> Self {
        Self {
            http: Http::new(allow_insecure),
            cache_dir: cache_dir.into(),
            endpoints,
        }
    }

    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    pub fn allow_insecure(&self) -> bool {
        self.http.allow_insecure()
    }

    fn list_cache_path(&self, kind: LoaderType, mc_version: &str) -> PathBuf {
        self.cache_dir
            .join("loaders")
            .join(format!("{}-{mc_version}.json", kind.as_str()))
    }

    fn read_cached_list(&self, kind: LoaderType, mc_version: &str) -> Option<Vec<LoaderVersion>> {
        let path = self.list_cache_path(kind, mc_version);
        let text = std::fs::read_to_string(&path).ok()?;
        let versions: Vec<LoaderVersion> = serde_json::from_str(&text).ok()?;
        Some(versions)
    }

    fn cache_is_fresh(&self, kind: LoaderType, mc_version: &str) -> bool {
        let path = self.list_cache_path(kind, mc_version);
        let Ok(metadata) = std::fs::metadata(&path) else {
            return false;
        };
        let Ok(modified) = metadata.modified() else {
            return false;
        };
        SystemTime::now()
            .duration_since(modified)
            .map(|age| age < VERSION_LIST_CACHE_TTL)
            .unwrap_or(false)
    }

    async fn write_cached_list(
        &self,
        kind: LoaderType,
        mc_version: &str,
        versions: &[LoaderVersion],
    ) {
        let path = self.list_cache_path(kind, mc_version);
        if let Some(parent) = path.parent() {
            if tokio::fs::create_dir_all(parent).await.is_err() {
                return;
            }
        }
        if let Ok(text) = serde_json::to_string(versions) {
            let tmp = path.with_extension("json.tmp");
            if tokio::fs::write(&tmp, text.as_bytes()).await.is_ok() {
                let _ = tokio::fs::rename(&tmp, &path).await;
            }
        }
    }

    /// Loader versions available for a Minecraft version, newest
    /// first. A fresh cache is returned without a network call; a
    /// stale cache triggers a fetch, and on network failure the
    /// stale cache is still returned. With no cache at all, a
    /// network failure is an error. An empty list means the loader
    /// does not support that game version.
    pub async fn list_versions(
        &self,
        kind: LoaderType,
        mc_version: &str,
    ) -> Result<Vec<LoaderVersion>> {
        if self.cache_is_fresh(kind, mc_version) {
            if let Some(versions) = self.read_cached_list(kind, mc_version) {
                return Ok(versions);
            }
        }
        let cached = self.read_cached_list(kind, mc_version);
        match self.fetch_list_versions(kind, mc_version).await {
            Ok(versions) => {
                self.write_cached_list(kind, mc_version, &versions).await;
                Ok(versions)
            }
            Err(err) => match cached {
                Some(versions) => {
                    warn!("loader list refresh failed, using cached copy: {err}");
                    Ok(versions)
                }
                None => Err(err),
            },
        }
    }

    async fn fetch_list_versions(
        &self,
        kind: LoaderType,
        mc_version: &str,
    ) -> Result<Vec<LoaderVersion>> {
        let mut versions = match kind {
            LoaderType::Fabric => {
                fabric::list_versions(&self.http, &self.endpoints.fabric_meta, mc_version).await?
            }
            LoaderType::Quilt => {
                quilt::list_versions(&self.http, &self.endpoints.quilt_meta, mc_version).await?
            }
            LoaderType::Forge => {
                forge::list_versions(&self.http, &self.endpoints.prism_meta, mc_version).await?
            }
            LoaderType::NeoForge => {
                neoforge::list_versions(&self.http, &self.endpoints.prism_meta, mc_version).await?
            }
        };
        versions.truncate(MAX_LISTED_VERSIONS);
        info!(
            loader = kind.as_str(),
            mc_version,
            versions = versions.len(),
            "loader versions listed"
        );
        Ok(versions)
    }

    /// Fetch and normalize the installable profile for a game +
    /// loader version. Fabric/Quilt come from their meta APIs;
    /// Forge/NeoForge come from the Prism Meta (see `meta.rs`) —
    /// the profile carries the installer files (`mavenFiles`)
    /// in `maven_files`, which the installer downloads alongside
    /// the libraries so the ForgeWrapper can launch the game
    /// (see `forgewrapper`). The official standalone installer
    /// is never invoked for any loader.
    pub async fn fetch_profile(
        &self,
        kind: LoaderType,
        mc_version: &str,
        loader_version: &str,
    ) -> Result<LoaderProfile> {
        match kind {
            LoaderType::Fabric => {
                fabric::fetch_profile(
                    &self.http,
                    &self.endpoints.fabric_meta,
                    mc_version,
                    loader_version,
                    self.http.allow_insecure(),
                )
                .await
            }
            LoaderType::Quilt => {
                quilt::fetch_profile(
                    &self.http,
                    &self.endpoints.quilt_meta,
                    mc_version,
                    loader_version,
                    self.http.allow_insecure(),
                )
                .await
            }
            LoaderType::Forge => {
                forge::fetch_profile(
                    &self.http,
                    &self.endpoints.prism_meta,
                    mc_version,
                    loader_version,
                    self.http.allow_insecure(),
                )
                .await
            }
            LoaderType::NeoForge => {
                neoforge::fetch_profile(
                    &self.http,
                    &self.endpoints.prism_meta,
                    mc_version,
                    loader_version,
                    self.http.allow_insecure(),
                )
                .await
            }
        }
    }

    /// Best-effort SHA-1 for a library artifact without an
    /// upstream hash (Quilt): Maven repositories serve a
    /// `<jar>.sha1` sidecar next to the artifact. Returns `None`
    /// when the sidecar is missing or unreadable — the caller
    /// then installs the artifact unverified and says so.
    pub async fn fetch_library_sha1(&self, jar_url: &str) -> Option<String> {
        let url = format!("{jar_url}.sha1");
        let response = self.http.get(&url).await.ok()?;
        if !response.status().is_success() {
            return None;
        }
        let text = self.http.text(response, &url).await.ok()?;
        let sha1 = text.trim().to_ascii_lowercase();
        if sha1.len() == 40 && sha1.chars().all(|c| c.is_ascii_hexdigit()) {
            Some(sha1)
        } else {
            warn!(url = %jar_url, "maven .sha1 sidecar is not a sha1 digest");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_ids_follow_each_loaders_convention() {
        assert_eq!(
            profile_id(LoaderType::Fabric, "1.21.1", "0.16.9"),
            "fabric-loader-0.16.9-1.21.1"
        );
        assert_eq!(
            profile_id(LoaderType::Quilt, "1.21.1", "0.27.1"),
            "quilt-loader-0.27.1-1.21.1"
        );
        assert_eq!(
            profile_id(LoaderType::Forge, "1.20.1", "47.2.0"),
            "1.20.1-forge-47.2.0"
        );
        assert_eq!(
            profile_id(LoaderType::NeoForge, "1.21.1", "21.1.133"),
            "neoforge-21.1.133"
        );
    }

    #[test]
    fn meta_package_names() {
        assert_eq!(
            crate::meta::meta_package(LoaderType::Forge),
            Some("net.minecraftforge")
        );
        assert_eq!(
            crate::meta::meta_package(LoaderType::NeoForge),
            Some("net.neoforged")
        );
        assert_eq!(crate::meta::meta_package(LoaderType::Fabric), None);
        assert_eq!(crate::meta::meta_package(LoaderType::Quilt), None);
    }
}
