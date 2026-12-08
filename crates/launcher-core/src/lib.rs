//! Common domain types for Stratus Launcher.
//!
//! This crate has no dependency on Tauri, the frontend, the filesystem
//! layout of a platform, or any external provider. It only defines the
//! vocabulary the other crates share: identifiers, errors, instances,
//! jobs and the events published to the UI.

pub mod atomic;
pub mod crash_log;
pub mod error;
pub mod events;
pub mod instance;
pub mod jobs;
pub mod platform;
pub mod process;
pub mod server;

pub use atomic::atomic_write;
pub use crash_log::{MAX_LOG_FILE_BYTES, RotatingFileWriter, install_panic_hook, logs_dir};
pub use error::{LauncherError, Result};
pub use events::{EventPayload, InstanceChange, StratusEvent};
pub use instance::{
    InstallStatus, Instance, Loader, LoaderType, ModpackInfo, Resolution, is_valid_game_version,
    is_valid_loader_version,
};
pub use jobs::{Job, JobError, JobKind, JobProgress, JobState, JobType};
pub use platform::{Arch, Os, Platform};
pub use process::hide_console_window;
pub use server::{DEFAULT_SERVER_PORT, ServerAddress};

/// Current version of the persisted instance configuration format.
/// Bumped only when a migration is added; old files must keep loading
/// through an explicit migration path, never by silent field drops.
pub const INSTANCE_SCHEMA_VERSION: u32 = 1;

/// Current version of the persisted global configuration format.
pub const CONFIG_SCHEMA_VERSION: u32 = 1;

/// Current version of the SQLite schema. See `launcher-storage` migrations.
pub const STORAGE_SCHEMA_VERSION: u32 = 3;
