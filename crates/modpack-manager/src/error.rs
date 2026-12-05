//! Errors from modpack parsing, validation, import and export.
//!
//! Every failure carries enough context for the UI to show an
//! actionable message. `Unavailable` is not a hard failure: it
//! describes files a manifest references that could not be
//! resolved (no provider key, a removed file, a failed download
//! URL) — the import can still continue with the files it has,
//! and the user is told exactly which files are missing.

use thiserror::Error;

/// Errors from the modpack manager.
#[derive(Debug, Error)]
pub enum ModpackError {
    #[error("invalid modpack archive: {0}")]
    InvalidZip(String),

    #[error("invalid modpack manifest: {0}")]
    Manifest(String),

    #[error("unsupported modpack: {0}")]
    Unsupported(String),

    #[error("modpack validation failed: {0}")]
    Validation(String),

    #[error("invalid share code: {0}")]
    ShareCode(String),

    #[error("provider error ({provider}): {message}")]
    Provider { provider: String, message: String },

    #[error("provider not configured: {0}")]
    NotConfigured(String),

    #[error("modpack not found: {0}")]
    NotFound(String),

    #[error("network error ({provider}) fetching {url}: {message}")]
    Network {
        provider: String,
        url: String,
        message: String,
    },

    #[error("unexpected HTTP status {status} ({provider}) fetching {url}")]
    Http {
        provider: String,
        url: String,
        status: u16,
    },

    #[error("I/O error: {0}")]
    Io(String),
}

impl From<std::io::Error> for ModpackError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err.to_string())
    }
}

impl From<serde_json::Error> for ModpackError {
    fn from(err: serde_json::Error) -> Self {
        Self::Manifest(err.to_string())
    }
}

impl ModpackError {
    /// Short machine-readable code used by the frontend to pick a
    /// message (e.g. to render the "provider not configured"
    /// state instead of a generic error).
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidZip(_) => "modpack_invalid_zip",
            Self::Manifest(_) => "modpack_manifest",
            Self::Unsupported(_) => "modpack_unsupported",
            Self::Validation(_) => "modpack_validation",
            Self::ShareCode(_) => "modpack_share_code",
            Self::Provider { .. } => "provider_error",
            Self::NotConfigured(_) => "provider_not_configured",
            Self::NotFound(_) => "modpack_not_found",
            Self::Network { .. } => "network",
            Self::Http { .. } => "http",
            Self::Io(_) => "io",
        }
    }
}

pub type Result<T> = std::result::Result<T, ModpackError>;
