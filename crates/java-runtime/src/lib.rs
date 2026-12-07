//! Download and management of Mojang Java runtimes.
//!
//! The official Minecraft launcher ships its own Java runtimes,
//! published through a public index on the same host as the
//! version manifest:
//! `https://launchermeta.mojang.com/v1/products/java-runtime/2ec0cc96c44e5a76b9c8b7c39df7210883d12871/all.json`
//! (verified against the live index; the per-release manifests
//! live on `piston-meta.mojang.com` and the files on
//! `piston-data.mojang.com`). Stratus downloads the runtime a
//! Minecraft version asks for (`javaVersion.component`, e.g.
//! `java-runtime-gamma` for Java 17) instead of requiring the
//! user to install a JDK by hand.
//!
//! Layout: `<data-root>/java/<component>/<version>/`, e.g.
//! `<data-root>/java/java-runtime-gamma/17.0.2/`. Files are
//! SHA-1/size verified by `download-manager`, the `raw` variant
//! is preferred (no decompression), `lzma` is decompressed with
//! `liblzma` when a file has no raw variant, symlinks from the
//! manifest are recreated inside the runtime directory, and the
//! executable bit is set on Unix. See [`JavaRuntimeManager`].

pub mod index;
pub mod manager;

pub use index::{
    DownloadInfo, FileKind, RuntimeFileEntry, RuntimeIndex, RuntimeManifest, RuntimeRelease,
    component_for_major, platform_key, version_name_major,
};
pub use manager::{
    INDEX_CACHE_TTL, InstalledRuntime, JAVA_RUNTIME_INDEX_URL, JavaRuntimeManager,
    java_executable_path, runtimes_dir,
};
use thiserror::Error;

/// Errors from Java runtime download and management. No `unwrap()`
/// on external data: every failure is a value of this enum.
#[derive(Debug, Error)]
pub enum JavaRuntimeError {
    #[error("network error fetching {url}: {message}")]
    Network { url: String, message: String },

    #[error("unexpected HTTP status {status} fetching {url}")]
    Http { url: String, status: u16 },

    #[error("invalid java runtime index or manifest: {0}")]
    Parse(String),

    #[error("no suitable java runtime: {0}")]
    NotAvailable(String),

    #[error("download failed: {0}")]
    Download(#[from] download_manager::DownloadError),

    #[error("I/O error: {0}")]
    Io(String),

    #[error("cancelled: {0}")]
    Cancelled(String),

    #[error("lzma decompression failed: {0}")]
    Lzma(String),
}

pub type Result<T> = std::result::Result<T, JavaRuntimeError>;
