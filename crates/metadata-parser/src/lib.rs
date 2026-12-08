//! Parsing and validation of Mojang version metadata.
//!
//! The shapes here follow the public version JSON format served by
//! `piston-meta.mojang.com` (the format the official launcher
//! consumes). Nothing is copied from any other launcher: the structs
//! are derived from the public JSON schema and the behaviour
//! documented in the planning docs (`docs/05`).
//!
//! Rules:
//! - Unknown JSON fields are ignored, so a newer Mojang schema does
//!   not break parsing; required fields are validated explicitly.
//! - No `unwrap()` on external data: every parse returns
//!   `Result<_, MetadataError>`.

use std::collections::HashMap;

use launcher_core::{Arch, Os, Platform};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Errors from parsing or validating Mojang metadata.
#[derive(Debug, Error)]
pub enum MetadataError {
    #[error("invalid JSON: {0}")]
    Json(String),

    #[error("invalid metadata: {0}")]
    Validation(String),

    #[error("unsupported metadata: {0}")]
    Unsupported(String),
}

impl From<serde_json::Error> for MetadataError {
    fn from(err: serde_json::Error) -> Self {
        Self::Json(err.to_string())
    }
}

pub type Result<T> = std::result::Result<T, MetadataError>;

fn invalid(message: impl Into<String>) -> MetadataError {
    MetadataError::Validation(message.into())
}

/// A downloadable file described by Mojang metadata: URL plus the
/// SHA-1 and size the launcher must verify after downloading.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadInfo {
    pub sha1: String,
    pub size: u64,
    pub url: String,
}

/// Reference to an asset index file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetIndexRef {
    pub id: String,
    pub sha1: String,
    pub size: u64,
    #[serde(rename = "totalSize")]
    pub total_size: u64,
    pub url: String,
}

/// Required Java runtime for a version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JavaVersion {
    pub component: String,
    #[serde(rename = "majorVersion")]
    pub major_version: u32,
}

/// One Maven-coordinate library entry of a version JSON.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Library {
    /// `group:artifact:version` (optionally `:classifier`).
    pub name: String,
    #[serde(default)]
    pub downloads: Option<LibraryDownloads>,
    #[serde(default)]
    pub rules: Option<Vec<Rule>>,
    /// OS name -> classifier key, e.g. `{"linux": "natives-linux"}`.
    #[serde(default)]
    pub natives: Option<HashMap<String, String>>,
    #[serde(default)]
    pub extract: Option<Extract>,
}

/// Downloadable artifacts of a library: the main JAR plus, for
/// native libraries, one JAR per platform classifier.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibraryDownloads {
    #[serde(default)]
    pub artifact: Option<Artifact>,
    #[serde(default)]
    pub classifiers: Option<HashMap<String, Artifact>>,
}

/// A single downloadable artifact, addressed by its path inside the
/// `libraries/` tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artifact {
    pub path: String,
    pub sha1: String,
    pub size: u64,
    pub url: String,
    /// D-7: `true` when the recorded `sha1` was computed from the
    /// downloaded bytes because the upstream published no hash
    /// (a Quilt library with no maven `.sha1` sidecar). The hash
    /// is still useful as a tamper check on later verifies, but it
    /// is *not* a verified upstream hash. Default `false` and
    /// omitted when serializing, so Mojang version JSONs and
    /// verified artifacts keep their usual shape; the persisted
    /// loader profile is the record that carries the flag.
    #[serde(default, skip_serializing_if = "is_false")]
    pub unverified: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Native-extraction exclusions (e.g. `META-INF/`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Extract {
    #[serde(default)]
    pub exclude: Vec<String>,
}

/// An allow/disallow rule. Rules are evaluated in order; the action
/// of the last rule that applies wins. With no rules, the entry
/// applies to every platform.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rule {
    pub action: RuleAction,
    #[serde(default)]
    pub os: Option<OsRule>,
    #[serde(default)]
    pub features: Option<HashMap<String, bool>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RuleAction {
    Allow,
    Disallow,
}

/// OS condition of a rule. `version` is a regex over the OS version
/// string; Stratus does not evaluate it (see `rule_applies`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OsRule {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub arch: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
}

/// One JVM or game argument: either a plain string, or a
/// rule-guarded string / list of strings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ArgumentValue {
    Plain(String),
    Ruled {
        #[serde(default)]
        rules: Vec<Rule>,
        value: ArgumentStrings,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ArgumentStrings {
    One(String),
    Many(Vec<String>),
}

impl ArgumentStrings {
    pub fn as_vec(&self) -> Vec<String> {
        match self {
            Self::One(s) => vec![s.clone()],
            Self::Many(v) => v.clone(),
        }
    }
}

/// The `arguments` object of a version JSON (modern format).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Arguments {
    #[serde(default)]
    pub jvm: Vec<ArgumentValue>,
    #[serde(default)]
    pub game: Vec<ArgumentValue>,
}

/// A full version JSON document, as served by Mojang.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VersionJson {
    pub id: String,
    #[serde(rename = "type")]
    pub version_type: String,
    #[serde(default)]
    pub time: Option<String>,
    #[serde(rename = "releaseTime", default)]
    pub release_time: Option<String>,
    #[serde(rename = "mainClass")]
    pub main_class: String,
    /// Version this profile inherits from (`inheritsFrom`).
    /// Vanilla metadata never sets it; loader profiles (Fabric,
    /// Quilt, Forge, NeoForge) always do — it names the Minecraft
    /// version the loader extends.
    #[serde(
        rename = "inheritsFrom",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub inherits_from: Option<String>,
    #[serde(default)]
    pub assets: Option<String>,
    #[serde(rename = "assetIndex", default)]
    pub asset_index: Option<AssetIndexRef>,
    #[serde(default)]
    pub downloads: Option<VersionDownloads>,
    #[serde(default)]
    pub libraries: Vec<Library>,
    /// Installer files (Forge/NeoForge only): the installer jar
    /// plus the installer tooling from the Prism Meta's
    /// `mavenFiles`. They are **not** part of the launch
    /// classpath — the ForgeWrapper loads them from the
    /// libraries directory at launch — but they are persisted
    /// with the profile so `verify_loader_install` can check
    /// them (above all the `@zip` processor inputs) instead of
    /// trusting an install that only recorded them in SQLite.
    /// Absent in Vanilla version JSONs and in profiles the
    /// official installer wrote.
    #[serde(rename = "mavenFiles", default, skip_serializing_if = "Vec::is_empty")]
    pub maven_files: Vec<Library>,
    #[serde(rename = "javaVersion", default)]
    pub java_version: Option<JavaVersion>,
    #[serde(default)]
    pub arguments: Option<Arguments>,
    /// Legacy (pre-1.13) single-string game arguments.
    #[serde(rename = "minecraftArguments", default)]
    pub minecraft_arguments: Option<String>,
    /// LaunchWrapper tweak classes (`+tweakers`, Forge
    /// pre-1.13): passed as `--tweakClass <class>` game
    /// arguments at launch. Empty for Vanilla and for modern
    /// loaders, which never carry tweakers.
    #[serde(rename = "+tweakers", default, skip_serializing_if = "Vec::is_empty")]
    pub tweakers: Vec<String>,
    #[serde(rename = "minimumLauncherVersion", default)]
    pub minimum_launcher_version: Option<u32>,
}

/// The highest `minimumLauncherVersion` Mojang has shipped in
/// a real version JSON (1.21.1, 26.3 and 26.4-rc-1 all carry
/// 21; 1.8.9 carries 14 — verified live 2026-12-06). The
/// number is the official launcher's own versioning: a version
/// JSON asks for the launcher features it needs. Stratus has no
/// equivalent number, so this is a warning threshold, never a
/// gate: when a version asks for more than Stratus is known to
/// support, the launch still proceeds (older launchers usually
/// still work — Prism declares 18 and launches versions that
/// ask for 21), but the user gets a clear warning in the log
/// instead of a mysterious failure. Bump this when Stratus
/// gains support for the newer launcher features.
pub const MAX_SUPPORTED_MINIMUM_LAUNCHER_VERSION: u32 = 21;

/// Warn (never block) when a version JSON asks for a launcher
/// newer than Stratus is known to support. Returns `None` when
/// the field is absent or within the supported range.
pub fn minimum_launcher_version_warning(version: &VersionJson) -> Option<String> {
    let required = version.minimum_launcher_version?;
    if required <= MAX_SUPPORTED_MINIMUM_LAUNCHER_VERSION {
        return None;
    }
    Some(format!(
        "a versão {} pede um launcher mais novo (minimumLauncherVersion {required}; o Stratus suporta até {MAX_SUPPORTED_MINIMUM_LAUNCHER_VERSION}) — tentando abrir mesmo assim, mas pode falhar; atualize o Stratus",
        version.id
    ))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VersionDownloads {
    #[serde(default)]
    pub client: Option<DownloadInfo>,
    #[serde(rename = "client_mappings", default)]
    pub client_mappings: Option<DownloadInfo>,
    #[serde(default)]
    pub server: Option<DownloadInfo>,
}

/// Parse a version JSON document. Unknown fields are ignored.
pub fn parse_version_json(text: &str) -> Result<VersionJson> {
    parse_version_json_with_options(text, false)
}

/// Parse a version JSON document, optionally accepting `http://`
/// loopback download URLs. `allow_insecure` is only for tests
/// against a local fixture server; production metadata must use
/// HTTPS everywhere.
pub fn parse_version_json_with_options(text: &str, allow_insecure: bool) -> Result<VersionJson> {
    let parsed: VersionJson = serde_json::from_str(text)?;
    validate_version_json_with_options(&parsed, allow_insecure)?;
    Ok(parsed)
}

/// Validate a parsed version JSON: required fields present,
/// well-formed hashes, sizes and HTTPS download URLs, parseable
/// library coordinates.
pub fn validate_version_json(version: &VersionJson) -> Result<()> {
    validate_version_json_with_options(version, false)
}

/// Validate a parsed version JSON, optionally accepting `http://`
/// loopback download URLs (tests only, see
/// `parse_version_json_with_options`).
pub fn validate_version_json_with_options(
    version: &VersionJson,
    allow_insecure: bool,
) -> Result<()> {
    if version.id.trim().is_empty() {
        return Err(invalid("version id must not be empty"));
    }
    if version.main_class.trim().is_empty() {
        return Err(invalid(format!("version {} has no mainClass", version.id)));
    }
    let client = version
        .downloads
        .as_ref()
        .and_then(|d| d.client.as_ref())
        .ok_or_else(|| invalid(format!("version {} has no client download", version.id)))?;
    validate_download_info("client", client, allow_insecure)?;
    if let Some(index) = &version.asset_index {
        if index.id.trim().is_empty() {
            return Err(invalid("assetIndex id must not be empty"));
        }
        validate_download_info(
            "assetIndex",
            &DownloadInfo {
                sha1: index.sha1.clone(),
                size: index.size,
                url: index.url.clone(),
            },
            allow_insecure,
        )?;
    }
    if let Some(java) = &version.java_version {
        if java.component.trim().is_empty() || java.major_version == 0 {
            return Err(invalid("javaVersion is incomplete"));
        }
    }
    for library in &version.libraries {
        parse_library_name(&library.name).ok_or_else(|| {
            invalid(format!(
                "library name '{}' is not group:artifact:version",
                library.name
            ))
        })?;
        if let Some(downloads) = &library.downloads {
            if let Some(artifact) = &downloads.artifact {
                validate_artifact(&library.name, artifact, allow_insecure)?;
            }
            if let Some(classifiers) = &downloads.classifiers {
                for (key, artifact) in classifiers {
                    if key.trim().is_empty() {
                        return Err(invalid(format!(
                            "library {} has an empty classifier key",
                            library.name
                        )));
                    }
                    validate_artifact(&library.name, artifact, allow_insecure)?;
                }
            }
        }
    }
    Ok(())
}

fn validate_download_info(label: &str, info: &DownloadInfo, allow_insecure: bool) -> Result<()> {
    validate_sha1(&info.sha1)
        .map_err(|_| invalid(format!("{label} has an invalid sha1: {}", info.sha1)))?;
    if info.size == 0 {
        return Err(invalid(format!("{label} has size 0")));
    }
    validate_download_url(&info.url, allow_insecure)
        .map_err(|_| invalid(format!("{label} has a non-HTTPS url: {}", info.url)))?;
    Ok(())
}

fn validate_artifact(library: &str, artifact: &Artifact, allow_insecure: bool) -> Result<()> {
    validate_sha1(&artifact.sha1).map_err(|_| {
        invalid(format!(
            "library {library} has an invalid sha1: {}",
            artifact.sha1
        ))
    })?;
    if artifact.size == 0 {
        return Err(invalid(format!("library {library} has size 0")));
    }
    // D-1: an artifact path is always a `/`-separated relative
    // Maven path. `Path::join` with an absolute path discards
    // the libraries root, so an absolute path (or a Windows
    // drive / backslash separator) here would write outside it
    // at install time — `..` alone was already rejected, but
    // `/tmp/evil.jar` and `C:\evil.jar` were not.
    if artifact.path.trim().is_empty()
        || artifact.path.contains("..")
        || artifact.path.contains(['\\', '\0'])
        || artifact.path.starts_with('/')
        || is_windows_drive_path(&artifact.path)
    {
        return Err(invalid(format!(
            "library {library} has an unsafe artifact path: {}",
            artifact.path
        )));
    }
    validate_download_url(&artifact.url, allow_insecure).map_err(|_| {
        invalid(format!(
            "library {library} has a non-HTTPS url: {}",
            artifact.url
        ))
    })?;
    Ok(())
}

/// `true` for a Windows drive path (`C:/...` or `C:...`).
fn is_windows_drive_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

/// A SHA-1 digest must be 40 lowercase hex characters.
pub fn validate_sha1(sha1: &str) -> Result<()> {
    if sha1.len() == 40 && sha1.chars().all(|c| c.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err(invalid(format!("not a sha1 digest: {sha1}")))
    }
}

/// Download URLs must be HTTPS (Mojang serves everything over TLS).
/// `http://` loopback URLs are only acceptable when `allow_insecure`
/// is set (tests against a local fixture server); otherwise metadata
/// validation rejects them so a tampered manifest cannot downgrade a
/// real download.
pub fn validate_download_url(url: &str, allow_insecure: bool) -> Result<()> {
    if url.starts_with("https://") && url.len() > "https://".len() {
        return Ok(());
    }
    if allow_insecure
        && (url.starts_with("http://127.0.0.1")
            || url.starts_with("http://localhost")
            || url.starts_with("http://[::1]"))
    {
        return Ok(());
    }
    Err(invalid(format!("not an https url: {url}")))
}

/// Backwards-compatible name for the strict (production) check.
pub fn validate_https_url(url: &str) -> Result<()> {
    validate_download_url(url, false)
}

/// Split `group:artifact:version[:classifier]` into its parts.
/// A part is one segment of the Maven path built from it, so it
/// must not contain a path separator (`/`, `\`), NUL, or be `.`
/// / `..` — a coordinate like `..:x:1` would otherwise build a
/// path that escapes the libraries root it is joined onto.
pub fn parse_library_name(name: &str) -> Option<(String, String, String)> {
    let mut parts = name.split(':');
    let group = parts.next()?;
    let artifact = parts.next()?;
    let version = parts.next()?;
    if group.is_empty() || artifact.is_empty() || version.is_empty() {
        return None;
    }
    if !is_safe_coordinate_part(group)
        || !is_safe_coordinate_part(artifact)
        || !is_safe_coordinate_part(version)
    {
        return None;
    }
    Some((group.to_string(), artifact.to_string(), version.to_string()))
}

/// `true` when a Maven coordinate part cannot smuggle a path
/// segment: no separator, no NUL, not `.` / `..`.
fn is_safe_coordinate_part(part: &str) -> bool {
    !part.is_empty() && part != "." && part != ".." && !part.contains(['/', '\\', '\0'])
}

/// Does this rule apply to the platform? An OS condition that names
/// an unknown OS never matches. An `os.version` regex is not
/// evaluated — Stratus has no reliable OS-version string on every
/// platform — so a rule that *only* constrains by version is treated
/// as not applying, and the evaluation falls through to the next
/// rule. Feature conditions are never satisfied (Stratus has no demo
/// user / custom resolution features), so a rule guarded by features
/// does not apply.
pub fn rule_applies(rule: &Rule, platform: Platform) -> bool {
    if let Some(features) = &rule.features {
        if !features.is_empty() {
            return false;
        }
    }
    let Some(os_rule) = &rule.os else {
        return true;
    };
    if let Some(name) = &os_rule.name {
        let expected = match Os::from_mojang_name(name) {
            Some(os) => os,
            None => return false,
        };
        if expected != platform.os {
            return false;
        }
    }
    if let Some(arch) = &os_rule.arch {
        let expected = match Arch::from_mojang_name(arch) {
            Some(a) => a,
            None => return false,
        };
        if expected != platform.arch {
            return false;
        }
    }
    if os_rule.version.is_some() {
        // Not evaluated: see doc comment above.
        return false;
    }
    true
}

/// Is a library applicable to this platform? Rules are evaluated in
/// order; the last rule that applies decides. No rules means allowed.
/// When rules exist but none applies, the library is *not* used —
/// this is Mojang's semantics: the real 1.21.1 metadata gates
/// platform libraries with a single `allow` rule naming one OS, so
/// "no match means allowed" would wrongly include every platform's
/// libraries everywhere. A default-allow is expressed in the
/// metadata itself as an unconditional `{"action": "allow"}` rule
/// (usually followed by `disallow` rules for specific OSes).
pub fn library_applies(library: &Library, platform: Platform) -> bool {
    let Some(rules) = &library.rules else {
        return true;
    };
    let mut allowed = false;
    for rule in rules {
        if rule_applies(rule, platform) {
            allowed = rule.action == RuleAction::Allow;
        }
    }
    allowed
}

/// Expand an argument list for a platform, applying rules and
/// substituting `${placeholder}` values from `vars`. Unknown
/// placeholders are left untouched so a caller can see them.
pub fn expand_arguments(
    args: &[ArgumentValue],
    platform: Platform,
    vars: &HashMap<String, String>,
) -> Vec<String> {
    let mut out = Vec::new();
    for arg in args {
        match arg {
            ArgumentValue::Plain(text) => out.push(substitute(text, vars)),
            ArgumentValue::Ruled { rules, value } => {
                // Same rule semantics as libraries: no rule
                // applying means the argument is not used.
                let mut allowed = false;
                for rule in rules {
                    if rule_applies(rule, platform) {
                        allowed = rule.action == RuleAction::Allow;
                    }
                }
                if allowed {
                    for text in value.as_vec() {
                        out.push(substitute(&text, vars));
                    }
                }
            }
        }
    }
    out
}

fn substitute(text: &str, vars: &HashMap<String, String>) -> String {
    let mut out = text.to_string();
    for (key, value) in vars {
        out = out.replace(&format!("${{{key}}}"), value);
    }
    out
}

/// Resolve the game arguments of a version: modern `arguments.game`
/// when present, otherwise the legacy `minecraftArguments` string
/// split on whitespace.
pub fn game_arguments(version: &VersionJson, platform: Platform) -> Vec<String> {
    match &version.arguments {
        Some(arguments) => expand_arguments(&arguments.game, platform, &HashMap::new()),
        None => version
            .minecraft_arguments
            .as_deref()
            .unwrap_or("")
            .split_whitespace()
            .map(str::to_string)
            .collect(),
    }
}

/// Resolve the JVM arguments of a version (modern format only;
/// legacy versions carry no JVM arguments in the metadata).
pub fn jvm_arguments(version: &VersionJson, platform: Platform) -> Vec<String> {
    match &version.arguments {
        Some(arguments) => expand_arguments(&arguments.jvm, platform, &HashMap::new()),
        None => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> VersionJson {
        let text = include_str!("../../../tests/fixtures/version-1.21.1.json");
        parse_version_json(text).expect("fixture must parse")
    }

    #[test]
    fn fixture_parses_and_validates() {
        let version = fixture();
        assert_eq!(version.id, "1.21.1");
        assert_eq!(version.main_class, "net.minecraft.client.main.Main");
        assert_eq!(version.java_version.as_ref().unwrap().major_version, 21);
        assert_eq!(version.libraries.len(), 4);
    }

    #[test]
    fn minimum_launcher_version_warning_only_above_supported() {
        // The fixture (real 1.21.1) asks for 21 — exactly the
        // supported maximum, so no warning.
        let mut version = fixture();
        assert_eq!(version.minimum_launcher_version, Some(21));
        assert!(minimum_launcher_version_warning(&version).is_none());
        // Older values (e.g. 1.8.9 asks for 14) and a missing
        // field are fine too.
        version.minimum_launcher_version = Some(14);
        assert!(minimum_launcher_version_warning(&version).is_none());
        version.minimum_launcher_version = None;
        assert!(minimum_launcher_version_warning(&version).is_none());
        // Above the supported maximum: warn, naming the version
        // and the required value — but the caller must not block
        // the launch on it (see the launch/install call sites).
        version.minimum_launcher_version = Some(99);
        let warning = minimum_launcher_version_warning(&version).unwrap();
        assert!(warning.contains("1.21.1"), "warning: {warning}");
        assert!(warning.contains("99"), "warning: {warning}");
    }

    #[test]
    fn invalid_client_sha1_is_rejected() {
        let mut version = fixture();
        version
            .downloads
            .as_mut()
            .unwrap()
            .client
            .as_mut()
            .unwrap()
            .sha1 = "not-a-hash".to_string();
        assert!(validate_version_json(&version).is_err());
    }

    #[test]
    fn missing_client_download_is_rejected() {
        let mut version = fixture();
        version.downloads.as_mut().unwrap().client = None;
        assert!(validate_version_json(&version).is_err());
    }

    #[test]
    fn malformed_json_is_rejected() {
        assert!(parse_version_json("{not json").is_err());
    }

    #[test]
    fn library_rules_follow_platform() {
        let version = fixture();
        let linux = Platform {
            os: Os::Linux,
            arch: Arch::X86_64,
        };
        let windows = Platform {
            os: Os::Windows,
            arch: Arch::X86_64,
        };
        let osx = Platform {
            os: Os::MacOs,
            arch: Arch::Aarch64,
        };
        let by_name = |name: &str| {
            version
                .libraries
                .iter()
                .find(|l| l.name == name)
                .expect("library in fixture")
        };
        // Plain library: everywhere.
        assert!(library_applies(by_name("com.mojang:logging:1.4.0"), linux));
        // Windows-only library.
        assert!(!library_applies(
            by_name("com.example:windows-only:1.0.0"),
            linux
        ));
        assert!(library_applies(
            by_name("com.example:windows-only:1.0.0"),
            windows
        ));
        // Disallow-osx library.
        assert!(library_applies(by_name("com.example:not-osx:1.0.0"), linux));
        assert!(!library_applies(by_name("com.example:not-osx:1.0.0"), osx));
    }

    #[test]
    fn argument_rules_and_substitution() {
        let version = fixture();
        let linux = Platform {
            os: Os::Linux,
            arch: Arch::X86_64,
        };
        let osx = Platform {
            os: Os::MacOs,
            arch: Arch::Aarch64,
        };
        let args = version.arguments.as_ref().unwrap();
        let mut vars = HashMap::new();
        vars.insert("natives_directory".to_string(), "/tmp/natives".to_string());
        vars.insert("classpath".to_string(), "a.jar:b.jar".to_string());
        let jvm_linux = expand_arguments(&args.jvm, linux, &vars);
        // macOS-only flag must be absent; Linux-only flags present.
        assert!(!jvm_linux.iter().any(|a| a.contains("XstartOnFirstThread")));
        assert!(jvm_linux.iter().any(|a| a.contains("jemalloc")));
        assert!(
            jvm_linux
                .iter()
                .any(|a| a == "-Djava.library.path=/tmp/natives")
        );
        let jvm_osx = expand_arguments(&args.jvm, osx, &vars);
        assert!(jvm_osx.iter().any(|a| a.contains("XstartOnFirstThread")));
        assert!(!jvm_osx.iter().any(|a| a.contains("jemalloc")));
        // Demo-only game argument is dropped (no demo feature).
        let game = expand_arguments(&args.game, linux, &vars);
        assert!(!game.iter().any(|a| a == "--demo"));
        assert!(game.contains(&"--username".to_string()));
    }

    #[test]
    fn library_name_parsing() {
        assert_eq!(
            parse_library_name("org.lwjgl:lwjgl:3.3.3"),
            Some((
                "org.lwjgl".to_string(),
                "lwjgl".to_string(),
                "3.3.3".to_string()
            ))
        );
        assert_eq!(parse_library_name("bad-name"), None);
        assert_eq!(parse_library_name("a::1"), None);
        // D-1: a coordinate part is one path segment — a `/`,
        // `\` or `..` in it would escape the libraries root
        // the Maven path is joined onto.
        assert_eq!(parse_library_name("..:x:1"), None);
        assert_eq!(parse_library_name("a/b:c:1"), None);
        assert_eq!(parse_library_name("a:b:1/../2"), None);
        assert_eq!(parse_library_name("a:b:1\\2"), None);
    }

    #[test]
    fn unsafe_artifact_paths_are_rejected() {
        // D-1: `..` was already rejected, but an absolute path
        // or a backslash separator was not — and `Path::join`
        // with an absolute path discards the libraries root.
        for bad in [
            "/tmp/evil.jar",
            "C:\\evil.jar",
            "C:/evil.jar",
            "a\\b\\c.jar",
            "../evil.jar",
            "a/../../evil.jar",
        ] {
            let mut version = fixture();
            version.libraries[0]
                .downloads
                .as_mut()
                .unwrap()
                .artifact
                .as_mut()
                .unwrap()
                .path = bad.to_string();
            assert!(
                validate_version_json(&version).is_err(),
                "{bad} should be rejected"
            );
        }
    }
}
