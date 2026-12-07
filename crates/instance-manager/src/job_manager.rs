use std::collections::HashMap;
use std::sync::Arc;

use launcher_core::{
    EventPayload, Job, JobError, JobProgress, JobState, JobType, LauncherError, Result,
    StratusEvent, crash_log,
};
use launcher_storage::jobs as job_store;
use rusqlite::Connection;
use tokio::sync::RwLock;
use tracing::info;
use uuid::Uuid;

/// Something that receives domain events. The desktop app implements
/// this with Tauri's `AppHandle::emit`; tests use a recording sink.
pub trait EventSink: Send + Sync {
    fn emit(&self, event: StratusEvent, payload: EventPayload);
}

/// A no-op sink for headless use.
#[derive(Debug, Default)]
pub struct NoopSink;
impl EventSink for NoopSink {
    fn emit(&self, _event: StratusEvent, _payload: EventPayload) {}
}

/// In-memory job registry, persisted to SQLite on every transition.
/// A job is only cancellable while queued/running; once terminal it
/// stays as a record the Downloads page can re-read after restart.
#[derive(Clone)]
pub struct JobManager {
    jobs: Arc<RwLock<HashMap<Uuid, Job>>>,
    db_path: std::path::PathBuf,
    sink: Arc<dyn EventSink>,
    /// Directory for the crash-evidence heartbeat
    /// (`last-step.json`), when the app configured one. `None`
    /// (tests, headless use) disables heartbeat writes.
    heartbeat_dir: Option<std::path::PathBuf>,
}

impl JobManager {
    pub fn new(db_path: std::path::PathBuf, sink: Arc<dyn EventSink>) -> Result<Self> {
        let manager = Self {
            jobs: Arc::new(RwLock::new(HashMap::new())),
            db_path,
            sink,
            heartbeat_dir: None,
        };
        manager.load_from_db()?;
        Ok(manager)
    }

    /// Enable the crash-evidence heartbeat: every job stage
    /// change records the last step in
    /// `<dir>/last-step.json`, so a later start can tell where
    /// a previous session died. Best effort — a heartbeat
    /// failure never fails the job.
    pub fn with_heartbeat_dir(mut self, dir: std::path::PathBuf) -> Self {
        self.heartbeat_dir = Some(dir);
        self
    }

    /// Record the job's current step in the heartbeat file, when
    /// one is configured. Called only on stage changes (job
    /// created, stage set, job finished) — never on progress
    /// ticks, which would rewrite the file constantly.
    fn record_step(&self, job: &Job, stage: &str) {
        if let Some(dir) = &self.heartbeat_dir {
            let step = crash_log::LastStep {
                job_id: job.id,
                job_kind: job.kind.as_str().to_string(),
                stage: stage.to_string(),
                instance_id: job.instance_id,
                timestamp: chrono::Utc::now(),
            };
            let _ = crash_log::write_heartbeat(dir, &step);
        }
    }

    pub fn with_noop_sink(db_path: std::path::PathBuf) -> Result<Self> {
        Self::new(db_path, Arc::new(NoopSink))
    }

    fn connect(&self) -> Result<Connection> {
        launcher_storage::open(&self.db_path)
    }

    fn load_from_db(&self) -> Result<()> {
        // Loading is best-effort at startup: a corrupt jobs table must
        // not prevent the app from opening. Jobs that were running when
        // the app died are marked failed on reload. Failures here are
        // logged as errors, not warnings (audit P-11): a jobs table
        // the app cannot read means the Downloads history is gone,
        // and that must be visible, not silently swallowed.
        let conn = match self.connect() {
            Ok(conn) => conn,
            Err(err) => {
                tracing::error!("could not open job database at startup: {err}");
                return Ok(());
            }
        };
        let mut jobs = match job_store::list(&conn) {
            Ok(jobs) => jobs,
            Err(err) => {
                tracing::error!("could not list jobs at startup: {err}");
                return Ok(());
            }
        };
        for job in jobs.iter_mut() {
            if job.state == JobState::Running
                || job.state == JobState::Queued
                || job.state == JobState::Cancelling
            {
                job.state = JobState::Failed;
                job.error = Some(JobError {
                    code: "interrupted".to_string(),
                    message: "The app closed while this job was running.".to_string(),
                });
                job.touch();
                let _ = job_store::update(&conn, job);
            }
        }
        // `load_from_db` runs before any async runtime is guaranteed;
        // use a blocking lock here via try_write, falling back to a
        // synchronous insert through the map's interior is not
        // possible, so this path is only called from `new`, where no
        // other task holds the lock yet. If the lock is somehow held,
        // that is an error, not a silent drop (audit P-11): the
        // jobs would be missing from memory despite an intact
        // database. (An async `write().await` with timeout is not
        // possible here — `new` is called from the desktop app's
        // synchronous `setup`.)
        if let Ok(mut guard) = self.jobs.try_write() {
            for job in jobs {
                guard.insert(job.id, job);
            }
        } else {
            tracing::error!(
                "could not take the job registry lock at startup; jobs from the database were not loaded into memory"
            );
        }
        Ok(())
    }

    pub async fn create(
        &self,
        kind: JobType,
        instance_id: Option<Uuid>,
        label: Option<String>,
    ) -> Result<Job> {
        let job = Job::new(kind, instance_id, label);
        let conn = self.connect()?;
        job_store::insert(&conn, &job)?;
        self.jobs.write().await.insert(job.id, job.clone());
        info!(job_id = %job.id, kind = ?job.kind, "job created");
        let (event, payload) = EventPayload::job_created(job.clone());
        self.sink.emit(event, payload);
        self.record_step(&job, "created");
        Ok(job)
    }

    pub async fn get(&self, id: Uuid) -> Result<Job> {
        self.jobs
            .read()
            .await
            .get(&id)
            .cloned()
            .ok_or_else(|| LauncherError::JobNotFound(id.to_string()))
    }

    pub async fn list(&self) -> Vec<Job> {
        let mut jobs: Vec<Job> = self.jobs.read().await.values().cloned().collect();
        jobs.sort_by_key(|job| std::cmp::Reverse(job.created_at));
        jobs
    }

    /// Remove every finished job (completed, failed, cancelled)
    /// from the registry and the database. Active jobs are
    /// untouched. Returns how many were removed.
    pub async fn clear_finished(&self) -> Result<usize> {
        let conn = self.connect()?;
        let removed = job_store::delete_finished(&conn)?;
        if removed > 0 {
            let mut jobs = self.jobs.write().await;
            jobs.retain(|_, job| !job.state.is_terminal());
        }
        Ok(removed)
    }

    pub async fn update_progress(&self, id: Uuid, progress: JobProgress) -> Result<Job> {
        let mut job = self.get(id).await?;
        if job.state.is_terminal() {
            return Ok(job);
        }
        if job.state == JobState::Queued {
            job.state = JobState::Running;
        }
        job.progress = Some(progress.clone());
        job.touch();
        let conn = self.connect()?;
        job_store::update(&conn, &job)?;
        self.jobs.write().await.insert(id, job.clone());
        self.sink.emit(
            StratusEvent::JobProgress,
            EventPayload::JobProgress {
                job_id: id,
                instance_id: job.instance_id,
                progress,
                timestamp: chrono::Utc::now(),
            },
        );
        Ok(job)
    }

    pub async fn set_stage(&self, id: Uuid, stage: String) -> Result<Job> {
        let mut job = self.get(id).await?;
        if job.state.is_terminal() {
            return Ok(job);
        }
        let progress = job.progress.clone().unwrap_or(JobProgress {
            current: 0,
            total: None,
            unit: None,
            stage: None,
        });
        let progress = JobProgress {
            stage: Some(stage.clone()),
            ..progress
        };
        job.progress = Some(progress);
        job.touch();
        let conn = self.connect()?;
        job_store::update(&conn, &job)?;
        self.jobs.write().await.insert(id, job.clone());
        // Record before emitting: the stage string moves into
        // the payload below.
        self.record_step(&job, &stage);
        self.sink.emit(
            StratusEvent::JobStageChanged,
            EventPayload::JobStageChanged {
                job_id: id,
                instance_id: job.instance_id,
                stage,
                timestamp: chrono::Utc::now(),
            },
        );
        Ok(job)
    }

    pub async fn complete(&self, id: Uuid) -> Result<Job> {
        self.finish(id, JobState::Completed, None).await
    }

    pub async fn fail(&self, id: Uuid, error: JobError) -> Result<Job> {
        self.finish(id, JobState::Failed, Some(error)).await
    }

    /// Request cancellation of a job (two-phase, A-9).
    ///
    /// * `Queued` — nothing is running yet, so the job settles as
    ///   `Cancelled` immediately.
    /// * `Running` — the job moves to `Cancelling` and the worker
    ///   observes the state on its next check (`check_cancelled`)
    ///   and settles it as `Cancelled` via `mark_cancelled`. The
    ///   UI calls this; it never settles a running job itself, so
    ///   a worker cannot be left writing to a finished job.
    /// * `Cancelling` — a second request settles it at once (the
    ///   worker may have finished between the request and this
    ///   call).
    /// * terminal — error (`JobNotCancellable`).
    pub async fn cancel(&self, id: Uuid) -> Result<Job> {
        let job = self.get(id).await?;
        if job.state == JobState::Cancelling {
            return self.finish(id, JobState::Cancelled, None).await;
        }
        if !job.state.can_cancel() {
            return Err(LauncherError::JobNotCancellable(format!(
                "{} is {}",
                id,
                match job.state {
                    JobState::Queued => "queued",
                    JobState::Running => "running",
                    JobState::Cancelling => "cancelling",
                    JobState::Completed => "completed",
                    JobState::Failed => "failed",
                    JobState::Cancelled => "cancelled",
                }
            )));
        }
        if job.state == JobState::Queued {
            return self.finish(id, JobState::Cancelled, None).await;
        }
        // Running: move to `Cancelling`, persist it, and tell the
        // frontend (a `JobProgress` event triggers its refresh).
        let mut job = job;
        job.state = JobState::Cancelling;
        job.touch();
        let conn = self.connect()?;
        job_store::update(&conn, &job)?;
        self.jobs.write().await.insert(id, job.clone());
        let progress = job.progress.clone().unwrap_or(JobProgress {
            current: 0,
            total: None,
            unit: None,
            stage: None,
        });
        self.sink.emit(
            StratusEvent::JobProgress,
            EventPayload::JobProgress {
                job_id: id,
                instance_id: job.instance_id,
                progress,
                timestamp: chrono::Utc::now(),
            },
        );
        Ok(job)
    }

    /// Settle a job as `Cancelled`. Called by the worker that
    /// observed a cancellation request (the `Cancelled` error arms
    /// of the install flows, the launch exit handler) — never by
    /// the UI, which uses `cancel()` to *request* cancellation.
    pub async fn mark_cancelled(&self, id: Uuid) -> Result<Job> {
        self.finish(id, JobState::Cancelled, None).await
    }

    async fn finish(&self, id: Uuid, state: JobState, error: Option<JobError>) -> Result<Job> {
        let mut job = self.get(id).await?;
        if job.state.is_terminal() {
            return Ok(job);
        }
        // A cancellation requested while the worker was winding
        // down wins over a concurrent completion/failure: a job
        // the user asked to cancel never ends up `Completed`.
        let (state, error) = if job.state == JobState::Cancelling && state != JobState::Cancelled {
            (JobState::Cancelled, None)
        } else {
            (state, error)
        };
        job.state = state;
        job.error = error;
        job.touch();
        let conn = self.connect()?;
        job_store::update(&conn, &job)?;
        self.jobs.write().await.insert(id, job.clone());
        info!(job_id = %id, state = ?state, "job finished");
        let (event, payload) = EventPayload::job_terminal(job.clone());
        self.sink.emit(event, payload);
        let terminal_stage = match state {
            JobState::Completed => "completed",
            JobState::Failed => "failed",
            JobState::Cancelled => "cancelled",
            _ => "finished",
        };
        self.record_step(&job, terminal_stage);
        Ok(job)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_db(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("stratus-jobs-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("stratus.db")
    }

    #[tokio::test]
    async fn job_lifecycle_and_cancel_rules() {
        let manager = JobManager::with_noop_sink(tmp_db("lifecycle")).unwrap();
        let job = manager
            .create(JobType::CreateInstance, None, Some("Test".to_string()))
            .await
            .unwrap();
        assert_eq!(job.state, JobState::Queued);
        let job = manager
            .update_progress(
                job.id,
                JobProgress {
                    current: 1,
                    total: Some(2),
                    unit: Some("files".to_string()),
                    stage: Some("Preparing".to_string()),
                },
            )
            .await
            .unwrap();
        assert_eq!(job.state, JobState::Running);
        assert_eq!(job.progress.as_ref().unwrap().percent(), Some(50.0));
        // Two-phase cancel (A-9): a running job first moves to
        // `Cancelling`; a second request settles it as `Cancelled`.
        let job = manager.cancel(job.id).await.unwrap();
        assert_eq!(job.state, JobState::Cancelling);
        let job = manager.cancel(job.id).await.unwrap();
        assert_eq!(job.state, JobState::Cancelled);
        // Terminal jobs cannot be cancelled again.
        assert!(manager.cancel(job.id).await.is_err());
        // And they are still listed after the fact.
        assert_eq!(manager.list().await.len(), 1);
    }

    #[tokio::test]
    async fn queued_job_cancels_immediately() {
        let manager = JobManager::with_noop_sink(tmp_db("cancel-queued")).unwrap();
        let job = manager.create(JobType::Download, None, None).await.unwrap();
        assert_eq!(job.state, JobState::Queued);
        let job = manager.cancel(job.id).await.unwrap();
        assert_eq!(job.state, JobState::Cancelled);
    }

    #[tokio::test]
    async fn clear_finished_removes_only_terminal_jobs() {
        let db = tmp_db("clear-finished");
        let manager = JobManager::with_noop_sink(db.clone()).unwrap();
        let done = manager.create(JobType::Download, None, None).await.unwrap();
        manager.complete(done.id).await.unwrap();
        let failed = manager.create(JobType::Download, None, None).await.unwrap();
        manager
            .fail(
                failed.id,
                JobError {
                    code: "boom".to_string(),
                    message: "test failure".to_string(),
                },
            )
            .await
            .unwrap();
        let running = manager.create(JobType::Download, None, None).await.unwrap();
        manager
            .update_progress(
                running.id,
                JobProgress {
                    current: 1,
                    total: None,
                    unit: None,
                    stage: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(manager.clear_finished().await.unwrap(), 2);
        let listed = manager.list().await;
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, running.id);
        assert_eq!(listed[0].state, JobState::Running);
        // A reload from the database agrees: the finished jobs
        // are gone for good, not just from memory. (The running
        // job comes back as failed — it was interrupted by the
        // restart — but it is still there.)
        drop(manager);
        let reloaded = JobManager::with_noop_sink(db).unwrap();
        let listed = reloaded.list().await;
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, running.id);
    }

    #[tokio::test]
    async fn cancelling_job_never_completes() {
        let manager = JobManager::with_noop_sink(tmp_db("cancel-complete")).unwrap();
        let job = manager.create(JobType::Download, None, None).await.unwrap();
        let job = manager
            .update_progress(
                job.id,
                JobProgress {
                    current: 1,
                    total: Some(2),
                    unit: None,
                    stage: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(job.state, JobState::Running);
        let job = manager.cancel(job.id).await.unwrap();
        assert_eq!(job.state, JobState::Cancelling);
        // The worker finishing after the request settles the job
        // as cancelled, never as completed.
        let job = manager.complete(job.id).await.unwrap();
        assert_eq!(job.state, JobState::Cancelled);
    }

    #[tokio::test]
    async fn mark_cancelled_settles_a_running_job() {
        let manager = JobManager::with_noop_sink(tmp_db("mark-cancelled")).unwrap();
        let job = manager.create(JobType::Download, None, None).await.unwrap();
        let job = manager
            .update_progress(
                job.id,
                JobProgress {
                    current: 1,
                    total: None,
                    unit: None,
                    stage: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(job.state, JobState::Running);
        let job = manager.mark_cancelled(job.id).await.unwrap();
        assert_eq!(job.state, JobState::Cancelled);
    }

    #[tokio::test]
    async fn interrupted_jobs_are_marked_failed_on_reload() {
        let db = tmp_db("reload");
        let manager = JobManager::with_noop_sink(db.clone()).unwrap();
        let job = manager.create(JobType::Download, None, None).await.unwrap();
        manager
            .update_progress(
                job.id,
                JobProgress {
                    current: 1,
                    total: None,
                    unit: None,
                    stage: None,
                },
            )
            .await
            .unwrap();
        drop(manager);
        let reloaded = JobManager::with_noop_sink(db).unwrap();
        let job = reloaded.get(job.id).await.unwrap();
        assert_eq!(job.state, JobState::Failed);
        assert_eq!(job.error.as_ref().unwrap().code, "interrupted");
    }

    #[tokio::test]
    async fn heartbeat_is_written_on_stage_changes_only() {
        use launcher_core::crash_log;

        let dir = std::env::temp_dir().join("stratus-jobs-heartbeat");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let logs = dir.join("logs");
        let manager = JobManager::with_noop_sink(tmp_db("heartbeat"))
            .unwrap()
            .with_heartbeat_dir(logs.clone());

        // No heartbeat before any job starts.
        assert!(crash_log::read_heartbeat(&logs).is_none());

        let job = manager
            .create(
                JobType::InstallGame,
                Some(Uuid::new_v4()),
                Some("Vanilla 1.21.1".to_string()),
            )
            .await
            .unwrap();
        let step = crash_log::read_heartbeat(&logs).expect("heartbeat after create");
        assert_eq!(step.job_id, job.id);
        assert_eq!(step.job_kind, "install_game");
        assert_eq!(step.stage, "created");
        assert_eq!(step.instance_id, job.instance_id);

        manager
            .set_stage(job.id, "Baixando assets".to_string())
            .await
            .unwrap();
        let step = crash_log::read_heartbeat(&logs).expect("heartbeat after set_stage");
        assert_eq!(step.stage, "Baixando assets");

        // Progress ticks do NOT rewrite the heartbeat.
        manager
            .update_progress(
                job.id,
                JobProgress {
                    current: 42,
                    total: Some(100),
                    unit: Some("files".to_string()),
                    stage: Some("Baixando assets".to_string()),
                },
            )
            .await
            .unwrap();
        let step = crash_log::read_heartbeat(&logs).expect("heartbeat after progress tick");
        assert_eq!(step.stage, "Baixando assets");

        manager.complete(job.id).await.unwrap();
        let step = crash_log::read_heartbeat(&logs).expect("heartbeat after complete");
        assert_eq!(step.stage, "completed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn heartbeat_stays_silent_without_a_dir() {
        // Without a heartbeat dir configured, creating jobs,
        // changing stages and finishing them must work exactly
        // as before — the heartbeat is a no-op, never an error.
        // (The tests above already run this way; this one pins
        // the behaviour explicitly.)
        let manager = JobManager::with_noop_sink(tmp_db("heartbeat-none")).unwrap();
        let job = manager.create(JobType::Download, None, None).await.unwrap();
        manager
            .set_stage(job.id, "Downloading".to_string())
            .await
            .unwrap();
        manager.complete(job.id).await.unwrap();
    }
}
