//! Tauri commands — the thin IPC layer (docs/08).
//!
//! Phase 1 commands manage instances and jobs
//! (`open_instance_folder` opens the instance directory in the
//! system file manager); Phase 2 adds
//! `get_game_versions` (Mojang manifest) and `install_vanilla`
//! (transactional Vanilla install); Phase 3 adds Java and launch;
//! Phase 4 adds Microsoft accounts (`begin_account_login`,
//! `finish_account_login`, `cancel_account_login`,
//! `begin_device_code_login`, `finish_device_code_login`,
//! `cancel_device_code_login`, `list_accounts`,
//! `get_default_account`, `set_default_account`,
//! `remove_account`, `refresh_account`, `add_offline_account`); Phase 5 adds loaders
//! (`get_loader_versions`, `install_loader`,
//! `verify_loader_install`, `remove_loader`); Phase 6 adds
//! modpacks; Phase 7 adds content management (`list_mods`,
//! `set_mod_enabled`, `remove_mod`, `add_mod`,
//! `list_resource_packs`, `list_shaders`, `list_worlds`, …),
//! mod updates (`check_mod_updates`, `update_mod`,
//! `update_all_mods` — Modrinth hash lookup, see
//! `instance-manager/src/mod_updates.rs`),
//! instance duplication and backup/restore
//! (`duplicate_instance`, `backup_instance`,
//! `restore_instance`) and diagnostics (`export_diagnostics`).
//! The Logs page reads the launcher's own log files
//! (`list_launcher_logs`, `read_launcher_log`,
//! `export_launcher_log`, `open_logs_folder`) — read-only, and
//! never the per-instance game logs (`get_game_logs`).
//!
//! Paths (S-10): commands that take a file path (`export_*`,
//! `backup_*`, `restore_*`, `add_*`, `set_instance_java`) accept
//! arbitrary paths on purpose. This is a desktop app running as
//! the user on their own machine: the paths come from the user's
//! own file dialogs or their own settings, and there is no
//! sandbox boundary to defend — the same user could run any
//! binary directly. Values that end up executed (the Java
//! executable, launch arguments from a restored `instance.json`)
//! are validated separately (S-2).
//! Each one validates its input, delegates to
//! `InstanceManager` / `JobManager` / `AccountManager`, and
//! returns a versioned DTO. Errors are returned as a structured
//! `{code, message}` object (T-4): the frontend's
//! `invokeErrorMessage` reads `message`, and `code` lets it
//! branch on the failure kind without parsing text. The DTO
//! shapes themselves are unchanged (`api_version` stays 1);
//! only the rejection payload changed, from a bare string to
//! the object.

pub mod dto;

use dto::{
    AccountDto, AppConfigDto, CreateInstanceRequest, DataRootChangeDto, DataRootInfoDto,
    DataRootInspectionDto, DeviceCodeStartDto, GameLogDto, GameVersionDto, InstanceDto,
    JavaRuntimeDto, JobDto, LaunchStatusDto, LoaderVersionDto, LoginStartDto, MemoryMeasurementDto,
    MemorySuggestionDto, RenameInstanceRequest, ServerDto, ServerStatusDto, UpdateAppConfigRequest,
};
use instance_manager::{CreateInstanceInput, RenameInstanceInput};
use launcher_config::AppConfig;
use launcher_core::{Job, LauncherError, LoaderType, ServerAddress};
use serde::Serialize;
use tauri::{AppHandle, State};
use tracing::error;
use uuid::Uuid;

use crate::state::AppState;

/// Structured command error (T-4): Tauri serializes this as
/// the `invoke()` rejection, so the frontend receives
/// `{code, message}` instead of a bare string.
#[derive(Debug, Clone, Serialize)]
pub struct CommandError {
    pub code: String,
    pub message: String,
}

impl CommandError {
    fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }

    fn validation(message: impl Into<String>) -> Self {
        Self::new("validation", message)
    }
}

impl From<LauncherError> for CommandError {
    fn from(err: LauncherError) -> Self {
        error!(code = err.code(), "command failed: {err}");
        Self::new(err.code(), err.to_string())
    }
}

type CmdResult<T> = std::result::Result<T, CommandError>;

fn map_err(err: LauncherError) -> CommandError {
    CommandError::from(err)
}

fn parse_id(raw: &str) -> CmdResult<Uuid> {
    Uuid::parse_str(raw).map_err(|_| CommandError::validation(format!("invalid id: {raw}")))
}

#[tauri::command]
pub async fn get_instances(state: State<'_, AppState>) -> CmdResult<Vec<InstanceDto>> {
    let instances = state.instances.list_instances().map_err(map_err)?;
    Ok(instances.iter().map(InstanceDto::from_instance).collect())
}

#[tauri::command]
pub async fn create_instance(
    state: State<'_, AppState>,
    input: CreateInstanceRequest,
) -> CmdResult<InstanceDto> {
    let input = CreateInstanceInput::try_from(input).map_err(map_err)?;
    let instance = state
        .instances
        .create_instance(input)
        .await
        .map_err(map_err)?;
    Ok(InstanceDto::from_instance(&instance))
}

#[tauri::command]
pub async fn rename_instance(
    state: State<'_, AppState>,
    input: RenameInstanceRequest,
) -> CmdResult<InstanceDto> {
    let id = parse_id(&input.id)?;
    let instance = state
        .instances
        .rename_instance(RenameInstanceInput {
            id,
            new_name: input.new_name,
        })
        .await
        .map_err(map_err)?;
    Ok(InstanceDto::from_instance(&instance))
}

#[tauri::command]
pub async fn delete_instance(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    let id = parse_id(&id)?;
    state.instances.delete_instance(id).await.map_err(map_err)?;
    Ok(())
}

#[tauri::command]
pub async fn open_instance_folder(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    let id = parse_id(&id)?;
    let instance = state.instances.get_instance(id).map_err(map_err)?;
    let path = std::path::Path::new(&instance.game_directory);
    if !path.is_dir() {
        return Err(CommandError::new(
            "io",
            format!("instance directory does not exist: {}", path.display()),
        ));
    }

    open_in_file_manager(path)
}

#[tauri::command]
pub async fn get_download_jobs(state: State<'_, AppState>) -> CmdResult<Vec<JobDto>> {
    let jobs: Vec<Job> = state.jobs.list().await;
    Ok(jobs.iter().map(JobDto::from_job).collect())
}

// ----------------------------------------------------------------
// Configuração global (P-13, `launcher-config`).
//
// `get_config` reads the config loaded at startup;
// `update_config` applies a partial update, validates it with
// `AppConfig::validate`, persists it to `config.json`, and writes
// the new values back into the in-memory `AppState.config`, so
// `get_config` reflects them without a restart. It also pushes
// the new config into the instance manager's live config (memory
// defaults, default Java) and the process-wide download limits,
// so those settings take effect on save.
// NOTE: the managers built from the config at startup (auth client
// id, CurseForge key, data roots) are NOT rebuilt by this command
// — values that only startup consumes take effect after a restart.
// The Settings page says so next to the form.
// ----------------------------------------------------------------

/// The current global configuration.
#[tauri::command]
pub async fn get_config(state: State<'_, AppState>) -> CmdResult<AppConfigDto> {
    let config = state
        .config
        .read()
        .map_err(|_| CommandError::new("internal", "configuration lock is poisoned"))?;
    Ok(AppConfigDto::from_config(&config))
}

/// Apply a partial config update (only the fields present in
/// `input` change), validate, persist to `config.json`, and refresh
/// the in-memory copy so later `get_config` calls see the new
/// values without a restart. The instance manager's live config
/// and the download limits are refreshed too, so memory defaults,
/// the default Java and the download settings take effect on save
/// (auth client id and CurseForge key still need a restart — see
/// the note above). Returns the resulting configuration.
#[tauri::command]
pub async fn update_config(
    state: State<'_, AppState>,
    input: UpdateAppConfigRequest,
) -> CmdResult<AppConfigDto> {
    let current = state
        .config
        .read()
        .map_err(|_| CommandError::new("internal", "configuration lock is poisoned"))?;
    let mut config = current.clone();
    drop(current);
    input.apply_to(&mut config);
    config.validate().map_err(map_err)?;
    // Save the canonical config AND sync the data-root pointer,
    // so a settings save never loses a custom data root (the
    // pointer is what makes the choice survive a restart).
    config
        .save_with_pointer(pointer_sync_allowed())
        .map_err(map_err)?;
    let mut guard = state
        .config
        .write()
        .map_err(|_| CommandError::new("internal", "configuration lock is poisoned"))?;
    *guard = config.clone();
    drop(guard);
    state.instances.refresh_config(config.clone());
    Ok(AppConfigDto::from_config(&config))
}

/// Whether a settings save may sync the data-root pointer: never
/// when the env override is active (that session must not disturb
/// it) and never when the resolution fell back with a warning (a
/// missing drive must not erase the choice).
fn pointer_sync_allowed() -> bool {
    if std::env::var("STRATUS_DATA_DIR").is_ok() {
        return false;
    }
    launcher_config::data_root::resolve_data_root(None)
        .warning
        .is_none()
}

/// Data-root state for the Settings page: the root this session
/// actually uses, the root configured for the next restart, and
/// whether the env override disables the picker.
#[tauri::command]
pub async fn get_data_root_info(state: State<'_, AppState>) -> CmdResult<DataRootInfoDto> {
    let config = state
        .config
        .read()
        .map_err(|_| CommandError::new("internal", "configuration lock is poisoned"))?;
    let resolution = launcher_config::data_root::resolve_data_root(
        std::env::var("STRATUS_DATA_DIR")
            .ok()
            .map(std::path::PathBuf::from),
    );
    Ok(DataRootInfoDto {
        api_version: dto::API_VERSION,
        current_root: state.startup_data_root.to_string_lossy().to_string(),
        configured_root: config
            .data_root
            .as_ref()
            .map(|p| p.to_string_lossy().to_string()),
        default_root: AppConfig::default_data_root().to_string_lossy().to_string(),
        env_override: std::env::var("STRATUS_DATA_DIR").is_ok(),
        warning: resolution.warning,
        instances_root: config
            .instances_root
            .as_ref()
            .map(|p| p.to_string_lossy().to_string()),
    })
}

/// Validate and classify a candidate data root. No changes are
/// made: the Settings page shows the outcome in a confirmation
/// modal before calling `change_data_root`.
#[tauri::command]
pub async fn inspect_data_root(
    state: State<'_, AppState>,
    path: String,
) -> CmdResult<DataRootInspectionDto> {
    let config = state
        .config
        .read()
        .map_err(|_| CommandError::new("internal", "configuration lock is poisoned"))?;
    let inspection = launcher_config::data_root::inspect_data_root_candidate(
        &state.startup_data_root,
        std::path::Path::new(&path),
        config.instances_root.as_deref(),
    )
    .map_err(map_err)?;
    Ok(DataRootInspectionDto::from_inspection(&inspection))
}

/// Change the data root. Validates the destination again
/// server-side, refuses while a game runs or jobs are active,
/// then migrates according to `mode`:
/// - `move`: copy the whole tree (source untouched), verify the
///   copy, then switch the pointer; the old folder is kept.
/// - `fresh`: start empty in the new folder (current data stays
///   where it is).
/// - `adopt`: the destination already holds Stratus data — only
///   the pointer moves, the destination's own config is kept.
///
/// The new root only takes effect after a restart.
#[tauri::command]
pub async fn change_data_root(
    state: State<'_, AppState>,
    new_root: String,
    mode: String,
) -> CmdResult<DataRootChangeDto> {
    use launcher_config::data_root::{
        DataRootTargetKind, copy_data_root_tree, inspect_data_root_candidate, sync_pointer,
        verify_data_root_copy,
    };
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum ChangeMode {
        Move,
        Fresh,
        Adopt,
    }
    let mode = match mode.as_str() {
        "move" => ChangeMode::Move,
        "fresh" => ChangeMode::Fresh,
        "adopt" => ChangeMode::Adopt,
        other => {
            return Err(CommandError::validation(format!(
                "unknown data root mode: {other}"
            )));
        }
    };
    if std::env::var("STRATUS_DATA_DIR").is_ok() {
        return Err(CommandError::validation(
            "a pasta de dados está fixada pela variável de ambiente STRATUS_DATA_DIR; remova-a para trocar pela interface",
        ));
    }
    let new_root = std::path::PathBuf::from(new_root);
    let current = state.startup_data_root.clone();
    let instances_root = {
        let config = state
            .config
            .read()
            .map_err(|_| CommandError::new("internal", "configuration lock is poisoned"))?;
        config.instances_root.clone()
    };
    let inspection = inspect_data_root_candidate(&current, &new_root, instances_root.as_deref())
        .map_err(map_err)?;
    let mode_matches = matches!(
        (mode, inspection.kind),
        (ChangeMode::Adopt, DataRootTargetKind::Adopt)
            | (
                ChangeMode::Move | ChangeMode::Fresh,
                DataRootTargetKind::Empty
            )
    );
    if !mode_matches {
        return Err(CommandError::validation(inspection.reason.unwrap_or_else(
            || "o modo escolhido não combina com a pasta de destino".to_string(),
        )));
    }
    if state.instances.any_game_running().await {
        return Err(CommandError::validation(
            "feche o jogo antes de trocar a pasta de dados",
        ));
    }
    if state
        .jobs
        .list()
        .await
        .iter()
        .any(|job| !job.state.is_terminal())
    {
        return Err(CommandError::validation(
            "aguarde os downloads e instalações terminarem antes de trocar a pasta de dados",
        ));
    }
    // The copy can move gigabytes: run it off the async runtime
    // so other commands keep answering while it works.
    let (files_copied, bytes_copied, skipped_symlinks) = match mode {
        ChangeMode::Move => {
            let (src, dst) = (current.clone(), new_root.clone());
            let report = tokio::task::spawn_blocking(move || {
                let report = copy_data_root_tree(&src, &dst)?;
                verify_data_root_copy(&src, &dst, &report)?;
                Ok::<_, LauncherError>(report)
            })
            .await
            .map_err(|_| CommandError::new("internal", "a migração foi interrompida"))?
            .map_err(map_err)?;
            (report.files, report.bytes, report.skipped_symlinks)
        }
        ChangeMode::Fresh => {
            std::fs::create_dir_all(new_root.join("config"))
                .map_err(|e| map_err(LauncherError::from(e)))?;
            (0, 0, 0)
        }
        ChangeMode::Adopt => (0, 0, 0),
    };
    let mut config = state
        .config
        .write()
        .map_err(|_| CommandError::new("internal", "configuration lock is poisoned"))?;
    config.data_root = Some(new_root.clone());
    match mode {
        // Adopt keeps the destination's own config: only the
        // pointer moves. Move/fresh write the current session's
        // config as the new canonical one (and sync the pointer).
        ChangeMode::Adopt => sync_pointer(&new_root).map_err(map_err)?,
        _ => config.save_with_pointer(true).map_err(map_err)?,
    }
    let dto = DataRootChangeDto {
        api_version: dto::API_VERSION,
        new_root: new_root.to_string_lossy().to_string(),
        old_root: current.to_string_lossy().to_string(),
        mode: match mode {
            ChangeMode::Move => "move",
            ChangeMode::Fresh => "fresh",
            ChangeMode::Adopt => "adopt",
        }
        .to_string(),
        files_copied,
        bytes_copied,
        skipped_symlinks,
        needs_restart: true,
    };
    state.instances.refresh_config(config.clone());
    drop(config);
    Ok(dto)
}

/// Restart the launcher process now. A data-root change only
/// takes effect after a restart, so the Settings page offers
/// this right after `change_data_root` succeeds. The restart is
/// requested on the event loop (not forced here), so the command
/// returns normally and the frontend can show "restarting".
#[tauri::command]
pub fn restart_app(app: AppHandle) {
    app.request_restart();
}

/// Game versions from the Mojang manifest (releases + snapshots,
/// newest first). Fails honestly when the network is down and no
/// cached manifest exists — the frontend shows the error state.
#[tauri::command]
pub async fn get_game_versions(state: State<'_, AppState>) -> CmdResult<Vec<GameVersionDto>> {
    let versions = state.instances.get_game_versions().await.map_err(map_err)?;
    Ok(versions.iter().map(GameVersionDto::from_summary).collect())
}

/// Start a Vanilla install for an instance. Returns the
/// `InstallGame` job immediately; progress arrives through the job
/// events and the install only marks the instance installed once
/// every file is downloaded, validated and promoted.
#[tauri::command]
pub async fn install_vanilla(state: State<'_, AppState>, id: String) -> CmdResult<JobDto> {
    let id = parse_id(&id)?;
    let job = state.instances.install_vanilla(id).await.map_err(map_err)?;
    Ok(JobDto::from_job(&job))
}

/// Change an instance's Minecraft version and reinstall the game
/// for it. Returns the `InstallGame` job immediately. The loader
/// is cleared (it belongs to the old version) and the user adds
/// it again afterwards from the Loader section; mods, worlds and
/// configs inside `minecraft/` are untouched.
#[tauri::command]
pub async fn change_game_version(
    state: State<'_, AppState>,
    id: String,
    game_version: String,
) -> CmdResult<JobDto> {
    let id = parse_id(&id)?;
    let job = state
        .instances
        .change_game_version(id, &game_version)
        .await
        .map_err(map_err)?;
    Ok(JobDto::from_job(&job))
}

#[tauri::command]
pub async fn cancel_job(state: State<'_, AppState>, id: String) -> CmdResult<JobDto> {
    let id = parse_id(&id)?;
    let job = state.jobs.cancel(id).await.map_err(map_err)?;
    Ok(JobDto::from_job(&job))
}

/// Remove finished download jobs (completed, failed, cancelled)
/// from the history. Active jobs are never touched. Returns how
/// many jobs were removed.
#[tauri::command]
pub async fn clear_finished_jobs(state: State<'_, AppState>) -> CmdResult<u64> {
    let removed = state.jobs.clear_finished().await.map_err(map_err)?;
    Ok(removed as u64)
}

// ----------------------------------------------------------------
// Fase 5 — Loaders (loader-manager).
//
// All four loaders install from the launcher: Fabric/Quilt from
// their official meta APIs, Forge/NeoForge from ready-made
// version data on the Prism Meta service
// (meta.prismlauncher.org) with libraries downloaded from the
// official Maven and hash-validated — no official installer JAR
// is ever downloaded or executed on the user's machine.
// `verify_loader_install` re-checks the profile and libraries
// of an already installed loader.
// ----------------------------------------------------------------

/// Loader versions available for a Minecraft version, newest
/// first, from the loader's official API/manifest. Fails honestly
/// when the network is down and no cached list exists; an empty
/// list means the loader does not support that game version.
#[tauri::command]
pub async fn get_loader_versions(
    state: State<'_, AppState>,
    loader_type: String,
    game_version: String,
) -> CmdResult<Vec<LoaderVersionDto>> {
    let kind = LoaderType::parse(&loader_type)
        .ok_or_else(|| CommandError::validation(format!("unknown loader type: {loader_type}")))?;
    let versions = state
        .instances
        .get_loader_versions(kind, &game_version)
        .await
        .map_err(map_err)?;
    Ok(versions
        .iter()
        .map(LoaderVersionDto::from_version)
        .collect())
}

/// Start a loader install for an instance (the Vanilla game must
/// already be installed). Returns the `InstallLoader` job
/// immediately; progress arrives through the job events and the
/// loader is only marked installed once its profile and
/// libraries are downloaded, validated and promoted.
#[tauri::command]
pub async fn install_loader(
    state: State<'_, AppState>,
    id: String,
    loader_type: String,
    loader_version: String,
) -> CmdResult<JobDto> {
    let id = parse_id(&id)?;
    let kind = LoaderType::parse(&loader_type)
        .ok_or_else(|| CommandError::validation(format!("unknown loader type: {loader_type}")))?;
    let job = state
        .instances
        .install_loader(id, kind, loader_version)
        .await
        .map_err(map_err)?;
    Ok(JobDto::from_job(&job))
}

/// Verify a loader already installed for an instance. Checks
/// the profile and its libraries and marks the loader installed
/// when everything is present.
#[tauri::command]
pub async fn verify_loader_install(
    state: State<'_, AppState>,
    id: String,
) -> CmdResult<InstanceDto> {
    let id = parse_id(&id)?;
    let instance = state
        .instances
        .verify_loader_install(id)
        .await
        .map_err(map_err)?;
    Ok(InstanceDto::from_instance(&instance))
}

/// Remove a loader from an instance. The Vanilla game is
/// untouched; the instance can install another loader afterwards.
#[tauri::command]
pub async fn remove_loader(state: State<'_, AppState>, id: String) -> CmdResult<InstanceDto> {
    let id = parse_id(&id)?;
    let instance = state.instances.remove_loader(id).await.map_err(map_err)?;
    Ok(InstanceDto::from_instance(&instance))
}

/// Set (or clear, with `null`) the Java executable for an
/// instance. Only a runtime the launcher itself manages
/// (`<data-root>/java/...`) can be picked; a Java installed on
/// the computer is rejected. A given path is probed before it is
/// stored.
#[tauri::command]
pub async fn set_instance_java(
    state: State<'_, AppState>,
    id: String,
    java_executable: Option<String>,
) -> CmdResult<InstanceDto> {
    let id = parse_id(&id)?;
    let instance = state
        .instances
        .set_instance_java(id, java_executable)
        .await
        .map_err(map_err)?;
    Ok(InstanceDto::from_instance(&instance))
}

/// Memory estimate for an instance, from the mods actually on
/// disk (see `instance_manager::memory`). A suggestion only —
/// nothing changes until the user applies it.
#[tauri::command]
pub async fn suggest_instance_memory(
    state: State<'_, AppState>,
    id: String,
) -> CmdResult<MemorySuggestionDto> {
    let id = parse_id(&id)?;
    let suggestion = state
        .instances
        .suggest_instance_memory(id)
        .map_err(map_err)?;
    Ok(MemorySuggestionDto::from_suggestion(&suggestion))
}

/// Set the memory limits of an instance (256–65536 MiB, min ≤
/// max), persisting to `instance.json` and SQLite. This is
/// what the "Aplicar sugestão" button calls.
#[tauri::command]
pub async fn set_instance_memory(
    state: State<'_, AppState>,
    id: String,
    memory_min_mb: u32,
    memory_max_mb: u32,
) -> CmdResult<InstanceDto> {
    let id = parse_id(&id)?;
    let instance = state
        .instances
        .set_instance_memory(id, memory_min_mb, memory_max_mb)
        .await
        .map_err(map_err)?;
    Ok(InstanceDto::from_instance(&instance))
}

/// The last measured session of an instance, with the verdict
/// derived from the peak RSS against the `-Xmx` in effect.
/// `null` when no session has been measured yet — the UI says
/// so instead of inventing one.
#[tauri::command]
pub async fn get_memory_measurement(
    state: State<'_, AppState>,
    id: String,
) -> CmdResult<Option<MemoryMeasurementDto>> {
    let id = parse_id(&id)?;
    let measurement = state.instances.memory_measurement(id).map_err(map_err)?;
    Ok(measurement.map(|m| MemoryMeasurementDto::from_measurement(&m)))
}

/// Mojang Java runtimes Stratus downloaded itself into
/// `<data-root>/java/` (D-8). An empty list is honest: no
/// runtime downloaded yet.
#[tauri::command]
pub async fn list_java_runtimes(state: State<'_, AppState>) -> CmdResult<Vec<JavaRuntimeDto>> {
    Ok(state
        .instances
        .list_java_runtimes()
        .iter()
        .map(JavaRuntimeDto::from_runtime)
        .collect())
}

/// Download the newest release of a Mojang Java runtime
/// component (e.g. `"java-runtime-gamma"` for Java 17,
/// `"java-runtime-delta"` for Java 21, `"jre-legacy"` for
/// Java 8) for this platform. Returns the installed runtime
/// without re-downloading when it is already valid. This is a
/// plain `invoke` (not a job): the download runs while the
/// caller shows its loading state, and failures surface as a
/// structured command error.
#[tauri::command]
pub async fn install_java_runtime(
    state: State<'_, AppState>,
    component: String,
) -> CmdResult<JavaRuntimeDto> {
    let runtime = state
        .instances
        .install_java_runtime(&component)
        .await
        .map_err(map_err)?;
    Ok(JavaRuntimeDto::from_runtime(&runtime))
}

/// Download the runtime the installed version of an instance
/// asks for (`javaVersion.component` in its version JSON;
/// Java 8's `jre-legacy` when the version has none). The
/// instance itself is untouched: the launch picks the downloaded
/// runtime automatically when it is the best managed one for the
/// version (and downloads it on Jogar when it is missing), so
/// this is only needed to download ahead of time.
#[tauri::command]
pub async fn install_java_runtime_for_instance(
    state: State<'_, AppState>,
    id: String,
) -> CmdResult<JavaRuntimeDto> {
    let id = parse_id(&id)?;
    let runtime = state
        .instances
        .install_java_runtime_for_instance(id)
        .await
        .map_err(map_err)?;
    Ok(JavaRuntimeDto::from_runtime(&runtime))
}

/// Remove every installed version of a Mojang Java runtime
/// component (e.g. `"java-runtime-gamma"`). Refused while a
/// running game uses a runtime of that component. Returns
/// `true` when a directory was actually removed.
#[tauri::command]
pub async fn remove_java_runtime(state: State<'_, AppState>, component: String) -> CmdResult<bool> {
    let removed = state
        .instances
        .remove_java_runtime(&component)
        .map_err(map_err)?;
    Ok(removed)
}
/// Start the game for an installed Vanilla instance. Returns the
/// `Launch` job immediately; game output arrives through the
/// `game-log` / `game-exited` events. The session is offline until
/// Phase 4 (no Microsoft account yet). When `server` is given
/// (`host` or `host:port`), the game direct-connects to it
/// (quick play on 1.20+, `--server`/`--port` on older versions);
/// otherwise it launches normally.
#[tauri::command]
pub async fn launch_instance(
    state: State<'_, AppState>,
    id: String,
    server: Option<String>,
) -> CmdResult<JobDto> {
    let id = parse_id(&id)?;
    let server = server
        .filter(|text| !text.trim().is_empty())
        .map(|text| ServerAddress::parse(&text))
        .transpose()
        .map_err(map_err)?;
    let job = state
        .instances
        .launch_instance_on_server(id, server)
        .await
        .map_err(map_err)?;
    Ok(JobDto::from_job(&job))
}

/// Stop the running game for an instance (SIGTERM, then SIGKILL
/// after a grace period).
#[tauri::command]
pub async fn stop_instance(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    let id = parse_id(&id)?;
    state.instances.stop_instance(id).await.map_err(map_err)?;
    Ok(())
}

/// Launch state of an instance: running, last exit code, and the
/// Java major the installed version requires.
#[tauri::command]
pub async fn get_launch_status(
    state: State<'_, AppState>,
    id: String,
) -> CmdResult<LaunchStatusDto> {
    let id = parse_id(&id)?;
    let status = state.instances.launch_status(id).await.map_err(map_err)?;
    Ok(LaunchStatusDto::from_status(id, &status))
}

/// Buffered game log lines for an instance (oldest first), from
/// the current session. Live lines arrive through `game-log`.
#[tauri::command]
pub async fn get_game_logs(state: State<'_, AppState>, id: String) -> CmdResult<Vec<GameLogDto>> {
    let id = parse_id(&id)?;
    // Validates the instance exists before returning its logs.
    state.instances.get_instance(id).map_err(map_err)?;
    let logs = state.instances.game_logs(id).await;
    Ok(logs.iter().map(GameLogDto::from_line).collect())
}

// ----------------------------------------------------------------
// Servidores salvos (`servers.dat`) e Server List Ping.
//
// Unlike `get_game_logs` (live stdout/stderr of a running game),
// these read the game's own multiplayer list: `servers.dat` in
// the instance's game directory. Read-only — the game owns the
// list. The ping runs on a blocking thread with a short timeout
// and degrades to "offline" instead of failing.
// ----------------------------------------------------------------

/// Servers saved in the instance's `servers.dat` (empty when the
/// instance never opened multiplayer; an error when the file is
/// corrupt).
#[tauri::command]
pub async fn list_instance_servers(
    state: State<'_, AppState>,
    id: String,
) -> CmdResult<Vec<ServerDto>> {
    let id = parse_id(&id)?;
    let servers = state.instances.list_servers(id).map_err(map_err)?;
    Ok(servers.iter().map(ServerDto::from_saved).collect())
}

/// Server List Ping for one address: player counts, version and
/// MOTD when the server answers, `online: false` when it does
/// not. The ping is blocking socket I/O, so it runs on a
/// blocking thread and never stalls the async runtime.
#[tauri::command]
pub async fn ping_minecraft_server(host: String, port: u16) -> CmdResult<ServerStatusDto> {
    let address = ServerAddress::new(&host, port).map_err(map_err)?;
    let status = tokio::task::spawn_blocking(move || {
        instance_manager::servers::ping_server(&address, std::time::Duration::from_secs(3))
    })
    .await
    .map_err(|e| CommandError::new("internal", format!("server ping failed: {e}")))?;
    Ok(ServerStatusDto::from_status(&status))
}

// ----------------------------------------------------------------
// Logs do launcher — página "Logs".
//
// Unlike `get_game_logs` (live stdout/stderr of a running game,
// per instance), these commands read the launcher's own log
// files in `<data-root>/logs/` (`stratus.log`, its rotations,
// `crash-*.log`, `alloc-error-*.log`, `unexpected-exit-*.log`).
// Read-only: nothing here writes or deletes a log file —
// Export only copies one to a path the user picked. File names
// are validated by `crash_log` (bare name only; the resolved
// path must stay inside the logs directory); log content is
// never executed.
// ----------------------------------------------------------------

/// The launcher's own logs directory (`<data-root>/logs/`).
fn logs_dir(state: &State<'_, AppState>) -> CmdResult<std::path::PathBuf> {
    let config = state
        .config
        .read()
        .map_err(|_| CommandError::new("internal", "configuration lock is poisoned"))?;
    Ok(launcher_core::crash_log::logs_dir(
        &config.effective_data_root(),
    ))
}

/// List the launcher's log files: `stratus.log` first, then
/// newest first.
#[tauri::command]
pub async fn list_launcher_logs(state: State<'_, AppState>) -> CmdResult<Vec<dto::LauncherLogDto>> {
    let dir = logs_dir(&state)?;
    let files = launcher_core::crash_log::list_launcher_logs(&dir).map_err(map_err)?;
    Ok(files.iter().map(dto::LauncherLogDto::from_file).collect())
}

/// Read the tail of one launcher log file (at most
/// `MAX_LAUNCHER_LOG_READ_BYTES`, 2 MiB — the default when
/// `max_bytes` is absent), starting at a line boundary.
#[tauri::command]
pub async fn read_launcher_log(
    state: State<'_, AppState>,
    file_name: String,
    max_bytes: Option<u64>,
) -> CmdResult<dto::LauncherLogContentDto> {
    let dir = logs_dir(&state)?;
    let max = max_bytes.unwrap_or(launcher_core::crash_log::MAX_LAUNCHER_LOG_READ_BYTES);
    let content =
        launcher_core::crash_log::read_launcher_log_tail(&dir, &file_name, max).map_err(map_err)?;
    Ok(dto::LauncherLogContentDto::from_content(&content))
}

/// Copy one launcher log file to a path the user picked in a
/// save dialog. Copies raw bytes — the export is the exact
/// file, not the (possibly truncated, lossy) viewer text.
#[tauri::command]
pub async fn export_launcher_log(
    state: State<'_, AppState>,
    file_name: String,
    output_path: String,
) -> CmdResult<dto::FileOutputDto> {
    let dir = logs_dir(&state)?;
    let path = launcher_core::crash_log::export_launcher_log(
        &dir,
        &file_name,
        std::path::Path::new(&output_path),
    )
    .map_err(map_err)?;
    Ok(dto::FileOutputDto {
        api_version: dto::API_VERSION,
        path: path.to_string_lossy().to_string(),
    })
}

/// Open the launcher's logs directory in the system file manager.
#[tauri::command]
pub async fn open_logs_folder(state: State<'_, AppState>) -> CmdResult<()> {
    let data_root = {
        let config = state
            .config
            .read()
            .map_err(|_| CommandError::new("internal", "configuration lock is poisoned"))?;
        config.effective_data_root()
    };
    let dir = launcher_core::crash_log::ensure_logs_dir(&data_root).map_err(|err| {
        CommandError::new("io", format!("could not create logs directory: {err}"))
    })?;
    open_in_file_manager(&dir)
}

// ----------------------------------------------------------------
// Logs da instância — página "Logs", aba "Instância".
//
// Unlike the launcher logs above (the app's own files in
// `<data-root>/logs/`), these read the log files the GAME wrote
// for one instance: `<game-dir>/logs/` (`latest.log`,
// `debug.log`, rotated) and `<game-dir>/crash-reports/`.
// Read-only, same as the launcher logs: file names are
// validated by `crash_log` (bare name only; the resolved path
// must stay inside the listed directory) and the `source`
// parameter only ever picks one of the two directories — it
// can never point the read elsewhere. The live session log
// stays where it was: `get_game_logs` (buffered stdout/stderr
// of the current session, plus `game-log` events).
// ----------------------------------------------------------------

/// Parse the `source` parameter of the instance-log commands:
/// `"game"` for `<game-dir>/logs/`, `"crash-report"` for
/// `<game-dir>/crash-reports/`.
fn parse_instance_log_source(
    source: &str,
) -> CmdResult<instance_manager::instance_logs::InstanceLogSource> {
    instance_manager::instance_logs::InstanceLogSource::parse(source).ok_or_else(|| {
        CommandError::new(
            "validation",
            format!("unknown instance log source: {source}"),
        )
    })
}

/// List the log files the game wrote for an instance:
/// `latest.log` first, then `debug.log` and the rotated logs
/// by recency, then the crash reports by recency. An instance
/// that never ran returns an empty list.
#[tauri::command]
pub async fn list_instance_logs(
    state: State<'_, AppState>,
    id: String,
) -> CmdResult<Vec<dto::InstanceLogDto>> {
    let id = parse_id(&id)?;
    let files = state.instances.list_instance_logs(id).map_err(map_err)?;
    Ok(files.iter().map(dto::InstanceLogDto::from_file).collect())
}

/// Read the tail of one instance log file (same 2 MiB cap and
/// line-boundary rule as the launcher logs).
#[tauri::command]
pub async fn read_instance_log(
    state: State<'_, AppState>,
    id: String,
    source: String,
    file_name: String,
    max_bytes: Option<u64>,
) -> CmdResult<dto::LauncherLogContentDto> {
    let id = parse_id(&id)?;
    let source = parse_instance_log_source(&source)?;
    let max = max_bytes.unwrap_or(launcher_core::crash_log::MAX_LAUNCHER_LOG_READ_BYTES);
    let content = state
        .instances
        .read_instance_log(id, source, &file_name, max)
        .map_err(map_err)?;
    Ok(dto::LauncherLogContentDto::from_content(&content))
}

/// Copy one instance log file to a path the user picked in a
/// save dialog. Copies raw bytes — the export is the exact
/// file, not the (possibly truncated, lossy) viewer text.
#[tauri::command]
pub async fn export_instance_log(
    state: State<'_, AppState>,
    id: String,
    source: String,
    file_name: String,
    output_path: String,
) -> CmdResult<dto::FileOutputDto> {
    let id = parse_id(&id)?;
    let source = parse_instance_log_source(&source)?;
    let path = state
        .instances
        .export_instance_log(id, source, &file_name, std::path::Path::new(&output_path))
        .map_err(map_err)?;
    Ok(dto::FileOutputDto {
        api_version: dto::API_VERSION,
        path: path.to_string_lossy().to_string(),
    })
}

/// Open the instance's `<game-dir>/logs/` directory in the
/// system file manager.
#[tauri::command]
pub async fn open_instance_logs_folder(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    let id = parse_id(&id)?;
    let dir = state.instances.instance_logs_dir(id).map_err(map_err)?;
    open_in_file_manager(&dir)
}

/// Open a directory in the system file manager (Explorer /
/// Finder / xdg-open). The caller checks the directory exists
/// first.
fn open_in_file_manager(path: &std::path::Path) -> CmdResult<()> {
    #[cfg(target_os = "windows")]
    const FILE_MANAGER: &str = "explorer.exe";
    #[cfg(target_os = "macos")]
    const FILE_MANAGER: &str = "open";
    #[cfg(all(unix, not(target_os = "macos")))]
    const FILE_MANAGER: &str = "xdg-open";

    #[cfg(any(target_os = "windows", target_os = "macos", unix))]
    std::process::Command::new(FILE_MANAGER)
        .arg(path)
        .spawn()
        .map_err(|err| CommandError::new("io", format!("could not open directory: {err}")))?;

    #[cfg(not(any(target_os = "windows", target_os = "macos", unix)))]
    return Err(CommandError::new(
        "unsupported",
        "opening directories is not supported on this platform",
    ));

    Ok(())
}

/// Hosts the launcher may open in the system browser via
/// `open_url`. Plain `<a target="_blank">` links do nothing in
/// the Tauri webview, so every link that must leave the app goes
/// through this command (and `open_url_in_browser`, which avoids
/// a shell so `&` in URLs survives — the same helper the
/// loopback login uses).
///
/// `www.curseforge.com` is here for the blocked-distribution
/// fallback: when a CurseForge author blocks direct downloads,
/// the mod install modal opens the file's download link
/// (`/minecraft/mc-mods/{slug}/download/{file}`) so the user
/// can download it in the browser instead. Only that host is
/// allowed — the frontend builds the URL from the project slug
/// and the numeric file id the provider API returned. (A URL
/// with the numeric project id 404s on CurseForge, so the slug
/// is required, not the id.)
const OPEN_URL_HOSTS: &[&str] = &[
    "microsoft.com",
    "www.microsoft.com",
    "login.microsoftonline.com",
    "aka.ms",
    "www.curseforge.com",
];

/// Validate a URL for `open_url`: `https` only, host on the
/// allowlist, no embedded credentials. The URL comes from the
/// frontend, so it is untrusted input.
fn validate_open_url(raw: &str) -> CmdResult<()> {
    let Some(rest) = raw.strip_prefix("https://") else {
        return Err(CommandError::new(
            "validation",
            "only https URLs can be opened",
        ));
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.contains('@') {
        return Err(CommandError::new(
            "validation",
            "URLs with credentials cannot be opened",
        ));
    }
    let host = authority
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if !OPEN_URL_HOSTS.contains(&host.as_str()) {
        return Err(CommandError::new(
            "validation",
            "this link cannot be opened from the launcher",
        ));
    }
    Ok(())
}

/// Open a URL in the system browser.
#[tauri::command]
pub async fn open_url(url: String) -> CmdResult<()> {
    validate_open_url(&url)?;
    auth_manager::open_url_in_browser(&url).map_err(map_auth_err)?;
    Ok(())
}

// ----------------------------------------------------------------
// Fase 4 — Contas Microsoft (auth-manager).
//
// The login is OAuth loopback: `begin_account_login` binds a
// temporary local server on `127.0.0.1` with an ephemeral port,
// opens the authorization URL in the system browser (with
// `redirect_uri=http://localhost:<porta>`), and
// `finish_account_login` waits for the loopback callback and runs
// the full Microsoft -> Xbox Live -> XSTS -> Minecraft chain.
// `cancel_account_login` stops a login in progress. There is no
// manual step: no URL or code is ever pasted (AU-3: the callback's
// `state` is validated by the loopback server against the login
// that started it). No token ever crosses IPC: the frontend only
// sees public profile data (`AccountDto`).
// ----------------------------------------------------------------

fn map_auth_err(err: auth_manager::AuthError) -> CommandError {
    error!("account command failed: {err}");
    CommandError::new("auth", err.to_string())
}

/// Start a Microsoft login: bind the loopback server, open the
/// authorization URL in the system browser and return it (so the
/// UI can offer it as a link if the browser did not open). The
/// login finishes with `finish_account_login`, which waits for
/// the browser callback — the user copies nothing.
#[tauri::command]
pub async fn begin_account_login(state: State<'_, AppState>) -> CmdResult<LoginStartDto> {
    let start = state.accounts.begin_login().await.map_err(map_auth_err)?;
    Ok(LoginStartDto::from_start(&start))
}

/// Finish a Microsoft login: wait for the loopback callback from
/// the browser (authorization code or Microsoft's error) and run
/// the full chain. Blocks until the login completes, is
/// cancelled (`cancel_account_login`) or times out (10 minutes).
/// A 403 from Minecraft Services surfaces as
/// `minecraft_not_approved: ...` — the app still needs approval
/// at https://aka.ms/mce-reviewappid, not a code fix.
#[tauri::command]
pub async fn finish_account_login(state: State<'_, AppState>) -> CmdResult<AccountDto> {
    let account = state.accounts.finish_login().await.map_err(map_auth_err)?;
    // Re-login of an existing account does not necessarily make
    // it the default; report the real default flag.
    let is_default = state
        .accounts
        .default_account()
        .await
        .map(|default| default.id == account.id)
        .unwrap_or(false);
    Ok(AccountDto::from_account(&account, is_default))
}

/// Cancel the Microsoft login in progress, if any. A
/// `finish_account_login` waiting for the browser callback fails
/// with a cancellation error. Always succeeds — cancelling when
/// no login is in progress is a no-op.
#[tauri::command]
pub async fn cancel_account_login(state: State<'_, AppState>) -> CmdResult<()> {
    state.accounts.cancel_login().await;
    Ok(())
}

/// Start a Microsoft login by device code (the alternative to
/// the loopback flow): ask Microsoft for a device code and
/// return the public answer the UI shows — the short
/// `user_code`, the verification link, the lifetime and the poll
/// interval. The private `device_code` never crosses IPC: it
/// stays in the pending login. The login finishes with
/// `finish_device_code_login`, which polls until the user types
/// the code at microsoft.com/link. No redirect URI, no PKCE.
#[tauri::command]
pub async fn begin_device_code_login(state: State<'_, AppState>) -> CmdResult<DeviceCodeStartDto> {
    let start = state
        .accounts
        .begin_device_code_login()
        .await
        .map_err(map_auth_err)?;
    Ok(DeviceCodeStartDto::from_start(&start))
}

/// Finish a Microsoft login by device code: poll the token
/// endpoint until the user authorizes the code at
/// microsoft.com/link, then run the full chain (the same chain
/// as the loopback flow). Blocks until the login completes, is
/// cancelled (`cancel_device_code_login`) or the code expires
/// (usually 15 minutes). A 403 from Minecraft Services surfaces
/// as `minecraft_not_approved: ...` — the app still needs
/// approval at https://aka.ms/mce-reviewappid, not a code fix.
#[tauri::command]
pub async fn finish_device_code_login(state: State<'_, AppState>) -> CmdResult<AccountDto> {
    let account = state
        .accounts
        .finish_device_code_login()
        .await
        .map_err(map_auth_err)?;
    // Re-login of an existing account does not necessarily make
    // it the default; report the real default flag.
    let is_default = state
        .accounts
        .default_account()
        .await
        .map(|default| default.id == account.id)
        .unwrap_or(false);
    Ok(AccountDto::from_account(&account, is_default))
}

/// Cancel the Microsoft device-code login in progress, if any.
/// A `finish_device_code_login` waiting for the authorization
/// fails with a cancellation error. Always succeeds —
/// cancelling when no login is in progress is a no-op.
#[tauri::command]
pub async fn cancel_device_code_login(state: State<'_, AppState>) -> CmdResult<()> {
    state.accounts.cancel_device_code_login().await;
    Ok(())
}

/// Create an offline account: just a player name, no Microsoft
/// sign-in. The UUID is the standard offline UUID for the name.
/// Returns the created account (flagged as default when it is
/// the first account).
#[tauri::command]
pub async fn add_offline_account(
    state: State<'_, AppState>,
    name: String,
) -> CmdResult<AccountDto> {
    let account = state
        .accounts
        .add_offline_account(&name)
        .await
        .map_err(map_auth_err)?;
    let default = state.accounts.default_account().await;
    let is_default = default.as_ref().map(|a| a.id) == Some(account.id);
    Ok(AccountDto::from_account(&account, is_default))
}

/// All signed-in accounts (public profile data only), with the
/// default flagged.
#[tauri::command]
pub async fn list_accounts(state: State<'_, AppState>) -> CmdResult<Vec<AccountDto>> {
    let default = state.accounts.default_account().await;
    let default_id = default.as_ref().map(|a| a.id);
    let accounts = state.accounts.list_accounts().await;
    Ok(accounts
        .iter()
        .map(|a| AccountDto::from_account(a, Some(a.id) == default_id))
        .collect())
}

/// The default account, or `null` when none is selected.
#[tauri::command]
pub async fn get_default_account(state: State<'_, AppState>) -> CmdResult<Option<AccountDto>> {
    Ok(state
        .accounts
        .default_account()
        .await
        .map(|a| AccountDto::from_account(&a, true)))
}

/// Make one account the default (the one used for launches).
#[tauri::command]
pub async fn set_default_account(state: State<'_, AppState>, id: String) -> CmdResult<AccountDto> {
    let id = parse_id(&id)?;
    let account = state
        .accounts
        .set_default_account(id)
        .await
        .map_err(map_auth_err)?;
    Ok(AccountDto::from_account(&account, true))
}

/// Remove an account: its refresh token is deleted from the OS
/// keyring and its record is removed locally. (There is no
/// revocation endpoint for this public-client flow; the Microsoft
/// sign-in itself can be revoked at account.microsoft.com.)
#[tauri::command]
pub async fn remove_account(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    let id = parse_id(&id)?;
    state
        .accounts
        .remove_account(id)
        .await
        .map_err(map_auth_err)?;
    Ok(())
}

/// Renew one account's sign-in from its stored refresh token and
/// update its profile.
#[tauri::command]
pub async fn refresh_account(state: State<'_, AppState>, id: String) -> CmdResult<AccountDto> {
    let id = parse_id(&id)?;
    let default = state.accounts.default_account().await;
    let is_default = default.as_ref().map(|a| a.id) == Some(id);
    let account = state
        .accounts
        .refresh_account(id)
        .await
        .map_err(map_auth_err)?;
    Ok(AccountDto::from_account(&account, is_default))
}

// ----------------------------------------------------------------
// Fase 6 — Modpacks (modpack-manager / provider-modrinth /
// provider-curseforge).
//
// Search and versions go to the provider named by the caller;
// import creates a new instance and installs the game + loader
// + the pack's files as an `InstallModpack` job; export builds
// a `.mrpack` / CurseForge ZIP that references files instead of
// redistributing mod JARs. CurseForge without an API key fails
// search/versions with `provider_not_configured` — the frontend
// renders that as an honest "not configured" state, and ZIP
// import keeps working.
// ----------------------------------------------------------------

fn map_modpack_err(err: LauncherError) -> CommandError {
    map_err(err)
}

/// Whether each provider is usable right now (CurseForge needs
/// an API key: `CURSEFORGE_API_KEY` or
/// `providers.curseforge_api_key` in config.json).
#[tauri::command]
pub async fn get_provider_status(
    state: State<'_, AppState>,
) -> CmdResult<Vec<dto::ProviderStatusDto>> {
    Ok(state
        .instances
        .provider_status()
        .iter()
        .map(dto::ProviderStatusDto::from_status)
        .collect())
}

/// Search modpacks on one provider. An empty query lists the
/// most downloaded packs.
#[tauri::command]
pub async fn search_modpacks(
    state: State<'_, AppState>,
    provider: String,
    filters: dto::SearchModpacksRequest,
) -> CmdResult<Vec<dto::ModpackSummaryDto>> {
    let kind = modpack_manager::ProviderKind::parse(&provider)
        .ok_or_else(|| CommandError::validation(format!("unknown provider: {provider}")))?;
    let filters = dto::SearchModpacksRequest::into_filters(filters).map_err(map_modpack_err)?;
    let results = state
        .instances
        .search_modpacks(kind, &filters)
        .await
        .map_err(map_modpack_err)?;
    Ok(results
        .iter()
        .map(dto::ModpackSummaryDto::from_summary)
        .collect())
}

/// Details of one modpack project on one provider.
#[tauri::command]
pub async fn get_modpack_project(
    state: State<'_, AppState>,
    provider: String,
    project_id: String,
) -> CmdResult<dto::ModpackSummaryDto> {
    let kind = modpack_manager::ProviderKind::parse(&provider)
        .ok_or_else(|| CommandError::validation(format!("unknown provider: {provider}")))?;
    let project = state
        .instances
        .get_modpack_project(kind, &project_id)
        .await
        .map_err(map_modpack_err)?;
    Ok(dto::ModpackSummaryDto::from_summary(&project))
}

/// Versions of a modpack project on one provider, newest first.
#[tauri::command]
pub async fn get_modpack_versions(
    state: State<'_, AppState>,
    provider: String,
    project_id: String,
    game_version: Option<String>,
    loader: Option<String>,
) -> CmdResult<Vec<dto::ModpackVersionDto>> {
    let kind = modpack_manager::ProviderKind::parse(&provider)
        .ok_or_else(|| CommandError::validation(format!("unknown provider: {provider}")))?;
    let loader =
        match loader {
            Some(loader) => Some(LoaderType::parse(&loader).ok_or_else(|| {
                CommandError::validation(format!("unknown loader type: {loader}"))
            })?),
            None => None,
        };
    let versions = state
        .instances
        .get_modpack_versions(kind, &project_id, game_version.as_deref(), loader)
        .await
        .map_err(map_modpack_err)?;
    Ok(versions
        .iter()
        .map(dto::ModpackVersionDto::from_version)
        .collect())
}

/// Import a modpack (ZIP on disk, or a provider version) into a
/// new instance. Returns the `InstallModpack` job immediately;
/// progress arrives through the job events and the instance is
/// only marked installed once the game, the loader (when
/// automated) and the pack's files are all in place.
#[tauri::command]
pub async fn import_modpack(
    state: State<'_, AppState>,
    input: dto::ImportModpackRequest,
) -> CmdResult<dto::JobDto> {
    let input = instance_manager::ImportModpackRequest::try_from(input).map_err(map_modpack_err)?;
    let job = state
        .instances
        .import_modpack(input)
        .await
        .map_err(map_modpack_err)?;
    Ok(dto::JobDto::from_job(&job))
}

/// Export an instance as a modpack archive in the target
/// provider's format. Returns the path of the exported file and
/// the files that could not be represented in that format.
#[tauri::command]
pub async fn export_modpack(
    state: State<'_, AppState>,
    id: String,
    provider: String,
    output_path: Option<String>,
) -> CmdResult<dto::ExportModpackDto> {
    let id = parse_id(&id)?;
    let kind = modpack_manager::ProviderKind::parse(&provider)
        .ok_or_else(|| CommandError::validation(format!("unknown provider: {provider}")))?;
    let outcome = state
        .instances
        .export_modpack(id, kind, output_path.map(std::path::PathBuf::from))
        .await
        .map_err(map_modpack_err)?;
    Ok(dto::ExportModpackDto {
        api_version: dto::API_VERSION,
        path: outcome.path.to_string_lossy().to_string(),
        skipped: outcome.skipped,
    })
}

/// The import record of an instance, or `null` when the
/// instance was not imported from a modpack. Lists the files
/// that were unavailable at import time.
#[tauri::command]
pub async fn get_instance_modpack(
    state: State<'_, AppState>,
    id: String,
) -> CmdResult<Option<dto::ModpackRecordDto>> {
    let id = parse_id(&id)?;
    Ok(state
        .instances
        .get_instance_modpack(id)
        .map_err(map_modpack_err)?
        .as_ref()
        .map(dto::ModpackRecordDto::from_record))
}

/// Generate a share code (and `stratus://` link) for an
/// instance imported from a modpack. The code is v2: it
/// carries the pack's name, game version, loader, file list
/// and — unless `include_overrides` is false — the
/// instance's overrides (`config/`, `defaultconfigs/`,
/// `scripts/`, `kubejs/`) embedded and bzip2-compressed.
/// `include_overrides` defaults to true; false is the
/// fallback for packs too big for a code with overrides.
/// Fails honestly when the instance has no import record.
#[tauri::command]
pub async fn generate_modpack_share_code(
    state: State<'_, AppState>,
    id: String,
    include_overrides: Option<bool>,
) -> CmdResult<dto::ShareCodeDto> {
    let id = parse_id(&id)?;
    let outcome = state
        .instances
        .generate_modpack_share_code(id, include_overrides.unwrap_or(true))
        .map_err(map_modpack_err)?;
    Ok(dto::ShareCodeDto::from_outcome(&outcome))
}

/// Import a modpack from a share code — or an
/// `stratus://modpack?code=...` link — into a new instance.
/// Returns the `InstallModpack` job immediately; the code is
/// fully validated before any instance is created, so an
/// invalid code fails here instead of leaving an orphan
/// instance behind.
#[tauri::command]
pub async fn import_modpack_from_code(
    state: State<'_, AppState>,
    code: String,
    name: Option<String>,
) -> CmdResult<dto::JobDto> {
    let job = state
        .instances
        .import_modpack_from_code(&code, name)
        .await
        .map_err(map_modpack_err)?;
    Ok(dto::JobDto::from_job(&job))
}

// ----------------------------------------------------------------
// Mods de provedores (Modrinth / CurseForge).
//
// Same provider endpoints and DTOs as the modpack search —
// only the project type differs — plus `install_mod`, which
// downloads one mod JAR into an existing instance (Minecraft
// version + loader compatibility checked, hash validated when
// the provider supplies one). CurseForge without an API key
// fails search/versions with `provider_not_configured`, and a
// version whose file has no download URL (author blocked
// distribution) fails honestly at install time.
// ----------------------------------------------------------------

/// Search mods on one provider. An empty query lists the most
/// downloaded mods.
#[tauri::command]
pub async fn search_mods(
    state: State<'_, AppState>,
    provider: String,
    filters: dto::SearchModpacksRequest,
) -> CmdResult<Vec<dto::ModpackSummaryDto>> {
    let kind = modpack_manager::ProviderKind::parse(&provider)
        .ok_or_else(|| CommandError::validation(format!("unknown provider: {provider}")))?;
    let filters = dto::SearchModpacksRequest::into_filters(filters).map_err(map_modpack_err)?;
    let results = state
        .instances
        .search_mods(kind, &filters)
        .await
        .map_err(map_modpack_err)?;
    Ok(results
        .iter()
        .map(dto::ModpackSummaryDto::from_summary)
        .collect())
}

/// Versions of a mod project on one provider, newest first.
#[tauri::command]
pub async fn get_mod_versions(
    state: State<'_, AppState>,
    provider: String,
    project_id: String,
    game_version: Option<String>,
    loader: Option<String>,
) -> CmdResult<Vec<dto::ModpackVersionDto>> {
    let kind = modpack_manager::ProviderKind::parse(&provider)
        .ok_or_else(|| CommandError::validation(format!("unknown provider: {provider}")))?;
    let loader =
        match loader {
            Some(loader) => Some(LoaderType::parse(&loader).ok_or_else(|| {
                CommandError::validation(format!("unknown loader type: {loader}"))
            })?),
            None => None,
        };
    let versions = state
        .instances
        .get_mod_versions(kind, &project_id, game_version.as_deref(), loader)
        .await
        .map_err(map_modpack_err)?;
    Ok(versions
        .iter()
        .map(dto::ModpackVersionDto::from_version)
        .collect())
}

/// Install one mod from a provider into an existing instance.
/// Returns the installed mod, as listed by `list_mods`.
#[tauri::command]
pub async fn install_mod(
    state: State<'_, AppState>,
    id: String,
    provider: String,
    project_id: String,
    version_id: String,
) -> CmdResult<dto::ModDto> {
    let id = parse_id(&id)?;
    let kind = modpack_manager::ProviderKind::parse(&provider)
        .ok_or_else(|| CommandError::validation(format!("unknown provider: {provider}")))?;
    let info = state
        .instances
        .install_mod(id, kind, &project_id, &version_id)
        .await
        .map_err(map_err)?;
    Ok(dto::ModDto::from_mod(&info))
}

// ----------------------------------------------------------------
// Fase 7 — Gestão avançada (mod-manager).
//
// Mods / resource packs / shaders / worlds are managed inside
// the instance's `.minecraft/` directory; duplication copies
// the whole instance directory; backups are ZIPs with user data
// only; diagnostics are written as a redacted JSON report.
// Content mutations are refused while the game is running for
// the instance.
// ----------------------------------------------------------------

/// Mods installed in an instance (`mods/`), enabled first.
/// An empty list is honest: the instance has no mods yet.
#[tauri::command]
pub async fn list_mods(state: State<'_, AppState>, id: String) -> CmdResult<Vec<dto::ModDto>> {
    let id = parse_id(&id)?;
    let mods = state.instances.list_mods(id).map_err(map_err)?;
    Ok(mods.iter().map(dto::ModDto::from_mod).collect())
}

/// Enable or disable a mod (`.jar` ↔ `.jar.disabled`).
#[tauri::command]
pub async fn set_mod_enabled(
    state: State<'_, AppState>,
    id: String,
    file_name: String,
    enabled: bool,
) -> CmdResult<dto::ModDto> {
    let id = parse_id(&id)?;
    let info = state
        .instances
        .set_mod_enabled(id, &file_name, enabled)
        .await
        .map_err(map_err)?;
    Ok(dto::ModDto::from_mod(&info))
}

/// Remove a mod file from the instance.
#[tauri::command]
pub async fn remove_mod(
    state: State<'_, AppState>,
    id: String,
    file_name: String,
) -> CmdResult<()> {
    let id = parse_id(&id)?;
    state
        .instances
        .remove_mod(id, &file_name)
        .await
        .map_err(map_err)?;
    Ok(())
}

/// Add a local `.jar` file as a mod (validated, copied, never
/// executed).
#[tauri::command]
pub async fn add_mod(
    state: State<'_, AppState>,
    id: String,
    source_path: String,
) -> CmdResult<dto::ModDto> {
    let id = parse_id(&id)?;
    let info = state
        .instances
        .add_mod(id, std::path::Path::new(&source_path))
        .await
        .map_err(map_err)?;
    Ok(dto::ModDto::from_mod(&info))
}

/// Check the installed mods of an instance for updates.
/// The origin of each mod is found by its file hash on
/// Modrinth; a mod whose origin is unknown reports
/// `status: "unknown"` with a reason instead of a guessed
/// update. A per-mod provider failure never fails the whole
/// check.
#[tauri::command]
pub async fn check_mod_updates(
    state: State<'_, AppState>,
    id: String,
) -> CmdResult<Vec<dto::ModUpdateDto>> {
    let id = parse_id(&id)?;
    let updates = state
        .instances
        .check_mod_updates(id)
        .await
        .map_err(map_err)?;
    Ok(updates.iter().map(dto::ModUpdateDto::from_update).collect())
}

/// Update one installed mod to a specific provider version.
/// Returns the installed mod, as listed by `list_mods`.
#[tauri::command]
pub async fn update_mod(
    state: State<'_, AppState>,
    id: String,
    file_name: String,
    provider: String,
    project_id: String,
    version_id: String,
) -> CmdResult<dto::ModDto> {
    let id = parse_id(&id)?;
    let kind = modpack_manager::ProviderKind::parse(&provider)
        .ok_or_else(|| CommandError::validation(format!("unknown provider: {provider}")))?;
    let info = state
        .instances
        .update_mod(id, &file_name, kind, &project_id, &version_id)
        .await
        .map_err(map_err)?;
    Ok(dto::ModDto::from_mod(&info))
}

/// Start updating the given installed mods (by file name, as
/// listed by `check_mod_updates`). Returns the update job
/// immediately; the updates run in the background, one
/// failure never aborts the others, and the job's final
/// stage summarises the outcome.
#[tauri::command]
pub async fn update_all_mods(
    state: State<'_, AppState>,
    id: String,
    file_names: Vec<String>,
) -> CmdResult<dto::JobDto> {
    let id = parse_id(&id)?;
    let job = state
        .instances
        .update_all_mods(id, file_names)
        .await
        .map_err(map_err)?;
    Ok(dto::JobDto::from_job(&job))
}

/// Resource packs installed in an instance (`resourcepacks/`).
#[tauri::command]
pub async fn list_resource_packs(
    state: State<'_, AppState>,
    id: String,
) -> CmdResult<Vec<dto::ResourcePackDto>> {
    let id = parse_id(&id)?;
    let packs = state.instances.list_resource_packs(id).map_err(map_err)?;
    Ok(packs.iter().map(dto::ResourcePackDto::from_pack).collect())
}

/// Enable or disable a resource pack (via `options.txt`).
#[tauri::command]
pub async fn set_resource_pack_enabled(
    state: State<'_, AppState>,
    id: String,
    file_name: String,
    enabled: bool,
) -> CmdResult<dto::ResourcePackDto> {
    let id = parse_id(&id)?;
    let pack = state
        .instances
        .set_resource_pack_enabled(id, &file_name, enabled)
        .await
        .map_err(map_err)?;
    Ok(dto::ResourcePackDto::from_pack(&pack))
}

/// Remove a resource pack from the instance.
#[tauri::command]
pub async fn remove_resource_pack(
    state: State<'_, AppState>,
    id: String,
    file_name: String,
) -> CmdResult<()> {
    let id = parse_id(&id)?;
    state
        .instances
        .remove_resource_pack(id, &file_name)
        .await
        .map_err(map_err)?;
    Ok(())
}

/// Add a local `.zip` file as a resource pack.
#[tauri::command]
pub async fn add_resource_pack(
    state: State<'_, AppState>,
    id: String,
    source_path: String,
) -> CmdResult<dto::ResourcePackDto> {
    let id = parse_id(&id)?;
    let pack = state
        .instances
        .add_resource_pack(id, std::path::Path::new(&source_path))
        .await
        .map_err(map_err)?;
    Ok(dto::ResourcePackDto::from_pack(&pack))
}

/// Shader packs installed in an instance (`shaderpacks/`).
#[tauri::command]
pub async fn list_shaders(
    state: State<'_, AppState>,
    id: String,
) -> CmdResult<Vec<dto::ShaderDto>> {
    let id = parse_id(&id)?;
    let shaders = state.instances.list_shaders(id).map_err(map_err)?;
    Ok(shaders.iter().map(dto::ShaderDto::from_shader).collect())
}

/// Enable (select) or disable a shader pack (via the OptiFine
/// `shaderPack` key in `options.txt`).
#[tauri::command]
pub async fn set_shader_enabled(
    state: State<'_, AppState>,
    id: String,
    file_name: String,
    enabled: bool,
) -> CmdResult<dto::ShaderDto> {
    let id = parse_id(&id)?;
    let shader = state
        .instances
        .set_shader_enabled(id, &file_name, enabled)
        .await
        .map_err(map_err)?;
    Ok(dto::ShaderDto::from_shader(&shader))
}

/// Remove a shader pack from the instance.
#[tauri::command]
pub async fn remove_shader(
    state: State<'_, AppState>,
    id: String,
    file_name: String,
) -> CmdResult<()> {
    let id = parse_id(&id)?;
    state
        .instances
        .remove_shader(id, &file_name)
        .await
        .map_err(map_err)?;
    Ok(())
}

/// Add a local `.zip` file as a shader pack.
#[tauri::command]
pub async fn add_shader(
    state: State<'_, AppState>,
    id: String,
    source_path: String,
) -> CmdResult<dto::ShaderDto> {
    let id = parse_id(&id)?;
    let shader = state
        .instances
        .add_shader(id, std::path::Path::new(&source_path))
        .await
        .map_err(map_err)?;
    Ok(dto::ShaderDto::from_shader(&shader))
}

/// Worlds installed in an instance (`saves/`).
#[tauri::command]
pub async fn list_worlds(state: State<'_, AppState>, id: String) -> CmdResult<Vec<dto::WorldDto>> {
    let id = parse_id(&id)?;
    let worlds = state.instances.list_worlds(id).map_err(map_err)?;
    Ok(worlds.iter().map(dto::WorldDto::from_world).collect())
}

/// Remove a world from the instance.
#[tauri::command]
pub async fn remove_world(
    state: State<'_, AppState>,
    id: String,
    file_name: String,
) -> CmdResult<()> {
    let id = parse_id(&id)?;
    state
        .instances
        .remove_world(id, &file_name)
        .await
        .map_err(map_err)?;
    Ok(())
}

/// Add a world from a local `.zip` (must contain a `level.dat`).
#[tauri::command]
pub async fn add_world(
    state: State<'_, AppState>,
    id: String,
    source_path: String,
) -> CmdResult<dto::WorldDto> {
    let id = parse_id(&id)?;
    let world = state
        .instances
        .add_world(id, std::path::Path::new(&source_path))
        .await
        .map_err(map_err)?;
    Ok(dto::WorldDto::from_world(&world))
}

/// Duplicate an instance: a full copy with a new UUID and a
/// name like `<nome> (cópia)`. The copy keeps the install state.
#[tauri::command]
pub async fn duplicate_instance(state: State<'_, AppState>, id: String) -> CmdResult<InstanceDto> {
    let id = parse_id(&id)?;
    let instance = state
        .instances
        .duplicate_instance(id)
        .await
        .map_err(map_err)?;
    Ok(InstanceDto::from_instance(&instance))
}

/// Export an instance to a backup ZIP (user data only; game
/// files are re-downloaded after a restore). Without
/// `output_path`, the file goes to `<data-root>/backups/`.
#[tauri::command]
pub async fn backup_instance(
    state: State<'_, AppState>,
    id: String,
    selection: Option<dto::BackupSelectionDto>,
    output_path: Option<String>,
) -> CmdResult<dto::FileOutputDto> {
    let id = parse_id(&id)?;
    let selection = selection
        .map(mod_manager::BackupSelection::from)
        .unwrap_or_default();
    let path = state
        .instances
        .backup_instance(id, selection, output_path.map(std::path::PathBuf::from))
        .await
        .map_err(map_err)?;
    Ok(dto::FileOutputDto {
        api_version: dto::API_VERSION,
        path: path.to_string_lossy().to_string(),
    })
}

/// Restore a backup ZIP into a new instance. The new instance
/// starts as not installed (game files are not in a backup);
/// install the game again to play it.
#[tauri::command]
pub async fn restore_instance(
    state: State<'_, AppState>,
    zip_path: String,
    name: Option<String>,
) -> CmdResult<InstanceDto> {
    let instance = state
        .instances
        .restore_instance(std::path::Path::new(&zip_path), name)
        .await
        .map_err(map_err)?;
    Ok(InstanceDto::from_instance(&instance))
}

/// Collect a redacted diagnostics report (launcher / OS / Java
/// versions, instances, recent jobs — no tokens, secrets or
/// home-directory paths) and write it under
/// `<data-root>/diagnostics/`.
#[tauri::command]
pub async fn export_diagnostics(state: State<'_, AppState>) -> CmdResult<dto::FileOutputDto> {
    let path = state
        .instances
        .export_diagnostics()
        .await
        .map_err(map_err)?;
    Ok(dto::FileOutputDto {
        api_version: dto::API_VERSION,
        path: path.to_string_lossy().to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_url_accepts_microsoft_auth_links() {
        for url in [
            "https://www.microsoft.com/link?otc=ABCD1234",
            "https://microsoft.com/link",
            "https://login.microsoftonline.com/common/oauth2/v2.0/authorize?client_id=x&response_type=code",
            "https://aka.ms/mce-reviewappid",
        ] {
            assert!(validate_open_url(url).is_ok(), "{url} should be accepted");
        }
    }

    #[test]
    fn open_url_accepts_curseforge_file_pages() {
        // Blocked-distribution fallback: the mod install modal
        // opens the file's download link so the user can
        // download it in the browser. Slug + numeric file id —
        // the URL the frontend builds from the provider API
        // data (a numeric project id 404s on CurseForge).
        for url in [
            "https://www.curseforge.com/minecraft/mc-mods/hold-my-beer/download/5487174",
            "https://www.curseforge.com/minecraft/mc-mods/jei/download/123456",
        ] {
            assert!(validate_open_url(url).is_ok(), "{url} should be accepted");
        }
    }

    #[test]
    fn open_url_rejects_anything_else() {
        for url in [
            "http://www.microsoft.com/link",
            "https://example.com/",
            "https://evil-microsoft.com/link",
            "https://www.microsoft.com.evil.com/",
            "http://www.curseforge.com/minecraft/mc-mods/123/files/456",
            "https://www.curseforge.com.evil.com/minecraft/mc-mods/123/files/456",
            "https://curseforge.com/minecraft/mc-mods/123/files/456",
            "https://user:pass@www.curseforge.com/minecraft/mc-mods/123/files/456",
            "javascript:alert(1)",
            "https://user:pass@www.microsoft.com/link",
            "",
        ] {
            assert!(validate_open_url(url).is_err(), "{url} should be rejected");
        }
    }
}
