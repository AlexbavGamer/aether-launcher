//! Running-game records and re-attach after a restart.
//!
//! The game survives the launcher (no `kill_on_drop`, no Job
//! Object), so a game that is still open when the launcher closes
//! keeps running as an orphan. Its only trace is a small JSON
//! record under `<data-root>/running-games/<instance-id>.json`,
//! written at launch and deleted when the game exits (or when the
//! record is found stale at startup). On the next start,
//! `reattach_running_games` re-finds each recorded game via
//! `launch_engine::attach_game` (PID + start time + `java`
//! executable + game directory — see `launch-engine/src/attach.rs`)
//! and puts the handle back in the launch registry, so the UI
//! again shows the instance as running, "Parar" works, and a
//! second launch of the same instance is refused.
//!
//! The record is bookkeeping, never a source of truth about the
//! instance itself: a record for a deleted instance is dropped,
//! and a record whose process fails verification is deleted as
//! stale. Nothing here ever kills a process except through the
//! attached handle's `stop()`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use launch_engine::{AttachExpectation, attach_game, process_start_time};
use launcher_core::{Instance, JobError, JobProgress, JobType, LauncherError, Result};
use serde::{Deserialize, Serialize};
use tracing::{info, warn};
use uuid::Uuid;

use crate::instance_manager::InstanceManager;
use crate::layout::SharedLayout;

/// One running game, as recorded at launch time. Written by
/// `record_running_game`, read back by `reattach_running_games`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunningGameRecord {
    pub instance_id: Uuid,
    pub pid: u32,
    pub java_executable: String,
    pub game_dir: String,
    /// `start_time()` of the game process (seconds since the Unix
    /// epoch), read right after the spawn. Guards against PID
    /// reuse when the launcher restarts.
    pub started_at_unix: u64,
}

/// `<data-root>/running-games/` — the directory holding one
/// record per running game.
pub fn running_games_dir(data_root: &Path) -> PathBuf {
    data_root.join("running-games")
}

fn record_path(data_root: &Path, instance_id: Uuid) -> PathBuf {
    running_games_dir(data_root).join(format!("{instance_id}.json"))
}

/// Write (or overwrite) the record for a running game. Creates
/// the directory when needed.
pub fn write_running_game_record(
    data_root: &Path,
    record: &RunningGameRecord,
) -> std::io::Result<()> {
    let dir = running_games_dir(data_root);
    std::fs::create_dir_all(&dir)?;
    let text = serde_json::to_string_pretty(record)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
    std::fs::write(record_path(data_root, record.instance_id), text)
}

/// Delete a record. Missing file is fine.
pub fn remove_running_game_record(data_root: &Path, instance_id: Uuid) {
    let _ = std::fs::remove_file(record_path(data_root, instance_id));
}

impl InstanceManager {
    /// Path of this instance's running-game record, if any.
    pub(crate) fn running_game_record_path(&self, instance_id: Uuid) -> PathBuf {
        record_path(&self.config.effective_data_root(), instance_id)
    }

    /// Record a game that just launched, best-effort: a failure
    /// here (e.g. the process already exited) is logged and never
    /// fails the launch — the worst case is a game that cannot be
    /// re-attached after a restart.
    pub(crate) fn record_running_game(
        &self,
        instance: &Instance,
        pid: u32,
        java_executable: &Path,
    ) {
        let Some(started_at_unix) = process_start_time(pid) else {
            warn!(
                instance_id = %instance.id,
                pid, "could not read the game process start time; the game will not be re-attached after a restart"
            );
            return;
        };
        let record = RunningGameRecord {
            instance_id: instance.id,
            pid,
            java_executable: java_executable.to_string_lossy().to_string(),
            game_dir: SharedLayout::game_dir(instance)
                .to_string_lossy()
                .to_string(),
            started_at_unix,
        };
        if let Err(err) = write_running_game_record(&self.config.effective_data_root(), &record) {
            warn!(
                instance_id = %instance.id,
                pid, "could not write the running-game record: {err}"
            );
        }
    }

    /// Re-attach to every game that was still running when the
    /// launcher closed (see the module docs). Runs once at
    /// startup, after `reconcile_on_startup`. Never fails the
    /// startup as a whole: a bad record is logged and dropped,
    /// and the ids that were re-attached are returned.
    pub async fn reattach_running_games(&self) -> Result<Vec<Uuid>> {
        let data_root = self.config.effective_data_root();
        let dir = running_games_dir(&data_root);
        let mut reattached = Vec::new();
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(reattached),
            Err(err) => {
                return Err(LauncherError::Io(format!(
                    "could not list running-game records in {}: {err}",
                    dir.display()
                )));
            }
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            let text = match std::fs::read_to_string(&path) {
                Ok(text) => text,
                Err(err) => {
                    warn!(path = %path.display(), "could not read a running-game record, dropping it: {err}");
                    let _ = std::fs::remove_file(&path);
                    continue;
                }
            };
            let record: RunningGameRecord = match serde_json::from_str(&text) {
                Ok(record) => record,
                Err(err) => {
                    warn!(path = %path.display(), "running-game record is not valid JSON, dropping it: {err}");
                    let _ = std::fs::remove_file(&path);
                    continue;
                }
            };
            let id = record.instance_id;
            let instance = match self.get_instance(id) {
                Ok(instance) => instance,
                Err(_) => {
                    info!(
                        instance_id = %id,
                        "running-game record is for an instance that no longer exists; dropping it"
                    );
                    let _ = std::fs::remove_file(&path);
                    continue;
                }
            };
            // Already tracked in this session (a second call, or
            // a handle that survived): do not attach twice.
            let already_running = {
                let launches = self.launches.read().await;
                match launches.get(&id) {
                    Some(handle) => handle.is_running().await,
                    None => false,
                }
            };
            if already_running {
                continue;
            }
            let job = match self
                .jobs
                .create(
                    JobType::Launch,
                    Some(id),
                    Some(format!(
                        "Play Minecraft {} ({})",
                        instance.game_version, instance.name
                    )),
                )
                .await
            {
                Ok(job) => job,
                Err(err) => {
                    warn!(instance_id = %id, "could not create a launch job for the re-attached game: {err}");
                    continue;
                }
            };
            // `update_progress` moves the job Queued -> Running,
            // which is what the UI reads for "Rodando".
            let _ = self
                .jobs
                .update_progress(
                    job.id,
                    JobProgress {
                        current: 0,
                        total: None,
                        unit: None,
                        stage: Some(
                            "Jogo em execução (reconectado após reiniciar o launcher)".to_string(),
                        ),
                    },
                )
                .await;
            let expectation = AttachExpectation {
                pid: record.pid,
                game_dir: record.game_dir.clone(),
                started_at_unix: record.started_at_unix,
            };
            match attach_game(
                expectation,
                self.launch_event_handler(
                    id,
                    job.id,
                    true,
                    Arc::new(std::sync::Mutex::new(Some(record.pid))),
                    instance.memory_max_mb,
                    std::path::PathBuf::from(&instance.game_directory),
                ),
            )
            .await
            {
                Ok(handle) => {
                    self.launches.write().await.insert(id, handle);
                    info!(
                        instance_id = %id,
                        pid = record.pid,
                        "re-attached to a game that was still running"
                    );
                    reattached.push(id);
                }
                Err(err) => {
                    warn!(
                        instance_id = %id,
                        pid = record.pid,
                        "could not re-attach to the running game ({err}); the record is stale and was dropped"
                    );
                    let _ = std::fs::remove_file(&path);
                    let _ = self
                        .jobs
                        .fail(
                            job.id,
                            JobError {
                                code: "reattach_failed".to_string(),
                                message: err.to_string(),
                            },
                        )
                        .await;
                }
            }
        }
        Ok(reattached)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_record() -> RunningGameRecord {
        RunningGameRecord {
            instance_id: Uuid::new_v4(),
            pid: 1234,
            java_executable: "/usr/lib/jvm/java-21/bin/java".to_string(),
            game_dir: "/tmp/stratus-test/minecraft".to_string(),
            started_at_unix: 1_700_000_000,
        }
    }

    #[test]
    fn record_round_trip_and_remove() {
        let dir =
            std::env::temp_dir().join(format!("stratus-reattach-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let record = sample_record();
        write_running_game_record(&dir, &record).unwrap();
        let path = record_path(&dir, record.instance_id);
        assert!(path.exists());
        let back: RunningGameRecord =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(back.instance_id, record.instance_id);
        assert_eq!(back.pid, record.pid);
        assert_eq!(back.game_dir, record.game_dir);
        assert_eq!(back.started_at_unix, record.started_at_unix);
        remove_running_game_record(&dir, record.instance_id);
        assert!(!path.exists());
        // Removing twice is fine.
        remove_running_game_record(&dir, record.instance_id);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
