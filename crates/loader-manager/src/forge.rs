//! Forge adapter — Prism Meta (`meta.prismlauncher.org/v1`,
//! package `net.minecraftforge`).
//!
//! - List: `GET {meta}/net.minecraftforge/index.json`,
//!   filtered by the `net.minecraft` requirement, newest first.
//! - Install: `GET {meta}/net.minecraftforge/{version}.json`
//!   (profile: main class, libraries with SHA-1/size, game
//!   arguments) **plus** the installer jar and installer
//!   tooling from the Meta's `mavenFiles` — the game launches
//!   through the ForgeWrapper (see `forgewrapper`), which runs
//!   the Forge installer's own code at first launch. The
//!   official standalone installer is never invoked. See
//!   `meta.rs` for the schema and what is (and is not) mapped.
//!   For Minecraft 1.7–1.12 the classic flow applies instead:
//!   no `mavenFiles`, no installer jar — the profile's main
//!   class is the LaunchWrapper and the game launches through
//!   it with `--tweakClass` (see `meta.rs`).
//!
//! A Forge version is written `{mc}-{forge}`, e.g. `47.2.0` for
//! Minecraft `1.20.1` (full coordinate `1.20.1-47.2.0`).

use launcher_core::LoaderType;

use crate::error::Result;
use crate::http::Http;
use crate::model::LoaderVersion;

/// List Forge versions for a Minecraft version, newest first
/// (capped by the caller). The Meta index is the source of
/// truth; when it cannot be fetched (and there is no fresh
/// cache), listing fails honestly instead of inventing data.
pub async fn list_versions(
    http: &Http,
    meta_base: &str,
    mc_version: &str,
) -> Result<Vec<LoaderVersion>> {
    crate::meta::list_versions(http, meta_base, LoaderType::Forge, mc_version).await
}

/// Fetch and normalize the installable profile for a game +
/// Forge version from the Prism Meta.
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
        LoaderType::Forge,
        mc_version,
        loader_version,
        allow_insecure,
    )
    .await
}
