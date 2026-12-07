//! Forge/NeoForge via the Prism Meta (`meta.prismlauncher.org/v1`).
//!
//! The Prism Meta is a public, free metadata service that
//! publishes ready-made version data for Forge (`net.minecraftforge`)
//! and NeoForge (`net.neoforged`): a version index per package and
//! one version JSON per loader version. Stratus installs from it
//! the same way it installs Fabric/Quilt from their meta APIs:
//! download the version JSON, download each library it lists
//! (SHA-1/size verified), write the profile, validate, promote.
//!
//! The Meta document is **not** a game profile — see
//! `forgewrapper` for the full protocol. In short: its
//! `mainClass` is ForgeWrapper's launch class, its `libraries`
//! are the install classpath, and its `mavenFiles` are the
//! installer jar plus the installer tooling. Stratus downloads
//! both lists (hash/size verified) and launches the game
//! *through* the ForgeWrapper, which runs the Forge installer's
//! own code at first launch. The official standalone installer
//! (`SimpleInstaller --install-client`) is never invoked, and
//! there is no fallback to it: if the Meta is down or a version
//! is not listed there, the install fails honestly.
//!
//! Two shapes exist. **Modern (Minecraft 1.13+):** the Meta
//! document's `libraries` carry full `downloads.artifact`
//! entries and `mavenFiles` carries the installer files; the
//! installed profile's main class is the ForgeWrapper and the
//! game launches through it. **Classic (Minecraft 1.7–1.12):**
//! there is no `mavenFiles` and no `minecraftArguments`;
//! instead the document carries `+tweakers`, and the installed
//! profile's main class is the LaunchWrapper
//! (`net.minecraft.launchwrapper.Launch`), which the game
//! launches through with `--tweakClass <class>`. For 1.12.2
//! the `libraries` still carry full `downloads.artifact`
//! entries; for 1.7.10–1.8.9 they carry no `downloads` at all,
//! just `{"name": ..., "url": ...}` — the artifact is built
//! from the Maven base URL, exactly like the Fabric/Quilt
//! profile shape, and the installer verifies it through the
//! maven `.sha1` sidecar (or records the real hash — the Quilt
//! flow, D-7). The Meta's `libraries` are the complete set:
//! no extra FML libraries are needed (the real 1.12.2
//! document's 19 entries match the classic
//! official-installer version JSON library list exactly).
//! Versions older than 1.7 (1.6.4 and below) are not
//! supported: their launch path predates the tweakers scheme
//! and is out of scope.
//!
//! Schema (verified live against the real Meta on 2026-12-05;
//! the fixtures under `tests/fixtures/loaders/forge-meta-*` and
//! `neoforge-meta-*` are verbatim copies of those responses,
//! trimmed index included):
//!
//! - Index `GET {meta}/{package}/index.json`:
//!   `{formatVersion: 1, name, uid, versions: [{version,
//!   recommended?, releaseTime, requires: [{uid:
//!   "net.minecraft", equals: "<mc>"}], conflicts: [{uid}],
//!   sha256, type?}]}`. Newest first (releaseTime descending).
//!   Forge entries carry no `type`; NeoForge entries carry
//!   `type: "release" | "beta"`.
//! - Version `GET {meta}/{package}/{loader-version}.json`:
//!   `{uid, version, mainClass, minecraftArguments,
//!   requires: [{uid: "net.minecraft", equals: "<mc>"}],
//!   conflicts: [{uid}], libraries: [{name, downloads:
//!   {artifact: {sha1, size, url}}}], mavenFiles: [...]}`.
//!   The launch class is ForgeWrapper's
//!   (`io.github.zekerzhayard.forgewrapper.installer.Main`)
//!   for modern versions and LaunchWrapper's
//!   (`net.minecraft.launchwrapper.Launch`) for classic
//!   (pre-1.13) versions, which carry `+tweakers` instead of
//!   `minecraftArguments` and no `mavenFiles`. The libraries
//!   all carry SHA-1 and size and live on the official Mavens
//!   (`maven.minecraftforge.net`, `maven.neoforged.net`,
//!   `libraries.minecraft.net`) — except the ForgeWrapper jar
//!   itself, which lives on Prism's own file host
//!   (`files.prismlauncher.org`). Classic 1.7.10–1.8.9
//!   libraries carry no `downloads`: their `url` is the Maven
//!   base URL and the artifact path is derived from the
//!   coordinates.
//!
//! What is mapped, and what is deliberately not:
//!
//! - Libraries: every entry of `libraries`. Modern entries
//!   carry full `downloads.artifact` with SHA-1/size/URL;
//!   classic 1.7.10–1.8.9 entries carry no `downloads` and
//!   are normalized to the Maven base URL shape
//!   (`normalize_meta_library`), with unknown hash/size —
//!   the installer verifies them via the maven `.sha1`
//!   sidecar, like Quilt libraries.
//! - `mavenFiles`: every entry, normalized exactly like the
//!   libraries (SHA-1/size/URL validated, path derived from the
//!   coordinates) into `LoaderProfile::maven_files`. The first
//!   entry is always the installer jar (`...:installer`); the
//!   rest is the installer tooling. They are downloaded to the
//!   libraries directory but never added to the launch
//!   classpath — the ForgeWrapper loads them from disk at
//!   launch (see `forgewrapper`).
//! - `mainClass` and `minecraftArguments`: the argument string
//!   repeats the standard Vanilla game arguments
//!   (`--username`, `--version`, ...), which the Vanilla base
//!   already supplies — the profile keeps only the
//!   loader-specific arguments (`--launchTarget`, `--fml.*`),
//!   so the launch does not pass the same argument twice.
//!   This reproduces exactly the game arguments of the profile
//!   the official installer used to write (see the
//!   `forge-version-*.json` fixtures).
//! - `requires`: the `net.minecraft` requirement must equal
//!   the requested game version, or the version is rejected.
//! - `conflicts`: parsed and logged; they are enforced by the
//!   single-loader rule in `install_loader` (a second loader
//!   cannot be installed on an instance).
//! - Java requirement: the Meta publishes none — the game
//!   version's requirement governs, as before.
//! - `+tweakers`: read into `LoaderProfile::tweakers` and
//!   merged into the version JSON; the launch passes each
//!   one as `--tweakClass <class>`. Classic (pre-1.13)
//!   documents only — modern documents never carry it.
//! - Versions older than Minecraft 1.7 use an older launch
//!   path that predates the tweakers scheme and is out of
//!   scope. They fail honestly with `Unsupported` instead
//!   of installing something that cannot launch.
//!
//! If the Meta is down or a version is not listed there, the
//! install fails honestly (`Network` / `NotFound`); there is no
//! installer fallback and no data is invented.
//!
//! The Prism Meta is a third-party dependency: Stratus trusts it
//! for version data, but every library is still verified by
//! SHA-1/size against what the Meta itself publishes before it
//! is promoted.

use launcher_core::LoaderType;
use serde::Deserialize;

use crate::error::{LoaderError, Result};
use crate::http::Http;

/// Prism Meta base URL.
pub const PRISM_META_BASE: &str = "https://meta.prismlauncher.org/v1";
/// Prism Meta package for Forge.
pub const FORGE_PACKAGE: &str = "net.minecraftforge";
/// Prism Meta package for NeoForge.
pub const NEOFORGE_PACKAGE: &str = "net.neoforged";
/// Default Maven base URL for classic library entries without
/// one — the OneSix default base for libraries without a URL.
const DEFAULT_LIBRARIES_BASE: &str = "https://libraries.minecraft.net/";

/// Earliest Minecraft minor version the Meta install supports:
/// 1.7 — the LaunchWrapper/tweakers flow starts there. Older
/// versions (1.6.4 and below) use an older launch path that is
/// out of scope.
const MIN_SUPPORTED_MC_MINOR: u32 = 7;

/// Prism Meta package for a loader kind. Fabric/Quilt do not
/// come from the Prism Meta: `None`.
pub fn meta_package(kind: LoaderType) -> Option<&'static str> {
    match kind {
        LoaderType::Forge => Some(FORGE_PACKAGE),
        LoaderType::NeoForge => Some(NEOFORGE_PACKAGE),
        _ => None,
    }
}

/// Whether a Minecraft version is supported by the Meta install
/// flow (1.7 and newer). A malformed game version matches
/// nothing.
pub fn supports_meta_install(mc_version: &str) -> bool {
    let mut parts = mc_version.split('.');
    let Ok(major) = parts.next().unwrap_or("").parse::<u32>() else {
        return false;
    };
    let Ok(minor) = parts.next().unwrap_or("").parse::<u32>() else {
        return false;
    };
    major > 1 || (major == 1 && minor >= MIN_SUPPORTED_MC_MINOR)
}

/// Whether a Minecraft version uses the classic LaunchWrapper
/// flow (1.7–1.12): `+tweakers` in the Meta document, no
/// `mavenFiles`, no `minecraftArguments`. Modern versions
/// (1.13+) launch through the ForgeWrapper instead.
fn is_legacy_mc_version(mc_version: &str) -> bool {
    let mut parts = mc_version.split('.');
    let major = parts.next().unwrap_or("").parse::<u32>().unwrap_or(0);
    let minor = parts.next().unwrap_or("").parse::<u32>().unwrap_or(0);
    major == 1 && (7..13).contains(&minor)
}

#[derive(Debug, Deserialize)]
struct MetaIndex {
    #[serde(rename = "formatVersion", default)]
    format_version: u32,
    #[serde(default)]
    versions: Vec<MetaIndexEntry>,
}

#[derive(Debug, Deserialize)]
struct MetaIndexEntry {
    #[serde(default)]
    version: String,
    #[serde(default)]
    recommended: bool,
    #[serde(rename = "type", default)]
    release_type: Option<String>,
    #[serde(default)]
    requires: Vec<MetaRequirement>,
}

#[derive(Debug, Deserialize)]
struct MetaRequirement {
    #[serde(default)]
    uid: String,
    #[serde(default)]
    equals: String,
}

#[derive(Debug, Deserialize)]
struct MetaUid {
    #[serde(default)]
    uid: String,
}

/// A Prism Meta version document. Only the fields Stratus maps.
/// Unknown fields are ignored.
#[derive(Debug, Deserialize)]
struct MetaVersion {
    #[serde(default)]
    uid: String,
    #[serde(default)]
    version: String,
    #[serde(rename = "mainClass", default)]
    main_class: String,
    /// LaunchWrapper tweak classes (`+tweakers`, Forge
    /// pre-1.13). Absent in modern documents.
    #[serde(rename = "+tweakers", default)]
    tweakers: Vec<String>,
    #[serde(rename = "minecraftArguments", default)]
    minecraft_arguments: Option<String>,
    #[serde(default)]
    requires: Vec<MetaRequirement>,
    #[serde(default)]
    conflicts: Vec<MetaUid>,
    #[serde(default)]
    libraries: Vec<MetaLibrary>,
    /// Installer jar + installer tooling (see `forgewrapper`).
    #[serde(rename = "mavenFiles", default)]
    maven_files: Vec<MetaLibrary>,
}

/// One Meta library entry: Maven coordinates plus the
/// `downloads.artifact` the install downloads. Most artifacts
/// publish their Maven `path` (the authoritative location the
/// installer expects the file at — e.g. the `@zip` processor
/// inputs `net.neoforged:neoform:…@zip`); a few (the
/// ForgeWrapper jar, the installer jar) carry no `path`, and
/// for those the path is derived from the coordinates
/// (`normalize_meta_library`, `maven::maven_path`).
/// Classic documents (1.7.10–1.8.9) carry no `downloads` at
/// all: their entries are `{"name": ..., "url": ...}` and the
/// artifact is built from the Maven base URL (`url`,
/// defaulting to `https://libraries.minecraft.net/`, the
/// OneSix default base for libraries without a URL), with
/// unknown hash/size — the installer verifies it via the
/// maven `.sha1` sidecar, like Quilt libraries.
#[derive(Debug, Deserialize)]
struct MetaLibrary {
    #[serde(default)]
    name: String,
    #[serde(default)]
    downloads: Option<MetaLibraryDownloads>,
    /// Maven base URL for this artifact, only present in
    /// classic documents whose entries have no `downloads`.
    #[serde(default)]
    url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct MetaLibraryDownloads {
    #[serde(default)]
    artifact: Option<MetaArtifact>,
}

#[derive(Debug, Deserialize)]
struct MetaArtifact {
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    sha1: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    url: String,
}

/// List Forge/NeoForge versions for a Minecraft version, newest
/// first (the index is newest-first; the order is preserved).
/// The index is fetched on every refresh — it is large (the
/// Forge index is ~3.5 MB), but the caller caches the resulting
/// list on disk for an hour, like the other loaders.
pub async fn list_versions(
    http: &Http,
    meta_base: &str,
    kind: LoaderType,
    mc_version: &str,
) -> Result<Vec<crate::LoaderVersion>> {
    let Some(package) = meta_package(kind) else {
        return Err(LoaderError::Unsupported(format!(
            "{} does not come from the Prism Meta",
            kind.as_str()
        )));
    };
    let url = format!("{meta_base}/{package}/index.json");
    let response = http.get(&url).await?;
    let response = http.check_status(response, &url)?;
    let text = http.text(response, &url).await?;
    parse_index(&text, mc_version)
}

/// Parse a Meta index document, keeping only the versions for
/// this Minecraft version.
fn parse_index(text: &str, mc_version: &str) -> Result<Vec<crate::LoaderVersion>> {
    let index: MetaIndex =
        serde_json::from_str(text).map_err(|e| LoaderError::Parse(e.to_string()))?;
    if index.format_version != 1 {
        return Err(LoaderError::Parse(format!(
            "Prism Meta index has unsupported formatVersion {}",
            index.format_version
        )));
    }
    Ok(index
        .versions
        .into_iter()
        .filter(|entry| {
            entry
                .requires
                .iter()
                .any(|r| r.uid == "net.minecraft" && r.equals == mc_version)
        })
        .map(|entry| {
            // The Meta publishes no Java requirement; the game
            // version's requirement governs at install time.
            let stable = is_stable(&entry);
            crate::LoaderVersion {
                version: entry.version,
                recommended: entry.recommended,
                stable,
                min_java_version: None,
            }
        })
        .collect())
}

/// A version is stable unless the index marks it otherwise
/// (`type: "beta"` for NeoForge) or the version string says so.
/// Forge index entries carry no `type` and are releases.
fn is_stable(entry: &MetaIndexEntry) -> bool {
    if entry.version.contains("beta")
        || entry.version.contains("alpha")
        || entry.version.contains("snapshot")
    {
        return false;
    }
    matches!(entry.release_type.as_deref(), None | Some("release"))
}

/// Fetch and normalize the installable profile for a game +
/// loader version from the Prism Meta. A version missing from
/// the Meta is `NotFound`; a Meta that does not answer is
/// `Network` — both fail the install honestly, with no
/// installer fallback.
pub async fn fetch_profile(
    http: &Http,
    meta_base: &str,
    kind: LoaderType,
    mc_version: &str,
    loader_version: &str,
    allow_insecure: bool,
) -> Result<crate::LoaderProfile> {
    let Some(package) = meta_package(kind) else {
        return Err(LoaderError::Unsupported(format!(
            "{} does not come from the Prism Meta",
            kind.as_str()
        )));
    };
    if !supports_meta_install(mc_version) {
        return Err(LoaderError::Unsupported(format!(
            "{} {} for Minecraft {} cannot be installed from the Prism Meta: \
             the Meta install supports Minecraft 1.7 and newer",
            kind.as_str(),
            loader_version,
            mc_version
        )));
    }
    let url = format!("{meta_base}/{package}/{loader_version}.json");
    let response = http.get(&url).await?;
    let response = http.check_status(response, &url)?;
    let text = http.text(response, &url).await?;
    let meta: MetaVersion =
        serde_json::from_str(&text).map_err(|e| LoaderError::Parse(e.to_string()))?;
    to_profile(&meta, kind, mc_version, loader_version, allow_insecure)
}

/// Normalize a Meta version document into a loader profile.
/// The libraries are validated by `parse_loader_profile` (SHA-1
/// format, HTTPS URL, safe artifact path) exactly like the
/// Fabric/Quilt profiles.
fn to_profile(
    meta: &MetaVersion,
    kind: LoaderType,
    mc_version: &str,
    loader_version: &str,
    allow_insecure: bool,
) -> Result<crate::LoaderProfile> {
    let Some(package) = meta_package(kind) else {
        return Err(LoaderError::Unsupported(format!(
            "{} does not come from the Prism Meta",
            kind.as_str()
        )));
    };
    if meta.uid != package {
        return Err(LoaderError::Validation(format!(
            "Prism Meta version JSON is for package {}, expected {package}",
            meta.uid
        )));
    }
    if meta.version != loader_version {
        return Err(LoaderError::Validation(format!(
            "Prism Meta version JSON is for version {}, expected {loader_version}",
            meta.version
        )));
    }
    if !meta
        .requires
        .iter()
        .any(|r| r.uid == "net.minecraft" && r.equals == mc_version)
    {
        return Err(LoaderError::Validation(format!(
            "Prism Meta version {loader_version} is not for Minecraft {mc_version}"
        )));
    }
    if meta.main_class.trim().is_empty() {
        return Err(LoaderError::Validation(format!(
            "Prism Meta version {loader_version} has no mainClass"
        )));
    }
    // Classic (Minecraft 1.7–1.12) documents launch through
    // LaunchWrapper with `+tweakers`: they carry no
    // `minecraftArguments` and no `mavenFiles`, and both are
    // optional for them — the tweak classes are the launch
    // arguments. Modern documents carry both and the
    // ForgeWrapper flow needs them.
    let legacy = is_legacy_mc_version(mc_version);
    let minecraft_arguments = if legacy {
        if meta.main_class != crate::forgewrapper::LAUNCHWRAPPER_MAIN_CLASS {
            return Err(LoaderError::Validation(format!(
                "Prism Meta version {loader_version} for Minecraft {mc_version} has mainClass {}, expected the LaunchWrapper main class {}",
                meta.main_class,
                crate::forgewrapper::LAUNCHWRAPPER_MAIN_CLASS
            )));
        }
        if meta.tweakers.is_empty() {
            return Err(LoaderError::Validation(format!(
                "Prism Meta version {loader_version} for Minecraft {mc_version} has no +tweakers — the LaunchWrapper has nothing to launch"
            )));
        }
        None
    } else {
        Some(meta.minecraft_arguments.as_deref().ok_or_else(|| {
            LoaderError::Validation(format!(
                "Prism Meta version {loader_version} has no minecraftArguments"
            ))
        })?)
    };
    if meta.libraries.is_empty() {
        return Err(LoaderError::Validation(format!(
            "Prism Meta version {loader_version} has no libraries"
        )));
    }
    // The installer jar + tooling are mandatory for the modern
    // ForgeWrapper flow: without them the wrapper cannot
    // launch (it would throw "Unable to detect the forge
    // installer!"). A modern Meta document without
    // `mavenFiles` is rejected here, at fetch time, instead of
    // producing an install that only fails at launch. Classic
    // documents have no `mavenFiles` at all — there is no
    // installer jar to run.
    if !legacy && meta.maven_files.is_empty() {
        return Err(LoaderError::Validation(format!(
            "Prism Meta version {loader_version} has no mavenFiles (installer jar + installer tooling)"
        )));
    }
    // Conflicts are parsed (shape validated above) and logged;
    // the single-loader rule in `install_loader` enforces them.
    let conflict_uids: Vec<&str> = meta
        .conflicts
        .iter()
        .map(|c| c.uid.as_str())
        .filter(|uid| !uid.is_empty())
        .collect();
    if !conflict_uids.is_empty() {
        tracing::info!(version = %loader_version, conflicts = ?conflict_uids, "Prism Meta version conflicts");
    }
    // Classic documents carry no `minecraftArguments`: their
    // game arguments are the tweak classes, carried in
    // `+tweakers` below — the Vanilla base already supplies
    // the standard game arguments.
    let game_args = minecraft_arguments
        .map(filter_minecraft_arguments)
        .unwrap_or_default();
    let mut libraries = Vec::with_capacity(meta.libraries.len());
    for library in &meta.libraries {
        libraries.push(normalize_meta_library(library)?);
    }
    let profile_id = crate::profile_id(kind, mc_version, loader_version);
    // The installer files are normalized through the same
    // validation as the libraries (SHA-1/size/HTTPS/safe path)
    // by parsing them as a profile document — but they are kept
    // separate from `libraries`: they are not launch classpath.
    let maven_files = meta_files_as_libraries(
        &meta.maven_files,
        &profile_id,
        mc_version,
        &meta.main_class,
        allow_insecure,
    )?;
    let mut doc = serde_json::json!({
        "id": profile_id,
        "inheritsFrom": mc_version,
        "mainClass": meta.main_class,
        "arguments": {"game": game_args, "jvm": []},
        "libraries": libraries,
    });
    if legacy {
        doc["+tweakers"] = serde_json::json!(meta.tweakers);
    }
    let text = serde_json::to_string(&doc).map_err(|e| LoaderError::Parse(e.to_string()))?;
    let mut profile = crate::parse_loader_profile(&text, allow_insecure)?;
    profile.maven_files = maven_files;
    // The installer jar itself must be among the installer
    // files: a `mavenFiles` list of pure tooling leaves the
    // wrapper with nothing to detect. Classic documents have
    // no installer jar at all — there is nothing to check.
    if !legacy && crate::forgewrapper::installer_library(&profile).is_none() {
        return Err(LoaderError::Validation(format!(
            "Prism Meta version {loader_version} has mavenFiles but no installer jar entry"
        )));
    }
    Ok(profile)
}

/// Normalize the Meta's `mavenFiles` into `Library` entries
/// with the exact validation `parse_loader_profile` applies to
/// profile libraries: each entry is turned into the profile
/// document shape `normalize_meta_library` produces and parsed
/// back, so a bad hash, a non-HTTPS URL or an unsafe path is
/// rejected the same way. The installer jar is expected to be
/// the first entry (the Meta publishes it first); anything
/// without the `:installer` classifier is still accepted here —
/// the installer is located by coordinate at install time.
fn meta_files_as_libraries(
    files: &[MetaLibrary],
    profile_id: &str,
    mc_version: &str,
    main_class: &str,
    allow_insecure: bool,
) -> Result<Vec<metadata_parser::Library>> {
    let mut values = Vec::with_capacity(files.len());
    for file in files {
        values.push(normalize_meta_library(file)?);
    }
    let doc = serde_json::json!({
        "id": profile_id,
        "inheritsFrom": mc_version,
        "mainClass": main_class,
        "libraries": values,
    });
    let text = serde_json::to_string(&doc).map_err(|e| LoaderError::Parse(e.to_string()))?;
    let profile = crate::parse_loader_profile(&text, allow_insecure)?;
    Ok(profile.libraries)
}

/// Normalize one Meta library into the profile form
/// `parse_loader_profile` expects. The artifact's published
/// `path` wins when present — it is the authoritative Maven
/// path the installer expects (the `@zip` processor inputs
/// publish one, and deriving it from the coordinates would
/// produce the wrong location: `maven_path` used to turn
/// `net.neoforged:neoform:1.21.1-20240808.144430@zip` into
/// `…/1.21.1-20240808.144430@zip/neoform-…@zip.jar`, so the
/// installer failed at launch with "Input does not exist").
/// Only artifacts without a `path` (the ForgeWrapper jar, the
/// installer jar) fall back to the coordinates. The download
/// URL stays the one the Meta published. SHA-1/size/HTTPS/path
/// validation still happens in `parse_loader_profile`.
///
/// Classic documents (1.7.10–1.8.9) carry no `downloads` at
/// all: their entries are `{"name": ..., "url": ...}`. Those
/// are normalized to the Maven base URL shape
/// (`{"name", "url": base}`) — `parse_loader_profile` builds
/// the artifact from the base + coordinates, with unknown
/// hash/size, and the installer verifies it via the maven
/// `.sha1` sidecar (or records the real hash). The base is
/// the entry's `url` when present, else
/// `https://libraries.minecraft.net/` — the OneSix default
/// base for libraries without a URL. Note the `url` here is
/// the base, not the artifact URL: `normalize_library`
/// appends the Maven path itself, so passing the full URL
/// would duplicate the path.
fn normalize_meta_library(library: &MetaLibrary) -> Result<serde_json::Value> {
    let Some(downloads) = &library.downloads else {
        let base = library
            .url
            .as_deref()
            .map(str::trim)
            .filter(|url| !url.is_empty())
            .unwrap_or(DEFAULT_LIBRARIES_BASE);
        // The coordinates must still parse: the path is
        // derived from them by `parse_loader_profile`.
        if crate::maven::maven_path(&library.name).is_none() {
            return Err(LoaderError::Validation(format!(
                "Prism Meta library {} is not a Maven coordinate",
                library.name
            )));
        }
        return Ok(serde_json::json!({
            "name": library.name,
            "url": base,
        }));
    };
    let Some(artifact) = &downloads.artifact else {
        return Err(LoaderError::Validation(format!(
            "Prism Meta library {} has downloads but no artifact",
            library.name
        )));
    };
    let path = artifact
        .path
        .as_deref()
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(str::to_string)
        .or_else(|| crate::maven::maven_path(&library.name))
        .ok_or_else(|| {
            LoaderError::Validation(format!(
                "Prism Meta library {} is not a Maven coordinate",
                library.name
            ))
        })?;
    Ok(serde_json::json!({
        "name": library.name,
        "downloads": {"artifact": {"path": path, "sha1": artifact.sha1, "size": artifact.size, "url": artifact.url}},
    }))
}

/// Game arguments the Vanilla version already supplies
/// (`--username`, `--version`, ...). The Meta's
/// `minecraftArguments` string repeats them; the loader profile
/// keeps only the loader-specific arguments, so the launch does
/// not pass the same argument twice.
const VANILLA_GAME_ARGS: &[&str] = &[
    "--username",
    "--version",
    "--gameDir",
    "--assetsDir",
    "--assetIndex",
    "--uuid",
    "--accessToken",
    "--userType",
    "--versionType",
];

/// Split a Meta `minecraftArguments` string into game argument
/// tokens, dropping the standard Vanilla arguments (flag plus
/// its value) and keeping the loader-specific ones.
fn filter_minecraft_arguments(raw: &str) -> Vec<String> {
    let tokens: Vec<&str> = raw.split_whitespace().collect();
    let mut kept = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        let token = tokens[i];
        if VANILLA_GAME_ARGS.contains(&token) {
            // Skip the flag and its value (when present).
            i += 2;
        } else {
            kept.push(token.to_string());
            i += 1;
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;
    use metadata_parser::ArgumentValue;

    fn game_args_plain(profile: &crate::LoaderProfile) -> Vec<&str> {
        profile
            .arguments
            .game
            .iter()
            .map(|a| match a {
                ArgumentValue::Plain(s) => s.as_str(),
                _ => "<rule>",
            })
            .collect()
    }

    #[test]
    fn meta_packages() {
        assert_eq!(meta_package(LoaderType::Forge), Some("net.minecraftforge"));
        assert_eq!(meta_package(LoaderType::NeoForge), Some("net.neoforged"));
        assert_eq!(meta_package(LoaderType::Fabric), None);
        assert_eq!(meta_package(LoaderType::Quilt), None);
    }

    #[test]
    fn meta_install_gate_covers_1_7_and_newer_only() {
        assert!(supports_meta_install("1.7.10"));
        assert!(supports_meta_install("1.8.9"));
        assert!(supports_meta_install("1.12.2"));
        assert!(supports_meta_install("1.12"));
        assert!(supports_meta_install("1.13"));
        assert!(supports_meta_install("1.13.2"));
        assert!(supports_meta_install("1.20.1"));
        assert!(supports_meta_install("1.21.1"));
        assert!(supports_meta_install("2.0"));
        assert!(!supports_meta_install("1.6.4"));
        assert!(!supports_meta_install("1.6"));
        assert!(!supports_meta_install("x"));
        assert!(!supports_meta_install(""));
    }

    #[test]
    fn forge_index_fixture_filters_by_game_version() {
        let text = include_str!("../../../tests/fixtures/loaders/forge-meta-index.json");
        let list = parse_index(text, "1.20.1").unwrap();
        assert_eq!(
            list.iter().map(|v| v.version.as_str()).collect::<Vec<_>>(),
            vec!["47.4.28", "47.3.0", "47.2.0"],
            "newest first, only 1.20.1"
        );
        assert!(list[0].recommended, "47.4.28 is recommended");
        assert!(!list[2].recommended);
        assert!(list.iter().all(|v| v.stable));
        assert!(list.iter().all(|v| v.min_java_version.is_none()));

        let list_1211 = parse_index(text, "1.21.1").unwrap();
        assert_eq!(
            list_1211
                .iter()
                .map(|v| v.version.as_str())
                .collect::<Vec<_>>(),
            vec!["52.1.21", "52.1.20"]
        );
        assert!(parse_index(text, "1.19.4").unwrap().is_empty());
    }

    #[test]
    fn neoforge_index_fixture_marks_beta_unstable() {
        let text = include_str!("../../../tests/fixtures/loaders/neoforge-meta-index.json");
        let list = parse_index(text, "1.21.1").unwrap();
        assert_eq!(
            list.iter().map(|v| v.version.as_str()).collect::<Vec<_>>(),
            vec!["21.1.133", "21.1.130", "21.1.128"]
        );
        assert!(list.iter().all(|v| v.stable));
        let beta = parse_index(text, "26.3").unwrap();
        assert_eq!(beta.len(), 1);
        assert_eq!(beta[0].version, "26.3.0.75-beta");
        assert!(!beta[0].stable, "beta versions are not stable");
    }

    #[test]
    fn index_with_bad_format_version_is_rejected() {
        let text = r#"{"formatVersion": 2, "versions": []}"#;
        assert!(parse_index(text, "1.20.1").is_err());
        assert!(parse_index("not json", "1.20.1").is_err());
    }

    #[test]
    fn forge_meta_version_fixture_normalizes() {
        let text = include_str!("../../../tests/fixtures/loaders/forge-meta-47.2.0.json");
        let meta: MetaVersion = serde_json::from_str(text).unwrap();
        let profile = to_profile(&meta, LoaderType::Forge, "1.20.1", "47.2.0", false).unwrap();
        assert_eq!(profile.id, "1.20.1-forge-47.2.0");
        assert_eq!(profile.inherits_from, "1.20.1");
        assert_eq!(
            profile.main_class,
            "io.github.zekerzhayard.forgewrapper.installer.Main"
        );
        assert_eq!(profile.libraries.len(), 30);
        // Every library carries a real SHA-1 and size.
        for library in &profile.libraries {
            let artifact = library
                .downloads
                .as_ref()
                .and_then(|d| d.artifact.as_ref())
                .expect("meta library without artifact");
            assert_eq!(artifact.sha1.len(), 40, "library {}", library.name);
            assert!(artifact.size > 0, "library {}", library.name);
            assert!(
                artifact.url.starts_with("https://"),
                "library {}",
                library.name
            );
        }
        // The installer files come from `mavenFiles`, kept
        // separate from the launch libraries: the first entry is
        // the installer jar, every entry carries a real SHA-1
        // and size, and the installer path is the Maven path the
        // ForgeWrapper detector builds.
        assert_eq!(profile.maven_files.len(), 47);
        let installer = crate::forgewrapper::installer_library(&profile)
            .expect("no installer entry in mavenFiles");
        assert_eq!(
            installer.name,
            "net.minecraftforge:forge:1.20.1-47.2.0:installer"
        );
        let artifact = installer
            .downloads
            .as_ref()
            .and_then(|d| d.artifact.as_ref())
            .unwrap();
        assert_eq!(
            artifact.path,
            "net/minecraftforge/forge/1.20.1-47.2.0/forge-1.20.1-47.2.0-installer.jar"
        );
        assert_eq!(artifact.sha1.len(), 40);
        assert!(artifact.size > 0);
        for file in &profile.maven_files {
            let artifact = file
                .downloads
                .as_ref()
                .and_then(|d| d.artifact.as_ref())
                .expect("maven file without artifact");
            assert_eq!(artifact.sha1.len(), 40, "maven file {}", file.name);
            assert!(artifact.size > 0, "maven file {}", file.name);
            assert!(
                artifact.url.starts_with("https://"),
                "maven file {}",
                file.name
            );
        }
        // The `@zip` processor input (mcp_config) keeps the
        // Meta's published path verbatim — the path the
        // installer expects at launch. Deriving it from the
        // coordinates used to land the file at
        // `…/1.20.1-20230612.114412@zip/mcp_config-…@zip.jar`,
        // and the MCP_DATA processor failed with "Input does
        // not exist".
        let mcp_config = profile
            .maven_files
            .iter()
            .find(|f| f.name == "de.oceanlabs.mcp:mcp_config:1.20.1-20230612.114412@zip")
            .expect("mcp_config missing from mavenFiles");
        assert_eq!(
            mcp_config
                .downloads
                .as_ref()
                .and_then(|d| d.artifact.as_ref())
                .unwrap()
                .path,
            "de/oceanlabs/mcp/mcp_config/1.20.1-20230612.114412/mcp_config-1.20.1-20230612.114412.zip"
        );
        // The installer jar (mavenFiles) never leaks into the
        // libraries: nothing here is downloaded to be executed.
        assert!(
            profile.libraries.iter().all(|l| {
                l.downloads
                    .as_ref()
                    .and_then(|d| d.artifact.as_ref())
                    .map(|a| !a.url.contains("installer"))
                    .unwrap_or(true)
            }),
            "mavenFiles installer jar leaked into the profile"
        );
        // Game arguments match the profile the official installer
        // used to write (same tokens, same order).
        let installer_text =
            include_str!("../../../tests/fixtures/loaders/forge-version-1.20.1-47.2.0.json");
        let installer = crate::parse_loader_profile(installer_text, false).unwrap();
        assert_eq!(game_args_plain(&profile), game_args_plain(&installer));
        // No JVM arguments: the Meta publishes none.
        assert!(profile.arguments.jvm.is_empty());
    }

    #[test]
    fn neoforge_meta_version_fixture_normalizes() {
        let text = include_str!("../../../tests/fixtures/loaders/neoforge-meta-21.1.133.json");
        let meta: MetaVersion = serde_json::from_str(text).unwrap();
        let profile = to_profile(&meta, LoaderType::NeoForge, "1.21.1", "21.1.133", false).unwrap();
        assert_eq!(profile.id, "neoforge-21.1.133");
        assert_eq!(profile.inherits_from, "1.21.1");
        assert_eq!(
            profile.main_class,
            "io.github.zekerzhayard.forgewrapper.installer.Main"
        );
        assert_eq!(profile.libraries.len(), 45);
        for library in &profile.libraries {
            let artifact = library
                .downloads
                .as_ref()
                .and_then(|d| d.artifact.as_ref())
                .expect("meta library without artifact");
            assert_eq!(artifact.sha1.len(), 40, "library {}", library.name);
            assert!(artifact.size > 0, "library {}", library.name);
        }
        // Installer files from `mavenFiles`: the installer jar
        // first, tooling after it — none of them on the launch
        // classpath (they live in `maven_files`).
        assert_eq!(profile.maven_files.len(), 86);
        let installer = crate::forgewrapper::installer_library(&profile)
            .expect("no installer entry in mavenFiles");
        assert_eq!(installer.name, "net.neoforged:neoforge:21.1.133:installer");
        let artifact = installer
            .downloads
            .as_ref()
            .and_then(|d| d.artifact.as_ref())
            .unwrap();
        assert_eq!(
            artifact.path,
            "net/neoforged/neoforge/21.1.133/neoforge-21.1.133-installer.jar"
        );
        assert_eq!(artifact.sha1, "d95c93887af2897a31c628dc9ea065ee1e880c0e");
        assert_eq!(artifact.size, 6886674);
        assert!(
            profile
                .maven_files
                .iter()
                .any(|f| f.name == "net.neoforged.installertools:installertools:2.1.2"),
            "installertools missing from mavenFiles"
        );
        // The `@zip` processor input (neoform) keeps the Meta's
        // published path verbatim — the path the installer
        // expects at launch. Deriving it from the coordinates
        // used to land the file at
        // `…/1.21.1-20240808.144430@zip/neoform-…@zip.jar`, and
        // the MCP_DATA processor failed with "Input does not
        // exist".
        let neoform = profile
            .maven_files
            .iter()
            .find(|f| f.name == "net.neoforged:neoform:1.21.1-20240808.144430@zip")
            .expect("neoform missing from mavenFiles");
        let neoform_artifact = neoform
            .downloads
            .as_ref()
            .and_then(|d| d.artifact.as_ref())
            .unwrap();
        assert_eq!(
            neoform_artifact.path,
            "net/neoforged/neoform/1.21.1-20240808.144430/neoform-1.21.1-20240808.144430.zip"
        );
        assert_eq!(
            neoform_artifact.sha1,
            "811e2bd86fa2cda2812e5e8e51d718ea8bd6d3f4"
        );
        assert_eq!(neoform_artifact.size, 1683830);
        let installer_text =
            include_str!("../../../tests/fixtures/loaders/neoforge-version-21.1.133.json");
        let installer = crate::parse_loader_profile(installer_text, false).unwrap();
        assert_eq!(game_args_plain(&profile), game_args_plain(&installer));
    }

    #[test]
    fn neoforge_meta_21_1_266_fixture_normalizes() {
        // The real Meta document for the version behind the live
        // report: launching ATM10 (NeoForge 21.1.266, 1.21.1)
        // failed with `IllegalStateException: Duplicate key
        // .../gson-2.10.1.jar` — the profile repeats eight
        // libraries Vanilla 1.21.1 already lists, so the merge
        // (`merge_into_version`) must collapse them.
        let text = include_str!("../../../tests/fixtures/loaders/neoforge-meta-21.1.266.json");
        let meta: MetaVersion = serde_json::from_str(text).unwrap();
        let profile = to_profile(&meta, LoaderType::NeoForge, "1.21.1", "21.1.266", false).unwrap();
        assert_eq!(profile.id, "neoforge-21.1.266");
        assert_eq!(profile.inherits_from, "1.21.1");
        assert_eq!(
            profile.main_class,
            "io.github.zekerzhayard.forgewrapper.installer.Main"
        );
        assert_eq!(profile.libraries.len(), 45);
        // The eight libraries Vanilla 1.21.1 also lists — the
        // exact overlap behind the duplicate-key launch failure.
        for name in [
            "com.google.code.gson:gson:2.10.1",
            "com.google.guava:failureaccess:1.0.1",
            "com.google.guava:guava:32.1.2-jre",
            "com.mojang:logging:1.2.7",
            "commons-io:commons-io:2.15.1",
            "net.sf.jopt-simple:jopt-simple:5.0.4",
            "org.apache.commons:commons-lang3:3.14.0",
            "org.slf4j:slf4j-api:2.0.9",
        ] {
            assert!(
                profile.libraries.iter().any(|l| l.name == name),
                "{name} missing from the NeoForge 21.1.266 profile"
            );
        }
        // Installer files from `mavenFiles`, kept separate from
        // the launch libraries.
        assert_eq!(profile.maven_files.len(), 68);
        let installer = crate::forgewrapper::installer_library(&profile)
            .expect("no installer entry in mavenFiles");
        assert_eq!(installer.name, "net.neoforged:neoforge:21.1.266:installer");
    }

    #[test]
    fn meta_version_for_the_wrong_game_is_rejected() {
        let text = include_str!("../../../tests/fixtures/loaders/forge-meta-47.2.0.json");
        let meta: MetaVersion = serde_json::from_str(text).unwrap();
        let err = to_profile(&meta, LoaderType::Forge, "1.21.1", "47.2.0", false).unwrap_err();
        assert!(matches!(err, LoaderError::Validation(_)), "{err}");
    }

    #[test]
    fn meta_version_with_wrong_uid_or_version_is_rejected() {
        let text = include_str!("../../../tests/fixtures/loaders/forge-meta-47.2.0.json");
        let mut meta: MetaVersion = serde_json::from_str(text).unwrap();
        meta.uid = "net.neoforged".to_string();
        assert!(to_profile(&meta, LoaderType::Forge, "1.20.1", "47.2.0", false).is_err());
        let mut meta: MetaVersion = serde_json::from_str(text).unwrap();
        meta.version = "47.3.0".to_string();
        assert!(to_profile(&meta, LoaderType::Forge, "1.20.1", "47.2.0", false).is_err());
    }

    #[test]
    fn meta_version_without_maven_files_is_rejected() {
        // A Meta document without `mavenFiles` would produce an
        // install the ForgeWrapper cannot launch ("Unable to
        // detect the forge installer!") — reject it at fetch time.
        let text = include_str!("../../../tests/fixtures/loaders/forge-meta-47.2.0.json");
        let mut value: serde_json::Value = serde_json::from_str(text).unwrap();
        value.as_object_mut().unwrap().remove("mavenFiles");
        let meta: MetaVersion = serde_json::from_value(value).unwrap();
        let err = to_profile(&meta, LoaderType::Forge, "1.20.1", "47.2.0", false).unwrap_err();
        assert!(matches!(err, LoaderError::Validation(_)), "{err}");
        assert!(err.to_string().contains("mavenFiles"), "{err}");
    }

    #[test]
    fn meta_version_without_installer_entry_is_rejected() {
        // `mavenFiles` without the installer jar is just as
        // unusable: the wrapper has nothing to detect.
        let text = include_str!("../../../tests/fixtures/loaders/neoforge-meta-21.1.133.json");
        let mut value: serde_json::Value = serde_json::from_str(text).unwrap();
        let files = value["mavenFiles"].as_array_mut().unwrap();
        files.retain(|f| !f["name"].as_str().unwrap_or("").ends_with(":installer"));
        let meta: MetaVersion = serde_json::from_value(value).unwrap();
        let err = to_profile(&meta, LoaderType::NeoForge, "1.21.1", "21.1.133", false).unwrap_err();
        assert!(matches!(err, LoaderError::Validation(_)), "{err}");
        assert!(err.to_string().contains("installer"), "{err}");
    }

    #[test]
    fn meta_version_without_arguments_is_rejected() {
        let text = include_str!("../../../tests/fixtures/loaders/forge-meta-47.2.0.json");
        let mut value: serde_json::Value = serde_json::from_str(text).unwrap();
        value.as_object_mut().unwrap().remove("minecraftArguments");
        let meta: MetaVersion = serde_json::from_value(value).unwrap();
        assert!(to_profile(&meta, LoaderType::Forge, "1.20.1", "47.2.0", false).is_err());
    }

    #[test]
    fn meta_library_without_downloads_falls_back_to_the_maven_base_url() {
        // The classic 1.7.10–1.8.9 shape: no `downloads`, just
        // `{"name", "url"}` — the artifact is built from the
        // Maven base URL, exactly like a Fabric/Quilt entry.
        // The `url` is the base: `parse_loader_profile`
        // appends the Maven path itself.
        let library = MetaLibrary {
            name: "net.minecraft:launchwrapper:1.12".to_string(),
            downloads: None,
            url: None,
        };
        let value = normalize_meta_library(&library).unwrap();
        assert_eq!(
            value["name"].as_str().unwrap(),
            "net.minecraft:launchwrapper:1.12"
        );
        assert_eq!(
            value["url"].as_str().unwrap(),
            "https://libraries.minecraft.net/"
        );
        // An explicit `url` wins over the default base.
        let library = MetaLibrary {
            name: "net.minecraftforge:forge:1.7.10-10.13.4.1614-1.7.10:universal".to_string(),
            downloads: None,
            url: Some("https://maven.minecraftforge.net/".to_string()),
        };
        let value = normalize_meta_library(&library).unwrap();
        assert_eq!(
            value["url"].as_str().unwrap(),
            "https://maven.minecraftforge.net/"
        );
        // A non-coordinate still fails.
        let library = MetaLibrary {
            name: "not-a-coordinate".to_string(),
            downloads: None,
            url: None,
        };
        assert!(normalize_meta_library(&library).is_err());
        // `downloads` without an artifact still fails.
        let library = MetaLibrary {
            name: "org.ow2.asm:asm:9.5".to_string(),
            downloads: Some(MetaLibraryDownloads { artifact: None }),
            url: None,
        };
        assert!(normalize_meta_library(&library).is_err());
        // A non-coordinate with downloads still fails.
        let library = MetaLibrary {
            name: "not-a-coordinate".to_string(),
            downloads: Some(MetaLibraryDownloads {
                artifact: Some(MetaArtifact {
                    path: None,
                    sha1: "a".repeat(40),
                    size: 1,
                    url: "https://example.com/a.jar".to_string(),
                }),
            }),
            url: None,
        };
        assert!(normalize_meta_library(&library).is_err());
    }

    #[test]
    fn meta_library_uses_the_published_path_when_present() {
        // The real NeoForge 21.1.133 entry, verbatim: the
        // published `path` is the Maven path the installer
        // expects, and it wins over any derivation.
        let library = MetaLibrary {
            name: "net.neoforged:neoform:1.21.1-20240808.144430@zip".to_string(),
            downloads: Some(MetaLibraryDownloads {
                artifact: Some(MetaArtifact {
                    path: Some(
                        "net/neoforged/neoform/1.21.1-20240808.144430/neoform-1.21.1-20240808.144430.zip"
                            .to_string(),
                    ),
                    sha1: "811e2bd86fa2cda2812e5e8e51d718ea8bd6d3f4".to_string(),
                    size: 1683830,
                    url: "https://maven.neoforged.net/releases/net/neoforged/neoform/1.21.1-20240808.144430/neoform-1.21.1-20240808.144430.zip".to_string(),
                }),
            }),
            url: None,
        };
        let value = normalize_meta_library(&library).unwrap();
        assert_eq!(
            value["downloads"]["artifact"]["path"].as_str().unwrap(),
            "net/neoforged/neoform/1.21.1-20240808.144430/neoform-1.21.1-20240808.144430.zip"
        );
        // The same entry without a published `path` falls back
        // to the coordinates — and the `@zip` derivation must
        // still land on the same path, not on the old
        // `…@zip/…@zip.jar` location.
        let library = MetaLibrary {
            name: "net.neoforged:neoform:1.21.1-20240808.144430@zip".to_string(),
            downloads: Some(MetaLibraryDownloads {
                artifact: Some(MetaArtifact {
                    path: None,
                    sha1: "811e2bd86fa2cda2812e5e8e51d718ea8bd6d3f4".to_string(),
                    size: 1683830,
                    url: "https://maven.neoforged.net/releases/net/neoforged/neoform/1.21.1-20240808.144430/neoform-1.21.1-20240808.144430.zip".to_string(),
                }),
            }),
            url: None,
        };
        let value = normalize_meta_library(&library).unwrap();
        assert_eq!(
            value["downloads"]["artifact"]["path"].as_str().unwrap(),
            "net/neoforged/neoform/1.21.1-20240808.144430/neoform-1.21.1-20240808.144430.zip"
        );
        // An empty published path is treated as absent.
        let library = MetaLibrary {
            name: "net.neoforged:neoform:1.21.1-20240808.144430@zip".to_string(),
            downloads: Some(MetaLibraryDownloads {
                artifact: Some(MetaArtifact {
                    path: Some("   ".to_string()),
                    sha1: "811e2bd86fa2cda2812e5e8e51d718ea8bd6d3f4".to_string(),
                    size: 1683830,
                    url: "https://maven.neoforged.net/releases/net/neoforged/neoform/1.21.1-20240808.144430/neoform-1.21.1-20240808.144430.zip".to_string(),
                }),
            }),
            url: None,
        };
        let value = normalize_meta_library(&library).unwrap();
        assert_eq!(
            value["downloads"]["artifact"]["path"].as_str().unwrap(),
            "net/neoforged/neoform/1.21.1-20240808.144430/neoform-1.21.1-20240808.144430.zip"
        );
    }

    #[test]
    fn minecraft_arguments_filter_keeps_only_loader_args() {
        let args = filter_minecraft_arguments(
            "--username ${auth_player_name} --version ${version_name} \
             --gameDir ${game_directory} --launchTarget forgeclient \
             --fml.forgeVersion 47.2.0 --uuid ${auth_uuid} --accessToken x",
        );
        assert_eq!(
            args,
            vec![
                "--launchTarget",
                "forgeclient",
                "--fml.forgeVersion",
                "47.2.0"
            ]
        );
        assert!(filter_minecraft_arguments("").is_empty());
    }

    #[test]
    fn forge_meta_1_12_2_fixture_normalizes() {
        // Verbatim copy of the live Prism Meta response for
        // Forge 14.23.5.2860 (1.12.2): LaunchWrapper + tweakers,
        // 19 libraries with full `downloads.artifact`, no
        // `mavenFiles`, no `minecraftArguments`.
        let text = include_str!("../../../tests/fixtures/loaders/forge-meta-14.23.5.2860.json");
        let meta: MetaVersion = serde_json::from_str(text).unwrap();
        let profile =
            to_profile(&meta, LoaderType::Forge, "1.12.2", "14.23.5.2860", false).unwrap();
        assert_eq!(profile.id, "1.12.2-forge-14.23.5.2860");
        assert_eq!(
            profile.main_class,
            crate::forgewrapper::LAUNCHWRAPPER_MAIN_CLASS
        );
        assert_eq!(
            profile.tweakers,
            vec!["net.minecraftforge.fml.common.launcher.FMLTweaker"]
        );
        assert!(
            profile.arguments.game.is_empty(),
            "classic profiles carry no game arguments — the tweak classes are the launch arguments"
        );
        assert_eq!(profile.libraries.len(), 19);
        assert!(profile.maven_files.is_empty());
        for library in &profile.libraries {
            let artifact = library
                .downloads
                .as_ref()
                .unwrap()
                .artifact
                .as_ref()
                .unwrap();
            assert_eq!(artifact.sha1.len(), 40, "{}", library.name);
            assert!(artifact.size > 0, "{}", library.name);
            assert!(artifact.url.starts_with("https://"), "{}", library.name);
        }
        let forge = profile
            .libraries
            .iter()
            .find(|l| l.name == "net.minecraftforge:forge:1.12.2-14.23.5.2860:universal")
            .unwrap();
        let artifact = forge.downloads.as_ref().unwrap().artifact.as_ref().unwrap();
        assert_eq!(
            artifact.path,
            "net/minecraftforge/forge/1.12.2-14.23.5.2860/forge-1.12.2-14.23.5.2860-universal.jar"
        );
    }

    #[test]
    fn forge_meta_1_7_10_fixture_normalizes() {
        // Verbatim copy of the live Prism Meta response for
        // Forge 10.13.4.1614 (1.7.10): LaunchWrapper + tweakers,
        // 17 libraries with NO `downloads` — just `{"name",
        // "url"}` — no `mavenFiles`, no `minecraftArguments`.
        let text = include_str!("../../../tests/fixtures/loaders/forge-meta-10.13.4.1614.json");
        let meta: MetaVersion = serde_json::from_str(text).unwrap();
        let profile =
            to_profile(&meta, LoaderType::Forge, "1.7.10", "10.13.4.1614", false).unwrap();
        assert_eq!(profile.id, "1.7.10-forge-10.13.4.1614");
        assert_eq!(
            profile.main_class,
            crate::forgewrapper::LAUNCHWRAPPER_MAIN_CLASS
        );
        assert_eq!(
            profile.tweakers,
            vec!["cpw.mods.fml.common.launcher.FMLTweaker"]
        );
        assert!(profile.arguments.game.is_empty());
        assert_eq!(profile.libraries.len(), 17);
        assert!(profile.maven_files.is_empty());
        // No library publishes a hash or a size: the installer
        // verifies them via the maven `.sha1` sidecar.
        for library in &profile.libraries {
            let artifact = library
                .downloads
                .as_ref()
                .unwrap()
                .artifact
                .as_ref()
                .unwrap();
            assert!(artifact.sha1.is_empty(), "{}", library.name);
            assert_eq!(artifact.size, 0, "{}", library.name);
            assert!(artifact.url.starts_with("https://"), "{}", library.name);
        }
        let forge = profile
            .libraries
            .iter()
            .find(|l| l.name == "net.minecraftforge:forge:1.7.10-10.13.4.1614-1.7.10:universal")
            .unwrap();
        let artifact = forge.downloads.as_ref().unwrap().artifact.as_ref().unwrap();
        assert_eq!(
            artifact.path,
            "net/minecraftforge/forge/1.7.10-10.13.4.1614-1.7.10/forge-1.7.10-10.13.4.1614-1.7.10-universal.jar"
        );
        assert_eq!(
            artifact.url,
            "https://maven.minecraftforge.net/net/minecraftforge/forge/1.7.10-10.13.4.1614-1.7.10/forge-1.7.10-10.13.4.1614-1.7.10-universal.jar"
        );
        // A library with no `url` falls back to the OneSix
        // default base, libraries.minecraft.net.
        let launchwrapper = profile
            .libraries
            .iter()
            .find(|l| l.name == "net.minecraft:launchwrapper:1.12")
            .unwrap();
        let artifact = launchwrapper
            .downloads
            .as_ref()
            .unwrap()
            .artifact
            .as_ref()
            .unwrap();
        assert_eq!(
            artifact.path,
            "net/minecraft/launchwrapper/1.12/launchwrapper-1.12.jar"
        );
        assert_eq!(
            artifact.url,
            "https://libraries.minecraft.net/net/minecraft/launchwrapper/1.12/launchwrapper-1.12.jar"
        );
    }

    #[test]
    fn forge_meta_1_8_9_fixture_normalizes() {
        // Same classic shape as 1.7.10 (no downloads, no
        // `mavenFiles`) — the 1.8–1.11 versions take the same
        // path as 1.7.10/1.12.2.
        let text = include_str!("../../../tests/fixtures/loaders/forge-meta-11.15.1.2318.json");
        let meta: MetaVersion = serde_json::from_str(text).unwrap();
        let profile = to_profile(&meta, LoaderType::Forge, "1.8.9", "11.15.1.2318", false).unwrap();
        assert_eq!(profile.id, "1.8.9-forge-11.15.1.2318");
        assert_eq!(
            profile.main_class,
            crate::forgewrapper::LAUNCHWRAPPER_MAIN_CLASS
        );
        assert_eq!(
            profile.tweakers,
            vec!["net.minecraftforge.fml.common.launcher.FMLTweaker"]
        );
        assert_eq!(profile.libraries.len(), 18);
        assert!(profile.maven_files.is_empty());
    }

    #[test]
    fn legacy_meta_without_tweakers_is_rejected() {
        let text = include_str!("../../../tests/fixtures/loaders/forge-meta-14.23.5.2860.json");
        let mut value: serde_json::Value = serde_json::from_str(text).unwrap();
        value.as_object_mut().unwrap().remove("+tweakers");
        let meta: MetaVersion = serde_json::from_value(value).unwrap();
        let err =
            to_profile(&meta, LoaderType::Forge, "1.12.2", "14.23.5.2860", false).unwrap_err();
        assert!(matches!(err, LoaderError::Validation(_)), "{err}");
        assert!(err.to_string().contains("+tweakers"), "{err}");
    }

    #[test]
    fn legacy_meta_with_wrong_main_class_is_rejected() {
        let text = include_str!("../../../tests/fixtures/loaders/forge-meta-14.23.5.2860.json");
        let mut value: serde_json::Value = serde_json::from_str(text).unwrap();
        value["mainClass"] =
            serde_json::json!("io.github.zekerzhayard.forgewrapper.installer.Main");
        let meta: MetaVersion = serde_json::from_value(value).unwrap();
        let err =
            to_profile(&meta, LoaderType::Forge, "1.12.2", "14.23.5.2860", false).unwrap_err();
        assert!(matches!(err, LoaderError::Validation(_)), "{err}");
        assert!(err.to_string().contains("LaunchWrapper"), "{err}");
    }
}
