//! NeoForge adapter — Prism Meta (`meta.prismlauncher.org/v1`,
//! package `net.neoforged`).
//!
//! - List: `GET {meta}/net.neoforged/index.json`, filtered by
//!   the `net.minecraft` requirement, newest first. NeoForge
//!   versions encode the game version in their first two
//!   components: `21.1.x` is Minecraft 1.21.1, `20.2.x` is 1.20.2,
//!   `21.4.x` is 1.21.4.
//! - Install: `GET {meta}/net.neoforged/{version}.json`
//!   (profile: main class, libraries with SHA-1/size, game
//!   arguments) **plus** the installer jar and installer
//!   tooling from the Meta's `mavenFiles` — the game launches
//!   through the ForgeWrapper (see `forgewrapper`), which runs
//!   the NeoForge installer's own code at first launch. The
//!   official standalone installer is never invoked. See
//!   `meta.rs` for the schema and what is (and is not) mapped.

use launcher_core::LoaderType;

use crate::error::Result;
use crate::http::Http;
use crate::model::LoaderVersion;

/// Prefix of NeoForge versions for a Minecraft version:
/// `1.21.1` → `21.1.`, `1.20.2` → `20.2.`, `1.21` → `21.0.`.
/// A malformed game version matches nothing.
pub fn version_prefix(mc_version: &str) -> Option<String> {
    let mut parts = mc_version.split('.');
    let _major = parts.next()?;
    let minor = parts.next()?;
    let patch = parts.next().unwrap_or("0");
    if parts.next().is_some() {
        return None;
    }
    if !minor.chars().all(|c| c.is_ascii_digit()) || !patch.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(format!("{minor}.{patch}."))
}

/// List NeoForge versions for a Minecraft version, newest first
/// (capped by the caller). The Meta index is the source of
/// truth; when it cannot be fetched (and there is no fresh
/// cache), listing fails honestly instead of inventing data.
pub async fn list_versions(
    http: &Http,
    meta_base: &str,
    mc_version: &str,
) -> Result<Vec<LoaderVersion>> {
    crate::meta::list_versions(http, meta_base, LoaderType::NeoForge, mc_version).await
}

/// Fetch and normalize the installable profile for a game +
/// NeoForge version from the Prism Meta.
pub async fn fetch_profile(
    http: &Http,
    meta_base: &str,
    mc_version: &str,
    loader_version: &str,
    allow_insecure: bool,
) -> Result<crate::LoaderProfile> {
    crate::meta::fetch_profile(
        http,
        meta_base,
        LoaderType::NeoForge,
        mc_version,
        loader_version,
        allow_insecure,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_prefix_derivation() {
        assert_eq!(version_prefix("1.21.1").as_deref(), Some("21.1."));
        assert_eq!(version_prefix("1.20.2").as_deref(), Some("20.2."));
        assert_eq!(version_prefix("1.21").as_deref(), Some("21.0."));
        assert_eq!(version_prefix("1.21.4").as_deref(), Some("21.4."));
        assert_eq!(version_prefix("x"), None);
        assert_eq!(version_prefix("1.21.1.2"), None);
    }
}
