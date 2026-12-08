//! Versioned IPC data-transfer objects.
//!
//! The frontend only ever sees these shapes. `api_version` is 1
//! for Phase 1; if a field changes, the version bumps and the old
//! shape keeps being served alongside it instead of silently
//! changing under the frontend.

use instance_manager::{CreateInstanceInput, MemoryMeasurement, MemorySuggestion};
use launcher_core::{Instance, Job, LauncherError, Loader, LoaderType, Resolution, Result};
use modpack_manager::{
    ImportedModpack, ModpackSummary, ModpackVersion, ProviderKind, ProviderStatus, SearchFilters,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const API_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstanceDto {
    pub api_version: u32,
    pub id: String,
    pub name: String,
    pub game_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loader_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loader_version: Option<String>,
    pub loader_label: String,
    pub game_directory: String,
    /// Name of the modpack this instance was imported from, if
    /// any — lets the UI offer sharing only for modpack
    /// instances.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modpack_name: Option<String>,
    /// Where the instance's modpack came from (`modrinth`,
    /// `curseforge`, `zip` or `share-code`), if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modpack_provider: Option<String>,
    /// Profile artwork of the instance's modpack
    /// (`profileImage/`), as a `data:` URL, when the instance
    /// has one. The Library shows it on the card instead of the
    /// loader icon; without it the loader icon is shown as
    /// before. Resolved from disk when the DTO is built (see
    /// `from_instance`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile_image_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub java_executable: Option<String>,
    pub memory_min_mb: u32,
    pub memory_max_mb: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution: Option<Resolution>,
    pub jvm_arguments: Vec<String>,
    pub game_arguments: Vec<String>,
    /// `not_installed` / `installing` / `installed` / `failed`.
    pub install_status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub install_error: Option<String>,
    /// Loader install state (`not_installed` / `installing` /
    /// `installed` / `failed`). Only meaningful when a loader is
    /// selected (`loader_type` is set); Vanilla instances always
    /// report `not_installed` here.
    pub loader_install_status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loader_install_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installed_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub schema_version: u32,
}

impl InstanceDto {
    pub fn from_instance(instance: &Instance) -> Self {
        Self {
            api_version: API_VERSION,
            id: instance.id.to_string(),
            name: instance.name.clone(),
            game_version: instance.game_version.clone(),
            loader_type: instance
                .loader
                .as_ref()
                .map(|l| l.kind.as_str().to_string()),
            loader_version: instance.loader.as_ref().map(|l| l.version.clone()),
            loader_label: instance.loader_label(),
            game_directory: instance.game_directory.clone(),
            modpack_name: instance.modpack.as_ref().map(|m| m.name.clone()),
            modpack_provider: instance.modpack.as_ref().map(|m| m.provider.clone()),
            // Small local read (a directory listing, plus the
            // image bytes only when one exists): the DTO always
            // reflects the artwork on disk, so every command
            // that returns an instance carries it.
            profile_image_url: instance_manager::profile_image_data_url(instance),
            java_executable: instance.java_executable.clone(),
            memory_min_mb: instance.memory_min_mb,
            memory_max_mb: instance.memory_max_mb,
            resolution: instance.resolution,
            jvm_arguments: instance.jvm_arguments.clone(),
            game_arguments: instance.game_arguments.clone(),
            install_status: instance.install_status.as_str().to_string(),
            install_error: instance.install_error.clone(),
            loader_install_status: instance.loader_install_status.as_str().to_string(),
            loader_install_error: instance.loader_install_error.clone(),
            installed_at: instance.installed_at.map(|dt| dt.to_rfc3339()),
            created_at: instance.created_at.to_rfc3339(),
            updated_at: instance.updated_at.to_rfc3339(),
            schema_version: instance.schema_version,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobDto {
    pub api_version: u32,
    pub id: String,
    pub job_type: String,
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress_percent: Option<f64>,
    /// Bytes/files done so far, in the unit named by
    /// `progress_unit` (only when the backend reports progress).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress_current: Option<u64>,
    /// Total in the same unit, when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress_total: Option<u64>,
    /// Unit of `progress_current`/`progress_total`
    /// (`"bytes"`, `"files"`, …), when the backend reports one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress_unit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

impl JobDto {
    pub fn from_job(job: &Job) -> Self {
        Self {
            api_version: API_VERSION,
            id: job.id.to_string(),
            job_type: job.kind.as_str().to_string(),
            // Explicit mapping (T-5): never `format!("{:?}")` —
            // a renamed `JobState` variant must fail to compile
            // here instead of silently changing the IPC string.
            state: match job.state {
                launcher_core::JobState::Queued => "queued",
                launcher_core::JobState::Running => "running",
                launcher_core::JobState::Cancelling => "cancelling",
                launcher_core::JobState::Completed => "completed",
                launcher_core::JobState::Failed => "failed",
                launcher_core::JobState::Cancelled => "cancelled",
            }
            .to_string(),
            instance_id: job.instance_id.map(|id| id.to_string()),
            label: job.label.clone(),
            progress_percent: job.progress.as_ref().and_then(|p| p.percent()),
            progress_current: job.progress.as_ref().map(|p| p.current),
            progress_total: job.progress.as_ref().and_then(|p| p.total),
            progress_unit: job.progress.as_ref().and_then(|p| p.unit.clone()),
            stage: job.progress.as_ref().and_then(|p| p.stage.clone()),
            error_code: job.error.as_ref().map(|e| e.code.clone()),
            error_message: job.error.as_ref().map(|e| e.message.clone()),
            created_at: job.created_at.to_rfc3339(),
            updated_at: job.updated_at.to_rfc3339(),
        }
    }
}

/// Input for `create_instance`.
///
/// NOTE (T-6, intentional): there is deliberately no
/// `jvm_arguments` / `game_arguments` field here. Those args are
/// stored on `Instance` and only ever run through the launcher
/// when `custom_args_trusted` is set — args loaded from disk
/// (e.g. a restored backup) are distrusted by default, because
/// an untrusted `instance.json` could inject `-javaagent` /
/// `-agentlib` (see S-2). Adding arg editing to instance
/// creation would need the UI to mark the origin as
/// user-typed/trusted at the same time; until that is built,
/// args are not editable at creation, and the backend defaults
/// them to empty.
#[derive(Debug, Clone, Deserialize)]
pub struct CreateInstanceRequest {
    pub name: String,
    pub game_version: String,
    #[serde(default)]
    pub loader_type: Option<String>,
    #[serde(default)]
    pub loader_version: Option<String>,
    #[serde(default)]
    pub memory_min_mb: Option<u32>,
    #[serde(default)]
    pub memory_max_mb: Option<u32>,
    #[serde(default)]
    pub resolution: Option<Resolution>,
    #[serde(default)]
    pub java_executable: Option<String>,
}

impl TryFrom<CreateInstanceRequest> for CreateInstanceInput {
    type Error = LauncherError;

    fn try_from(req: CreateInstanceRequest) -> Result<CreateInstanceInput> {
        let loader = match (req.loader_type, req.loader_version) {
            (Some(kind), Some(version)) => {
                let kind = LoaderType::parse(&kind).ok_or_else(|| {
                    LauncherError::validation(format!("unknown loader type: {kind}"))
                })?;
                Some(Loader { kind, version })
            }
            (Some(_), None) => {
                return Err(LauncherError::validation(
                    "loader_version is required when loader_type is set",
                ));
            }
            (None, Some(_)) => {
                return Err(LauncherError::validation(
                    "loader_type is required when loader_version is set",
                ));
            }
            (None, None) => None,
        };
        Ok(CreateInstanceInput {
            name: req.name,
            game_version: req.game_version,
            loader,
            memory_min_mb: req.memory_min_mb,
            memory_max_mb: req.memory_max_mb,
            resolution: req.resolution,
            java_executable: req.java_executable,
        })
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct RenameInstanceRequest {
    pub id: String,
    pub new_name: String,
}

/// One loader version available for a Minecraft version (see
/// `get_loader_versions`). `version` is the loader version as
/// published (`0.16.9` for Fabric, `47.2.0` for Forge,
/// `21.1.133` for NeoForge).
#[derive(Debug, Clone, Serialize)]
pub struct LoaderVersionDto {
    pub api_version: u32,
    pub version: String,
    pub stable: bool,
    pub recommended: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_java_version: Option<u32>,
}

impl LoaderVersionDto {
    pub fn from_version(version: &loader_manager::LoaderVersion) -> Self {
        Self {
            api_version: API_VERSION,
            version: version.version.clone(),
            stable: version.stable,
            recommended: version.recommended,
            min_java_version: version.min_java_version,
        }
    }
}

/// One entry of the Mojang version manifest, as the Library's
/// create-instance form lists it. `version_type` is `release` or
/// `snapshot` (older types are possible in the manifest).
#[derive(Debug, Clone, Serialize)]
pub struct GameVersionDto {
    pub api_version: u32,
    pub id: String,
    pub version_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_time: Option<String>,
}

impl GameVersionDto {
    pub fn from_summary(summary: &version_manager::GameVersionSummary) -> Self {
        Self {
            api_version: API_VERSION,
            id: summary.id.clone(),
            version_type: summary.version_type.as_str().to_string(),
            release_time: summary.release_time.clone(),
        }
    }
}

/// One Mojang Java runtime downloaded by Stratus into
/// `<data-root>/java/<component>/<version>/` (see
/// `install_java_runtime` / `list_java_runtimes`).
#[derive(Debug, Clone, Serialize)]
pub struct JavaRuntimeDto {
    pub api_version: u32,
    /// e.g. `"java-runtime-gamma"`.
    pub component: String,
    /// e.g. `"17.0.2"`. The directory name under the component.
    pub version: String,
    /// Java major version parsed from `version`, when it parses.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version_major: Option<u32>,
    /// Release date of this runtime version, when known.
    pub released: String,
    /// `<data-root>/java/<component>/<version>`.
    pub path: String,
    /// `<path>/bin/java` (`java.exe` on Windows).
    pub java_executable: String,
}

impl JavaRuntimeDto {
    pub fn from_runtime(runtime: &java_runtime::InstalledRuntime) -> Self {
        Self {
            api_version: API_VERSION,
            component: runtime.component.clone(),
            version: runtime.version.clone(),
            version_major: runtime.version_major(),
            released: runtime.released.clone(),
            path: runtime.path.to_string_lossy().to_string(),
            java_executable: runtime.java_executable.to_string_lossy().to_string(),
        }
    }
}

/// Global launcher configuration (P-13), as the Settings page
/// reads and edits it. `data_root` / `instances_root` only take
/// effect after a restart: `data_root` changes through the
/// dedicated `change_data_root` command (which migrates the data
/// and switches the pointer), not through `update_config`. The
/// same restart caveat applies to `microsoft_client_id` and
/// `curseforge_api_key`, which are baked into the auth / provider
/// clients at startup.
#[derive(Debug, Clone, Serialize)]
pub struct AppConfigDto {
    pub api_version: u32,
    pub schema_version: u32,
    pub language: String,
    pub theme: launcher_config::Theme,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_root: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instances_root: Option<String>,
    pub memory_min_mb: u32,
    pub memory_max_mb: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_java_executable: Option<String>,
    pub concurrent_downloads: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speed_limit_kbps: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub microsoft_client_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub curseforge_api_key: Option<String>,
}

impl AppConfigDto {
    pub fn from_config(config: &launcher_config::AppConfig) -> Self {
        Self {
            api_version: API_VERSION,
            schema_version: config.schema_version,
            language: config.language.clone(),
            theme: config.theme,
            data_root: config
                .data_root
                .as_ref()
                .map(|p| p.to_string_lossy().to_string()),
            instances_root: config
                .instances_root
                .as_ref()
                .map(|p| p.to_string_lossy().to_string()),
            memory_min_mb: config.minecraft.memory_min_mb,
            memory_max_mb: config.minecraft.memory_max_mb,
            default_java_executable: config.minecraft.default_java_executable.clone(),
            concurrent_downloads: config.downloads.concurrent_downloads,
            speed_limit_kbps: config.downloads.speed_limit_kbps,
            microsoft_client_id: config.auth.microsoft_client_id.clone(),
            curseforge_api_key: config.providers.curseforge_api_key.clone(),
        }
    }
}

/// Partial update for `update_config`: only the fields present
/// are changed; everything else keeps its current value. Empty
/// strings clear the optional secrets/paths they belong to
/// (`microsoft_client_id`, `curseforge_api_key`,
/// `default_java_executable`); `speed_limit_kbps: null` clears
/// the limit. Validation runs through `AppConfig::validate`
/// before anything is written.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpdateAppConfigRequest {
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub theme: Option<launcher_config::Theme>,
    #[serde(default)]
    pub memory_min_mb: Option<u32>,
    #[serde(default)]
    pub memory_max_mb: Option<u32>,
    #[serde(default)]
    pub default_java_executable: Option<String>,
    #[serde(default)]
    pub concurrent_downloads: Option<u32>,
    /// `Some(Some(n))` sets the limit, `Some(None)` (JSON
    /// `null`) clears it, `None` (field absent) keeps it.
    #[serde(default)]
    pub speed_limit_kbps: Option<Option<u64>>,
    #[serde(default)]
    pub microsoft_client_id: Option<String>,
    #[serde(default)]
    pub curseforge_api_key: Option<String>,
}

impl UpdateAppConfigRequest {
    pub fn apply_to(self, config: &mut launcher_config::AppConfig) {
        if let Some(language) = self.language {
            config.language = language;
        }
        if let Some(theme) = self.theme {
            config.theme = theme;
        }
        if let Some(min) = self.memory_min_mb {
            config.minecraft.memory_min_mb = min;
        }
        if let Some(max) = self.memory_max_mb {
            config.minecraft.memory_max_mb = max;
        }
        if let Some(java) = self.default_java_executable {
            config.minecraft.default_java_executable = if java.trim().is_empty() {
                None
            } else {
                Some(java)
            };
        }
        if let Some(concurrent) = self.concurrent_downloads {
            config.downloads.concurrent_downloads = concurrent;
        }
        if let Some(limit) = self.speed_limit_kbps {
            config.downloads.speed_limit_kbps = limit;
        }
        if let Some(client_id) = self.microsoft_client_id {
            config.auth.microsoft_client_id = if client_id.trim().is_empty() {
                None
            } else {
                Some(client_id)
            };
        }
        if let Some(key) = self.curseforge_api_key {
            config.providers.curseforge_api_key = if key.trim().is_empty() {
                None
            } else {
                Some(key)
            };
        }
    }
}

/// Data-root state for the Settings page (see
/// `get_data_root_info`).
#[derive(Debug, Clone, Serialize)]
pub struct DataRootInfoDto {
    pub api_version: u32,
    /// The root this running session actually uses (the startup
    /// root). A data-root change only takes effect after a
    /// restart, so this can differ from `configured_root`.
    pub current_root: String,
    /// The root configured for the next restart (`None` = system
    /// default). After a `change_data_root` in this session this
    /// is the new root, while `current_root` is still the old
    /// one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub configured_root: Option<String>,
    /// The OS default root (what "back to default" means).
    pub default_root: String,
    /// True when `STRATUS_DATA_DIR` is set: the env wins and the
    /// picker must stay disabled.
    pub env_override: bool,
    /// Set when the configured root could not be used this
    /// session (pointer target missing): the launcher fell back
    /// to the default root.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    /// The instances root when set separately (instances live
    /// outside the data root and are not moved with it).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instances_root: Option<String>,
}

/// Result of validating a candidate data root (see
/// `inspect_data_root`): no changes are made.
#[derive(Debug, Clone, Serialize)]
pub struct DataRootInspectionDto {
    pub api_version: u32,
    /// `empty` | `adopt` | `refused`.
    pub kind: String,
    /// Why the destination was refused (`refused`), or a note
    /// for adopt.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Instances found at the destination (adopt only).
    pub instance_count: usize,
    /// Files / bytes at the destination (adopt only).
    pub files: u64,
    pub bytes: u64,
    /// The instances root when set separately (not moved with the
    /// data root).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instances_root_separate: Option<String>,
}

impl DataRootInspectionDto {
    pub fn from_inspection(inspection: &launcher_config::data_root::DataRootInspection) -> Self {
        use launcher_config::data_root::DataRootTargetKind;
        Self {
            api_version: API_VERSION,
            kind: match inspection.kind {
                DataRootTargetKind::Empty => "empty",
                DataRootTargetKind::Adopt => "adopt",
                DataRootTargetKind::Refused => "refused",
            }
            .to_string(),
            reason: inspection.reason.clone(),
            instance_count: inspection.instance_count,
            files: inspection.files,
            bytes: inspection.bytes,
            instances_root_separate: inspection
                .instances_root_separate
                .as_ref()
                .map(|p| p.to_string_lossy().to_string()),
        }
    }
}

/// Result of `change_data_root`: the switch is done, the old root
/// is kept, and the new root takes effect after a restart.
#[derive(Debug, Clone, Serialize)]
pub struct DataRootChangeDto {
    pub api_version: u32,
    pub new_root: String,
    pub old_root: String,
    /// `move` | `fresh` | `adopt`.
    pub mode: String,
    pub files_copied: u64,
    pub bytes_copied: u64,
    pub skipped_symlinks: u64,
    pub needs_restart: bool,
}

/// Launch state of an instance (see `get_launch_status`).
#[derive(Debug, Clone, Serialize)]
pub struct LaunchStatusDto {
    pub api_version: u32,
    pub instance_id: String,
    pub running: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub required_java_major: Option<u32>,
}

impl LaunchStatusDto {
    pub fn from_status(instance_id: Uuid, status: &instance_manager::LaunchStatus) -> Self {
        Self {
            api_version: API_VERSION,
            instance_id: instance_id.to_string(),
            running: status.running,
            exit_code: status.exit_code,
            required_java_major: status.required_java_major,
        }
    }
}

/// One buffered game log line (see `get_game_logs`); live lines
/// arrive through the `game-log` event with the same shape.
#[derive(Debug, Clone, Serialize)]
pub struct GameLogDto {
    pub api_version: u32,
    /// `stdout` or `stderr`.
    pub stream: String,
    pub line: String,
    pub timestamp: String,
}

impl GameLogDto {
    pub fn from_line(line: &launch_engine::GameLogLine) -> Self {
        Self {
            api_version: API_VERSION,
            stream: line.stream.as_str().to_string(),
            line: line.line.clone(),
            timestamp: line.timestamp.to_rfc3339(),
        }
    }
}

/// An account (Microsoft or offline). Never carries a token: the
/// frontend only ever sees public profile data.
#[derive(Debug, Clone, Serialize)]
pub struct AccountDto {
    pub api_version: u32,
    pub id: String,
    pub minecraft_uuid: String,
    pub minecraft_name: String,
    /// `"microsoft"` for Microsoft accounts, `"offline"` for
    /// offline accounts.
    pub account_type: String,
    /// Full 64x64 skin texture URL from the profile — NOT a
    /// headshot. The frontend (`AccountAvatar`) crops the head
    /// region (8,8) out of it; when this is `None` the avatar
    /// falls back to a head render by UUID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skin_url: Option<String>,
    /// `active` | `refresh_failed`.
    pub status: String,
    pub is_default: bool,
    pub created_at: String,
    pub updated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_refreshed_at: Option<String>,
}

impl AccountDto {
    pub fn from_account(account: &auth_manager::Account, is_default: bool) -> Self {
        Self {
            api_version: API_VERSION,
            id: account.id.to_string(),
            minecraft_uuid: account.minecraft_uuid.to_string(),
            minecraft_name: account.minecraft_name.clone(),
            account_type: account.account_type.clone(),
            skin_url: account.skin_url.clone(),
            status: account.status.as_str().to_string(),
            is_default,
            created_at: account.created_at.to_rfc3339(),
            updated_at: account.updated_at.to_rfc3339(),
            last_refreshed_at: account.last_refreshed_at.map(|dt| dt.to_rfc3339()),
        }
    }
}

/// What `begin_account_login` returns: the authorization URL
/// (already opened in the system browser when possible). The UI
/// shows it only as a fallback link in case the browser did not
/// open; the login itself completes automatically through the
/// loopback callback, via `finish_account_login`.
#[derive(Debug, Clone, Serialize)]
pub struct LoginStartDto {
    pub api_version: u32,
    pub auth_url: String,
}

impl LoginStartDto {
    pub fn from_start(start: &auth_manager::LoginStart) -> Self {
        Self {
            api_version: API_VERSION,
            auth_url: start.auth_url.clone(),
        }
    }
}

/// What `begin_device_code_login` returns: the public part of
/// the device-code answer — the short code the user types at
/// microsoft.com/link, the verification URLs, the code's
/// lifetime and the poll interval. The private `device_code`
/// never crosses IPC (it stays in the pending login).
#[derive(Debug, Clone, Serialize)]
pub struct DeviceCodeStartDto {
    pub api_version: u32,
    pub user_code: String,
    pub verification_uri: String,
    pub verification_uri_complete: String,
    pub expires_in: u64,
    pub interval: u64,
}

impl DeviceCodeStartDto {
    pub fn from_start(start: &auth_manager::DeviceCodeStart) -> Self {
        Self {
            api_version: API_VERSION,
            user_code: start.user_code.clone(),
            verification_uri: start.verification_uri.clone(),
            verification_uri_complete: start.verification_uri_complete.clone(),
            expires_in: start.expires_in,
            interval: start.interval,
        }
    }
}

// ----------------------------------------------------------------
// Fase 6 — Modpacks (modpack-manager / providers).
// ----------------------------------------------------------------

/// One modpack in a search result.
#[derive(Debug, Clone, Serialize)]
pub struct ModpackSummaryDto {
    pub api_version: u32,
    pub provider: String,
    pub project_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub downloads: Option<u64>,
    pub game_versions: Vec<String>,
    pub loaders: Vec<String>,
}

impl ModpackSummaryDto {
    pub fn from_summary(summary: &ModpackSummary) -> Self {
        Self {
            api_version: API_VERSION,
            provider: summary.provider.as_str().to_string(),
            project_id: summary.project_id.clone(),
            slug: summary.slug.clone(),
            name: summary.name.clone(),
            summary: summary.summary.clone(),
            icon_url: summary.icon_url.clone(),
            downloads: summary.downloads,
            game_versions: summary.game_versions.clone(),
            loaders: summary
                .loaders
                .iter()
                .map(|l| l.as_str().to_string())
                .collect(),
        }
    }
}

/// One downloadable file of a modpack version (the pack archive
/// itself, e.g. a `.mrpack` / `.zip`).
#[derive(Debug, Clone, Serialize)]
pub struct ModpackFileDto {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha1: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
}

/// One version of a modpack on a provider.
#[derive(Debug, Clone, Serialize)]
pub struct ModpackVersionDto {
    pub api_version: u32,
    pub provider: String,
    pub project_id: String,
    pub version_id: String,
    pub version_number: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub game_versions: Vec<String>,
    pub loaders: Vec<String>,
    pub files: Vec<ModpackFileDto>,
}

impl ModpackVersionDto {
    pub fn from_version(version: &ModpackVersion) -> Self {
        Self {
            api_version: API_VERSION,
            provider: version.provider.as_str().to_string(),
            project_id: version.project_id.clone(),
            version_id: version.version_id.clone(),
            version_number: version.version_number.clone(),
            name: version.name.clone(),
            game_versions: version.game_versions.clone(),
            loaders: version
                .loaders
                .iter()
                .map(|l| l.as_str().to_string())
                .collect(),
            files: version
                .files
                .iter()
                .map(|f| ModpackFileDto {
                    path: f.path.clone(),
                    url: f.url.clone(),
                    sha1: f.sha1.clone(),
                    size: f.size,
                })
                .collect(),
        }
    }
}

/// Whether a provider is usable right now.
#[derive(Debug, Clone, Serialize)]
pub struct ProviderStatusDto {
    pub api_version: u32,
    pub provider: String,
    pub configured: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl ProviderStatusDto {
    pub fn from_status(status: &ProviderStatus) -> Self {
        Self {
            api_version: API_VERSION,
            provider: status.provider.as_str().to_string(),
            configured: status.configured,
            reason: status.reason.clone(),
        }
    }
}

/// One file that could not be resolved at import time.
#[derive(Debug, Clone, Serialize)]
pub struct UnavailableFileDto {
    pub description: String,
    pub reason: String,
    pub required: bool,
}

/// The import record of an instance (`<instance>/modpack.json`).
#[derive(Debug, Clone, Serialize)]
pub struct ModpackRecordDto {
    pub api_version: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    pub format: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version_id: Option<String>,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub game_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loader_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loader_version: Option<String>,
    pub files: Vec<ModpackFileDto>,
    pub unavailable: Vec<UnavailableFileDto>,
}

impl ModpackRecordDto {
    pub fn from_record(record: &ImportedModpack) -> Self {
        Self {
            api_version: API_VERSION,
            provider: record.provider.map(|p| p.as_str().to_string()),
            format: record.format.as_str().to_string(),
            project_id: record.project_id.clone(),
            version_id: record.version_id.clone(),
            name: record.name.clone(),
            version: record.version.clone(),
            game_version: record.game_version.clone(),
            loader_type: record.loader.as_ref().map(|l| l.kind.as_str().to_string()),
            loader_version: record.loader.as_ref().map(|l| l.version.clone()),
            files: record
                .files
                .iter()
                .map(|f| ModpackFileDto {
                    path: f.path.clone(),
                    url: f.url.clone(),
                    sha1: f.sha1.clone(),
                    size: f.size,
                })
                .collect(),
            unavailable: record
                .unavailable
                .iter()
                .map(|u| UnavailableFileDto {
                    description: u.description.clone(),
                    reason: u.reason.clone(),
                    required: u.required,
                })
                .collect(),
        }
    }
}

/// What `export_modpack` produced.
#[derive(Debug, Clone, Serialize)]
pub struct ExportModpackDto {
    pub api_version: u32,
    pub path: String,
    pub skipped: Vec<String>,
}

/// What `generate_modpack_share_code` produced: the code, the
/// `stratus://` link, how many files the code carries, files
/// that could not be represented in a code, and the warnings
/// the UI must show (the code never includes overrides).
#[derive(Debug, Clone, Serialize)]
pub struct ShareCodeDto {
    pub api_version: u32,
    pub code: String,
    pub link: String,
    pub file_count: usize,
    pub skipped: Vec<String>,
    pub warnings: Vec<String>,
    /// Overrides embedded in the code (v2).
    pub overrides_count: usize,
}

impl ShareCodeDto {
    pub fn from_outcome(outcome: &instance_manager::ShareCodeOutcome) -> Self {
        Self {
            api_version: API_VERSION,
            code: outcome.code.clone(),
            link: outcome.link.clone(),
            file_count: outcome.file_count,
            skipped: outcome.skipped.clone(),
            warnings: outcome.warnings.clone(),
            overrides_count: outcome.overrides_count,
        }
    }
}

/// Input for `import_modpack`. The source is either a ZIP on
/// disk or a provider version:
///
/// ```json
/// {"source": {"type": "zip", "zip_path": "/tmp/pack.mrpack"}}
/// {"source": {"type": "provider", "provider": "modrinth", "project_id": "abc", "version_id": "v1"}}
/// ```
#[derive(Debug, Clone, Deserialize)]
pub struct ImportModpackRequest {
    pub source: ImportSourceDto,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ImportSourceDto {
    Zip {
        zip_path: String,
    },
    Provider {
        provider: String,
        project_id: String,
        version_id: String,
    },
}

impl TryFrom<ImportModpackRequest> for instance_manager::ImportModpackRequest {
    type Error = LauncherError;

    fn try_from(req: ImportModpackRequest) -> Result<instance_manager::ImportModpackRequest> {
        let source = match req.source {
            ImportSourceDto::Zip { zip_path } => instance_manager::ImportSource::Zip {
                zip_path: std::path::PathBuf::from(zip_path),
            },
            ImportSourceDto::Provider {
                provider,
                project_id,
                version_id,
            } => {
                let provider = ProviderKind::parse(&provider).ok_or_else(|| {
                    LauncherError::validation(format!("unknown provider: {provider}"))
                })?;
                instance_manager::ImportSource::Provider {
                    provider,
                    project_id,
                    version_id,
                }
            }
        };
        Ok(instance_manager::ImportModpackRequest {
            source,
            name: req.name,
        })
    }
}

/// Filters for `search_modpacks`, as the frontend sends them.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SearchModpacksRequest {
    #[serde(default)]
    pub query: String,
    #[serde(default)]
    pub game_version: Option<String>,
    #[serde(default)]
    pub loader: Option<String>,
    #[serde(default)]
    pub limit: Option<u32>,
    #[serde(default)]
    pub offset: Option<u32>,
}

impl SearchModpacksRequest {
    pub fn into_filters(self) -> Result<SearchFilters> {
        let loader = match self.loader {
            Some(loader) => Some(LoaderType::parse(&loader).ok_or_else(|| {
                LauncherError::validation(format!("unknown loader type: {loader}"))
            })?),
            None => None,
        };
        Ok(SearchFilters {
            query: self.query,
            game_version: self.game_version,
            loader,
            limit: self.limit,
            offset: self.offset,
            // The modpack search always looks for modpacks; the
            // mod search sets this to `Mod` before delegating
            // (see `InstanceManager::search_mods`).
            project_type: modpack_manager::ProjectKind::Modpack,
        })
    }
}

// ----------------------------------------------------------------
// Fase 7 — Gestão avançada (mod-manager).
//
// Mods, resource packs, shaders and worlds are listed with their
// real on-disk state; a mod is enabled as a `.jar` and disabled
// as `.jar.disabled`, resource packs and shaders are toggled
// through `options.txt`, worlds have no toggle (Minecraft picks
// them in-game). Backups are ZIPs with user data only — game
// files are re-downloaded after a restore.
// ----------------------------------------------------------------

/// One installed mod (see `list_mods`).
#[derive(Debug, Clone, Serialize)]
pub struct ModDto {
    pub api_version: u32,
    pub file_name: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub authors: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// `fabric` / `quilt` / `forge` / `none`.
    pub source: String,
    pub enabled: bool,
    pub size_bytes: u64,
}

impl ModDto {
    pub fn from_mod(info: &mod_manager::ModInfo) -> Self {
        Self {
            api_version: API_VERSION,
            file_name: info.file_name.clone(),
            name: info.name.clone(),
            version: info.version.clone(),
            authors: info.authors.clone(),
            description: info.description.clone(),
            source: info.source.clone(),
            enabled: info.enabled,
            size_bytes: info.size_bytes,
        }
    }
}

/// One installed mod and its update state (see
/// `check_mod_updates`). A mod whose origin could not be
/// established reports `status: "unknown"` with a `reason`
/// and no latest version — never a guessed update.
#[derive(Debug, Clone, Serialize)]
pub struct ModUpdateDto {
    pub api_version: u32,
    pub file_name: String,
    pub name: String,
    /// `up_to_date` | `update_available` | `unknown`.
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latest_version_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latest_version_number: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl ModUpdateDto {
    pub fn from_update(info: &instance_manager::ModUpdateInfo) -> Self {
        Self {
            api_version: API_VERSION,
            file_name: info.file_name.clone(),
            name: info.name.clone(),
            status: info.status.as_str().to_string(),
            provider: info.provider.map(|p| p.as_str().to_string()),
            project_id: info.project_id.clone(),
            latest_version_id: info.latest_version_id.clone(),
            latest_version_number: info.latest_version_number.clone(),
            reason: info.reason.clone(),
        }
    }
}

/// One resource pack (see `list_resource_packs`).
#[derive(Debug, Clone, Serialize)]
pub struct ResourcePackDto {
    pub api_version: u32,
    pub file_name: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// `zip` or `folder`.
    pub kind: String,
    pub enabled: bool,
    pub size_bytes: u64,
}

impl ResourcePackDto {
    pub fn from_pack(pack: &mod_manager::ResourcePackInfo) -> Self {
        Self {
            api_version: API_VERSION,
            file_name: pack.file_name.clone(),
            name: pack.name.clone(),
            description: pack.description.clone(),
            kind: pack.kind.clone(),
            enabled: pack.enabled,
            size_bytes: pack.size_bytes,
        }
    }
}

/// One shader pack (see `list_shaders`).
#[derive(Debug, Clone, Serialize)]
pub struct ShaderDto {
    pub api_version: u32,
    pub file_name: String,
    pub name: String,
    /// `zip` or `folder`.
    pub kind: String,
    pub enabled: bool,
    pub size_bytes: u64,
}

impl ShaderDto {
    pub fn from_shader(shader: &mod_manager::ShaderInfo) -> Self {
        Self {
            api_version: API_VERSION,
            file_name: shader.file_name.clone(),
            name: shader.name.clone(),
            kind: shader.kind.clone(),
            enabled: shader.enabled,
            size_bytes: shader.size_bytes,
        }
    }
}

/// One world (see `list_worlds`).
#[derive(Debug, Clone, Serialize)]
pub struct WorldDto {
    pub api_version: u32,
    pub file_name: String,
    pub name: String,
    pub has_level_dat: bool,
    pub size_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_modified: Option<String>,
}

impl WorldDto {
    pub fn from_world(world: &mod_manager::WorldInfo) -> Self {
        Self {
            api_version: API_VERSION,
            file_name: world.file_name.clone(),
            name: world.name.clone(),
            has_level_dat: world.has_level_dat,
            size_bytes: world.size_bytes,
            last_modified: world.last_modified.clone(),
        }
    }
}

/// Which user-data directories a backup includes. All default
/// to `true`; game files are never included (they are
/// re-downloaded after a restore).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct BackupSelectionDto {
    #[serde(default = "default_true")]
    pub saves: bool,
    #[serde(default = "default_true")]
    pub mods: bool,
    #[serde(default = "default_true")]
    pub resource_packs: bool,
    #[serde(default = "default_true")]
    pub shaders: bool,
    #[serde(default = "default_true")]
    pub config: bool,
    #[serde(default = "default_true")]
    pub options: bool,
}

fn default_true() -> bool {
    true
}

impl From<BackupSelectionDto> for mod_manager::BackupSelection {
    fn from(dto: BackupSelectionDto) -> Self {
        Self {
            saves: dto.saves,
            mods: dto.mods,
            resource_packs: dto.resource_packs,
            shaders: dto.shaders,
            config: dto.config,
            options: dto.options,
        }
    }
}

/// What `backup_instance` / `export_diagnostics` produced: the
/// path of the written file.
#[derive(Debug, Clone, Serialize)]
pub struct FileOutputDto {
    pub api_version: u32,
    pub path: String,
}

/// One launcher log file in `<data-root>/logs/` (see
/// `list_launcher_logs`). `modified_at` is RFC 3339, like the
/// other DTO timestamps.
#[derive(Debug, Clone, Serialize)]
pub struct LauncherLogDto {
    pub api_version: u32,
    pub name: String,
    pub size_bytes: u64,
    pub modified_at: String,
}

impl LauncherLogDto {
    pub fn from_file(file: &launcher_core::crash_log::LauncherLogFile) -> Self {
        Self {
            api_version: API_VERSION,
            name: file.name.clone(),
            size_bytes: file.size_bytes,
            modified_at: file.modified_at.to_rfc3339(),
        }
    }
}

/// The tail of a launcher log file (see `read_launcher_log`).
/// `truncated` says the file is longer than the returned tail;
/// export the file to see it whole.
#[derive(Debug, Clone, Serialize)]
pub struct LauncherLogContentDto {
    pub api_version: u32,
    pub name: String,
    pub content: String,
    pub truncated: bool,
    pub size_bytes: u64,
}

impl LauncherLogContentDto {
    pub fn from_content(content: &launcher_core::crash_log::LauncherLogContent) -> Self {
        Self {
            api_version: API_VERSION,
            name: content.name.clone(),
            content: content.content.clone(),
            truncated: content.truncated,
            size_bytes: content.size_bytes,
        }
    }
}

/// One log file the game wrote for an instance (see
/// `list_instance_logs`). `source` is `"game"` for
/// `<game-dir>/logs/` or `"crash-report"` for
/// `<game-dir>/crash-reports/`; `modified_at` is RFC 3339 like
/// the other DTO timestamps.
#[derive(Debug, Clone, Serialize)]
pub struct InstanceLogDto {
    pub api_version: u32,
    pub name: String,
    pub size_bytes: u64,
    pub modified_at: String,
    pub source: String,
}

impl InstanceLogDto {
    pub fn from_file(file: &instance_manager::instance_logs::InstanceLogFile) -> Self {
        Self {
            api_version: API_VERSION,
            name: file.name.clone(),
            size_bytes: file.size_bytes,
            modified_at: file.modified_at.to_rfc3339(),
            source: file.source.as_str().to_string(),
        }
    }
}

/// One server saved in an instance's `servers.dat`.
#[derive(Debug, Clone, Serialize)]
pub struct ServerDto {
    pub api_version: u32,
    pub name: String,
    pub address: String,
    pub port: u16,
    /// Raw base64 PNG from the `icon` field, when the entry has
    /// one. The frontend renders it as
    /// `data:image/png;base64,…`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

impl ServerDto {
    pub fn from_saved(server: &instance_manager::SavedServer) -> Self {
        Self {
            api_version: API_VERSION,
            name: server.name.clone(),
            address: server.address.host.clone(),
            port: server.address.port,
            icon: server.icon.clone(),
        }
    }
}

/// Result of a Server List Ping. `online == false` means the
/// server did not answer; the player fields are only present
/// when the server reported them.
#[derive(Debug, Clone, Serialize)]
pub struct ServerStatusDto {
    pub api_version: u32,
    pub online: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub players_online: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub players_max: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub motd: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
}

impl ServerStatusDto {
    pub fn from_status(status: &instance_manager::ServerStatus) -> Self {
        Self {
            api_version: API_VERSION,
            online: status.online,
            players_online: status.players_online,
            players_max: status.players_max,
            version: status.version.clone(),
            motd: status.motd.clone(),
            latency_ms: status.latency_ms,
        }
    }
}

/// Memory estimate for an instance (see
/// `instance_manager::memory`): a documented heuristic from
/// the mods actually on disk, capped at 75% of the machine's
/// total RAM. A suggestion only — the UI applies it only when
/// the user clicks "Aplicar sugestão".
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemorySuggestionDto {
    pub api_version: u32,
    pub min_mb: u32,
    pub max_mb: u32,
    /// Human-readable derivation of the numbers (e.g. "Base
    /// NeoForge 2048 MB + 47 mods × 20 MB + 86 MB de mods ÷ 2
    /// = 3074 MB"), so the suggestion is checkable.
    pub reason: String,
    pub mod_count: usize,
    /// Total size of the mod JARs, in MiB.
    pub mods_total_mb: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_ram_mb: Option<u64>,
    pub capped_by_ram: bool,
}

impl MemorySuggestionDto {
    pub fn from_suggestion(suggestion: &MemorySuggestion) -> Self {
        Self {
            api_version: API_VERSION,
            min_mb: suggestion.min_mb,
            max_mb: suggestion.max_mb,
            reason: suggestion.reason.clone(),
            mod_count: suggestion.mod_count,
            mods_total_mb: suggestion.mods_total_mb,
            total_ram_mb: suggestion.total_ram_mb,
            capped_by_ram: suggestion.capped_by_ram,
        }
    }
}

/// The last measured session of an instance, with the verdict
/// derived from the peak RSS against the `-Xmx` in effect.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryMeasurementDto {
    pub api_version: u32,
    pub peak_mb: u64,
    pub xmx_mb: u32,
    pub measured_at: String,
    /// `true` when sampling only covered the session tail (the
    /// game was re-attached after a restart).
    pub partial: bool,
    /// `"increase"` / `"decrease"` / `"adequate"`.
    pub verdict: String,
    pub suggested_min_mb: u32,
    pub suggested_max_mb: u32,
    /// Human-readable derivation, with the real numbers.
    pub reason: String,
}

impl MemoryMeasurementDto {
    pub fn from_measurement(measurement: &MemoryMeasurement) -> Self {
        Self {
            api_version: API_VERSION,
            peak_mb: measurement.peak_mb,
            xmx_mb: measurement.xmx_mb,
            measured_at: measurement.measured_at.to_rfc3339(),
            partial: measurement.partial,
            verdict: measurement.verdict.as_str().to_string(),
            suggested_min_mb: measurement.suggested_min_mb,
            suggested_max_mb: measurement.suggested_max_mb,
            reason: measurement.reason.clone(),
        }
    }
}
