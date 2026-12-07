//! Parsing of modpack manifests (docs/06).
//!
//! Formats are parsed from their own public specs — nothing is
//! copied from another launcher:
//!
//! - **Modrinth (`.mrpack`)** — `modrinth.index.json` with
//!   `formatVersion: 1`, `game: "minecraft"`, `versionId`,
//!   `dependencies` (`minecraft`,
//!   `fabric-loader` / `quilt-loader` / `forge` / `neoforge`),
//!   `files[]` (`path`, `hashes.sha1`, `downloads[]`,
//!   `fileSize`, `env`) and an `overrides/` directory.
//! - **CurseForge (export ZIP)** — `manifest.json` with
//!   `manifestType: "minecraftModpack"`, `minecraft.version`,
//!   `minecraft.modLoaders[]` (`id` like `forge-47.2.0`),
//!   `files[]` (`projectID`, `fileID`, `required`) and an
//!   `overrides` directory, plus `modlist.html` (a human-readable
//!   list of the mods, parsed best-effort for display only).
//! - **ATLauncher** — `Configs.json` from the ATLauncher
//!   download server (`download.nodecdn.net/containers/atl`),
//!   with `minecraft`, `loader` (`type` + `metadata.version`)
//!   and `mods[]` (relative `url`, `md5`, `filesize`,
//!   `type: "mods"`). The pack's configs ship as a separate
//!   `Configs.zip` (see `parse_atlauncher_configs`).
//! - **FTB (modpacks.ch / feed-the-beast.com)** — the version
//!   manifest from `api.feed-the-beast.com/v1/modpacks`, with
//!   `targets[]` (`minecraft` + `modloader`) and `files[]`
//!   (`path`, `name`, `url`, `sha1`, `size`, `serveronly`).
//! - **Technic (Solder)** — the build object from a Solder
//!   server (`/api/modpack/{slug}/{version}`), with
//!   `minecraft`, `forge` and `mods[]` (per-mod ZIP `url` +
//!   `md5` + `filesize`). Each mod ZIP is extracted into the
//!   game directory at install time.
//!
//! No `unwrap()` on external data: every field is validated and
//! every failure names the offending field.

use launcher_core::{Loader, LoaderType, is_valid_game_version};
use serde::{Deserialize, Serialize};

use crate::error::{ModpackError, Result};

/// One file a manifest references (a mod JAR, a config, …).
/// `ModpackFileRef` is the *reference*; resolving it to a
/// download URL happens in `resolve.rs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModpackFileRef {
    /// Path inside the instance's `.minecraft` directory, e.g.
    /// `mods/jei-19.2.0.0.jar`. Always uses `/` separators and
    /// never escapes the game directory.
    pub path: String,
    /// Expected SHA-1 hex digest, when the manifest provides one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha1: Option<String>,
    /// Expected MD5 hex digest, when the manifest provides one
    /// *instead* of a SHA-1 (ATLauncher and Technic publish MD5
    /// only). Verified at download time like the SHA-1; see the
    /// installer. A file with neither hash is installed
    /// unverified (D-7).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub md5: Option<String>,
    /// Expected size in bytes, when the manifest provides one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// Direct download URL, when the manifest provides one
    /// (Modrinth).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// CurseForge project id, when the manifest references the
    /// file that way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<u64>,
    /// CurseForge file id, when the manifest references the file
    /// that way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_id: Option<u64>,
    /// `false` for optional files (CurseForge `required: false`
    /// or Modrinth `env.client: "optional"`).
    #[serde(default = "default_required")]
    pub required: bool,
    /// `true` when the file was installed without any upstream
    /// hash verification (D-7): no SHA-1 in the manifest or from
    /// the provider, and no `.sha1` sidecar. The recorded `sha1`
    /// is then only the hash of the downloaded bytes, *not* a
    /// verified upstream hash — the record must not present it
    /// as one. `false` (the default, omitted when serializing)
    /// means the file's hash was verified against an upstream
    /// source. Set at download time, not at manifest parse time.
    #[serde(default, skip_serializing_if = "is_false")]
    pub unverified: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn default_required() -> bool {
    true
}

/// A parsed modpack manifest: everything the importer needs
/// before it touches the network or the instance directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedModpack {
    /// Which format the manifest came from.
    pub format: ModpackFormat,
    pub name: String,
    /// Version label of the pack, when the manifest has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub game_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loader: Option<Loader>,
    /// Files the manifest references.
    #[serde(default)]
    pub files: Vec<ModpackFileRef>,
    /// Directory inside the ZIP whose contents are copied over
    /// the instance's `.minecraft` directory (default
    /// `overrides`).
    pub overrides_dir: String,
    /// Mod names from `modlist.html`, for display only
    /// (CurseForge exports). Never used for resolution.
    #[serde(default)]
    pub modlist_names: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModpackFormat {
    Modrinth,
    CurseForge,
    ATLauncher,
    FTB,
    Technic,
}

impl ModpackFormat {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Modrinth => "modrinth",
            Self::CurseForge => "curseforge",
            Self::ATLauncher => "atlauncher",
            Self::FTB => "ftb",
            Self::Technic => "technic",
        }
    }
}

/// Parse a Modrinth index or CurseForge manifest from a modpack ZIP.
/// The format is detected from the document itself: a Modrinth
/// index has `formatVersion` + `dependencies`, a CurseForge
/// manifest has `manifestType: "minecraftModpack"`.
pub fn parse_manifest(text: &str) -> Result<ParsedModpack> {
    let value: serde_json::Value = serde_json::from_str(text)
        .map_err(|e| ModpackError::Manifest(format!("modpack manifest is not valid JSON: {e}")))?;
    let obj = value.as_object().ok_or_else(|| {
        ModpackError::Manifest("modpack manifest must be a JSON object".to_string())
    })?;
    if obj
        .get("manifestType")
        .and_then(|v| v.as_str())
        .is_some_and(|t| t == "minecraftModpack")
    {
        parse_curseforge_manifest(obj)
    } else if obj.contains_key("formatVersion") || obj.contains_key("dependencies") {
        parse_modrinth_manifest(obj)
    } else {
        Err(ModpackError::Manifest(
            "archive manifest is neither a Modrinth index (formatVersion + dependencies) \
             nor a CurseForge manifest (manifestType \"minecraftModpack\")"
                .to_string(),
        ))
    }
}

// ----------------------------------------------------------------
// Modrinth
// ----------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct ModrinthManifest {
    #[serde(rename = "formatVersion")]
    format_version: u32,
    #[serde(default)]
    game: Option<String>,
    name: String,
    #[serde(default, rename = "versionId", alias = "version")]
    version: Option<String>,
    #[serde(default)]
    dependencies: ModrinthDependencies,
    #[serde(default)]
    files: Vec<ModrinthFile>,
    #[serde(default = "default_overrides")]
    overrides: String,
}

#[derive(Debug, Default, Deserialize)]
struct ModrinthDependencies {
    #[serde(default)]
    minecraft: Option<String>,
    #[serde(default, rename = "fabric-loader")]
    fabric_loader: Option<String>,
    #[serde(default, rename = "quilt-loader")]
    quilt_loader: Option<String>,
    #[serde(default)]
    forge: Option<String>,
    #[serde(default)]
    neoforge: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ModrinthFile {
    path: String,
    #[serde(default)]
    env: ModrinthFileEnvironment,
    #[serde(default)]
    hashes: ModrinthHashes,
    #[serde(default)]
    downloads: Vec<String>,
    #[serde(default, rename = "fileSize")]
    file_size: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
struct ModrinthFileEnvironment {
    #[serde(default)]
    client: Option<ModrinthEnvironment>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
enum ModrinthEnvironment {
    Required,
    Optional,
    Unsupported,
}

#[derive(Debug, Default, Deserialize)]
struct ModrinthHashes {
    #[serde(default)]
    sha1: Option<String>,
    // Parsed but not used: the importer verifies with SHA-1
    // only (docs/06); keeping the field means a manifest that
    // carries only a SHA-512 is still parsed, not rejected.
    #[serde(default)]
    #[allow(dead_code)]
    sha512: Option<String>,
}

fn default_overrides() -> String {
    "overrides".to_string()
}

fn parse_modrinth_manifest(
    obj: &serde_json::Map<String, serde_json::Value>,
) -> Result<ParsedModpack> {
    let manifest: ModrinthManifest = serde_json::from_value(serde_json::Value::Object(obj.clone()))
        .map_err(|e| ModpackError::Manifest(format!("invalid Modrinth index: {e}")))?;
    if manifest.format_version != 1 {
        return Err(ModpackError::Unsupported(format!(
            "Modrinth index formatVersion {} is not supported (expected 1)",
            manifest.format_version
        )));
    }
    if manifest
        .game
        .as_deref()
        .is_some_and(|game| game != "minecraft")
    {
        return Err(ModpackError::Unsupported(format!(
            "Modrinth index game '{}' is not supported (expected minecraft)",
            manifest.game.as_deref().unwrap_or_default()
        )));
    }
    let name = manifest.name.trim().to_string();
    if name.is_empty() {
        return Err(ModpackError::Manifest(
            "Modrinth index has an empty name".to_string(),
        ));
    }
    let game_version = manifest
        .dependencies
        .minecraft
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_string();
    if !is_valid_game_version(&game_version) {
        return Err(ModpackError::Manifest(format!(
            "Modrinth index has no valid minecraft dependency version: '{game_version}'"
        )));
    }
    let loader = modrinth_loader(&manifest.dependencies)?;
    let mut files = Vec::with_capacity(manifest.files.len());
    for file in manifest.files {
        let required = match file.env.client.unwrap_or(ModrinthEnvironment::Required) {
            ModrinthEnvironment::Required => true,
            ModrinthEnvironment::Optional => false,
            ModrinthEnvironment::Unsupported => continue,
        };
        let path = validate_relative_path(&file.path).ok_or_else(|| {
            ModpackError::Manifest(format!(
                "Modrinth index file has an unsafe path: '{}'",
                file.path
            ))
        })?;
        files.push(ModpackFileRef {
            path,
            sha1: file.hashes.sha1.filter(|s| is_sha1(s)),
            md5: None,
            size: file.file_size,
            url: file.downloads.into_iter().next(),
            project_id: None,
            file_id: None,
            required,
            // Not installed yet: verification is decided at
            // download time (D-7).
            unverified: false,
        });
    }
    Ok(ParsedModpack {
        format: ModpackFormat::Modrinth,
        name,
        version: manifest.version,
        game_version,
        loader,
        files,
        overrides_dir: manifest.overrides,
        modlist_names: Vec::new(),
    })
}

fn modrinth_loader(deps: &ModrinthDependencies) -> Result<Option<Loader>> {
    let mut found: Vec<(LoaderType, &str)> = Vec::new();
    if let Some(v) = &deps.fabric_loader {
        found.push((LoaderType::Fabric, v.as_str()));
    }
    if let Some(v) = &deps.quilt_loader {
        found.push((LoaderType::Quilt, v.as_str()));
    }
    if let Some(v) = &deps.forge {
        found.push((LoaderType::Forge, v.as_str()));
    }
    if let Some(v) = &deps.neoforge {
        found.push((LoaderType::NeoForge, v.as_str()));
    }
    if found.len() > 1 {
        return Err(ModpackError::Manifest(
            "Modrinth index lists more than one loader".to_string(),
        ));
    }
    match found.into_iter().next() {
        Some((kind, version)) => {
            let version = version.trim().to_string();
            if version.is_empty() {
                return Err(ModpackError::Manifest(
                    "Modrinth index has an empty loader version".to_string(),
                ));
            }
            Ok(Some(Loader { kind, version }))
        }
        None => Ok(None),
    }
}

// ----------------------------------------------------------------
// CurseForge
// ----------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct CurseForgeManifest {
    #[serde(rename = "manifestType")]
    manifest_type: String,
    #[serde(rename = "manifestVersion")]
    manifest_version: u32,
    name: String,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    minecraft: CurseForgeMinecraft,
    #[serde(default)]
    files: Vec<CurseForgeFile>,
    #[serde(default = "default_overrides")]
    overrides: String,
}

#[derive(Debug, Default, Deserialize)]
struct CurseForgeMinecraft {
    #[serde(default)]
    version: Option<String>,
    #[serde(default, rename = "modLoaders")]
    mod_loaders: Vec<CurseForgeModLoader>,
}

#[derive(Debug, Deserialize)]
struct CurseForgeModLoader {
    id: String,
    #[serde(default)]
    primary: bool,
}

#[derive(Debug, Deserialize)]
struct CurseForgeFile {
    #[serde(rename = "projectID")]
    project_id: u64,
    #[serde(rename = "fileID")]
    file_id: u64,
    #[serde(default = "default_required")]
    required: bool,
}

fn parse_curseforge_manifest(
    obj: &serde_json::Map<String, serde_json::Value>,
) -> Result<ParsedModpack> {
    let manifest: CurseForgeManifest =
        serde_json::from_value(serde_json::Value::Object(obj.clone()))
            .map_err(|e| ModpackError::Manifest(format!("invalid CurseForge manifest: {e}")))?;
    if manifest.manifest_type != "minecraftModpack" {
        return Err(ModpackError::Manifest(format!(
            "unsupported CurseForge manifestType: '{}'",
            manifest.manifest_type
        )));
    }
    if manifest.manifest_version != 1 {
        return Err(ModpackError::Unsupported(format!(
            "CurseForge manifestVersion {} is not supported (expected 1)",
            manifest.manifest_version
        )));
    }
    let name = manifest.name.trim().to_string();
    if name.is_empty() {
        return Err(ModpackError::Manifest(
            "CurseForge manifest has an empty name".to_string(),
        ));
    }
    let game_version = manifest
        .minecraft
        .version
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_string();
    if !is_valid_game_version(&game_version) {
        return Err(ModpackError::Manifest(format!(
            "CurseForge manifest has no valid minecraft version: '{game_version}'"
        )));
    }
    let loader = curseforge_loader(&manifest.minecraft.mod_loaders)?;
    // CurseForge manifests do not carry file paths: the path is
    // known only after the file is resolved through the API
    // (which returns the file name). Resolution fills `path`
    // later; until then the reference is kept by project/file id
    // with a placeholder path that `resolve.rs` replaces.
    let files = manifest
        .files
        .iter()
        .map(|f| ModpackFileRef {
            path: format!("mods/curseforge-{}-{}.jar", f.project_id, f.file_id),
            sha1: None,
            md5: None,
            size: None,
            url: None,
            project_id: Some(f.project_id),
            file_id: Some(f.file_id),
            required: f.required,
            // Not installed yet: verification is decided at
            // download time (D-7).
            unverified: false,
        })
        .collect();
    Ok(ParsedModpack {
        format: ModpackFormat::CurseForge,
        name,
        version: manifest.version,
        game_version,
        loader,
        files,
        overrides_dir: manifest.overrides,
        modlist_names: Vec::new(),
    })
}

/// Parse a CurseForge loader id such as `forge-47.2.0`,
/// `neoforge-21.1.133`, `fabric-0.16.9` or `quilt-0.27.1`.
/// The primary loader wins; with several primaries (invalid)
/// the first one wins and the manifest is still accepted.
pub fn parse_curseforge_loader_id(id: &str) -> Option<Loader> {
    let id = id.trim();
    for (prefix, kind) in [
        ("forge-", LoaderType::Forge),
        ("neoforge-", LoaderType::NeoForge),
        ("fabric-", LoaderType::Fabric),
        ("quilt-", LoaderType::Quilt),
    ] {
        if let Some(version) = id.strip_prefix(prefix) {
            let version = version.trim();
            if !version.is_empty() {
                return Some(Loader {
                    kind,
                    version: version.to_string(),
                });
            }
        }
    }
    None
}

fn curseforge_loader(loaders: &[CurseForgeModLoader]) -> Result<Option<Loader>> {
    if loaders.is_empty() {
        return Ok(None);
    }
    let primary = loaders.iter().find(|l| l.primary).or(loaders.first());
    let Some(primary) = primary else {
        return Ok(None);
    };
    match parse_curseforge_loader_id(&primary.id) {
        Some(loader) => Ok(Some(loader)),
        None => Err(ModpackError::Manifest(format!(
            "CurseForge manifest has an unknown mod loader id: '{}'",
            primary.id
        ))),
    }
}

/// Parse `modlist.html` (CurseForge export) best-effort: the
/// file lists one `<li><a href="...">Mod Name</a></li>` per mod.
/// Only used for display — resolution never trusts it. Returns
/// an empty list when the HTML is missing or unparseable.
pub fn parse_modlist_html(html: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut rest = html;
    while let Some(a_start) = rest.find("<a ") {
        let after_a = &rest[a_start..];
        let Some(tag_end) = after_a.find('>') else {
            break;
        };
        let content = &after_a[tag_end + 1..];
        let Some(close) = content.find("</a>") else {
            break;
        };
        let name = content[..close].trim();
        if !name.is_empty() && !name.contains('<') {
            names.push(name.to_string());
        }
        rest = &content[close + 4..];
    }
    names
}

/// Validate a `/`-separated relative path from a manifest or a
/// ZIP entry: no absolute paths, no `..`, no empty segments, no
/// NUL, no Windows drive. Returns the normalized path, or
/// `None` when unsafe.
pub fn validate_relative_path(path: &str) -> Option<String> {
    let normalized = path.replace('\\', "/");
    if normalized.is_empty()
        || normalized.starts_with('/')
        || normalized.contains('\0')
        || normalized
            .split('/')
            .any(|seg| seg.is_empty() || seg == ".." || seg == ".")
    {
        return None;
    }
    // Windows drive letter (`C:/...` or `C:...`).
    let bytes = normalized.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return None;
    }
    Some(normalized)
}

fn is_sha1(value: &str) -> bool {
    value.len() == 40 && value.chars().all(|c| c.is_ascii_hexdigit())
}

fn is_md5(value: &str) -> bool {
    value.len() == 32 && value.chars().all(|c| c.is_ascii_hexdigit())
}

/// Map a loader name (`forge`, `neoforge`, `fabric`,
/// `quilt`) + version to a `Loader`; anything else (or an
/// empty version) is not a loader Stratus can install.
fn loader_from_name(name: &str, version: &str) -> Option<Loader> {
    let kind = match name.trim().to_ascii_lowercase().as_str() {
        "forge" => LoaderType::Forge,
        "neoforge" => LoaderType::NeoForge,
        "fabric" => LoaderType::Fabric,
        "quilt" => LoaderType::Quilt,
        _ => return None,
    };
    let version = version.trim();
    if version.is_empty() {
        return None;
    }
    Some(Loader {
        kind,
        version: version.to_string(),
    })
}

// ----------------------------------------------------------------
// ATLauncher
// ----------------------------------------------------------------

/// Base of the ATLauncher file download server. Mod `url`s in
/// `Configs.json` are relative to this base; the same base
/// serves the per-version `Configs.zip`.
pub const ATLAUNCHER_DOWNLOAD_BASE: &str = "https://download.nodecdn.net/containers/atl";

#[derive(Debug, Deserialize)]
struct ATLauncherConfigs {
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    minecraft: Option<String>,
    #[serde(default)]
    loader: Option<ATLauncherLoader>,
    #[serde(default)]
    mods: Vec<ATLauncherMod>,
    #[serde(default)]
    configs: Option<ATLauncherConfigsArchive>,
}

#[derive(Debug, Deserialize)]
struct ATLauncherLoader {
    #[serde(default, rename = "type")]
    loader_type: Option<String>,
    #[serde(default)]
    metadata: Option<ATLauncherLoaderMetadata>,
}

#[derive(Debug, Deserialize)]
struct ATLauncherLoaderMetadata {
    #[serde(default)]
    version: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ATLauncherMod {
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    file: Option<String>,
    #[serde(default)]
    download: Option<String>,
    #[serde(default)]
    md5: Option<String>,
    #[serde(default)]
    filesize: Option<u64>,
    #[serde(default, rename = "type")]
    mod_type: Option<String>,
    #[serde(default)]
    client: Option<bool>,
    #[serde(default)]
    optional: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct ATLauncherConfigsArchive {
    #[serde(default)]
    filesize: Option<u64>,
    #[serde(default)]
    sha1: Option<String>,
}

/// Parse an ATLauncher `Configs.json` (one pack version) into
/// the install manifest, plus the `Configs.zip` archive to
/// extract over the game directory (when the manifest carries
/// its `configs` hash/size). `display_name` comes from the pack
/// object — `Configs.json` carries no pack name.
///
/// Rules (verified against the live ResonantRise 5.0.0-pre.3
/// `Configs.json`):
/// - mods with `client: false` are server-only and skipped;
/// - only `type: "mods"` entries become files (the `extract`
///   entries are config-switcher presets, not mods; their
///   content ships in `Configs.zip` instead);
/// - `download: "server"` resolves the relative `url` against
///   the ATLauncher download server, `"direct"` uses the URL
///   as-is when it is absolute https, anything else (notably
///   `"browser"`) has no downloadable URL and the file is
///   recorded unavailable at resolve time;
/// - hashes are MD5 only.
pub fn parse_atlauncher_configs(
    text: &str,
    safe_name: &str,
    display_name: &str,
) -> Result<(ParsedModpack, Option<crate::model::InstallArchive>)> {
    let configs: ATLauncherConfigs = serde_json::from_str(text)
        .map_err(|e| ModpackError::Manifest(format!("invalid ATLauncher Configs.json: {e}")))?;
    let game_version = configs
        .minecraft
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_string();
    if !is_valid_game_version(&game_version) {
        return Err(ModpackError::Manifest(format!(
            "ATLauncher Configs.json has no valid minecraft version: '{game_version}'"
        )));
    }
    let loader = configs.loader.as_ref().and_then(|l| {
        let kind = l.loader_type.as_deref()?;
        let version = l.metadata.as_ref()?.version.as_deref()?;
        loader_from_name(kind, version)
    });
    let mut files = Vec::new();
    for m in &configs.mods {
        if m.client == Some(false) {
            continue;
        }
        if m.mod_type.as_deref().unwrap_or("mods") != "mods" {
            // `extract` entries are config-switcher presets.
            continue;
        }
        let Some(file_name) = m.file.as_deref().filter(|f| !f.trim().is_empty()) else {
            continue;
        };
        let path = match validate_relative_path(&format!("mods/{file_name}")) {
            Some(p) => p,
            None => continue,
        };
        let url = match m.download.as_deref().unwrap_or("server") {
            "server" => m.url.as_deref().map(|u| {
                let u = u.trim_start_matches('/');
                format!("{ATLAUNCHER_DOWNLOAD_BASE}/{u}")
            }),
            "direct" => m
                .url
                .as_deref()
                .filter(|u| u.starts_with("https://"))
                .map(str::to_string),
            _ => None,
        };
        files.push(ModpackFileRef {
            path,
            sha1: None,
            md5: m.md5.clone().filter(|s| is_md5(s)),
            size: m.filesize,
            url,
            project_id: None,
            file_id: None,
            required: !m.optional.unwrap_or(false),
            unverified: false,
        });
    }
    let version = configs
        .version
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string);
    let overrides_archive = configs.configs.and_then(|c| {
        let version = version.clone()?;
        let sha1 = c.sha1.filter(|s| is_sha1(s))?;
        Some(crate::model::InstallArchive {
            url: format!(
                "{ATLAUNCHER_DOWNLOAD_BASE}/packs/{safe_name}/versions/{version}/Configs.zip"
            ),
            sha1: Some(sha1),
            size: c.filesize,
        })
    });
    Ok((
        ParsedModpack {
            format: ModpackFormat::ATLauncher,
            name: display_name.to_string(),
            version,
            game_version,
            loader,
            files,
            overrides_dir: String::new(),
            modlist_names: Vec::new(),
        },
        overrides_archive,
    ))
}

// ----------------------------------------------------------------
// FTB
// ----------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct FTBVersionManifest {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    targets: Vec<FTBTarget>,
    #[serde(default)]
    files: Vec<FTBFile>,
}

#[derive(Debug, Deserialize)]
struct FTBTarget {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default, rename = "type")]
    target_type: Option<String>,
}

#[derive(Debug, Deserialize)]
struct FTBFile {
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    sha1: Option<String>,
    #[serde(default)]
    size: Option<u64>,
    #[serde(default)]
    serveronly: Option<bool>,
    #[serde(default)]
    optional: Option<bool>,
}

/// Parse an FTB version manifest (from
/// `api.feed-the-beast.com/v1/modpacks`) into the install
/// manifest. `pack_name` comes from the pack object (the
/// version manifest's `name` is the *version* label, e.g.
/// `2.0.4`). Targets give the Minecraft version and the
/// loader; files carry a `./`-prefixed game-relative path,
/// a direct URL and a SHA-1. Server-only files are skipped.
pub fn parse_ftb_version(text: &str, pack_name: &str) -> Result<ParsedModpack> {
    let manifest: FTBVersionManifest = serde_json::from_str(text)
        .map_err(|e| ModpackError::Manifest(format!("invalid FTB version manifest: {e}")))?;
    let game_version = manifest
        .targets
        .iter()
        .find(|t| {
            t.target_type.as_deref() == Some("game") && t.name.as_deref() == Some("minecraft")
        })
        .and_then(|t| t.version.clone())
        .unwrap_or_default();
    let game_version = game_version.trim().to_string();
    if !is_valid_game_version(&game_version) {
        return Err(ModpackError::Manifest(format!(
            "FTB version manifest has no valid minecraft target: '{game_version}'"
        )));
    }
    let loader = manifest
        .targets
        .iter()
        .find(|t| t.target_type.as_deref() == Some("modloader"))
        .and_then(|t| {
            loader_from_name(
                t.name.as_deref().unwrap_or(""),
                t.version.as_deref().unwrap_or(""),
            )
        });
    let mut files = Vec::new();
    for f in &manifest.files {
        if f.serveronly == Some(true) {
            continue;
        }
        let Some(name) = f.name.as_deref().filter(|n| !n.trim().is_empty()) else {
            continue;
        };
        let dir = f
            .path
            .as_deref()
            .unwrap_or("")
            .trim_start_matches("./")
            .trim_matches('/');
        let joined = if dir.is_empty() {
            name.to_string()
        } else {
            format!("{dir}/{name}")
        };
        let path = match validate_relative_path(&joined) {
            Some(p) => p,
            None => continue,
        };
        files.push(ModpackFileRef {
            path,
            sha1: f.sha1.clone().filter(|s| is_sha1(s)),
            md5: None,
            size: f.size,
            url: f.url.clone().filter(|u| u.starts_with("https://")),
            project_id: None,
            file_id: None,
            required: !f.optional.unwrap_or(false),
            unverified: false,
        });
    }
    Ok(ParsedModpack {
        format: ModpackFormat::FTB,
        name: pack_name.to_string(),
        version: manifest.name.filter(|v| !v.trim().is_empty()),
        game_version,
        loader,
        files,
        overrides_dir: String::new(),
        modlist_names: Vec::new(),
    })
}

// ----------------------------------------------------------------
// Technic (Solder)
// ----------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct TechnicBuild {
    #[serde(default)]
    minecraft: Option<String>,
    #[serde(default)]
    forge: Option<String>,
    #[serde(default)]
    mods: Vec<TechnicMod>,
}

#[derive(Debug, Deserialize)]
struct TechnicMod {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    md5: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    filesize: Option<u64>,
}

/// Parse a Technic Solder build object
/// (`/api/modpack/{slug}/{version}`) into the install manifest.
/// The loader comes from the build's `forge` field when
/// present, otherwise from the version of the mod named
/// exactly `forge`; that mod is never installed as a file
/// (it *is* the loader, installed through Stratus's Forge
/// installer). Each remaining mod is a ZIP downloaded to
/// `mods/` and extracted into the game directory at install
/// time. Hashes are MD5 only.
pub fn parse_technic_build(text: &str, pack_name: &str, version: &str) -> Result<ParsedModpack> {
    let build: TechnicBuild = serde_json::from_str(text)
        .map_err(|e| ModpackError::Manifest(format!("invalid Technic Solder build: {e}")))?;
    let game_version = build.minecraft.as_deref().unwrap_or("").trim().to_string();
    if !is_valid_game_version(&game_version) {
        return Err(ModpackError::Manifest(format!(
            "Technic Solder build has no valid minecraft version: '{game_version}'"
        )));
    }
    let forge_mod_version = build
        .mods
        .iter()
        .find(|m| {
            m.name
                .as_deref()
                .is_some_and(|n| n.eq_ignore_ascii_case("forge"))
        })
        .and_then(|m| m.version.clone());
    let loader = build
        .forge
        .as_deref()
        .and_then(|v| loader_from_name("forge", v))
        .or_else(|| {
            forge_mod_version
                .as_deref()
                .and_then(|v| loader_from_name("forge", v))
        });
    let mut files = Vec::new();
    for m in &build.mods {
        if m.name
            .as_deref()
            .is_some_and(|n| n.eq_ignore_ascii_case("forge"))
        {
            continue;
        }
        let Some(name) = m.name.as_deref().filter(|n| !n.trim().is_empty()) else {
            continue;
        };
        let path = match validate_relative_path(&format!("mods/{name}")) {
            Some(p) => p,
            None => continue,
        };
        files.push(ModpackFileRef {
            path,
            sha1: None,
            md5: m.md5.clone().filter(|s| is_md5(s)),
            size: m.filesize,
            url: m.url.clone().filter(|u| u.starts_with("https://")),
            project_id: None,
            file_id: None,
            required: true,
            unverified: false,
        });
    }
    Ok(ParsedModpack {
        format: ModpackFormat::Technic,
        name: pack_name.to_string(),
        version: Some(version.to_string()),
        game_version,
        loader,
        files,
        overrides_dir: String::new(),
        modlist_names: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MRPACK_MANIFEST: &str = r#"{
        "formatVersion": 1,
        "game": "minecraft",
        "versionId": "1.4.0",
        "name": "Test Pack",
        "summary": "A test pack",
        "files": [
            {"path": "mods/jei.jar", "hashes": {"sha1": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "sha512": "bb"}, "env": {"client": "required", "server": "optional"}, "downloads": ["https://cdn.modrinth.com/data/jei.jar"], "fileSize": 1234},
            {"path": "mods/optional.jar", "hashes": {"sha1": "cccccccccccccccccccccccccccccccccccccccc"}, "env": {"client": "optional"}, "downloads": ["https://cdn.modrinth.com/data/optional.jar"], "fileSize": 42},
            {"path": "../server-only.jar", "env": {"client": "unsupported"}}
        ],
        "dependencies": {"minecraft": "1.21.1", "fabric-loader": "0.16.9"}
    }"#;

    const CF_MANIFEST: &str = r#"{
        "minecraft": {"version": "1.20.1", "modLoaders": [{"id": "forge-47.2.0", "primary": true}]},
        "manifestType": "minecraftModpack",
        "manifestVersion": 1,
        "name": "CF Pack",
        "version": "2.0.0",
        "author": "someone",
        "files": [
            {"projectID": 238222, "fileID": 4122343, "required": true},
            {"projectID": 123456, "fileID": 654321, "required": false}
        ],
        "overrides": "overrides"
    }"#;

    #[test]
    fn parses_modrinth_manifest() {
        let parsed = parse_manifest(MRPACK_MANIFEST).expect("valid .mrpack manifest");
        assert_eq!(parsed.format, ModpackFormat::Modrinth);
        assert_eq!(parsed.name, "Test Pack");
        assert_eq!(parsed.game_version, "1.21.1");
        assert_eq!(
            parsed.loader,
            Some(Loader {
                kind: LoaderType::Fabric,
                version: "0.16.9".to_string()
            })
        );
        assert_eq!(parsed.files.len(), 2);
        assert_eq!(parsed.version.as_deref(), Some("1.4.0"));
        assert_eq!(parsed.files[0].path, "mods/jei.jar");
        assert!(parsed.files[0].required);
        assert_eq!(
            parsed.files[0].url.as_deref(),
            Some("https://cdn.modrinth.com/data/jei.jar")
        );
        assert_eq!(parsed.files[0].size, Some(1234));
        assert_eq!(parsed.files[1].path, "mods/optional.jar");
        assert!(!parsed.files[1].required);
    }

    #[test]
    fn parses_curseforge_manifest() {
        let parsed = parse_manifest(CF_MANIFEST).expect("valid CF manifest");
        assert_eq!(parsed.format, ModpackFormat::CurseForge);
        assert_eq!(parsed.name, "CF Pack");
        assert_eq!(parsed.game_version, "1.20.1");
        assert_eq!(
            parsed.loader,
            Some(Loader {
                kind: LoaderType::Forge,
                version: "47.2.0".to_string()
            })
        );
        assert_eq!(parsed.files.len(), 2);
        assert_eq!(parsed.files[0].project_id, Some(238222));
        assert_eq!(parsed.files[0].file_id, Some(4122343));
        assert!(!parsed.files[1].required);
    }

    #[test]
    fn rejects_unknown_manifest() {
        assert!(parse_manifest(r#"{"name": "x"}"#).is_err());
        assert!(parse_manifest("not json").is_err());
    }

    #[test]
    fn rejects_multiple_loaders() {
        let manifest = MRPACK_MANIFEST.replace(
            "\"fabric-loader\": \"0.16.9\"",
            "\"fabric-loader\": \"0.16.9\", \"forge\": \"47.2.0\"",
        );
        assert!(parse_manifest(&manifest).is_err());
    }

    #[test]
    fn rejects_unsafe_manifest_paths() {
        let manifest = MRPACK_MANIFEST.replace("mods/jei.jar", "../evil.jar");
        assert!(parse_manifest(&manifest).is_err());
    }

    #[test]
    fn curseforge_loader_ids() {
        assert_eq!(
            parse_curseforge_loader_id("forge-47.2.0"),
            Some(Loader {
                kind: LoaderType::Forge,
                version: "47.2.0".to_string()
            })
        );
        assert_eq!(
            parse_curseforge_loader_id("neoforge-21.1.133"),
            Some(Loader {
                kind: LoaderType::NeoForge,
                version: "21.1.133".to_string()
            })
        );
        assert_eq!(parse_curseforge_loader_id("mystery-1.0"), None);
    }

    #[test]
    fn modlist_html_names() {
        let html = "<ul><li><a href=\"https://example.com/a\">Just Enough Items</a></li>\
            <li><a href=\"https://example.com/b\">AppleCore</a></li></ul>";
        assert_eq!(
            parse_modlist_html(html),
            vec!["Just Enough Items", "AppleCore"]
        );
        assert!(parse_modlist_html("no links here").is_empty());
    }

    #[test]
    fn relative_path_validation() {
        assert_eq!(
            validate_relative_path("mods/jei.jar"),
            Some("mods/jei.jar".to_string())
        );
        assert_eq!(validate_relative_path("../evil"), None);
        assert_eq!(validate_relative_path("/absolute"), None);
        assert_eq!(validate_relative_path("C:/evil"), None);
        assert_eq!(validate_relative_path("mods//dup"), None);
        assert_eq!(validate_relative_path(""), None);
    }

    // Fixtures mirror the live shapes (field names and values
    // taken from real responses fetched 2026-12-06); the data
    // itself is invented for the test.
    const ATL_CONFIGS: &str = r#"{
        "version": "5.0.0-pre.3",
        "minecraft": "1.12.2",
        "memory": 2560,
        "loader": {"type": "forge", "metadata": {"minecraft": "1.12.2", "version": "14.23.5.2847", "rawVersion": "1.12.2-14.23.5.2847"}},
        "mods": [
            {"name": "jei", "version": "4.16.1.302", "url": "packs/ResonantRise/files/5.x/jei.jar", "file": "jei.jar", "download": "server", "md5": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "filesize": 1234, "type": "mods", "client": true},
            {"name": "server-mod", "url": "packs/ResonantRise/files/5.x/server.jar", "file": "server.jar", "download": "server", "md5": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "type": "mods", "client": false},
            {"name": "=== Client ===", "url": "packs/ResonantRise/files/5.x/zone00.zip", "file": "zone00.zip", "download": "server", "md5": "cccccccccccccccccccccccccccccccc", "type": "extract", "extractTo": "root", "extractFolder": "/"},
            {"name": "browser-mod", "url": "https://example.com/mod.jar", "file": "browser.jar", "download": "browser", "md5": "dddddddddddddddddddddddddddddddd", "type": "mods"}
        ],
        "configs": {"filesize": 15300039, "sha1": "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee"}
    }"#;

    #[test]
    fn parses_atlauncher_configs() {
        let (parsed, archive) =
            parse_atlauncher_configs(ATL_CONFIGS, "ResonantRise", "Resonant Rise")
                .expect("valid Configs.json");
        assert_eq!(parsed.format, ModpackFormat::ATLauncher);
        assert_eq!(parsed.name, "Resonant Rise");
        assert_eq!(parsed.game_version, "1.12.2");
        assert_eq!(
            parsed.loader,
            Some(Loader {
                kind: LoaderType::Forge,
                version: "14.23.5.2847".to_string()
            })
        );
        assert_eq!(parsed.version.as_deref(), Some("5.0.0-pre.3"));
        // server-only mod skipped, extract preset skipped.
        assert_eq!(parsed.files.len(), 2);
        assert_eq!(parsed.files[0].path, "mods/jei.jar");
        assert_eq!(
            parsed.files[0].url.as_deref(),
            Some(
                "https://download.nodecdn.net/containers/atl/packs/ResonantRise/files/5.x/jei.jar"
            )
        );
        assert_eq!(
            parsed.files[0].md5.as_deref(),
            Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        );
        assert!(parsed.files[0].sha1.is_none());
        // browser-only download has no URL (unavailable).
        assert_eq!(parsed.files[1].path, "mods/browser.jar");
        assert!(parsed.files[1].url.is_none());
        let archive = archive.expect("configs archive");
        assert_eq!(
            archive.url,
            "https://download.nodecdn.net/containers/atl/packs/ResonantRise/versions/5.0.0-pre.3/Configs.zip"
        );
        assert_eq!(
            archive.sha1.as_deref(),
            Some("eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee")
        );
        assert_eq!(archive.size, Some(15300039));
    }

    const FTB_VERSION: &str = r#"{
        "status": "success",
        "id": 89,
        "name": "2.0.4",
        "targets": [
            {"name": "minecraft", "version": "1.12.2", "type": "game"},
            {"name": "forge", "version": "14.23.5.2847", "type": "modloader"},
            {"name": "java", "version": "1.8", "type": "java"}
        ],
        "files": [
            {"path": "./mods/", "name": "jei.jar", "url": "https://cdn.example.com/jei.jar", "sha1": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "size": 1234, "type": "mod"},
            {"path": "./config/", "name": "jei.cfg", "url": "https://cdn.example.com/jei.cfg", "sha1": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "size": 42, "type": "config"},
            {"path": "./mods/", "name": "server.jar", "url": "https://cdn.example.com/server.jar", "sha1": "cccccccccccccccccccccccccccccccccccccccc", "size": 9, "serveronly": true, "type": "mod"},
            {"path": "./mods/", "name": "optional.jar", "url": "https://cdn.example.com/optional.jar", "sha1": "dddddddddddddddddddddddddddddddddddddddd", "size": 7, "optional": true, "type": "mod"}
        ]
    }"#;

    #[test]
    fn parses_ftb_version() {
        let parsed = parse_ftb_version(FTB_VERSION, "FTB Interactions").expect("valid FTB version");
        assert_eq!(parsed.format, ModpackFormat::FTB);
        assert_eq!(parsed.name, "FTB Interactions");
        assert_eq!(parsed.version.as_deref(), Some("2.0.4"));
        assert_eq!(parsed.game_version, "1.12.2");
        assert_eq!(
            parsed.loader,
            Some(Loader {
                kind: LoaderType::Forge,
                version: "14.23.5.2847".to_string()
            })
        );
        // server-only file skipped; paths lose the `./` prefix.
        assert_eq!(parsed.files.len(), 3);
        assert_eq!(parsed.files[0].path, "mods/jei.jar");
        assert_eq!(
            parsed.files[0].sha1.as_deref(),
            Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        );
        assert_eq!(parsed.files[1].path, "config/jei.cfg");
        assert!(!parsed.files[2].required);
    }

    const TECHNIC_BUILD: &str = r#"{
        "minecraft": "1.12.2",
        "forge": null,
        "java": "1.8",
        "memory": 3072,
        "mods": [
            {"name": "forge", "version": "14.23.5.2860", "md5": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "url": "https://cdn.example.com/forge.zip", "filesize": 9999},
            {"name": "additionalbanners-1.12.2-1.1.77.zip", "version": "1.1.77", "md5": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "url": "https://cdn.example.com/additionalbanners.zip", "filesize": 64853},
            {"name": "jei-1.12.2-4.15.0.293.zip", "version": "4.15.0.293", "md5": "cccccccccccccccccccccccccccccccc", "url": "https://cdn.example.com/jei.zip", "filesize": 12345}
        ]
    }"#;

    #[test]
    fn parses_technic_build() {
        let parsed =
            parse_technic_build(TECHNIC_BUILD, "Tekkit 2", "1.2.6").expect("valid Solder build");
        assert_eq!(parsed.format, ModpackFormat::Technic);
        assert_eq!(parsed.name, "Tekkit 2");
        assert_eq!(parsed.version.as_deref(), Some("1.2.6"));
        assert_eq!(parsed.game_version, "1.12.2");
        // loader from the `forge` mod entry; the entry itself
        // is not installed as a file.
        assert_eq!(
            parsed.loader,
            Some(Loader {
                kind: LoaderType::Forge,
                version: "14.23.5.2860".to_string()
            })
        );
        assert_eq!(parsed.files.len(), 2);
        assert_eq!(
            parsed.files[0].path,
            "mods/additionalbanners-1.12.2-1.1.77.zip"
        );
        assert_eq!(
            parsed.files[0].md5.as_deref(),
            Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
        );
        assert!(parsed.files[0].sha1.is_none());
    }
}
