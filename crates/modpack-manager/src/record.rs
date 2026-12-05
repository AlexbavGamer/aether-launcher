//! The record of an imported modpack, persisted next to the
//! instance (`<instance>/modpack.json`).
//!
//! It is what makes export possible without re-downloading
//! anything: it remembers where each file came from (download
//! URL for Modrinth, project/file ids for CurseForge) and which
//! files were unavailable at import time. It never contains
//! tokens or secrets.

use launcher_core::Loader;
use serde::{Deserialize, Serialize};

use crate::manifest::{ModpackFileRef, ModpackFormat};
use crate::model::ProviderKind;
use crate::resolve::UnavailableFile;

/// What was imported into an instance, and from where.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportedModpack {
    /// Provider the pack came from, if any (`None` = plain ZIP).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<ProviderKind>,
    pub format: ModpackFormat,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_id: Option<String>,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub game_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loader: Option<Loader>,
    /// Files the manifest referenced, with their resolution
    /// (download URL / project ids) filled in.
    #[serde(default)]
    pub files: Vec<ModpackFileRef>,
    /// Files that could not be resolved at import time.
    #[serde(default)]
    pub unavailable: Vec<UnavailableFile>,
    /// Where the pack came from, when it is not a plain ZIP or a
    /// provider version: `"share-code"` for imports from a share
    /// code (see `share::SHARE_CODE_SOURCE`). Absent on older
    /// records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}
