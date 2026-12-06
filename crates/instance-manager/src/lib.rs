//! Instance lifecycle and job management.
//!
//! This crate owns the rules for creating, renaming and deleting
//! instances, and for tracking long-running jobs. It does not depend
//! on Tauri: the desktop app injects an `EventSink` so events can be
//! forwarded to the frontend without coupling the domain to IPC.

pub mod advanced;
pub mod install;
pub mod install_common;
pub mod instance_logs;
pub mod instance_manager;
pub mod job_manager;
pub mod launch;
pub mod layout;
pub mod loader;
pub mod memory;
pub mod mod_updates;
pub mod modpack;
pub(crate) mod persist;
pub mod profile_image;
pub mod reattach;
pub mod reconcile;
pub mod servers;

pub use install::{InstallError, VanillaInstaller};
pub use instance_manager::{CreateInstanceInput, InstanceManager, RenameInstanceInput};
pub use java_runtime::InstalledRuntime;
pub use job_manager::{EventSink, JobManager};
pub use launch::LaunchStatus;
pub use layout::SharedLayout;
pub use loader::LoaderInstallError;
pub use memory::{MemoryMeasurement, MemorySuggestion, MemoryVerdict};
pub use mod_manager::{BackupSelection, ModInfo, ResourcePackInfo, ShaderInfo, WorldInfo};
pub use mod_updates::{ModUpdateInfo, ModUpdateStatus};
pub use modpack::{
    ExportModpackOutcome, ImportModpackRequest, ImportSource, ModpackInstallError, ModpackInstaller,
};
pub use modpack_manager::ShareCodeOutcome;
pub use profile_image::{find_profile_image, profile_image_data_url};
pub use reconcile::StartupReconciliation;
pub use servers::{SavedServer, ServerStatus};

/// Validate an instance display name. Shared by the service and the
/// desktop command layer so both reject the same inputs.
pub fn validate_instance_name(name: &str) -> launcher_core::Result<()> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(launcher_core::LauncherError::validation(
            "instance name must not be empty",
        ));
    }
    if trimmed.chars().count() > 100 {
        return Err(launcher_core::LauncherError::validation(
            "instance name must be at most 100 characters",
        ));
    }
    if trimmed.contains(['/', '\\', '\0']) {
        return Err(launcher_core::LauncherError::validation(
            "instance name must not contain path separators",
        ));
    }
    Ok(())
}
