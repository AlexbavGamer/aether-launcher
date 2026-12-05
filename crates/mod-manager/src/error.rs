//! Errors for local content management (docs/11, Fase 7).
//!
//! Every variant carries enough context for the UI to show an
//! actionable message. Paths of files the user picked are echoed
//! back (they are the user's own files); no token or secret ever
//! appears here.

use launcher_core::LauncherError;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ModError {
    #[error("validation failed: {0}")]
    Validation(String),

    #[error("content not found: {0}")]
    NotFound(String),

    #[error("I/O error: {0}")]
    Io(String),

    #[error("invalid archive: {0}")]
    InvalidArchive(String),

    #[error("operation failed: {0}")]
    Operation(String),
}

impl ModError {
    pub fn validation(message: impl Into<String>) -> Self {
        Self::Validation(message.into())
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::NotFound(message.into())
    }

    /// Short machine-readable code, mirroring `LauncherError::code`.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Validation(_) => "validation",
            Self::NotFound(_) => "not_found",
            Self::Io(_) => "io",
            Self::InvalidArchive(_) => "invalid_archive",
            Self::Operation(_) => "operation",
        }
    }
}

impl From<std::io::Error> for ModError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err.to_string())
    }
}

impl From<zip::result::ZipError> for ModError {
    fn from(err: zip::result::ZipError) -> Self {
        Self::InvalidArchive(err.to_string())
    }
}

impl From<ModError> for LauncherError {
    fn from(err: ModError) -> Self {
        match err {
            ModError::Validation(msg) => LauncherError::Validation(msg),
            ModError::NotFound(msg) => LauncherError::Operation(format!("not found: {msg}")),
            ModError::Io(msg) => LauncherError::Io(msg),
            ModError::InvalidArchive(msg) => LauncherError::Validation(msg),
            ModError::Operation(msg) => LauncherError::Operation(msg),
        }
    }
}

pub type Result<T> = std::result::Result<T, ModError>;
