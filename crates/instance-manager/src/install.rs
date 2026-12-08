//! Vanilla installation pipeline (Phase 2, docs/05, ADR-008).
//!
//! An install runs as a background `InstallGame` job so the UI
//! stays responsive and gets real progress through the existing job
//! events:
//!
//! 1. Fetch the version metadata for the instance's game version.
//! 2. Resolve libraries for the current platform.
//! 3. Download client JAR, libraries, natives and the asset index +
//!    objects into a staging directory, validating SHA-1/size on
//!    every file (download-manager).
//! 4. Extract natives into the staging tree.
//! 5. Verify every planned file exists in staging.
//! 6. Promote staging into the shared roots (`libraries/`,
//!    `meta/`, `assets/` under the data root — see
//!    `layout::SharedLayout`): nothing is written into the
//!    instance directory itself, so two instances with the same
//!    version share one copy of every file.
//! 7. Record every installed file in SQLite (`installed_files`) and
//!    only then mark the instance `Installed`.
//!
//! Nothing is marked installed before step 7. On failure or
//! cancellation the staging directory is kept (guarded by a version
//! marker), so a retry resumes the files that were already
//! downloaded and validated instead of starting from zero; staging
//! is removed only on success.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use asset_manager::AssetManager;
use download_manager::{DownloadManager, DownloadRequest, verify_file};
use launcher_config::AppConfig;
use launcher_core::{
    EventPayload, InstallStatus, Instance, InstanceChange, JobError, JobState, LauncherError,
    Platform,
};
use launcher_storage::installed_files::{self, InstalledFile};
use launcher_storage::instances as instance_store;
use library_resolver::{
    DownloadKind, clear_natives_dir, extract_exclusions, extract_natives, resolve_libraries,
};
use metadata_parser::{VersionJson, minimum_launcher_version_warning};
use thiserror::Error;
use tokio::sync::mpsc;
use tracing::{info, warn};
use uuid::Uuid;
use version_manager::{GameVersionSummary, VersionManager};

use crate::install_common::{ByteCounter, ProgressMsg, ProgressReporter, promote_shared_staging};
use crate::job_manager::{EventSink, JobManager};
use crate::layout::SharedLayout;

/// Install errors. Each variant maps to a `LauncherError::Operation`
/// with the same message when it reaches the job record.
#[derive(Debug, Error)]
pub enum InstallError {
    #[error("install cancelled")]
    Cancelled,

    #[error("version error: {0}")]
    Version(#[from] version_manager::VersionError),

    #[error("metadata error: {0}")]
    Metadata(#[from] metadata_parser::MetadataError),

    #[error("download error: {0}")]
    Download(#[from] download_manager::DownloadError),

    #[error("library error: {0}")]
    Library(#[from] library_resolver::LibraryError),

    #[error("asset error: {0}")]
    Asset(#[from] asset_manager::AssetError),

    #[error("{0}")]
    Launcher(#[from] LauncherError),

    #[error("I/O error: {0}")]
    Io(String),
}

impl From<std::io::Error> for InstallError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err.to_string())
    }
}

type Result<T> = std::result::Result<T, InstallError>;

/// SHA-1/size re-check of a staged file. Missing file,
/// unreadable file or mismatch all return `false` (never an
/// error), so the caller can collect every problem at once.
async fn file_is_valid(path: &Path, sha1: Option<&str>, size: Option<u64>) -> bool {
    verify_file(path, sha1, size).await.unwrap_or(false)
}

/// Owns one Vanilla install. Cloneable so the instance manager can
/// rebuild it with test overrides; the background task holds an
/// `Arc` of it.
#[derive(Clone)]
pub struct VanillaInstaller {
    config: AppConfig,
    layout: SharedLayout,
    db_path: PathBuf,
    jobs: JobManager,
    sink: Arc<dyn EventSink>,
    version_manager: Arc<VersionManager>,
    downloads: DownloadManager,
    allow_insecure: bool,
    resources_base_url: Option<String>,
}

impl VanillaInstaller {
    pub fn new(
        config: AppConfig,
        jobs: JobManager,
        sink: Arc<dyn EventSink>,
        version_manager: Arc<VersionManager>,
        downloads: DownloadManager,
    ) -> Self {
        let db_path = config.database_path();
        let layout = SharedLayout::from_config(&config);
        Self {
            config,
            layout,
            db_path,
            jobs,
            sink,
            version_manager,
            downloads,
            allow_insecure: false,
            resources_base_url: None,
        }
    }

    /// Test override: use a different version manager (e.g. one
    /// pointed at a local fixture manifest).
    pub fn with_version_manager(mut self, version_manager: Arc<VersionManager>) -> Self {
        self.version_manager = version_manager;
        self
    }

    /// Test override: allow `http://` loopback downloads.
    pub fn with_allow_insecure(mut self, allow: bool) -> Self {
        self.allow_insecure = allow;
        self.downloads = DownloadManager::with_options(3, allow);
        self
    }

    /// Whether this installer accepts `http://` loopback metadata
    /// URLs (tests against a local fixture server only).
    pub(crate) fn allows_insecure(&self) -> bool {
        self.allow_insecure
    }

    /// Test override: fetch asset objects from a base URL other
    /// than Mojang's resources host (e.g. a local fixture server).
    pub fn with_resources_base_url(mut self, url: Option<String>) -> Self {
        self.resources_base_url = url;
        self
    }

    fn connect(&self) -> launcher_core::Result<rusqlite::Connection> {
        launcher_storage::open(&self.db_path)
    }

    fn staging_root(&self, instance_id: Uuid) -> PathBuf {
        self.config
            .effective_data_root()
            .join("staging")
            .join(instance_id.to_string())
    }

    /// List game versions from the manifest (releases + snapshots,
    /// newest first). Network failure with no cache is an error.
    pub async fn get_game_versions(&self) -> launcher_core::Result<Vec<GameVersionSummary>> {
        self.version_manager
            .summaries()
            .await
            .map_err(|e| LauncherError::Operation(e.to_string()))
    }

    /// Entry point for the background task spawned by
    /// `InstanceManager::install_vanilla`. Never panics; every
    /// outcome is recorded on the job and the instance.
    pub async fn run(&self, job_id: Uuid, instance_id: Uuid) {
        match self.run_inner(job_id, instance_id).await {
            Ok(()) => {
                info!(job_id = %job_id, instance_id = %instance_id, "vanilla install complete");
            }
            Err(InstallError::Cancelled) => {
                // The worker observed the cancel request (two-phase
                // cancel, A-9); settle the job as cancelled now,
                // then reset the instance state. Staging is kept
                // so a retry resumes already-downloaded files.
                let _ = self.jobs.mark_cancelled(job_id).await;
                let _ = self
                    .mark_status(instance_id, InstallStatus::NotInstalled, None)
                    .await;
                info!(job_id = %job_id, "vanilla install cancelled");
            }
            Err(err) => {
                warn!(job_id = %job_id, "vanilla install failed: {err}");
                let _ = self
                    .jobs
                    .fail(
                        job_id,
                        JobError {
                            code: "install_failed".to_string(),
                            message: err.to_string(),
                        },
                    )
                    .await;
                let _ = self
                    .mark_status(instance_id, InstallStatus::Failed, Some(err.to_string()))
                    .await;
                // Staging is kept on failure: a retry resumes the
                // files that were already downloaded and validated
                // (download-manager cache / Range resume). It is
                // removed on success, and discarded when the
                // instance's game version changes (see
                // `prepare_staging`).
                let (event, payload) =
                    EventPayload::instance_changed(instance_id, InstanceChange::InstallFailed);
                self.sink.emit(event, payload);
            }
        }
    }

    async fn run_inner(&self, job_id: Uuid, instance_id: Uuid) -> Result<()> {
        let mut instance = self.load_instance(instance_id)?;
        self.mark_status(instance_id, InstallStatus::Installing, None)
            .await?;
        instance.install_status = InstallStatus::Installing;
        instance.install_error = None;

        let cancel = Arc::new(AtomicBool::new(false));
        let staging = self.staging_root(instance_id);
        self.prepare_staging(&staging, &instance.game_version)
            .await?;
        // On success `install_steps` removes the staging tree
        // itself, before marking the job complete; on failure
        // or cancel it is kept, so a retry resumes downloads.
        self.install_steps(job_id, &instance, &staging, &cancel)
            .await
    }

    /// Prepare the staging directory for a version. A previous
    /// staging tree for the *same* version is kept, so a retry after
    /// a failure or cancel resumes already-downloaded files instead
    /// of starting from zero. A tree for a different version is
    /// discarded, so stale files can never be promoted. The marker
    /// carries the layout version (`shared-layout-v1`): a staging
    /// tree built by the old per-instance layout (bare version
    /// marker) is discarded, because its `.minecraft/` tree would
    /// promote into the wrong place.
    async fn prepare_staging(&self, staging: &Path, version_id: &str) -> Result<()> {
        let marker = staging.join(".stratus-version");
        let expected = format!("shared-layout-v1\n{version_id}");
        let keep = tokio::fs::read_to_string(&marker)
            .await
            .map(|text| text.trim() == expected)
            .unwrap_or(false);
        if !keep {
            let _ = tokio::fs::remove_dir_all(staging).await;
        }
        tokio::fs::create_dir_all(staging).await?;
        tokio::fs::write(&marker, expected).await?;
        Ok(())
    }

    async fn install_steps(
        &self,
        job_id: Uuid,
        instance: &Instance,
        staging: &Path,
        cancel: &Arc<AtomicBool>,
    ) -> Result<()> {
        // Staging mirrors the shared layout: `libraries/`,
        // `meta/versions/<id>/…` and `assets/` directly under the
        // staging root, so promotion is a merge into the shared
        // roots and nothing ever lands in the instance directory.
        let shared_staging: &Path = staging;
        let version_id = instance.game_version.clone();

        self.check_cancelled(job_id, cancel).await?;
        self.set_stage(job_id, "Buscando metadados da versão")
            .await?;
        let version = self
            .version_manager
            .get_version(&version_id)
            .await
            .map_err(InstallError::Version)?;

        // G7: warn (never block) when the version asks for a
        // launcher newer than Stratus is known to support.
        if let Some(warning) = minimum_launcher_version_warning(&version) {
            warn!("{warning}");
        }

        // Asset index first: it defines the total byte count for
        // honest progress reporting.
        self.check_cancelled(job_id, cancel).await?;
        self.set_stage(job_id, "Baixando índice de assets").await?;
        let assets_root = shared_staging.join("assets");
        let assets = match &self.resources_base_url {
            Some(base) => AssetManager::with_resources_base_url(
                self.downloads.clone(),
                assets_root,
                base.clone(),
            ),
            None => AssetManager::new(self.downloads.clone(), assets_root),
        };
        let index = assets.fetch_index(&version).await?;
        let asset_plan = assets.plan_objects(&index);

        let platform = Platform::current();
        let resolved = resolve_libraries(&version, platform);
        let client = version
            .downloads
            .as_ref()
            .and_then(|d| d.client.as_ref())
            .ok_or_else(|| {
                InstallError::Metadata(metadata_parser::MetadataError::Validation(format!(
                    "version {version_id} has no client download"
                )))
            })?;

        let total_bytes: u64 = client.size
            + resolved.downloads.iter().map(|d| d.size).sum::<u64>()
            + version.asset_index.as_ref().map(|i| i.size).unwrap_or(0)
            + asset_plan.iter().map(|a| a.size).sum::<u64>();
        let (progress_tx, progress_rx) = mpsc::channel::<ProgressMsg>(128);
        let reporter = ProgressReporter::new(
            self.jobs.clone(),
            job_id,
            total_bytes,
            Arc::clone(cancel),
            progress_rx,
        );
        let reporter_handle = tokio::spawn(async move { reporter.run().await });
        let counter = Arc::new(ByteCounter::default());

        let outcome = self
            .download_all(
                job_id,
                &version,
                &resolved,
                &assets,
                &asset_plan,
                shared_staging,
                &progress_tx,
                cancel,
                &counter,
            )
            .await;

        // Stop the reporter and flush a final progress update.
        drop(progress_tx);
        if let Err(err) = reporter_handle.await {
            warn!(job_id = %job_id, "progress reporter task failed: {err}");
        }

        outcome?;
        self.check_cancelled(job_id, cancel).await?;

        // Extract natives into the staging tree (shared natives
        // directory for this Minecraft version).
        self.set_stage(job_id, "Extraindo natives").await?;
        let natives_dir = shared_staging
            .join("meta")
            .join("versions")
            .join(&version_id)
            .join(format!("{version_id}-natives"));
        // G5: clear the staging natives directory first —
        // staging is reused across retries, and files from an
        // older natives JAR must not survive into the new
        // extraction. Scoped to this version's directory only.
        clear_natives_dir(&natives_dir)?;
        let mut native_plans: Vec<(PathBuf, Vec<String>)> = Vec::new();
        for download in &resolved.downloads {
            if download.kind != DownloadKind::Native {
                continue;
            }
            self.check_cancelled(job_id, cancel).await?;
            let library = version
                .libraries
                .iter()
                .find(|l| l.name == download.library_name);
            let exclusions = library.map(extract_exclusions).unwrap_or_default();
            let jar = shared_staging
                .join("libraries")
                .join(&download.relative_path);
            extract_natives(&jar, &natives_dir, &exclusions)?;
            native_plans.push((jar, exclusions));
        }

        // Verify: every planned file is re-validated (hash/size)
        // in staging before anything is promoted.
        self.set_stage(job_id, "Validando arquivos").await?;
        self.verify_staging(
            &version,
            &resolved,
            &asset_plan,
            shared_staging,
            &native_plans,
            &natives_dir,
        )
        .await?;

        // Promote staging into the shared roots.
        self.set_stage(job_id, "Instalando arquivos").await?;
        self.check_cancelled(job_id, cancel).await?;
        promote_shared_staging(shared_staging, self.layout.data_root()).await?;

        // Record installed files, then mark the instance installed.
        let mut files = self.installed_file_records(instance.id, &version, &resolved, &asset_plan);
        // The version JSON itself is written during promotion; it is
        // part of the installed set.
        files.push(InstalledFile::new(
            instance.id,
            "version_json",
            format!("meta/versions/{version_id}/{version_id}.json"),
            None,
            None,
        ));
        {
            let conn = self.connect()?;
            installed_files::record_all(&conn, &instance.id, &files)?;
        }
        let mut installed = self.load_instance(instance.id)?;
        installed.install_status = InstallStatus::Installed;
        installed.install_error = None;
        installed.installed_at = Some(chrono::Utc::now());
        installed.touch();
        self.persist_instance(&installed)?;
        let (event, payload) =
            EventPayload::instance_changed(instance.id, InstanceChange::Installed);
        self.sink.emit(event, payload);
        // Staging is removed *before* the job is marked
        // complete: `Completed` must mean the install is fully
        // done, staging included. A waiter that sees `Completed`
        // and then checks the staging directory (the
        // `install_vanilla_happy_path` test does exactly this)
        // would otherwise race the cleanup that used to run in
        // `run_inner` after `install_steps` returned — the same
        // race the loader install already fixed. Failures keep
        // staging (a retry resumes downloads), so this only
        // runs on the success path; a removal failure is
        // ignored, like before — a leftover tree is discarded
        // by `prepare_staging` on the next install.
        let _ = tokio::fs::remove_dir_all(staging).await;
        self.jobs.complete(job_id).await?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn download_all(
        &self,
        job_id: Uuid,
        version: &VersionJson,
        resolved: &library_resolver::ResolvedLibraries,
        assets: &AssetManager,
        asset_plan: &[asset_manager::AssetDownload],
        staging: &Path,
        progress_tx: &mpsc::Sender<ProgressMsg>,
        cancel: &Arc<AtomicBool>,
        counter: &Arc<ByteCounter>,
    ) -> Result<()> {
        let version_id = version.id.clone();
        let version_dir = staging.join("meta").join("versions").join(&version_id);

        // Version JSON (serialised from the validated metadata).
        self.check_cancelled(job_id, cancel).await?;
        let version_text = serde_json::to_string_pretty(version)
            .map_err(|e| InstallError::Launcher(LauncherError::Storage(e.to_string())))?;
        tokio::fs::create_dir_all(&version_dir).await?;
        tokio::fs::write(version_dir.join(format!("{version_id}.json")), version_text).await?;

        // Client JAR.
        let client = version
            .downloads
            .as_ref()
            .and_then(|d| d.client.as_ref())
            .ok_or_else(|| {
                InstallError::Metadata(metadata_parser::MetadataError::Validation(
                    "version has no client download".to_string(),
                ))
            })?;
        self.set_stage(job_id, "Baixando client JAR").await?;
        self.download_one(
            &DownloadRequest {
                url: client.url.clone(),
                destination: version_dir.join(format!("{version_id}.jar")),
                expected_sha1: Some(client.sha1.clone()),
                expected_size: Some(client.size),
            },
            progress_tx,
            cancel,
            counter,
        )
        .await?;

        // Libraries + natives.
        self.set_stage(job_id, "Baixando bibliotecas").await?;
        let lib_root = staging.join("libraries");
        let total_libs = resolved.downloads.len();
        for (i, download) in resolved.downloads.iter().enumerate() {
            self.check_cancelled(job_id, cancel).await?;
            let _ = progress_tx
                .try_send(ProgressMsg::Stage(format!(
                    "Baixando bibliotecas ({}/{})",
                    i + 1,
                    total_libs
                )))
                .ok();
            self.download_one(
                &DownloadRequest {
                    url: download.url.clone(),
                    destination: lib_root.join(&download.relative_path),
                    expected_sha1: Some(download.sha1.clone()),
                    expected_size: Some(download.size),
                },
                progress_tx,
                cancel,
                counter,
            )
            .await?;
        }

        // Assets (index already fetched; objects now). The asset
        // manager reports bytes within the asset phase, so offset
        // them by the bytes completed in the earlier phases.
        self.set_stage(job_id, "Baixando assets").await?;
        let asset_base = counter.completed();
        let asset_total: u64 = asset_plan.iter().map(|a| a.size).sum();
        let tx = progress_tx.clone();
        assets
            .download_missing(
                asset_plan,
                |progress| {
                    let _ = tx.try_send(ProgressMsg::Bytes {
                        downloaded: asset_base + progress.downloaded,
                    });
                },
                cancel,
            )
            .await?;
        counter.add(asset_total);
        Ok(())
    }

    async fn download_one(
        &self,
        request: &DownloadRequest,
        progress_tx: &mpsc::Sender<ProgressMsg>,
        cancel: &Arc<AtomicBool>,
        counter: &Arc<ByteCounter>,
    ) -> Result<()> {
        let tx = progress_tx.clone();
        let counter = Arc::clone(counter);
        let manager = self.downloads.clone();
        let request = request.clone();
        let cancel_flag = Arc::clone(cancel);
        // The download-manager's callback is synchronous, so it
        // forwards progress through the channel; the reporter task
        // turns it into throttled job updates. Bytes are offset by
        // the files completed before this one, so the reporter sees
        // aggregate install progress.
        manager
            .download(
                &request,
                |progress| {
                    let _ = tx.try_send(ProgressMsg::Bytes {
                        downloaded: counter.aggregate(progress.downloaded),
                    });
                },
                &cancel_flag,
            )
            .await?;
        counter.add(request.expected_size.unwrap_or(0));
        Ok(())
    }

    /// Re-validate staging before promotion. Existence alone is
    /// not enough: staging is reused across retries, so a file
    /// corrupted or tampered with between attempts must be
    /// caught here. Every file with a known SHA-1/size is
    /// re-checked against the bytes on disk, the version JSON is
    /// re-read and parsed, and natives are re-extracted from the
    /// now-verified jars. On any failure the whole staging tree
    /// is invalidated (removed), so a retry re-downloads from
    /// scratch instead of promoting a bad file.
    async fn verify_staging(
        &self,
        version: &VersionJson,
        resolved: &library_resolver::ResolvedLibraries,
        asset_plan: &[asset_manager::AssetDownload],
        staging: &Path,
        native_plans: &[(PathBuf, Vec<String>)],
        natives_dir: &Path,
    ) -> Result<()> {
        let version_id = version.id.clone();
        let mut problems: Vec<String> = Vec::new();
        let version_dir = staging.join("meta").join("versions").join(&version_id);
        if let Some(client) = version.downloads.as_ref().and_then(|d| d.client.as_ref()) {
            let path = version_dir.join(format!("{version_id}.jar"));
            if !file_is_valid(&path, Some(&client.sha1), Some(client.size)).await {
                problems.push(format!("meta/versions/{version_id}/{version_id}.jar"));
            }
        } else {
            problems.push(format!("meta/versions/{version_id}/{version_id}.jar"));
        }
        let version_json = version_dir.join(format!("{version_id}.json"));
        match tokio::fs::read(&version_json).await {
            Ok(bytes)
                if !bytes.is_empty()
                    && serde_json::from_slice::<serde_json::Value>(&bytes).is_ok() => {}
            _ => problems.push(format!("meta/versions/{version_id}/{version_id}.json")),
        }
        for download in &resolved.downloads {
            let path = staging.join("libraries").join(&download.relative_path);
            if !file_is_valid(&path, Some(&download.sha1), Some(download.size)).await {
                problems.push(format!("libraries/{}", download.relative_path));
            }
        }
        if let Some(index) = &version.asset_index {
            let path = staging
                .join("assets")
                .join("indexes")
                .join(format!("{}.json", index.id));
            if !file_is_valid(&path, Some(&index.sha1), Some(index.size)).await {
                problems.push(format!("assets/indexes/{}.json", index.id));
            }
        }
        for asset in asset_plan {
            let path = staging.join("assets").join(&asset.relative_path);
            if !file_is_valid(&path, Some(&asset.hash), Some(asset.size)).await {
                problems.push(format!("assets/{}", asset.relative_path));
            }
        }
        if !native_plans.is_empty() {
            // Re-extract natives from the verified jars: the
            // extracted files were never hashed, so a fresh
            // extraction is the only way to know they match.
            let _ = tokio::fs::remove_dir_all(natives_dir).await;
            for (jar, exclusions) in native_plans {
                if let Err(err) = extract_natives(jar, natives_dir, exclusions) {
                    problems.push(format!(
                        "natives re-extraction failed for {}: {err}",
                        jar.display()
                    ));
                }
            }
            if problems.is_empty() && !natives_dir.exists() {
                problems.push("natives directory missing after re-extraction".to_string());
            }
        }
        if problems.is_empty() {
            Ok(())
        } else {
            // Invalidate the staging tree: a retry must
            // re-download instead of trusting these files.
            let _ = tokio::fs::remove_dir_all(staging).await;
            Err(InstallError::Launcher(LauncherError::Operation(format!(
                "staging validation failed, {} file(s) invalid: {}",
                problems.len(),
                problems
                    .iter()
                    .take(5)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            ))))
        }
    }

    fn installed_file_records(
        &self,
        instance_id: Uuid,
        version: &VersionJson,
        resolved: &library_resolver::ResolvedLibraries,
        asset_plan: &[asset_manager::AssetDownload],
    ) -> Vec<InstalledFile> {
        let version_id = version.id.clone();
        let mut files = Vec::new();
        if let Some(client) = version.downloads.as_ref().and_then(|d| d.client.as_ref()) {
            files.push(InstalledFile::new(
                instance_id,
                "client_jar",
                format!("meta/versions/{version_id}/{version_id}.jar"),
                Some(client.sha1.clone()),
                Some(client.size),
            ));
        }
        for download in &resolved.downloads {
            let kind = match download.kind {
                DownloadKind::Artifact => "library",
                DownloadKind::Native => "native",
            };
            files.push(InstalledFile::new(
                instance_id,
                kind,
                format!("libraries/{}", download.relative_path),
                Some(download.sha1.clone()),
                Some(download.size),
            ));
        }
        if let Some(index) = &version.asset_index {
            files.push(InstalledFile::new(
                instance_id,
                "asset_index",
                format!("assets/indexes/{}.json", index.id),
                Some(index.sha1.clone()),
                Some(index.size),
            ));
        }
        for asset in asset_plan {
            files.push(InstalledFile::new(
                instance_id,
                "asset",
                format!("assets/{}", asset.relative_path),
                Some(asset.hash.clone()),
                Some(asset.size),
            ));
        }
        files
    }

    fn load_instance(&self, id: Uuid) -> launcher_core::Result<Instance> {
        let conn = self.connect()?;
        instance_store::get(&conn, &id.to_string())?
            .ok_or_else(|| LauncherError::InstanceNotFound(id.to_string()))
    }

    /// Persist an instance record (instance.json + SQLite row).
    /// Delegates to the single shared helper (audit P-2).
    fn persist_instance(&self, instance: &Instance) -> launcher_core::Result<()> {
        crate::persist::persist_instance(&self.db_path, instance)
    }

    async fn mark_status(
        &self,
        id: Uuid,
        status: InstallStatus,
        error: Option<String>,
    ) -> launcher_core::Result<()> {
        let mut instance = self.load_instance(id)?;
        instance.install_status = status;
        instance.install_error = error;
        if status == InstallStatus::Installed {
            instance.installed_at = Some(chrono::Utc::now());
        }
        instance.touch();
        self.persist_instance(&instance)
    }

    async fn set_stage(&self, job_id: Uuid, stage: &str) -> Result<()> {
        self.jobs
            .set_stage(job_id, stage.to_string())
            .await
            .map_err(InstallError::Launcher)?;
        Ok(())
    }

    async fn check_cancelled(&self, job_id: Uuid, cancel: &Arc<AtomicBool>) -> Result<()> {
        if cancel.load(Ordering::SeqCst) {
            return Err(InstallError::Cancelled);
        }
        let job = self.jobs.get(job_id).await?;
        if job.state == JobState::Cancelled || job.state == JobState::Cancelling {
            cancel.store(true, Ordering::SeqCst);
            return Err(InstallError::Cancelled);
        }
        Ok(())
    }
}
