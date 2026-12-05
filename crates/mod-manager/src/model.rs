//! Plain data for the content managed by this crate.
//!
//! These types are serde-serialisable so the desktop command layer
//! can turn them into DTOs without knowing the on-disk layout.

use serde::{Deserialize, Serialize};

/// One installed mod: a `.jar` (enabled) or `.jar.disabled`
/// (disabled) file in the instance's `mods/` directory.
///
/// Metadata comes from the JAR when it can be read
/// (`fabric.mod.json`, `quilt.mod.json` or `META-INF/mods.toml`);
/// a JAR without readable metadata still lists, with its file name
/// as its display name — mods are never executed to learn about
/// them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModInfo {
    /// File name on disk (`something.jar` or `something.jar.disabled`).
    pub file_name: String,
    /// Display name: from the mod metadata, else the file stem.
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub authors: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Which metadata format was found, if any:
    /// `fabric` / `quilt` / `forge` / `none`.
    pub source: String,
    pub enabled: bool,
    pub size_bytes: u64,
}

/// One resource pack: a `.zip` file or a folder in
/// `resourcepacks/`. `enabled` is read from `options.txt`
/// (`resourcePacks` list); a pack the game has never seen reports
/// `enabled: false`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourcePackInfo {
    /// File or directory name on disk.
    pub file_name: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// `zip` or `folder`.
    pub kind: String,
    pub enabled: bool,
    pub size_bytes: u64,
}

/// One shader pack: a `.zip` file or a folder in `shaderpacks/`.
/// `enabled` is read from `options.txt` (`shaderPack` key, the
/// OptiFine convention: the single selected pack, or `OFF`). Iris
/// keeps its own selection in `config/iris.properties`, so a
/// shader selected only there reports `enabled: false` here and
/// enabling one writes the OptiFine key — this is documented in
/// `resources.rs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShaderInfo {
    pub file_name: String,
    pub name: String,
    /// `zip` or `folder`.
    pub kind: String,
    pub enabled: bool,
    pub size_bytes: u64,
}

/// One world: a directory in `saves/` containing a `level.dat`
/// (directories without one are still listed, flagged
/// `has_level_dat: false`, so a half-copied world is visible
/// instead of silently hidden). Worlds have no enabled/disabled
/// state in Minecraft — they are chosen in-game — so there is no
/// toggle for them, only list / add / remove.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorldInfo {
    /// Directory name on disk.
    pub file_name: String,
    pub name: String,
    pub has_level_dat: bool,
    pub size_bytes: u64,
    /// Last modification time of the world directory, RFC 3339.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_modified: Option<String>,
}

/// Which user-data directories a backup includes. Game files
/// (`versions/`, `libraries/`, `assets/`) are never included:
/// they are re-downloaded with "Instalar Vanilla" after a
/// restore, so a backup stays small and portable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupSelection {
    pub saves: bool,
    pub mods: bool,
    pub resource_packs: bool,
    pub shaders: bool,
    pub config: bool,
    pub options: bool,
}

impl Default for BackupSelection {
    fn default() -> Self {
        Self {
            saves: true,
            mods: true,
            resource_packs: true,
            shaders: true,
            config: true,
            options: true,
        }
    }
}

/// Manifest stored at the root of a backup ZIP (`backup.json`),
/// next to the instance's `instance.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupManifest {
    pub format_version: u32,
    pub instance_name: String,
    pub game_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loader_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loader_version: Option<String>,
    pub created_at: String,
    pub selection: BackupSelection,
    pub entries: Vec<String>,
}
