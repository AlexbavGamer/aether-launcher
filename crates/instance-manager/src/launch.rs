//! Game launching (Phase 3, docs/05; Phase 4 adds Microsoft
//! sessions — see `resolve_auth`; Phase 5 adds loaders).
//!
//! `InstanceManager::launch_instance` validates that an instance
//! is installed, resolves the Java runtime — only runtimes the
//! launcher itself downloaded into `<data-root>/java/` are ever
//! used, and when the required major version is not installed
//! yet, the launch downloads the Mojang runtime for the version
//! (inside the `Launch` job, with progress) and only then starts
//! the game — builds the launch command with `launch-engine`,
//! and tracks the running game in memory.
//! When the instance has a loader installed, the command is
//! built from the merged version (Vanilla base + loader profile);
//! otherwise it launches Vanilla. Game output is forwarded to
//! the frontend as `game-log` / `game-exited` events, and the
//! `Launch` job completes when the game exits with code 0, fails
//! on a non-zero exit, or is cancelled when the user stops the
//! game.
//!
//! Launching is offline until a Microsoft account is selected
//! (Phase 4): the session then uses the account's real name, UUID
//! and Minecraft token; without a default account it uses the
//! offline player name, the standard offline UUID and token `"0"`.
//! No Microsoft token is invented.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use java_manager::{
    JavaInstallation, is_managed_java_path, managed_java_installations, probe_java,
    select_best_java,
};
use java_runtime::{InstalledRuntime, component_for_major};
use launch_engine::{
    AuthInfo, GameEvent, GameHandle, GameLogLine, LaunchRequest, build_launch_command, launch,
    missing_launch_file,
};
use launcher_core::{
    EventPayload, InstallStatus, Instance, JobType, LauncherError, Platform, Result, ServerAddress,
};
use metadata_parser::{
    VersionJson, minimum_launcher_version_warning, parse_version_json_with_options,
};
use tokio::sync::RwLock;
use tokio::sync::mpsc;
use tracing::{info, warn};
use uuid::Uuid;

use crate::install_common::{ProgressMsg, ProgressReporter};
use crate::instance_manager::InstanceManager;

/// Runtime state of a launch, as the frontend reads it.
#[derive(Debug, Clone)]
pub struct LaunchStatus {
    pub running: bool,
    /// Exit code of the last run, if the game has exited.
    pub exit_code: Option<i32>,
    /// Java major version the installed version requires, if the
    /// installed version JSON could be read.
    pub required_java_major: Option<u32>,
}

/// Running games, keyed by instance id. In-memory only: a game
/// never survives an app restart, and `JobManager` already marks
/// interrupted launch jobs as failed on reload.
pub type LaunchRegistry = Arc<RwLock<HashMap<Uuid, Arc<GameHandle>>>>;

pub fn new_launch_registry() -> LaunchRegistry {
    Arc::new(RwLock::new(HashMap::new()))
}

impl InstanceManager {
    /// Runtimes Stratus downloaded from Mojang into
    /// `<data-root>/java/<component>/<version>/`. Never fails: no
    /// downloaded runtime is an empty list.
    pub fn list_java_runtimes(&self) -> Vec<InstalledRuntime> {
        self.java_runtime_manager.list_runtimes()
    }

    /// Download the newest release of a Mojang Java runtime
    /// component (e.g. `"java-runtime-gamma"`) for this platform,
    /// into `<data-root>/java/<component>/<version>/`. Returns the
    /// installed runtime without re-downloading when it is already
    /// valid. This is the hook the UI calls (via a Tauri command)
    /// to pre-download a runtime from Settings; the launch itself
    /// also downloads the runtime a version needs when it is
    /// missing (see `ensure_java_for_launch`), so this is only
    /// needed to download ahead of time.
    pub async fn install_java_runtime(&self, component: &str) -> Result<InstalledRuntime> {
        let cancel = AtomicBool::new(false);
        self.java_runtime_manager
            .install_runtime(component, Platform::current(), |_| {}, &cancel)
            .await
            .map_err(|e| LauncherError::Operation(e.to_string()))
    }

    /// Download the runtime the installed version of an instance
    /// asks for (`javaVersion.component` in its version JSON).
    /// Versions without a `javaVersion` default to the Java 8
    /// runtime (`jre-legacy`), matching the `unwrap_or(8)` used
    /// elsewhere. The instance itself is untouched: the launch
    /// picks the downloaded runtime automatically when it is the
    /// best managed one for the version, and an explicit
    /// per-instance Java (a managed runtime) still keeps priority
    /// at launch.
    pub async fn install_java_runtime_for_instance(&self, id: Uuid) -> Result<InstalledRuntime> {
        let instance = self.get_instance(id)?;
        let version = self.installed_version(&instance)?;
        let component = version
            .java_version
            .as_ref()
            .map(|j| j.component.clone())
            .unwrap_or_else(|| component_for_major(8).unwrap_or("jre-legacy").to_string());
        self.install_java_runtime(&component).await
    }

    /// Remove every installed version of a Mojang Java runtime
    /// component (e.g. `"java-runtime-gamma"`). Returns `true`
    /// when a directory was actually removed, `false` when
    /// nothing of that component was installed. Refused while a
    /// running game uses a runtime of this component — deleting
    /// the files under a live game would break it. Instances
    /// that explicitly picked a removed runtime keep the (now
    /// stale) path and fail the next launch with a clear error
    /// until the user picks another runtime or clears the choice.
    pub fn remove_java_runtime(&self, component: &str) -> Result<bool> {
        java_runtime::index::validate_name(component, "component")
            .map_err(|e| LauncherError::validation(format!("invalid runtime component: {e}")))?;
        let component_dir = self.java_runtime_manager.runtimes_dir().join(component);
        let running_dir = crate::reattach::running_games_dir(&self.config.effective_data_root());
        if let Ok(entries) = std::fs::read_dir(&running_dir) {
            for entry in entries.flatten() {
                let Ok(text) = std::fs::read_to_string(entry.path()) else {
                    continue;
                };
                let Ok(record) = serde_json::from_str::<crate::reattach::RunningGameRecord>(&text)
                else {
                    continue;
                };
                if Path::new(&record.java_executable).starts_with(&component_dir) {
                    return Err(LauncherError::validation(format!(
                        "o runtime {component} está em uso por um jogo em execução; \
                         feche o jogo antes de removê-lo"
                    )));
                }
            }
        }
        self.java_runtime_manager
            .remove_runtime(component)
            .map_err(|e| LauncherError::Operation(e.to_string()))
    }

    /// Set (or clear, with `None`) the Java executable for an
    /// instance, persisting it to `instance.json` and SQLite. A
    /// given path must point at a runtime the launcher itself
    /// manages (`<data-root>/java/...`): a Java installed on the
    /// computer is rejected — launches only ever run managed
    /// runtimes. A managed path must still point at a usable Java
    /// (it is probed); an unusable path is rejected instead of
    /// stored.
    pub async fn set_instance_java(
        &self,
        id: Uuid,
        executable: Option<String>,
    ) -> Result<Instance> {
        let mut instance = self.get_instance(id)?;
        match executable
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(path) => {
                if !is_managed_java_path(&self.config.effective_data_root(), Path::new(path)) {
                    return Err(LauncherError::validation(
                        "o Java da instância precisa ser um runtime baixado pelo launcher, \
                         em <diretório de dados>/java/ — Java instalado no computador não \
                         é mais usado para jogar",
                    ));
                }
                let probed = probe_java(Path::new(path)).map_err(|e| {
                    LauncherError::validation(format!("Java at {path} is not usable: {e}"))
                })?;
                info!(
                    instance_id = %id,
                    java = %probed.executable.display(),
                    major = probed.version_major,
                    "instance Java set"
                );
                instance.java_executable = Some(probed.executable.to_string_lossy().to_string());
            }
            None => {
                instance.java_executable = None;
            }
        }
        instance.touch();
        self.persist_instance(&instance)?;
        Ok(instance)
    }

    /// Whether any game is running in this session (attached
    /// `GameHandle`s). The data-root change refuses to migrate
    /// while a game runs: the game holds files under the current
    /// root, and copying them mid-game would corrupt the copy.
    pub async fn any_game_running(&self) -> bool {
        let launches = self.launches.read().await;
        for handle in launches.values() {
            if handle.is_running().await {
                return true;
            }
        }
        false
    }

    /// Launch state of an instance: whether a game is running now,
    /// the last exit code, and the Java major the installed version
    /// requires (when the installed version JSON is readable).
    pub async fn launch_status(&self, id: Uuid) -> Result<LaunchStatus> {
        let instance = self.get_instance(id)?;
        let required = self
            .installed_version(&instance)
            .ok()
            .and_then(|v| v.java_version.map(|j| j.major_version));
        let launches = self.launches.read().await;
        let (running, exit_code) = match launches.get(&id) {
            Some(handle) => (handle.is_running().await, handle.exit_code().await),
            None => (false, None),
        };
        Ok(LaunchStatus {
            running,
            exit_code,
            required_java_major: required,
        })
    }

    /// Buffered game log lines for an instance (oldest first).
    /// Empty when the instance has never been launched in this
    /// session; the buffer is capped by `launch-engine`.
    pub async fn game_logs(&self, id: Uuid) -> Vec<GameLogLine> {
        let launches = self.launches.read().await;
        match launches.get(&id) {
            Some(handle) => handle.logs().await,
            None => Vec::new(),
        }
    }

    /// Start the game for an installed instance. Returns the
    /// `Launch` job immediately; the game runs in the background
    /// and reports through `game-log` / `game-exited` events and
    /// the job events. Phase 5: when the instance has a loader
    /// installed, the launch uses the merged version (Vanilla
    /// base + loader profile: loader main class, libraries and
    /// arguments); otherwise it launches Vanilla.
    pub async fn launch_instance(&self, id: Uuid) -> Result<launcher_core::Job> {
        self.launch_instance_on_server(id, None).await
    }

    /// Launch the game for an instance, optionally direct-
    /// connecting to a server (quick play `--quickPlayMultiplayer
    /// <host:port>` on 1.20+, `--server <host> --port <port>` on
    /// older versions — appended after the instance's own game
    /// arguments). `None` launches normally, as before.
    pub async fn launch_instance_on_server(
        &self,
        id: Uuid,
        server: Option<ServerAddress>,
    ) -> Result<launcher_core::Job> {
        let instance = self.get_instance(id)?;
        if instance.loader.is_some() && instance.loader_install_status != InstallStatus::Installed {
            return Err(LauncherError::validation(
                "install the loader for this instance before launching",
            ));
        }
        if instance.install_status != InstallStatus::Installed {
            return Err(LauncherError::validation(
                "the game is not installed for this instance yet",
            ));
        }
        {
            let launches = self.launches.read().await;
            if let Some(handle) = launches.get(&id) {
                if handle.is_running().await {
                    return Err(LauncherError::validation(
                        "the game is already running for this instance",
                    ));
                }
            }
        }
        let version = self.installed_version(&instance)?;
        // Phase 5: merge the loader profile into the Vanilla
        // version for the launch command. The merged version
        // keeps the Vanilla id, so the client JAR / natives paths
        // below (built from the Vanilla version) keep working.
        let effective_version;
        let version = match &instance.loader {
            Some(_) => {
                let profile = self.load_loader_profile(&instance)?;
                effective_version = loader_manager::merge_into_version(&version, &profile);
                &effective_version
            }
            None => &version,
        };
        let required_major = version
            .java_version
            .as_ref()
            .map(|j| j.major_version)
            .unwrap_or(8);
        // G1: the install record says Installed, but a file can
        // have disappeared since (partial wipe, antivirus). Check
        // the files this launch is about to use actually exist on
        // disk before spending time downloading Java or spawning
        // the game — a missing file fails here with a clear
        // message instead of a confusing JVM error. The check
        // covers exactly the launch classpath (client JAR +
        // resolved libraries, Forge/NeoForge excepted for the
        // Vanilla JAR — see `missing_launch_file`).
        {
            let layout = self.layout();
            if let Some(missing) = missing_launch_file(
                version,
                &instance,
                &layout
                    .version_dir(&instance.game_version)
                    .join(format!("{}.jar", instance.game_version)),
                &layout.libraries_root(),
                Platform::current(),
            ) {
                return Err(LauncherError::validation(format!(
                    "arquivo do jogo não encontrado: {} — a instalação parece incompleta (o arquivo pode ter sido apagado); reinstale esta instância",
                    missing.display()
                )));
            }
        }
        // G7: warn (never block) when the version asks for a
        // launcher newer than Stratus is known to support.
        if let Some(warning) = minimum_launcher_version_warning(version) {
            warn!(instance_id = %id, "{warning}");
        }
        // The job is created before the Java resolution, so a
        // runtime download (and any failure before the spawn)
        // shows up on the `Launch` job instead of failing
        // silently: the user sees "Baixando Java 17…" while the
        // download runs, and a failed job with the reason when it
        // does not.
        let job = self
            .jobs
            .create(
                JobType::Launch,
                Some(id),
                Some(format!(
                    "Play Minecraft {} ({})",
                    instance.game_version, instance.name
                )),
            )
            .await?;
        let job_id = job.id;
        let _ = self
            .jobs
            .set_stage(job_id, "Iniciando o jogo".to_string())
            .await;
        let java = match self
            .ensure_java_for_launch(&instance, version, required_major, job_id)
            .await
        {
            Ok(java) => java,
            Err(err) => {
                let _ = self
                    .jobs
                    .fail(
                        job_id,
                        launcher_core::JobError {
                            code: err.code().to_string(),
                            message: err.to_string(),
                        },
                    )
                    .await;
                return Err(err);
            }
        };
        let layout = self.layout();
        let auth = match self.resolve_auth().await {
            Ok(auth) => auth,
            Err(err) => {
                let _ = self
                    .jobs
                    .fail(
                        job_id,
                        launcher_core::JobError {
                            code: err.code().to_string(),
                            message: err.to_string(),
                        },
                    )
                    .await;
                return Err(err);
            }
        };
        let request = LaunchRequest {
            java_executable: &java.executable,
            version,
            instance: &instance,
            // The Vanilla client JAR is always passed here;
            // `build_launch_command` leaves it off the classpath
            // for Forge/NeoForge launches (the Forge-patched
            // client JAR is the game JAR there, and the Vanilla
            // JAR would duplicate it as a JPMS module). The file
            // itself stays installed — the loader install still
            // copies it to its Maven path for the ForgeWrapper.
            // All of these live in the shared roots; only the
            // game directory is per-instance.
            client_jar: &layout
                .version_dir(&instance.game_version)
                .join(format!("{}.jar", instance.game_version)),
            libraries_root: &layout.libraries_root(),
            assets_root: &layout.assets_root(),
            natives_dir: &layout.natives_dir(&instance.game_version),
            game_dir: &crate::layout::SharedLayout::game_dir(&instance),
            auth: &auth,
            platform: Platform::current(),
            quick_join: server.as_ref(),
        };
        let command = match build_launch_command(&request) {
            Ok(command) => command,
            Err(e) => {
                let err =
                    LauncherError::validation(format!("could not build the launch command: {e}"));
                let _ = self
                    .jobs
                    .fail(
                        job_id,
                        launcher_core::JobError {
                            code: err.code().to_string(),
                            message: err.to_string(),
                        },
                    )
                    .await;
                return Err(err);
            }
        };

        // Shared with the exit handler (filled in once the game
        // process exists): the PID identifies which running-game
        // record belongs to this launch.
        let launch_pid = Arc::new(std::sync::Mutex::new(None));
        let on_event = self.launch_event_handler(
            id,
            job_id,
            false,
            Arc::clone(&launch_pid),
            instance.memory_max_mb,
            PathBuf::from(&instance.game_directory),
        );
        match launch(&command, on_event).await {
            Ok(handle) => {
                info!(
                    instance_id = %id,
                    job_id = %job_id,
                    java = %java.executable.display(),
                    "game launched"
                );
                // The exit handler needs the PID to delete only
                // this launch's running-game record (a relaunch
                // writes a new record for a new PID).
                if let Ok(mut slot) = launch_pid.lock() {
                    *slot = handle.pid;
                }
                let pid = handle.pid;
                self.launches.write().await.insert(id, handle);
                if let Some(pid) = pid {
                    self.record_running_game(&instance, pid, &java.executable);
                }
                Ok(job)
            }
            Err(err) => {
                warn!(instance_id = %id, job_id = %job_id, "game failed to start: {err}");
                let _ = self
                    .jobs
                    .fail(
                        job_id,
                        launcher_core::JobError {
                            code: "launch_failed".to_string(),
                            message: err.to_string(),
                        },
                    )
                    .await;
                Err(LauncherError::Operation(format!(
                    "could not start the game: {err}"
                )))
            }
        }
    }

    /// The session for a launch (Phase 4): the default Microsoft
    /// account's real session when one is selected, otherwise the
    /// honest offline session from Phase 3. When a default
    /// account exists but its sign-in cannot be renewed, the
    /// launch fails with an actionable error instead of silently
    /// falling back to offline (the user chose that account).
    async fn resolve_auth(&self) -> Result<AuthInfo> {
        let Some(auth) = &self.auth else {
            return Ok(AuthInfo::offline(launch_engine::OFFLINE_PLAYER_NAME));
        };
        match auth.default_session().await {
            Ok(Some(session)) => {
                info!(
                    player = %session.player_name,
                    "launching with the default Microsoft account"
                );
                Ok(session)
            }
            Ok(None) => Ok(AuthInfo::offline(launch_engine::OFFLINE_PLAYER_NAME)),
            Err(err) => Err(LauncherError::validation(format!(
                "the default Microsoft account could not be signed in ({err}); \
                 sign in again on the Contas screen, or remove the account to launch offline"
            ))),
        }
    }

    /// Stop the running game for an instance (SIGTERM, then SIGKILL
    /// after a grace period — see `launch-engine`). The `Launch`
    /// job is cancelled by the exit handler when the process ends.
    pub async fn stop_instance(&self, id: Uuid) -> Result<()> {
        let launches = self.launches.read().await;
        let handle = launches.get(&id).cloned();
        drop(launches);
        let Some(handle) = handle else {
            return Err(LauncherError::validation(
                "no game is running for this instance",
            ));
        };
        if !handle.is_running().await {
            return Err(LauncherError::validation(
                "no game is running for this instance",
            ));
        }
        handle
            .stop()
            .await
            .map_err(|e| LauncherError::Operation(format!("could not stop the game: {e}")))?;
        info!(instance_id = %id, "game stop requested");
        Ok(())
    }

    /// Callback for `launch-engine` events: forwards log lines and
    /// the exit to the frontend, and settles the `Launch` job.
    ///
    /// `attached` is true for a game re-attached after a restart:
    /// its exit code is unknown (`code: None` because the pipes
    /// died with the previous launcher), and that is a normal
    /// exit, not a failure — the job completes. `pid` carries the
    /// game PID (filled in after the spawn for a normal launch,
    /// known up front for a re-attach) so the exit task deletes
    /// only this launch's running-game record. `xmx_mb` is the
    /// `-Xmx` in effect for the session and `game_dir` the
    /// instance directory: on exit the task records the peak RSS
    /// the monitor sampled on the instance (see
    /// `crate::memory::record_session_memory`).
    pub(crate) fn launch_event_handler(
        &self,
        instance_id: Uuid,
        job_id: Uuid,
        attached: bool,
        pid: Arc<std::sync::Mutex<Option<u32>>>,
        xmx_mb: u32,
        game_dir: PathBuf,
    ) -> Arc<dyn Fn(GameEvent) + Send + Sync> {
        let sink = Arc::clone(&self.sink);
        let jobs = self.jobs.clone();
        let record_path = self.running_game_record_path(instance_id);
        let launches = Arc::clone(&self.launches);
        let db_path = self.db_path.clone();
        Arc::new(move |event| match event {
            GameEvent::Log(line) => {
                let (event, payload) = EventPayload::game_log(
                    instance_id,
                    Some(job_id),
                    line.stream.as_str(),
                    &line.line,
                );
                sink.emit(event, payload);
            }
            GameEvent::Exited {
                code,
                stopped_by_user,
            } => {
                let (event, payload) = EventPayload::game_exited(instance_id, Some(job_id), code);
                sink.emit(event, payload);
                // The job settles asynchronously: the handler is a
                // sync callback, so the async work runs in its own
                // task. The handle stays in the registry after the
                // game exits, so its exit code and log buffer remain
                // readable; the next launch replaces it.
                let jobs = jobs.clone();
                let pid = Arc::clone(&pid);
                let record_path = record_path.clone();
                let launches = Arc::clone(&launches);
                let db_path = db_path.clone();
                let game_dir = game_dir.clone();
                tokio::spawn(async move {
                    if stopped_by_user {
                        // The game already exited: settle the job
                        // as cancelled instead of requesting a
                        // cancellation no worker is left to observe
                        // (two-phase cancel, A-9).
                        let _ = jobs.mark_cancelled(job_id).await;
                    } else {
                        match code {
                            Some(0) => {
                                let _ = jobs.complete(job_id).await;
                            }
                            Some(code) => {
                                let _ = jobs
                                    .fail(
                                        job_id,
                                        launcher_core::JobError {
                                            code: "game_exited".to_string(),
                                            message: format!("the game exited with code {code}"),
                                        },
                                    )
                                    .await;
                            }
                            None if attached => {
                                // An attached game has no exit code
                                // to report (the launcher restarted
                                // while it ran): exiting is the
                                // normal end of the session, not a
                                // crash.
                                let _ = jobs.complete(job_id).await;
                            }
                            None => {
                                let _ = jobs
                                    .fail(
                                        job_id,
                                        launcher_core::JobError {
                                            code: "game_exited".to_string(),
                                            message: "the game was terminated by a signal"
                                                .to_string(),
                                        },
                                    )
                                    .await;
                            }
                        }
                    }
                    // The game is gone: its running-game record
                    // must go too, or the next start would try to
                    // re-attach to a dead process. Delete only
                    // when the record belongs to this launch
                    // (same PID) — a relaunch in the meantime
                    // writes a new record for a new PID.
                    let pid = pid.lock().ok().and_then(|slot| *slot);
                    if let Some(pid) = pid {
                        let stale = std::fs::read_to_string(&record_path)
                            .ok()
                            .and_then(|text| {
                                serde_json::from_str::<crate::reattach::RunningGameRecord>(&text)
                                    .ok()
                            })
                            .map(|record| record.pid == pid)
                            .unwrap_or(false);
                        if stale {
                            let _ = std::fs::remove_file(&record_path);
                        }
                    }
                    // Record the session's peak memory on the
                    // instance, when the monitor sampled one.
                    // Best-effort: a missing handle, an
                    // unreadable instance.json or a persist
                    // failure only logs — the exit path must
                    // never fail because a measurement was lost.
                    // The handle is only trusted when its PID is
                    // this launch's PID (a relaunch in the
                    // meantime replaces it).
                    if let Some(pid) = pid {
                        let peak = {
                            let launches = launches.read().await;
                            match launches.get(&instance_id) {
                                Some(handle) if handle.pid == Some(pid) => {
                                    handle.peak_memory_mb().await
                                }
                                _ => 0,
                            }
                        };
                        if let Err(err) = crate::memory::record_session_memory(
                            &db_path, &game_dir, peak, xmx_mb, attached,
                        ) {
                            warn!(
                                instance_id = %instance_id,
                                "could not record the session memory peak: {err}"
                            );
                        }
                    }
                });
            }
        })
    }

    /// The installed version JSON of an instance, read from the
    /// shared `meta/` root
    /// (`meta/versions/<id>/<id>.json`, written by the
    /// installer). No network is involved in launching.
    pub(crate) fn installed_version(&self, instance: &Instance) -> Result<VersionJson> {
        let path = self.layout().version_json(&instance.game_version);
        let text = std::fs::read_to_string(&path).map_err(|e| {
            LauncherError::Operation(format!(
                "could not read the installed version metadata at {}: {e}",
                path.display()
            ))
        })?;
        // The installer wrote this file; when it ran with the
        // test override (local fixture server), its URLs are
        // `http://` loopback and must parse as such.
        parse_version_json_with_options(&text, self.installer.allows_insecure()).map_err(|e| {
            LauncherError::Operation(format!("installed version metadata is invalid: {e}"))
        })
    }

    /// Resolve the Java executable for a launch, from the runtimes
    /// the launcher itself manages — never from the computer's
    /// own Java. Priority: the instance's configured executable,
    /// then the default from Settings (live config — a save
    /// applies it to the next launch), then the best managed
    /// runtime for the required major version (`select_best_java`:
    /// exact major first, then the lowest major above it — except
    /// for Java 8, which is exact: a newer Java never satisfies
    /// an 8 requirement, so old versions download jre-legacy
    /// instead of launching on Java 17+ and crashing). A
    /// configured value that points outside `<data-root>/java/`
    /// is ignored with a warning: legacy values from before
    /// managed-only launches fall back to automatic instead of
    /// breaking the instance. When no managed runtime satisfies
    /// the requirement, the error is `JavaRuntimeMissing`, which
    /// the launch flow turns into a download instead of a
    /// failure.
    fn resolve_java(&self, instance: &Instance, required_major: u32) -> Result<JavaInstallation> {
        let platform = Platform::current();
        let data_root = self.config.effective_data_root();
        let default_java = self.live_config().minecraft.default_java_executable.clone();
        if let Some((configured, what)) =
            effective_java_executable(instance.java_executable.as_deref(), default_java.as_deref())
        {
            if is_managed_java_path(&data_root, Path::new(&configured)) {
                return probe_configured_java(&configured, required_major, platform, what);
            }
            warn!(
                instance_id = %instance.id,
                java = %configured,
                source = what,
                "ignoring configured Java outside the managed runtimes directory; using a managed runtime instead"
            );
        }
        let installations = managed_java_installations(&data_root);
        select_best_java(&installations, required_major, platform)
            .cloned()
            .ok_or(LauncherError::JavaRuntimeMissing {
                major: required_major,
            })
    }

    /// Resolve the Java for a launch, downloading the Mojang
    /// runtime when the required major version is not installed
    /// yet. The download runs inside the `Launch` job: the stage
    /// says what is being downloaded and the job progress follows
    /// the download bytes, so the user sees "Baixando Java 17…"
    /// instead of silence. A runtime that is already installed
    /// and valid is never re-downloaded. A download failure (no
    /// internet, Mojang error) fails with a clear message and
    /// never launches the game.
    async fn ensure_java_for_launch(
        &self,
        instance: &Instance,
        version: &VersionJson,
        required_major: u32,
        job_id: Uuid,
    ) -> Result<JavaInstallation> {
        match self.resolve_java(instance, required_major) {
            Ok(java) => return Ok(java),
            Err(LauncherError::JavaRuntimeMissing { .. }) => {}
            Err(err) => return Err(err),
        }
        let Some(component) = runtime_component_for_version(version, required_major) else {
            return Err(LauncherError::validation(format!(
                "o Stratus não conhece um runtime Java da Mojang para o Java {required_major} \
                 exigido por esta versão"
            )));
        };
        let _ = self
            .jobs
            .set_stage(job_id, format!("Baixando Java {required_major}…"))
            .await;
        let cancel = Arc::new(AtomicBool::new(false));
        let (progress_tx, progress_rx) = mpsc::channel::<ProgressMsg>(128);
        let reporter = ProgressReporter::new(
            self.jobs.clone(),
            job_id,
            0,
            Arc::clone(&cancel),
            progress_rx,
        );
        let reporter_handle = tokio::spawn(async move { reporter.run().await });
        let downloaded = self
            .java_runtime_manager
            .install_runtime(
                &component,
                Platform::current(),
                |progress| {
                    let tx = progress_tx.clone();
                    if let Some(total) = progress.total {
                        let _ = tx.try_send(ProgressMsg::Total(total));
                    }
                    let _ = tx.try_send(ProgressMsg::Bytes {
                        downloaded: progress.downloaded,
                    });
                },
                &cancel,
            )
            .await;
        drop(progress_tx);
        if let Err(err) = reporter_handle.await {
            warn!(job_id = %job_id, "java download progress reporter failed: {err}");
        }
        match downloaded {
            Ok(runtime) => {
                info!(
                    job_id = %job_id,
                    component = %runtime.component,
                    version = %runtime.version,
                    path = %runtime.path.display(),
                    "java runtime downloaded for launch"
                );
                // The fresh runtime is managed now: resolve again
                // (and surface a clear error if it still does not
                // satisfy the requirement instead of launching
                // with the wrong Java).
                self.resolve_java(instance, required_major)
            }
            Err(err) => Err(LauncherError::Operation(format!(
                "não foi possível baixar o Java {required_major} ({component}): {err}. \
                 Verifique a conexão com a internet e tente novamente."
            ))),
        }
    }
}

/// Which Mojang runtime component to download for a launch: the
/// one the installed version JSON names (`javaVersion.component`
/// — what Mojang publishes for that version), or, when the
/// version names none, the component for the required major
/// version. `None` when neither names a component Mojang
/// publishes (e.g. a future major with no mapping yet).
fn runtime_component_for_version(version: &VersionJson, required_major: u32) -> Option<String> {
    version
        .java_version
        .as_ref()
        .map(|j| j.component.clone())
        .or_else(|| component_for_major(required_major).map(str::to_string))
}

/// Which Java a launch uses, in priority order: the instance's
/// own executable, then the default from Settings, then
/// auto-detection (`None`). Returns the path and where it came
/// from, so errors can name the source. Blank values count as
/// unset.
fn effective_java_executable(
    instance_java: Option<&str>,
    default_java: Option<&str>,
) -> Option<(String, &'static str)> {
    let pick = |value: &str| {
        let value = value.trim();
        (!value.is_empty()).then(|| value.to_string())
    };
    instance_java
        .and_then(pick)
        .map(|path| (path, "Java configured for this instance"))
        .or_else(|| {
            default_java
                .and_then(pick)
                .map(|path| (path, "default Java configured in settings"))
        })
}

/// Probe a configured Java (instance or Settings default) and
/// check it meets the required major version. `what` names the
/// source in the error, e.g. "Java configured for this
/// instance".
fn probe_configured_java(
    path: &str,
    required_major: u32,
    platform: Platform,
    what: &str,
) -> Result<JavaInstallation> {
    let probed = probe_java(Path::new(path))
        .map_err(|e| LauncherError::validation(format!("the {what} is not usable: {e}")))?;
    probed.validate(required_major, platform).map_err(|e| {
        LauncherError::validation(format!("the {what} does not meet the requirement: {e}"))
    })?;
    Ok(probed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instance_manager::CreateInstanceInput;

    /// A manager over a fresh temporary data root (no network, no
    /// real Java). Mirrors the integration-test setup in
    /// `tests/install_java_runtime.rs`.
    fn test_manager(name: &str) -> (PathBuf, InstanceManager) {
        let root = std::env::temp_dir().join(format!("stratus-launch-java-test-{name}"));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let config = launcher_config::AppConfig {
            data_root: Some(root.clone()),
            ..launcher_config::AppConfig::default()
        };
        let jobs = crate::job_manager::JobManager::with_noop_sink(config.database_path()).unwrap();
        let manager = InstanceManager::new(config, jobs, Arc::new(crate::job_manager::NoopSink));
        (root, manager)
    }

    /// A fake `java` executable: a shell script that answers
    /// `-version` and `-XshowSettings:properties -version` the way
    /// a real JVM does (version on stderr). Unix only: a shell
    /// script cannot be executed as a Java on Windows.
    #[cfg(unix)]
    fn fake_java(dir: &Path, version: &str, vendor_line: &str, arch: &str) -> PathBuf {
        use std::io::Write;
        let exe = dir.join("java");
        let script = format!(
            "#!/bin/sh\n\
             if [ \"$1\" = \"-XshowSettings:properties\" ]; then\n\
             echo \"os.arch = {arch}\" >&2\n\
             fi\n\
             echo \"openjdk version \\\"{version}\\\"\" >&2\n\
             echo \"{vendor_line}\" >&2\n\
             exit 0\n"
        );
        let mut file = std::fs::File::create(&exe).unwrap();
        file.write_all(script.as_bytes()).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        exe
    }

    /// A fake managed runtime under `<root>/java/<component>/
    /// <version>/` (marker + probeable `bin/java`). Returns the
    /// executable path. Unix only (see `fake_java`).
    #[cfg(unix)]
    fn managed_runtime(root: &Path, component: &str, version: &str, java_version: &str) -> PathBuf {
        let bin = root.join("java").join(component).join(version).join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let exe = fake_java(
            &bin,
            java_version,
            "OpenJDK Runtime Environment Temurin",
            "amd64",
        );
        std::fs::write(
            bin.join("..").join(".stratus-runtime.json"),
            format!(
                r#"{{"component":"{component}","version":"{version}","released":"2024-01-01T00:00:00+00:00","manifest_sha1":"a9993e364706816aba3e25717850c26c9cd0d89d"}}"#
            ),
        )
        .unwrap();
        exe
    }

    #[test]
    fn runtime_component_for_version_prefers_version_component() {
        let version: VersionJson = serde_json::from_value(serde_json::json!({
            "id": "1.21.1",
            "type": "release",
            "mainClass": "net.minecraft.client.main.Main",
            "javaVersion": {"component": "java-runtime-gamma", "majorVersion": 17},
        }))
        .unwrap();
        assert_eq!(
            runtime_component_for_version(&version, 17),
            Some("java-runtime-gamma".to_string())
        );
        // No javaVersion: fall back to the component for the major.
        let legacy: VersionJson = serde_json::from_value(serde_json::json!({
            "id": "1.8",
            "type": "release",
            "mainClass": "net.minecraft.client.main.Main",
        }))
        .unwrap();
        assert_eq!(
            runtime_component_for_version(&legacy, 8),
            Some("jre-legacy".to_string())
        );
        // A major Mojang publishes no runtime for: no component.
        assert_eq!(runtime_component_for_version(&legacy, 22), None);
    }

    #[test]
    fn resolve_java_missing_is_download_trigger() {
        let (root, manager) = test_manager("resolve-missing");
        let instance = Instance::new(
            "Test".to_string(),
            "1.21.1".to_string(),
            None,
            root.join("instances")
                .join("test")
                .to_string_lossy()
                .to_string(),
        );
        let err = manager.resolve_java(&instance, 21).unwrap_err();
        assert!(matches!(
            err,
            LauncherError::JavaRuntimeMissing { major: 21 }
        ));
        // A configured Java outside the managed directory is
        // ignored the same way — it never becomes a resolution,
        // even when the path looks like a Java installation.
        let mut instance = instance;
        instance.java_executable = Some("/opt/java-21/bin/java".to_string());
        let err = manager.resolve_java(&instance, 21).unwrap_err();
        assert!(matches!(
            err,
            LauncherError::JavaRuntimeMissing { major: 21 }
        ));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    #[cfg(unix)]
    fn resolve_java_requires_exact_java_8() {
        // Regression: 1.8.9 launched on Java 17 (the only runtime
        // installed) and died with exit code 1, because a newer
        // Java "satisfied" the 8 requirement and the jre-legacy
        // download never triggered.
        let (root, manager) = test_manager("resolve-exact-8");
        let _java17 = managed_runtime(&root, "java-runtime-gamma", "17.0.2", "17.0.2");
        let _java25 = managed_runtime(&root, "java-runtime-epsilon", "25.0.2", "25.0.2");
        let mut instance = Instance::new(
            "Test".to_string(),
            "1.8.9".to_string(),
            None,
            root.join("instances")
                .join("test")
                .to_string_lossy()
                .to_string(),
        );
        // Only 17 and 25 installed: nothing satisfies 8, so the
        // error is "missing" — the download trigger for jre-legacy.
        let err = manager.resolve_java(&instance, 8).unwrap_err();
        assert!(matches!(
            err,
            LauncherError::JavaRuntimeMissing { major: 8 }
        ));
        // A configured Java 17 is rejected for an 8 requirement,
        // not accepted: the configured path goes through the same
        // validation.
        let java17_path = root
            .join("java")
            .join("java-runtime-gamma")
            .join("17.0.2")
            .join("bin")
            .join("java");
        instance.java_executable = Some(java17_path.to_string_lossy().to_string());
        let err = manager.resolve_java(&instance, 8).unwrap_err();
        assert!(
            matches!(err, LauncherError::JavaRuntimeMissing { major: 8 })
                || matches!(err, LauncherError::Validation(_)),
            "unexpected error: {err}"
        );
        // And a managed Java 8 does satisfy 8.
        let java8 = managed_runtime(&root, "jre-legacy", "1.8.0_422", "1.8.0_422");
        instance.java_executable = None;
        let resolved = manager.resolve_java(&instance, 8).unwrap();
        assert_eq!(resolved.executable, java8);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    #[cfg(unix)]
    fn resolve_java_ignores_system_java() {
        let (root, manager) = test_manager("resolve-ignores-system");
        // A working "system" Java: probeable, but outside
        // `<data-root>/java/`.
        let system_bin = root.join("system-jdk").join("bin");
        std::fs::create_dir_all(&system_bin).unwrap();
        let system_java = fake_java(
            &system_bin,
            "21.0.2",
            "OpenJDK Runtime Environment Temurin-21.0.2+13",
            "amd64",
        );
        // A managed Java 17 for the same requirement.
        let managed_java = managed_runtime(&root, "java-runtime-gamma", "17.0.2", "17.0.2");
        let mut instance = Instance::new(
            "Test".to_string(),
            "1.21.1".to_string(),
            None,
            root.join("instances")
                .join("test")
                .to_string_lossy()
                .to_string(),
        );
        // The instance pins the system Java: the launch must
        // ignore it and use the managed one.
        instance.java_executable = Some(system_java.to_string_lossy().to_string());
        let resolved = manager.resolve_java(&instance, 17).unwrap();
        assert_eq!(resolved.executable, managed_java);
        assert_eq!(resolved.source, java_manager::JavaSource::Managed);
        // Without any managed runtime, the system Java is still
        // ignored: the error is "missing" (the download trigger),
        // not a successful resolution of the system Java.
        let (root2, manager2) = test_manager("resolve-ignores-system-nomanaged");
        let mut instance2 = Instance::new(
            "Test".to_string(),
            "1.21.1".to_string(),
            None,
            root2
                .join("instances")
                .join("test")
                .to_string_lossy()
                .to_string(),
        );
        instance2.java_executable = Some(system_java.to_string_lossy().to_string());
        let err = manager2.resolve_java(&instance2, 17).unwrap_err();
        assert!(matches!(
            err,
            LauncherError::JavaRuntimeMissing { major: 17 }
        ));
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&root2);
    }

    #[tokio::test]
    async fn set_instance_java_rejects_system_java() {
        let (root, manager) = test_manager("set-java-rejects-system");
        let instance = manager
            .create_instance(CreateInstanceInput {
                name: "Java Test".to_string(),
                game_version: "1.21.1".to_string(),
                loader: None,
                memory_min_mb: None,
                memory_max_mb: None,
                resolution: None,
                java_executable: None,
            })
            .await
            .unwrap();
        // A path outside `<data-root>/java/` is rejected before
        // any probing: no system Java can be picked for an
        // instance.
        let err = manager
            .set_instance_java(
                instance.id,
                Some("/usr/lib/jvm/java-21/bin/java".to_string()),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, LauncherError::Validation(_)));
        // Clearing still works.
        let cleared = manager.set_instance_java(instance.id, None).await.unwrap();
        assert!(cleared.java_executable.is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn remove_java_runtime_removes_component() {
        let (root, manager) = test_manager("remove-runtime");
        let runtime_dir = root.join("java").join("java-runtime-gamma").join("17.0.2");
        std::fs::create_dir_all(runtime_dir.join("bin")).unwrap();
        // The fixture must use the platform executable name
        // (`java.exe` on Windows): list_runtimes skips runtimes
        // whose executable is missing.
        std::fs::write(java_runtime::java_executable_path(&runtime_dir), b"fake").unwrap();
        std::fs::write(
            runtime_dir.join(".stratus-runtime.json"),
            r#"{"component":"java-runtime-gamma","version":"17.0.2","released":"","manifest_sha1":"a9993e364706816aba3e25717850c26c9cd0d89d"}"#,
        )
        .unwrap();
        assert_eq!(manager.list_java_runtimes().len(), 1);
        assert!(manager.remove_java_runtime("java-runtime-gamma").unwrap());
        assert!(manager.list_java_runtimes().is_empty());
        assert!(!root.join("java").join("java-runtime-gamma").exists());
        // Removing again is a no-op, not an error.
        assert!(!manager.remove_java_runtime("java-runtime-gamma").unwrap());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn effective_java_priority_instance_then_default_then_none() {
        // Instance wins over the default.
        assert_eq!(
            effective_java_executable(
                Some("/usr/lib/jvm/java-21/bin/java"),
                Some("/opt/java/bin/java")
            ),
            Some((
                "/usr/lib/jvm/java-21/bin/java".to_string(),
                "Java configured for this instance"
            ))
        );
        // No instance Java: the Settings default is used.
        assert_eq!(
            effective_java_executable(None, Some("/opt/java/bin/java")),
            Some((
                "/opt/java/bin/java".to_string(),
                "default Java configured in settings"
            ))
        );
        // Blank values count as unset on both sides.
        assert_eq!(effective_java_executable(Some("   "), Some("  ")), None);
        assert_eq!(effective_java_executable(None, Some("  ")), None);
        // Neither: auto-detection.
        assert_eq!(effective_java_executable(None, None), None);
    }
}
