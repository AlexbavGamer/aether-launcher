//! Game launching (Phase 3, docs/05; Phase 4 adds Microsoft
//! sessions — see `resolve_auth`; Phase 5 adds loaders).
//!
//! `InstanceManager::launch_instance` validates that an instance
//! is installed, resolves the Java runtime (the instance's
//! configured executable, or the best detected one for the
//! version's required major version), builds the launch command
//! with `launch-engine`, and tracks the running game in memory.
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
    JavaInstallation, detect_java_installations_including_managed, probe_java, select_best_java,
};
use java_runtime::{InstalledRuntime, component_for_major};
use launch_engine::{
    AuthInfo, GameEvent, GameHandle, GameLogLine, LaunchRequest, build_launch_command, launch,
};
use launcher_core::{
    EventPayload, InstallStatus, Instance, JobType, LauncherError, Platform, Result, ServerAddress,
};
use metadata_parser::{VersionJson, parse_version_json_with_options};
use tokio::sync::RwLock;
use tracing::{info, warn};
use uuid::Uuid;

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
    /// All Java installations detected on this machine (PATH,
    /// JAVA_HOME, common directories, and the runtimes Aether
    /// downloaded itself), probed and sorted newest first. Never
    /// fails: no Java installed is an empty list.
    pub fn java_installations(&self) -> Vec<JavaInstallation> {
        detect_java_installations_including_managed(&self.config.effective_data_root())
    }

    /// Runtimes Aether downloaded from Mojang into
    /// `<data-root>/java/<component>/<version>/`. Never fails: no
    /// downloaded runtime is an empty list.
    pub fn list_java_runtimes(&self) -> Vec<InstalledRuntime> {
        self.java_runtime_manager.list_runtimes()
    }

    /// Download the newest release of a Mojang Java runtime
    /// component (e.g. `"java-runtime-gamma"`) for this platform,
    /// into `<data-root>/java/<component>/<version>/`. Returns the
    /// installed runtime without re-downloading when it is already
    /// valid. This is the hook the UI calls (via a Tauri command,
    /// added separately) to offer a runtime download; launching
    /// itself only *uses* downloaded runtimes, it never downloads
    /// one implicitly.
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
    /// elsewhere. The instance itself is untouched: picking this
    /// runtime for the instance is still `set_instance_java`'s
    /// job, and a manually configured Java keeps priority at
    /// launch.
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

    /// Set (or clear, with `None`) the Java executable for an
    /// instance, persisting it to `instance.json` and SQLite. A
    /// given path must point at a usable Java (it is probed); an
    /// unusable path is rejected instead of stored.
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
        let java = self.resolve_java(&instance, required_major)?;
        let layout = self.layout();
        let auth = self.resolve_auth().await?;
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
        let command = build_launch_command(&request).map_err(|e| {
            LauncherError::validation(format!("could not build the launch command: {e}"))
        })?;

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

    /// Resolve the Java executable for a launch, in priority
    /// order: the instance's configured one (probed and
    /// validated), the default from Settings (live config — a
    /// save applies it to the next launch), or the best detected
    /// installation for the required major version.
    fn resolve_java(&self, instance: &Instance, required_major: u32) -> Result<JavaInstallation> {
        let platform = Platform::current();
        let default_java = self.live_config().minecraft.default_java_executable.clone();
        if let Some((configured, what)) =
            effective_java_executable(instance.java_executable.as_deref(), default_java.as_deref())
        {
            return probe_configured_java(&configured, required_major, platform, what);
        }
        let installations =
            detect_java_installations_including_managed(&self.config.effective_data_root());
        select_best_java(&installations, required_major, platform)
            .cloned()
            .ok_or_else(|| {
                LauncherError::validation(format!(
                    "no Java {required_major} or newer ({}) was found on this machine; \
                     download a Java runtime with the launcher's Java runtime install \
                     (Mojang publishes a public runtime index) or install one manually \
                     (for example Eclipse Temurin {required_major}) and try again",
                    platform.arch.mojang_name()
                ))
            })
    }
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
