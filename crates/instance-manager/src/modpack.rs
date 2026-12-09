//! Modpack import (Phase 6, docs/06, ADR-008; share codes are
//! the extra from Phase 7, `SHARE_CODE_SPEC.md`).
//!
//! `InstanceManager::import_modpack` starts an `InstallModpack`
//! job; `ModpackInstaller::run` does the work in the background:
//!
//! 1. Resolve the manifest's files (direct URLs for Modrinth,
//!    provider API for CurseForge). Files that cannot be
//!    resolved are reported, not fatal — the import continues
//!    and the unavailable files are recorded in
//!    `<instance>/modpack.json`.
//! 2. Install the Vanilla game as its own `InstallGame` child
//!    job (same transactional installer as `install_vanilla`,
//!    with its own staging and resume). If it fails, the whole
//!    import fails and the instance is marked `Failed`.
//! 3. Install the loader as its own `InstallLoader` child job
//!    (Fabric/Quilt). Forge/NeoForge have no automated install:
//!    the guided-installer instructions are recorded on the
//!    instance instead and the import continues with the game
//!    and the pack's files — the user runs the official
//!    installer once and verifies with `verify_loader_install`.
//!    A failed loader install does not fail the import: the
//!    game and the pack files are still usable, and the loader
//!    error stays visible on the instance.
//! 4. Download the resolved modpack files into the instance's
//!    game directory (`minecraft/`), validating SHA-1/size when the
//!    manifest or provider supplies them. A failed download
//!    fails the import.
//! 5. Extract the pack's overrides into `minecraft/` (never
//!    executing anything from the archive). A share-code import
//!    has no archive, so this step is skipped — but a v2 code
//!    carries its overrides inside the code, and those are
//!    written into the game directory instead (step 5b).
//! 6. Write `<instance>/modpack.json` (import record: where each
//!    file came from, which files were unavailable), record the
//!    files in SQLite and only then complete the job.
//!
//! The provider archive itself is downloaded before the
//! instance is created (`prepare_import`): the instance is only
//! created once the manifest is known, so a bad archive never
//! leaves an orphan instance behind.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use download_manager::{DownloadManager, DownloadRequest, md5_file, sha1_file};
use launcher_core::{
    EventPayload, InstallStatus, Instance, InstanceChange, JobError, JobState, JobType,
    LauncherError, Loader, LoaderType, ModpackInfo, is_valid_loader_version,
};
use launcher_storage::installed_files::{self, InstalledFile};
use launcher_storage::instances as instance_store;
use modpack_manager::{
    ImportedModpack, ModpackError, ModpackFileRef, ModpackFormat, ModpackManager, ModpackProvider,
    ModpackSummary, ModpackVersion, ParsedModpack, ProviderKind, ProviderStatus, SearchFilters,
    ShareCodeOutcome, ShareOverride, decode_share_code, encode_share_code_for_record,
    extract_archive_file, extract_overrides_file, extract_profile_image_file, inspect_archive_file,
    parsed_modpack_from_share_code, resolve_files, write_share_overrides,
};
use thiserror::Error;
use tokio::sync::mpsc;
use tracing::{info, warn};
use uuid::Uuid;

use crate::install::VanillaInstaller;
use crate::install_common::{ByteCounter, ProgressMsg, ProgressReporter};
use crate::instance_manager::{CreateInstanceInput, InstanceManager};
use crate::job_manager::{EventSink, JobManager};
use crate::loader::LoaderInstaller;
use crate::validate_instance_name;

/// Maximum size of a modpack archive accepted for import (2 GiB).
/// Checked from the file metadata *before* the archive is opened,
/// and the archive is never loaded whole into memory: inspection
/// and override extraction stream from the file on disk. An
/// oversized file is refused before any byte of it is read, so it
/// cannot exhaust RAM (a whole-archive `Vec<u8>` next to the game
/// install used to abort the process with an out-of-memory
/// failure — and with no console or log file, the user only saw
/// the app close).
pub const MAX_IMPORT_ARCHIVE_BYTES: u64 = 2 << 30;

/// Where a modpack import comes from.
#[derive(Debug, Clone)]
pub enum ImportSource {
    /// A `.mrpack` / CurseForge ZIP on disk.
    Zip { zip_path: PathBuf },
    /// A version published by a provider: the archive is
    /// downloaded first, then imported like a ZIP.
    Provider {
        provider: ProviderKind,
        project_id: String,
        version_id: String,
    },
}

/// Input for `InstanceManager::import_modpack`.
#[derive(Debug, Clone)]
pub struct ImportModpackRequest {
    pub source: ImportSource,
    /// Display name for the new instance; defaults to the
    /// modpack's name.
    pub name: Option<String>,
}

/// What `export_modpack` produced.
#[derive(Debug, Clone)]
pub struct ExportModpackOutcome {
    /// Absolute path of the exported archive.
    pub path: PathBuf,
    /// Files that could not be represented in the target format
    /// and were left out of the archive.
    pub skipped: Vec<String>,
}

/// Modpack import errors. Each variant maps to a `LauncherError`
/// (or a job error with a specific code) when it reaches the job
/// record.
#[derive(Debug, Error)]
pub enum ModpackInstallError {
    #[error("install cancelled")]
    Cancelled,

    #[error("modpack error: {0}")]
    Modpack(#[from] ModpackError),

    #[error("version error: {0}")]
    Version(#[from] version_manager::VersionError),

    #[error("download error: {0}")]
    Download(#[from] download_manager::DownloadError),

    #[error("{0}")]
    Launcher(#[from] LauncherError),

    #[error("I/O error: {0}")]
    Io(String),
}

impl From<std::io::Error> for ModpackInstallError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err.to_string())
    }
}

type Result<T> = std::result::Result<T, ModpackInstallError>;

fn modpack_err(err: ModpackError) -> LauncherError {
    LauncherError::Operation(err.to_string())
}

impl InstanceManager {
    /// Modpack search on one provider. Fails honestly when the
    /// provider is not configured (CurseForge without a key) or
    /// the network is down.
    pub async fn search_modpacks(
        &self,
        kind: ProviderKind,
        filters: &SearchFilters,
    ) -> launcher_core::Result<Vec<ModpackSummary>> {
        self.modpack_manager
            .search(kind, filters)
            .await
            .map_err(modpack_err)
    }

    /// Details of one modpack project on one provider.
    pub async fn get_modpack_project(
        &self,
        kind: ProviderKind,
        project_id: &str,
    ) -> launcher_core::Result<ModpackSummary> {
        self.modpack_manager
            .get_project(kind, project_id)
            .await
            .map_err(modpack_err)
    }

    /// Versions of a modpack project on one provider, newest
    /// first.
    pub async fn get_modpack_versions(
        &self,
        kind: ProviderKind,
        project_id: &str,
        game_version: Option<&str>,
        loader: Option<LoaderType>,
    ) -> launcher_core::Result<Vec<ModpackVersion>> {
        self.modpack_manager
            .get_versions(kind, project_id, game_version, loader)
            .await
            .map_err(modpack_err)
    }

    /// Search mods on one provider. Same endpoints and shapes
    /// as the modpack search — only the project type differs
    /// (`SearchFilters.project_type = Mod`), so the provider
    /// asks for `project_type:mod` / class id 6 instead of the
    /// modpack facet / class.
    pub async fn search_mods(
        &self,
        kind: ProviderKind,
        filters: &SearchFilters,
    ) -> launcher_core::Result<Vec<ModpackSummary>> {
        let mut filters = filters.clone();
        filters.project_type = modpack_manager::ProjectKind::Mod;
        self.modpack_manager
            .search(kind, &filters)
            .await
            .map_err(modpack_err)
    }

    /// Versions of a mod project on one provider, newest first.
    /// The version endpoint is the same for mods and modpacks,
    /// so this is the modpack lookup with a mod project id.
    pub async fn get_mod_versions(
        &self,
        kind: ProviderKind,
        project_id: &str,
        game_version: Option<&str>,
        loader: Option<LoaderType>,
    ) -> launcher_core::Result<Vec<ModpackVersion>> {
        self.modpack_manager
            .get_versions(kind, project_id, game_version, loader)
            .await
            .map_err(modpack_err)
    }

    /// Whether each provider is usable right now (CurseForge
    /// needs an API key).
    pub fn provider_status(&self) -> Vec<ProviderStatus> {
        self.modpack_manager.status()
    }

    /// The import record of an instance, if it was imported from
    /// a modpack (`<instance>/modpack.json`).
    pub fn get_instance_modpack(&self, id: Uuid) -> launcher_core::Result<Option<ImportedModpack>> {
        let instance = self.get_instance(id)?;
        let path = PathBuf::from(&instance.game_directory).join("modpack.json");
        if !path.exists() {
            return Ok(None);
        }
        let text = std::fs::read_to_string(&path).map_err(|e| LauncherError::Io(e.to_string()))?;
        let record: ImportedModpack =
            serde_json::from_str(&text).map_err(|e| LauncherError::Storage(e.to_string()))?;
        Ok(Some(record))
    }

    /// Import a modpack (ZIP on disk, or a provider version)
    /// into a new instance. Returns the `InstallModpack` job
    /// immediately; the import runs in the background and
    /// reports through the job events. The archive is inspected
    /// first (manifest, game version, loader), so a bad archive
    /// fails before any instance is created.
    pub async fn import_modpack(
        &self,
        request: ImportModpackRequest,
    ) -> launcher_core::Result<launcher_core::Job> {
        let prepared = self.prepare_import(&request).await?;
        self.start_import(prepared, request.name).await
    }

    /// Generate a share code (and link) for an instance that
    /// was imported from a modpack. The code is v2: it carries
    /// the pack's name, game version, loader and file list
    /// (references only — the `.jar` files are downloaded on
    /// import) and, when `include_overrides` is true, the
    /// instance's overrides (`config/`, `defaultconfigs/`,
    /// `scripts/`, `kubejs/`) embedded and bzip2-compressed.
    /// With `include_overrides` false the code carries no
    /// overrides at all — the fallback for packs too big for
    /// a code with overrides. An instance without an import
    /// record has nothing to share.
    pub fn generate_modpack_share_code(
        &self,
        id: Uuid,
        include_overrides: bool,
    ) -> launcher_core::Result<ShareCodeOutcome> {
        let record = self.get_instance_modpack(id)?.ok_or_else(|| {
            LauncherError::validation(
                "this instance was not imported from a modpack, so there is no file list to share",
            )
        })?;
        let instance = self.get_instance(id)?;
        let game_dir = crate::layout::SharedLayout::game_dir(&instance);
        encode_share_code_for_record(&record, &game_dir, include_overrides).map_err(modpack_err)
    }

    /// Import a modpack from a share code (or an
    /// `stratus://modpack?code=...` link) into a new instance.
    /// The code is fully validated before any instance is
    /// created, so an invalid code leaves no orphan instance
    /// behind. The import then follows the same
    /// `InstallModpack` pipeline as a ZIP import (game and
    /// loader as child jobs, `resolve_files`, SHA-1
    /// validation, unavailable files reported) — except there
    /// is no archive: a v2 code's embedded overrides are
    /// written into the game directory instead.
    pub async fn import_modpack_from_code(
        &self,
        code: &str,
        name: Option<String>,
    ) -> launcher_core::Result<launcher_core::Job> {
        let payload = decode_share_code(code).map_err(modpack_err)?;
        let (manifest, record) = parsed_modpack_from_share_code(&payload);
        let prepared = PreparedImport {
            archive_path: None,
            archive_is_temp: false,
            manifest,
            record,
            code_overrides: payload.overrides,
        };
        self.start_import(prepared, name).await
    }

    /// Create the instance for a prepared import and start its
    /// `InstallModpack` job. Shared by ZIP/provider imports and
    /// share-code imports: by the time this runs, the manifest
    /// is already known and validated.
    async fn start_import(
        &self,
        prepared: PreparedImport,
        name: Option<String>,
    ) -> launcher_core::Result<launcher_core::Job> {
        let name = name
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .unwrap_or(&prepared.manifest.name)
            .to_string();
        validate_instance_name(&name)?;
        let instance = self
            .create_instance(CreateInstanceInput {
                name: name.clone(),
                game_version: prepared.manifest.game_version.clone(),
                loader: prepared.manifest.loader.clone(),
                memory_min_mb: None,
                memory_max_mb: None,
                resolution: None,
                java_executable: None,
            })
            .await?;
        // Record where the instance came from, before the import
        // job starts (so the Library can show it even while the
        // import is running). A share-code import records
        // `share-code` as its origin; a ZIP import records `zip`
        // and a provider import its provider.
        let mut with_modpack = instance.clone();
        with_modpack.modpack = Some(ModpackInfo {
            provider: if prepared
                .record
                .source
                .as_deref()
                .is_some_and(|s| s == modpack_manager::SHARE_CODE_SOURCE)
            {
                modpack_manager::SHARE_CODE_SOURCE.to_string()
            } else {
                prepared
                    .record
                    .provider
                    .map(|p| p.as_str().to_string())
                    .unwrap_or_else(|| "zip".to_string())
            },
            project_id: prepared.record.project_id.clone(),
            version_id: prepared.record.version_id.clone(),
            name: prepared.manifest.name.clone(),
            version_name: prepared.manifest.version.clone(),
        });
        with_modpack.touch();
        self.persist_instance(&with_modpack)?;

        let staging_archive = match &prepared.archive_path {
            Some(source) => Some(
                self.modpack_installer
                    .stage_archive_file(instance.id, source, prepared.archive_is_temp)
                    .await?,
            ),
            // A share-code import has no archive: the installer
            // skips override extraction.
            None => None,
        };
        let job = self
            .jobs
            .create(
                JobType::InstallModpack,
                Some(instance.id),
                Some(format!(
                    "Import modpack {} for {}",
                    prepared.manifest.name, instance.name
                )),
            )
            .await?;
        let installer = Arc::clone(&self.modpack_installer);
        let job_id = job.id;
        let manifest = prepared.manifest;
        let record = prepared.record;
        let code_overrides = prepared.code_overrides;
        tokio::spawn(async move {
            installer
                .run(
                    job_id,
                    instance.id,
                    staging_archive,
                    manifest,
                    record,
                    code_overrides,
                )
                .await;
        });
        Ok(job)
    }

    /// Inspect the archive behind an import request and return
    /// its bytes, manifest and import record. For a provider
    /// source the archive is downloaded first (to a temporary
    /// file that is deleted afterwards).
    async fn prepare_import(
        &self,
        request: &ImportModpackRequest,
    ) -> launcher_core::Result<PreparedImport> {
        match &request.source {
            ImportSource::Zip { zip_path } => {
                // Reject an oversized archive from its metadata
                // before opening it, and inspect it from disk —
                // the archive is never read whole into memory.
                let size = tokio::fs::metadata(zip_path)
                    .await
                    .map(|m| m.len())
                    .map_err(|e| LauncherError::Io(e.to_string()))?;
                if size > MAX_IMPORT_ARCHIVE_BYTES {
                    return Err(LauncherError::validation(format!(
                        "modpack archive is {size} bytes, more than the limit of {MAX_IMPORT_ARCHIVE_BYTES}"
                    )));
                }
                let inspected = inspect_archive_file(zip_path).map_err(modpack_err)?;
                let record = ImportedModpack {
                    provider: None,
                    format: inspected.manifest.format,
                    project_id: None,
                    version_id: None,
                    name: inspected.manifest.name.clone(),
                    version: inspected.manifest.version.clone(),
                    game_version: inspected.manifest.game_version.clone(),
                    loader: inspected.manifest.loader.clone(),
                    files: inspected.manifest.files.clone(),
                    unavailable: Vec::new(),
                    source: None,
                };
                Ok(PreparedImport {
                    archive_path: Some(zip_path.clone()),
                    archive_is_temp: false,
                    manifest: inspected.manifest,
                    record,
                    code_overrides: Vec::new(),
                })
            }
            ImportSource::Provider {
                provider,
                project_id,
                version_id,
            } => {
                let project = self
                    .modpack_manager
                    .get_project(*provider, project_id)
                    .await
                    .map_err(modpack_err)?;
                let versions = self
                    .modpack_manager
                    .get_versions(*provider, project_id, None, None)
                    .await
                    .map_err(modpack_err)?;
                let version = versions
                    .iter()
                    .find(|v| v.version_id == *version_id)
                    .ok_or_else(|| {
                        LauncherError::validation(format!(
                            "modpack version {version_id} was not found for project {project_id}"
                        ))
                    })?;
                let file = match version.files.iter().find(|f| f.url.is_some()) {
                    Some(file) => file.clone(),
                    None => {
                        if version.files.is_empty() {
                            // Providers whose versions have no single
                            // archive (ATLauncher, FTB, Technic) publish
                            // a file list instead: fetch the install
                            // manifest (game version, loader, files with
                            // direct URLs) plus, optionally, one archive
                            // to extract over the game directory.
                            return self
                                .prepare_manifest_import(
                                    *provider, project_id, version_id, &project,
                                )
                                .await;
                        }
                        // The version lists files but none carries a
                        // download URL (CurseForge lists
                        // `downloadUrl: null` for some files): resolve
                        // the single archive through the provider
                        // instead of treating this as a manifest
                        // provider, whose `install_manifest` only
                        // returns `Unsupported` for archive providers.
                        // For CurseForge the version id is the file id.
                        match self
                            .modpack_manager
                            .get_file(*provider, project_id, version_id)
                            .await
                        {
                            Ok(resolved) => {
                                if resolved.url.is_none() {
                                    return Err(LauncherError::Operation(format!(
                                        "{} não retornou URL de download para este arquivo",
                                        provider.display_name()
                                    )));
                                }
                                resolved
                            }
                            // Providers without a per-file lookup
                            // (ATLauncher, FTB, Modrinth, Technic)
                            // keep the manifest path.
                            Err(ModpackError::Unsupported(_)) => {
                                return self
                                    .prepare_manifest_import(
                                        *provider, project_id, version_id, &project,
                                    )
                                    .await;
                            }
                            Err(err) => return Err(modpack_err(err)),
                        }
                    }
                };
                let url = file.url.clone().unwrap_or_default();
                let archive_path = self
                    .modpack_installer
                    .download_archive(&url, file.sha1.clone(), file.size)
                    .await
                    .map_err(|e| LauncherError::Operation(e.to_string()))?;
                // A download that fails inspection leaves no
                // temporary file behind.
                let inspected = match inspect_archive_file(&archive_path) {
                    Ok(inspected) => inspected,
                    Err(err) => {
                        let _ = tokio::fs::remove_file(&archive_path).await;
                        return Err(modpack_err(err));
                    }
                };
                // The downloaded archive is authoritative for the
                // game version / loader: a provider version whose
                // archive disagrees with the listing is rejected
                // rather than installed with the wrong version.
                let record = ImportedModpack {
                    provider: Some(*provider),
                    format: inspected.manifest.format,
                    project_id: Some(project_id.clone()),
                    version_id: Some(version_id.clone()),
                    name: project.name.clone(),
                    version: Some(version.version_number.clone()),
                    game_version: inspected.manifest.game_version.clone(),
                    loader: inspected.manifest.loader.clone(),
                    files: inspected.manifest.files.clone(),
                    unavailable: Vec::new(),
                    source: None,
                };
                Ok(PreparedImport {
                    archive_path: Some(archive_path),
                    archive_is_temp: true,
                    manifest: inspected.manifest,
                    record,
                    code_overrides: Vec::new(),
                })
            }
        }
    }

    /// Prepare a provider import whose version has no single
    /// downloadable archive (ATLauncher, FTB, Technic): the
    /// install manifest *is* the manifest, fetched from the
    /// provider. When the plan carries an overrides archive
    /// (ATLauncher's `Configs.zip`, a Technic single-zip pack)
    /// it is downloaded (hash-validated when the provider
    /// supplies a hash) and becomes the import's archive, to
    /// be extracted over the game directory at step 5.
    async fn prepare_manifest_import(
        &self,
        provider: ProviderKind,
        project_id: &str,
        version_id: &str,
        project: &ModpackSummary,
    ) -> launcher_core::Result<PreparedImport> {
        let mut plan = self
            .modpack_manager
            .install_manifest(provider, project_id, version_id)
            .await
            .map_err(modpack_err)?;
        let archive_path = match &plan.overrides_archive {
            Some(archive) => Some(
                self.modpack_installer
                    .download_archive(&archive.url, archive.sha1.clone(), archive.size)
                    .await
                    .map_err(|e| LauncherError::Operation(e.to_string()))?,
            ),
            None => None,
        };
        // Technic single-zip packs: the Platform API reports no
        // loader, so the zip itself is the only source —
        // `bin/version.json` (Fabric/Quilt/Forge/NeoForge) or
        // `bin/modpack.jar` (Forge). Without this the pack
        // installs as Vanilla in silence. The zip evidence only
        // fills a loader the manifest does not already state. A
        // Forge universal jar whose version is unknown
        // (`bin/modpack.jar` present, no version anywhere) fails
        // the import with an actionable error instead of
        // launching Vanilla in silence; a zip that says nothing
        // at all keeps the previous behaviour (Vanilla).
        if plan.manifest.format == ModpackFormat::Technic
            && plan.manifest.loader.is_none()
            && let Some(path) = &archive_path
        {
            match modpack_manager::inspect_technic_zip_file(path) {
                Ok(info) => {
                    if let Some(loader) = info.loader.and_then(|l| l.as_loader()) {
                        if is_valid_loader_version(loader.version.trim()) {
                            info!(
                                loader_kind = loader.kind.as_str(),
                                loader_version = %loader.version,
                                "Technic pack loader detected from the archive"
                            );
                            plan.manifest.loader = Some(loader);
                        } else {
                            warn!(
                                loader_version = %loader.version,
                                "Technic pack loader version from the archive is not valid, ignoring it"
                            );
                        }
                    }
                    if info.has_modpack_jar && plan.manifest.loader.is_none() {
                        return Err(modpack_err(ModpackError::Unsupported(format!(
                            "este modpack Technic usa Forge, mas a versão do Forge não pôde ser determinada a partir do arquivo (bin/modpack.jar sem versão); veja a versão do Forge na página do modpack e instale-a manualmente numa instância {}",
                            plan.manifest.game_version
                        ))));
                    }
                }
                Err(err) => {
                    warn!("could not inspect Technic pack archive for a loader: {err}")
                }
            }
        }
        let record = ImportedModpack {
            provider: Some(provider),
            format: plan.manifest.format,
            project_id: Some(project_id.to_string()),
            version_id: Some(version_id.to_string()),
            name: project.name.clone(),
            version: Some(
                plan.manifest
                    .version
                    .clone()
                    .unwrap_or_else(|| version_id.to_string()),
            ),
            game_version: plan.manifest.game_version.clone(),
            loader: plan.manifest.loader.clone(),
            files: plan.manifest.files.clone(),
            unavailable: Vec::new(),
            source: None,
        };
        Ok(PreparedImport {
            archive_path,
            archive_is_temp: true,
            manifest: plan.manifest,
            record,
            code_overrides: Vec::new(),
        })
    }

    /// Export an instance as a modpack archive in the target
    /// provider's format. The archive references the pack's
    /// files (download URLs / project ids from the import
    /// record) instead of containing mod JARs; configuration
    /// (`config/`, `resourcepacks/`, …) is copied into
    /// `overrides`. Files that cannot be represented in the
    /// target format are reported in `skipped`, not silently
    /// dropped. `output_path` defaults to
    /// `<data-root>/exports/<name>-<version>.<ext>`.
    pub async fn export_modpack(
        &self,
        id: Uuid,
        provider: ProviderKind,
        output_path: Option<PathBuf>,
    ) -> launcher_core::Result<ExportModpackOutcome> {
        let instance = self.get_instance(id)?;
        let record = self.get_instance_modpack(id)?.ok_or_else(|| {
            LauncherError::validation(
                "this instance was not imported from a modpack, so there is no import record to export from",
            )
        })?;
        let name = instance
            .modpack
            .as_ref()
            .map(|m| m.name.clone())
            .unwrap_or_else(|| instance.name.clone());
        let version = record
            .version
            .clone()
            .unwrap_or_else(|| "1.0.0".to_string());
        let game_dir = crate::layout::SharedLayout::game_dir(&instance);
        let outcome = match provider {
            ProviderKind::Modrinth => {
                modpack_manager::build_modrinth_export(&game_dir, &record, &name, &version)
                    .map_err(modpack_err)?
            }
            ProviderKind::CurseForge => {
                modpack_manager::build_curseforge_export(&game_dir, &record, &name, &version)
                    .map_err(modpack_err)?
            }
            // ATLauncher, FTB and Technic publish no export
            // format Stratus can write (their packs are defined
            // by a server-side manifest, not by a ZIP the
            // launcher assembles). Say so honestly instead of
            // writing a file another launcher cannot read.
            ProviderKind::ATLauncher | ProviderKind::FTB | ProviderKind::Technic => {
                return Err(LauncherError::validation(format!(
                    "export to {} is not supported",
                    provider.display_name()
                )));
            }
        };
        let path = match output_path {
            Some(path) => path,
            None => self
                .config
                .effective_data_root()
                .join("exports")
                .join(&outcome.file_name),
        };
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| LauncherError::Io(e.to_string()))?;
        }
        tokio::fs::write(&path, &outcome.bytes)
            .await
            .map_err(|e| LauncherError::Io(e.to_string()))?;
        info!(instance_id = %id, path = %path.display(), "modpack exported");
        Ok(ExportModpackOutcome {
            path,
            skipped: outcome.skipped,
        })
    }
}

struct PreparedImport {
    /// Path of the archive to import: the user's ZIP on disk, or
    /// the temporary download for a provider version. `None` for
    /// a share-code import, which has no archive (and therefore
    /// no overrides to extract from one). The archive is
    /// referenced by path, never held in memory — it can be up
    /// to 2 GiB.
    archive_path: Option<PathBuf>,
    /// `true` when `archive_path` is a temporary provider
    /// download that the staging step may move (delete) instead
    /// of copying; `false` for the user's own ZIP, which must
    /// never be moved or deleted.
    archive_is_temp: bool,
    manifest: ParsedModpack,
    record: ImportedModpack,
    /// Overrides embedded in a v2 share code, written into
    /// the game directory by the import pipeline. Empty for
    /// ZIP/provider imports (their overrides come from the
    /// archive) and for v1 codes (which carry none).
    code_overrides: Vec<ShareOverride>,
}

/// Owns one modpack import. Cloneable so the instance manager
/// can rebuild it with test overrides; the background task holds
/// an `Arc` of it.
#[derive(Clone)]
pub struct ModpackInstaller {
    config: launcher_config::AppConfig,
    db_path: PathBuf,
    jobs: JobManager,
    sink: Arc<dyn EventSink>,
    vanilla: Arc<VanillaInstaller>,
    loader_installer: Arc<LoaderInstaller>,
    loader_manager: Arc<loader_manager::LoaderManager>,
    modpack_manager: Arc<ModpackManager>,
    downloads: DownloadManager,
    allow_insecure: bool,
}

impl ModpackInstaller {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        config: launcher_config::AppConfig,
        jobs: JobManager,
        sink: Arc<dyn EventSink>,
        vanilla: Arc<VanillaInstaller>,
        loader_installer: Arc<LoaderInstaller>,
        loader_manager: Arc<loader_manager::LoaderManager>,
        modpack_manager: Arc<ModpackManager>,
    ) -> Self {
        let db_path = config.database_path();
        Self {
            config,
            db_path,
            jobs,
            sink,
            vanilla,
            loader_installer,
            loader_manager,
            modpack_manager,
            downloads: DownloadManager::new(),
            allow_insecure: false,
        }
    }

    /// Test override: use a different modpack manager (e.g. one
    /// pointed at a local fixture server).
    pub fn with_modpack_manager(mut self, manager: Arc<ModpackManager>) -> Self {
        self.modpack_manager = manager;
        self
    }

    /// Test override: use a different Vanilla installer (e.g.
    /// one pointed at a local fixture manifest).
    pub fn with_vanilla_installer(mut self, vanilla: Arc<VanillaInstaller>) -> Self {
        self.vanilla = vanilla;
        self
    }

    /// Test override: use a different loader installer.
    pub fn with_loader_installer(mut self, installer: Arc<LoaderInstaller>) -> Self {
        self.loader_installer = installer;
        self
    }

    /// Test override: use a different loader manager.
    pub fn with_loader_manager(mut self, manager: Arc<loader_manager::LoaderManager>) -> Self {
        self.loader_manager = manager;
        self
    }

    /// Test override: allow `http://` loopback downloads.
    pub fn with_allow_insecure(mut self, allow: bool) -> Self {
        self.allow_insecure = allow;
        self.downloads = DownloadManager::with_options(3, allow);
        self
    }

    /// Download a provider archive to a temporary file (used
    /// while preparing a provider import). Returns the path of
    /// the downloaded file; the caller inspects it from disk and
    /// stages it. The archive is never loaded into memory.
    pub async fn download_archive(
        &self,
        url: &str,
        sha1: Option<String>,
        size: Option<u64>,
    ) -> Result<PathBuf> {
        let path = self
            .config
            .effective_data_root()
            .join("staging")
            .join("modpack-downloads")
            .join(format!("{}.bin", Uuid::new_v4()));
        let cancel = Arc::new(AtomicBool::new(false));
        self.downloads
            .download(
                &DownloadRequest {
                    url: url.to_string(),
                    destination: path.clone(),
                    expected_sha1: sha1,
                    expected_size: size,
                },
                |_| {},
                &cancel,
            )
            .await?;
        let size = tokio::fs::metadata(&path)
            .await
            .map(|m| m.len())
            .map_err(|e| ModpackInstallError::Io(e.to_string()))?;
        if size > MAX_IMPORT_ARCHIVE_BYTES {
            let _ = tokio::fs::remove_file(&path).await;
            return Err(ModpackInstallError::Launcher(LauncherError::Operation(
                format!(
                    "modpack archive is {size} bytes, more than the limit of {MAX_IMPORT_ARCHIVE_BYTES}"
                ),
            )));
        }
        Ok(path)
    }

    /// Download one file (a mod JAR) to a temporary file under
    /// the staging directory, keeping its file name so
    /// `mod_manager::add_mod` can install it from there. The
    /// caller validates the name first (provider file names are
    /// untrusted); the download itself is hash/size validated
    /// when the provider supplies them, and a file over the mod
    /// size cap is refused before downloading.
    pub async fn download_file(
        &self,
        url: &str,
        sha1: Option<String>,
        size: Option<u64>,
        file_name: &str,
    ) -> Result<PathBuf> {
        if let Some(size) = size
            && size > mod_manager::MAX_MOD_BYTES
        {
            return Err(ModpackInstallError::Launcher(LauncherError::Operation(
                format!(
                    "mod file is {size} bytes, over the limit of {}",
                    mod_manager::MAX_MOD_BYTES
                ),
            )));
        }
        let path = self
            .config
            .effective_data_root()
            .join("staging")
            .join("mod-downloads")
            .join(format!("{}", Uuid::new_v4()))
            .join(file_name);
        let cancel = Arc::new(AtomicBool::new(false));
        self.downloads
            .download(
                &DownloadRequest {
                    url: url.to_string(),
                    destination: path.clone(),
                    expected_sha1: sha1,
                    expected_size: size,
                },
                |_| {},
                &cancel,
            )
            .await?;
        Ok(path)
    }

    /// Stage an archive file under the modpack staging directory
    /// so the background import can read it. A temporary
    /// provider download is moved (`take` — a rename inside the
    /// data root, so no second copy is written); the user's ZIP
    /// is copied, so the original is never moved or deleted.
    /// This is deliberately *not* under the instance's Vanilla
    /// staging directory (`staging/<instance-id>`): the Vanilla
    /// installer clears that directory when its version marker
    /// differs, which would delete the archive before the
    /// overrides are extracted.
    pub async fn stage_archive_file(
        &self,
        instance_id: Uuid,
        source: &Path,
        take: bool,
    ) -> launcher_core::Result<PathBuf> {
        let dir = self
            .config
            .effective_data_root()
            .join("staging")
            .join("modpack-archives")
            .join(instance_id.to_string());
        tokio::fs::create_dir_all(&dir)
            .await
            .map_err(|e| LauncherError::Io(e.to_string()))?;
        let path = dir.join("archive.zip");
        if take {
            tokio::fs::rename(source, &path)
                .await
                .map_err(|e| LauncherError::Io(e.to_string()))?;
        } else {
            tokio::fs::copy(source, &path)
                .await
                .map_err(|e| LauncherError::Io(e.to_string()))?;
        }
        Ok(path)
    }

    /// Entry point for the background task spawned by
    /// `InstanceManager::import_modpack` /
    /// `import_modpack_from_code`. Never panics; every outcome
    /// is recorded on the job and the instance. `archive_path`
    /// is `None` for a share-code import (no archive, no
    /// overrides to extract from one); `code_overrides` is the
    /// v2 code's embedded overrides instead.
    pub async fn run(
        &self,
        job_id: Uuid,
        instance_id: Uuid,
        archive_path: Option<PathBuf>,
        manifest: ParsedModpack,
        record: ImportedModpack,
        code_overrides: Vec<ShareOverride>,
    ) {
        match self
            .run_inner(
                job_id,
                instance_id,
                archive_path.as_deref(),
                &manifest,
                &record,
                &code_overrides,
            )
            .await
        {
            Ok(()) => {
                info!(job_id = %job_id, instance_id = %instance_id, "modpack import complete");
            }
            Err(ModpackInstallError::Cancelled) => {
                // Two-phase cancel (A-9): the worker observed the
                // request; settle the job as cancelled now.
                let _ = self.jobs.mark_cancelled(job_id).await;
                if let Ok(instance) = self.load_instance(instance_id) {
                    if instance.install_status == InstallStatus::Installing {
                        let _ = self
                            .mark_status(instance_id, InstallStatus::NotInstalled, None)
                            .await;
                    }
                }
                info!(job_id = %job_id, "modpack import cancelled");
            }
            Err(err) => {
                warn!(job_id = %job_id, "modpack import failed: {err}");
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
                let (event, payload) =
                    EventPayload::instance_changed(instance_id, InstanceChange::InstallFailed);
                self.sink.emit(event, payload);
            }
        }
        if let Some(path) = &archive_path {
            let _ = tokio::fs::remove_file(path).await;
        }
    }

    async fn run_inner(
        &self,
        job_id: Uuid,
        instance_id: Uuid,
        archive_path: Option<&Path>,
        manifest: &ParsedModpack,
        record: &ImportedModpack,
        code_overrides: &[ShareOverride],
    ) -> Result<()> {
        let instance = self.load_instance(instance_id)?;
        let game_dir = crate::layout::SharedLayout::game_dir(&instance);

        // 1. Resolve the manifest's files. Unresolvable files
        // are reported, not fatal.
        self.set_stage(job_id, "Resolvendo arquivos do modpack")
            .await?;
        let resolver = self.resolver_for(record);
        let resolution = resolve_files(&manifest.files, resolver.as_deref()).await?;
        if !resolution.unavailable.is_empty() {
            warn!(
                job_id = %job_id,
                unavailable = resolution.unavailable.len(),
                "modpack has files that could not be resolved: {}",
                resolution
                    .unavailable
                    .iter()
                    .map(|u| u.description.clone())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }

        // 2. Vanilla game, as its own child job (transactional,
        // with its own staging and resume, exactly like a manual
        // Vanilla install).
        self.set_stage(job_id, "Instalando Minecraft").await?;
        self.run_child_install(job_id, instance_id).await?;
        // The Vanilla installer marks the instance Installed;
        // reload it for the steps below.
        let instance = self.load_instance(instance_id)?;
        if instance.install_status != InstallStatus::Installed {
            return Err(ModpackInstallError::Launcher(LauncherError::Operation(
                "the Vanilla install finished without marking the instance installed".to_string(),
            )));
        }

        // 3. Loader, as its own child job (all loaders: the
        // Fabric/Quilt meta APIs and the Prism Meta for
        // Forge/NeoForge). A failed loader install does not fail
        // the import — the game and the pack files are still
        // installed, and the loader error stays visible on the
        // instance.
        if let Some(loader) = &manifest.loader {
            self.set_stage(job_id, "Instalando loader").await?;
            if let Err(err) = self
                .run_child_loader(job_id, instance_id, loader.clone())
                .await
            {
                warn!(job_id = %job_id, "loader install failed during modpack import: {err}");
            }
        }

        // 4. Download the resolved modpack files into the game
        //    directory (mods/, …).
        self.set_stage(job_id, "Baixando arquivos do modpack")
            .await?;
        let mut downloaded_refs = self
            .download_files(job_id, &resolution.resolved, &game_dir)
            .await?;
        // 4b. Technic (Solder) files are per-mod ZIPs: extract
        // each one into the game directory and replace it in
        // the record with the entries it contained (the ZIP
        // itself is deleted). A ZIP that fails to extract fails
        // the import — a half-extracted mod is worse than none.
        if manifest.format == ModpackFormat::Technic {
            downloaded_refs = self
                .extract_technic_zips(job_id, downloaded_refs, &game_dir)
                .await?;
        }

        // 5. Extract the pack's overrides (never executing
        // anything from the archive). A share-code import has
        // no archive, so there is nothing to extract here — a
        // v2 code's overrides are written in step 5b instead.
        // ATLauncher and Technic manifest imports have no
        // overrides directory: their archive *is* the game
        // content (ATLauncher's `Configs.zip`, a Technic
        // single-zip pack), so the whole archive is extracted
        // instead.
        if let Some(archive_path) = archive_path {
            self.set_stage(job_id, "Aplicando arquivos do modpack")
                .await?;
            self.check_cancelled(job_id).await?;
            // The archive stays on disk: extraction streams from
            // the staged file instead of loading the whole archive
            // into memory a second time.
            let archive_path = archive_path.to_path_buf();
            let overrides_dir = manifest.overrides_dir.clone();
            let overrides_archive = archive_path.clone();
            let extract_all = matches!(
                manifest.format,
                ModpackFormat::ATLauncher | ModpackFormat::Technic
            );
            // Cloned for the closure: `game_dir` is still
            // needed below (step 5b, code overrides).
            let extract_game_dir = game_dir.clone();
            let extracted = tokio::task::spawn_blocking(move || {
                if extract_all {
                    extract_archive_file(&overrides_archive, &extract_game_dir)
                } else {
                    extract_overrides_file(&overrides_archive, &overrides_dir, &extract_game_dir)
                }
            })
            .await
            .map_err(|e| ModpackInstallError::Io(e.to_string()))??;
            info!(job_id = %job_id, extracted = extracted.len(), "modpack overrides extracted");

            // 5b. CurseForge packs can carry a `profileImage/`
            // folder at the archive root with the pack's artwork.
            // Preserve the first image at the instance root (NOT
            // inside `minecraft/`, which is game content) so the
            // Library can show it on the card instead of the
            // loader icon. A missing or invalid image is skipped,
            // never fatal to the import.
            if manifest.format == ModpackFormat::CurseForge {
                let instance_dir = PathBuf::from(&instance.game_directory);
                let image_archive = archive_path.clone();
                match tokio::task::spawn_blocking(move || {
                    extract_profile_image_file(&image_archive, &instance_dir)
                })
                .await
                {
                    Ok(Ok(Some(relative))) => info!(
                        job_id = %job_id,
                        path = %relative.display(),
                        "modpack profile image preserved"
                    ),
                    Ok(Ok(None)) => {}
                    Ok(Err(err)) => warn!(
                        job_id = %job_id,
                        "profile image extraction failed, continuing without it: {err}"
                    ),
                    Err(err) => warn!(
                        job_id = %job_id,
                        "profile image task failed, continuing without it: {err}"
                    ),
                }
            }
        }

        // 5b. A v2 share code carries the pack's overrides
        // inside the code itself: write them into the game
        // directory (data only, never executed). ZIP/provider
        // imports have no code overrides, so this is a no-op
        // for them; a v1 code has none either.
        if !code_overrides.is_empty() {
            self.set_stage(job_id, "Aplicando arquivos do modpack")
                .await?;
            self.check_cancelled(job_id).await?;
            let game_dir = game_dir.clone();
            let overrides = code_overrides.to_vec();
            let written =
                tokio::task::spawn_blocking(move || write_share_overrides(&game_dir, &overrides))
                    .await
                    .map_err(|e| ModpackInstallError::Io(e.to_string()))??;
            info!(job_id = %job_id, written = written.len(), "share-code overrides written");
        }

        // 6. Write the import record, index the files, complete.
        let mut final_record = record.clone();
        final_record.files = downloaded_refs
            .iter()
            .map(|r| ModpackFileRef {
                path: r.path.clone(),
                sha1: r.sha1.clone(),
                md5: r.reference.md5.clone(),
                size: r.size,
                url: Some(r.url.clone()),
                project_id: r.reference.project_id,
                file_id: r.reference.file_id,
                required: r.reference.required,
                // D-7: files downloaded without an upstream hash
                // stay flagged in the record.
                unverified: r.unverified,
            })
            .collect();
        final_record.unavailable = resolution.unavailable.clone();
        self.write_record(&instance, &final_record)?;
        {
            let files: Vec<InstalledFile> = downloaded_refs
                .iter()
                .map(|r| {
                    InstalledFile::new(
                        instance.id,
                        "modpack_file",
                        r.path.clone(),
                        r.sha1.clone(),
                        r.size,
                    )
                })
                .collect();
            // Always called, even with zero files (P-9): the
            // `DELETE` inside clears stale rows from a previous
            // import instead of leaving them behind.
            let conn = self.connect()?;
            installed_files::replace_modpack_files(&conn, &instance.id, &files)?;
        }
        self.jobs.complete(job_id).await?;
        let (event, payload) = EventPayload::instance_changed(instance_id, InstanceChange::Updated);
        self.sink.emit(event, payload);
        Ok(())
    }

    /// The provider client that can resolve this pack's files:
    /// the pack's own provider when it has one, otherwise the
    /// CurseForge client (the only one that resolves by
    /// project/file id) when configured.
    fn resolver_for(&self, record: &ImportedModpack) -> Option<Arc<dyn ModpackProvider>> {
        if let Some(provider) = record.provider {
            if let Some(client) = self.modpack_manager.provider(provider) {
                if client.is_configured() {
                    return Some(client);
                }
            }
        }
        if record.format == ModpackFormat::CurseForge {
            if let Some(client) = self.modpack_manager.provider(ProviderKind::CurseForge) {
                if client.is_configured() {
                    return Some(client);
                }
            }
        }
        None
    }

    /// Run the Vanilla install as a child job and wait for it to
    /// finish. Cancelling the parent job cancels the child.
    async fn run_child_install(&self, parent_job_id: Uuid, instance_id: Uuid) -> Result<()> {
        let instance = self.load_instance(instance_id)?;
        let child = self
            .jobs
            .create(
                JobType::InstallGame,
                Some(instance_id),
                Some(format!(
                    "Install Minecraft {} for {}",
                    instance.game_version, instance.name
                )),
            )
            .await?;
        let vanilla = Arc::clone(&self.vanilla);
        let child_id = child.id;
        tokio::spawn(async move {
            vanilla.run(child_id, instance_id).await;
        });
        self.wait_for_child(parent_job_id, child_id).await
    }

    /// Run a loader install as a child job and wait for it.
    /// Returns the loader install error (if any) so the caller
    /// can decide whether to continue.
    async fn run_child_loader(
        &self,
        parent_job_id: Uuid,
        instance_id: Uuid,
        loader: Loader,
    ) -> Result<()> {
        let instance = self.load_instance(instance_id)?;
        let child = self
            .jobs
            .create(
                JobType::InstallLoader,
                Some(instance_id),
                Some(format!(
                    "Install {} {} for {}",
                    loader.kind.as_str(),
                    loader.version,
                    instance.name
                )),
            )
            .await?;
        let installer = Arc::clone(&self.loader_installer);
        let child_id = child.id;
        tokio::spawn(async move {
            installer.run(child_id, instance_id, loader).await;
        });
        self.wait_for_child(parent_job_id, child_id).await
    }

    /// Wait for a child job to reach a terminal state. A child
    /// failure fails the import with the child's error message;
    /// a parent cancel cancels the child and fails with
    /// `Cancelled`.
    async fn wait_for_child(&self, parent_job_id: Uuid, child_id: Uuid) -> Result<()> {
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            let parent = self.jobs.get(parent_job_id).await?;
            if parent.state == JobState::Cancelled || parent.state == JobState::Cancelling {
                let _ = self.jobs.cancel(child_id).await;
                return Err(ModpackInstallError::Cancelled);
            }
            let child = self.jobs.get(child_id).await?;
            match child.state {
                JobState::Completed => return Ok(()),
                JobState::Failed => {
                    let message = child
                        .error
                        .map(|e| e.message)
                        .unwrap_or_else(|| "child install failed".to_string());
                    return Err(ModpackInstallError::Launcher(LauncherError::Operation(
                        message,
                    )));
                }
                JobState::Cancelled => return Err(ModpackInstallError::Cancelled),
                _ => continue,
            }
        }
    }

    /// Extract every downloaded Technic ZIP into the game
    /// directory and replace it in the record with the entries
    /// it contained. The ZIP itself is deleted afterwards. An
    /// extracted entry inherits the ZIP's verification: the ZIP
    /// was hash-verified at download time, so the entries it
    /// contains are not flagged `unverified`.
    async fn extract_technic_zips(
        &self,
        job_id: Uuid,
        downloaded: Vec<DownloadedRef>,
        game_dir: &Path,
    ) -> Result<Vec<DownloadedRef>> {
        let mut expanded = Vec::with_capacity(downloaded.len());
        for downloaded_ref in downloaded {
            let is_zip = downloaded_ref.path.to_ascii_lowercase().ends_with(".zip");
            if !is_zip {
                expanded.push(downloaded_ref);
                continue;
            }
            self.check_cancelled(job_id).await?;
            let zip_path = game_dir.join(&downloaded_ref.path);
            let dest = game_dir.to_path_buf();
            let zip_for_extract = zip_path.clone();
            let extracted =
                tokio::task::spawn_blocking(move || extract_archive_file(&zip_for_extract, &dest))
                    .await
                    .map_err(|e| ModpackInstallError::Io(e.to_string()))??;
            let _ = tokio::fs::remove_file(&zip_path).await;
            for relative in extracted {
                let path = game_dir.join(&relative);
                let sha1 = sha1_file(&path).await?;
                let size = tokio::fs::metadata(&path).await?.len();
                let mut reference = downloaded_ref.reference.clone();
                reference.path = relative.to_string_lossy().replace('\\', "/");
                expanded.push(DownloadedRef {
                    reference,
                    path: relative.to_string_lossy().replace('\\', "/"),
                    url: downloaded_ref.url.clone(),
                    sha1: Some(sha1),
                    size: Some(size),
                    unverified: downloaded_ref.unverified,
                });
            }
        }
        Ok(expanded)
    }

    /// Download the resolved modpack files into the instance's
    /// `.minecraft` directory, with real byte progress on the
    /// parent job. Returns the resolved references with their
    /// real paths/hashes filled in.
    async fn download_files(
        &self,
        job_id: Uuid,
        files: &[modpack_manager::ResolvedFile],
        game_dir: &Path,
    ) -> Result<Vec<DownloadedRef>> {
        let cancel = Arc::new(AtomicBool::new(false));
        let total_bytes: u64 = files.iter().filter_map(|f| f.reference.size).sum();
        let (progress_tx, progress_rx) = mpsc::channel::<ProgressMsg>(128);
        let reporter = ProgressReporter::new(
            self.jobs.clone(),
            job_id,
            total_bytes,
            Arc::clone(&cancel),
            progress_rx,
        );
        let reporter_handle = tokio::spawn(async move { reporter.run().await });
        let counter = Arc::new(ByteCounter::default());
        let mut downloaded = Vec::with_capacity(files.len());
        for (i, file) in files.iter().enumerate() {
            self.check_cancelled(job_id).await?;
            let _ = progress_tx
                .try_send(ProgressMsg::Stage(format!(
                    "Baixando arquivos do modpack ({}/{})",
                    i + 1,
                    files.len()
                )))
                .ok();
            let destination = game_dir.join(&file.path);
            // D-1, defence in depth: the resolved path is
            // validated upstream (provider file names and
            // manifest paths), but never trust a join blindly —
            // refuse any destination outside the instance's game
            // directory before downloading anything.
            if !destination.starts_with(game_dir) {
                return Err(ModpackInstallError::Launcher(LauncherError::Operation(
                    format!(
                        "refusing to download modpack file outside the instance directory: '{}'",
                        file.path
                    ),
                )));
            }
            let tx = progress_tx.clone();
            let counter = Arc::clone(&counter);
            let cancel_flag = Arc::clone(&cancel);
            self.downloads
                .download(
                    &DownloadRequest {
                        url: file.url.clone(),
                        destination: destination.clone(),
                        expected_sha1: file.reference.sha1.clone(),
                        expected_size: file.reference.size,
                    },
                    |progress| {
                        let _ = tx.try_send(ProgressMsg::Bytes {
                            downloaded: counter.aggregate(progress.downloaded),
                        });
                    },
                    &cancel_flag,
                )
                .await
                .map_err(|e| {
                    ModpackInstallError::Launcher(LauncherError::Operation(format!(
                        "failed to download modpack file {}: {e}",
                        file.path
                    )))
                })?;
            counter.add(file.reference.size.unwrap_or(0));
            // Hash the downloaded file by streaming it (64 KiB
            // chunks) instead of reading it whole into memory:
            // a mod file can be tens of megabytes, and the
            // download already validated the hash when the
            // manifest or provider supplied one — this re-hash
            // records the real hash/size of what is on disk.
            let sha1 = sha1_file(&destination).await?;
            let size = tokio::fs::metadata(&destination).await?.len();
            // D-7: no upstream hash for this file — the download
            // could not be verified against anything. The hash
            // computed here is recorded, but the record flags the
            // file `unverified` so it is never mistaken for a
            // verified upstream hash. ATLauncher and Technic
            // publish MD5 instead of SHA-1: verify the MD5 the
            // same way when no SHA-1 was supplied.
            let unverified = file.reference.sha1.is_none() && file.reference.md5.is_none();
            if let Some(expected) = &file.reference.sha1 {
                if sha1 != *expected {
                    return Err(ModpackInstallError::Launcher(LauncherError::Operation(
                        format!(
                            "hash mismatch for modpack file {}: expected sha1 {expected}, got {sha1}",
                            file.path
                        ),
                    )));
                }
            } else if let Some(expected) = &file.reference.md5 {
                let md5 = md5_file(&destination).await?;
                if md5 != *expected {
                    return Err(ModpackInstallError::Launcher(LauncherError::Operation(
                        format!(
                            "hash mismatch for modpack file {}: expected md5 {expected}, got {md5}",
                            file.path
                        ),
                    )));
                }
            } else {
                tracing::warn!(
                    file = %file.path,
                    "modpack file installed without upstream hash verification; \
                     recorded as unverified in modpack.json"
                );
            }
            downloaded.push(DownloadedRef {
                reference: file.reference.clone(),
                path: file.path.clone(),
                url: file.url.clone(),
                sha1: Some(sha1),
                size: Some(size),
                unverified,
            });
        }
        drop(progress_tx);
        let _ = reporter_handle.await;
        self.check_cancelled(job_id).await?;
        Ok(downloaded)
    }

    fn write_record(&self, instance: &Instance, record: &ImportedModpack) -> Result<()> {
        let path = PathBuf::from(&instance.game_directory).join("modpack.json");
        let text = serde_json::to_string_pretty(record)
            .map_err(|e| ModpackInstallError::Launcher(LauncherError::Storage(e.to_string())))?;
        std::fs::write(&path, text)?;
        Ok(())
    }

    fn connect(&self) -> launcher_core::Result<rusqlite::Connection> {
        launcher_storage::open(&self.db_path)
    }

    fn load_instance(&self, id: Uuid) -> launcher_core::Result<Instance> {
        let conn = self.connect()?;
        instance_store::get(&conn, &id.to_string())?
            .ok_or_else(|| LauncherError::InstanceNotFound(id.to_string()))
    }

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
        instance.touch();
        self.persist_instance(&instance)
    }

    async fn set_stage(&self, job_id: Uuid, stage: &str) -> Result<()> {
        self.jobs
            .set_stage(job_id, stage.to_string())
            .await
            .map_err(ModpackInstallError::Launcher)?;
        Ok(())
    }

    async fn check_cancelled(&self, job_id: Uuid) -> Result<()> {
        let job = self.jobs.get(job_id).await?;
        if job.state == JobState::Cancelled || job.state == JobState::Cancelling {
            return Err(ModpackInstallError::Cancelled);
        }
        Ok(())
    }
}

/// One downloaded modpack file, with its real path/hash/size.
#[derive(Debug, Clone)]
struct DownloadedRef {
    reference: ModpackFileRef,
    path: String,
    url: String,
    sha1: Option<String>,
    size: Option<u64>,
    /// D-7: `true` when the file had no upstream SHA-1 to verify
    /// against — the recorded `sha1` is self-computed, not a
    /// verified upstream hash.
    unverified: bool,
}
