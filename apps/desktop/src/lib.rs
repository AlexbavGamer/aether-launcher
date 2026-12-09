pub mod commands;
pub mod events;
pub mod state;

use std::sync::Arc;

use auth_manager::{AccountManager, AuthConfig, KeyringTokenStore};
use instance_manager::{InstanceManager, JobManager};
use launcher_config::AppConfig;
use launcher_core::crash_log::{MAX_LOG_FILE_BYTES, RotatingFileWriter};
use tauri::Manager;
use tracing_subscriber::prelude::*;
use tracing_subscriber::{EnvFilter, fmt};

use crate::events::TauriEventSink;
use crate::state::AppState;

/// Build the Tauri application. Kept in `lib.rs` (not `main.rs`) so
/// tests can construct the app without launching a window.
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Crash evidence first, before anything that could panic:
    // the data root is computed here (same rule as
    // `load_config`) so the panic hook and the log file exist
    // from the very start. Logging used to go only to
    // stdout/stderr, which do not exist for the installed `.exe`
    // on Windows — a crash left no trace at all. The root is the
    // RESOLVED one (env override > pointer > default), so the
    // logs live next to the data they describe.
    let env_override = std::env::var("STRATUS_DATA_DIR")
        .ok()
        .map(std::path::PathBuf::from);
    let data_root = launcher_config::data_root::resolve_data_root(env_override).effective;
    let logs_dir = launcher_core::crash_log::ensure_logs_dir(&data_root)
        .unwrap_or_else(|_| launcher_core::crash_log::logs_dir(&data_root));
    launcher_core::install_panic_hook(&logs_dir);
    // Allocation failures abort the process instead of
    // unwinding, so the panic hook never sees them: record the
    // directory the reporting allocator writes its report to.
    // (Stable Rust has no alloc-error hook API; see
    // `crash_log::ReportingAllocator`.)
    launcher_core::crash_log::install_alloc_error_hook(&logs_dir);
    init_logging(&logs_dir);

    // One line per startup: version + commit, so a log file
    // always says which build produced it. (`STRATUS_COMMIT`
    // comes from build.rs; `CARGO_PKG_VERSION` is the workspace
    // version synced by `scripts/sync-version.mjs`.)
    tracing::info!(
        "Stratus Launcher v{} (commit {})",
        env!("CARGO_PKG_VERSION"),
        env!("STRATUS_COMMIT")
    );

    // Previous-session crash evidence: a heartbeat without a
    // clean-shutdown marker means the last run died
    // unexpectedly — preserve the last step (and log it) before
    // this run overwrites the heartbeat. Every run starts
    // "unclean": the marker is removed here and only recreated
    // when the event loop exits normally.
    if let Some(unexpected) = launcher_core::crash_log::check_unexpected_exit(&logs_dir) {
        tracing::error!("{}", unexpected.summary);
    }
    launcher_core::crash_log::remove_shutdown_marker(&logs_dir);

    // Data root can be overridden for development / tests:
    // `STRATUS_DATA_DIR=/tmp/stratus-dev`
    let config = load_config();
    if let Err(err) = config.validate() {
        tracing::error!("invalid configuration: {err}");
    }

    // The setup closure and the run-event closure each need the
    // logs directory: clone it up front, since both closures
    // capture by move.
    let heartbeat_dir = logs_dir.clone();
    let exit_logs_dir = logs_dir.clone();

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        // Auto-updater (Tauri v2, canal stable via GitHub Releases):
        // `tauri-plugin-process` fornece o `relaunch()` depois de
        // instalar a atualização; `tauri-plugin-updater` verifica o
        // `latest.json` da release. A chave pública está em
        // `tauri.conf.json` (`plugins.updater.pubkey`, key id
        // F52E655C1C83E708) e a privada nos secrets do repo — sem
        // ela a verificação de assinatura falha e o `check()`
        // retorna erro. Ver docs/RELEASING.md.
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(move |app| {
            let sink = TauriEventSink::new(app.handle().clone()).into_arc();
            let jobs = match JobManager::new(config.database_path(), Arc::clone(&sink)) {
                Ok(jobs) => jobs.with_heartbeat_dir(heartbeat_dir),
                Err(err) => {
                    tracing::error!("failed to open job database: {err}");
                    return Err(Box::new(err) as Box<dyn std::error::Error>);
                }
            };
            let instances = InstanceManager::new(config.clone(), jobs.clone(), sink);
            // Apply the saved settings that take effect without
            // a restart (download limits go to the process-wide
            // limiter; memory defaults and the default Java go to
            // the manager's live config). `update_config` calls
            // the same refresh after a save.
            instances.refresh_config(config.clone());
            // P-1/P-5: reconcile `instance.json` on disk with the
            // SQLite index (re-index what the index lost, report
            // orphans) and reset installs interrupted by a crash
            // from `Installing` to `Failed`. Best-effort: a
            // reconciliation failure is logged, it must not stop
            // the app from opening.
            match instances.reconcile_on_startup() {
                Ok(report) => {
                    if !report.is_empty() {
                        tracing::info!(
                            reindexed = report.reindexed.len(),
                            repaired_rows = report.repaired_rows.len(),
                            orphan_rows = report.orphan_rows.len(),
                            orphan_dirs = report.orphan_dirs.len(),
                            reset_installing = report.reset_installing.len(),
                            reset_loader_installing = report.reset_loader_installing.len(),
                            "startup reconciliation finished"
                        );
                    }
                }
                Err(err) => {
                    tracing::error!("startup reconciliation failed: {err}");
                }
            }
            // Re-attach to games that were still running when the
            // launcher closed: the game survives the launcher, so
            // a restart must re-find it instead of reporting "not
            // running" and letting the user start a second copy.
            // Best-effort like the reconciliation above — a
            // failure here must not stop the app from opening.
            match tauri::async_runtime::block_on(instances.reattach_running_games()) {
                Ok(reattached) => {
                    if !reattached.is_empty() {
                        tracing::info!(
                            count = reattached.len(),
                            "re-attached to games still running from the previous session"
                        );
                    }
                }
                Err(err) => {
                    tracing::error!("could not re-attach to running games: {err}");
                }
            }
            // Fase 4: accounts. Refresh tokens go to the OS
            // keyring; on a machine without one (no Secret
            // Service / Keychain / Credential Manager) the login
            // fails honestly instead of falling back to plaintext.
            let mut auth_config = AuthConfig::default();
            if let Some(client_id) = &config.auth.microsoft_client_id {
                auth_config.client_id = client_id.clone();
            }
            let accounts = Arc::new(AccountManager::with_config(
                &config.effective_data_root(),
                Arc::new(KeyringTokenStore),
                auth_config,
            ));
            let instances = instances.with_auth_manager(Arc::clone(&accounts));
            // Fase 6: CurseForge API key from the app config
            // (`providers.curseforge_api_key`), unless the
            // environment already provides one
            // (`CURSEFORGE_API_KEY`, which wins). Without a key
            // the CurseForge provider reports "not configured"
            // and ZIP import keeps working.
            let instances = if std::env::var(provider_curseforge::CURSEFORGE_API_KEY_ENV).is_err() {
                match &config.providers.curseforge_api_key {
                    Some(key) if !key.trim().is_empty() => {
                        let registry = modpack_manager::ModpackManager::new()
                            .with_provider(Arc::new(provider_modrinth::ModrinthClient::new()))
                            .with_provider(Arc::new(provider_curseforge::CurseForgeClient::new(
                                Some(key.clone()),
                            )))
                            .with_provider(Arc::new(provider_atlauncher::ATLauncherClient::new()))
                            .with_provider(Arc::new(provider_ftb::FTBClient::new()))
                            .with_provider(Arc::new(provider_technic::TechnicClient::new()));
                        instances.with_modpack_manager(Arc::new(registry))
                    }
                    _ => instances,
                }
            } else {
                instances
            };
            app.manage(AppState::load(config, jobs, instances, accounts));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_instances,
            commands::create_instance,
            commands::rename_instance,
            commands::delete_instance,
            commands::open_instance_folder,
            commands::get_download_jobs,
            commands::cancel_job,
            commands::clear_finished_jobs,
            commands::get_game_versions,
            commands::install_vanilla,
            commands::change_game_version,
            commands::get_loader_versions,
            commands::install_loader,
            commands::verify_loader_install,
            commands::remove_loader,
            commands::set_instance_java,
            commands::suggest_instance_memory,
            commands::set_instance_memory,
            commands::get_memory_measurement,
            commands::launch_instance,
            commands::stop_instance,
            commands::get_launch_status,
            commands::get_game_logs,
            commands::list_instance_servers,
            commands::ping_minecraft_server,
            commands::list_launcher_logs,
            commands::read_launcher_log,
            commands::export_launcher_log,
            commands::open_logs_folder,
            commands::list_instance_logs,
            commands::read_instance_log,
            commands::export_instance_log,
            commands::open_instance_logs_folder,
            commands::open_url,
            commands::begin_account_login,
            commands::finish_account_login,
            commands::cancel_account_login,
            commands::begin_device_code_login,
            commands::finish_device_code_login,
            commands::cancel_device_code_login,
            commands::list_accounts,
            commands::get_default_account,
            commands::set_default_account,
            commands::remove_account,
            commands::refresh_account,
            commands::add_offline_account,
            commands::get_provider_status,
            commands::search_modpacks,
            commands::get_modpack_project,
            commands::get_modpack_versions,
            commands::import_modpack,
            commands::export_modpack,
            commands::get_instance_modpack,
            commands::generate_modpack_share_code,
            commands::import_modpack_from_code,
            commands::search_mods,
            commands::get_mod_versions,
            commands::install_mod,
            commands::list_mods,
            commands::set_mod_enabled,
            commands::remove_mod,
            commands::add_mod,
            commands::check_mod_updates,
            commands::update_mod,
            commands::update_all_mods,
            commands::list_resource_packs,
            commands::set_resource_pack_enabled,
            commands::remove_resource_pack,
            commands::add_resource_pack,
            commands::list_shaders,
            commands::set_shader_enabled,
            commands::remove_shader,
            commands::add_shader,
            commands::list_worlds,
            commands::remove_world,
            commands::add_world,
            commands::duplicate_instance,
            commands::backup_instance,
            commands::restore_instance,
            commands::export_diagnostics,
            commands::get_config,
            commands::update_config,
            commands::get_data_root_info,
            commands::inspect_data_root,
            commands::change_data_root,
            commands::restart_app,
            commands::list_java_runtimes,
            commands::install_java_runtime,
            commands::install_java_runtime_for_instance,
            commands::remove_java_runtime,
        ])
        .build(tauri::generate_context!())
        .unwrap_or_else(|err| {
            tracing::error!("Tauri failed to start: {err}");
            std::process::exit(1);
        })
        .run(move |_app_handle, event| {
            // Clean shutdown only: the marker is what tells the
            // next start that this run ended normally. It is
            // NOT created on `ExitRequested` (which can be
            // prevented and is not a clean shutdown).
            if let tauri::RunEvent::Exit = event {
                let _ = launcher_core::crash_log::mark_clean_shutdown(&exit_logs_dir);
            }
        });
}

/// Log to stdout *and* to `<data-root>/logs/stratus.log`
/// (rotating, 10 MiB per file, 2 old files kept). The file is
/// what makes a crash diagnosable on Windows, where the
/// installed `.exe` has no console: without it, a crash left
/// no trace at all. The file receives the same events as
/// stdout — the launcher never logs tokens or passwords, so
/// neither destination can leak credentials. A log directory
/// that cannot be created falls back to stdout only; logging
/// must never stop the app from opening.
fn init_logging(logs_dir: &std::path::Path) {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let stdout_layer = fmt::layer().with_writer(std::io::stdout);
    let file_writer = FileMakeWriter::new(logs_dir.join("stratus.log"));
    let file_layer = fmt::layer().with_writer(file_writer).with_ansi(false);
    let subscriber = tracing_subscriber::registry()
        .with(filter)
        .with(stdout_layer)
        .with(file_layer);
    let _ = tracing::subscriber::set_global_default(subscriber);
}

/// `MakeWriter` adapter around the rotating file writer: one
/// writer is shared by every log event (behind a mutex), so
/// rotation stays consistent. The mutex is poison-tolerant —
/// a panic during a write must not break later logging — and
/// the panic hook deliberately does *not* use this writer (it
/// writes its crash report with a plain `fs::write`, so it can
/// never block on this lock).
#[derive(Clone)]
struct FileMakeWriter {
    inner: Arc<std::sync::Mutex<RotatingFileWriter>>,
}

impl FileMakeWriter {
    fn new(path: std::path::PathBuf) -> Self {
        Self {
            inner: Arc::new(std::sync::Mutex::new(RotatingFileWriter::new(
                path,
                MAX_LOG_FILE_BYTES,
            ))),
        }
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for FileMakeWriter {
    type Writer = FileWriterGuard<'a>;

    fn make_writer(&'a self) -> Self::Writer {
        FileWriterGuard(
            self.inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        )
    }
}

struct FileWriterGuard<'a>(std::sync::MutexGuard<'a, RotatingFileWriter>);

impl std::io::Write for FileWriterGuard<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

fn load_config() -> AppConfig {
    let env_override = std::env::var("STRATUS_DATA_DIR")
        .ok()
        .map(std::path::PathBuf::from);
    let env_active = env_override.is_some();
    let resolution = launcher_config::data_root::resolve_data_root(env_override);
    if let Some(warning) = &resolution.warning {
        tracing::warn!("{warning}");
    }
    let data_root = resolution.effective;
    let path = AppConfig::default_path(&data_root);
    let mut config = match AppConfig::load_from(&path) {
        Ok(config) => config,
        Err(err) => {
            // P-7: a config file the user may have edited by hand
            // (CurseForge API key, custom Microsoft client ID)
            // must never be silently replaced by defaults. Back
            // it up first, and log an error — the backup path is
            // the visible warning until the Settings UI can show
            // one (the file is kept, so nothing is lost).
            if path.exists() {
                let stamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let backup = path.with_file_name(format!("config.json.corrupt-{stamp}.bak"));
                match std::fs::copy(&path, &backup) {
                    Ok(_) => tracing::error!(
                        "could not load config at {} ({err}); the file was backed up to {} and defaults are in use — check the backup for lost settings (e.g. CurseForge API key, Microsoft client ID)",
                        path.display(),
                        backup.display()
                    ),
                    Err(copy_err) => tracing::error!(
                        "could not load config at {} ({err}) and could not back it up ({copy_err}); defaults are in use",
                        path.display()
                    ),
                }
            } else {
                tracing::warn!("could not load config, using defaults: {err}");
            }
            AppConfig::default()
        }
    };
    // The pointer (or the env override) decides where the data
    // lives; the field inside the file is kept in sync so a
    // hand-edited config cannot silently point elsewhere.
    let default_root = AppConfig::default_data_root();
    config.data_root = if launcher_config::data_root::paths_equal(&data_root, &default_root) {
        None
    } else {
        Some(data_root.clone())
    };
    // P-12: only rewrite the file when something actually
    // changed (a migration stamped a new schema version, the
    // data-root override, or a corrupt file was replaced by
    // defaults). A plain startup must not re-stamp it. The
    // pointer is synced by the same rule — except when the env
    // override is active or the resolution fell back with a
    // warning, in which case the pointer is left untouched (an
    // env session must not disturb it, and a missing drive must
    // not erase the choice).
    let save_path = AppConfig::default_path(&config.effective_data_root());
    let changed = match std::fs::read_to_string(&save_path) {
        Ok(text) => {
            let on_disk: serde_json::Value =
                serde_json::from_str(&text).unwrap_or(serde_json::Value::Null);
            let current: serde_json::Value =
                serde_json::to_value(&config).unwrap_or(serde_json::Value::Null);
            on_disk != current
        }
        Err(_) => true, // No file yet: write the defaults.
    };
    let pointer_ok = match (
        launcher_config::data_root::read_data_root_pointer(&default_root),
        &config.data_root,
    ) {
        (Some(pointer), Some(want)) => launcher_config::data_root::paths_equal(&pointer, want),
        (None, None) => true,
        _ => false,
    };
    if changed || !pointer_ok {
        let sync_pointer_file = !env_active && resolution.warning.is_none();
        if let Err(err) = config.save_with_pointer(sync_pointer_file) {
            tracing::warn!("could not persist config: {err}");
        }
    }
    config
}
