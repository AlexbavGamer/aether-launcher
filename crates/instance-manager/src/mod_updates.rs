//! Mod updater: check installed mods for newer compatible
//! versions and update them, one by one or all at once.
//!
//! How an installed mod's origin is found: installed mods
//! carry NO provider or project id — only the file on disk
//! (`ModInfo`: name, version from the JAR metadata, loader
//! flavour). The check therefore hashes each installed JAR
//! (SHA-1) and asks Modrinth which version that hash belongs
//! to (`POST /v2/version_files`, one request for all hashes).
//! A hash Modrinth does not know means "unknown origin": the
//! mod is reported as such and never offered a guessed update
//! (it may come from CurseForge, from a direct download, or
//! from a local file — CurseForge has no equivalent hash
//! lookup in this codebase, so its mods are found only when
//! the same file is also published on Modrinth).
//!
//! An update is the newest version of the same project that
//! is compatible with the instance's Minecraft version and
//! loader (the provider lists versions newest-first). The
//! installed version is identified by the hash lookup, so the
//! comparison is by version id; when the installed version is
//! not in the compatible list, the publish dates decide (a
//! newer compatible version is an update, an older one is
//! not — the installed file may be a newer beta); when the
//! dates are missing or unparsable the result is honestly
//! "unknown" instead of a guessed downgrade.
//!
//! Updating reuses the `install_mod` path: the new version is
//! resolved fresh, compatibility is checked the same way,
//! the file is downloaded hash/size-validated
//! (`ModpackInstaller::download_file`, 512 MiB cap), and the
//! old file is only replaced after the new one is in place
//! (same file name: the old file is parked as `.bak` first
//! and restored on failure). A failed mod never aborts the
//! others in "update all": the job records the failure and
//! continues, and the final stage summarises the outcome.
//! Content changes are refused while the game runs, like
//! every other content mutation.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use launcher_core::{
    Job, JobError, JobProgress, JobState, JobType, LauncherError, LoaderType, Result,
};
use modpack_manager::{ModpackManager, ModpackVersion, ProviderKind};
use uuid::Uuid;

use crate::advanced::assert_mod_version_compatible;
use crate::job_manager::JobManager;
use crate::modpack::ModpackInstaller;

/// What the update check found for one installed mod.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModUpdateStatus {
    /// The installed file is the newest compatible version.
    UpToDate,
    /// A newer compatible version exists (see
    /// `ModUpdateInfo::latest_*`).
    UpdateAvailable,
    /// The origin could not be established, or the versions
    /// could not be ordered — no update is offered and no
    /// claim is made (see `ModUpdateInfo::reason`).
    Unknown,
}

impl ModUpdateStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::UpToDate => "up_to_date",
            Self::UpdateAvailable => "update_available",
            Self::Unknown => "unknown",
        }
    }
}

/// One installed mod and its update state.
#[derive(Debug, Clone)]
pub struct ModUpdateInfo {
    pub file_name: String,
    pub name: String,
    pub status: ModUpdateStatus,
    /// Provider that identified the mod (`None` when unknown).
    pub provider: Option<ProviderKind>,
    pub project_id: Option<String>,
    pub latest_version_id: Option<String>,
    pub latest_version_number: Option<String>,
    /// Human-readable reason when `status` is `Unknown`
    /// (e.g. "origem desconhecida").
    pub reason: Option<String>,
}

/// The outcome of ordering one installed version against the
/// compatible list (newest-first).
#[derive(Debug, Clone, PartialEq, Eq)]
enum UpdateDecision {
    UpToDate,
    UpdateTo(ModpackVersion),
    Unknown(String),
}

/// Decide whether `compatible` (newest-first) contains an
/// update for `installed`.
fn decide_update(installed: &ModpackVersion, compatible: &[ModpackVersion]) -> UpdateDecision {
    if compatible.is_empty() {
        return UpdateDecision::Unknown(
            "no compatible version found for this instance".to_string(),
        );
    }
    let latest = &compatible[0];
    if latest.version_id == installed.version_id {
        return UpdateDecision::UpToDate;
    }
    if compatible
        .iter()
        .any(|v| v.version_id == installed.version_id)
    {
        // The installed version is in the list behind the
        // newest one, so the newest one is newer by publish
        // order.
        return UpdateDecision::UpdateTo(latest.clone());
    }
    // The installed version is not in the compatible list
    // (deleted, or its metadata changed): fall back to the
    // publish dates. A newer compatible version is an update;
    // an older one is not — the installed file may be a newer
    // beta than anything compatible.
    match (
        parse_date(installed.date_published.as_deref()),
        parse_date(latest.date_published.as_deref()),
    ) {
        (Some(installed_date), Some(latest_date)) => {
            if latest_date > installed_date {
                UpdateDecision::UpdateTo(latest.clone())
            } else {
                UpdateDecision::UpToDate
            }
        }
        _ => UpdateDecision::Unknown(
            "could not order the installed version against the compatible ones".to_string(),
        ),
    }
}

/// Parse an RFC 3339 publish date (`2024-01-15T12:00:00Z`).
fn parse_date(value: Option<&str>) -> Option<chrono::DateTime<chrono::FixedOffset>> {
    let value = value?;
    chrono::DateTime::parse_from_rfc3339(value).ok()
}

/// Check every installed mod of an instance for updates.
/// A per-mod provider failure marks that mod `Unknown`
/// instead of failing the whole check.
pub(crate) async fn check_updates(
    modpack_manager: &ModpackManager,
    mc_dir: &Path,
    game_version: &str,
    loader: LoaderType,
) -> Result<Vec<ModUpdateInfo>> {
    let mods = mod_manager::list_mods(mc_dir)?;
    let mods_dir = mc_dir.join("mods");

    // Identify each file by SHA-1 (one Modrinth request for
    // all hashes). A file that cannot be read reports Unknown
    // on its own row.
    let mut unreadable: HashMap<String, String> = HashMap::new();
    let mut hashes: Vec<String> = Vec::new();
    let mut hash_of: HashMap<String, String> = HashMap::new();
    for m in &mods {
        let path = mods_dir.join(&m.file_name);
        match download_manager::sha1_file(&path).await {
            Ok(sha1) => {
                hash_of.insert(m.file_name.clone(), sha1.clone());
                hashes.push(sha1);
            }
            Err(err) => {
                unreadable.insert(
                    m.file_name.clone(),
                    format!("could not read the mod file: {err}"),
                );
            }
        }
    }
    let by_hash = match modpack_manager
        .versions_by_hash(ProviderKind::Modrinth, &hashes)
        .await
    {
        Ok(found) => found,
        Err(err) => {
            // The lookup itself failed (network, …): every mod
            // is Unknown with the reason, the check as a whole
            // still answers.
            return Ok(mods
                .iter()
                .map(|m| ModUpdateInfo {
                    file_name: m.file_name.clone(),
                    name: m.name.clone(),
                    status: ModUpdateStatus::Unknown,
                    provider: None,
                    project_id: None,
                    latest_version_id: None,
                    latest_version_number: None,
                    reason: Some(format!("could not reach Modrinth: {err}")),
                })
                .collect());
        }
    };

    // Fetch the compatible versions once per distinct project.
    let mut versions_of: HashMap<String, std::result::Result<Vec<ModpackVersion>, String>> =
        HashMap::new();
    for m in &mods {
        let Some(sha1) = hash_of.get(&m.file_name) else {
            continue;
        };
        let Some(installed) = by_hash.get(sha1) else {
            continue;
        };
        let project_id = installed.project_id.clone();
        if versions_of.contains_key(&project_id) {
            continue;
        }
        let versions = modpack_manager
            .get_versions(
                ProviderKind::Modrinth,
                &project_id,
                Some(game_version),
                Some(loader),
            )
            .await
            .map_err(|e| e.to_string());
        versions_of.insert(project_id, versions);
    }

    let mut out = Vec::with_capacity(mods.len());
    for m in &mods {
        if let Some(reason) = unreadable.get(&m.file_name) {
            out.push(ModUpdateInfo {
                file_name: m.file_name.clone(),
                name: m.name.clone(),
                status: ModUpdateStatus::Unknown,
                provider: None,
                project_id: None,
                latest_version_id: None,
                latest_version_number: None,
                reason: Some(reason.clone()),
            });
            continue;
        }
        let Some(sha1) = hash_of.get(&m.file_name) else {
            out.push(unknown_origin(m));
            continue;
        };
        let Some(installed) = by_hash.get(sha1) else {
            out.push(unknown_origin(m));
            continue;
        };
        let project_id = installed.project_id.clone();
        let versions = match versions_of.get(&project_id) {
            Some(Ok(versions)) => versions,
            Some(Err(err)) => {
                out.push(ModUpdateInfo {
                    file_name: m.file_name.clone(),
                    name: m.name.clone(),
                    status: ModUpdateStatus::Unknown,
                    provider: Some(ProviderKind::Modrinth),
                    project_id: Some(project_id),
                    latest_version_id: None,
                    latest_version_number: None,
                    reason: Some(format!("could not list versions: {err}")),
                });
                continue;
            }
            None => {
                out.push(unknown_origin(m));
                continue;
            }
        };
        match decide_update(installed, versions) {
            UpdateDecision::UpToDate => out.push(ModUpdateInfo {
                file_name: m.file_name.clone(),
                name: m.name.clone(),
                status: ModUpdateStatus::UpToDate,
                provider: Some(ProviderKind::Modrinth),
                project_id: Some(project_id),
                latest_version_id: None,
                latest_version_number: None,
                reason: None,
            }),
            UpdateDecision::UpdateTo(latest) => out.push(ModUpdateInfo {
                file_name: m.file_name.clone(),
                name: m.name.clone(),
                status: ModUpdateStatus::UpdateAvailable,
                provider: Some(ProviderKind::Modrinth),
                project_id: Some(project_id),
                latest_version_id: Some(latest.version_id),
                latest_version_number: Some(latest.version_number),
                reason: None,
            }),
            UpdateDecision::Unknown(reason) => out.push(ModUpdateInfo {
                file_name: m.file_name.clone(),
                name: m.name.clone(),
                status: ModUpdateStatus::Unknown,
                provider: Some(ProviderKind::Modrinth),
                project_id: Some(project_id),
                latest_version_id: None,
                latest_version_number: None,
                reason: Some(reason),
            }),
        }
    }
    Ok(out)
}

fn unknown_origin(m: &mod_manager::ModInfo) -> ModUpdateInfo {
    ModUpdateInfo {
        file_name: m.file_name.clone(),
        name: m.name.clone(),
        status: ModUpdateStatus::Unknown,
        provider: None,
        project_id: None,
        latest_version_id: None,
        latest_version_number: None,
        reason: Some("origem desconhecida — o arquivo não foi encontrado no Modrinth".to_string()),
    }
}

/// Update one installed mod to the given provider version.
/// Same resolution, compatibility check and validated
/// download as `install_mod`; only the file swap differs.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn update_one(
    modpack_manager: &ModpackManager,
    modpack_installer: &ModpackInstaller,
    mc_dir: &Path,
    game_version: &str,
    loader: LoaderType,
    file_name: &str,
    provider: ProviderKind,
    project_id: &str,
    version_id: &str,
) -> Result<mod_manager::ModInfo> {
    let versions = modpack_manager
        .get_versions(provider, project_id, Some(game_version), Some(loader))
        .await
        .map_err(|e| LauncherError::Operation(e.to_string()))?;
    let version = versions
        .iter()
        .find(|v| v.version_id == version_id)
        .ok_or_else(|| {
            LauncherError::Operation(format!(
                "version '{version_id}' of project '{project_id}' was not found on {}",
                provider.display_name()
            ))
        })?;
    assert_mod_version_compatible(version, game_version, loader)?;
    let file = version.files.first().ok_or_else(|| {
        LauncherError::validation(format!(
            "version {} of this mod has no file to download",
            version.version_number
        ))
    })?;
    let url = file.url.clone().ok_or_else(|| {
        LauncherError::validation(format!(
            "version {} of this mod cannot be downloaded — the author blocked distribution on {}",
            version.version_number,
            provider.display_name()
        ))
    })?;
    // D-1: the file name comes from the provider API and is
    // untrusted; validate it before it becomes a path.
    let new_name = modpack_manager::validate_provider_file_name(&file.path).ok_or_else(|| {
        LauncherError::validation(format!(
            "version {} of this mod has an unsafe file name",
            version.version_number
        ))
    })?;
    let downloaded = modpack_installer
        .download_file(&url, file.sha1.clone(), file.size, &new_name)
        .await
        .map_err(|e| match e {
            crate::modpack::ModpackInstallError::Launcher(inner) => inner,
            other => LauncherError::Operation(other.to_string()),
        })?;
    let replaced = replace_mod_file(mc_dir, file_name, &downloaded);
    let _ = std::fs::remove_file(&downloaded);
    let _ = std::fs::remove_dir(downloaded.parent().unwrap_or(Path::new("")));
    replaced
}

/// Swap an installed mod file for a validated replacement.
/// The old file is only removed after the new one is in
/// place; when both would share a name, the old file is
/// parked as `.bak` first and restored if the install fails.
/// The enabled state of the old mod is preserved.
fn replace_mod_file(
    mc_dir: &Path,
    old_file_name: &str,
    downloaded: &Path,
) -> Result<mod_manager::ModInfo> {
    let safe_old = mod_manager::validate_mod_file_name(old_file_name)?;
    let mods_dir = mc_dir.join("mods");
    let old_path = mods_dir.join(&safe_old);
    if !old_path.is_file() {
        return Err(LauncherError::validation(format!(
            "mod '{old_file_name}' is not installed in this instance"
        )));
    }
    let was_enabled = safe_old.ends_with(".jar");
    let new_name = downloaded
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .ok_or_else(|| LauncherError::validation("the downloaded mod has no file name"))?;
    if !new_name.to_ascii_lowercase().ends_with(".jar") {
        return Err(LauncherError::validation(format!(
            "only .jar files can be installed as mods (got '{new_name}')"
        )));
    }
    // The enabled name the new file would have on disk.
    let old_enabled_name = safe_old
        .strip_suffix(".jar.disabled")
        .map(|s| format!("{s}.jar"))
        .unwrap_or_else(|| safe_old.clone());
    let installed = if new_name == old_enabled_name {
        // Same target name: park the old file first so a
        // failed install can restore it.
        let bak = mods_dir.join(format!("{new_name}.bak"));
        let _ = std::fs::remove_file(&bak);
        std::fs::rename(&old_path, &bak).map_err(LauncherError::from)?;
        match mod_manager::add_mod(mc_dir, downloaded) {
            Ok(info) => {
                let _ = std::fs::remove_file(&bak);
                info
            }
            Err(err) => {
                let _ = std::fs::rename(&bak, &old_path);
                return Err(LauncherError::Operation(err.to_string()));
            }
        }
    } else {
        // Different name: install the new file first, then
        // remove the old one — a failure here leaves both
        // files and reports honestly instead of losing a mod.
        let info = mod_manager::add_mod(mc_dir, downloaded)
            .map_err(|e| LauncherError::Operation(e.to_string()))?;
        if let Err(err) = mod_manager::remove_mod(mc_dir, &safe_old) {
            return Err(LauncherError::Operation(format!(
                "the new version was installed but the old file could not be removed: {err}"
            )));
        }
        info
    };
    if !was_enabled {
        return mod_manager::set_mod_enabled(mc_dir, &installed.file_name, false)
            .map_err(|e| LauncherError::Operation(e.to_string()));
    }
    Ok(installed)
}

/// Background worker for "update all": owns clones of
/// everything the task needs, because the Tauri command only
/// holds a borrowed `&InstanceManager`, which cannot cross a
/// `tokio::spawn`.
pub(crate) struct ModUpdateRunner {
    jobs: JobManager,
    modpack_manager: Arc<ModpackManager>,
    modpack_installer: Arc<ModpackInstaller>,
    mc_dir: PathBuf,
    game_version: String,
    loader: LoaderType,
}

impl ModUpdateRunner {
    pub(crate) fn new(
        jobs: JobManager,
        modpack_manager: Arc<ModpackManager>,
        modpack_installer: Arc<ModpackInstaller>,
        mc_dir: PathBuf,
        game_version: String,
        loader: LoaderType,
    ) -> Self {
        Self {
            jobs,
            modpack_manager,
            modpack_installer,
            mc_dir,
            game_version,
            loader,
        }
    }

    /// Update the requested mods (re-checked fresh inside the
    /// job, so the list the user saw cannot go stale): one
    /// failure never aborts the others; the final stage
    /// summarises updated / failed, and a job-level failure
    /// only happens when the check itself fails.
    pub(crate) async fn run(self, job_id: Uuid, file_names: Vec<String>) {
        let updates = match check_updates(
            &self.modpack_manager,
            &self.mc_dir,
            &self.game_version,
            self.loader,
        )
        .await
        {
            Ok(updates) => updates,
            Err(err) => {
                let _ = self
                    .jobs
                    .fail(
                        job_id,
                        JobError {
                            code: "update_check_failed".to_string(),
                            message: err.to_string(),
                        },
                    )
                    .await;
                return;
            }
        };
        let targets: Vec<&ModUpdateInfo> = updates
            .iter()
            .filter(|u| {
                file_names.iter().any(|f| f == &u.file_name)
                    && u.status == ModUpdateStatus::UpdateAvailable
            })
            .collect();
        let total = targets.len() as u64;
        let mut updated = 0u64;
        let mut failed: Vec<(String, String)> = Vec::new();
        for (i, target) in targets.iter().enumerate() {
            if self.is_cancelled(job_id).await {
                let _ = self.jobs.mark_cancelled(job_id).await;
                return;
            }
            let _ = self
                .jobs
                .set_stage(
                    job_id,
                    format!("Atualizando {} ({}/{})", target.name, i + 1, total),
                )
                .await;
            let _ = self
                .jobs
                .update_progress(
                    job_id,
                    JobProgress {
                        current: i as u64,
                        total: Some(total),
                        unit: Some("mods".to_string()),
                        stage: Some(target.name.clone()),
                    },
                )
                .await;
            let result = update_one(
                &self.modpack_manager,
                &self.modpack_installer,
                &self.mc_dir,
                &self.game_version,
                self.loader,
                &target.file_name,
                target.provider.unwrap_or(ProviderKind::Modrinth),
                target.project_id.as_deref().unwrap_or_default(),
                target.latest_version_id.as_deref().unwrap_or_default(),
            )
            .await;
            match result {
                Ok(_) => updated += 1,
                Err(err) => failed.push((target.name.clone(), err.to_string())),
            }
            let _ = self
                .jobs
                .update_progress(
                    job_id,
                    JobProgress {
                        current: (i + 1) as u64,
                        total: Some(total),
                        unit: Some("mods".to_string()),
                        stage: Some(target.name.clone()),
                    },
                )
                .await;
        }
        let mut summary = format!("{updated} mod(s) atualizado(s) de {total}");
        if !failed.is_empty() {
            summary.push_str(&format!(
                "; {} falharam: {}",
                failed.len(),
                failed
                    .iter()
                    .map(|(name, err)| format!("{name} ({err})"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        let _ = self.jobs.set_stage(job_id, summary).await;
        let _ = self.jobs.complete(job_id).await;
    }

    async fn is_cancelled(&self, job_id: Uuid) -> bool {
        match self.jobs.get(job_id).await {
            Ok(job) => job.state == JobState::Cancelled || job.state == JobState::Cancelling,
            Err(_) => false,
        }
    }
}

impl super::InstanceManager {
    /// Check the installed mods of an instance for updates.
    /// A Vanilla instance (no loader) cannot run mods, so
    /// there is nothing to check.
    pub async fn check_mod_updates(&self, id: Uuid) -> Result<Vec<ModUpdateInfo>> {
        let instance = self.get_instance(id)?;
        let loader = instance.loader.as_ref().ok_or_else(|| {
            LauncherError::validation(
                "this instance has no loader — install Fabric, Quilt, Forge or NeoForge \
                 before checking mod updates",
            )
        })?;
        let mc_dir = self.minecraft_dir(id)?;
        check_updates(
            &self.modpack_manager,
            &mc_dir,
            &instance.game_version,
            loader.kind,
        )
        .await
    }

    /// Update one installed mod to a specific provider
    /// version (see `update_one`). Refused while the game is
    /// running.
    pub async fn update_mod(
        &self,
        id: Uuid,
        file_name: &str,
        provider: ProviderKind,
        project_id: &str,
        version_id: &str,
    ) -> Result<mod_manager::ModInfo> {
        let instance = self.get_instance(id)?;
        let loader = instance.loader.as_ref().ok_or_else(|| {
            LauncherError::validation(
                "this instance has no loader — install Fabric, Quilt, Forge or NeoForge \
                 before updating mods",
            )
        })?;
        self.require_not_running(id).await?;
        let mc_dir = self.minecraft_dir(id)?;
        update_one(
            &self.modpack_manager,
            &self.modpack_installer,
            &mc_dir,
            &instance.game_version,
            loader.kind,
            file_name,
            provider,
            project_id,
            version_id,
        )
        .await
    }

    /// Start an "update all" job for the given installed mods
    /// (by file name, as listed by `check_mod_updates`).
    /// Returns the job immediately; the updates run in the
    /// background and report through the job events. Only one
    /// update per instance runs at a time.
    pub async fn update_all_mods(&self, id: Uuid, file_names: Vec<String>) -> Result<Job> {
        let instance = self.get_instance(id)?;
        let loader = instance.loader.as_ref().ok_or_else(|| {
            LauncherError::validation(
                "this instance has no loader — install Fabric, Quilt, Forge or NeoForge \
                 before updating mods",
            )
        })?;
        self.require_not_running(id).await?;
        let already_running = self.jobs.list().await.iter().any(|j| {
            j.kind == JobType::UpdateMods && j.instance_id == Some(id) && !j.state.is_terminal()
        });
        if already_running {
            return Err(LauncherError::validation(
                "a mod update is already running for this instance",
            ));
        }
        let job = self
            .jobs
            .create(
                JobType::UpdateMods,
                Some(id),
                Some(format!("Atualizar mods de {}", instance.name)),
            )
            .await?;
        let runner = ModUpdateRunner::new(
            self.jobs.clone(),
            Arc::clone(&self.modpack_manager),
            Arc::clone(&self.modpack_installer),
            self.minecraft_dir(id)?,
            instance.game_version.clone(),
            loader.kind,
        );
        let job_id = job.id;
        tokio::spawn(async move {
            runner.run(job_id, file_names).await;
        });
        Ok(job)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(id: &str, number: &str, date: Option<&str>) -> ModpackVersion {
        ModpackVersion {
            provider: ProviderKind::Modrinth,
            project_id: "test-mod".to_string(),
            version_id: id.to_string(),
            version_number: number.to_string(),
            name: None,
            game_versions: vec!["1.21.1".to_string()],
            loaders: vec![LoaderType::Fabric],
            files: vec![],
            date_published: date.map(|d| d.to_string()),
        }
    }

    #[test]
    fn decide_update_same_version_is_up_to_date() {
        let installed = version("v1", "1.0.0", Some("2024-01-01T00:00:00Z"));
        let compatible = vec![version("v1", "1.0.0", Some("2024-01-01T00:00:00Z"))];
        assert_eq!(
            decide_update(&installed, &compatible),
            UpdateDecision::UpToDate
        );
    }

    #[test]
    fn decide_update_newer_first_is_an_update() {
        let installed = version("v1", "1.0.0", Some("2024-01-01T00:00:00Z"));
        let compatible = vec![
            version("v2", "1.1.0", Some("2024-02-01T00:00:00Z")),
            version("v1", "1.0.0", Some("2024-01-01T00:00:00Z")),
        ];
        assert_eq!(
            decide_update(&installed, &compatible),
            UpdateDecision::UpdateTo(compatible[0].clone())
        );
    }

    #[test]
    fn decide_update_empty_list_is_unknown() {
        let installed = version("v1", "1.0.0", Some("2024-01-01T00:00:00Z"));
        assert!(matches!(
            decide_update(&installed, &[]),
            UpdateDecision::Unknown(_)
        ));
    }

    #[test]
    fn decide_update_installed_not_listed_uses_dates() {
        // Installed version is gone from the compatible list
        // (deleted by the author): a newer compatible version
        // is an update, an older one is not.
        let installed = version("v0", "0.9.0", Some("2024-01-15T00:00:00Z"));
        let newer = vec![version("v2", "1.1.0", Some("2024-02-01T00:00:00Z"))];
        assert_eq!(
            decide_update(&installed, &newer),
            UpdateDecision::UpdateTo(newer[0].clone())
        );
        let older = vec![version("v1", "1.0.0", Some("2024-01-01T00:00:00Z"))];
        assert_eq!(decide_update(&installed, &older), UpdateDecision::UpToDate);
    }

    #[test]
    fn decide_update_installed_not_listed_without_dates_is_unknown() {
        let installed = version("v0", "0.9.0", None);
        let compatible = vec![version("v2", "1.1.0", None)];
        assert!(matches!(
            decide_update(&installed, &compatible),
            UpdateDecision::Unknown(_)
        ));
    }

    /// A valid empty ZIP (end-of-central-directory only) — a
    /// mod file with no metadata (name falls back to the file
    /// stem).
    const EMPTY_ZIP: &[u8] =
        b"PK\x05\x06\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00";

    /// A valid ZIP holding a `fabric.mod.json` (stored entry):
    /// id `new-mod`, version `2.0.0`, name `New Mod`.
    const FABRIC_JAR: &[u8] = &[
        80, 75, 3, 4, 20, 0, 0, 0, 0, 0, 249, 24, 134, 93, 16, 177, 8, 68, 69, 0, 0, 0, 69, 0, 0,
        0, 15, 0, 0, 0, 102, 97, 98, 114, 105, 99, 46, 109, 111, 100, 46, 106, 115, 111, 110, 123,
        34, 115, 99, 104, 101, 109, 97, 86, 101, 114, 115, 105, 111, 110, 34, 58, 49, 44, 34, 105,
        100, 34, 58, 34, 110, 101, 119, 45, 109, 111, 100, 34, 44, 34, 118, 101, 114, 115, 105,
        111, 110, 34, 58, 34, 50, 46, 48, 46, 48, 34, 44, 34, 110, 97, 109, 101, 34, 58, 34, 78,
        101, 119, 32, 77, 111, 100, 34, 125, 80, 75, 1, 2, 20, 3, 20, 0, 0, 0, 0, 0, 249, 24, 134,
        93, 16, 177, 8, 68, 69, 0, 0, 0, 69, 0, 0, 0, 15, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 128, 1,
        0, 0, 0, 0, 102, 97, 98, 114, 105, 99, 46, 109, 111, 100, 46, 106, 115, 111, 110, 80, 75,
        5, 6, 0, 0, 0, 0, 1, 0, 1, 0, 61, 0, 0, 0, 114, 0, 0, 0, 0, 0,
    ];

    #[test]
    fn replace_mod_file_preserves_disabled_state() {
        let dir = std::env::temp_dir().join("stratus-mod-update-test-replace");
        let _ = std::fs::remove_dir_all(&dir);
        let mc_dir = dir.join("mc");
        let mods_dir = mc_dir.join("mods");
        std::fs::create_dir_all(&mods_dir).unwrap();
        // Old mod, disabled.
        let old_path = mods_dir.join("old-mod-1.0.0.jar.disabled");
        std::fs::write(&old_path, EMPTY_ZIP).unwrap();
        // New file (a valid JAR with metadata).
        let downloaded = dir.join("new-mod-2.0.0.jar");
        std::fs::write(&downloaded, FABRIC_JAR).unwrap();
        let installed = replace_mod_file(&mc_dir, "old-mod-1.0.0.jar.disabled", &downloaded)
            .expect("replace should succeed");
        assert_eq!(installed.file_name, "new-mod-2.0.0.jar.disabled");
        assert!(!installed.enabled);
        assert!(mods_dir.join("new-mod-2.0.0.jar.disabled").is_file());
        assert!(!old_path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn replace_mod_file_same_name_restores_on_failure() {
        let dir = std::env::temp_dir().join("stratus-mod-update-test-samename");
        let _ = std::fs::remove_dir_all(&dir);
        let mc_dir = dir.join("mc");
        let mods_dir = mc_dir.join("mods");
        std::fs::create_dir_all(&mods_dir).unwrap();
        let old_path = mods_dir.join("same-mod-1.0.0.jar");
        std::fs::write(&old_path, EMPTY_ZIP).unwrap();
        // Not a ZIP at all: add_mod must refuse it, and the
        // old file must come back.
        let downloaded = dir.join("same-mod-1.0.0.jar");
        std::fs::write(&downloaded, b"not a jar").unwrap();
        let err = replace_mod_file(&mc_dir, "same-mod-1.0.0.jar", &downloaded)
            .expect_err("replace should fail on an invalid jar");
        assert!(old_path.is_file(), "old file restored after failure: {err}");
        assert!(!mods_dir.join("same-mod-1.0.0.jar.bak").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
