use thiserror::Error;

/// Domain errors. Every variant carries enough context for the UI to
/// show an actionable message; none of them leaks secrets or tokens.
#[derive(Debug, Error)]
pub enum LauncherError {
    #[error("validation failed: {0}")]
    Validation(String),

    #[error("instance not found: {0}")]
    InstanceNotFound(String),

    #[error("instance already exists: {0}")]
    InstanceAlreadyExists(String),

    #[error("job not found: {0}")]
    JobNotFound(String),

    #[error("job cannot be cancelled in state {0}")]
    JobNotCancellable(String),

    #[error("storage error: {0}")]
    Storage(String),

    #[error("configuration error: {0}")]
    Config(String),

    #[error("I/O error: {0}")]
    Io(String),

    #[error("operation failed: {0}")]
    Operation(String),

    /// No runtime managed by the launcher satisfies the required
    /// Java major version. The launch flow treats this as "needs
    /// download" (it fetches the Mojang runtime for the version);
    /// anything else is a hard failure, not a download trigger.
    #[error("no managed Java runtime for Java {major} is installed")]
    JavaRuntimeMissing { major: u32 },
}

impl LauncherError {
    pub fn validation(message: impl Into<String>) -> Self {
        Self::Validation(message.into())
    }

    /// Short machine-readable code used by the frontend to pick a message.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Validation(_) => "validation",
            Self::InstanceNotFound(_) => "instance_not_found",
            Self::InstanceAlreadyExists(_) => "instance_already_exists",
            Self::JobNotFound(_) => "job_not_found",
            Self::JobNotCancellable(_) => "job_not_cancellable",
            Self::Storage(_) => "storage",
            Self::Config(_) => "config",
            Self::Io(_) => "io",
            Self::Operation(_) => "operation",
            Self::JavaRuntimeMissing { .. } => "java_runtime_missing",
        }
    }
}

impl From<std::io::Error> for LauncherError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err.to_string())
    }
}

impl From<serde_json::Error> for LauncherError {
    fn from(err: serde_json::Error) -> Self {
        Self::Config(format!("invalid JSON: {err}"))
    }
}

pub type Result<T> = std::result::Result<T, LauncherError>;
