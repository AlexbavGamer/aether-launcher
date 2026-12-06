//! Fase 7 — gestão avançada: mods, resource packs, shaders,
//! mundos, duplicação e backup de instâncias, e diagnóstico.
//!
//! The methods here are thin: the rules live in `mod-manager`
//! (which works on `.minecraft/` directories), and this module
//! resolves the instance, guards the game state, and keeps the
//! SQLite index consistent. A running game blocks any mutation
//! of its instance's content — the game may be reading those
//! files, and a rename under it would corrupt the session.

use std::path::{Path, PathBuf};

use chrono::Utc;
use launcher_core::{InstallStatus, Instance, LauncherError, Result};
use launcher_storage::instances as instance_store;
use mod_manager::{DiagnosticsInput, InstanceSummary, JavaSummary, JobSummary};
use uuid::Uuid;

use crate::instance_manager::slugify;
use crate::validate_instance_name;

impl super::InstanceManager {
    /// The instance's game directory (`minecraft/` — mods,
    /// saves, config…; the shared game files live under the
    /// data root, see `layout::SharedLayout`).
    pub(crate) fn minecraft_dir(&self, id: Uuid) -> Result<PathBuf> {
        let instance = self.get_instance(id)?;
        Ok(PathBuf::from(&instance.game_directory).join("minecraft"))
    }

    /// Refuse content mutations while the game is running for
    /// this instance. Also used by `delete_instance` (P-4).
    pub(crate) async fn require_not_running(&self, id: Uuid) -> Result<()> {
        let status = self.launch_status(id).await?;
        if status.running {
            return Err(LauncherError::validation(
                "the game is running for this instance — stop it before changing its content",
            ));
        }
        Ok(())
    }

    // ------------------------------------------------------------
    // Mods
    // ------------------------------------------------------------

    pub fn list_mods(&self, id: Uuid) -> Result<Vec<mod_manager::ModInfo>> {
        let mc_dir = self.minecraft_dir(id)?;
        Ok(mod_manager::list_mods(&mc_dir)?)
    }

    pub async fn set_mod_enabled(
        &self,
        id: Uuid,
        file_name: &str,
        enabled: bool,
    ) -> Result<mod_manager::ModInfo> {
        self.require_not_running(id).await?;
        let mc_dir = self.minecraft_dir(id)?;
        Ok(mod_manager::set_mod_enabled(&mc_dir, file_name, enabled)?)
    }

    pub async fn remove_mod(&self, id: Uuid, file_name: &str) -> Result<()> {
        self.require_not_running(id).await?;
        let mc_dir = self.minecraft_dir(id)?;
        Ok(mod_manager::remove_mod(&mc_dir, file_name)?)
    }

    pub async fn add_mod(&self, id: Uuid, source: &Path) -> Result<mod_manager::ModInfo> {
        self.require_not_running(id).await?;
        let mc_dir = self.minecraft_dir(id)?;
        Ok(mod_manager::add_mod(&mc_dir, source)?)
    }

    /// Install one mod from Modrinth or CurseForge into the
    /// instance: resolve the requested version, check it
    /// matches the instance's Minecraft version and loader,
    /// download the mod JAR (hash-validated when the provider
    /// supplies one) and install it through the same
    /// `mod_manager::add_mod` path the local "add mod" button
    /// uses — so the file is validated as a JAR, duplicates
    /// are refused and the mod shows up in `list_mods` exactly
    /// like a locally added one. A Vanilla instance (no loader)
    /// cannot run mods; a version whose file has no download
    /// URL (a CurseForge author blocked distribution) fails
    /// honestly instead of downloading nothing. Blocked while
    /// the game is running.
    pub async fn install_mod(
        &self,
        id: Uuid,
        kind: modpack_manager::ProviderKind,
        project_id: &str,
        version_id: &str,
    ) -> Result<mod_manager::ModInfo> {
        let instance = self.get_instance(id)?;
        let loader = instance.loader.as_ref().ok_or_else(|| {
            LauncherError::validation(
                "this instance has no loader — install Fabric, Quilt, Forge or NeoForge \
                 before adding mods",
            )
        })?;
        let loader_kind = loader.kind;
        self.require_not_running(id).await?;
        let versions = self
            .modpack_manager
            .get_versions(
                kind,
                project_id,
                Some(&instance.game_version),
                Some(loader_kind),
            )
            .await
            .map_err(|e| LauncherError::Operation(e.to_string()))?;
        let version = versions
            .iter()
            .find(|v| v.version_id == version_id)
            .ok_or_else(|| {
                LauncherError::Operation(format!(
                    "version '{version_id}' of project '{project_id}' was not found on {}",
                    kind.display_name()
                ))
            })?;
        // Compatibility: a version that declares its Minecraft
        // versions / loaders must include this instance's; a
        // version that declares neither is taken as-is (some
        // providers leave them blank).
        assert_mod_version_compatible(version, &instance.game_version, loader_kind)?;
        // The first file is the install candidate: Modrinth
        // orders the author's primary file first, CurseForge
        // versions carry exactly one file.
        let file = version.files.first().ok_or_else(|| {
            LauncherError::validation(format!(
                "version {} of this mod has no file to download",
                version.version_number
            ))
        })?;
        let url = file.url.clone().ok_or_else(|| {
            LauncherError::validation(format!(
                "version {} of this mod cannot be downloaded — the author blocked \
                 distribution on {}",
                version.version_number,
                kind.display_name()
            ))
        })?;
        // D-1: the file name comes from the provider API and is
        // untrusted; the provider already drops unsafe names,
        // but never join one into a path without checking again.
        let file_name =
            modpack_manager::validate_provider_file_name(&file.path).ok_or_else(|| {
                LauncherError::validation(format!(
                    "version {} of this mod has an unsafe file name",
                    version.version_number
                ))
            })?;
        let mc_dir = self.minecraft_dir(id)?;
        let mods_dir = mc_dir.join("mods");
        if mods_dir.join(&file_name).exists()
            || mods_dir.join(format!("{file_name}.disabled")).exists()
        {
            return Err(LauncherError::validation(format!(
                "a mod named '{file_name}' is already installed in this instance"
            )));
        }
        let downloaded = self
            .modpack_installer
            .download_file(&url, file.sha1.clone(), file.size, &file_name)
            .await
            .map_err(|e| match e {
                crate::modpack::ModpackInstallError::Launcher(inner) => inner,
                other => LauncherError::Operation(other.to_string()),
            })?;
        let installed = mod_manager::add_mod(&mc_dir, &downloaded);
        let _ = std::fs::remove_file(&downloaded);
        let _ = std::fs::remove_dir(downloaded.parent().unwrap_or(Path::new("")));
        Ok(installed?)
    }
}

/// A provider version is compatible with an instance when it
/// declares the instance's Minecraft version and loader — or
/// declares neither (some providers leave them blank, and such
/// a version is taken as-is). Shared by `install_mod` and the
/// mod updater so both refuse the same mismatches.
pub(crate) fn assert_mod_version_compatible(
    version: &modpack_manager::ModpackVersion,
    game_version: &str,
    loader_kind: launcher_core::LoaderType,
) -> Result<()> {
    if !version.game_versions.is_empty()
        && !version.game_versions.contains(&game_version.to_string())
    {
        return Err(LauncherError::validation(format!(
            "version {} of this mod is for Minecraft {}, not {}",
            version.version_number,
            version.game_versions.join(", "),
            game_version
        )));
    }
    if !version.loaders.is_empty() && !version.loaders.contains(&loader_kind) {
        return Err(LauncherError::validation(format!(
            "version {} of this mod is for {}, not {}",
            version.version_number,
            version
                .loaders
                .iter()
                .map(|l| l.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            loader_kind.as_str()
        )));
    }
    Ok(())
}

impl super::InstanceManager {
    // ------------------------------------------------------------
    // Resource packs
    // ------------------------------------------------------------

    pub fn list_resource_packs(&self, id: Uuid) -> Result<Vec<mod_manager::ResourcePackInfo>> {
        let mc_dir = self.minecraft_dir(id)?;
        Ok(mod_manager::list_resource_packs(&mc_dir)?)
    }

    pub async fn set_resource_pack_enabled(
        &self,
        id: Uuid,
        file_name: &str,
        enabled: bool,
    ) -> Result<mod_manager::ResourcePackInfo> {
        self.require_not_running(id).await?;
        let mc_dir = self.minecraft_dir(id)?;
        Ok(mod_manager::set_resource_pack_enabled(
            &mc_dir, file_name, enabled,
        )?)
    }

    pub async fn remove_resource_pack(&self, id: Uuid, file_name: &str) -> Result<()> {
        self.require_not_running(id).await?;
        let mc_dir = self.minecraft_dir(id)?;
        Ok(mod_manager::remove_resource_pack(&mc_dir, file_name)?)
    }

    pub async fn add_resource_pack(
        &self,
        id: Uuid,
        source: &Path,
    ) -> Result<mod_manager::ResourcePackInfo> {
        self.require_not_running(id).await?;
        let mc_dir = self.minecraft_dir(id)?;
        Ok(mod_manager::add_resource_pack(&mc_dir, source)?)
    }

    // ------------------------------------------------------------
    // Shaders
    // ------------------------------------------------------------

    pub fn list_shaders(&self, id: Uuid) -> Result<Vec<mod_manager::ShaderInfo>> {
        let mc_dir = self.minecraft_dir(id)?;
        Ok(mod_manager::list_shaders(&mc_dir)?)
    }

    pub async fn set_shader_enabled(
        &self,
        id: Uuid,
        file_name: &str,
        enabled: bool,
    ) -> Result<mod_manager::ShaderInfo> {
        self.require_not_running(id).await?;
        let mc_dir = self.minecraft_dir(id)?;
        Ok(mod_manager::set_shader_enabled(
            &mc_dir, file_name, enabled,
        )?)
    }

    pub async fn remove_shader(&self, id: Uuid, file_name: &str) -> Result<()> {
        self.require_not_running(id).await?;
        let mc_dir = self.minecraft_dir(id)?;
        Ok(mod_manager::remove_shader(&mc_dir, file_name)?)
    }

    pub async fn add_shader(&self, id: Uuid, source: &Path) -> Result<mod_manager::ShaderInfo> {
        self.require_not_running(id).await?;
        let mc_dir = self.minecraft_dir(id)?;
        Ok(mod_manager::add_shader(&mc_dir, source)?)
    }

    // ------------------------------------------------------------
    // Worlds
    // ------------------------------------------------------------

    pub fn list_worlds(&self, id: Uuid) -> Result<Vec<mod_manager::WorldInfo>> {
        let mc_dir = self.minecraft_dir(id)?;
        Ok(mod_manager::list_worlds(&mc_dir)?)
    }

    pub async fn remove_world(&self, id: Uuid, file_name: &str) -> Result<()> {
        self.require_not_running(id).await?;
        let mc_dir = self.minecraft_dir(id)?;
        Ok(mod_manager::remove_world(&mc_dir, file_name)?)
    }

    pub async fn add_world(&self, id: Uuid, source: &Path) -> Result<mod_manager::WorldInfo> {
        self.require_not_running(id).await?;
        let mc_dir = self.minecraft_dir(id)?;
        Ok(mod_manager::add_world(&mc_dir, source)?)
    }

    // ------------------------------------------------------------
    // Duplication
    // ------------------------------------------------------------

    /// Duplicate an instance: a full copy of its directory under
    /// a new name (`<nome> (cópia)`, with a number when needed),
    /// a new UUID, and a new SQLite row. The copy keeps the
    /// install state — its game files were copied too. Blocked
    /// while the game is running for the source instance.
    pub async fn duplicate_instance(&self, id: Uuid) -> Result<Instance> {
        self.require_not_running(id).await?;
        let _guard = self.write_lock.lock().await;
        let source = self.get_instance(id)?;
        let source_dir = PathBuf::from(&source.game_directory);
        if !source_dir.exists() {
            return Err(LauncherError::InstanceNotFound(id.to_string()));
        }
        let (name, dir) = self.free_duplicate_name(&source.name);
        validate_instance_name(&name)?;
        let mut copy = source.clone();
        copy.id = Uuid::new_v4();
        copy.name = name;
        copy.game_directory = dir.to_string_lossy().to_string();
        copy.touch();
        mod_manager::copy_dir_recursive(&source_dir, &dir).map_err(LauncherError::from)?;
        let config_path = dir.join("instance.json");
        let text = serde_json::to_string_pretty(&copy)
            .map_err(|e| LauncherError::Storage(e.to_string()))?;
        if let Err(err) = launcher_core::atomic_write(&config_path, text.as_bytes()) {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(err);
        }
        let conn = self.connect()?;
        if let Err(err) = instance_store::insert(&conn, &copy) {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(err);
        }
        tracing::info!(instance_id = %copy.id, source_id = %id, "instance duplicated");
        let (event, payload) = launcher_core::EventPayload::instance_changed(
            copy.id,
            launcher_core::InstanceChange::Created,
        );
        self.sink.emit(event, payload);
        Ok(copy)
    }

    /// A free name/directory for a duplicate of `name`: first
    /// `<name> (cópia)`, then `<name> (cópia 2)`, … — the
    /// directory must not exist.
    fn free_duplicate_name(&self, name: &str) -> (String, PathBuf) {
        let mut candidate = format!("{name} (cópia)");
        let mut n = 2;
        loop {
            let dir = self.directory_for(&candidate);
            if !dir.exists() {
                return (candidate, dir);
            }
            candidate = format!("{name} (cópia {n})");
            n += 1;
        }
    }

    // ------------------------------------------------------------
    // Backup / restore
    // ------------------------------------------------------------

    /// Export an instance to a backup ZIP. Without an explicit
    /// output path, the file goes to
    /// `<data-root>/backups/<slug>-<timestamp>.zip`. Game files
    /// are not included (see `mod-manager`); a restored instance
    /// needs "Instalar Vanilla" again.
    pub async fn backup_instance(
        &self,
        id: Uuid,
        selection: mod_manager::BackupSelection,
        output_path: Option<PathBuf>,
    ) -> Result<PathBuf> {
        let instance = self.get_instance(id)?;
        let instance_dir = PathBuf::from(&instance.game_directory);
        let output = match output_path {
            Some(path) => path,
            None => {
                let backups = self.config.effective_data_root().join("backups");
                std::fs::create_dir_all(&backups)?;
                let stamp = Utc::now().format("%Y%m%d-%H%M%S");
                backups.join(format!("{}-{stamp}.zip", slugify(&instance.name)))
            }
        };
        if let Some(parent) = output.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // Write to a temp file first, then rename — a failed
        // export never leaves a half-written `.zip` behind.
        let tmp = output.with_extension("zip.aether-tmp");
        mod_manager::export_backup(&instance, &instance_dir, &selection, &tmp)
            .map_err(LauncherError::from)?;
        std::fs::rename(&tmp, &output)?;
        tracing::info!(instance_id = %id, path = %output.display(), "instance backed up");
        Ok(output)
    }

    /// Restore a backup ZIP into a new instance. The backup is
    /// inspected before anything is created (a bad archive leaves
    /// no instance behind); the new instance starts as
    /// `NotInstalled` because game files are not in the backup.
    /// `name` overrides the backup's instance name.
    pub async fn restore_instance(
        &self,
        zip_path: &Path,
        name: Option<String>,
    ) -> Result<Instance> {
        let bytes = std::fs::read(zip_path).map_err(|_| {
            LauncherError::validation(format!(
                "backup file '{}' does not exist",
                zip_path.display()
            ))
        })?;
        let inspected = mod_manager::inspect_backup(&bytes).map_err(LauncherError::from)?;
        let wanted_name = name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&inspected.instance.name)
            .to_string();
        validate_instance_name(&wanted_name)?;

        let _guard = self.write_lock.lock().await;
        let (free_name, dir) = self.free_instance_name(&wanted_name);
        let mut instance = Instance::new(
            free_name,
            inspected.instance.game_version.clone(),
            inspected.instance.loader.clone(),
            dir.to_string_lossy().to_string(),
        );
        instance.install_status = InstallStatus::NotInstalled;
        instance.loader_install_status = InstallStatus::NotInstalled;
        instance.modpack = inspected.instance.modpack.clone();
        // S-2: the backup's `instance.json` is untrusted data — a
        // crafted backup could carry `-javaagent` and friends, or
        // point `java_executable` at an arbitrary binary. Sanitize
        // the launch arguments (dropping the dangerous ones) and
        // keep the configured Java only when it is one of the
        // installations detected on this machine right now.
        // Legitimate settings survive; the restored instance is
        // marked untrusted so launch sanitizes again as defence
        // in depth.
        let mut restored = inspected.instance.clone();
        let dropped = restored.sanitize_untrusted_launch_settings();
        if !dropped.is_empty() {
            tracing::warn!(
                instance = %instance.name,
                dropped = ?dropped,
                "dropped dangerous launch arguments from restored backup"
            );
        }
        instance.jvm_arguments = restored.jvm_arguments;
        instance.game_arguments = restored.game_arguments;
        instance.custom_args_trusted = false;
        if let Some(configured) = restored.java_executable.as_deref() {
            let detected = java_manager::detect_java_installations();
            if detected
                .iter()
                .any(|j| same_executable(&j.executable, configured))
            {
                instance.java_executable = Some(configured.to_string());
            } else {
                tracing::warn!(
                    java = %configured,
                    "dropping java_executable from restored backup: not a detected Java installation"
                );
            }
        }
        std::fs::create_dir_all(dir.join("minecraft"))?;
        let extracted = mod_manager::extract_backup(&bytes, &dir).map_err(LauncherError::from)?;
        let config_path = dir.join("instance.json");
        let text = serde_json::to_string_pretty(&instance)
            .map_err(|e| LauncherError::Storage(e.to_string()))?;
        if let Err(err) = launcher_core::atomic_write(&config_path, text.as_bytes()) {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(err);
        }
        let conn = self.connect()?;
        if let Err(err) = instance_store::insert(&conn, &instance) {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(err);
        }
        tracing::info!(
            instance_id = %instance.id,
            extracted_files = extracted.len(),
            "instance restored from backup"
        );
        let (event, payload) = launcher_core::EventPayload::instance_changed(
            instance.id,
            launcher_core::InstanceChange::Created,
        );
        self.sink.emit(event, payload);
        Ok(instance)
    }

    /// A free name/directory for a new instance called `name`:
    /// the name itself, then `<name> (2)`, `<name> (3)`, …
    fn free_instance_name(&self, name: &str) -> (String, PathBuf) {
        let mut candidate = name.to_string();
        let mut n = 2;
        loop {
            let dir = self.directory_for(&candidate);
            if !dir.exists() {
                return (candidate, dir);
            }
            candidate = format!("{name} ({n})");
            n += 1;
        }
    }

    // ------------------------------------------------------------
    // Diagnostics
    // ------------------------------------------------------------

    /// Collect a redacted diagnostics report and write it to
    /// `<data-root>/diagnostics/aether-diagnostics-<timestamp>.json`.
    /// The report has no tokens, secrets or home-directory paths
    /// (see `mod-manager::diagnostics`).
    pub async fn export_diagnostics(&self) -> Result<PathBuf> {
        let instances = self.list_instances()?;
        let instance_summaries: Vec<InstanceSummary> = instances
            .iter()
            .map(|i| InstanceSummary {
                name: i.name.clone(),
                game_version: i.game_version.clone(),
                loader_label: i.loader_label(),
                install_status: i.install_status.as_str().to_string(),
                loader_install_status: i.loader_install_status.as_str().to_string(),
                install_error: i.install_error.clone(),
                created_at: i.created_at.to_rfc3339(),
            })
            .collect();
        let jobs = self.jobs.list().await;
        let mut recent: Vec<JobSummary> = jobs
            .iter()
            .rev()
            .take(20)
            .map(|j| JobSummary {
                job_type: j.kind.as_str().to_string(),
                state: format!("{:?}", j.state).to_lowercase(),
                label: j.label.clone(),
                error_code: j.error.as_ref().map(|e| e.code.clone()),
                error_message: j.error.as_ref().map(|e| e.message.clone()),
                created_at: j.created_at.to_rfc3339(),
                updated_at: j.updated_at.to_rfc3339(),
            })
            .collect();
        recent.reverse();
        // Java detection runs subprocesses; keep it off the async
        // runtime.
        let javas = tokio::task::spawn_blocking(java_manager::detect_java_installations)
            .await
            .map_err(|e| LauncherError::Operation(format!("Java detection failed: {e}")))?;
        let java_summaries: Vec<JavaSummary> = javas
            .iter()
            .map(|j| JavaSummary {
                executable: j.executable.to_string_lossy().to_string(),
                version_major: j.version_major,
                version: j.version.clone(),
                vendor: j.vendor.label(),
                arch: j.arch.mojang_name().to_string(),
            })
            .collect();
        // The raw config file, as JSON — `build_diagnostics`
        // redacts secret keys and home paths before writing.
        let config_path =
            launcher_config::AppConfig::default_path(&self.config.effective_data_root());
        let config_summary = std::fs::read_to_string(&config_path)
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            .unwrap_or(serde_json::Value::Null);
        let input = DiagnosticsInput {
            launcher_version: env!("CARGO_PKG_VERSION").to_string(),
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            generated_at: Utc::now().to_rfc3339(),
            java_installations: java_summaries,
            instances: instance_summaries,
            recent_jobs: recent,
            config_summary,
        };
        let home = dirs::home_dir();
        let text =
            mod_manager::build_diagnostics(&input, home.as_deref()).map_err(LauncherError::from)?;
        let dir = self.config.effective_data_root().join("diagnostics");
        std::fs::create_dir_all(&dir)?;
        let stamp = Utc::now().format("%Y%m%d-%H%M%S");
        let path = dir.join(format!("aether-diagnostics-{stamp}.json"));
        std::fs::write(&path, text)?;
        tracing::info!(path = %path.display(), "diagnostics exported");
        Ok(path)
    }
}

/// Whether `candidate` (a path string from untrusted data) names
/// the same executable as a detected Java installation. Compares
/// the literal strings first, then canonicalized paths, so
/// symlinked installs (`/usr/bin/java` vs the real path) still
/// match while an unrelated binary never does.
fn same_executable(detected: &Path, candidate: &str) -> bool {
    if detected.to_string_lossy() == candidate {
        return true;
    }
    let canonical_detected =
        std::fs::canonicalize(detected).unwrap_or_else(|_| detected.to_path_buf());
    let canonical_candidate =
        std::fs::canonicalize(candidate).unwrap_or_else(|_| PathBuf::from(candidate));
    canonical_detected == canonical_candidate
}
