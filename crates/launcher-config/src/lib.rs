//! Versioned global configuration (`launcher-config`).
//!
//! The file on disk is JSON with a `schema_version` field. Unknown
//! fields are preserved on load (serde `flatten` into `extra`) so a
//! newer config is not silently stripped by an older build, and a
//! missing/older file is migrated by filling defaults.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use launcher_core::{CONFIG_SCHEMA_VERSION, LauncherError, Result};
use serde::{Deserialize, Serialize};

pub mod data_root;

/// Global settings. Only Phase 1 fields are present; later phases
/// add their own sections behind the same `schema_version`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppConfig {
    pub schema_version: u32,
    #[serde(default = "default_language")]
    pub language: String,
    #[serde(default)]
    pub theme: Theme,
    /// Root directory that holds `instances/`, `config/`, `database/`,
    /// `logs/` and `shared/`. `None` means "use the OS data directory".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_root: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instances_root: Option<PathBuf>,
    #[serde(default)]
    pub minecraft: MinecraftSettings,
    #[serde(default)]
    pub downloads: DownloadSettings,
    /// Fase 4: autenticação Microsoft. O client ID padrão é o do
    /// app registrado (ver AUTH_MICROSOFT.md); só mude se recriar
    /// o app no Entra — o redirect URI registrado tem que
    /// continuar sendo o mesmo.
    #[serde(default)]
    pub auth: AuthSettings,
    /// Fase 6: provedores de modpacks (Modrinth não precisa de
    /// chave; CurseForge exige uma chave de API).
    #[serde(default)]
    pub providers: ProviderSettings,
    /// Fields from a newer schema, kept verbatim on round-trip.
    #[serde(default, flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    Dark,
    Light,
    System,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MinecraftSettings {
    #[serde(default = "default_memory_min")]
    pub memory_min_mb: u32,
    #[serde(default = "default_memory_max")]
    pub memory_max_mb: u32,
    /// Default Java for launches, as an executable path. Only
    /// honoured when it points inside the runtimes the launcher
    /// manages (`<data-root>/java/...`): a legacy value pointing
    /// at a Java installed on the computer is ignored at launch
    /// (with a warning in the log) instead of executed — launches
    /// never run the computer's own Java. The Settings UI only
    /// offers managed runtimes for this field.
    #[serde(default)]
    pub default_java_executable: Option<String>,
    #[serde(default)]
    pub default_resolution: Option<ResolutionConfig>,
}

impl Default for MinecraftSettings {
    fn default() -> Self {
        Self {
            memory_min_mb: default_memory_min(),
            memory_max_mb: default_memory_max(),
            default_java_executable: None,
            default_resolution: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolutionConfig {
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AuthSettings {
    /// Application (client) ID do app registrado no Microsoft
    /// Entra. `None` usa o padrão do `auth-manager`
    /// (`DEFAULT_MICROSOFT_CLIENT_ID`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub microsoft_client_id: Option<String>,
}

/// Fase 6: configuração dos provedores de modpacks.
///
/// A chave da API Core da CurseForge (obtida no console do
/// desenvolvedor CurseForge) é lida, nesta ordem, da variável de
/// ambiente `CURSEFORGE_API_KEY` e deste campo. Sem ela, o
/// provedor CurseForge fica "não configurado": a pesquisa e a
/// resolução de arquivos pela API ficam indisponíveis, mas a
/// importação de ZIPs continua funcionando. A chave nunca é
/// registrada em logs nem enviada a nenhum outro serviço; este
/// arquivo de configuração é local à máquina do usuário.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProviderSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub curseforge_api_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DownloadSettings {
    #[serde(default = "default_concurrent_downloads")]
    pub concurrent_downloads: u32,
    #[serde(default)]
    pub speed_limit_kbps: Option<u64>,
}

impl Default for DownloadSettings {
    fn default() -> Self {
        Self {
            concurrent_downloads: default_concurrent_downloads(),
            speed_limit_kbps: None,
        }
    }
}

fn default_language() -> String {
    "pt-BR".to_string()
}
fn default_memory_min() -> u32 {
    512
}
fn default_memory_max() -> u32 {
    4096
}
fn default_concurrent_downloads() -> u32 {
    4
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            schema_version: CONFIG_SCHEMA_VERSION,
            language: default_language(),
            theme: Theme::Dark,
            data_root: None,
            instances_root: None,
            minecraft: MinecraftSettings::default(),
            downloads: DownloadSettings::default(),
            auth: AuthSettings::default(),
            providers: ProviderSettings::default(),
            extra: BTreeMap::new(),
        }
    }
}

impl AppConfig {
    /// Validate the values a user (or a file) supplied. Errors are
    /// `Validation` so the UI can show them next to the field.
    pub fn validate(&self) -> Result<()> {
        if self.language.trim().is_empty() {
            return Err(LauncherError::validation("language must not be empty"));
        }
        if self.minecraft.memory_min_mb < 256 || self.minecraft.memory_min_mb > 65_536 {
            return Err(LauncherError::validation(
                "memory_min_mb must be between 256 and 65536",
            ));
        }
        if self.minecraft.memory_max_mb < self.minecraft.memory_min_mb
            || self.minecraft.memory_max_mb > 65_536
        {
            return Err(LauncherError::validation(
                "memory_max_mb must be >= memory_min_mb and <= 65536",
            ));
        }
        if self.downloads.concurrent_downloads == 0 || self.downloads.concurrent_downloads > 16 {
            return Err(LauncherError::validation(
                "concurrent_downloads must be between 1 and 16",
            ));
        }
        Ok(())
    }

    /// Migrate a loaded file to the current schema. Today that only
    /// means stamping the current version and filling defaults that
    /// serde already applied; the function exists so v2 has a home.
    pub fn migrate(mut self) -> Result<Self> {
        if self.schema_version > CONFIG_SCHEMA_VERSION {
            return Err(LauncherError::Config(format!(
                "config schema_version {} is newer than supported {}",
                self.schema_version, CONFIG_SCHEMA_VERSION
            )));
        }
        self.schema_version = CONFIG_SCHEMA_VERSION;
        self.validate()?;
        Ok(self)
    }

    pub fn load_from(path: &Path) -> Result<Self> {
        match fs::read_to_string(path) {
            Ok(text) => {
                let parsed: Self = serde_json::from_str(&text)?;
                parsed.migrate()
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(LauncherError::Io(err.to_string())),
        }
    }

    /// Write atomically and durably: temp file in the same
    /// directory + fsync + rename + directory sync
    /// (`launcher_core::atomic_write`, audit P-3).
    pub fn save_to(&self, path: &Path) -> Result<()> {
        self.validate()?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(self)?;
        launcher_core::atomic_write(path, text.as_bytes())
    }

    /// Save the canonical config at the effective data root and,
    /// unless `sync_pointer_file` is false, sync the pointer at
    /// the default root (see `data_root`): the pointer is what
    /// makes a custom data root survive a restart. Pass false
    /// when the env override is active or the resolution fell
    /// back with a warning — those sessions must not disturb the
    /// pointer.
    pub fn save_with_pointer(&self, sync_pointer_file: bool) -> Result<()> {
        self.save_with_pointer_at(&Self::default_data_root(), sync_pointer_file)
    }

    fn save_with_pointer_at(&self, default_root: &Path, sync_pointer_file: bool) -> Result<()> {
        // The effective root is `data_root`, or the (possibly
        // stubbed) default root — never the process-global one,
        // so tests can scope the whole save to a temp dir.
        let effective = self
            .data_root
            .clone()
            .unwrap_or_else(|| default_root.to_path_buf());
        self.save_to(&AppConfig::default_path(&effective))?;
        if sync_pointer_file {
            data_root::sync_pointer_at(&effective, default_root)?;
        }
        Ok(())
    }

    /// Default config file location for a data root.
    pub fn default_path(data_root: &Path) -> PathBuf {
        data_root.join("config").join("config.json")
    }

    /// OS data directory, e.g. `~/.local/share/stratus-launcher` on Linux.
    pub fn default_data_root() -> PathBuf {
        dirs::data_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("stratus-launcher")
    }

    pub fn effective_data_root(&self) -> PathBuf {
        self.data_root
            .clone()
            .unwrap_or_else(Self::default_data_root)
    }

    pub fn effective_instances_root(&self) -> PathBuf {
        self.instances_root
            .clone()
            .unwrap_or_else(|| self.effective_data_root().join("instances"))
    }

    pub fn database_path(&self) -> PathBuf {
        self.effective_data_root()
            .join("database")
            .join("stratus.db")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_validate() {
        AppConfig::default().validate().unwrap();
    }

    #[test]
    fn invalid_memory_is_rejected() {
        let mut cfg = AppConfig::default();
        cfg.minecraft.memory_max_mb = 128;
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn round_trip_preserves_unknown_fields() {
        let dir = std::env::temp_dir().join("stratus-config-test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        let mut cfg = AppConfig::default();
        cfg.extra
            .insert("future_field".to_string(), serde_json::json!("keep-me"));
        cfg.save_to(&path).unwrap();
        let loaded = AppConfig::load_from(&path).unwrap();
        assert_eq!(loaded.extra.get("future_field").unwrap(), "keep-me");
        assert_eq!(loaded.schema_version, CONFIG_SCHEMA_VERSION);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_file_returns_defaults() {
        let loaded =
            AppConfig::load_from(Path::new("/tmp/stratus-does-not-exist-xyz/config.json")).unwrap();
        assert_eq!(loaded, AppConfig::default());
    }

    #[test]
    fn save_with_pointer_survives_reload() {
        // `update_config` saves through `save_with_pointer`: a
        // config saved with a custom data root must still resolve
        // to that root afterwards, and clearing the root must
        // remove the pointer again.
        let base = std::env::temp_dir().join("stratus-config-pointer-test");
        let _ = fs::remove_dir_all(&base);
        let default = base.join("default");
        let custom = base.join("custom");
        fs::create_dir_all(&custom).unwrap();
        let cfg = AppConfig {
            data_root: Some(custom.clone()),
            ..Default::default()
        };
        cfg.save_with_pointer_at(&default, true).unwrap();
        let resolution = data_root::resolve_data_root_at(None, &default);
        assert_eq!(resolution.effective, custom);
        let loaded = AppConfig::load_from(&AppConfig::default_path(&custom)).unwrap();
        assert_eq!(loaded.data_root, Some(custom.clone()));
        // Saving again with the default root clears the pointer.
        let back = AppConfig::default();
        back.save_with_pointer_at(&default, true).unwrap();
        assert_eq!(data_root::read_data_root_pointer(&default), None);
        assert_eq!(
            data_root::resolve_data_root_at(None, &default).effective,
            default
        );
        let _ = fs::remove_dir_all(&base);
    }
}
