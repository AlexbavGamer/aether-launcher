use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::jobs::{Job, JobProgress, JobState};

/// Event names published over Tauri IPC (docs/08). Every event carries
/// a `job_id` or `instance_id`, a timestamp, and a typed payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StratusEvent {
    JobCreated,
    JobProgress,
    JobStageChanged,
    JobCompleted,
    JobFailed,
    JobCancelled,
    InstanceChanged,
    GameLog,
    GameExited,
}

impl StratusEvent {
    pub fn name(&self) -> &'static str {
        match self {
            Self::JobCreated => "job-created",
            Self::JobProgress => "job-progress",
            Self::JobStageChanged => "job-stage-changed",
            Self::JobCompleted => "job-completed",
            Self::JobFailed => "job-failed",
            Self::JobCancelled => "job-cancelled",
            Self::InstanceChanged => "instance-changed",
            Self::GameLog => "game-log",
            Self::GameExited => "game-exited",
        }
    }

    pub fn for_job_state(state: JobState) -> Self {
        match state {
            JobState::Completed => Self::JobCompleted,
            JobState::Failed => Self::JobFailed,
            JobState::Cancelled => Self::JobCancelled,
            _ => Self::JobProgress,
        }
    }
}

/// Typed payload for every event. The frontend switches on `event`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "kebab-case")]
pub enum EventPayload {
    JobCreated {
        job: Job,
        timestamp: DateTime<Utc>,
    },
    JobProgress {
        job_id: Uuid,
        #[serde(skip_serializing_if = "Option::is_none")]
        instance_id: Option<Uuid>,
        progress: JobProgress,
        timestamp: DateTime<Utc>,
    },
    JobStageChanged {
        job_id: Uuid,
        #[serde(skip_serializing_if = "Option::is_none")]
        instance_id: Option<Uuid>,
        stage: String,
        timestamp: DateTime<Utc>,
    },
    JobCompleted {
        job: Job,
        timestamp: DateTime<Utc>,
    },
    JobFailed {
        job: Job,
        timestamp: DateTime<Utc>,
    },
    JobCancelled {
        job: Job,
        timestamp: DateTime<Utc>,
    },
    InstanceChanged {
        instance_id: Uuid,
        change: InstanceChange,
        timestamp: DateTime<Utc>,
    },
    /// One line of the running game's stdout (`stdout`) or stderr
    /// (`stderr`). Lines are emitted as they arrive; the game may
    /// log secrets of its own, so the frontend never persists them
    /// beyond the session log buffer.
    GameLog {
        instance_id: Uuid,
        #[serde(skip_serializing_if = "Option::is_none")]
        job_id: Option<Uuid>,
        stream: String,
        line: String,
        timestamp: DateTime<Utc>,
    },
    /// The game process ended. `exit_code` is `None` when the
    /// process was terminated by a signal instead of exiting.
    GameExited {
        instance_id: Uuid,
        #[serde(skip_serializing_if = "Option::is_none")]
        job_id: Option<Uuid>,
        exit_code: Option<i32>,
        timestamp: DateTime<Utc>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstanceChange {
    Created,
    Renamed,
    Deleted,
    Updated,
    Installed,
    InstallFailed,
    /// Phase 5: a loader finished installing on the instance.
    LoaderInstalled,
    /// Phase 5: a loader install failed (or needs the official
    /// installer — see `loader-manager`).
    LoaderInstallFailed,
}

impl EventPayload {
    pub fn job_created(job: Job) -> (StratusEvent, Self) {
        (
            StratusEvent::JobCreated,
            Self::JobCreated {
                job,
                timestamp: Utc::now(),
            },
        )
    }

    pub fn instance_changed(instance_id: Uuid, change: InstanceChange) -> (StratusEvent, Self) {
        (
            StratusEvent::InstanceChanged,
            Self::InstanceChanged {
                instance_id,
                change,
                timestamp: Utc::now(),
            },
        )
    }

    pub fn game_log(
        instance_id: Uuid,
        job_id: Option<Uuid>,
        stream: &str,
        line: &str,
    ) -> (StratusEvent, Self) {
        (
            StratusEvent::GameLog,
            Self::GameLog {
                instance_id,
                job_id,
                stream: stream.to_string(),
                line: line.to_string(),
                timestamp: Utc::now(),
            },
        )
    }

    pub fn game_exited(
        instance_id: Uuid,
        job_id: Option<Uuid>,
        exit_code: Option<i32>,
    ) -> (StratusEvent, Self) {
        (
            StratusEvent::GameExited,
            Self::GameExited {
                instance_id,
                job_id,
                exit_code,
                timestamp: Utc::now(),
            },
        )
    }

    pub fn job_terminal(job: Job) -> (StratusEvent, Self) {
        let timestamp = Utc::now();
        match job.state {
            JobState::Completed => (
                StratusEvent::JobCompleted,
                Self::JobCompleted { job, timestamp },
            ),
            JobState::Failed => (StratusEvent::JobFailed, Self::JobFailed { job, timestamp }),
            JobState::Cancelled => (
                StratusEvent::JobCancelled,
                Self::JobCancelled { job, timestamp },
            ),
            _ => (
                StratusEvent::JobProgress,
                Self::JobProgress {
                    job_id: job.id,
                    instance_id: job.instance_id,
                    progress: job.progress.clone().unwrap_or(JobProgress {
                        current: 0,
                        total: None,
                        unit: None,
                        stage: None,
                    }),
                    timestamp,
                },
            ),
        }
    }
}
