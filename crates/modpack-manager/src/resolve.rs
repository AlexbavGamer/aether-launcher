//! Resolution of manifest file references to downloadable files
//! (docs/06).
//!
//! - **Modrinth** manifests carry a direct download URL and a
//!   SHA-1 per file: resolution is local, no provider call.
//! - **CurseForge** manifests only carry project/file ids: each
//!   file is resolved through the provider API (`get_file`),
//!   which returns the download URL, file name and hashes. The
//!   file name from the API becomes the real path
//!   (`mods/<file name>`); the placeholder path built during
//!   parsing is never used for the download.
//!
//! Files that cannot be resolved are reported, not fatal:
//! `Resolution` separates `resolved` from `unavailable`, and the
//! caller (the importer) shows the unavailable ones to the user
//! and keeps them in the import record. A file is unavailable
//! when it has no URL and no provider that can resolve it
//! (e.g. a CurseForge pack imported without an API key), when
//! the provider says it does not exist, or when the provider
//! returns no download URL.

use serde::{Deserialize, Serialize};

use crate::error::{ModpackError, Result};
use crate::manifest::{ModpackFileRef, validate_relative_path};
use crate::model::{ModpackFile, ModpackProvider};

/// One manifest file, resolved to something downloadable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedFile {
    /// Original manifest reference.
    #[serde(flatten)]
    pub reference: ModpackFileRef,
    /// Download URL (from the manifest or the provider API).
    pub url: String,
    /// Real path inside `.minecraft` (the API file name for
    /// CurseForge, the manifest path for Modrinth).
    pub path: String,
}

/// One manifest file that could not be resolved, with the reason
/// shown to the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnavailableFile {
    /// What the manifest said about the file (path or
    /// project/file ids).
    pub description: String,
    pub reason: String,
    /// `false` for optional files (`required: false`).
    pub required: bool,
}

/// The outcome of resolving every file of a manifest.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resolution {
    pub resolved: Vec<ResolvedFile>,
    pub unavailable: Vec<UnavailableFile>,
}

/// Resolve every file of a manifest. `provider` may be `None`
/// (plain ZIP import with no provider attached): Modrinth-style
/// files still resolve from their manifest URLs, CurseForge-style
/// files are reported unavailable.
pub async fn resolve_files(
    files: &[ModpackFileRef],
    provider: Option<&dyn ModpackProvider>,
) -> Result<Resolution> {
    let mut resolution = Resolution::default();
    for file in files {
        match resolve_one(file, provider).await {
            Ok(resolved) => resolution.resolved.push(resolved),
            Err(reason) => resolution.unavailable.push(UnavailableFile {
                description: describe(file),
                reason,
                required: file.required,
            }),
        }
    }
    Ok(resolution)
}

fn describe(file: &ModpackFileRef) -> String {
    match (file.project_id, file.file_id) {
        (Some(project), Some(file_id)) => {
            format!("CurseForge project {project} file {file_id}")
        }
        _ => file.path.clone(),
    }
}

/// Resolve one file. The error is a plain human-readable reason
/// (it becomes the `reason` of an `UnavailableFile`, not a hard
/// failure of the whole import).
async fn resolve_one(
    file: &ModpackFileRef,
    provider: Option<&dyn ModpackProvider>,
) -> std::result::Result<ResolvedFile, String> {
    // Direct URL in the manifest (Modrinth): no provider needed.
    if let Some(url) = &file.url {
        if !url.trim().is_empty() {
            return Ok(ResolvedFile {
                reference: file.clone(),
                url: url.clone(),
                path: file.path.clone(),
            });
        }
    }
    // CurseForge-style reference: needs the provider API.
    if let (Some(project_id), Some(file_id)) = (file.project_id, file.file_id) {
        let Some(provider) = provider else {
            return Err(
                "could not resolve this file: the pack references a CurseForge file, \
                 but no CurseForge API key is configured"
                    .to_string(),
            );
        };
        if !provider.is_configured() {
            return Err(
                "could not resolve this file: the CurseForge API key is not configured \
                 (set CURSEFORGE_API_KEY or providers.curseforge_api_key in config.json)"
                    .to_string(),
            );
        }
        let resolved = provider
            .get_file(&project_id.to_string(), &file_id.to_string())
            .await
            .map_err(|e| match e {
                ModpackError::NotFound(_) => format!(
                    "the CurseForge file {file_id} of project {project_id} no longer exists"
                ),
                other => other.to_string(),
            })?;
        let Some(url) = resolved.url.filter(|u| !u.trim().is_empty()) else {
            return Err(format!(
                "CurseForge returned no download URL for project {project_id} file {file_id}"
            ));
        };
        return Ok(ResolvedFile {
            reference: file.clone(),
            url,
            path: resolved.path,
        });
    }
    Err("manifest file has neither a download URL nor a CurseForge project/file id".to_string())
}

/// Validate a bare file name supplied by a provider API
/// (CurseForge `fileName`, Modrinth `filename`). The name comes
/// from the network, so it is untrusted: it must be a single
/// path segment with no traversal (`..`, `/`, `\`, absolute
/// path, Windows drive). Returns the normalized name, or `None`
/// when the name is unsafe.
pub fn validate_provider_file_name(file_name: &str) -> Option<String> {
    let validated = validate_relative_path(file_name)?;
    if validated.contains('/') {
        return None;
    }
    Some(validated)
}

/// The file a provider returns for a CurseForge manifest entry,
/// normalized to a `ModpackFile` with a real path. Shared by the
/// CurseForge provider adapter: the file name from the API is
/// the file name on disk (`mods/<name>`).
///
/// The name is validated before it becomes a path (D-1): a
/// provider that returned `../../evil.jar` used to escape
/// `.minecraft` through the `mc_dir.join(&file.path)` in the
/// importer. An unsafe name is an error, so the file is reported
/// unavailable instead of downloaded.
pub fn curseforge_file_path(file_name: &str) -> Result<String> {
    validate_provider_file_name(file_name)
        .map(|name| format!("mods/{name}"))
        .ok_or_else(|| ModpackError::Provider {
            provider: "curseforge".to_string(),
            message: format!(
                "CurseForge returned an unsafe file name, refusing to use it as a path: '{file_name}'"
            ),
        })
}

/// Build a `ModpackFile` from provider data (used by the
/// CurseForge adapter).
pub fn provider_file(
    path: String,
    url: Option<String>,
    sha1: Option<String>,
    size: Option<u64>,
) -> ModpackFile {
    ModpackFile {
        path,
        url,
        sha1,
        size,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ModpackSummary, ModpackVersion, ProviderKind, SearchFilters};
    use async_trait::async_trait;
    use launcher_core::LoaderType;

    /// Fake provider: resolves CurseForge files from a fixed map.
    struct FakeProvider {
        files: std::collections::HashMap<(u64, u64), ModpackFile>,
    }

    #[async_trait]
    impl ModpackProvider for FakeProvider {
        fn kind(&self) -> ProviderKind {
            ProviderKind::CurseForge
        }
        fn is_configured(&self) -> bool {
            true
        }
        async fn search(&self, _filters: &SearchFilters) -> Result<Vec<ModpackSummary>> {
            Ok(Vec::new())
        }
        async fn get_project(&self, _project_id: &str) -> Result<ModpackSummary> {
            Err(ModpackError::NotFound("fake".to_string()))
        }
        async fn get_versions(
            &self,
            _project_id: &str,
            _game_version: Option<&str>,
            _loader: Option<LoaderType>,
        ) -> Result<Vec<ModpackVersion>> {
            Ok(Vec::new())
        }
        async fn get_file(&self, project_id: &str, file_id: &str) -> Result<ModpackFile> {
            let key = (
                project_id.parse().unwrap_or(0),
                file_id.parse().unwrap_or(0),
            );
            self.files
                .get(&key)
                .cloned()
                .ok_or_else(|| ModpackError::NotFound(format!("{project_id}/{file_id}")))
        }
    }

    fn modrinth_ref() -> ModpackFileRef {
        ModpackFileRef {
            path: "mods/jei.jar".to_string(),
            sha1: Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string()),
            md5: None,
            size: Some(10),
            url: Some("https://cdn.modrinth.com/data/jei.jar".to_string()),
            project_id: None,
            file_id: None,
            required: true,
            unverified: false,
        }
    }

    fn cf_ref() -> ModpackFileRef {
        ModpackFileRef {
            path: "mods/curseforge-1-2.jar".to_string(),
            sha1: None,
            md5: None,
            size: None,
            url: None,
            project_id: Some(1),
            file_id: Some(2),
            required: true,
            unverified: false,
        }
    }

    #[tokio::test]
    async fn modrinth_files_resolve_without_provider() {
        let resolution = resolve_files(&[modrinth_ref()], None).await.unwrap();
        assert_eq!(resolution.resolved.len(), 1);
        assert_eq!(
            resolution.resolved[0].url,
            "https://cdn.modrinth.com/data/jei.jar"
        );
        assert!(resolution.unavailable.is_empty());
    }

    #[tokio::test]
    async fn curseforge_files_need_a_provider() {
        let resolution = resolve_files(&[cf_ref()], None).await.unwrap();
        assert!(resolution.resolved.is_empty());
        assert_eq!(resolution.unavailable.len(), 1);
        assert!(
            resolution.unavailable[0]
                .reason
                .contains("CurseForge API key")
        );
    }

    #[tokio::test]
    async fn curseforge_files_resolve_through_the_provider() {
        let mut files = std::collections::HashMap::new();
        files.insert(
            (1, 2),
            ModpackFile {
                path: "mods/jei-1.0.jar".to_string(),
                url: Some("https://edge.forgecdn.net/files/1/2/jei.jar".to_string()),
                sha1: Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_string()),
                size: Some(99),
            },
        );
        let provider = FakeProvider { files };
        let resolution = resolve_files(&[cf_ref()], Some(&provider)).await.unwrap();
        assert_eq!(resolution.resolved.len(), 1);
        assert_eq!(resolution.resolved[0].path, "mods/jei-1.0.jar");
        assert!(resolution.unavailable.is_empty());
    }

    #[test]
    fn curseforge_file_path_rejects_traversal_names() {
        assert_eq!(
            curseforge_file_path("jei-1.0.jar").unwrap(),
            "mods/jei-1.0.jar"
        );
        // D-1: a provider-supplied name must never escape `mods/`.
        assert!(curseforge_file_path("../../evil.jar").is_err());
        assert!(curseforge_file_path("..\\evil.jar").is_err());
        assert!(curseforge_file_path("/tmp/evil.jar").is_err());
        assert!(curseforge_file_path("subdir/evil.jar").is_err());
        assert!(curseforge_file_path("").is_err());
    }

    #[test]
    fn provider_file_name_must_be_a_single_segment() {
        assert_eq!(
            validate_provider_file_name("pack-1.0.mrpack").as_deref(),
            Some("pack-1.0.mrpack")
        );
        assert_eq!(validate_provider_file_name("../evil.jar"), None);
        assert_eq!(validate_provider_file_name("a/b.jar"), None);
        assert_eq!(validate_provider_file_name("C:\\evil.jar"), None);
    }

    #[tokio::test]
    async fn missing_curseforge_file_is_unavailable_not_fatal() {
        let provider = FakeProvider {
            files: std::collections::HashMap::new(),
        };
        let resolution = resolve_files(&[cf_ref()], Some(&provider)).await.unwrap();
        assert!(resolution.resolved.is_empty());
        assert_eq!(resolution.unavailable.len(), 1);
        assert!(
            resolution.unavailable[0]
                .reason
                .contains("no longer exists")
        );
    }
}
