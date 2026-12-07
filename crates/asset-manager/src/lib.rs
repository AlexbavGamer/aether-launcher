//! Minecraft asset index and asset objects.
//!
//! The asset index for a version is downloaded once and cached under
//! `assets/indexes/<id>.json`; every object is addressed by its
//! SHA-1 hash at `assets/objects/<first 2 hex>/<hash>` and fetched
//! from `https://resources.download.minecraft.net/<first 2>/<hash>`.
//! Objects already on disk with a matching hash and size are never
//! re-downloaded. All downloads go through the download-manager, so
//! they get resume, retry and SHA-1 validation for free.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::time::Duration;

use download_manager::{DownloadManager, DownloadOutcome, DownloadProgress, DownloadRequest};
use metadata_parser::VersionJson;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tracing::info;

/// Base URL for asset objects, from Mojang's public layout.
pub const RESOURCES_BASE_URL: &str = "https://resources.download.minecraft.net";

/// Errors from the asset manager.
#[derive(Debug, Error)]
pub enum AssetError {
    #[error("asset index error: {0}")]
    Index(String),

    #[error("download error: {0}")]
    Download(#[from] download_manager::DownloadError),

    #[error("I/O error: {0}")]
    Io(String),
}

impl From<std::io::Error> for AssetError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err.to_string())
    }
}

pub type Result<T> = std::result::Result<T, AssetError>;

/// One entry of an asset index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetObject {
    pub hash: String,
    pub size: u64,
}

/// The asset index document: `{"objects": {name: {hash, size}}}`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AssetIndex {
    #[serde(default)]
    pub objects: BTreeMap<String, AssetObject>,
}

/// One asset object to download, with its content-addressed path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetDownload {
    /// Logical name in the index, e.g. `minecraft/lang/en_us.json`.
    pub name: String,
    pub hash: String,
    pub size: u64,
    /// Path relative to the `assets/` root.
    pub relative_path: String,
    pub url: String,
}

/// Parse an asset index document. Hashes must be 40-hex and sizes
/// non-zero; a malformed entry fails the whole index rather than
/// silently dropping an asset the game needs.
pub fn parse_asset_index(text: &str) -> Result<AssetIndex> {
    let index: AssetIndex =
        serde_json::from_str(text).map_err(|e| AssetError::Index(e.to_string()))?;
    for (name, object) in &index.objects {
        if object.hash.len() != 40 || !object.hash.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(AssetError::Index(format!(
                "asset {name} has an invalid hash: {}",
                object.hash
            )));
        }
        if object.size == 0 {
            return Err(AssetError::Index(format!("asset {name} has size 0")));
        }
    }
    Ok(index)
}

/// Download plan for an asset object.
pub fn asset_download_for(name: &str, object: &AssetObject) -> AssetDownload {
    let prefix = &object.hash[..2];
    AssetDownload {
        name: name.to_string(),
        hash: object.hash.clone(),
        size: object.size,
        relative_path: format!("objects/{prefix}/{}", object.hash),
        url: format!("{RESOURCES_BASE_URL}/{prefix}/{}", object.hash),
    }
}

/// Manages one `assets/` tree (indexes + objects).
#[derive(Debug, Clone)]
pub struct AssetManager {
    downloads: DownloadManager,
    assets_root: PathBuf,
    /// Base URL for asset objects; production default is
    /// `RESOURCES_BASE_URL`. Tests point it at a local server.
    resources_base_url: String,
}

impl AssetManager {
    pub fn new(downloads: DownloadManager, assets_root: impl Into<PathBuf>) -> Self {
        Self {
            downloads,
            assets_root: assets_root.into(),
            resources_base_url: RESOURCES_BASE_URL.to_string(),
        }
    }

    /// Test constructor with a custom resources base URL.
    pub fn with_resources_base_url(
        downloads: DownloadManager,
        assets_root: impl Into<PathBuf>,
        resources_base_url: String,
    ) -> Self {
        Self {
            downloads,
            assets_root: assets_root.into(),
            resources_base_url,
        }
    }

    pub fn assets_root(&self) -> &Path {
        &self.assets_root
    }

    /// Fetch (and cache) the asset index for a version, validating
    /// its SHA-1 and size from the version metadata when present.
    pub async fn fetch_index(&self, version: &VersionJson) -> Result<AssetIndex> {
        let Some(index_ref) = &version.asset_index else {
            return Err(AssetError::Index(format!(
                "version {} has no assetIndex",
                version.id
            )));
        };
        let dest = self
            .assets_root
            .join("indexes")
            .join(format!("{}.json", index_ref.id));
        self.downloads
            .download(
                &DownloadRequest {
                    url: index_ref.url.clone(),
                    destination: dest.clone(),
                    expected_sha1: Some(index_ref.sha1.clone()),
                    expected_size: Some(index_ref.size),
                },
                |_| {},
                &AtomicBool::new(false),
            )
            .await?;
        let text = tokio::fs::read_to_string(&dest)
            .await
            .map_err(|e| AssetError::Io(format!("could not read cached asset index: {e}")))?;
        parse_asset_index(&text)
    }

    /// Download plan for every object in the index.
    ///
    /// Several object names can share one hash (the real 1.21.1
    /// index lists 3913 objects but only 3890 unique hashes), and
    /// objects are content-addressed — one download per unique hash
    /// is enough. Emitting one plan entry per name would download
    /// the same bytes twice and, worse, record the same
    /// `assets/objects/xx/<hash>` path twice, which violates the
    /// `UNIQUE(instance_id, kind, relative_path)` constraint in
    /// `installed_files` and fails the whole install at the end,
    /// after everything was downloaded. The first name (in index
    /// order) is kept; the file on disk is addressed by content,
    /// so the installed content is unchanged.
    pub fn plan_objects(&self, index: &AssetIndex) -> Vec<AssetDownload> {
        let mut seen: HashSet<&str> = HashSet::new();
        index
            .objects
            .iter()
            .filter(|(_, object)| seen.insert(object.hash.as_str()))
            .map(|(name, object)| {
                let prefix = &object.hash[..2];
                AssetDownload {
                    name: name.clone(),
                    hash: object.hash.clone(),
                    size: object.size,
                    relative_path: format!("objects/{prefix}/{}", object.hash),
                    url: format!("{}/{prefix}/{}", self.resources_base_url, object.hash),
                }
            })
            .collect()
    }

    /// Download every object that is not already on disk with the
    /// right hash/size. Returns `(downloaded, already_cached)`.
    /// `on_progress` receives aggregate bytes across all objects.
    pub async fn download_missing(
        &self,
        plan: &[AssetDownload],
        on_progress: impl FnMut(DownloadProgress),
        cancel: &Arc<AtomicBool>,
    ) -> Result<(u64, u64)> {
        self.download_missing_with_concurrency(plan, on_progress, cancel, 4)
            .await
    }

    /// Same as `download_missing` with an explicit concurrency.
    /// Objects download concurrently (up to `concurrency` at a time
    /// — the real 1.21 asset index has ~4000 objects, and sequential
    /// downloads are far too slow). Returns
    /// `(downloaded, already_cached)`. `on_progress` receives
    /// aggregate bytes across all objects.
    pub async fn download_missing_with_concurrency(
        &self,
        plan: &[AssetDownload],
        mut on_progress: impl FnMut(DownloadProgress),
        cancel: &Arc<AtomicBool>,
        concurrency: usize,
    ) -> Result<(u64, u64)> {
        use std::sync::atomic::Ordering;
        use tokio::sync::Semaphore;

        let total: u64 = plan.iter().map(|a| a.size).sum();
        let progresses: Vec<Arc<AtomicU64>> =
            plan.iter().map(|_| Arc::new(AtomicU64::new(0))).collect();
        let aggregate = |progresses: &[Arc<AtomicU64>]| -> u64 {
            progresses.iter().map(|p| p.load(Ordering::SeqCst)).sum()
        };
        let semaphore = Arc::new(Semaphore::new(concurrency.max(1)));
        let mut tasks = tokio::task::JoinSet::new();
        for (i, asset) in plan.iter().enumerate() {
            let slot = Arc::clone(&progresses[i]);
            let semaphore = Arc::clone(&semaphore);
            let downloads = self.downloads.clone();
            let dest = self.assets_root.join(&asset.relative_path);
            let request = DownloadRequest {
                url: asset.url.clone(),
                destination: dest,
                expected_sha1: Some(asset.hash.clone()),
                expected_size: Some(asset.size),
            };
            let cancel = Arc::clone(cancel);
            tasks.spawn(async move {
                let _permit = semaphore
                    .acquire()
                    .await
                    .map_err(|e| download_manager::DownloadError::Cancelled(e.to_string()))?;
                if cancel.load(Ordering::SeqCst) {
                    return Err(download_manager::DownloadError::Cancelled(
                        request.url.clone(),
                    ));
                }
                downloads
                    .download(
                        &request,
                        |progress| {
                            slot.store(progress.downloaded, Ordering::SeqCst);
                        },
                        &cancel,
                    )
                    .await
            });
        }

        let mut downloaded_count = 0u64;
        let mut cached_count = 0u64;
        let mut ticker = tokio::time::interval(Duration::from_millis(250));
        loop {
            tokio::select! {
                result = tasks.join_next() => {
                    match result {
                        Some(Ok(Ok(outcome))) => {
                            match outcome {
                                DownloadOutcome::Downloaded => downloaded_count += 1,
                                DownloadOutcome::AlreadyCached => cached_count += 1,
                            }
                            on_progress(DownloadProgress {
                                downloaded: aggregate(&progresses),
                                total: Some(total),
                            });
                        }
                        Some(Ok(Err(err))) => {
                            tasks.abort_all();
                            return Err(err.into());
                        }
                        Some(Err(err)) => {
                            tasks.abort_all();
                            return Err(AssetError::Io(format!(
                                "asset download task failed: {err}"
                            )));
                        }
                        None => break,
                    }
                }
                _ = ticker.tick() => {
                    on_progress(DownloadProgress {
                        downloaded: aggregate(&progresses),
                        total: Some(total),
                    });
                }
            }
        }
        on_progress(DownloadProgress {
            downloaded: aggregate(&progresses),
            total: Some(total),
        });
        info!(
            downloaded = downloaded_count,
            cached = cached_count,
            "assets done"
        );
        Ok((downloaded_count, cached_count))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use download_manager::DownloadManager;

    #[test]
    fn fixture_index_parses_and_plans() {
        let text = include_str!("../../../tests/fixtures/asset_index.json");
        let index = parse_asset_index(text).unwrap();
        assert_eq!(index.objects.len(), 3);
        let manager = AssetManager::new(
            DownloadManager::new(),
            std::env::temp_dir().join("stratus-assets-test"),
        );
        let plan = manager.plan_objects(&index);
        assert_eq!(plan.len(), 3);
        let first = &plan[0];
        assert_eq!(
            first.relative_path,
            "objects/aa/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        );
        assert_eq!(
            first.url,
            "https://resources.download.minecraft.net/aa/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        );
    }

    #[test]
    fn plan_objects_dedupes_shared_hashes() {
        // The real 1.21.1 asset index lists 3913 objects but only
        // 3890 unique hashes: 23 hashes are shared by two object
        // names each. The plan must contain one download per unique
        // hash, keeping the first name — otherwise the same
        // `assets/objects/xx/<hash>` path is recorded twice and the
        // install fails on the UNIQUE constraint in installed_files.
        let index = parse_asset_index(
            r#"{"objects":{
                "a/first.png": {"hash": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "size": 10},
                "b/second.png": {"hash": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "size": 10},
                "c/other.png": {"hash": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "size": 20}
            }}"#,
        )
        .unwrap();
        let manager = AssetManager::new(
            DownloadManager::new(),
            std::env::temp_dir().join("stratus-assets-test"),
        );
        let plan = manager.plan_objects(&index);
        assert_eq!(plan.len(), 2);
        let shared = plan
            .iter()
            .find(|d| d.hash == "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
            .unwrap();
        assert_eq!(shared.name, "a/first.png");
        assert_eq!(
            shared.relative_path,
            "objects/aa/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        );
    }

    #[test]
    fn invalid_hash_is_rejected() {
        let err = parse_asset_index(r#"{"objects":{"x":{"hash":"zzz","size":1}}}"#);
        assert!(matches!(err, Err(AssetError::Index(_))));
    }

    #[test]
    fn malformed_index_is_rejected() {
        assert!(parse_asset_index("{oops").is_err());
    }
}
