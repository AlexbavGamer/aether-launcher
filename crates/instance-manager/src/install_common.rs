//! Shared helpers for the transactional installers
//! (`install.rs` — Vanilla, `loader.rs` — loaders).
//!
//! - `ProgressReporter`: turns per-file byte progress into
//!   throttled job updates (at most one SQLite write + event per
//!   250 ms) and watches the job state so a user cancel flips
//!   the shared cancel flag promptly.
//! - `ByteCounter`: bytes completed by fully downloaded files.
//!   Per-file callbacks report file-local bytes; adding the
//!   completed base turns them into aggregate install progress.
//! - `merge_dir`: move every entry of a staging tree into its
//!   destination, merging directories (used to promote a
//!   validated staging tree).
//! - `promote_staging`: promote a validated staging `.minecraft`
//!   tree as one recorded step: the destination version
//!   directory is cleared first, so files the new version no
//!   longer ships cannot survive, and only that version
//!   directory is ever removed — never user data elsewhere.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use launcher_core::{JobProgress, JobState};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::job_manager::JobManager;

/// Messages from download callbacks to the progress reporter.
pub enum ProgressMsg {
    Bytes { downloaded: u64 },
    Stage(String),
}

/// Turns per-file byte progress into throttled job updates (at most
/// one SQLite write + event per 250 ms) and watches the job state so
/// a user cancel flips the shared cancel flag promptly.
pub struct ProgressReporter {
    jobs: JobManager,
    job_id: Uuid,
    total: u64,
    cancel: Arc<AtomicBool>,
    rx: mpsc::Receiver<ProgressMsg>,
}

impl ProgressReporter {
    pub fn new(
        jobs: JobManager,
        job_id: Uuid,
        total: u64,
        cancel: Arc<AtomicBool>,
        rx: mpsc::Receiver<ProgressMsg>,
    ) -> Self {
        Self {
            jobs,
            job_id,
            total,
            cancel,
            rx,
        }
    }

    pub async fn run(mut self) {
        let mut downloaded: u64 = 0;
        let mut pending_stage: Option<String> = None;
        let mut last_report = Instant::now() - Duration::from_secs(1);
        let mut ticker = tokio::time::interval(Duration::from_millis(250));
        loop {
            tokio::select! {
                msg = self.rx.recv() => {
                    let Some(msg) = msg else { break };
                    match msg {
                        ProgressMsg::Bytes { downloaded: d } => downloaded = downloaded.max(d),
                        ProgressMsg::Stage(s) => pending_stage = Some(s),
                    }
                    if last_report.elapsed() >= Duration::from_millis(250) {
                        self.report(downloaded, pending_stage.take()).await;
                        last_report = Instant::now();
                    }
                }
                _ = ticker.tick() => {
                    // Periodic cancel check even when no bytes flow.
                    if let Ok(job) = self.jobs.get(self.job_id).await {
                        if job.state == JobState::Cancelled || job.state == JobState::Cancelling {
                            self.cancel.store(true, Ordering::SeqCst);
                        }
                    }
                }
            }
        }
        // Final flush so the job ends at 100% / the last stage.
        self.report(downloaded, pending_stage.take()).await;
    }

    async fn report(&self, downloaded: u64, stage_override: Option<String>) {
        // Preserve the stage the installer last set (via
        // `JobManager::set_stage`), unless the reporter has a newer
        // one. Without this, every progress update would clobber
        // the current stage with a stale value.
        let stage = match stage_override {
            Some(stage) => Some(stage),
            None => self
                .jobs
                .get(self.job_id)
                .await
                .ok()
                .and_then(|job| job.progress.and_then(|p| p.stage)),
        };
        // The total is a lower bound when some files have unknown
        // size (loader libraries without an upstream size); never
        // report more than 100%.
        let downloaded = if self.total > 0 {
            downloaded.min(self.total)
        } else {
            downloaded
        };
        let progress = JobProgress {
            current: downloaded,
            total: Some(self.total),
            unit: Some("bytes".to_string()),
            stage,
        };
        let _ = self.jobs.update_progress(self.job_id, progress).await;
    }
}

/// Bytes completed by fully downloaded files. Per-file callbacks
/// report file-local bytes; adding the completed base turns them
/// into aggregate install progress.
#[derive(Default)]
pub struct ByteCounter {
    completed: AtomicU64,
}

impl ByteCounter {
    pub fn completed(&self) -> u64 {
        self.completed.load(Ordering::SeqCst)
    }

    pub fn aggregate(&self, file_bytes: u64) -> u64 {
        self.completed() + file_bytes
    }

    pub fn add(&self, bytes: u64) {
        self.completed.fetch_add(bytes, Ordering::SeqCst);
    }
}

/// Move every entry of `src` into `dest`, merging directories.
/// Files are renamed (overwriting a same-name file); used to promote
/// a validated staging tree into the instance directory.
pub async fn merge_dir(src: &Path, dest: &Path) -> std::io::Result<()> {
    let mut entries = tokio::fs::read_dir(src).await?;
    while let Some(entry) = entries.next_entry().await? {
        let from = entry.path();
        let to = dest.join(entry.file_name());
        let file_type = entry.file_type().await?;
        if file_type.is_dir() {
            tokio::fs::create_dir_all(&to).await?;
            Box::pin(merge_dir(&from, &to)).await?;
        } else {
            if to.exists() {
                tokio::fs::remove_file(&to).await?;
            }
            tokio::fs::rename(&from, &to).await?;
        }
    }
    Ok(())
}

/// Promote a validated staging `.minecraft` tree into the
/// instance's `.minecraft` directory as a single step.
///
/// Before merging, the destination directory of the version
/// being installed (`versions/<version_id>`, including its
/// natives directory) is removed, so a file the new version no
/// longer ships — a renamed native, a dropped library — cannot
/// survive a reinstall or downgrade. Only that version
/// directory is removed: saves, configs, mods and everything
/// else under the instance directory are untouched. Callers
/// record this as one job stage ("Instalando arquivos") before
/// calling it, so the promotion is a single step in the job.
pub async fn promote_staging(
    src_mc: &Path,
    target_mc: &Path,
    version_id: &str,
) -> std::io::Result<()> {
    let version_dir = target_mc.join("versions").join(version_id);
    if version_dir.exists() {
        tokio::fs::remove_dir_all(&version_dir).await?;
    }
    merge_dir(src_mc, target_mc).await
}
