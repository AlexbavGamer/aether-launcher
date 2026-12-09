//! Modpack import/export and the provider contract (Phase 6,
//! docs/06, 07, ADR-004/006/007).
//!
//! - `manifest` parses Modrinth (`.mrpack`) indexes and
//!   CurseForge (export ZIP) manifests from their public specs.
//! - `zip` inspects and extracts archives safely (path
//!   traversal, entry/size/expansion limits, no execution).
//! - `resolve` turns manifest file references into downloads
//!   (direct URLs for Modrinth, provider API for CurseForge)
//!   and reports the files it cannot resolve instead of
//!   failing the whole import.
//! - `export` builds `.mrpack` / CurseForge ZIPs that reference
//!   files instead of redistributing mod JARs.
//! - `ModpackManager` is the registry of provider clients: the
//!   instance layer asks it, never a provider crate directly.
//!
//! Share links (CurseForge `.../minecraft/share/{code}`) are
//! deliberately unsupported: the observed `shared-profile`
//! endpoint is undocumented and unconfirmed (docs/07, ADR-007).
//! ZIP import is the supported fallback.

pub mod error;
pub mod export;
pub mod manifest;
pub mod model;
pub mod record;
pub mod resolve;
pub mod share;
pub mod zip;

use std::sync::Arc;

use launcher_core::LoaderType;
use tracing::info;

pub use error::{ModpackError, Result};
pub use export::{ExportOutcome, build_curseforge_export, build_modrinth_export};
pub use manifest::{
    ATLAUNCHER_DOWNLOAD_BASE, ModpackFileRef, ModpackFormat, ParsedModpack, TechnicZipLoader,
    parse_atlauncher_configs, parse_forge_install_profile, parse_ftb_version, parse_manifest,
    parse_technic_build, parse_technic_version_json,
};
pub use model::{
    InstallArchive, InstallPlan, ModpackFile, ModpackProvider, ModpackSummary, ModpackVersion,
    ProjectKind, ProviderKind, ProviderStatus, SearchFilters,
};
pub use record::ImportedModpack;
pub use resolve::{
    Resolution, ResolvedFile, UnavailableFile, curseforge_file_path, provider_file, resolve_files,
    validate_provider_file_name,
};
pub use share::{
    OVERRIDES_WARNING, SHARE_CODE_PREFIX, SHARE_CODE_PREFIX_V2, SHARE_CODE_SOURCE,
    SHARE_FORMAT_VERSION, SHARE_FORMAT_VERSION_V2, SHARE_LINK_PREFIX, ShareCodeOutcome,
    ShareCodePayload, ShareFile, ShareOverride, collect_share_overrides, decode_share_code,
    encode_share_code, encode_share_code_for_record, encode_share_code_v2,
    parsed_modpack_from_share_code, share_link, write_share_overrides,
};
pub use zip::{
    InspectedArchive, MAX_PROFILE_IMAGE_BYTES, MAX_TECHNIC_JSON_BYTES,
    MAX_TECHNIC_MODPACK_JAR_BYTES, PROFILE_IMAGE_DIR, PROFILE_IMAGE_EXTENSIONS, TechnicZipInfo,
    extract_archive_file, extract_overrides, extract_overrides_file, extract_profile_image_file,
    inspect_archive, inspect_archive_file, inspect_technic_zip_file, is_profile_image_extension,
};

/// Registry of modpack providers. Holds one client per provider
/// (a client may be absent); search and version lookups fan out
/// to the requested provider only. Cheap to clone; the HTTP
/// clients are shared inside the provider crates.
#[derive(Clone, Default)]
pub struct ModpackManager {
    providers: Vec<Arc<dyn ModpackProvider>>,
}

impl ModpackManager {
    /// Empty registry: no provider attached. ZIP import still
    /// works (Modrinth files resolve from their manifest URLs);
    /// search and CurseForge resolution fail with
    /// `NotConfigured`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registry with one provider attached.
    pub fn with_provider(mut self, provider: Arc<dyn ModpackProvider>) -> Self {
        self.providers.push(provider);
        self
    }

    /// The provider client for a kind, if one is attached.
    pub fn provider(&self, kind: ProviderKind) -> Option<Arc<dyn ModpackProvider>> {
        self.providers.iter().find(|p| p.kind() == kind).cloned()
    }

    /// Status of every known provider: Modrinth, ATLauncher,
    /// FTB and Technic are always configured (public APIs, no
    /// key); CurseForge is configured only when its client
    /// carries a key.
    pub fn status(&self) -> Vec<ProviderStatus> {
        [
            ProviderKind::Modrinth,
            ProviderKind::CurseForge,
            ProviderKind::ATLauncher,
            ProviderKind::FTB,
            ProviderKind::Technic,
        ]
        .iter()
        .map(|kind| match self.provider(*kind) {
            Some(provider) if provider.is_configured() => ProviderStatus {
                provider: *kind,
                configured: true,
                reason: None,
            },
            Some(_) => ProviderStatus {
                provider: *kind,
                configured: false,
                reason: Some(
                    "needs a CurseForge API key (CURSEFORGE_API_KEY or \
                     providers.curseforge_api_key in config.json)"
                        .to_string(),
                ),
            },
            None => ProviderStatus {
                provider: *kind,
                configured: false,
                reason: Some(format!("{} provider is not attached", kind.display_name())),
            },
        })
        .collect()
    }

    /// Search modpacks on one provider.
    pub async fn search(
        &self,
        kind: ProviderKind,
        filters: &SearchFilters,
    ) -> Result<Vec<ModpackSummary>> {
        let provider = self.require_provider(kind)?;
        let results = provider.search(filters).await?;
        info!(
            provider = kind.as_str(),
            query = %filters.query,
            results = results.len(),
            "modpacks searched"
        );
        Ok(results)
    }

    /// Details of one project on one provider.
    pub async fn get_project(
        &self,
        kind: ProviderKind,
        project_id: &str,
    ) -> Result<ModpackSummary> {
        let provider = self.require_provider(kind)?;
        provider.get_project(project_id).await
    }

    /// Versions of a project on one provider, newest first.
    pub async fn get_versions(
        &self,
        kind: ProviderKind,
        project_id: &str,
        game_version: Option<&str>,
        loader: Option<LoaderType>,
    ) -> Result<Vec<ModpackVersion>> {
        let provider = self.require_provider(kind)?;
        provider
            .get_versions(project_id, game_version, loader)
            .await
    }

    /// Identify installed files by SHA-1 on one provider (see
    /// `ModpackProvider::versions_by_hash`).
    pub async fn versions_by_hash(
        &self,
        kind: ProviderKind,
        sha1s: &[String],
    ) -> Result<std::collections::HashMap<String, ModpackVersion>> {
        let provider = self.require_provider(kind)?;
        provider.versions_by_hash(sha1s).await
    }

    /// Install plan for one version on one provider (see
    /// `ModpackProvider::install_manifest`). Only providers
    /// whose versions have no single archive implement it.
    pub async fn install_manifest(
        &self,
        kind: ProviderKind,
        project_id: &str,
        version_id: &str,
    ) -> Result<InstallPlan> {
        let provider = self.require_provider(kind)?;
        provider.install_manifest(project_id, version_id).await
    }

    /// Resolve one file of a provider version to a downloadable
    /// file (see `ModpackProvider::get_file`). Only CurseForge
    /// implements the per-file lookup; the other providers
    /// return `Unsupported`.
    pub async fn get_file(
        &self,
        kind: ProviderKind,
        project_id: &str,
        file_id: &str,
    ) -> Result<ModpackFile> {
        let provider = self.require_provider(kind)?;
        provider.get_file(project_id, file_id).await
    }

    fn require_provider(&self, kind: ProviderKind) -> Result<Arc<dyn ModpackProvider>> {
        match self.provider(kind) {
            Some(provider) => {
                if provider.is_configured() {
                    Ok(provider)
                } else {
                    Err(ModpackError::NotConfigured(match kind {
                        ProviderKind::Modrinth => "Modrinth is not configured".to_string(),
                        ProviderKind::CurseForge => {
                            "CurseForge needs an API key: set CURSEFORGE_API_KEY or \
                             providers.curseforge_api_key in config.json"
                                .to_string()
                        }
                        ProviderKind::ATLauncher => "ATLauncher is not configured".to_string(),
                        ProviderKind::FTB => "FTB is not configured".to_string(),
                        ProviderKind::Technic => "Technic is not configured".to_string(),
                    }))
                }
            }
            None => Err(ModpackError::NotConfigured(format!(
                "no {} provider is attached",
                kind.display_name()
            ))),
        }
    }
}
