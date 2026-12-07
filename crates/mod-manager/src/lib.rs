//! Local content management for Stratus Launcher (Fase 7).
//!
//! This crate owns everything the user manages *inside* an
//! instance's `.minecraft/` directory, plus instance
//! duplication, backup/restore and diagnostics. It has no
//! dependency on Tauri or the frontend: the desktop app injects
//! instance paths through `instance-manager`.
//!
//! Conventions (also in the README):
//!
//! - **Mods:** `.jar` is enabled, `.jar.disabled` is disabled —
//!   toggling only renames the file. Metadata is read from the
//!   JAR (`fabric.mod.json`, `quilt.mod.json`,
//!   `META-INF/mods.toml`); a mod is never executed.
//! - **Resource packs:** enabled state lives in `options.txt`
//!   (`resourcePacks` list).
//! - **Shaders:** enabled state lives in `options.txt`
//!   (`shaderPack` key, the OptiFine convention). Iris keeps its
//!   own selection elsewhere; see `resources.rs`.
//! - **Worlds:** directories in `saves/`; no enable/disable
//!   (Minecraft picks worlds in-game). Adding a world takes a
//!   `.zip` with a `level.dat`.
//! - **Backups:** ZIPs with `backup.json` + `instance.json` +
//!   user data (`saves/`, `mods/`, `resourcepacks/`,
//!   `shaderpacks/`, `config/`, `options.txt`). Game files are
//!   never included — they are re-downloaded after a restore.
//! - **Diagnostics:** a redacted JSON report — no tokens,
//!   secrets or home-directory paths.

pub mod backup;
pub mod diagnostics;
pub mod error;
pub mod metadata;
pub mod model;
pub mod mods;
pub mod options;
pub mod resources;

pub use backup::{InspectedBackup, export_backup, extract_backup, inspect_backup};
pub use diagnostics::{
    DiagnosticsInput, InstanceSummary, JavaSummary, JobSummary, build_diagnostics, redact_text,
    redact_value,
};
pub use error::{ModError, Result};
pub use metadata::{ModMetadata, read_mod_metadata, read_pack_description};
pub use model::{
    BackupManifest, BackupSelection, ModInfo, ResourcePackInfo, ShaderInfo, WorldInfo,
};
pub use mods::{
    MAX_MOD_BYTES, add_mod, copy_dir_recursive, dir_size, list_mods, remove_mod, set_mod_enabled,
    validate_mod_file_name,
};
pub use options::OptionsFile;
pub use resources::{
    MAX_PACK_BYTES, add_resource_pack, add_shader, add_world, list_resource_packs, list_shaders,
    list_worlds, remove_resource_pack, remove_shader, remove_world, set_resource_pack_enabled,
    set_shader_enabled, validate_pack_name, validate_zip_path,
};
