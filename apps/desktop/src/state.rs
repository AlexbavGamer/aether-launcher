use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use auth_manager::AccountManager;
use instance_manager::{InstanceManager, JobManager};
use launcher_config::AppConfig;

/// Shared state held by Tauri and injected into every command.
/// The config is loaded once at startup and kept behind a lock so
/// `update_config` can refresh the in-memory copy (P-12); the
/// managers own the SQLite paths derived from it. The config field
/// is read by the `get_config` / `update_config` commands (P-12:
/// kept and used, not removed).
pub struct AppState {
    pub config: RwLock<AppConfig>,
    pub instances: InstanceManager,
    pub jobs: Arc<JobManager>,
    /// Fase 4: Microsoft accounts (metadata in
    /// `<data-root>/accounts/`, refresh tokens in the OS keyring).
    pub accounts: Arc<AccountManager>,
    /// The data root this process was started with. The in-memory
    /// config's `data_root` can point at a new root after
    /// `change_data_root`, but the managers keep using this one
    /// until the restart — so it is the migration source, and the
    /// root the Settings page shows as "current".
    pub startup_data_root: PathBuf,
}

impl AppState {
    pub fn load(
        config: AppConfig,
        jobs: JobManager,
        instances: InstanceManager,
        accounts: Arc<AccountManager>,
    ) -> Self {
        Self {
            startup_data_root: config.effective_data_root(),
            config: RwLock::new(config),
            jobs: Arc::new(jobs),
            instances,
            accounts,
        }
    }
}
