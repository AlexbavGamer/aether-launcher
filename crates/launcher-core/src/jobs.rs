use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// What a job is doing. Phase 1 only creates jobs for instance
/// creation; later phases add install / download / launch kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobType {
    CreateInstance,
    DeleteInstance,
    InstallGame,
    /// Phase 5: install a mod loader (Fabric/Quilt/Forge/NeoForge)
    /// on top of an already installed Vanilla instance.
    InstallLoader,
    /// Phase 6: import a modpack (ZIP or provider version) into a
    /// new instance — Vanilla install + loader install + the
    /// pack's files and overrides.
    InstallModpack,
    Download,
    Launch,
    /// Update installed mods of an instance to their newest
    /// compatible versions (mod updater).
    UpdateMods,
}

impl JobType {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::CreateInstance => "create_instance",
            Self::DeleteInstance => "delete_instance",
            Self::InstallGame => "install_game",
            Self::InstallLoader => "install_loader",
            Self::InstallModpack => "install_modpack",
            Self::Download => "download",
            Self::Launch => "launch",
            Self::UpdateMods => "update_mods",
        }
    }

    /// Parse the string stored in SQLite. `None` for an unknown
    /// value — the storage layer must fail loudly on it (audit
    /// P-6) instead of silently relabelling the job.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "create_instance" => Some(Self::CreateInstance),
            "delete_instance" => Some(Self::DeleteInstance),
            "install_game" => Some(Self::InstallGame),
            "install_loader" => Some(Self::InstallLoader),
            "install_modpack" => Some(Self::InstallModpack),
            "download" => Some(Self::Download),
            "launch" => Some(Self::Launch),
            "update_mods" => Some(Self::UpdateMods),
            _ => None,
        }
    }
}

/// Lifecycle state of a long-running operation (docs/02).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Queued,
    Running,
    Cancelling,
    Completed,
    Failed,
    Cancelled,
}

impl JobState {
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }

    pub fn can_cancel(&self) -> bool {
        matches!(self, Self::Queued | Self::Running)
    }

    /// Parse the string stored in SQLite. `None` for an unknown
    /// value — the storage layer must fail loudly on it (audit
    /// P-6) instead of silently relabelling the job.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "queued" => Some(Self::Queued),
            "running" => Some(Self::Running),
            "cancelling" => Some(Self::Cancelling),
            "completed" => Some(Self::Completed),
            "failed" => Some(Self::Failed),
            "cancelled" => Some(Self::Cancelled),
            _ => None,
        }
    }
}

/// Structured error attached to a failed job, so the UI can show more
/// than a bare string.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobError {
    pub code: String,
    pub message: String,
}

/// Optional progress: `current`/`total` are in the unit named by
/// `unit` (bytes, files, …). `None` means indeterminate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobProgress {
    pub current: u64,
    pub total: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
}

impl JobProgress {
    pub fn percent(&self) -> Option<f64> {
        self.total
            .filter(|total| *total > 0)
            .map(|total| (self.current as f64 / total as f64) * 100.0)
    }
}

/// A long-running operation. Persisted in SQLite (`download_jobs`)
/// and mirrored in memory by the job manager.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Job {
    pub id: Uuid,
    #[serde(rename = "type")]
    pub kind: JobType,
    pub state: JobState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<JobProgress>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<JobError>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Backwards-compatible alias used by the planning docs.
pub type JobKind = JobType;

impl Job {
    pub fn new(kind: JobType, instance_id: Option<Uuid>, label: Option<String>) -> Self {
        let now = Utc::now();
        Self {
            id: Uuid::new_v4(),
            kind,
            state: JobState::Queued,
            instance_id,
            label,
            progress: None,
            error: None,
            created_at: now,
            updated_at: now,
        }
    }

    pub fn touch(&mut self) {
        self.updated_at = Utc::now();
    }
}
