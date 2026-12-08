use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use launcher_config::AppConfig;
use launcher_core::{
    EventPayload, InstallStatus, Instance, InstanceChange, JobType, LauncherError, Loader,
    LoaderType, Resolution, Result, StratusEvent, is_valid_game_version, is_valid_loader_version,
};
use launcher_storage::installed_files;
use launcher_storage::instances as instance_store;
use launcher_storage::jobs as job_store;
use tokio::sync::Mutex;
use tracing::info;
use uuid::Uuid;
use version_manager::GameVersionSummary;

use crate::install::VanillaInstaller;
use crate::job_manager::{EventSink, JobManager};
use crate::launch::{LaunchRegistry, new_launch_registry};
use crate::loader::LoaderInstaller;
use crate::validate_instance_name;

/// Input for creating an instance. All fields are validated before
/// anything is written to disk or to SQLite.
#[derive(Debug, Clone)]
pub struct CreateInstanceInput {
    pub name: String,
    pub game_version: String,
    pub loader: Option<Loader>,
    pub memory_min_mb: Option<u32>,
    pub memory_max_mb: Option<u32>,
    pub resolution: Option<Resolution>,
    pub java_executable: Option<String>,
}

#[derive(Debug, Clone)]
pub struct RenameInstanceInput {
    pub id: Uuid,
    pub new_name: String,
}

/// Service that owns the instance lifecycle.
///
/// Writes are serialised through a mutex so two concurrent creates
/// cannot claim the same directory, and so a delete cannot race a
/// rename. Instance records are persisted through the single
/// shared helper in `crate::persist` (audit P-2): the JSON file
/// is written atomically first, then the SQLite index row.
pub struct InstanceManager {
    pub(crate) config: AppConfig,
    /// Live configuration, refreshed by `update_config` when the
    /// user saves settings. Settings that take effect on save
    /// (memory defaults, default Java, download limits) read from
    /// here; paths (`data_root`/`instances_root`) keep using the
    /// startup snapshot in `config`, which never changes at
    /// runtime.
    pub(crate) live_config: Arc<RwLock<AppConfig>>,
    pub(crate) db_path: PathBuf,
    pub(crate) jobs: JobManager,
    pub(crate) sink: Arc<dyn EventSink>,
    pub(crate) write_lock: Mutex<()>,
    pub(crate) installer: Arc<VanillaInstaller>,
    pub(crate) launches: LaunchRegistry,
    /// Fase 5: loaders. The manager lists loader versions from
    /// the official APIs; the installer downloads profiles and
    /// libraries for Fabric/Quilt (Forge/NeoForge need their
    /// official installer — see `loader.rs`).
    pub(crate) loader_manager: Arc<loader_manager::LoaderManager>,
    pub(crate) loader_installer: Arc<LoaderInstaller>,
    /// Fase 6: modpacks. Search/versions go through the provider
    /// registry; the installer imports ZIPs and provider
    /// versions into new instances.
    pub(crate) modpack_manager: Arc<modpack_manager::ModpackManager>,
    pub(crate) modpack_installer: Arc<crate::modpack::ModpackInstaller>,
    /// Fase 4: contas Microsoft. `None` (ou nenhuma conta
    /// padrão) significa lançamento offline, como na Fase 3.
    pub(crate) auth: Option<Arc<auth_manager::AccountManager>>,
    /// Java runtimes downloaded from Mojang
    /// (`<data-root>/java/<component>/<version>`). Owned by the
    /// `java-runtime` crate; the UI wires `install_java_runtime`
    /// / `list_java_runtimes` (see `launch.rs`) to it.
    pub(crate) java_runtime_manager: Arc<java_runtime::JavaRuntimeManager>,
}

impl InstanceManager {
    pub fn new(config: AppConfig, jobs: JobManager, sink: Arc<dyn EventSink>) -> Self {
        let db_path = config.database_path();
        let cache_dir = config.effective_data_root().join("cache");
        let version_manager = Arc::new(version_manager::VersionManager::new(cache_dir.clone()));
        let installer = Arc::new(VanillaInstaller::new(
            config.clone(),
            jobs.clone(),
            Arc::clone(&sink),
            Arc::clone(&version_manager),
            download_manager::DownloadManager::new(),
        ));
        let loader_manager = Arc::new(loader_manager::LoaderManager::new(cache_dir));
        let loader_installer = Arc::new(LoaderInstaller::new(
            config.clone(),
            jobs.clone(),
            Arc::clone(&sink),
            version_manager,
            download_manager::DownloadManager::new(),
            Arc::clone(&loader_manager),
        ));
        // Fase 6: modpacks. Modrinth, ATLauncher, FTB and
        // Technic need no key; CurseForge reads its key from
        // CURSEFORGE_API_KEY (or from the app config via
        // `with_modpack_manager` in the desktop app). Without a
        // key the CurseForge provider reports "not configured"
        // and ZIP import keeps working.
        let modpack_manager = Arc::new(
            modpack_manager::ModpackManager::new()
                .with_provider(Arc::new(provider_modrinth::ModrinthClient::new()))
                .with_provider(Arc::new(provider_curseforge::CurseForgeClient::from_env()))
                .with_provider(Arc::new(provider_atlauncher::ATLauncherClient::new()))
                .with_provider(Arc::new(provider_ftb::FTBClient::new()))
                .with_provider(Arc::new(provider_technic::TechnicClient::new())),
        );
        let modpack_installer = Arc::new(crate::modpack::ModpackInstaller::new(
            config.clone(),
            jobs.clone(),
            Arc::clone(&sink),
            Arc::clone(&installer),
            Arc::clone(&loader_installer),
            Arc::clone(&loader_manager),
            Arc::clone(&modpack_manager),
        ));
        let java_runtime_manager = Arc::new(java_runtime::JavaRuntimeManager::new(
            config.effective_data_root(),
        ));
        let live_config = Arc::new(RwLock::new(config.clone()));
        Self {
            config,
            live_config,
            db_path,
            jobs,
            sink,
            write_lock: Mutex::new(()),
            installer,
            launches: new_launch_registry(),
            auth: None,
            loader_manager,
            loader_installer,
            modpack_manager,
            modpack_installer,
            java_runtime_manager,
        }
    }

    /// Fase 4: attach the account manager. When a default
    /// Microsoft account exists, launches use its real session
    /// (name / UUID / Minecraft token) instead of the offline
    /// session; without one, launches stay offline.
    pub fn with_auth_manager(mut self, auth: Arc<auth_manager::AccountManager>) -> Self {
        self.auth = Some(auth);
        self
    }

    /// Test override: install from a different version manager
    /// (e.g. one pointed at a local fixture manifest).
    pub fn with_version_manager(mut self, vm: Arc<version_manager::VersionManager>) -> Self {
        self.installer = Arc::new((*self.installer).clone().with_version_manager(vm.clone()));
        self.loader_installer = Arc::new((*self.loader_installer).clone().with_version_manager(vm));
        self.modpack_installer = Arc::new(
            (*self.modpack_installer)
                .clone()
                .with_vanilla_installer(Arc::clone(&self.installer))
                .with_loader_installer(Arc::clone(&self.loader_installer)),
        );
        self
    }

    /// Test override: use a different loader manager (e.g. one
    /// pointed at a local fixture server).
    pub fn with_loader_manager(mut self, lm: Arc<loader_manager::LoaderManager>) -> Self {
        self.loader_manager = Arc::clone(&lm);
        self.loader_installer = Arc::new(
            (*self.loader_installer)
                .clone()
                .with_loader_manager(lm.clone()),
        );
        self.modpack_installer = Arc::new(
            (*self.modpack_installer)
                .clone()
                .with_loader_manager(lm)
                .with_loader_installer(Arc::clone(&self.loader_installer)),
        );
        self
    }

    /// Override the modpack provider registry (e.g. providers
    /// pointed at a local fixture server, or a CurseForge client
    /// with the key from the app config).
    pub fn with_modpack_manager(mut self, manager: Arc<modpack_manager::ModpackManager>) -> Self {
        self.modpack_manager = Arc::clone(&manager);
        self.modpack_installer = Arc::new(
            (*self.modpack_installer)
                .clone()
                .with_modpack_manager(manager),
        );
        self
    }

    /// Test override: use a different Java runtime manager (e.g.
    /// one pointed at a local fixture server).
    pub fn with_java_runtime_manager(
        mut self,
        manager: Arc<java_runtime::JavaRuntimeManager>,
    ) -> Self {
        self.java_runtime_manager = manager;
        self
    }

    /// Test override: allow `http://` loopback downloads and fetch
    /// asset objects from a custom base URL (local fixture server).
    pub fn with_install_overrides(
        mut self,
        allow_insecure: bool,
        resources_base_url: Option<String>,
    ) -> Self {
        self.installer = Arc::new(
            (*self.installer)
                .clone()
                .with_allow_insecure(allow_insecure)
                .with_resources_base_url(resources_base_url),
        );
        self.loader_installer = Arc::new(
            (*self.loader_installer)
                .clone()
                .with_allow_insecure(allow_insecure),
        );
        self.modpack_installer = Arc::new(
            (*self.modpack_installer)
                .clone()
                .with_vanilla_installer(Arc::clone(&self.installer))
                .with_loader_installer(Arc::clone(&self.loader_installer))
                .with_allow_insecure(allow_insecure),
        );
        self
    }

    /// Game versions from the Mojang manifest (releases + snapshots,
    /// newest first). Network failure with no cache is an error.
    pub async fn get_game_versions(&self) -> Result<Vec<GameVersionSummary>> {
        self.installer.get_game_versions().await
    }

    /// Start a Vanilla install for an instance. Returns the
    /// `InstallGame` job immediately; the install runs in the
    /// background and reports through the job events. Instances
    /// with a loader selected install their Vanilla base this
    /// way too — the loader itself is installed afterwards with
    /// `install_loader` (Phase 5). Only one install per instance
    /// runs at a time.
    pub async fn install_vanilla(&self, id: Uuid) -> Result<launcher_core::Job> {
        let instance = self.get_instance(id)?;
        if instance.install_status == InstallStatus::Installing {
            let already_running = self.jobs.list().await.iter().any(|j| {
                j.kind == JobType::InstallGame
                    && j.instance_id == Some(id)
                    && !j.state.is_terminal()
            });
            if already_running {
                return Err(LauncherError::validation(
                    "an install is already running for this instance",
                ));
            }
        }
        let job = self
            .jobs
            .create(
                JobType::InstallGame,
                Some(id),
                Some(format!(
                    "Install Minecraft {} for {}",
                    instance.game_version, instance.name
                )),
            )
            .await?;
        let installer = Arc::clone(&self.installer);
        let job_id = job.id;
        tokio::spawn(async move {
            installer.run(job_id, id).await;
        });
        Ok(job)
    }

    /// Change an instance's Minecraft version and reinstall the
    /// game for the new version. Returns the `InstallGame` job
    /// immediately; the install runs in the background exactly
    /// like a fresh `install_vanilla` (it keys everything off
    /// the instance's `game_version`, which is updated first).
    ///
    /// The old version's installed-file rows are deleted first
    /// (the shared files themselves stay — other instances may
    /// share them, and the new install re-records its own rows).
    /// The loader is version-specific, so it is cleared: the
    /// user adds the loader again for the new version from the
    /// Loader section. Mods, worlds, servers and configs inside
    /// `minecraft/` are untouched user content — they may stop
    /// working on the new version, and the UI warns about that.
    /// Refuses while the game is running or an install/loader
    /// job for the instance is active.
    pub async fn change_game_version(
        &self,
        id: Uuid,
        new_version: &str,
    ) -> Result<launcher_core::Job> {
        let new_version = new_version.trim();
        if !is_valid_game_version(new_version) {
            return Err(LauncherError::validation(format!(
                "game_version '{new_version}' is not a valid Minecraft version (e.g. 1.21.1, 26.3, 26.4-rc-1)"
            )));
        }
        let mut instance = self.get_instance(id)?;
        if instance.game_version == new_version {
            return Err(LauncherError::validation(format!(
                "this instance is already on Minecraft {new_version}"
            )));
        }
        {
            let launches = self.launches.read().await;
            if let Some(handle) = launches.get(&id) {
                if handle.is_running().await {
                    return Err(LauncherError::validation(
                        "stop the game before changing the Minecraft version",
                    ));
                }
            }
        }
        let active_install = self.jobs.list().await.iter().any(|j| {
            matches!(
                j.kind,
                JobType::InstallGame | JobType::InstallLoader | JobType::InstallModpack
            ) && j.instance_id == Some(id)
                && !j.state.is_terminal()
        });
        if active_install {
            return Err(LauncherError::validation(
                "wait for the running install to finish before changing the Minecraft version",
            ));
        }
        // The new version must exist in the Mojang manifest —
        // checked up front so a typo fails fast instead of
        // failing the install job later.
        let known = self
            .installer
            .get_game_versions()
            .await?
            .iter()
            .any(|v| v.id == new_version);
        if !known {
            return Err(LauncherError::validation(format!(
                "Minecraft {new_version} was not found in the version list — check the version and try again"
            )));
        }
        let old_version = std::mem::replace(&mut instance.game_version, new_version.to_string());
        instance.loader = None;
        instance.loader_install_status = InstallStatus::NotInstalled;
        instance.loader_install_error = None;
        instance.install_status = InstallStatus::NotInstalled;
        instance.install_error = None;
        instance.installed_at = None;
        instance.touch();
        {
            let conn = self.connect()?;
            installed_files::delete_for_instance(&conn, &id)?;
        }
        self.persist_instance(&instance)?;
        info!(instance_id = %id, from = %old_version, to = %new_version, "game version changed; loader cleared, reinstalling");
        let (event, payload) = EventPayload::instance_changed(id, InstanceChange::Updated);
        self.sink.emit(event, payload);
        self.install_vanilla(id).await
    }

    /// Persist an instance record (`instance.json` + SQLite row).
    /// Shared by rename/delete-adjacent updates and the launch
    /// module's Java selection. Delegates to the single shared
    /// helper (audit P-2): atomic JSON write first, SQLite
    /// index second, with repair + read-back verification.
    pub(crate) fn persist_instance(&self, instance: &Instance) -> Result<()> {
        crate::persist::persist_instance(&self.db_path, instance)
    }

    pub fn config(&self) -> &AppConfig {
        &self.config
    }

    /// Replace the live configuration after the user saves
    /// settings (`update_config`), and push the download limits
    /// to the process-wide limiter so the next downloads use
    /// them. The startup snapshot in `self.config` is untouched
    /// (paths never change at runtime).
    pub fn refresh_config(&self, config: AppConfig) {
        download_manager::set_global_limits(
            config.downloads.concurrent_downloads,
            config.downloads.speed_limit_kbps,
        );
        if let Ok(mut guard) = self.live_config.write() {
            *guard = config;
        }
    }

    /// A clone of the live configuration (defaults to the
    /// startup config until `refresh_config` runs).
    pub(crate) fn live_config(&self) -> AppConfig {
        match self.live_config.read() {
            Ok(guard) => guard.clone(),
            Err(err) => err.into_inner().clone(),
        }
    }

    /// The shared storage layout for this configuration
    /// (`libraries/`, `meta/`, `assets/` under the data root).
    pub(crate) fn layout(&self) -> crate::layout::SharedLayout {
        crate::layout::SharedLayout::from_config(&self.config)
    }

    pub fn jobs(&self) -> &JobManager {
        &self.jobs
    }

    pub(crate) fn connect(&self) -> Result<rusqlite::Connection> {
        launcher_storage::open(&self.db_path)
    }

    /// Directory for an instance, derived from a slug of its name.
    /// A custom directory is not supported in Phase 1 (it is a
    /// Phase 7 / settings concern); the directory is always under
    /// the configured instances root.
    pub fn directory_for(&self, name: &str) -> PathBuf {
        let slug = slugify(name);
        self.config.effective_instances_root().join(slug)
    }

    pub fn list_instances(&self) -> Result<Vec<Instance>> {
        let conn = self.connect()?;
        instance_store::list(&conn)
    }

    pub fn get_instance(&self, id: Uuid) -> Result<Instance> {
        let conn = self.connect()?;
        instance_store::get(&conn, &id.to_string())?
            .ok_or_else(|| LauncherError::InstanceNotFound(id.to_string()))
    }

    pub async fn create_instance(&self, input: CreateInstanceInput) -> Result<Instance> {
        validate_instance_name(&input.name)?;
        if !is_valid_game_version(&input.game_version) {
            return Err(LauncherError::validation(format!(
                "game_version '{}' is not a valid Minecraft version (e.g. 1.21.1, 26.3, 26.4-rc-1)",
                input.game_version
            )));
        }
        if let Some(loader) = &input.loader {
            validate_loader(&input.game_version, loader)?;
        }
        // A Java given at creation must be a runtime the launcher
        // manages (`<data-root>/java/...`): launches never run a
        // Java from the computer, so storing one would only fail
        // at launch time. (The UI never sends one today; this
        // guards API callers. `set_instance_java` enforces the
        // same rule when the choice changes later.)
        if let Some(java) = input
            .java_executable
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if !java_manager::is_managed_java_path(
                &self.config.effective_data_root(),
                Path::new(java),
            ) {
                return Err(LauncherError::validation(
                    "o Java da instância precisa ser um runtime baixado pelo launcher, \
                     em <diretório de dados>/java/ — Java instalado no computador não \
                     é mais usado para jogar",
                ));
            }
        }
        // Memory defaults come from the live config (Settings):
        // a save applies them to the next created instance.
        // Instances already created keep their own values.
        let live = self.live_config();
        let memory_min = input.memory_min_mb.unwrap_or(live.minecraft.memory_min_mb);
        let memory_max = input.memory_max_mb.unwrap_or(live.minecraft.memory_max_mb);
        validate_memory(memory_min, memory_max)?;
        if let Some(res) = input.resolution {
            if res.width < 320 || res.width > 7680 || res.height < 240 || res.height > 4320 {
                return Err(LauncherError::validation(
                    "resolution must be between 320x240 and 7680x4320",
                ));
            }
        }

        let _guard = self.write_lock.lock().await;
        let game_directory = self.directory_for(&input.name);
        if game_directory.exists() {
            return Err(LauncherError::InstanceAlreadyExists(format!(
                "an instance directory already exists at {}",
                game_directory.display()
            )));
        }

        let job = self
            .jobs
            .create(
                JobType::CreateInstance,
                None,
                Some(format!("Create instance {}", input.name.trim())),
            )
            .await?;
        let mut instance = Instance::new(
            input.name.trim().to_string(),
            input.game_version.clone(),
            input.loader.clone(),
            game_directory.to_string_lossy().to_string(),
        );
        instance.memory_min_mb = memory_min;
        instance.memory_max_mb = memory_max;
        instance.resolution = input.resolution;
        instance.java_executable = input
            .java_executable
            .as_ref()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        // `set_stage` failing only means the job record vanished;
        // the create itself continues, and `complete` below will
        // surface that failure instead of reporting success.
        let _ = self
            .jobs
            .set_stage(job.id, "Creating instance directory".to_string())
            .await;

        let result = self.create_on_disk(&instance).await;
        match result {
            Ok(()) => {
                self.jobs.complete(job.id).await?;
                info!(instance_id = %instance.id, "instance created");
                let (_event, payload) =
                    EventPayload::instance_changed(instance.id, InstanceChange::Created);
                self.sink.emit(StratusEvent::InstanceChanged, payload);
                Ok(instance)
            }
            Err(err) => {
                let _ = self
                    .jobs
                    .fail(
                        job.id,
                        launcher_core::JobError {
                            code: err.code().to_string(),
                            message: err.to_string(),
                        },
                    )
                    .await;
                Err(err)
            }
        }
    }

    async fn create_on_disk(&self, instance: &Instance) -> Result<()> {
        let dir = Path::new(&instance.game_directory);
        // Safety: never create outside the configured instances root.
        let root = self.config.effective_instances_root();
        if !dir.starts_with(&root) {
            return Err(LauncherError::validation(
                "instance directory must be inside the instances root",
            ));
        }
        tokio::fs::create_dir_all(dir.join("minecraft"))
            .await
            .map_err(|e| LauncherError::Io(e.to_string()))?;
        let config_path = dir.join("instance.json");
        let text = serde_json::to_string_pretty(instance)
            .map_err(|e| LauncherError::Storage(e.to_string()))?;
        if let Err(err) = launcher_core::atomic_write(&config_path, text.as_bytes()) {
            let _ = tokio::fs::remove_dir_all(dir).await;
            return Err(err);
        }
        let conn = self.connect()?;
        if let Err(err) = instance_store::insert(&conn, instance) {
            let _ = tokio::fs::remove_dir_all(dir).await;
            return Err(err);
        }
        Ok(())
    }

    pub async fn rename_instance(&self, input: RenameInstanceInput) -> Result<Instance> {
        validate_instance_name(&input.new_name)?;
        let _guard = self.write_lock.lock().await;
        let mut instance = self.get_instance(input.id)?;
        let new_name = input.new_name.trim().to_string();
        if new_name == instance.name {
            return Ok(instance);
        }
        let new_dir = self.directory_for(&new_name);
        if new_dir.exists() && new_dir != Path::new(&instance.game_directory) {
            return Err(LauncherError::InstanceAlreadyExists(format!(
                "an instance directory already exists at {}",
                new_dir.display()
            )));
        }
        let old_dir = PathBuf::from(&instance.game_directory);
        // Keep the old record so a failed rename can restore
        // both the directory *and* the old `instance.json`
        // inside it (audit P-2: the previous rollback moved the
        // directory back but left the new name in the JSON).
        let old_json = serde_json::to_string_pretty(&instance)
            .map_err(|e| LauncherError::Storage(e.to_string()))?;
        // Rename the directory first, then update both records. If
        // the SQLite update fails, move the directory back and
        // rewrite the old JSON inside it.
        if old_dir.exists() && new_dir != old_dir {
            if let Err(err) = tokio::fs::rename(&old_dir, &new_dir).await {
                return Err(LauncherError::Io(err.to_string()));
            }
        }
        instance.name = new_name;
        instance.game_directory = new_dir.to_string_lossy().to_string();
        instance.touch();
        let config_path = new_dir.join("instance.json");
        let text = serde_json::to_string_pretty(&instance)
            .map_err(|e| LauncherError::Storage(e.to_string()))?;
        if let Err(err) = launcher_core::atomic_write(&config_path, text.as_bytes()) {
            let _ = tokio::fs::rename(&new_dir, &old_dir).await;
            return Err(err);
        }
        let conn = self.connect()?;
        if let Err(err) = instance_store::update(&conn, &instance) {
            let _ = tokio::fs::rename(&new_dir, &old_dir).await;
            // The directory is back, but its `instance.json`
            // still carries the new name/directory — rewrite
            // the old record so the rename leaves no trace.
            if let Err(rewrite_err) =
                launcher_core::atomic_write(&old_dir.join("instance.json"), old_json.as_bytes())
            {
                tracing::error!(
                    "rename of instance {} failed and the old instance.json could not be restored: {rewrite_err}",
                    instance.id
                );
            }
            return Err(err);
        }
        info!(instance_id = %instance.id, "instance renamed");
        let (event, payload) = EventPayload::instance_changed(instance.id, InstanceChange::Renamed);
        self.sink.emit(event, payload);
        Ok(instance)
    }

    pub async fn delete_instance(&self, id: Uuid) -> Result<()> {
        // P-4: never delete an instance while its game is running.
        self.require_not_running(id).await?;
        let _guard = self.write_lock.lock().await;
        let instance = self.get_instance(id)?;
        let job = self
            .jobs
            .create(
                JobType::DeleteInstance,
                Some(id),
                Some(format!("Delete instance {}", instance.name)),
            )
            .await?;
        // P-4: the database goes first — index row, recorded
        // installed files and the instance's other jobs, in one
        // transaction — and only then the directory. If the
        // database delete fails, the directory is untouched; if
        // the directory removal fails afterwards, the row is
        // already gone (the leftover directory is reported, not
        // hidden). The in-flight delete job itself is kept so it
        // can be completed normally below.
        let conn = self.connect()?;
        let db_result = (|| -> Result<()> {
            let tx = conn
                .unchecked_transaction()
                .map_err(|e| LauncherError::Storage(e.to_string()))?;
            installed_files::delete_for_instance(&tx, &id)?;
            job_store::delete_for_instance_except(&tx, &id, &job.id)?;
            instance_store::delete(&tx, &id.to_string())?;
            tx.commit()
                .map_err(|e| LauncherError::Storage(e.to_string()))?;
            Ok(())
        })();
        if let Err(err) = db_result {
            let _ = self
                .jobs
                .fail(
                    job.id,
                    launcher_core::JobError {
                        code: err.code().to_string(),
                        message: err.to_string(),
                    },
                )
                .await;
            return Err(err);
        }
        let dir = PathBuf::from(&instance.game_directory);
        let root = self.config.effective_instances_root();
        // Only delete directories inside the instances root.
        if dir.starts_with(&root) && dir.exists() {
            if let Err(err) = tokio::fs::remove_dir_all(&dir).await {
                let _ = self
                    .jobs
                    .fail(
                        job.id,
                        launcher_core::JobError {
                            code: "io".to_string(),
                            message: err.to_string(),
                        },
                    )
                    .await;
                return Err(LauncherError::Io(err.to_string()));
            }
        }
        self.jobs.complete(job.id).await?;
        info!(instance_id = %id, "instance deleted");
        let (event, payload) = EventPayload::instance_changed(id, InstanceChange::Deleted);
        self.sink.emit(event, payload);
        Ok(())
    }
}

pub(crate) fn validate_memory(min_mb: u32, max_mb: u32) -> Result<()> {
    if !(256..=65_536).contains(&min_mb) {
        return Err(LauncherError::validation(
            "memory_min_mb must be between 256 and 65536",
        ));
    }
    if max_mb < min_mb || max_mb > 65_536 {
        return Err(LauncherError::validation(
            "memory_max_mb must be >= memory_min_mb and <= 65536",
        ));
    }
    Ok(())
}

fn validate_loader(game_version: &str, loader: &Loader) -> Result<()> {
    if loader.version.trim().is_empty() {
        return Err(LauncherError::validation(
            "loader version must not be empty",
        ));
    }
    // D-1: the version is embedded in profile ids and meta
    // URLs, so a `/` or `\` would escape the profile directory
    // (which `remove_loader` deletes) or change the fetched URL.
    // Real loader versions are `0.16.9`, `47.2.0`, `21.1.133`,
    // `20.2.3-beta` — this also covers the modpack-import path,
    // which creates the instance with the manifest's loader.
    if !is_valid_loader_version(loader.version.trim()) {
        return Err(LauncherError::validation(format!(
            "loader version '{}' is not a valid loader version",
            loader.version
        )));
    }
    // Phase 1 does not download loader metadata, so it cannot check
    // the full compatibility matrix; it only rejects the combinations
    // that are known to be impossible from the version shape.
    let _ = game_version;
    let _ = loader.kind;
    match loader.kind {
        LoaderType::Fabric | LoaderType::Quilt | LoaderType::Forge | LoaderType::NeoForge => Ok(()),
    }
}

/// Filesystem-safe slug: lowercase, alphanumerics and `-`, anything
/// else becomes `-`, collapsed, trimmed, with a fallback.
pub fn slugify(name: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in name.trim().to_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    let slug = out.trim_matches('-').to_string();
    if slug.is_empty() {
        "instance".to_string()
    } else {
        slug
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugify_is_safe() {
        assert_eq!(slugify("My Vanilla 1.21.1"), "my-vanilla-1-21-1");
        assert_eq!(slugify("  !!!  "), "instance");
    }
}
