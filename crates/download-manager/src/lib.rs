//! Resumable, hash-verified downloads.
//!
//! Behaviour (docs/05):
//! - A destination that already exists with the expected size and
//!   SHA-1 is not downloaded again (shared cache by content).
//! - A partial `.part` file is resumed with `Range` when the server
//!   answers 206; otherwise the download restarts from zero.
//! - Transient failures (network errors, 5xx, 429) are retried up to
//!   `max_retries` with exponential backoff; 4xx (other than 429)
//!   and hash/size mismatches fail immediately.
//! - Files are written to `<dest>.part` and renamed atomically only
//!   after validation, so a failed download never leaves a file that
//!   looks complete.
//! - Progress is reported through a callback; cancellation is
//!   cooperative via an `AtomicBool` the caller flips.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use reqwest::redirect::Policy;
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use thiserror::Error;
use tokio::io::AsyncWriteExt;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tracing::{debug, info, warn};

/// Errors from a download.
#[derive(Debug, Error)]
pub enum DownloadError {
    #[error("network error downloading {url}: {message}")]
    Network { url: String, message: String },

    #[error("unexpected HTTP status {status} downloading {url}")]
    Http { url: String, status: u16 },

    #[error("download cancelled: {0}")]
    Cancelled(String),

    #[error("hash mismatch for {url}: expected sha1 {expected}, got {actual}")]
    HashMismatch {
        url: String,
        expected: String,
        actual: String,
    },

    #[error("size mismatch for {url}: expected {expected} bytes, got {actual}")]
    SizeMismatch {
        url: String,
        expected: u64,
        actual: u64,
    },

    #[error("download of {url} exceeds the size limit of {limit} bytes")]
    TooLarge { url: String, limit: u64 },

    #[error("I/O error downloading {url}: {message}")]
    Io { url: String, message: String },

    #[error("invalid download url: {0}")]
    Url(String),
}

pub type Result<T> = std::result::Result<T, DownloadError>;

/// What to download and where it must end up.
#[derive(Debug, Clone)]
pub struct DownloadRequest {
    pub url: String,
    pub destination: PathBuf,
    /// Expected SHA-1 hex digest, when the metadata provides one.
    pub expected_sha1: Option<String>,
    /// Expected size in bytes, when the metadata provides one.
    pub expected_size: Option<u64>,
}

/// Progress of one download, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DownloadProgress {
    pub downloaded: u64,
    pub total: Option<u64>,
}

/// Outcome of a download call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadOutcome {
    /// Bytes were fetched (or resumed and finished) in this call.
    Downloaded,
    /// The destination already existed with matching hash/size.
    AlreadyCached,
}

/// Absolute cap for a download with no expected size: 2 GiB.
/// Downloads with an expected size are capped by that size
/// instead (see `download_once`).
pub const MAX_DOWNLOAD_BYTES_WITHOUT_EXPECTED_SIZE: u64 = 2 << 30;

/// Redirect policy: never follow a redirect to a non-HTTPS URL.
/// The default reqwest policy follows up to 10 redirects,
/// including https→http downgrades; the SHA-1 check mitigates
/// that for hashed files, but not for unhashed responses. With
/// `allow_insecure`, an `http://` loopback redirect is still
/// followed so local fixture servers keep working in tests.
fn redirect_policy(allow_insecure: bool) -> Policy {
    Policy::custom(move |attempt| {
        let url = attempt.url();
        if url.scheme() == "https" {
            return attempt.follow();
        }
        if allow_insecure
            && url.scheme() == "http"
            && matches!(
                url.host_str(),
                Some("127.0.0.1") | Some("localhost") | Some("[::1]")
            )
        {
            return attempt.follow();
        }
        attempt.stop()
    })
}

/// Live limits for downloads, read from the app config
/// (`concurrent_downloads`, `speed_limit_kbps`) and applied
/// without a restart: `update_config` calls `set_global_limits`
/// after a save, and every `DownloadManager` reads the shared
/// instance (see `global_limits`).
///
/// Concurrency is a semaphore shared by ALL download managers in
/// the process — each installer builds its own manager, so a
/// per-manager semaphore would limit nothing. Replacing the limit
/// swaps in a fresh semaphore; downloads already running keep the
/// permits they hold on the old one.
#[derive(Debug)]
pub struct DownloadLimits {
    state: RwLock<LimitsState>,
}

#[derive(Debug)]
struct LimitsState {
    semaphore: Arc<Semaphore>,
    concurrent: u32,
    /// Bytes per second, or `None` for unlimited. A configured
    /// `0` is treated as unlimited (defensive: the Settings UI
    /// sends empty for "no limit", and 0 KB/s could never
    /// complete a download).
    speed_limit_bps: Option<u64>,
}

impl DownloadLimits {
    /// Defaults match `AppConfig::default` (4 concurrent, no
    /// speed limit). `concurrent` is clamped to at least 1.
    pub fn new(concurrent_downloads: u32, speed_limit_kbps: Option<u64>) -> Self {
        Self {
            state: RwLock::new(LimitsState::from_values(
                concurrent_downloads,
                speed_limit_kbps,
            )),
        }
    }

    /// Replace both limits. In-flight downloads keep running
    /// under the old semaphore/speed; new downloads use these.
    pub fn set(&self, concurrent_downloads: u32, speed_limit_kbps: Option<u64>) {
        if let Ok(mut state) = self.state.write() {
            *state = LimitsState::from_values(concurrent_downloads, speed_limit_kbps);
        }
    }

    /// The configured concurrency (for tests/diagnostics).
    pub fn concurrent(&self) -> u32 {
        self.state.read().map(|s| s.concurrent).unwrap_or(4)
    }

    /// Speed limit in bytes per second, or `None`.
    pub fn speed_limit_bps(&self) -> Option<u64> {
        self.state.read().ok().and_then(|s| s.speed_limit_bps)
    }

    /// Wait for a download slot. The permit is held for the whole
    /// download (retries included) and released on drop.
    pub async fn acquire(&self) -> OwnedSemaphorePermit {
        let semaphore = self
            .state
            .read()
            .map(|s| Arc::clone(&s.semaphore))
            .unwrap_or_else(|e| Arc::clone(&e.into_inner().semaphore));
        semaphore
            .acquire_owned()
            .await
            .expect("download semaphore is never closed")
    }

    /// Non-blocking slot check, for tests.
    #[cfg(test)]
    fn try_acquire(&self) -> Option<OwnedSemaphorePermit> {
        let semaphore = self
            .state
            .read()
            .map(|s| Arc::clone(&s.semaphore))
            .unwrap_or_else(|e| Arc::clone(&e.into_inner().semaphore));
        semaphore.try_acquire_owned().ok()
    }
}

impl LimitsState {
    fn from_values(concurrent_downloads: u32, speed_limit_kbps: Option<u64>) -> Self {
        let concurrent = concurrent_downloads.max(1);
        Self {
            semaphore: Arc::new(Semaphore::new(concurrent as usize)),
            concurrent,
            speed_limit_bps: speed_limit_kbps
                .filter(|&kbps| kbps > 0)
                .map(|kbps| kbps.saturating_mul(1024)),
        }
    }
}

/// The process-wide limits. `DownloadManager::new` uses these;
/// tests inject their own instance with `with_limits` instead.
static GLOBAL_LIMITS: OnceLock<Arc<DownloadLimits>> = OnceLock::new();

pub fn global_limits() -> Arc<DownloadLimits> {
    Arc::clone(GLOBAL_LIMITS.get_or_init(|| Arc::new(DownloadLimits::new(4, None))))
}

/// Apply the config's download limits process-wide (called at
/// startup and by `update_config` after a save).
pub fn set_global_limits(concurrent_downloads: u32, speed_limit_kbps: Option<u64>) {
    global_limits().set(concurrent_downloads, speed_limit_kbps);
}

/// Per-download speed throttle: keeps the average rate at or
/// below the configured bytes/second by sleeping the difference
/// after each chunk. The math lives in `delay_for` so it is
/// unit-testable without sleeping.
struct RateLimiter {
    limit_bps: u64,
    start: Instant,
    bytes: u64,
}

impl RateLimiter {
    fn new(limit_bps: u64) -> Self {
        Self {
            limit_bps,
            start: Instant::now(),
            bytes: 0,
        }
    }

    /// How long to sleep after `bytes` more bytes, given the
    /// current time — the time needed for `self.bytes + bytes`
    /// at `limit_bps`, minus what has already elapsed.
    fn delay_for(&self, bytes: u64, now: Instant) -> Duration {
        let total = self.bytes.saturating_add(bytes);
        let expected = Duration::from_secs_f64(total as f64 / self.limit_bps as f64);
        expected.saturating_sub(now.duration_since(self.start))
    }

    async fn throttle(&mut self, bytes: u64) {
        let delay = self.delay_for(bytes, Instant::now());
        self.bytes += bytes;
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
    }
}

/// A download client. Cheap to clone; the underlying reqwest client
/// is shared.
#[derive(Debug, Clone)]
pub struct DownloadManager {
    client: Client,
    max_retries: u32,
    /// Allow `http://` loopback URLs. Only used by tests against a
    /// local fixture server; production URLs are always HTTPS.
    allow_insecure: bool,
    /// Live download limits (concurrency + speed). Production
    /// managers share the process-wide instance; tests inject
    /// their own with `with_limits`.
    limits: Arc<DownloadLimits>,
}

impl Default for DownloadManager {
    fn default() -> Self {
        Self::new()
    }
}

impl DownloadManager {
    /// Production constructor: HTTPS only, 1 initial attempt +
    /// 3 retries (4 attempts in total, A-2).
    /// Infallible: if the HTTP client cannot be built with the
    /// custom configuration, a default client is used instead.
    pub fn new() -> Self {
        Self::with_options(3, false)
    }

    /// Test constructor. `max_retries` counts retries *after* the
    /// first attempt, so `max_retries = 3` means up to 4 attempts
    /// in total (A-2). `allow_insecure` permits `http://` loopback
    /// URLs for a local fixture server.
    pub fn with_options(max_retries: u32, allow_insecure: bool) -> Self {
        let client = Client::builder()
            .user_agent("StratusLauncher/0.1.0")
            .timeout(Duration::from_secs(120))
            .redirect(redirect_policy(allow_insecure))
            .build()
            .unwrap_or_else(|_| Client::new());
        Self {
            client,
            max_retries,
            allow_insecure,
            limits: global_limits(),
        }
    }

    /// Test override: use these limits instead of the
    /// process-wide ones, so tests can assert throttling and
    /// serialisation without mutating global state.
    pub fn with_limits(mut self, limits: Arc<DownloadLimits>) -> Self {
        self.limits = limits;
        self
    }

    fn check_url(&self, url: &str) -> Result<()> {
        if url.starts_with("https://") {
            return Ok(());
        }
        if self.allow_insecure
            && (url.starts_with("http://127.0.0.1")
                || url.starts_with("http://localhost")
                || url.starts_with("http://[::1]"))
        {
            return Ok(());
        }
        Err(DownloadError::Url(format!("refusing non-HTTPS url: {url}")))
    }

    /// Download one file, honouring the cache / resume / retry rules
    /// above. `on_progress` is called with the running byte count;
    /// `cancel` is checked between chunks.
    pub async fn download(
        &self,
        request: &DownloadRequest,
        mut on_progress: impl FnMut(DownloadProgress),
        cancel: &AtomicBool,
    ) -> Result<DownloadOutcome> {
        self.check_url(&request.url)?;
        if let Some(parent) = request.destination.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| DownloadError::Io {
                    url: request.url.clone(),
                    message: e.to_string(),
                })?;
        }
        // Cache hit: destination already valid.
        if verify_file(
            &request.destination,
            request.expected_sha1.as_deref(),
            request.expected_size,
        )
        .await
        .unwrap_or(false)
        {
            debug!(url = %request.url, "destination already valid, skipping download");
            if let Some(total) = request.expected_size {
                on_progress(DownloadProgress {
                    downloaded: total,
                    total: Some(total),
                });
            }
            return Ok(DownloadOutcome::AlreadyCached);
        }

        let mut attempt: u32 = 0;
        // One concurrency slot per download, held for the whole
        // attempt loop (retries included). Cache hits above return
        // before this, so they never occupy a slot.
        let _permit = self.limits.acquire().await;
        loop {
            attempt += 1;
            match self.download_once(request, &mut on_progress, cancel).await {
                Ok(outcome) => return Ok(outcome),
                Err(err) => {
                    if cancel.load(Ordering::SeqCst) {
                        return Err(DownloadError::Cancelled(request.url.clone()));
                    }
                    if !is_retryable(&err) || attempt > self.max_retries {
                        return Err(err);
                    }
                    let backoff = Duration::from_millis(500 * 2u64.pow(attempt - 1));
                    warn!(url = %request.url, attempt, "download failed, retrying in {backoff:?}: {err}");
                    tokio::time::sleep(backoff).await;
                }
            }
        }
    }

    async fn download_once(
        &self,
        request: &DownloadRequest,
        on_progress: &mut impl FnMut(DownloadProgress),
        cancel: &AtomicBool,
    ) -> Result<DownloadOutcome> {
        let part_path = part_path(&request.destination);
        let existing = tokio::fs::metadata(&part_path)
            .await
            .map(|m| m.len())
            .unwrap_or(0);

        let mut req = self.client.get(&request.url);
        if existing > 0 {
            req = req.header("Range", format!("bytes={existing}-"));
        }
        let response = req.send().await.map_err(|e| DownloadError::Network {
            url: request.url.clone(),
            message: e.to_string(),
        })?;
        let status = response.status();
        if status == StatusCode::NOT_FOUND {
            return Err(DownloadError::Http {
                url: request.url.clone(),
                status: 404,
            });
        }
        if status == StatusCode::RANGE_NOT_SATISFIABLE {
            // Stale partial file (e.g. remote file shrank): restart.
            let _ = tokio::fs::remove_file(&part_path).await;
            return Err(DownloadError::Network {
                url: request.url.clone(),
                message: "range not satisfiable, restarting".to_string(),
            });
        }
        if status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error() {
            return Err(DownloadError::Http {
                url: request.url.clone(),
                status: status.as_u16(),
            });
        }
        if !status.is_success() {
            return Err(DownloadError::Http {
                url: request.url.clone(),
                status: status.as_u16(),
            });
        }
        let resumed = status == StatusCode::PARTIAL_CONTENT;
        let start = if resumed { existing } else { 0 };
        if !resumed && existing > 0 {
            // Server ignored Range: restart from zero.
            let _ = tokio::fs::remove_file(&part_path).await;
        }
        let content_length = response.content_length();
        let total = request
            .expected_size
            .or_else(|| content_length.map(|len| len + start));
        // Fail fast when the server announces more than the
        // absolute cap for a download with no expected size,
        // instead of streaming it all first.
        if request.expected_size.is_none() {
            if let Some(len) = content_length {
                if len + start > MAX_DOWNLOAD_BYTES_WITHOUT_EXPECTED_SIZE {
                    return Err(DownloadError::TooLarge {
                        url: request.url.clone(),
                        limit: MAX_DOWNLOAD_BYTES_WITHOUT_EXPECTED_SIZE,
                    });
                }
            }
        }

        let mut file = tokio::fs::OpenOptions::new()
            .create(true)
            .append(resumed)
            .write(true)
            .truncate(!resumed)
            .open(&part_path)
            .await
            .map_err(|e| DownloadError::Io {
                url: request.url.clone(),
                message: e.to_string(),
            })?;

        let mut downloaded = start;
        // A stale partial file larger than the expected size can
        // never become valid: fail now instead of resuming it.
        if let Some(expected) = request.expected_size {
            if downloaded > expected {
                let _ = tokio::fs::remove_file(&part_path).await;
                return Err(DownloadError::SizeMismatch {
                    url: request.url.clone(),
                    expected,
                    actual: downloaded,
                });
            }
        }
        on_progress(DownloadProgress { downloaded, total });
        let mut stream = response.bytes_stream();
        let mut limiter = self.limits.speed_limit_bps().map(RateLimiter::new);
        while let Some(chunk) = stream.next().await {
            if cancel.load(Ordering::SeqCst) {
                drop(file);
                return Err(DownloadError::Cancelled(request.url.clone()));
            }
            let chunk = chunk.map_err(|e| DownloadError::Network {
                url: request.url.clone(),
                message: e.to_string(),
            })?;
            file.write_all(&chunk)
                .await
                .map_err(|e| DownloadError::Io {
                    url: request.url.clone(),
                    message: e.to_string(),
                })?;
            if let Some(limiter) = limiter.as_mut() {
                limiter.throttle(chunk.len() as u64).await;
            }
            downloaded += chunk.len() as u64;
            // Abort mid-stream as soon as the download grows
            // past its expected size (or the absolute cap when
            // no size was advertised): a server that keeps
            // sending must not fill the disk before validation.
            if let Some(expected) = request.expected_size {
                if downloaded > expected {
                    drop(file);
                    let _ = tokio::fs::remove_file(&part_path).await;
                    return Err(DownloadError::SizeMismatch {
                        url: request.url.clone(),
                        expected,
                        actual: downloaded,
                    });
                }
            } else if downloaded > MAX_DOWNLOAD_BYTES_WITHOUT_EXPECTED_SIZE {
                drop(file);
                let _ = tokio::fs::remove_file(&part_path).await;
                return Err(DownloadError::TooLarge {
                    url: request.url.clone(),
                    limit: MAX_DOWNLOAD_BYTES_WITHOUT_EXPECTED_SIZE,
                });
            }
            on_progress(DownloadProgress { downloaded, total });
        }
        file.flush().await.map_err(|e| DownloadError::Io {
            url: request.url.clone(),
            message: e.to_string(),
        })?;
        drop(file);

        // Validate before promoting.
        if let Some(expected) = request.expected_size {
            if downloaded != expected {
                let _ = tokio::fs::remove_file(&part_path).await;
                return Err(DownloadError::SizeMismatch {
                    url: request.url.clone(),
                    expected,
                    actual: downloaded,
                });
            }
        }
        if let Some(expected) = &request.expected_sha1 {
            let actual = sha1_file(&part_path).await.map_err(|e| DownloadError::Io {
                url: request.url.clone(),
                message: e.to_string(),
            })?;
            if actual != *expected {
                let _ = tokio::fs::remove_file(&part_path).await;
                return Err(DownloadError::HashMismatch {
                    url: request.url.clone(),
                    expected: expected.clone(),
                    actual,
                });
            }
        }
        tokio::fs::rename(&part_path, &request.destination)
            .await
            .map_err(|e| DownloadError::Io {
                url: request.url.clone(),
                message: e.to_string(),
            })?;
        info!(url = %request.url, bytes = downloaded, "download complete");
        Ok(DownloadOutcome::Downloaded)
    }
}

fn is_retryable(err: &DownloadError) -> bool {
    match err {
        DownloadError::Network { .. } => true,
        DownloadError::Http { status, .. } => *status == 429 || *status >= 500,
        DownloadError::Cancelled(_) => false,
        DownloadError::HashMismatch { .. }
        | DownloadError::SizeMismatch { .. }
        | DownloadError::TooLarge { .. }
        | DownloadError::Url(_)
        | DownloadError::Io { .. } => false,
    }
}

fn part_path(destination: &Path) -> PathBuf {
    let mut name = destination
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(".part");
    destination.with_file_name(name)
}

/// Verify a file against an expected SHA-1 and/or size. Missing
/// file, unreadable file or mismatch all return `false` (never an
/// error), so callers can treat "not valid" as "needs download".
pub async fn verify_file(
    path: &Path,
    expected_sha1: Option<&str>,
    expected_size: Option<u64>,
) -> std::io::Result<bool> {
    let metadata = match tokio::fs::metadata(path).await {
        Ok(m) => m,
        Err(_) => return Ok(false),
    };
    if let Some(expected) = expected_size {
        if metadata.len() != expected {
            return Ok(false);
        }
    }
    if let Some(expected) = expected_sha1 {
        let actual = sha1_file(path).await?;
        if actual != expected {
            return Ok(false);
        }
    }
    Ok(true)
}

/// SHA-1 hex digest of a file, streamed so large files do not need
/// to fit in memory.
pub async fn sha1_file(path: &Path) -> std::io::Result<String> {
    let mut file = tokio::fs::File::open(path).await?;
    let mut hasher = Sha1::new();
    let mut buf = vec![0u8; 64 * 1024].into_boxed_slice();
    loop {
        use tokio::io::AsyncReadExt;
        let n = file.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    Ok(hex_encode(&digest))
}

/// Stream a file's MD5 hex digest, like `sha1_file` but for
/// providers that publish MD5 only (ATLauncher, Technic).
/// The read buffer is boxed, for the same reason as
/// `sha1_file` (see `sha1_file_future_does_not_embed_read_buffer`).
pub async fn md5_file(path: &Path) -> std::io::Result<String> {
    let mut file = tokio::fs::File::open(path).await?;
    let mut hasher = md5::Context::new();
    let mut buf = vec![0u8; 64 * 1024].into_boxed_slice();
    loop {
        use tokio::io::AsyncReadExt;
        let n = file.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        hasher.consume(&buf[..n]);
    }
    let digest = hasher.finalize();
    Ok(hex_encode(&digest.0))
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0xf) as usize] as char);
    }
    out
}

/// SHA-1 hex digest of in-memory bytes (tests and small payloads).
pub fn sha1_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha1::new();
    hasher.update(bytes);
    hex_encode(&hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tokio::io::AsyncReadExt;
    use tokio::net::TcpListener;

    /// Tiny HTTP server for tests: serves `routes` (path -> bytes),
    /// honours `Range`, and can fail the first N requests to a path
    /// with 500 to exercise retry.
    struct TestServer {
        base_url: String,
        routes: Arc<std::sync::Mutex<std::collections::HashMap<String, Vec<u8>>>>,
        fail_first: Arc<std::sync::Mutex<std::collections::HashMap<String, usize>>>,
    }

    impl TestServer {
        async fn start() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let routes = Arc::new(std::sync::Mutex::new(std::collections::HashMap::<
                String,
                Vec<u8>,
            >::new()));
            let fail_first = Arc::new(std::sync::Mutex::new(std::collections::HashMap::<
                String,
                usize,
            >::new()));
            let r = routes.clone();
            let f = fail_first.clone();
            tokio::spawn(async move {
                loop {
                    let Ok((mut socket, _)) = listener.accept().await else {
                        return;
                    };
                    let r = r.clone();
                    let f = f.clone();
                    tokio::spawn(async move {
                        let mut buf = [0u8; 8192];
                        let Ok(n) = socket.read(&mut buf).await else {
                            return;
                        };
                        let request = String::from_utf8_lossy(&buf[..n]).to_string();
                        let mut lines = request.lines();
                        let first = lines.next().unwrap_or("");
                        let path = first.split_whitespace().nth(1).unwrap_or("/").to_string();
                        let range = request
                            .lines()
                            .find_map(|l| l.strip_prefix("Range: bytes="))
                            .map(str::to_string);
                        let should_fail = {
                            let mut fails = f.lock().unwrap();
                            let remaining = fails.entry(path.clone()).or_insert(0);
                            if *remaining > 0 {
                                *remaining -= 1;
                                true
                            } else {
                                false
                            }
                        };
                        let body = r.lock().unwrap().get(&path).cloned();
                        let (status, headers, payload): (&str, String, Vec<u8>) = if should_fail {
                            ("500 Internal Server Error", String::new(), b"boom".to_vec())
                        } else if let Some(bytes) = body {
                            if let Some(range) = range {
                                let start: usize = range.trim_end_matches('-').parse().unwrap_or(0);
                                if start >= bytes.len() {
                                    (
                                        "416 Range Not Satisfiable",
                                        format!("Content-Range: bytes */{}\r\n", bytes.len()),
                                        Vec::new(),
                                    )
                                } else {
                                    (
                                        "206 Partial Content",
                                        format!(
                                            "Content-Range: bytes {}-{}/{}\r\nContent-Length: {}\r\n",
                                            start,
                                            bytes.len() - 1,
                                            bytes.len(),
                                            bytes.len() - start
                                        ),
                                        bytes[start..].to_vec(),
                                    )
                                }
                            } else {
                                (
                                    "200 OK",
                                    format!("Content-Length: {}\r\n", bytes.len()),
                                    bytes,
                                )
                            }
                        } else {
                            ("404 Not Found", String::new(), Vec::new())
                        };
                        let response =
                            format!("HTTP/1.1 {status}\r\n{headers}Connection: close\r\n\r\n");
                        let _ = socket.write_all(response.as_bytes()).await;
                        let _ = socket.write_all(&payload).await;
                    });
                }
            });
            Self {
                base_url: format!("http://127.0.0.1:{}", addr.port()),
                routes,
                fail_first,
            }
        }

        fn serve(&self, path: &str, bytes: Vec<u8>) {
            self.routes.lock().unwrap().insert(path.to_string(), bytes);
        }

        fn fail_first_n(&self, path: &str, n: usize) {
            self.fail_first.lock().unwrap().insert(path.to_string(), n);
        }
    }

    fn tmp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("stratus-download-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn download_and_cache_hit() {
        let server = TestServer::start().await;
        let payload = b"hello stratus".to_vec();
        server.serve("/file.bin", payload.clone());
        let dir = tmp_dir("cache");
        let dest = dir.join("file.bin");
        let manager = DownloadManager::with_options(3, true);
        let cancel = AtomicBool::new(false);
        let outcome = manager
            .download(
                &DownloadRequest {
                    url: format!("{}/file.bin", server.base_url),
                    destination: dest.clone(),
                    expected_sha1: Some(sha1_hex(&payload)),
                    expected_size: Some(payload.len() as u64),
                },
                |_| {},
                &cancel,
            )
            .await
            .unwrap();
        assert_eq!(outcome, DownloadOutcome::Downloaded);
        assert_eq!(std::fs::read(&dest).unwrap(), payload);
        // Second call: already cached, no network needed.
        let outcome = manager
            .download(
                &DownloadRequest {
                    url: format!("{}/file.bin", server.base_url),
                    destination: dest.clone(),
                    expected_sha1: Some(sha1_hex(&payload)),
                    expected_size: Some(payload.len() as u64),
                },
                |_| {},
                &cancel,
            )
            .await
            .unwrap();
        assert_eq!(outcome, DownloadOutcome::AlreadyCached);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn resume_from_partial_file() {
        let server = TestServer::start().await;
        let payload: Vec<u8> = (0..5000u32).map(|i| (i % 251) as u8).collect();
        server.serve("/big.bin", payload.clone());
        let dir = tmp_dir("resume");
        let dest = dir.join("big.bin");
        let part = dir.join("big.bin.part");
        std::fs::write(&part, &payload[..2000]).unwrap();
        let manager = DownloadManager::with_options(3, true);
        let cancel = AtomicBool::new(false);
        let outcome = manager
            .download(
                &DownloadRequest {
                    url: format!("{}/big.bin", server.base_url),
                    destination: dest.clone(),
                    expected_sha1: Some(sha1_hex(&payload)),
                    expected_size: Some(payload.len() as u64),
                },
                |_| {},
                &cancel,
            )
            .await
            .unwrap();
        assert_eq!(outcome, DownloadOutcome::Downloaded);
        assert_eq!(std::fs::read(&dest).unwrap(), payload);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn hash_mismatch_fails_and_removes_part() {
        let server = TestServer::start().await;
        let payload = b"real bytes".to_vec();
        server.serve("/x.bin", payload.clone());
        let dir = tmp_dir("hash");
        let dest = dir.join("x.bin");
        let manager = DownloadManager::with_options(0, true);
        let cancel = AtomicBool::new(false);
        let err = manager
            .download(
                &DownloadRequest {
                    url: format!("{}/x.bin", server.base_url),
                    destination: dest.clone(),
                    expected_sha1: Some("0".repeat(40)),
                    expected_size: Some(payload.len() as u64),
                },
                |_| {},
                &cancel,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, DownloadError::HashMismatch { .. }));
        assert!(!dest.exists());
        assert!(!dir.join("x.bin.part").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn transient_500_is_retried() {
        let server = TestServer::start().await;
        let payload = b"after retry".to_vec();
        server.serve("/retry.bin", payload.clone());
        server.fail_first_n("/retry.bin", 2);
        let dir = tmp_dir("retry");
        let dest = dir.join("retry.bin");
        let manager = DownloadManager::with_options(3, true);
        let cancel = AtomicBool::new(false);
        let outcome = manager
            .download(
                &DownloadRequest {
                    url: format!("{}/retry.bin", server.base_url),
                    destination: dest.clone(),
                    expected_sha1: Some(sha1_hex(&payload)),
                    expected_size: Some(payload.len() as u64),
                },
                |_| {},
                &cancel,
            )
            .await
            .unwrap();
        assert_eq!(outcome, DownloadOutcome::Downloaded);
        assert_eq!(std::fs::read(&dest).unwrap(), payload);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn oversize_stream_is_aborted() {
        let server = TestServer::start().await;
        let payload: Vec<u8> = (0..5000u32).map(|i| (i % 251) as u8).collect();
        server.serve("/oversize.bin", payload.clone());
        let dir = tmp_dir("oversize");
        let dest = dir.join("oversize.bin");
        let manager = DownloadManager::with_options(0, true);
        let cancel = AtomicBool::new(false);
        // The server sends 5000 bytes but only 100 are expected:
        // the stream must abort mid-download, not after it.
        let err = manager
            .download(
                &DownloadRequest {
                    url: format!("{}/oversize.bin", server.base_url),
                    destination: dest.clone(),
                    expected_sha1: None,
                    expected_size: Some(100),
                },
                |_| {},
                &cancel,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, DownloadError::SizeMismatch { .. }));
        assert!(!dest.exists());
        assert!(!dir.join("oversize.bin.part").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn not_found_is_not_retried() {
        let server = TestServer::start().await;
        let dir = tmp_dir("404");
        let dest = dir.join("missing.bin");
        let manager = DownloadManager::with_options(3, true);
        let cancel = AtomicBool::new(false);
        let err = manager
            .download(
                &DownloadRequest {
                    url: format!("{}/missing.bin", server.base_url),
                    destination: dest.clone(),
                    expected_sha1: None,
                    expected_size: None,
                },
                |_| {},
                &cancel,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, DownloadError::Http { status: 404, .. }));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sha1_hex_matches_known_value() {
        assert_eq!(sha1_hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
    }

    #[tokio::test]
    async fn md5_file_matches_known_value() {
        let dir = tmp_dir("md5");
        let path = dir.join("abc.bin");
        std::fs::write(&path, b"abc").unwrap();
        // MD5("abc") — well-known test vector.
        assert_eq!(
            md5_file(&path).await.unwrap(),
            "900150983cd24fb0d6963f7d28e17f72"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sha1_file_future_does_not_embed_read_buffer() {
        let future = sha1_file(Path::new("unused"));
        assert!(std::mem::size_of_val(&future) < 1024);
    }

    #[test]
    fn limits_clamp_and_normalize() {
        let limits = DownloadLimits::new(0, Some(0));
        assert_eq!(limits.concurrent(), 1);
        assert_eq!(limits.speed_limit_bps(), None);
        let limits = DownloadLimits::new(4, Some(100));
        assert_eq!(limits.concurrent(), 4);
        assert_eq!(limits.speed_limit_bps(), Some(102_400));
    }

    #[test]
    fn limits_acquire_respects_limit_and_set() {
        let limits = DownloadLimits::new(1, None);
        let first = limits.try_acquire().expect("first permit");
        assert!(
            limits.try_acquire().is_none(),
            "limit 1 must block a second download"
        );
        drop(first);
        assert!(limits.try_acquire().is_some());
        // Raising the limit applies to new downloads immediately.
        limits.set(2, None);
        let a = limits.try_acquire().expect("permit after raise");
        let b = limits.try_acquire().expect("second permit after raise");
        assert!(limits.try_acquire().is_none());
        drop((a, b));
    }

    #[test]
    fn rate_limiter_delay_math() {
        let start = Instant::now();
        let limiter = RateLimiter {
            limit_bps: 1024,
            start,
            bytes: 0,
        };
        // 2048 bytes at 1024 B/s should take 2 s from the start;
        // 500 ms in, ~1.5 s remain.
        let delay = limiter.delay_for(2048, start + Duration::from_millis(500));
        assert!(
            delay >= Duration::from_millis(1400) && delay <= Duration::from_millis(1600),
            "unexpected delay {delay:?}"
        );
        // Already over budget: no delay.
        let delay = limiter.delay_for(512, start + Duration::from_secs(3));
        assert_eq!(delay, Duration::ZERO);
    }

    #[tokio::test]
    async fn speed_limit_throttles_download() {
        let server = TestServer::start().await;
        let payload: Vec<u8> = (0..8192u32).map(|i| (i % 251) as u8).collect();
        server.serve("/slow.bin", payload.clone());
        let dir = tmp_dir("slow");
        let dest = dir.join("slow.bin");
        // 8 KiB at 8 KiB/s: about 1 s of streaming. The lower
        // bound is generous so a loaded machine still passes.
        let limits = Arc::new(DownloadLimits::new(4, Some(8)));
        let manager = DownloadManager::with_options(0, true).with_limits(limits);
        let cancel = AtomicBool::new(false);
        let started = Instant::now();
        let outcome = manager
            .download(
                &DownloadRequest {
                    url: format!("{}/slow.bin", server.base_url),
                    destination: dest.clone(),
                    expected_sha1: Some(sha1_hex(&payload)),
                    expected_size: Some(payload.len() as u64),
                },
                |_| {},
                &cancel,
            )
            .await
            .unwrap();
        assert_eq!(outcome, DownloadOutcome::Downloaded);
        assert!(
            started.elapsed() >= Duration::from_millis(700),
            "8 KiB at 8 KiB/s must take ~1 s, took {:?}",
            started.elapsed()
        );
        assert_eq!(std::fs::read(&dest).unwrap(), payload);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
