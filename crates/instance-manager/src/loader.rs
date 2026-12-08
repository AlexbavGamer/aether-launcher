//! Loader installation (Phase 5, docs/06, ADR-008).
//!
//! `InstanceManager::install_loader` starts an `InstallLoader`
//! job; `LoaderInstaller::run` does the work in the background:
//!
//! 1. Validate the combination (loader version exists for the
//!    game version, Java requirement satisfiable).
//! 2. Fetch the loader profile: Fabric/Quilt from their meta
//!    APIs, Forge/NeoForge from the Prism Meta
//!    (`meta.prismlauncher.org/v1`, packages `net.minecraftforge`
//!    / `net.neoforged` — profile: main class, libraries with
//!    SHA-1/size, game arguments, **plus** the installer jar and
//!    installer tooling from the Meta's `mavenFiles`). The Meta
//!    is a third-party dependency for version data, and every
//!    library is still verified by hash/size before promotion. A
//!    version missing from the Meta, or a Meta that does not
//!    answer, fails the install honestly instead of falling back
//!    to an installer. Forge/NeoForge on Minecraft older than
//!    1.13 is not supported by the Meta flow (LaunchWrapper +
//!    `+tweakers`) and fails with `Unsupported`.
//! 3. Download the profile's libraries into staging, validating
//!    SHA-1/size when the upstream provides them (Fabric, and
//!    Forge/NeoForge via the Meta) or via the maven `.sha1`
//!    sidecar when it does not (Quilt). For Forge/NeoForge the
//!    `mavenFiles` are downloaded the same way, and the Vanilla
//!    client jar is copied to the Maven path the ForgeWrapper
//!    detector expects
//!    (`libraries/com/mojang/minecraft/<mc>/minecraft-<mc>-client.jar`).
//! 4. Extract any loader natives into the staging tree.
//! 5. Write the normalized profile JSON into staging.
//! 6. Verify every planned file exists in staging. For
//!    Forge/NeoForge this also verifies the ForgeWrapper's
//!    launch prerequisites (main class is the wrapper, `--fml.*`
//!    arguments present, installer jar and client jar at their
//!    Maven paths) — an install that would crash at launch with
//!    "Unable to detect the forge installer!" fails here,
//!    before promotion, instead of being marked installed.
//! 7. Promote staging into the shared roots (`libraries/` and
//!    `meta/` under the data root — see `layout::SharedLayout`).
//! 8. Record the loader files in SQLite and only then mark the
//!    loader `Installed`.
//!
//! **Forge/NeoForge launch protocol.** The Meta profile is not
//! a game profile: its main class is the ForgeWrapper, and the
//! game launches *through* it (see `loader_manager::forgewrapper`).
//! At first launch the wrapper detects the installer jar and the
//! client jar from the libraries directory, reads
//! `install_profile.json` from the installer jar and runs the
//! Forge installer's own code (processors, mappings, libraries),
//! then invokes `BootstrapLauncher`. The official standalone
//! installer is never invoked. Running the installer jar's code
//! inside the wrapper executes third-party Java (Forge/NeoForge's
//! own installer) in the game process — exactly what Prism
//! Launcher does, and the only way the Meta was designed to
//! work; the alternative is no automatic Forge/NeoForge install
//! at all. Forge asks users who automate its installation to
//! support the project: <https://www.patreon.com/LexManos/>.
//!
//! Nothing is marked installed before step 8. On failure or
//! cancellation the staging directory is kept (guarded by a
//! profile marker), so a retry resumes the files that were
//! already downloaded and validated instead of starting from
//! zero; staging is removed only on success.
//!
//! `verify_loader_install` is the repair check for a loader
//! profile already present in the shared roots (for example after
//! a manual install, or a profile left behind by an interrupted
//! install): it checks the profile — id, `inheritsFrom`, main
//! class, every library present with a matching SHA-1 — and only
//! then marks the loader installed.
//! `remove_loader` un-installs a loader (profile directory +
//! SQLite rows; the shared library files stay, they are reused
//! by later installs). The shared profile directory itself is
//! only removed when no other instance uses the same loader.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use download_manager::{DownloadManager, DownloadRequest, verify_file};
use java_manager::{managed_java_installations, select_best_java};
use java_runtime::component_for_major;
use launcher_config::AppConfig;
use launcher_core::{
    EventPayload, InstallStatus, Instance, InstanceChange, JobError, JobState, JobType,
    LauncherError, Loader, LoaderType, Platform, is_valid_loader_version,
};
use launcher_storage::installed_files::{self, InstalledFile};
use launcher_storage::instances as instance_store;
use library_resolver::{
    DownloadKind, clear_natives_dir, extract_exclusions, extract_natives, resolve_libraries,
};
use loader_manager::{
    LoaderManager, LoaderProfile, LoaderVersion, parse_loader_profile, profile_id, sha1_hex,
};
use thiserror::Error;
use tokio::sync::mpsc;
use tracing::{info, warn};
use uuid::Uuid;
use version_manager::VersionManager;

use crate::install_common::{ByteCounter, ProgressMsg, ProgressReporter, promote_shared_staging};
use crate::instance_manager::InstanceManager;
use crate::job_manager::{EventSink, JobManager};
use crate::layout::SharedLayout;

/// Loader install errors. Each variant maps to a `LauncherError`
/// (or a job error with a specific code) when it reaches the job
/// record.
#[derive(Debug, Error)]
pub enum LoaderInstallError {
    #[error("install cancelled")]
    Cancelled,

    #[error("loader error: {0}")]
    Loader(loader_manager::LoaderError),

    #[error("version error: {0}")]
    Version(#[from] version_manager::VersionError),

    #[error("download error: {0}")]
    Download(#[from] download_manager::DownloadError),

    #[error("library error: {0}")]
    Library(#[from] library_resolver::LibraryError),

    #[error("{0}")]
    Launcher(#[from] LauncherError),

    #[error("I/O error: {0}")]
    Io(String),
}

impl From<std::io::Error> for LoaderInstallError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err.to_string())
    }
}

impl From<loader_manager::LoaderError> for LoaderInstallError {
    fn from(err: loader_manager::LoaderError) -> Self {
        Self::Loader(err)
    }
}

type Result<T> = std::result::Result<T, LoaderInstallError>;

/// SHA-1/size re-check of a staged file. Missing file,
/// unreadable file or mismatch all return `false` (never an
/// error), so the caller can collect every problem at once.
async fn file_is_valid(path: &Path, sha1: Option<&str>, size: Option<u64>) -> bool {
    verify_file(path, sha1, size).await.unwrap_or(false)
}

fn loader_display_name(kind: LoaderType) -> &'static str {
    match kind {
        LoaderType::Fabric => "Fabric",
        LoaderType::Quilt => "Quilt",
        LoaderType::Forge => "Forge",
        LoaderType::NeoForge => "NeoForge",
    }
}

/// The main class(es) a loader is known to launch with (audit
/// D-10). Forge/NeoForge installed from the Prism Meta launch
/// *through* the ForgeWrapper — that is the installed main
/// class, and the wrapper prerequisites (installer jar, client
/// jar, `--fml.*` arguments) are checked separately by
/// `loader_manager::check_wrapper_prerequisites`. A profile
/// installed by hand from the official installer launches
/// through `BootstrapLauncher` (1.13+) or `LaunchWrapper`
/// (pre-1.13) instead; `verify_loader_install` accepts those
/// too, so a manual install still verifies.
fn expected_main_classes(kind: LoaderType) -> &'static [&'static str] {
    match kind {
        LoaderType::Fabric => &["net.fabricmc.loader.impl.launch.knot.KnotClient"],
        LoaderType::Quilt => &["org.quiltmc.loader.impl.launch.knot.KnotClient"],
        LoaderType::Forge => &[
            loader_manager::FORGEWRAPPER_MAIN_CLASS,
            "cpw.mods.bootstraplauncher.BootstrapLauncher",
            "net.minecraft.launchwrapper.Launch",
        ],
        LoaderType::NeoForge => &[
            loader_manager::FORGEWRAPPER_MAIN_CLASS,
            "cpw.mods.bootstraplauncher.BootstrapLauncher",
        ],
    }
}

/// Check a loader profile already present in the shared roots —
/// the checks behind `verify_loader_install`:
///
/// - profile `id` is the expected one, `inheritsFrom` is the
///   game version, `mainClass` is non-empty **and is the main
///   class known for that loader** (audit D-10);
/// - every library with an artifact exists under the shared
///   libraries root, and matches its SHA-1 when the profile
///   publishes one.
///
/// Returns the libraries that could only be existence-checked
/// because the profile publishes no SHA-1 for them (audit D-10:
/// they are named in the error when verification fails, and
/// logged when it succeeds — never silently trusted as
/// hash-verified). Libraries without an artifact are skipped,
/// as before.
fn validate_installed_profile(
    profile: &LoaderProfile,
    kind: LoaderType,
    libraries_root: &Path,
    expected_profile_id: &str,
    mc_version: &str,
) -> std::result::Result<Vec<String>, LauncherError> {
    if profile.id != expected_profile_id {
        return Err(LauncherError::validation(format!(
            "the installed loader profile has id {}, expected {expected_profile_id}",
            profile.id
        )));
    }
    if profile.inherits_from != mc_version {
        return Err(LauncherError::validation(format!(
            "the installed loader profile is for Minecraft {}, not {}",
            profile.inherits_from, mc_version
        )));
    }
    if profile.main_class.trim().is_empty() {
        return Err(LauncherError::validation(
            "the installed loader profile has no main class".to_string(),
        ));
    }
    let expected = expected_main_classes(kind);
    if !expected.contains(&profile.main_class.as_str()) {
        return Err(LauncherError::validation(format!(
            "the installed loader profile has main class {}, expected {} for {}",
            profile.main_class,
            expected.join(" or "),
            loader_display_name(kind)
        )));
    }
    let mut problems: Vec<String> = Vec::new();
    let mut unverified: Vec<String> = Vec::new();
    for library in &profile.libraries {
        let Some(artifact) = library.downloads.as_ref().and_then(|d| d.artifact.as_ref()) else {
            continue;
        };
        let path = libraries_root.join(&artifact.path);
        if !path.exists() {
            problems.push(format!("missing {}", artifact.path));
            continue;
        }
        if !artifact.sha1.is_empty() {
            match std::fs::read(&path) {
                Ok(bytes) => {
                    if sha1_hex(&bytes) != artifact.sha1 {
                        problems.push(format!(
                            "{} (sha1 mismatch — the file may be corrupt or incomplete)",
                            artifact.path
                        ));
                    }
                }
                Err(err) => problems.push(format!("{} ({err})", artifact.path)),
            }
        } else {
            unverified.push(library.name.clone());
        }
    }
    if !problems.is_empty() {
        let mut message = format!(
            "the installed loader is incomplete ({} problem(s)): {}",
            problems.len(),
            problems
                .iter()
                .take(5)
                .cloned()
                .collect::<Vec<_>>()
                .join("; ")
        );
        if !unverified.is_empty() {
            message.push_str(&format!(
                " ({} librar{} existence-checked only, no SHA-1 published: {})",
                unverified.len(),
                if unverified.len() == 1 { "y" } else { "ies" },
                unverified
                    .iter()
                    .take(5)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        return Err(LauncherError::validation(message));
    }
    Ok(unverified)
}

impl InstanceManager {
    /// Loader versions available for a Minecraft version, newest
    /// first. Network failure with no cache is an error; an
    /// empty list means the loader does not support that game
    /// version.
    pub async fn get_loader_versions(
        &self,
        kind: LoaderType,
        mc_version: &str,
    ) -> launcher_core::Result<Vec<LoaderVersion>> {
        self.loader_manager
            .list_versions(kind, mc_version)
            .await
            .map_err(|e| LauncherError::Operation(e.to_string()))
    }

    /// Start a loader install for an instance. Returns the
    /// `InstallLoader` job immediately; the install runs in the
    /// background and reports through the job events. The game
    /// (Vanilla) must already be installed; only one loader
    /// install per instance runs at a time; an installed loader
    /// must be removed before another one is installed.
    pub async fn install_loader(
        &self,
        id: Uuid,
        kind: LoaderType,
        version: String,
    ) -> launcher_core::Result<launcher_core::Job> {
        let instance = self.get_instance(id)?;
        if instance.install_status != InstallStatus::Installed {
            return Err(LauncherError::validation(
                "install the game (Vanilla) for this instance before installing a loader",
            ));
        }
        if version.trim().is_empty() {
            return Err(LauncherError::validation(
                "loader version must not be empty",
            ));
        }
        // D-1: the version is embedded in profile ids and meta
        // URLs — a `/` or `\` would escape the profile directory
        // or change the fetched URL. (The installer also checks
        // the version against the upstream list before touching
        // any path, but this fails fast with a clear error.)
        if !is_valid_loader_version(version.trim()) {
            return Err(LauncherError::validation(format!(
                "loader version '{version}' is not a valid loader version"
            )));
        }
        if let Some(existing) = &instance.loader {
            if existing.kind == kind
                && existing.version == version
                && instance.loader_install_status == InstallStatus::Installed
            {
                return Err(LauncherError::validation(
                    "this loader version is already installed for this instance",
                ));
            }
            if instance.loader_install_status == InstallStatus::Installed {
                return Err(LauncherError::validation(
                    "another loader is already installed for this instance; remove it first",
                ));
            }
        }
        if instance.loader_install_status == InstallStatus::Installing {
            let already_running = self.jobs.list().await.iter().any(|j| {
                j.kind == JobType::InstallLoader
                    && j.instance_id == Some(id)
                    && !j.state.is_terminal()
            });
            if already_running {
                return Err(LauncherError::validation(
                    "a loader install is already running for this instance",
                ));
            }
        }
        let loader = Loader {
            kind,
            version: version.trim().to_string(),
        };
        let job = self
            .jobs
            .create(
                JobType::InstallLoader,
                Some(id),
                Some(format!(
                    "Install {} {} for {}",
                    loader_display_name(kind),
                    loader.version,
                    instance.name
                )),
            )
            .await?;
        let installer = Arc::clone(&self.loader_installer);
        let job_id = job.id;
        tokio::spawn(async move {
            installer.run(job_id, id, loader).await;
        });
        Ok(job)
    }

    /// Verify a loader profile already present in the shared
    /// roots — the repair check for a profile left behind by an
    /// interrupted install, or one placed there by hand. Also
    /// works for Fabric/Quilt profiles. Checks the profile JSON
    /// (id, `inheritsFrom`, main class) and that every library
    /// it lists exists with a matching SHA-1, then marks the
    /// loader installed.
    /// Returns the updated instance.
    pub async fn verify_loader_install(&self, id: Uuid) -> launcher_core::Result<Instance> {
        let mut instance = self.get_instance(id)?;
        let loader = instance
            .loader
            .clone()
            .ok_or_else(|| LauncherError::validation("this instance has no loader selected"))?;
        if instance.install_status != InstallStatus::Installed {
            return Err(LauncherError::validation(
                "install the game (Vanilla) for this instance before verifying a loader",
            ));
        }
        if instance.loader_install_status == InstallStatus::Installed {
            return Ok(instance);
        }
        let layout = self.layout();
        let pid = profile_id(loader.kind, &instance.game_version, &loader.version);
        let profile_path = layout.version_json(&pid);
        let text = std::fs::read_to_string(&profile_path).map_err(|_| {
            LauncherError::validation(format!(
                "no loader profile was found at {} — the loader is not installed; \
                 install the loader again, then verify",
                profile_path.display()
            ))
        })?;
        let profile = parse_loader_profile(&text, false).map_err(|e| {
            LauncherError::validation(format!("the installed loader profile is invalid: {e}"))
        })?;
        let unverified = validate_installed_profile(
            &profile,
            loader.kind,
            &layout.libraries_root(),
            &pid,
            &instance.game_version,
        )?;
        // A Forge/NeoForge profile that launches through the
        // ForgeWrapper is only verifiable when the wrapper can
        // actually launch: installer jar and client jar at their
        // Maven paths, `--fml.*` arguments present. This catches
        // installs left behind by the old code (wrapper profile
        // with no installer files on disk) instead of letting
        // them crash at launch. A profile installed by hand from
        // the official installer (BootstrapLauncher main class)
        // skips this check — the wrapper is not involved there.
        if profile.main_class == loader_manager::FORGEWRAPPER_MAIN_CLASS {
            loader_manager::check_wrapper_prerequisites(
                loader.kind,
                &profile,
                &layout.libraries_root(),
                &instance.game_version,
                &loader.version,
            )
            .map_err(|e| {
                LauncherError::validation(format!(
                    "the installed loader cannot launch: {e} — install the loader again"
                ))
            })?;
        }
        if !unverified.is_empty() {
            info!(
                instance_id = %id,
                unverified = unverified.len(),
                "loader verified with libraries existence-checked only (no SHA-1 published)"
            );
        }
        self.check_java_for_instance(&instance, &profile)?;
        instance.loader_install_status = InstallStatus::Installed;
        instance.loader_install_error = None;
        instance.touch();
        self.persist_instance(&instance)?;
        info!(instance_id = %id, loader = %loader_display_name(loader.kind), "loader install verified");
        let (event, payload) = EventPayload::instance_changed(id, InstanceChange::LoaderInstalled);
        self.sink.emit(event, payload);
        Ok(instance)
    }

    /// Remove a loader from an instance: the profile directory
    /// and the recorded loader files go away; the shared library
    /// files stay (later installs reuse them). The Vanilla game
    /// is untouched, and the instance can install another loader
    /// afterwards. Refuses while the game is running.
    ///
    /// The shared profile directory (`meta/versions/<pid>`) is
    /// only removed when no other instance uses the same loader
    /// — two instances with the same game version and loader
    /// share one profile. The Forge/NeoForge client-jar Maven
    /// copy gets the same treatment per Minecraft version.
    pub async fn remove_loader(&self, id: Uuid) -> launcher_core::Result<Instance> {
        let mut instance = self.get_instance(id)?;
        let loader = instance.loader.clone().ok_or_else(|| {
            LauncherError::validation("this instance has no loader installed or selected")
        })?;
        // D-1, defence in depth: the stored version predates the
        // validation (or came from a manifest), and `profile_id`
        // embeds it in the directory this function deletes — a
        // `/` or `\` in it would escape `meta/versions/`. Refuse
        // instead of building a path from it.
        if !is_valid_loader_version(loader.version.trim()) {
            return Err(LauncherError::validation(format!(
                "the stored loader version '{}' is not valid; refusing to remove the loader",
                loader.version
            )));
        }
        {
            let launches = self.launches.read().await;
            if let Some(handle) = launches.get(&id) {
                if handle.is_running().await {
                    return Err(LauncherError::validation(
                        "stop the game before removing the loader",
                    ));
                }
            }
        }
        let layout = self.layout();
        let pid = profile_id(loader.kind, &instance.game_version, &loader.version);
        if !self.loader_in_use_by_other(id, &instance.game_version, &loader)? {
            let profile_dir = layout.version_dir(&pid);
            if profile_dir.exists() {
                tokio::fs::remove_dir_all(&profile_dir)
                    .await
                    .map_err(|e| LauncherError::Io(e.to_string()))?;
            }
        }
        // Forge/NeoForge: the Vanilla client jar copy at its
        // Maven path (`libraries/com/mojang/minecraft/<mc>/…`)
        // exists only for the wrapper — remove it with the
        // loader, but only when no other Forge/NeoForge
        // instance for the same Minecraft version still needs
        // it. The Vanilla client at `meta/versions/<mc>/<mc>.jar`
        // stays. Best effort: a missing copy is not an error.
        if matches!(loader.kind, LoaderType::Forge | LoaderType::NeoForge)
            && !self.forge_client_copy_in_use_by_other(id, &instance.game_version)?
        {
            let client_copy =
                layout
                    .libraries_root()
                    .join(loader_manager::minecraft_client_maven_path(
                        &instance.game_version,
                    ));
            let _ = tokio::fs::remove_file(&client_copy).await;
        }
        let conn = self.connect()?;
        installed_files::delete_loader_files(&conn, &id)?;
        instance.loader = None;
        instance.loader_install_status = InstallStatus::NotInstalled;
        instance.loader_install_error = None;
        instance.touch();
        self.persist_instance(&instance)?;
        info!(instance_id = %id, loader = %loader_display_name(loader.kind), "loader removed");
        let (event, payload) = EventPayload::instance_changed(id, InstanceChange::Updated);
        self.sink.emit(event, payload);
        Ok(instance)
    }

    /// Whether another instance still uses the same loader (same
    /// game version, same loader kind + version, loader
    /// installed): while it does, the shared profile directory
    /// must not be deleted.
    fn loader_in_use_by_other(
        &self,
        self_id: Uuid,
        game_version: &str,
        loader: &Loader,
    ) -> launcher_core::Result<bool> {
        let conn = self.connect()?;
        let instances = instance_store::list(&conn)?;
        Ok(instances.iter().any(|i| {
            i.id != self_id
                && i.game_version == game_version
                && i.loader.as_ref() == Some(loader)
                && i.loader_install_status == InstallStatus::Installed
        }))
    }

    /// Whether another installed Forge/NeoForge instance shares
    /// the Minecraft version (and therefore the client-jar Maven
    /// copy under `libraries/`).
    fn forge_client_copy_in_use_by_other(
        &self,
        self_id: Uuid,
        game_version: &str,
    ) -> launcher_core::Result<bool> {
        let conn = self.connect()?;
        let instances = instance_store::list(&conn)?;
        Ok(instances.iter().any(|i| {
            i.id != self_id
                && i.game_version == game_version
                && i.loader_install_status == InstallStatus::Installed
                && matches!(
                    i.loader.as_ref().map(|l| l.kind),
                    Some(LoaderType::Forge | LoaderType::NeoForge)
                )
        }))
    }

    /// The installed loader profile of an instance, read from the
    /// shared `meta/` root (`meta/versions/<profile-id>/…`).
    /// Used by the launch path to merge the profile into the
    /// Vanilla version JSON.
    pub(crate) fn load_loader_profile(
        &self,
        instance: &Instance,
    ) -> launcher_core::Result<LoaderProfile> {
        let loader = instance
            .loader
            .as_ref()
            .ok_or_else(|| LauncherError::validation("this instance has no loader selected"))?;
        let pid = profile_id(loader.kind, &instance.game_version, &loader.version);
        let path = self.layout().version_json(&pid);
        let text = std::fs::read_to_string(&path).map_err(|e| {
            LauncherError::Operation(format!(
                "could not read the installed loader profile at {}: {e}",
                path.display()
            ))
        })?;
        parse_loader_profile(&text, self.loader_installer.allows_insecure()).map_err(|e| {
            LauncherError::Operation(format!("installed loader profile is invalid: {e}"))
        })
    }

    /// Check that a usable Java exists for a loader launch: the
    /// Minecraft version's requirement (from the installed
    /// Vanilla version JSON) dominates; a loader minimum (Fabric
    /// `launcherMeta`) is folded in by the installer, and here
    /// the profile carries no Java requirement of its own.
    fn check_java_for_instance(
        &self,
        instance: &Instance,
        _profile: &LoaderProfile,
    ) -> launcher_core::Result<()> {
        let version = self.installed_version(instance)?;
        let required_major = version
            .java_version
            .as_ref()
            .map(|j| j.major_version)
            .unwrap_or(8);
        check_java_available(&self.config.effective_data_root(), required_major)
    }
}

/// Is there a usable Java for `required_major` for this install?
/// The launcher only uses its own managed runtimes, and the launch
/// downloads the Mojang runtime for the major automatically when it
/// is missing — so the install only fails when Mojang publishes no
/// runtime for the major at all (then no launch could ever work
/// either). A managed runtime that satisfies the major, or a
/// downloadable component for it, both pass this check.
fn check_java_available(data_root: &Path, required_major: u32) -> launcher_core::Result<()> {
    let platform = Platform::current();
    let installations = managed_java_installations(data_root);
    if select_best_java(&installations, required_major, platform).is_some() {
        return Ok(());
    }
    if component_for_major(required_major).is_some() {
        return Ok(());
    }
    Err(LauncherError::validation(format!(
        "no Java {required_major} or newer ({}) is available: the launcher \
         only uses its own managed Java runtimes and Mojang publishes no \
         runtime for Java {required_major}; pick a loader that supports a \
         Java major the launcher can download (8, 16, 17, 21 or 25)",
        platform.arch.mojang_name()
    )))
}

/// Owns one loader install. Cloneable so the instance manager can
/// rebuild it with test overrides; the background task holds an
/// `Arc` of it.
#[derive(Clone)]
pub struct LoaderInstaller {
    config: AppConfig,
    layout: SharedLayout,
    db_path: PathBuf,
    jobs: JobManager,
    sink: Arc<dyn EventSink>,
    version_manager: Arc<VersionManager>,
    downloads: DownloadManager,
    loader_manager: Arc<LoaderManager>,
    allow_insecure: bool,
}

impl LoaderInstaller {
    pub fn new(
        config: AppConfig,
        jobs: JobManager,
        sink: Arc<dyn EventSink>,
        version_manager: Arc<VersionManager>,
        downloads: DownloadManager,
        loader_manager: Arc<LoaderManager>,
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
            loader_manager,
            allow_insecure: false,
        }
    }

    /// Test override: use a different version manager (e.g. one
    /// pointed at a local fixture manifest).
    pub fn with_version_manager(mut self, version_manager: Arc<VersionManager>) -> Self {
        self.version_manager = version_manager;
        self
    }

    /// Test override: use a different loader manager (e.g. one
    /// pointed at a local fixture server).
    pub fn with_loader_manager(mut self, loader_manager: Arc<LoaderManager>) -> Self {
        self.loader_manager = loader_manager;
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

    fn connect(&self) -> launcher_core::Result<rusqlite::Connection> {
        launcher_storage::open(&self.db_path)
    }

    fn staging_root(&self, instance_id: Uuid) -> PathBuf {
        self.config
            .effective_data_root()
            .join("staging")
            .join(instance_id.to_string())
            .join("loader")
    }

    /// Entry point for the background task spawned by
    /// `InstanceManager::install_loader`. Never panics; every
    /// outcome is recorded on the job and the instance.
    pub async fn run(&self, job_id: Uuid, instance_id: Uuid, loader: Loader) {
        match self.run_inner(job_id, instance_id, &loader).await {
            Ok(()) => {
                info!(job_id = %job_id, instance_id = %instance_id, "loader install complete");
            }
            Err(LoaderInstallError::Cancelled) => {
                // The worker observed the cancel request (two-phase
                // cancel, A-9); settle the job as cancelled now,
                // then reset the loader state when this attempt
                // had marked it installing. Staging is kept so a
                // retry resumes already-downloaded files.
                let _ = self.jobs.mark_cancelled(job_id).await;
                if let Ok(instance) = self.load_instance(instance_id) {
                    if instance.loader_install_status == InstallStatus::Installing {
                        let _ = self
                            .mark_loader_status(instance_id, InstallStatus::NotInstalled, None)
                            .await;
                    }
                }
                info!(job_id = %job_id, "loader install cancelled");
            }
            Err(err) => {
                warn!(job_id = %job_id, "loader install failed: {err}");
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
                    .mark_loader_status(instance_id, InstallStatus::Failed, Some(err.to_string()))
                    .await;
                let (event, payload) = EventPayload::instance_changed(
                    instance_id,
                    InstanceChange::LoaderInstallFailed,
                );
                self.sink.emit(event, payload);
            }
        }
    }

    async fn run_inner(&self, job_id: Uuid, instance_id: Uuid, loader: &Loader) -> Result<()> {
        let instance = self.load_instance(instance_id)?;
        if instance.install_status != InstallStatus::Installed {
            return Err(LoaderInstallError::Launcher(LauncherError::validation(
                "install the game (Vanilla) for this instance before installing a loader",
            )));
        }
        // Validate the combination before touching the instance:
        // the loader version must exist for this game version.
        self.set_stage(job_id, "Verificando versões do loader")
            .await?;
        let versions = self
            .loader_manager
            .list_versions(loader.kind, &instance.game_version)
            .await?;
        let entry = versions
            .iter()
            .find(|v| v.version == loader.version)
            .ok_or_else(|| {
                LoaderInstallError::Loader(loader_manager::LoaderError::NotFound(format!(
                    "{} {} is not available for Minecraft {}",
                    loader_display_name(loader.kind),
                    loader.version,
                    instance.game_version
                )))
            })?;
        // Java requirement: the game version's, or the loader's
        // minimum when it is higher (Fabric publishes one; the
        // Prism Meta publishes none, so Forge/NeoForge use the
        // game version's requirement).
        let mc_version = self
            .version_manager
            .get_version(&instance.game_version)
            .await?;
        let required_major = mc_version
            .java_version
            .as_ref()
            .map(|j| j.major_version)
            .unwrap_or(8)
            .max(entry.min_java_version.unwrap_or(0));
        check_java_available(&self.config.effective_data_root(), required_major)?;

        // Fetch the profile from the loader's meta API
        // (Fabric/Quilt meta, Prism Meta for Forge/NeoForge).
        self.set_stage(job_id, "Buscando perfil do loader").await?;
        let mut profile = self
            .loader_manager
            .fetch_profile(loader.kind, &instance.game_version, &loader.version)
            .await?;

        // Mark the loader as chosen + installing.
        let mut installing = instance.clone();
        installing.loader = Some(loader.clone());
        installing.loader_install_status = InstallStatus::Installing;
        installing.loader_install_error = None;
        installing.touch();
        self.persist_instance(&installing)?;

        let cancel = Arc::new(AtomicBool::new(false));
        let staging = self.staging_root(instance_id);
        self.prepare_staging(&staging, &profile.id).await?;
        // On success `install_steps` removes the staging tree
        // itself, before marking the job complete; on failure
        // or cancel it is kept, so a retry resumes downloads.
        self.install_steps(job_id, &installing, &mut profile, &staging, &cancel)
            .await
    }

    /// Prepare the staging directory for a profile. A previous
    /// staging tree for the *same* profile is kept, so a retry
    /// after a failure or cancel resumes already-downloaded files
    /// instead of starting from zero. A tree for a different
    /// profile is discarded, so stale files can never be promoted.
    /// The marker carries the layout version (`shared-layout-v1`):
    /// a staging tree built by the old per-instance layout (bare
    /// profile marker) is discarded, because its `.minecraft/`
    /// tree would promote into the wrong place.
    async fn prepare_staging(&self, staging: &Path, profile_id: &str) -> Result<()> {
        let marker = staging.join(".stratus-loader-profile");
        let expected = format!("shared-layout-v1\n{profile_id}");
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

    #[allow(clippy::too_many_arguments)]
    async fn install_steps(
        &self,
        job_id: Uuid,
        instance: &Instance,
        profile: &mut LoaderProfile,
        staging: &Path,
        cancel: &Arc<AtomicBool>,
    ) -> Result<()> {
        // Staging mirrors the shared layout: `libraries/` and
        // `meta/versions/<id>/…` directly under the staging
        // root, so promotion is a merge into the shared roots
        // and nothing ever lands in the instance directory.
        let shared_staging: &Path = staging;
        let staging_lib_root = shared_staging.join("libraries");
        let profile_id = profile.id.clone();
        let mc_version = instance.game_version.clone();

        // Download the profile's libraries, and for
        // Forge/NeoForge the installer files (`mavenFiles`) the
        // same way (same hash/size validation, same staging
        // tree). The installer files are not launch classpath —
        // the ForgeWrapper loads them from the libraries
        // directory — but they must be present or the launch
        // fails with "Unable to detect the forge installer!".
        self.check_cancelled(job_id, cancel).await?;
        self.set_stage(job_id, "Baixando bibliotecas do loader")
            .await?;
        let total_bytes: u64 = profile
            .libraries
            .iter()
            .chain(profile.maven_files.iter())
            .filter_map(|l| {
                l.downloads
                    .as_ref()
                    .and_then(|d| d.artifact.as_ref())
                    .map(|a| a.size)
            })
            .sum();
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
        let lib_root = staging_lib_root.clone();

        self.download_library_list(
            job_id,
            &mut profile.libraries,
            &lib_root,
            &progress_tx,
            &counter,
            cancel,
            "Baixando bibliotecas do loader",
        )
        .await?;
        if !profile.maven_files.is_empty() {
            self.download_library_list(
                job_id,
                &mut profile.maven_files,
                &lib_root,
                &progress_tx,
                &counter,
                cancel,
                "Baixando arquivos do instalador",
            )
            .await?;
        }
        drop(progress_tx);
        let _ = reporter_handle.await;
        self.check_cancelled(job_id, cancel).await?;

        // Forge/NeoForge: the ForgeWrapper locates the Vanilla
        // client jar at its Maven path under `libraries`
        // (`com/mojang/minecraft/<mc>/minecraft-<mc>-client.jar`),
        // not at `meta/versions/<mc>/<mc>.jar` — copy the
        // installed (shared) client there so the wrapper can
        // find it at launch. The copy is recorded below (kind
        // `loader_minecraft_client`) and removed with the loader.
        let client_copy = if !profile.maven_files.is_empty() {
            self.set_stage(job_id, "Preparando jar do Minecraft")
                .await?;
            Some(
                self.stage_minecraft_client_jar(shared_staging, &mc_version)
                    .await?,
            )
        } else {
            None
        };

        // Extract any loader natives into the staging tree (the
        // shared natives directory for this Minecraft version).
        self.set_stage(job_id, "Extraindo natives do loader")
            .await?;
        let profile_json = profile.to_version_json();
        let resolved = resolve_libraries(&profile_json, Platform::current());
        let natives_dir = shared_staging
            .join("meta")
            .join("versions")
            .join(&mc_version)
            .join(format!("{mc_version}-natives"));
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
            let library = profile_json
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

        // Write the normalized profile JSON into staging.
        self.set_stage(job_id, "Escrevendo perfil do loader")
            .await?;
        let version_dir = shared_staging
            .join("meta")
            .join("versions")
            .join(&profile_id);
        tokio::fs::create_dir_all(&version_dir).await?;
        let profile_text = serde_json::to_string_pretty(&profile_json)
            .map_err(|e| LoaderInstallError::Launcher(LauncherError::Storage(e.to_string())))?;
        tokio::fs::write(version_dir.join(format!("{profile_id}.json")), profile_text).await?;

        // Verify: every planned file is re-validated (hash/size)
        // in staging before anything is promoted.
        self.set_stage(job_id, "Validando arquivos").await?;
        self.verify_staging(profile, shared_staging, &native_plans, &natives_dir)
            .await?;
        // Forge/NeoForge: the ForgeWrapper's launch prerequisites
        // in staging (main class is the wrapper, `--fml.*`
        // arguments present, installer jar and client jar at
        // their Maven paths). An install that would crash at
        // launch with "Unable to detect the forge installer!"
        // fails here, before promotion, instead of being marked
        // installed. No-op for Fabric/Quilt — and for classic
        // (pre-1.13) Forge, whose LaunchWrapper profile only
        // needs its tweak classes checked (no installer jar).
        if let Some(loader) = &instance.loader {
            loader_manager::check_wrapper_prerequisites(
                loader.kind,
                profile,
                &staging_lib_root,
                &mc_version,
                &loader.version,
            )
            .map_err(LoaderInstallError::Loader)?;
        }

        // Promote staging into the shared roots.
        self.set_stage(job_id, "Instalando arquivos").await?;
        self.check_cancelled(job_id, cancel).await?;
        promote_shared_staging(shared_staging, self.layout.data_root()).await?;

        // Record loader files, then mark the loader installed.
        let mut files = Vec::new();
        for library in &profile.libraries {
            if let Some(artifact) = library.downloads.as_ref().and_then(|d| d.artifact.as_ref()) {
                files.push(InstalledFile::new(
                    instance.id,
                    "loader_library",
                    format!("libraries/{}", artifact.path),
                    Some(artifact.sha1.clone()),
                    Some(artifact.size),
                ));
            }
        }
        // Installer files (`mavenFiles`): same shape, a distinct
        // kind so the record says what the file is for.
        for library in &profile.maven_files {
            if let Some(artifact) = library.downloads.as_ref().and_then(|d| d.artifact.as_ref()) {
                files.push(InstalledFile::new(
                    instance.id,
                    "loader_maven_file",
                    format!("libraries/{}", artifact.path),
                    Some(artifact.sha1.clone()),
                    Some(artifact.size),
                ));
            }
        }
        if let Some((sha1, size)) = &client_copy {
            files.push(InstalledFile::new(
                instance.id,
                "loader_minecraft_client",
                format!(
                    "libraries/{}",
                    loader_manager::minecraft_client_maven_path(&mc_version)
                ),
                Some(sha1.clone()),
                Some(*size),
            ));
        }
        files.push(InstalledFile::new(
            instance.id,
            "loader_profile",
            format!("meta/versions/{profile_id}/{profile_id}.json"),
            None,
            None,
        ));
        {
            let conn = self.connect()?;
            installed_files::replace_loader_files(&conn, &instance.id, &files)?;
        }
        let mut installed = self.load_instance(instance.id)?;
        installed.loader_install_status = InstallStatus::Installed;
        installed.loader_install_error = None;
        installed.touch();
        self.persist_instance(&installed)?;
        let (event, payload) =
            EventPayload::instance_changed(instance.id, InstanceChange::LoaderInstalled);
        self.sink.emit(event, payload);
        // Staging is removed *before* the job is marked
        // complete: `Completed` must mean the install is fully
        // done, staging included. A waiter that sees `Completed`
        // and then checks the staging directory (the
        // `forge_install_via_prism_meta` test does exactly this)
        // would otherwise race the cleanup that used to run in
        // `run_inner` after `install_steps` returned. Failures
        // keep staging (a retry resumes downloads), so this only
        // runs on the success path; a removal failure is
        // ignored, like before — a leftover tree is discarded
        // by `prepare_staging` on the next install.
        let _ = tokio::fs::remove_dir_all(staging).await;
        self.jobs.complete(job_id).await?;
        Ok(())
    }

    /// Download one list of libraries into `lib_root` (the
    /// staging libraries directory), validating SHA-1/size and
    /// filling each entry with the real hash/size of what was
    /// downloaded. Used for the profile's libraries and, for
    /// Forge/NeoForge, for the installer files (`mavenFiles`) —
    /// same validation, same staging tree, only the progress
    /// label differs.
    #[allow(clippy::too_many_arguments)]
    async fn download_library_list(
        &self,
        job_id: Uuid,
        libraries: &mut [metadata_parser::Library],
        lib_root: &Path,
        progress_tx: &mpsc::Sender<ProgressMsg>,
        counter: &Arc<ByteCounter>,
        cancel: &Arc<AtomicBool>,
        stage_label: &str,
    ) -> Result<()> {
        let mut downloaded: Vec<(String, Option<String>, Option<u64>, bool)> = Vec::new();
        for (i, library) in libraries.iter().enumerate() {
            self.check_cancelled(job_id, cancel).await?;
            let Some(artifact) = library.downloads.as_ref().and_then(|d| d.artifact.as_ref())
            else {
                continue;
            };
            let _ = progress_tx
                .try_send(ProgressMsg::Stage(format!(
                    "{stage_label} ({}/{})",
                    i + 1,
                    libraries.len()
                )))
                .ok();
            // A library without an upstream hash (Quilt) is
            // verified through the maven `.sha1` sidecar when
            // one exists; otherwise it is downloaded unverified
            // and its real hash is recorded below, flagged
            // `unverified` in the persisted profile (D-7).
            let expected_sha1 = if artifact.sha1.is_empty() {
                self.loader_manager.fetch_library_sha1(&artifact.url).await
            } else {
                Some(artifact.sha1.clone())
            };
            let expected_size = if artifact.size > 0 {
                Some(artifact.size)
            } else {
                None
            };
            let destination = lib_root.join(&artifact.path);
            let tx = progress_tx.clone();
            let counter = Arc::clone(counter);
            let cancel_flag = Arc::clone(cancel);
            self.downloads
                .download(
                    &DownloadRequest {
                        url: artifact.url.clone(),
                        destination: destination.clone(),
                        expected_sha1: expected_sha1.clone(),
                        expected_size,
                    },
                    |progress| {
                        let _ = tx.try_send(ProgressMsg::Bytes {
                            downloaded: counter.aggregate(progress.downloaded),
                        });
                    },
                    &cancel_flag,
                )
                .await?;
            counter.add(expected_size.unwrap_or(0));
            // Record the real hash/size of what was downloaded,
            // so the persisted profile is fully verifiable.
            // Hash by streaming the file (64 KiB chunks) instead
            // of reading it whole into memory.
            let actual_sha1 = download_manager::sha1_file(&destination).await?;
            let actual_size = tokio::fs::metadata(&destination).await?.len();
            // D-7: no upstream hash and no `.sha1` sidecar — the
            // download could not be verified against anything.
            // The hash computed here is still recorded (it lets
            // later verifies detect tampering), but the profile
            // flags the library `unverified` so the self-computed
            // hash is never mistaken for a verified upstream one.
            let unverified = expected_sha1.is_none();
            if let Some(expected) = &expected_sha1 {
                if actual_sha1 != *expected {
                    return Err(LoaderInstallError::Launcher(LauncherError::Operation(
                        format!(
                            "hash mismatch for loader library {}: expected sha1 {expected}, got {actual_sha1}",
                            library.name
                        ),
                    )));
                }
            } else {
                warn!(
                    library = %library.name,
                    "loader library installed without upstream hash verification; \
                     recorded as unverified in the loader profile"
                );
            }
            downloaded.push((
                library.name.clone(),
                Some(actual_sha1),
                Some(actual_size),
                unverified,
            ));
        }
        // Fill the list with the real hashes/sizes, flagging
        // the entries that were downloaded without an upstream
        // hash (D-7).
        for library in libraries.iter_mut() {
            let Some((_, sha1, size, unverified)) = downloaded
                .iter()
                .find(|(name, _, _, _)| name == &library.name)
            else {
                continue;
            };
            if let Some(artifact) = library.downloads.as_mut().and_then(|d| d.artifact.as_mut()) {
                if let Some(sha1) = sha1 {
                    artifact.sha1 = sha1.clone();
                }
                if let Some(size) = size {
                    artifact.size = *size;
                }
                artifact.unverified = *unverified;
            }
        }
        Ok(())
    }

    /// Copy the installed Vanilla client jar into staging at the
    /// Maven path the ForgeWrapper detector expects
    /// (`libraries/com/mojang/minecraft/<mc>/minecraft-<mc>-client.jar`).
    /// Returns the (SHA-1, size) of the copied file for the
    /// SQLite record. The source is the shared, already-installed
    /// (and hash-validated) client jar; a missing source means
    /// the Vanilla install is incomplete and the loader install
    /// fails honestly.
    async fn stage_minecraft_client_jar(
        &self,
        staging: &Path,
        mc_version: &str,
    ) -> Result<(String, u64)> {
        let client_path = loader_manager::minecraft_client_maven_path(mc_version);
        let source = self
            .layout
            .version_dir(mc_version)
            .join(format!("{mc_version}.jar"));
        let destination = staging.join("libraries").join(&client_path);
        if !source.is_file() {
            return Err(LoaderInstallError::Launcher(LauncherError::validation(
                format!(
                    "the Vanilla client jar is missing at {} — install the game again before installing the loader",
                    source.display()
                ),
            )));
        }
        if let Some(parent) = destination.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        tokio::fs::copy(&source, &destination).await?;
        let bytes = tokio::fs::read(&destination).await?;
        Ok((sha1_hex(&bytes), bytes.len() as u64))
    }

    /// Re-validate staging before promotion. Existence alone is
    /// not enough: staging is reused across retries, so a file
    /// corrupted or tampered with between attempts must be
    /// caught here. Every library with a known SHA-1/size is
    /// re-checked against the bytes on disk (libraries without
    /// an upstream hash keep the existence check), the profile
    /// JSON is re-read and parsed, and natives are re-extracted
    /// from the now-verified jars. On any failure the whole
    /// staging tree is invalidated (removed), so a retry
    /// re-downloads from scratch instead of promoting a bad file.
    async fn verify_staging(
        &self,
        profile: &LoaderProfile,
        staging: &Path,
        native_plans: &[(PathBuf, Vec<String>)],
        natives_dir: &Path,
    ) -> Result<()> {
        let profile_id = &profile.id;
        let mut problems: Vec<String> = Vec::new();
        let version_dir = staging.join("meta").join("versions").join(profile_id);
        let profile_json = version_dir.join(format!("{profile_id}.json"));
        match tokio::fs::read(&profile_json).await {
            Ok(bytes)
                if !bytes.is_empty()
                    && serde_json::from_slice::<serde_json::Value>(&bytes).is_ok() => {}
            _ => problems.push(format!("meta/versions/{profile_id}/{profile_id}.json")),
        }
        for library in profile.libraries.iter().chain(profile.maven_files.iter()) {
            if let Some(artifact) = library.downloads.as_ref().and_then(|d| d.artifact.as_ref()) {
                let path = staging.join("libraries").join(&artifact.path);
                let valid = if artifact.sha1.is_empty() {
                    // No upstream hash (see D-7): existence only.
                    path.exists()
                } else {
                    let size = if artifact.size > 0 {
                        Some(artifact.size)
                    } else {
                        None
                    };
                    file_is_valid(&path, Some(&artifact.sha1), size).await
                };
                if !valid {
                    problems.push(format!("libraries/{}", artifact.path));
                }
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
            Err(LoaderInstallError::Launcher(LauncherError::Operation(
                format!(
                    "loader staging validation failed, {} file(s) invalid: {}",
                    problems.len(),
                    problems
                        .iter()
                        .take(5)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            )))
        }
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

    async fn mark_loader_status(
        &self,
        id: Uuid,
        status: InstallStatus,
        error: Option<String>,
    ) -> launcher_core::Result<()> {
        let mut instance = self.load_instance(id)?;
        instance.loader_install_status = status;
        instance.loader_install_error = error;
        instance.touch();
        self.persist_instance(&instance)
    }

    async fn set_stage(&self, job_id: Uuid, stage: &str) -> Result<()> {
        self.jobs
            .set_stage(job_id, stage.to_string())
            .await
            .map_err(LoaderInstallError::Launcher)?;
        Ok(())
    }

    async fn check_cancelled(&self, job_id: Uuid, cancel: &Arc<AtomicBool>) -> Result<()> {
        if cancel.load(Ordering::SeqCst) {
            return Err(LoaderInstallError::Cancelled);
        }
        let job = self.jobs.get(job_id).await?;
        if job.state == JobState::Cancelled || job.state == JobState::Cancelling {
            cancel.store(true, Ordering::SeqCst);
            return Err(LoaderInstallError::Cancelled);
        }
        Ok(())
    }
}
