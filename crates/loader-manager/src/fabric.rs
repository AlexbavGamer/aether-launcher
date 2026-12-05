//! Fabric adapter — the Fabric meta API
//! (`https://meta.fabricmc.net`).
//!
//! - List: `GET /v2/versions/loader/{mc}` — one entry per loader
//!   version, newest first, with `loader.version`,
//!   `loader.stable` and `launcherMeta.min_java_version`.
//! - Profile: `GET /v2/versions/loader/{mc}/{loader}/profile/json`
//!   — a version-JSON-shaped document with `inheritsFrom`,
//!   `mainClass` (KnotClient) and libraries carrying `name` +
//!   maven base `url` + `sha1`/`size`.
//!
//! A 404 for a game version means Fabric does not support it —
//! that is an empty list, not a network error.

use reqwest::StatusCode;
use serde::Deserialize;

use crate::error::{LoaderError, Result};
use crate::http::Http;
use crate::model::{LoaderProfile, LoaderVersion};
use crate::profile::parse_loader_profile;

#[derive(Debug, Deserialize)]
struct ListEntry {
    #[serde(default)]
    loader: LoaderEntry,
    #[serde(rename = "launcherMeta", default)]
    launcher_meta: Option<LauncherMeta>,
}

#[derive(Debug, Default, Deserialize)]
struct LoaderEntry {
    #[serde(default)]
    version: String,
    #[serde(default)]
    stable: bool,
}

#[derive(Debug, Deserialize)]
struct LauncherMeta {
    #[serde(rename = "min_java_version", default)]
    min_java_version: Option<u32>,
}

/// List Fabric loader versions for a Minecraft version, newest
/// first (capped by the caller).
pub async fn list_versions(
    http: &Http,
    base: &str,
    mc_version: &str,
) -> Result<Vec<LoaderVersion>> {
    let url = format!("{base}/v2/versions/loader/{mc_version}");
    let response = http.get(&url).await?;
    let status = response.status();
    if status == StatusCode::NOT_FOUND {
        return Ok(Vec::new());
    }
    let response = http.check_status(response, &url)?;
    let entries: Vec<ListEntry> = http.json(response, &url).await?;
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        if entry.loader.version.trim().is_empty() {
            continue;
        }
        out.push(LoaderVersion {
            version: entry.loader.version,
            stable: entry.loader.stable,
            recommended: false,
            min_java_version: entry.launcher_meta.and_then(|m| m.min_java_version),
        });
    }
    Ok(out)
}

/// Fetch and normalize the Fabric profile for a game + loader
/// version.
pub async fn fetch_profile(
    http: &Http,
    base: &str,
    mc_version: &str,
    loader_version: &str,
    allow_insecure: bool,
) -> Result<LoaderProfile> {
    let url = format!("{base}/v2/versions/loader/{mc_version}/{loader_version}/profile/json");
    let response = http.get(&url).await?;
    if response.status() == StatusCode::NOT_FOUND {
        return Err(LoaderError::NotFound(format!(
            "Fabric loader {loader_version} for Minecraft {mc_version} was not found"
        )));
    }
    let response = http.check_status(response, &url)?;
    let text = http.text(response, &url).await?;
    let profile = parse_loader_profile(&text, allow_insecure)?;
    if profile.inherits_from != mc_version {
        return Err(LoaderError::Validation(format!(
            "Fabric profile {} is for Minecraft {}, not {mc_version}",
            profile.id, profile.inherits_from
        )));
    }
    Ok(profile)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_fixture_parses() {
        let text = include_str!("../../../tests/fixtures/loaders/fabric-list-1.21.1.json");
        let entries: Vec<ListEntry> = serde_json::from_str(text).unwrap();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].loader.version, "0.20.1");
        assert!(entries[0].loader.stable);
        assert_eq!(
            entries[0].launcher_meta.as_ref().unwrap().min_java_version,
            Some(8)
        );
    }
}
