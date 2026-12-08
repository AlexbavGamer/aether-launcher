//! Downloading and managing Mojang Java runtimes.
//!
//! Layout (fixed by `java-manager::runtimes_dir`, same directory):
//! `<data-root>/java/<component>/<version>/`, e.g.
//! `<data-root>/java/java-runtime-gamma/17.0.2/`, with a
//! `.stratus-runtime.json` marker recording the component, version,
//! release date and manifest SHA-1. A directory only counts as an
//! installed runtime when the marker is valid and `bin/java`
//! exists, so an interrupted install is never mistaken for a
//! working runtime.
//!
//! Install flow: fetch the index (disk cache, 1 h TTL, stale
//! fallback like `version-manager`), pick the newest fully rolled
//! out release for the platform/component, fetch and SHA-1-verify
//! its manifest, download every file into a staging directory
//! (SHA-1/size verified by `download-manager`, `raw` variant
//! preferred so no decompression is needed), create directories
//! and symlinks from the manifest, set the executable bit on Unix,
//! then promote the staging directory with one rename. `lzma`
//! files are downloaded compressed (hash-checked) and decompressed
//! with `liblzma` — that crate is already in `Cargo.lock` as a
//! transitive dependency of `zip`, so no new crate version is
//! pulled in for it.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use download_manager::{DownloadManager, DownloadProgress, DownloadRequest};
use launcher_core::Platform;
use liblzma::read::XzDecoder;
use reqwest::StatusCode;
use reqwest::redirect::Policy;
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use tracing::{info, warn};

use crate::index::{
    DownloadInfo, FileKind, RuntimeFileEntry, RuntimeIndex, RuntimeManifest, component_for_major,
    validate_name, validate_relative_path, version_name_major,
};
use crate::{JavaRuntimeError, Result};

/// Official Mojang Java runtime index URL.
pub const JAVA_RUNTIME_INDEX_URL: &str = "https://launchermeta.mojang.com/v1/products/java-runtime/2ec0cc96c44e5a76b9c8b7c39df7210883d12871/all.json";

/// How long a cached index is treated as fresh (1 hour, same as
/// the version manifest cache).
pub const INDEX_CACHE_TTL: Duration = Duration::from_secs(60 * 60);

/// Largest index/manifest document accepted (the real ones are
/// ~13 KB / ~85 KB).
const MAX_JSON_BYTES: usize = 16 * 1024 * 1024;
/// Largest single decompressed `lzma` file accepted.
const MAX_DECOMPRESSED_FILE_BYTES: u64 = 512 * 1024 * 1024;
/// Largest total decompressed `lzma` output per install.
const MAX_DECOMPRESSED_TOTAL_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Marker written into every installed runtime directory.
const MARKER_FILE: &str = ".stratus-runtime.json";

/// A downloaded, ready-to-use Mojang Java runtime.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledRuntime {
    /// e.g. `"java-runtime-gamma"`.
    pub component: String,
    /// e.g. `"17.0.2"`. The directory name under the component.
    pub version: String,
    /// Release date of this runtime version, when known.
    #[serde(default)]
    pub released: String,
    /// `<data-root>/java/<component>/<version>`.
    pub path: PathBuf,
    /// `<path>/bin/java` (`java.exe` on Windows).
    pub java_executable: PathBuf,
}

impl InstalledRuntime {
    /// Java major version of this runtime, from its version name
    /// (`"17.0.2"` → 17, `"8u202"` → 8).
    pub fn version_major(&self) -> Option<u32> {
        version_name_major(&self.version)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RuntimeMarker {
    component: String,
    version: String,
    #[serde(default)]
    released: String,
    manifest_sha1: String,
}

/// Directory managed runtimes live in: `<data-root>/java`.
pub fn runtimes_dir(data_root: &Path) -> PathBuf {
    data_root.join("java")
}

/// Path of the `java` executable inside a runtime directory.
pub fn java_executable_path(runtime_dir: &Path) -> PathBuf {
    if cfg!(target_os = "windows") {
        runtime_dir.join("bin").join("java.exe")
    } else {
        runtime_dir.join("bin").join("java")
    }
}

/// Redirect policy: never follow a redirect to a non-HTTPS URL.
/// The default reqwest policy follows up to 10 redirects,
/// including https→http downgrades; the SHA-1 check mitigates
/// that for hashed manifests, but not for the index itself.
/// With `allow_insecure`, an `http://` loopback redirect is
/// still followed so local fixture servers keep working in
/// tests.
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

/// Downloads Mojang Java runtimes and tracks installed ones.
#[derive(Debug, Clone)]
pub struct JavaRuntimeManager {
    data_root: PathBuf,
    index_url: String,
    allow_insecure: bool,
    downloads: DownloadManager,
    client: reqwest::Client,
}

impl JavaRuntimeManager {
    /// Production constructor: official index URL, HTTPS only.
    pub fn new(data_root: impl Into<PathBuf>) -> Self {
        Self::with_options(
            data_root,
            JAVA_RUNTIME_INDEX_URL.to_string(),
            false,
            DownloadManager::new(),
        )
    }

    /// Test/dev constructor with a custom index URL (e.g. a local
    /// fixture server). `allow_insecure` must be true for `http://`.
    pub fn with_index_url(
        data_root: impl Into<PathBuf>,
        index_url: String,
        allow_insecure: bool,
    ) -> Self {
        let downloads = DownloadManager::with_options(3, allow_insecure);
        Self::with_options(data_root, index_url, allow_insecure, downloads)
    }

    fn with_options(
        data_root: impl Into<PathBuf>,
        index_url: String,
        allow_insecure: bool,
        downloads: DownloadManager,
    ) -> Self {
        // D-2: never follow a redirect to a non-HTTPS URL — the
        // reqwest default follows https→http downgrades, and the
        // runtime index (the root of trust for every manifest
        // hash below) is itself unhashed. Same policy as the
        // download/version/loader clients; `allow_insecure` still
        // permits `http://` loopback redirects so local fixture
        // servers keep working in tests.
        let client = reqwest::Client::builder()
            .user_agent("StratusLauncher/0.1.0")
            .timeout(Duration::from_secs(30))
            .redirect(redirect_policy(allow_insecure))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            data_root: data_root.into(),
            index_url,
            allow_insecure,
            downloads,
            client,
        }
    }

    pub fn data_root(&self) -> &Path {
        &self.data_root
    }

    pub fn runtimes_dir(&self) -> PathBuf {
        runtimes_dir(&self.data_root)
    }

    fn cache_dir(&self) -> PathBuf {
        self.data_root.join("cache")
    }

    fn index_cache_path(&self) -> PathBuf {
        self.cache_dir().join("java-runtime-index.json")
    }

    fn manifest_cache_path(&self, sha1: &str) -> PathBuf {
        self.cache_dir()
            .join("java-runtime-manifests")
            .join(format!("{sha1}.json"))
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
        Err(JavaRuntimeError::Network {
            url: url.to_string(),
            message: "refusing non-HTTPS url".to_string(),
        })
    }

    async fn get_bytes(&self, url: &str) -> Result<Vec<u8>> {
        self.check_url(url)?;
        let mut response =
            self.client
                .get(url)
                .send()
                .await
                .map_err(|e| JavaRuntimeError::Network {
                    url: url.to_string(),
                    message: e.to_string(),
                })?;
        let status = response.status();
        if status == StatusCode::NOT_FOUND {
            return Err(JavaRuntimeError::Http {
                url: url.to_string(),
                status: 404,
            });
        }
        if !status.is_success() {
            return Err(JavaRuntimeError::Http {
                url: url.to_string(),
                status: status.as_u16(),
            });
        }
        // D-3: read the body in chunks with a hard cap instead of
        // `response.bytes()`: an unbounded body would be fully
        // buffered in memory before anyone checked its size.
        if let Some(len) = response.content_length() {
            if len > MAX_JSON_BYTES as u64 {
                return Err(JavaRuntimeError::Parse(format!(
                    "response from {url} exceeds the {MAX_JSON_BYTES} byte limit"
                )));
            }
        }
        let mut body: Vec<u8> = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| JavaRuntimeError::Network {
                url: url.to_string(),
                message: e.to_string(),
            })?
        {
            if body.len() + chunk.len() > MAX_JSON_BYTES {
                return Err(JavaRuntimeError::Parse(format!(
                    "response from {url} exceeds the {MAX_JSON_BYTES} byte limit"
                )));
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    }

    /// Fetch the runtime index. A fresh cache is returned without
    /// a network call; a stale cache triggers a fetch, and on
    /// network failure the stale cache is still returned. With no
    /// cache at all, a network failure is an error.
    pub async fn fetch_index(&self) -> Result<RuntimeIndex> {
        let cache_path = self.index_cache_path();
        if let Ok(bytes) = tokio::fs::read(&cache_path).await {
            if let Ok(text) = String::from_utf8(bytes) {
                if let Ok(index) = RuntimeIndex::parse(&text, self.allow_insecure) {
                    if cache_is_fresh(&cache_path, INDEX_CACHE_TTL) {
                        return Ok(index);
                    }
                    match self.refresh_index().await {
                        Ok(fresh) => return Ok(fresh),
                        Err(err) => {
                            warn!("java runtime index refresh failed, using cached copy: {err}");
                            return Ok(index);
                        }
                    }
                }
            }
        }
        self.refresh_index().await
    }

    async fn refresh_index(&self) -> Result<RuntimeIndex> {
        let bytes = self.get_bytes(&self.index_url).await?;
        let text = String::from_utf8(bytes).map_err(|e| {
            JavaRuntimeError::Parse(format!("java runtime index is not valid UTF-8: {e}"))
        })?;
        let index = RuntimeIndex::parse(&text, self.allow_insecure)?;
        let path = self.index_cache_path();
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| JavaRuntimeError::Io(e.to_string()))?;
        }
        write_atomic(&path, text.as_bytes())
            .await
            .map_err(|e| JavaRuntimeError::Io(e.to_string()))?;
        info!("java runtime index cached");
        Ok(index)
    }

    /// Fetch, SHA-1-verify and cache the manifest of one release.
    async fn fetch_manifest(
        &self,
        release: &crate::index::RuntimeRelease,
    ) -> Result<RuntimeManifest> {
        let cache_path = self.manifest_cache_path(&release.manifest.sha1);
        if let Ok(bytes) = tokio::fs::read(&cache_path).await {
            if sha1_hex(&bytes) == release.manifest.sha1 {
                if let Ok(text) = String::from_utf8(bytes) {
                    if let Ok(manifest) = RuntimeManifest::parse(&text, self.allow_insecure) {
                        return Ok(manifest);
                    }
                }
            }
        }
        let bytes = self.get_bytes(&release.manifest.url).await?;
        if bytes.len() as u64 != release.manifest.size || sha1_hex(&bytes) != release.manifest.sha1
        {
            return Err(JavaRuntimeError::Parse(format!(
                "java runtime manifest for {} failed sha1/size verification",
                release.version.name
            )));
        }
        let text = String::from_utf8(bytes).map_err(|e| {
            JavaRuntimeError::Parse(format!("java runtime manifest is not valid UTF-8: {e}"))
        })?;
        let manifest = RuntimeManifest::parse(&text, self.allow_insecure)?;
        if let Some(parent) = cache_path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| JavaRuntimeError::Io(e.to_string()))?;
        }
        write_atomic(&cache_path, text.as_bytes())
            .await
            .map_err(|e| JavaRuntimeError::Io(e.to_string()))?;
        Ok(manifest)
    }

    /// Directory a runtime would live in. The component and
    /// version come from external data and are validated.
    pub fn runtime_dir(&self, component: &str, version: &str) -> Result<PathBuf> {
        validate_name(component, "component")?;
        validate_name(version, "version name")?;
        Ok(self.runtimes_dir().join(component).join(version))
    }

    /// Is `component`/`version` installed and valid (marker
    /// matches and `bin/java` exists)?
    pub fn is_installed(&self, component: &str, version: &str) -> bool {
        let Ok(dir) = self.runtime_dir(component, version) else {
            return false;
        };
        read_marker(&dir)
            .map(|m| m.component == component && m.version == version)
            .unwrap_or(false)
            && java_executable_path(&dir).is_file()
    }

    /// All installed runtimes (valid marker and `bin/java`
    /// present), sorted by component then newest release first.
    pub fn list_runtimes(&self) -> Vec<InstalledRuntime> {
        let mut out = Vec::new();
        let root = self.runtimes_dir();
        let Ok(components) = std::fs::read_dir(&root) else {
            return out;
        };
        for component in components.flatten() {
            let component_path = component.path();
            if !component_path.is_dir() {
                continue;
            }
            let Some(component_name) = component.file_name().to_str().map(str::to_string) else {
                continue;
            };
            let Ok(versions) = std::fs::read_dir(&component_path) else {
                continue;
            };
            for version in versions.flatten() {
                let dir = version.path();
                if !dir.is_dir() {
                    continue;
                }
                let exe = java_executable_path(&dir);
                if !exe.is_file() {
                    continue;
                }
                let (version_name, released) = match read_marker(&dir) {
                    Some(marker) if marker.component == component_name => {
                        (marker.version, marker.released)
                    }
                    _ => match version.file_name().to_str() {
                        Some(name) => (name.to_string(), String::new()),
                        None => continue,
                    },
                };
                out.push(InstalledRuntime {
                    component: component_name.clone(),
                    version: version_name,
                    released,
                    path: dir,
                    java_executable: exe,
                });
            }
        }
        out.sort_by(|a, b| {
            a.component
                .cmp(&b.component)
                .then(b.released.cmp(&a.released))
                .then(b.version.cmp(&a.version))
        });
        out
    }

    /// Newest installed runtime of a component, if any.
    pub fn find_runtime(&self, component: &str) -> Option<InstalledRuntime> {
        self.list_runtimes()
            .into_iter()
            .find(|r| r.component == component)
    }

    /// Newest installed runtime for a Java major version, if any.
    pub fn find_runtime_for_major(&self, major: u32) -> Option<InstalledRuntime> {
        let component = component_for_major(major)?;
        self.find_runtime(component)
    }

    /// Remove every installed version of `component`
    /// (`<data-root>/java/<component>/`). Returns `true` when a
    /// directory was actually removed, `false` when nothing of
    /// that component was installed. The caller (the launch
    /// manager) refuses the removal while a running game uses a
    /// runtime of this component, so this never deletes files
    /// under a live game.
    pub fn remove_runtime(&self, component: &str) -> Result<bool> {
        validate_name(component, "component")?;
        let dir = self.runtimes_dir().join(component);
        if !dir.exists() {
            return Ok(false);
        }
        std::fs::remove_dir_all(&dir).map_err(|e| JavaRuntimeError::Io(e.to_string()))?;
        info!(component, path = %dir.display(), "java runtime removed");
        Ok(true)
    }

    /// Install the newest release of `component` for `platform`
    /// (or return the installed one when it is already valid).
    /// `on_progress` reports aggregate download progress;
    /// `cancel` is checked between files and inside downloads.
    pub async fn install_runtime(
        &self,
        component: &str,
        platform: Platform,
        mut on_progress: impl FnMut(DownloadProgress),
        cancel: &AtomicBool,
    ) -> Result<InstalledRuntime> {
        validate_name(component, "component")?;
        let index = self.fetch_index().await?;
        let release = index.select_release(platform, component)?;
        let dir = self.runtime_dir(component, &release.version.name)?;
        if self.is_installed(component, &release.version.name) {
            info!(component, version = %release.version.name, "java runtime already installed");
            return Ok(InstalledRuntime {
                component: component.to_string(),
                version: release.version.name.clone(),
                released: release.version.released.clone(),
                path: dir.clone(),
                java_executable: java_executable_path(&dir),
            });
        }
        let manifest = self.fetch_manifest(release).await?;
        let staging = self
            .runtimes_dir()
            .join(".staging")
            .join(format!("{component}-{}", release.version.name));
        let _ = tokio::fs::remove_dir_all(&staging).await;
        let installed = self
            .install_into_staging(
                component,
                release,
                &manifest,
                &staging,
                &mut on_progress,
                cancel,
            )
            .await;
        match installed {
            Ok(()) => {
                // Promote: the destination cannot hold a valid
                // runtime here (that case returned early), so an
                // existing directory is an incomplete install.
                let _ = tokio::fs::remove_dir_all(&dir).await;
                if let Some(parent) = dir.parent() {
                    tokio::fs::create_dir_all(parent)
                        .await
                        .map_err(|e| JavaRuntimeError::Io(e.to_string()))?;
                }
                tokio::fs::rename(&staging, &dir)
                    .await
                    .map_err(|e| JavaRuntimeError::Io(e.to_string()))?;
                info!(component, version = %release.version.name, path = %dir.display(), "java runtime installed");
                Ok(InstalledRuntime {
                    component: component.to_string(),
                    version: release.version.name.clone(),
                    released: release.version.released.clone(),
                    path: dir.clone(),
                    java_executable: java_executable_path(&dir),
                })
            }
            Err(err) => {
                let _ = tokio::fs::remove_dir_all(&staging).await;
                Err(err)
            }
        }
    }

    /// Install the runtime Mojang publishes for a Java major
    /// version (e.g. 17 → `java-runtime-gamma`).
    pub async fn install_runtime_for_major(
        &self,
        major: u32,
        platform: Platform,
        on_progress: impl FnMut(DownloadProgress),
        cancel: &AtomicBool,
    ) -> Result<InstalledRuntime> {
        let component = component_for_major(major).ok_or_else(|| {
            JavaRuntimeError::NotAvailable(format!(
                "no Mojang Java runtime is published for Java major version {major}"
            ))
        })?;
        self.install_runtime(component, platform, on_progress, cancel)
            .await
    }

    async fn install_into_staging(
        &self,
        component: &str,
        release: &crate::index::RuntimeRelease,
        manifest: &RuntimeManifest,
        staging: &Path,
        on_progress: &mut impl FnMut(DownloadProgress),
        cancel: &AtomicBool,
    ) -> Result<()> {
        tokio::fs::create_dir_all(staging)
            .await
            .map_err(|e| JavaRuntimeError::Io(e.to_string()))?;
        let total = manifest.total_download_size();
        let mut downloaded: u64 = 0;
        let mut decompressed_total: u64 = 0;
        // `BTreeMap` order is not guaranteed for `HashMap`, so sort
        // paths: directories and files before the links that may
        // point at them.
        let mut paths: Vec<&String> = manifest.files.keys().collect();
        paths.sort();
        for rel in paths {
            if cancel.load(Ordering::SeqCst) {
                return Err(JavaRuntimeError::Cancelled(
                    "java runtime download cancelled".to_string(),
                ));
            }
            let Some(entry) = manifest.files.get(rel) else {
                continue;
            };
            validate_relative_path(rel)?;
            let dest = staging.join(rel);
            if !dest.starts_with(staging) {
                return Err(JavaRuntimeError::Parse(format!(
                    "unsafe java runtime path: {rel:?}"
                )));
            }
            match entry.kind {
                FileKind::Directory => {
                    tokio::fs::create_dir_all(&dest)
                        .await
                        .map_err(|e| JavaRuntimeError::Io(e.to_string()))?;
                }
                FileKind::Link => {
                    let target = entry.target.as_deref().ok_or_else(|| {
                        JavaRuntimeError::Parse(format!("link {rel} has no target"))
                    })?;
                    let resolved = resolve_within(staging, &dest, target).ok_or_else(|| {
                        JavaRuntimeError::Parse(format!(
                            "symlink {rel} target {target:?} escapes the runtime directory"
                        ))
                    })?;
                    let _ = resolved;
                    if let Some(parent) = dest.parent() {
                        tokio::fs::create_dir_all(parent)
                            .await
                            .map_err(|e| JavaRuntimeError::Io(e.to_string()))?;
                    }
                    let _ = tokio::fs::remove_file(&dest).await;
                    create_symlink(Path::new(target), &dest)?;
                }
                FileKind::File => {
                    let Some(download) = choose_download(entry) else {
                        return Err(JavaRuntimeError::Parse(format!(
                            "file {rel} has no usable download"
                        )));
                    };
                    let (info, is_lzma) = download;
                    if is_lzma {
                        let compressed_path = staging.join(format!("{rel}.lzma"));
                        self.downloads
                            .download(
                                &DownloadRequest {
                                    url: info.url.clone(),
                                    destination: compressed_path.clone(),
                                    expected_sha1: Some(info.sha1.clone()),
                                    expected_size: Some(info.size),
                                },
                                |p| {
                                    on_progress(DownloadProgress {
                                        downloaded: downloaded.saturating_add(p.downloaded),
                                        total: Some(total),
                                    });
                                },
                                cancel,
                            )
                            .await?;
                        decompressed_total = decompress_lzma(
                            &compressed_path,
                            &dest,
                            MAX_DECOMPRESSED_FILE_BYTES,
                            MAX_DECOMPRESSED_TOTAL_BYTES.saturating_sub(decompressed_total),
                        )?;
                        let _ = tokio::fs::remove_file(&compressed_path).await;
                    } else {
                        self.downloads
                            .download(
                                &DownloadRequest {
                                    url: info.url.clone(),
                                    destination: dest.clone(),
                                    expected_sha1: Some(info.sha1.clone()),
                                    expected_size: Some(info.size),
                                },
                                |p| {
                                    on_progress(DownloadProgress {
                                        downloaded: downloaded.saturating_add(p.downloaded),
                                        total: Some(total),
                                    });
                                },
                                cancel,
                            )
                            .await?;
                    }
                    downloaded = downloaded.saturating_add(info.size);
                    on_progress(DownloadProgress {
                        downloaded,
                        total: Some(total),
                    });
                    if entry.executable {
                        set_executable(&dest)?;
                    }
                }
            }
        }
        let marker = RuntimeMarker {
            component: component.to_string(),
            version: release.version.name.clone(),
            released: release.version.released.clone(),
            manifest_sha1: release.manifest.sha1.clone(),
        };
        let marker_text =
            serde_json::to_string(&marker).map_err(|e| JavaRuntimeError::Parse(e.to_string()))?;
        write_atomic(&staging.join(MARKER_FILE), marker_text.as_bytes())
            .await
            .map_err(|e| JavaRuntimeError::Io(e.to_string()))?;
        Ok(())
    }
}

fn cache_is_fresh(path: &Path, ttl: Duration) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    let Ok(modified) = metadata.modified() else {
        return false;
    };
    SystemTime::now()
        .duration_since(modified)
        .map(|age| age < ttl)
        .unwrap_or(false)
}

/// Atomic write: temp file in the same directory, then rename.
async fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    tokio::fs::write(&tmp, bytes).await?;
    tokio::fs::rename(&tmp, path).await
}

fn sha1_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha1::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn read_marker(dir: &Path) -> Option<RuntimeMarker> {
    let text = std::fs::read_to_string(dir.join(MARKER_FILE)).ok()?;
    serde_json::from_str(&text).ok()
}

/// Prefer the `raw` download (the file as-is, hash-verified by
/// `download-manager`); fall back to `lzma` only when a file has
/// no raw variant. Returns the chosen info and whether it is lzma.
fn choose_download(entry: &RuntimeFileEntry) -> Option<(&DownloadInfo, bool)> {
    let downloads = entry.downloads.as_ref()?;
    if let Some(raw) = downloads.get("raw") {
        Some((raw, false))
    } else {
        downloads.get("lzma").map(|info| (info, true))
    }
}

/// Lexically resolve `target` (relative to the link's parent
/// directory) and return the result only if it stays inside
/// `root`. No filesystem access: targets may point at files
/// created later in the install.
fn resolve_within(root: &Path, link: &Path, target: &str) -> Option<PathBuf> {
    let parent = link.parent()?;
    let mut resolved = parent.to_path_buf();
    for seg in Path::new(target).components() {
        use std::path::Component;
        match seg {
            Component::Normal(part) => resolved.push(part),
            Component::CurDir => {}
            Component::ParentDir => {
                if !resolved.pop() {
                    return None;
                }
            }
            _ => return None,
        }
    }
    if resolved.starts_with(root) {
        Some(resolved)
    } else {
        None
    }
}

fn create_symlink(target: &Path, link: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).map_err(|e| JavaRuntimeError::Io(e.to_string()))
    }
    #[cfg(windows)]
    {
        // Runtime links point at files; if the target turns out to
        // be a directory, retry as a directory link.
        match std::os::windows::fs::symlink_file(target, link) {
            Ok(()) => Ok(()),
            Err(e) => {
                let _ = std::fs::remove_file(link);
                std::os::windows::fs::symlink_dir(target, link)
                    .map_err(|_| JavaRuntimeError::Io(e.to_string()))
            }
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (target, link);
        Err(JavaRuntimeError::Io(
            "symlinks are not supported on this platform".to_string(),
        ))
    }
}

fn set_executable(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let metadata = std::fs::metadata(path).map_err(|e| JavaRuntimeError::Io(e.to_string()))?;
        let mut perms = metadata.permissions();
        perms.set_mode(perms.mode() | 0o111);
        std::fs::set_permissions(path, perms).map_err(|e| JavaRuntimeError::Io(e.to_string()))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

/// Decompress an `.xz` (lzma) payload into `dest`. The compressed
/// bytes were already hash-verified by `download-manager`; the
/// decompressed output is bounded by `file_cap` and by
/// `remaining_total_cap` so a hostile archive cannot fill the
/// disk. Returns the new remaining total cap.
fn decompress_lzma(
    src: &Path,
    dest: &Path,
    file_cap: u64,
    remaining_total_cap: u64,
) -> Result<u64> {
    let cap = file_cap.min(remaining_total_cap);
    let input = std::fs::File::open(src).map_err(|e| JavaRuntimeError::Io(e.to_string()))?;
    let mut decoder = XzDecoder::new(input);
    let mut output =
        std::fs::File::create(dest).map_err(|e| JavaRuntimeError::Io(e.to_string()))?;
    let copied = std::io::copy(&mut (&mut decoder).take(cap.saturating_add(1)), &mut output)
        .map_err(|e| JavaRuntimeError::Lzma(format!("lzma decompression failed: {e}")))?;
    if copied > cap {
        let _ = std::fs::remove_file(dest);
        return Err(JavaRuntimeError::Lzma(format!(
            "decompressed file exceeds the {cap} byte limit"
        )));
    }
    // A short read means the decoder hit end-of-stream; anything
    // left over means the payload was larger than the cap.
    let mut extra = [0u8; 1];
    match decoder.read(&mut extra) {
        Ok(0) => Ok(remaining_total_cap.saturating_sub(copied)),
        Ok(_) => {
            let _ = std::fs::remove_file(dest);
            Err(JavaRuntimeError::Lzma(format!(
                "decompressed file exceeds the {cap} byte limit"
            )))
        }
        Err(e) => Err(JavaRuntimeError::Lzma(format!(
            "lzma decompression failed: {e}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_within_rejects_escape() {
        let root = Path::new("/data/java/java-runtime-gamma/17");
        let link = root.join("legal/java.base/ADDITIONAL_LICENSE_INFO");
        assert!(resolve_within(root, &link, "../java.base/ADDITIONAL_LICENSE_INFO").is_some());
        assert!(resolve_within(root, &link, "../../../evil").is_none());
        assert!(resolve_within(root, &link, "/etc/passwd").is_none());
        assert!(resolve_within(root, &link, "sibling").is_some());
    }

    #[test]
    fn list_runtimes_on_empty_dir() {
        let dir = std::env::temp_dir().join("stratus-java-runtime-test-empty");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let manager = JavaRuntimeManager::new(dir.clone());
        assert!(manager.list_runtimes().is_empty());
        assert!(manager.find_runtime("java-runtime-gamma").is_none());
        assert!(!manager.is_installed("java-runtime-gamma", "17.0.2"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn list_runtimes_reads_markers() {
        let dir = std::env::temp_dir().join("stratus-java-runtime-test-list");
        let _ = std::fs::remove_dir_all(&dir);
        let runtime = dir.join("java").join("java-runtime-gamma").join("17.0.2");
        std::fs::create_dir_all(runtime.join("bin")).unwrap();
        std::fs::write(runtime.join("bin").join("java"), b"fake").unwrap();
        let marker = RuntimeMarker {
            component: "java-runtime-gamma".to_string(),
            version: "17.0.2".to_string(),
            released: "2024-01-01T00:00:00+00:00".to_string(),
            manifest_sha1: "a9993e364706816aba3e25717850c26c9cd0d89d".to_string(),
        };
        std::fs::write(
            runtime.join(MARKER_FILE),
            serde_json::to_string(&marker).unwrap(),
        )
        .unwrap();
        // A directory without a java executable is not a runtime.
        std::fs::create_dir_all(
            dir.join("java")
                .join("java-runtime-gamma")
                .join("21.0.0")
                .join("bin"),
        )
        .unwrap();
        let manager = JavaRuntimeManager::new(dir.clone());
        let runtimes = manager.list_runtimes();
        assert_eq!(runtimes.len(), 1);
        assert_eq!(runtimes[0].component, "java-runtime-gamma");
        assert_eq!(runtimes[0].version_major(), Some(17));
        assert!(manager.is_installed("java-runtime-gamma", "17.0.2"));
        assert!(!manager.is_installed("java-runtime-gamma", "21.0.0"));
        assert_eq!(
            manager.find_runtime("java-runtime-gamma").unwrap().version,
            "17.0.2"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remove_runtime_deletes_component_dir() {
        let dir = std::env::temp_dir().join("stratus-java-runtime-test-remove");
        let _ = std::fs::remove_dir_all(&dir);
        let runtime = dir.join("java").join("java-runtime-gamma").join("17.0.2");
        std::fs::create_dir_all(runtime.join("bin")).unwrap();
        std::fs::write(runtime.join("bin").join("java"), b"fake").unwrap();
        std::fs::write(
            runtime.join(MARKER_FILE),
            serde_json::to_string(&RuntimeMarker {
                component: "java-runtime-gamma".to_string(),
                version: "17.0.2".to_string(),
                released: String::new(),
                manifest_sha1: "a9993e364706816aba3e25717850c26c9cd0d89d".to_string(),
            })
            .unwrap(),
        )
        .unwrap();
        let manager = JavaRuntimeManager::new(dir.clone());
        assert_eq!(manager.list_runtimes().len(), 1);
        assert!(manager.remove_runtime("java-runtime-gamma").unwrap());
        assert!(manager.list_runtimes().is_empty());
        assert!(!dir.join("java").join("java-runtime-gamma").exists());
        // Removing again (or a never-installed component) is a
        // no-op, not an error.
        assert!(!manager.remove_runtime("java-runtime-gamma").unwrap());
        assert!(!manager.remove_runtime("java-runtime-delta").unwrap());
        // A component name that could escape the runtimes dir is
        // rejected, not removed.
        assert!(manager.remove_runtime("../cache").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn decompress_lzma_round_trip() {
        use liblzma::write::XzEncoder;
        use std::io::Write;
        let dir = std::env::temp_dir().join("stratus-java-runtime-test-lzma");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let payload = b"hello lzma world, hello lzma world";
        let src = dir.join("in.xz");
        {
            let file = std::fs::File::create(&src).unwrap();
            let mut encoder = XzEncoder::new(file, 6);
            encoder.write_all(payload).unwrap();
            encoder.finish().unwrap();
        }
        let dest = dir.join("out.bin");
        let remaining = decompress_lzma(&src, &dest, 1024, 1024).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), payload);
        assert_eq!(remaining, 1024 - payload.len() as u64);
        // Over the cap: rejected, destination removed.
        let dest2 = dir.join("out2.bin");
        assert!(decompress_lzma(&src, &dest2, 4, 1024).is_err());
        assert!(!dest2.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Tiny HTTP server for the `get_bytes` tests: serves a
    /// fixed raw response per path.
    struct TestServer {
        base_url: String,
        routes: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, Vec<u8>>>>,
    }

    impl TestServer {
        async fn start() -> Self {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            use tokio::net::TcpListener;
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let routes = std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::<
                String,
                Vec<u8>,
            >::new()));
            let r = routes.clone();
            tokio::spawn(async move {
                loop {
                    let Ok((mut socket, _)) = listener.accept().await else {
                        return;
                    };
                    let r = r.clone();
                    tokio::spawn(async move {
                        let mut buf = [0u8; 8192];
                        let Ok(n) = socket.read(&mut buf).await else {
                            return;
                        };
                        let request = String::from_utf8_lossy(&buf[..n]).to_string();
                        let path = request.split_whitespace().nth(1).unwrap_or("/").to_string();
                        let response = r
                            .lock()
                            .unwrap()
                            .get(&path)
                            .cloned()
                            .unwrap_or_else(|| {
                                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()
                            });
                        let _ = socket.write_all(&response).await;
                    });
                }
            });
            Self {
                base_url: format!("http://127.0.0.1:{}", addr.port()),
                routes,
            }
        }

        fn serve(&self, path: &str, response: Vec<u8>) {
            self.routes
                .lock()
                .unwrap()
                .insert(path.to_string(), response);
        }
    }

    fn test_manager(name: &str, server: &TestServer) -> (PathBuf, JavaRuntimeManager) {
        let dir = std::env::temp_dir().join(format!("stratus-java-runtime-test-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let manager = JavaRuntimeManager::with_index_url(
            dir.clone(),
            format!("{}/index.json", server.base_url),
            true,
        );
        (dir, manager)
    }

    #[tokio::test]
    async fn get_bytes_follows_loopback_redirect_but_not_http_downgrade() {
        // D-2: the index client must follow a loopback `http://`
        // redirect in tests, but never a redirect to a non-HTTPS
        // (non-loopback) URL — a downgrade would let a tampered
        // index through, and the index is the unhashed root of
        // trust for every manifest hash.
        let server = TestServer::start().await;
        server.serve(
            "/real",
            b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nreal".to_vec(),
        );
        server.serve(
            "/redir",
            format!(
                "HTTP/1.1 302 Found\r\nLocation: {}/real\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                server.base_url
            )
            .into_bytes(),
        );
        server.serve(
            "/evil",
            b"HTTP/1.1 302 Found\r\nLocation: http://example.com/x\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
        );
        let (dir, manager) = test_manager("redirect", &server);
        let bytes = manager
            .get_bytes(&format!("{}/redir", server.base_url))
            .await
            .unwrap();
        assert_eq!(bytes, b"real");
        let err = manager
            .get_bytes(&format!("{}/evil", server.base_url))
            .await
            .unwrap_err();
        assert!(
            matches!(err, JavaRuntimeError::Http { status: 302, .. }),
            "a redirect to plain http must be stopped, not followed: {err}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn get_bytes_rejects_oversize_content_length() {
        // D-3: a response that announces more than
        // MAX_JSON_BYTES fails fast, before any body is read.
        let server = TestServer::start().await;
        let mut response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            MAX_JSON_BYTES + 1
        )
        .into_bytes();
        response.extend_from_slice(b"tiny");
        server.serve("/big", response);
        let (dir, manager) = test_manager("oversize-len", &server);
        let err = manager
            .get_bytes(&format!("{}/big", server.base_url))
            .await
            .unwrap_err();
        assert!(
            matches!(err, JavaRuntimeError::Parse(_)),
            "unexpected error: {err}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn get_bytes_aborts_oversize_stream() {
        // D-3: with no Content-Length, the stream itself must
        // abort as soon as it grows past MAX_JSON_BYTES — the
        // old `response.bytes()` buffered the whole body first.
        let server = TestServer::start().await;
        let mut response = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".to_vec();
        response.resize(response.len() + MAX_JSON_BYTES + 1024, b'x');
        server.serve("/stream", response);
        let (dir, manager) = test_manager("oversize-stream", &server);
        let err = manager
            .get_bytes(&format!("{}/stream", server.base_url))
            .await
            .unwrap_err();
        assert!(
            matches!(err, JavaRuntimeError::Parse(_)),
            "unexpected error: {err}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
