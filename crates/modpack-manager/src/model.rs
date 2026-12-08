//! Shared modpack types and the provider contract (docs/02, 07,
//! ADR-006).
//!
//! Providers (Modrinth, CurseForge) live in their own crates and
//! implement `ModpackProvider`; the instance layer and this crate
//! only depend on this contract, never on a provider's API
//! shapes. A provider that needs a key reports
//! `NotConfigured` instead of failing with a generic error, so
//! the UI can show an honest "not configured" state.
//!
//! Two different "files" exist in this domain and must not be
//! confused:
//!
//! - `ModpackFile` — an archive published by a provider for one
//!   version of a modpack (usually a single `.mrpack` / `.zip`).
//!   Installing a provider version means downloading this
//!   archive and importing it as a ZIP.
//! - `ModpackFileRef` — one file a manifest *inside* the archive
//!   references (a mod JAR, a config, …), resolved to a download
//!   URL by the manifest data (Modrinth) or by the provider API
//!   (CurseForge project/file ids).

use async_trait::async_trait;
use launcher_core::LoaderType;
use serde::{Deserialize, Serialize};

use crate::error::Result;

/// A modpack provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderKind {
    Modrinth,
    CurseForge,
    ATLauncher,
    FTB,
    Technic,
}

impl ProviderKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Modrinth => "modrinth",
            Self::CurseForge => "curseforge",
            Self::ATLauncher => "atlauncher",
            Self::FTB => "ftb",
            Self::Technic => "technic",
        }
    }

    pub fn display_name(&self) -> &'static str {
        match self {
            Self::Modrinth => "Modrinth",
            Self::CurseForge => "CurseForge",
            Self::ATLauncher => "ATLauncher",
            Self::FTB => "FTB",
            Self::Technic => "Technic",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "modrinth" => Some(Self::Modrinth),
            "curseforge" | "curse-forge" | "cf" => Some(Self::CurseForge),
            "atlauncher" | "atl" => Some(Self::ATLauncher),
            "ftb" | "feed-the-beast" | "feedthebeast" => Some(Self::FTB),
            "technic" | "technicpack" => Some(Self::Technic),
            _ => None,
        }
    }
}

/// What a provider needs to install one of its versions when
/// the version has no single downloadable archive (ATLauncher,
/// FTB and Technic publish a file list instead of a pack ZIP):
/// the parsed manifest (game version, loader, files with direct
/// URLs) plus, optionally, one archive to extract over the game
/// directory (ATLauncher's `Configs.zip`; a Technic single-zip
/// pack). Modrinth and CurseForge do not use this: their
/// versions carry the archive itself in `ModpackVersion.files`.
#[derive(Debug, Clone)]
pub struct InstallPlan {
    pub manifest: crate::manifest::ParsedModpack,
    /// Archive to extract into the game directory (`None` when
    /// the pack is only its file list).
    pub overrides_archive: Option<InstallArchive>,
}

/// One archive to extract over the game directory at install
/// time (ATLauncher's `Configs.zip`, a Technic single-zip
/// pack). Downloaded and hash-validated like a provider
/// archive; extracted with the same traversal/size limits as
/// an overrides directory.
#[derive(Debug, Clone)]
pub struct InstallArchive {
    pub url: String,
    pub sha1: Option<String>,
    pub size: Option<u64>,
}

/// What kind of project a provider search is for. Modpacks
/// and mods share the same provider endpoints and the same
/// summary/version shapes — only the search filter differs
/// (Modrinth `project_type` facet, CurseForge class id) — so
/// one parameter covers both instead of a duplicated client.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProjectKind {
    #[default]
    Modpack,
    Mod,
}

impl ProjectKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Modpack => "modpack",
            Self::Mod => "mod",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "modpack" => Some(Self::Modpack),
            "mod" => Some(Self::Mod),
            _ => None,
        }
    }
}

/// Filters for a modpack search. All fields are optional; an
/// empty query lists the provider's most downloaded modpacks.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchFilters {
    /// Free-text query (empty = browse most popular).
    #[serde(default)]
    pub query: String,
    /// Minecraft version, e.g. `1.21.1`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game_version: Option<String>,
    /// Loader, e.g. `fabric`. Only filters versions when the
    /// provider supports it; the summary itself is unfiltered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loader: Option<LoaderType>,
    /// Maximum results (clamped by the provider, 1..=50).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// Results to skip (0-based page offset). Page N of size
    /// `limit` uses `offset = (N - 1) * limit`; `None` means 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<u32>,
    /// What kind of project to search for. Defaults to
    /// modpacks, so existing callers are unchanged; mod search
    /// passes `Mod`.
    #[serde(default)]
    pub project_type: ProjectKind,
}

impl SearchFilters {
    pub fn limit_or_default(&self) -> u32 {
        self.limit.unwrap_or(20).clamp(1, 50)
    }

    pub fn offset_or_default(&self) -> u32 {
        self.offset.unwrap_or(0)
    }
}

/// One modpack in a search result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModpackSummary {
    pub provider: ProviderKind,
    /// Provider project id (Modrinth base62 id, CurseForge
    /// numeric id as a string).
    pub project_id: String,
    /// URL slug, when the provider publishes one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_url: Option<String>,
    /// Total downloads, when the provider reports it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub downloads: Option<u64>,
    /// `true` when the provider marks this pack as a legacy
    /// pack (FTB `meta.isLegacy` — an old pack carried over
    /// into the current FTB API). Other providers report
    /// `false`; the flag only marks the pack, it never hides
    /// it — legacy packs install like any other.
    #[serde(default)]
    pub legacy: bool,
    /// Minecraft versions the pack's versions support.
    #[serde(default)]
    pub game_versions: Vec<String>,
    /// Loaders the pack's versions support.
    #[serde(default)]
    pub loaders: Vec<LoaderType>,
}

/// One downloadable file of a modpack version — the pack archive
/// itself (`.mrpack` / `.zip`), not the mods inside it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModpackFile {
    /// Relative path the file has *inside* the pack, or just the
    /// file name for a provider archive (e.g. `mods/jei.jar` for
    /// a manifest entry, `pack-1.0.0.mrpack` for a version file).
    pub path: String,
    /// Direct download URL, when the provider gives one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Expected SHA-1 hex digest, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha1: Option<String>,
    /// Expected size in bytes, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
}

/// One version of a modpack on a provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModpackVersion {
    pub provider: ProviderKind,
    pub project_id: String,
    /// Provider version id (Modrinth version id, CurseForge file
    /// id as a string).
    pub version_id: String,
    /// Human-readable version label, e.g. `1.4.0`.
    pub version_number: String,
    /// Display name of this version, when the provider has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Minecraft versions this version supports.
    #[serde(default)]
    pub game_versions: Vec<String>,
    /// Loaders this version supports.
    #[serde(default)]
    pub loaders: Vec<LoaderType>,
    /// The pack archives for this version (usually exactly one).
    #[serde(default)]
    pub files: Vec<ModpackFile>,
    /// When the provider published this version (RFC 3339, e.g.
    /// Modrinth's `date_published`). Used to order versions
    /// when the installed one is not in the compatible list;
    /// `None` when the provider does not report it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date_published: Option<String>,
}

/// Whether a provider is usable right now, and why not when it
/// is not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderStatus {
    pub provider: ProviderKind,
    pub configured: bool,
    /// Human-readable reason when `configured` is false
    /// (e.g. "needs a CurseForge API key").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// The contract every modpack provider implements (docs/07).
///
/// Share links (`curseforge.com/minecraft/share/{code}`) are
/// deliberately *not* part of this contract: the observed
/// `shared-profile` endpoint is undocumented and unconfirmed
/// (docs/07, ADR-007), so no provider implements `resolve_share`
/// and ZIP import stays the supported fallback.
#[async_trait]
pub trait ModpackProvider: Send + Sync {
    fn kind(&self) -> ProviderKind;

    /// `false` when the provider cannot be used yet (missing API
    /// key). Calls then fail with `NotConfigured`.
    fn is_configured(&self) -> bool;

    /// Search modpacks. An empty query returns the most
    /// downloaded packs.
    async fn search(&self, filters: &SearchFilters) -> Result<Vec<ModpackSummary>>;

    /// Details of one project (name, summary, icon, versions'
    /// game versions / loaders).
    async fn get_project(&self, project_id: &str) -> Result<ModpackSummary>;

    /// Versions of a project, newest first. `game_version` /
    /// `loader` narrow the list when given.
    async fn get_versions(
        &self,
        project_id: &str,
        game_version: Option<&str>,
        loader: Option<LoaderType>,
    ) -> Result<Vec<ModpackVersion>>;

    /// Resolve one file of a CurseForge-style manifest
    /// (project id + file id) to a downloadable file. Modrinth
    /// manifests carry their own URLs, so the Modrinth provider
    /// returns `Unsupported` here.
    async fn get_file(&self, project_id: &str, file_id: &str) -> Result<ModpackFile>;

    /// Install plan for one version of a project: the parsed
    /// manifest plus, optionally, an archive to extract over the
    /// game directory. Only providers whose versions have no
    /// single downloadable archive implement this (ATLauncher,
    /// FTB, Technic); the default is `Unsupported`, and the
    /// installer falls back to the archive in
    /// `ModpackVersion.files` for Modrinth/CurseForge.
    async fn install_manifest(&self, project_id: &str, version_id: &str) -> Result<InstallPlan> {
        let _ = (project_id, version_id);
        Err(crate::error::ModpackError::Unsupported(format!(
            "{} versions are installed from their archive file, not from an install manifest",
            self.kind().display_name()
        )))
    }

    /// Identify installed files by their SHA-1 hashes: returns
    /// the provider version each hash belongs to, keyed by the
    /// hash that was looked up. This is how the mod updater
    /// finds the origin of a mod the launcher did not install
    /// itself (installed mods carry no provider/project id —
    /// only the file on disk). The default is an empty map:
    /// providers without a hash lookup (CurseForge has no
    /// equivalent endpoint in this codebase) simply never
    /// identify a file, and those mods report "unknown origin"
    /// instead of a guessed update.
    async fn versions_by_hash(
        &self,
        sha1s: &[String],
    ) -> Result<std::collections::HashMap<String, ModpackVersion>> {
        let _ = sha1s;
        Ok(std::collections::HashMap::new())
    }
}
