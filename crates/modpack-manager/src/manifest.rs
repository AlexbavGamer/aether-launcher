//! Parsing of modpack manifests (docs/06).
//!
//! Two formats are supported, each parsed from its own public
//! spec — nothing is copied from another launcher:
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
}

impl ModpackFormat {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Modrinth => "modrinth",
            Self::CurseForge => "curseforge",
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
}
