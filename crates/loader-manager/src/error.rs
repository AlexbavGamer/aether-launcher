//! Errors from loader adapters and profile handling.
//!
//! Every failure carries enough context for the UI to show an
//! actionable message.

use thiserror::Error;

/// Errors from the loader manager.
#[derive(Debug, Error)]
pub enum LoaderError {
    #[error("network error fetching {url}: {message}")]
    Network { url: String, message: String },

    #[error("unexpected HTTP status {status} fetching {url}")]
    Http { url: String, status: u16 },

    #[error("loader version not found: {0}")]
    NotFound(String),

    #[error("invalid loader metadata: {0}")]
    Parse(String),

    #[error("invalid loader profile: {0}")]
    Validation(String),

    #[error("unsupported combination: {0}")]
    Unsupported(String),

    #[error("I/O error: {0}")]
    Io(String),
}

impl From<std::io::Error> for LoaderError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err.to_string())
    }
}

impl From<serde_json::Error> for LoaderError {
    fn from(err: serde_json::Error) -> Self {
        Self::Parse(err.to_string())
    }
}

impl LoaderError {
    /// Short machine-readable code used by the frontend to pick a
    /// message.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Network { .. } => "network",
            Self::Http { .. } => "http",
            Self::NotFound(_) => "loader_not_found",
            Self::Parse(_) => "loader_parse",
            Self::Validation(_) => "loader_validation",
            Self::Unsupported(_) => "loader_unsupported",
            Self::Io(_) => "io",
        }
    }
}

pub type Result<T> = std::result::Result<T, LoaderError>;
