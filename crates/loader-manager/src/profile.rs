//! Loader profile parsing and normalization.
//!
//! The loaders do not share one profile format, so each adapter
//! hands its raw profile JSON here and gets back one normalized
//! [`LoaderProfile`]:
//!
//! - Fabric's meta profile: libraries carry `name` + maven base
//!   `url` + `sha1`/`size` next to the name, no `downloads`.
//! - Quilt's meta profile: libraries carry only `name` + maven
//!   base `url` — no hash, no size.
//! - Forge/NeoForge `version.json` (from the installer JAR):
//!   libraries carry full `downloads.artifact` entries.
//! - Forge/NeoForge Prism Meta documents: the `mavenFiles`
//!   (installer jar + installer tooling) are parsed by `meta.rs`
//!   into `LoaderProfile::maven_files` — and read back here
//!   from a profile Stratus itself persisted, so
//!   `verify_loader_install` can check them from disk. Classic
//!   (pre-1.13) Meta documents carry `+tweakers` instead — the
//!   LaunchWrapper tweak classes, carried into
//!   `LoaderProfile::tweakers` and validated as class names.
//!
//! Validation is strict about shape (empty ids, missing
//! `inheritsFrom`, unparseable coordinates, unsafe artifact paths,
//! non-HTTPS URLs) and never unwraps external data. A library
//! without a hash is *not* rejected — Quilt publishes none —
//! but its artifact records an empty SHA-1 / size 0 so the
//! installer knows it must verify another way (maven `.sha1`
//! sidecar) or accept it unverified and say so.

use metadata_parser::{
    Arguments, Artifact, Library, LibraryDownloads, Rule, parse_library_name, validate_sha1,
};
use serde::Deserialize;

use crate::error::{LoaderError, Result};
use crate::maven::{maven_path, maven_url};
use crate::model::LoaderProfile;

/// Raw profile JSON, as served by a loader. Only the fields
/// Stratus needs; unknown fields are ignored.
#[derive(Debug, Deserialize)]
struct RawProfile {
    #[serde(default)]
    id: String,
    #[serde(rename = "inheritsFrom", default)]
    inherits_from: Option<String>,
    #[serde(rename = "mainClass", default)]
    main_class: String,
    #[serde(default)]
    arguments: Option<Arguments>,
    #[serde(default)]
    libraries: Vec<RawLibrary>,
    /// LaunchWrapper tweak classes (`+tweakers`, Forge
    /// pre-1.13). Absent in every other profile shape.
    #[serde(rename = "+tweakers", default)]
    tweakers: Vec<String>,
    /// Installer files of a profile Stratus itself persisted
    /// (`mavenFiles` — Forge/NeoForge only). Absent in profiles
    /// from the loaders themselves (Fabric/Quilt, the official
    /// installer), which never carry it.
    #[serde(rename = "mavenFiles", default)]
    maven_files: Vec<RawLibrary>,
}

/// One raw library entry. The three formats differ in which of
/// these fields they populate; see the module docs.
#[derive(Debug, Deserialize)]
struct RawLibrary {
    #[serde(default)]
    name: String,
    /// Maven base URL (Fabric/Quilt meta profiles).
    #[serde(default)]
    url: Option<String>,
    /// SHA-1 of the artifact (Fabric meta profiles).
    #[serde(default)]
    sha1: Option<String>,
    /// Size in bytes (Fabric meta profiles).
    #[serde(default)]
    size: Option<u64>,
    #[serde(default)]
    downloads: Option<LibraryDownloads>,
    #[serde(default)]
    rules: Option<Vec<Rule>>,
    #[serde(default)]
    natives: Option<std::collections::HashMap<String, String>>,
    #[serde(default)]
    extract: Option<metadata_parser::Extract>,
}

/// Parse and normalize a loader profile document.
///
/// `allow_insecure` only permits `http://` loopback URLs (tests
/// against a local fixture server); production metadata must use
/// HTTPS everywhere.
pub fn parse_loader_profile(text: &str, allow_insecure: bool) -> Result<LoaderProfile> {
    let raw: RawProfile =
        serde_json::from_str(text).map_err(|e| LoaderError::Parse(e.to_string()))?;
    if raw.id.trim().is_empty() {
        return Err(LoaderError::Validation(
            "loader profile has no id".to_string(),
        ));
    }
    let inherits_from = raw.inherits_from.as_deref().unwrap_or("").trim();
    if inherits_from.is_empty() {
        return Err(LoaderError::Validation(format!(
            "loader profile {} has no inheritsFrom",
            raw.id
        )));
    }
    if raw.main_class.trim().is_empty() {
        return Err(LoaderError::Validation(format!(
            "loader profile {} has no mainClass",
            raw.id
        )));
    }
    let mut libraries = Vec::with_capacity(raw.libraries.len());
    for raw_library in &raw.libraries {
        libraries.push(normalize_library(raw_library, allow_insecure)?);
    }
    // Installer files of a profile Stratus itself persisted
    // (Forge/NeoForge only): normalized the same way as the
    // libraries, so a persisted profile round-trips with its
    // `mavenFiles` intact and `verify_loader_install` can check
    // them from disk. Profiles from the loaders themselves
    // carry no `mavenFiles` and keep the empty default — the
    // Prism Meta adapter (`meta.rs`) is the only producer.
    let mut maven_files = Vec::with_capacity(raw.maven_files.len());
    for raw_library in &raw.maven_files {
        maven_files.push(normalize_library(raw_library, allow_insecure)?);
    }
    // Tweak classes are Java class names: non-empty, no
    // whitespace. An empty or broken entry would make the
    // LaunchWrapper fail at launch with a confusing error, so
    // reject it at parse time.
    for tweaker in &raw.tweakers {
        if tweaker.trim().is_empty() || tweaker.chars().any(char::is_whitespace) {
            return Err(LoaderError::Validation(format!(
                "loader profile {} has an invalid tweak class: {tweaker:?}",
                raw.id
            )));
        }
    }
    Ok(LoaderProfile {
        id: raw.id,
        inherits_from: inherits_from.to_string(),
        main_class: raw.main_class,
        libraries,
        maven_files,
        arguments: raw.arguments.unwrap_or_default(),
        tweakers: raw.tweakers,
    })
}

/// Normalize one raw library into a `Library` with a
/// `downloads.artifact`. With a full `downloads` entry the
/// artifact is validated and kept; otherwise it is built from the
/// Maven base URL + coordinates (+ hash/size when the profile
/// provides them).
fn normalize_library(raw: &RawLibrary, allow_insecure: bool) -> Result<Library> {
    if raw.name.trim().is_empty() {
        return Err(LoaderError::Validation(
            "loader profile has a library with no name".to_string(),
        ));
    }
    parse_library_name(&raw.name).ok_or_else(|| {
        LoaderError::Validation(format!(
            "library name '{}' is not group:artifact:version",
            raw.name
        ))
    })?;
    let downloads = match &raw.downloads {
        Some(downloads) => {
            let artifact = downloads.artifact.as_ref().ok_or_else(|| {
                LoaderError::Validation(format!(
                    "library {} has downloads but no artifact",
                    raw.name
                ))
            })?;
            validate_artifact(&raw.name, artifact, allow_insecure)?;
            downloads.clone()
        }
        None => {
            let base = raw.url.as_deref().ok_or_else(|| {
                LoaderError::Validation(format!(
                    "library {} has neither downloads nor a maven url",
                    raw.name
                ))
            })?;
            let path = maven_path(&raw.name).ok_or_else(|| {
                LoaderError::Validation(format!(
                    "cannot build a maven path for library {}",
                    raw.name
                ))
            })?;
            let url = maven_url(base, &raw.name).ok_or_else(|| {
                LoaderError::Validation(format!(
                    "cannot build a maven url for library {}",
                    raw.name
                ))
            })?;
            validate_url(&url, allow_insecure).map_err(|_| {
                LoaderError::Validation(format!("library {} has a non-HTTPS url: {url}", raw.name))
            })?;
            if let Some(sha1) = &raw.sha1 {
                validate_sha1(sha1).map_err(|_| {
                    LoaderError::Validation(format!(
                        "library {} has an invalid sha1: {sha1}",
                        raw.name
                    ))
                })?;
            }
            LibraryDownloads {
                artifact: Some(Artifact {
                    path,
                    // Empty SHA-1 / size 0 mean "unknown": the
                    // installer verifies via the maven `.sha1`
                    // sidecar when it can, and records the real
                    // hash after downloading.
                    sha1: raw.sha1.clone().unwrap_or_default(),
                    size: raw.size.unwrap_or(0),
                    url,
                    // Not installed yet: whether the download was
                    // verified is decided by the installer (D-7).
                    unverified: false,
                }),
                classifiers: None,
            }
        }
    };
    Ok(Library {
        name: raw.name.clone(),
        downloads: Some(downloads),
        rules: raw.rules.clone(),
        natives: raw.natives.clone(),
        extract: raw.extract.clone(),
    })
}

fn validate_artifact(name: &str, artifact: &Artifact, allow_insecure: bool) -> Result<()> {
    // An empty SHA-1 / size 0 mean "unknown" (Quilt publishes
    // neither); only a present hash is format-checked.
    if !artifact.sha1.is_empty() {
        validate_sha1(&artifact.sha1).map_err(|_| {
            LoaderError::Validation(format!(
                "library {name} has an invalid sha1: {}",
                artifact.sha1
            ))
        })?;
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
        return Err(LoaderError::Validation(format!(
            "library {name} has an unsafe artifact path: {}",
            artifact.path
        )));
    }
    validate_url(&artifact.url, allow_insecure).map_err(|_| {
        LoaderError::Validation(format!(
            "library {name} has a non-HTTPS url: {}",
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

/// Download URLs must be HTTPS; `http://` loopback URLs are only
/// acceptable when `allow_insecure` is set (tests).
fn validate_url(url: &str, allow_insecure: bool) -> std::result::Result<(), ()> {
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
    Err(())
}

/// SHA-1 hex digest of bytes (used to record the real hash of a
/// library downloaded without an upstream hash, e.g. Quilt).
pub fn sha1_hex(bytes: &[u8]) -> String {
    use sha1::Digest;
    let mut hasher = sha1::Sha1::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use metadata_parser::parse_version_json;

    #[test]
    fn fabric_profile_fixture_normalizes() {
        let text =
            include_str!("../../../tests/fixtures/loaders/fabric-profile-1.21.1-0.16.9.json");
        let profile = parse_loader_profile(text, false).unwrap();
        assert_eq!(profile.id, "fabric-loader-0.16.9-1.21.1");
        assert_eq!(profile.inherits_from, "1.21.1");
        assert_eq!(
            profile.main_class,
            "net.fabricmc.loader.impl.launch.knot.KnotClient"
        );
        assert_eq!(profile.libraries.len(), 8);
        // Every library got a downloads.artifact with the hash and
        // size from the profile, and a maven path.
        let asm = profile
            .libraries
            .iter()
            .find(|l| l.name == "org.ow2.asm:asm:9.7.1")
            .unwrap();
        let artifact = asm.downloads.as_ref().unwrap().artifact.as_ref().unwrap();
        assert_eq!(artifact.path, "org/ow2/asm/asm/9.7.1/asm-9.7.1.jar");
        assert_eq!(artifact.sha1, "f0ed132a49244b042cd0e15702ab9f2ce3cc8436");
        assert_eq!(artifact.size, 126093);
        assert!(artifact.url.starts_with("https://maven.fabricmc.net/"));
        // Fabric's extra JVM argument survives.
        assert!(profile.arguments.jvm.iter().any(
            |a| matches!(a, metadata_parser::ArgumentValue::Plain(s) if s.contains("FabricMcEmu"))
        ));
        // The normalized profile round-trips as a version JSON.
        let json = profile.to_version_json();
        assert_eq!(json.inherits_from.as_deref(), Some("1.21.1"));
        let text = serde_json::to_string(&json).unwrap();
        let reparsed = parse_loader_profile(&text, false).unwrap();
        assert_eq!(reparsed, profile);
    }

    #[test]
    fn quilt_profile_fixture_normalizes_without_hashes() {
        let text = include_str!("../../../tests/fixtures/loaders/quilt-profile-1.21.1-0.27.1.json");
        let profile = parse_loader_profile(text, false).unwrap();
        assert_eq!(profile.id, "quilt-loader-0.27.1-1.21.1");
        assert_eq!(profile.inherits_from, "1.21.1");
        assert_eq!(
            profile.main_class,
            "org.quiltmc.loader.impl.launch.knot.KnotClient"
        );
        assert_eq!(profile.libraries.len(), 11);
        let loader = profile
            .libraries
            .iter()
            .find(|l| l.name == "org.quiltmc:quilt-loader:0.27.1")
            .unwrap();
        let artifact = loader
            .downloads
            .as_ref()
            .unwrap()
            .artifact
            .as_ref()
            .unwrap();
        assert_eq!(
            artifact.path,
            "org/quiltmc/quilt-loader/0.27.1/quilt-loader-0.27.1.jar"
        );
        assert_eq!(
            artifact.url,
            "https://maven.quiltmc.org/repository/release/org/quiltmc/quilt-loader/0.27.1/quilt-loader-0.27.1.jar"
        );
        // No upstream hash: recorded as unknown, not rejected.
        assert_eq!(artifact.sha1, "");
        assert_eq!(artifact.size, 0);
    }

    #[test]
    fn forge_version_json_fixture_normalizes() {
        let text = include_str!("../../../tests/fixtures/loaders/forge-version-1.20.1-47.2.0.json");
        let profile = parse_loader_profile(text, false).unwrap();
        assert_eq!(profile.id, "1.20.1-forge-47.2.0");
        assert_eq!(profile.inherits_from, "1.20.1");
        assert_eq!(
            profile.main_class,
            "cpw.mods.bootstraplauncher.BootstrapLauncher"
        );
        assert!(!profile.libraries.is_empty());
        let forge = profile
            .libraries
            .iter()
            .find(|l| l.name == "net.minecraftforge:fmlloader:1.20.1-47.2.0")
            .expect("fmlloader library in the Forge profile");
        let artifact = forge.downloads.as_ref().unwrap().artifact.as_ref().unwrap();
        assert!(!artifact.sha1.is_empty());
        assert!(artifact.size > 0);
        // Game arguments from the Forge profile survive.
        assert!(profile.arguments.game.iter().any(|a| matches!(
            a,
            metadata_parser::ArgumentValue::Plain(s) if s == "--launchTarget"
        )));
    }

    #[test]
    fn neoforge_version_json_fixture_normalizes() {
        let text = include_str!("../../../tests/fixtures/loaders/neoforge-version-21.1.133.json");
        let profile = parse_loader_profile(text, false).unwrap();
        assert_eq!(profile.id, "neoforge-21.1.133");
        assert_eq!(profile.inherits_from, "1.21.1");
        assert_eq!(
            profile.main_class,
            "cpw.mods.bootstraplauncher.BootstrapLauncher"
        );
        assert!(!profile.libraries.is_empty());
    }

    #[test]
    fn persisted_maven_files_round_trip() {
        // A profile Stratus itself persisted carries `mavenFiles`
        // (installer jar + the `@zip` processor input); parsing
        // it back must keep them, so `verify_loader_install`
        // can check them from disk.
        let text = r#"{
            "id": "1.21.1-neoforge-21.1.133",
            "inheritsFrom": "1.21.1",
            "mainClass": "io.github.zekerzhayard.forgewrapper.installer.Main",
            "libraries": [],
            "mavenFiles": [
                {"name": "net.neoforged:neoforge:21.1.133:installer", "downloads": {"artifact": {"path": "net/neoforged/neoforge/21.1.133/neoforge-21.1.133-installer.jar", "sha1": "d95c93887af2897a31c628dc9ea065ee1e880c0e", "size": 6886674, "url": "https://maven.neoforged.net/releases/net/neoforged/neoforge/21.1.133/neoforge-21.1.133-installer.jar"}}},
                {"name": "net.neoforged:neoform:1.21.1-20240808.144430@zip", "downloads": {"artifact": {"path": "net/neoforged/neoform/1.21.1-20240808.144430/neoform-1.21.1-20240808.144430.zip", "sha1": "811e2bd86fa2cda2812e5e8e51d718ea8bd6d3f4", "size": 1683830, "url": "https://maven.neoforged.net/releases/net/neoforged/neoform/1.21.1-20240808.144430/neoform-1.21.1-20240808.144430.zip"}}}
            ]
        }"#;
        let profile = parse_loader_profile(text, false).unwrap();
        assert_eq!(profile.maven_files.len(), 2);
        let neoform = profile
            .maven_files
            .iter()
            .find(|f| f.name.contains("neoform"))
            .expect("neoform in mavenFiles");
        assert_eq!(
            neoform
                .downloads
                .as_ref()
                .unwrap()
                .artifact
                .as_ref()
                .unwrap()
                .path,
            "net/neoforged/neoform/1.21.1-20240808.144430/neoform-1.21.1-20240808.144430.zip"
        );
        // The round trip through `to_version_json` (how the
        // install persists the profile) keeps them too.
        let json = serde_json::to_string(&profile.to_version_json()).unwrap();
        let reparsed = parse_loader_profile(&json, false).unwrap();
        assert_eq!(reparsed.maven_files.len(), 2);
        assert_eq!(
            reparsed.maven_files[1]
                .downloads
                .as_ref()
                .unwrap()
                .artifact
                .as_ref()
                .unwrap()
                .path,
            "net/neoforged/neoform/1.21.1-20240808.144430/neoform-1.21.1-20240808.144430.zip"
        );
        // Profiles from the loaders themselves carry no
        // `mavenFiles` and still parse with the empty default.
        let text = include_str!("../../../tests/fixtures/loaders/forge-version-1.20.1-47.2.0.json");
        let profile = parse_loader_profile(text, false).unwrap();
        assert!(profile.maven_files.is_empty());
    }

    #[test]
    fn legacy_forge_profile_with_tweakers_round_trips() {
        // A classic Forge profile (pre-1.13, from the Prism
        // Meta) carries `+tweakers`; parsing it must keep them,
        // and the round trip through `to_version_json` (how the
        // install persists the profile) must keep them too, so
        // `verify_loader_install` and the launch merge see them.
        let text = r#"{
            "id": "1.12.2-forge-14.23.5.2860",
            "inheritsFrom": "1.12.2",
            "mainClass": "net.minecraft.launchwrapper.Launch",
            "+tweakers": ["net.minecraftforge.fml.common.launcher.FMLTweaker"],
            "libraries": []
        }"#;
        let profile = parse_loader_profile(text, false).unwrap();
        assert_eq!(
            profile.tweakers,
            vec!["net.minecraftforge.fml.common.launcher.FMLTweaker"]
        );
        let json = serde_json::to_string(&profile.to_version_json()).unwrap();
        assert!(json.contains("\"+tweakers\""), "{json}");
        let reparsed = parse_loader_profile(&json, false).unwrap();
        assert_eq!(
            reparsed.tweakers,
            vec!["net.minecraftforge.fml.common.launcher.FMLTweaker"]
        );
        // A broken tweak class is rejected at parse time, not
        // at launch (where the LaunchWrapper would fail with a
        // confusing error).
        let text = r#"{
            "id": "1.12.2-forge-14.23.5.2860",
            "inheritsFrom": "1.12.2",
            "mainClass": "net.minecraft.launchwrapper.Launch",
            "+tweakers": ["not a class"],
            "libraries": []
        }"#;
        assert!(parse_loader_profile(text, false).is_err());
        // Profiles from the loaders themselves carry no
        // `+tweakers` and still parse with the empty default.
        let text = include_str!("../../../tests/fixtures/loaders/forge-version-1.20.1-47.2.0.json");
        let profile = parse_loader_profile(text, false).unwrap();
        assert!(profile.tweakers.is_empty());
    }

    #[test]
    fn absolute_artifact_path_is_rejected() {
        // D-1: `..` was already rejected, but an absolute path
        // or a backslash separator was not — and `Path::join`
        // with an absolute path discards the libraries root at
        // install time.
        for bad in [
            "/tmp/evil.jar",
            "C:\\evil.jar",
            "C:/evil.jar",
            "a\\b\\c.jar",
        ] {
            let text = serde_json::to_string(&serde_json::json!({
                "id": "x",
                "inheritsFrom": "1.21.1",
                "mainClass": "Main",
                "libraries": [{
                    "name": "a:b:1",
                    "downloads": {"artifact": {
                        "path": bad,
                        "sha1": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                        "size": 1,
                        "url": "https://example.com/a.jar"
                    }}
                }]
            }))
            .unwrap();
            assert!(
                parse_loader_profile(&text, false).is_err(),
                "{bad} should be rejected"
            );
        }
    }

    #[test]
    fn profile_without_inherits_from_is_rejected() {
        let text = r#"{"id":"x","mainClass":"Main","libraries":[]}"#;
        assert!(parse_loader_profile(text, false).is_err());
    }

    #[test]
    fn profile_without_main_class_is_rejected() {
        let text = r#"{"id":"x","inheritsFrom":"1.21.1","libraries":[]}"#;
        assert!(parse_loader_profile(text, false).is_err());
    }

    #[test]
    fn library_without_downloads_or_url_is_rejected() {
        let text = r#"{"id":"x","inheritsFrom":"1.21.1","mainClass":"Main","libraries":[{"name":"a:b:1"}]}"#;
        assert!(parse_loader_profile(text, false).is_err());
    }

    #[test]
    fn http_library_url_is_rejected_without_allow_insecure() {
        let text = r#"{"id":"x","inheritsFrom":"1.21.1","mainClass":"Main","libraries":[{"name":"a:b:1","url":"http://example.invalid/"}]}"#;
        assert!(parse_loader_profile(text, false).is_err());
        assert!(
            parse_loader_profile(text, true).is_err(),
            "non-loopback http is rejected even with allow_insecure"
        );
        let loopback = r#"{"id":"x","inheritsFrom":"1.21.1","mainClass":"Main","libraries":[{"name":"a:b:1","url":"http://127.0.0.1:9/"}]}"#;
        assert!(parse_loader_profile(loopback, true).is_ok());
    }

    #[test]
    fn merge_prefers_loader_main_class_and_appends() {
        let base_text = include_str!("../../../tests/fixtures/version-1.21.1.json");
        let base = parse_version_json(base_text).unwrap();
        let profile_text =
            include_str!("../../../tests/fixtures/loaders/fabric-profile-1.21.1-0.16.9.json");
        let profile = parse_loader_profile(profile_text, false).unwrap();
        let merged = crate::merge_into_version(&base, &profile);
        assert_eq!(merged.id, "1.21.1", "merged id stays the Vanilla id");
        assert_eq!(
            merged.main_class,
            "net.fabricmc.loader.impl.launch.knot.KnotClient"
        );
        assert_eq!(
            merged.libraries.len(),
            base.libraries.len() + profile.libraries.len()
        );
        assert_eq!(
            merged.libraries[..base.libraries.len()],
            base.libraries[..],
            "Vanilla libraries come first, in order"
        );
        let merged_jvm = merged.arguments.as_ref().unwrap().jvm.len();
        let base_jvm = base.arguments.as_ref().unwrap().jvm.len();
        assert_eq!(merged_jvm, base_jvm + profile.arguments.jvm.len());
        assert!(
            merged.tweakers.is_empty(),
            "a Fabric profile carries no tweakers"
        );
    }

    /// The eight libraries Vanilla 1.21.1 and NeoForge 21.1.266
    /// both list (verified against the real Mojang version JSON
    /// and the real Prism Meta document): the exact overlap
    /// that used to put the same JAR twice on the launch
    /// classpath and made ModLauncher refuse the launch with
    /// `IllegalStateException: Duplicate key ...`.
    const OVERLAPPING_LIBRARIES: [&str; 8] = [
        "com.google.code.gson:gson:2.10.1",
        "com.google.guava:failureaccess:1.0.1",
        "com.google.guava:guava:32.1.2-jre",
        "com.mojang:logging:1.2.7",
        "commons-io:commons-io:2.15.1",
        "net.sf.jopt-simple:jopt-simple:5.0.4",
        "org.apache.commons:commons-lang3:3.14.0",
        "org.slf4j:slf4j-api:2.0.9",
    ];

    /// One library entry for an inline version/profile JSON:
    /// the artifact path is derived from the coordinates, the
    /// way the real metadata publishes it.
    fn library_entry(name: &str, sha1: &str) -> serde_json::Value {
        let path = crate::maven::maven_path(name).expect("test coordinate must parse");
        serde_json::json!({
            "name": name,
            "downloads": {"artifact": {
                "path": path,
                "sha1": sha1,
                "size": 1,
                "url": format!("https://example.com/{path}")
            }}
        })
    }

    /// A minimal Vanilla 1.21.1 version JSON: the eight
    /// libraries NeoForge repeats, plus the given
    /// Vanilla-only libraries.
    fn vanilla_1_21_1(extra: &[serde_json::Value]) -> String {
        let base_sha1 = "a".repeat(40);
        let mut libraries: Vec<serde_json::Value> = OVERLAPPING_LIBRARIES
            .iter()
            .map(|name| library_entry(name, &base_sha1))
            .collect();
        libraries.extend(extra.iter().cloned());
        serde_json::to_string(&serde_json::json!({
            "id": "1.21.1",
            "type": "release",
            "mainClass": "net.minecraft.client.main.Main",
            "downloads": {"client": {"sha1": "dddddddddddddddddddddddddddddddddddddddd", "size": 1, "url": "https://example.com/client.jar"}},
            "libraries": libraries,
            "arguments": {"game": [], "jvm": []}
        }))
        .unwrap()
    }

    /// A minimal NeoForge profile JSON with the given
    /// libraries, under the loader's main class.
    fn neoforge_profile(libraries: &[serde_json::Value]) -> String {
        serde_json::to_string(&serde_json::json!({
            "id": "neoforge-21.1.266",
            "inheritsFrom": "1.21.1",
            "mainClass": "io.github.zekerzhayard.forgewrapper.installer.Main",
            "libraries": libraries
        }))
        .unwrap()
    }

    /// The `group:artifact` of a library name.
    fn artifact_of(name: &str) -> String {
        let mut parts = name.split(':');
        format!(
            "{}:{}",
            parts.next().unwrap_or(""),
            parts.next().unwrap_or("")
        )
    }

    #[test]
    fn merge_dedupes_neoforge_libraries_repeated_in_vanilla() {
        // The live report: launching ATM10 (NeoForge 21.1.266,
        // 1.21.1) failed with `IllegalStateException: Duplicate
        // key .../gson-2.10.1.jar` — the profile repeats eight
        // libraries Vanilla already lists, so the merge must
        // collapse them to one entry each (the loader's).
        let base_sha1 = "a".repeat(40);
        let base_text = vanilla_1_21_1(&[
            library_entry("com.example:vanilla-only:1.0.0", &base_sha1),
            library_entry("com.example:vanilla-only-2:1.0.0", &base_sha1),
        ]);
        let base = parse_version_json(&base_text).unwrap();
        let loader_sha1 = "b".repeat(40);
        let mut profile_libs: Vec<serde_json::Value> = OVERLAPPING_LIBRARIES
            .iter()
            .map(|name| library_entry(name, &loader_sha1))
            .collect();
        profile_libs.push(library_entry(
            "io.github.zekerzhayard:ForgeWrapper:prism-2026-08-01",
            &loader_sha1,
        ));
        profile_libs.push(library_entry(
            "cpw.mods:bootstraplauncher:2.0.2",
            &loader_sha1,
        ));
        let profile = parse_loader_profile(&neoforge_profile(&profile_libs), false).unwrap();
        let merged = crate::merge_into_version(&base, &profile);
        // 2 Vanilla-only + 10 profile libraries; the 8 shared
        // ones appear once, as the loader's entries.
        assert_eq!(merged.libraries.len(), 12);
        assert_eq!(
            merged.libraries[..2]
                .iter()
                .map(|l| l.name.as_str())
                .collect::<Vec<_>>(),
            vec![
                "com.example:vanilla-only:1.0.0",
                "com.example:vanilla-only-2:1.0.0"
            ],
            "Vanilla-only libraries stay first, in order"
        );
        assert_eq!(
            merged.libraries[2..]
                .iter()
                .map(|l| l.name.as_str())
                .collect::<Vec<_>>(),
            profile
                .libraries
                .iter()
                .map(|l| l.name.as_str())
                .collect::<Vec<_>>(),
            "profile libraries follow, in profile order"
        );
        let mut artifacts: Vec<String> = merged
            .libraries
            .iter()
            .map(|l| artifact_of(&l.name))
            .collect();
        artifacts.sort();
        artifacts.dedup();
        assert_eq!(
            artifacts.len(),
            merged.libraries.len(),
            "no artifact may appear twice: {:?}",
            merged.libraries.iter().map(|l| &l.name).collect::<Vec<_>>()
        );
        let gson = merged
            .libraries
            .iter()
            .find(|l| l.name == "com.google.code.gson:gson:2.10.1")
            .expect("gson in the merged version");
        assert_eq!(
            gson.downloads
                .as_ref()
                .and_then(|d| d.artifact.as_ref())
                .map(|a| a.sha1.as_str()),
            Some(loader_sha1.as_str()),
            "the loader's gson entry is the one kept"
        );
    }

    #[test]
    fn merge_prefers_loader_version_on_version_conflict() {
        // Same artifact, different versions: the loader's
        // version wins — it is the version the loader was
        // tested against.
        let base = parse_version_json(&vanilla_1_21_1(&[])).unwrap();
        let loader_sha1 = "b".repeat(40);
        let profile = parse_loader_profile(
            &neoforge_profile(&[
                library_entry("com.google.code.gson:gson:2.10.2", &loader_sha1),
                library_entry("cpw.mods:bootstraplauncher:2.0.2", &loader_sha1),
            ]),
            false,
        )
        .unwrap();
        let merged = crate::merge_into_version(&base, &profile);
        // 7 remaining Vanilla libraries + 2 profile libraries.
        assert_eq!(merged.libraries.len(), 9);
        let gson: Vec<_> = merged
            .libraries
            .iter()
            .filter(|l| artifact_of(&l.name) == "com.google.code.gson:gson")
            .collect();
        assert_eq!(gson.len(), 1, "exactly one gson in the merged version");
        assert_eq!(gson[0].name, "com.google.code.gson:gson:2.10.2");
        assert_eq!(
            gson[0]
                .downloads
                .as_ref()
                .and_then(|d| d.artifact.as_ref())
                .map(|a| a.sha1.as_str()),
            Some(loader_sha1.as_str()),
            "the loader's gson entry is the one kept"
        );
    }

    #[test]
    fn merge_dedupes_repeated_libraries_inside_the_profile() {
        // A profile that lists the same artifact twice
        // (malformed upstream data) collapses to its first
        // entry — it must not reach the classpath twice either.
        let base = parse_version_json(&vanilla_1_21_1(&[])).unwrap();
        let loader_sha1 = "b".repeat(40);
        let profile = parse_loader_profile(
            &neoforge_profile(&[
                library_entry("com.google.code.gson:gson:2.10.1", &loader_sha1),
                library_entry("com.google.code.gson:gson:2.10.1", &loader_sha1),
                library_entry("cpw.mods:bootstraplauncher:2.0.2", &loader_sha1),
            ]),
            false,
        )
        .unwrap();
        let merged = crate::merge_into_version(&base, &profile);
        // 7 remaining Vanilla libraries + gson + bootstraplauncher.
        assert_eq!(merged.libraries.len(), 9);
        assert_eq!(
            merged
                .libraries
                .iter()
                .filter(|l| l.name == "com.google.code.gson:gson:2.10.1")
                .count(),
            1,
            "gson listed twice in the profile appears once"
        );
    }

    /// A minimal Vanilla 1.12.2 version JSON: legacy shape —
    /// no `arguments`, only the single-string
    /// `minecraftArguments`.
    fn vanilla_1_12_2_legacy() -> String {
        serde_json::to_string(&serde_json::json!({
            "id": "1.12.2",
            "type": "release",
            "mainClass": "net.minecraft.client.main.Main",
            "minecraftArguments": "--username ${auth_player_name} --version ${version_name} --gameDir ${game_directory} --assetsDir ${assets_root} --assetIndex ${assets_index_name} --uuid ${auth_uuid} --accessToken ${auth_access_token} --userType ${user_type} --versionType ${version_type}",
            "downloads": {"client": {"sha1": "dddddddddddddddddddddddddddddddddddddddd", "size": 1, "url": "https://example.com/client.jar"}},
            "libraries": []
        }))
        .unwrap()
    }

    /// A minimal classic Forge profile for 1.12.2: LaunchWrapper
    /// main class, one tweak class, the launchwrapper library.
    fn legacy_forge_profile_json() -> String {
        serde_json::to_string(&serde_json::json!({
            "id": "1.12.2-forge-14.23.5.2860",
            "inheritsFrom": "1.12.2",
            "mainClass": "net.minecraft.launchwrapper.Launch",
            "+tweakers": ["net.minecraftforge.fml.common.launcher.FMLTweaker"],
            "libraries": [library_entry("net.minecraft:launchwrapper:1.12", &"b".repeat(40))]
        }))
        .unwrap()
    }

    #[test]
    fn merge_keeps_legacy_minecraft_arguments_and_carries_tweakers() {
        // The legacy merge must NOT synthesize `arguments` for
        // a legacy base: `build_launch_command` reads game
        // arguments from `arguments.game` when `arguments` is
        // present and ignores `minecraft_arguments` — so
        // synthesizing it would drop the Vanilla legacy game
        // arguments (--username, --gameDir, ...) from the launch.
        let base = parse_version_json(&vanilla_1_12_2_legacy()).unwrap();
        let profile = parse_loader_profile(&legacy_forge_profile_json(), false).unwrap();
        assert_eq!(
            profile.tweakers,
            vec!["net.minecraftforge.fml.common.launcher.FMLTweaker"]
        );
        let merged = crate::merge_into_version(&base, &profile);
        assert_eq!(merged.id, "1.12.2");
        assert_eq!(merged.main_class, "net.minecraft.launchwrapper.Launch");
        assert_eq!(
            merged.tweakers,
            vec!["net.minecraftforge.fml.common.launcher.FMLTweaker"]
        );
        assert!(
            merged.arguments.is_none(),
            "merge must not synthesize `arguments` for a legacy base"
        );
        let raw = merged.minecraft_arguments.as_deref().unwrap();
        assert!(raw.contains("--username ${auth_player_name}"), "{raw}");
        assert!(raw.contains("--gameDir ${game_directory}"), "{raw}");
        assert_eq!(merged.libraries.len(), 1);
    }

    #[test]
    fn merge_appends_profile_game_args_to_the_legacy_string() {
        // A classic profile with a plain game argument: it is
        // appended to the legacy string, after the Vanilla
        // arguments — the launch still reads the whole string.
        let base = parse_version_json(&vanilla_1_12_2_legacy()).unwrap();
        let mut profile = parse_loader_profile(&legacy_forge_profile_json(), false).unwrap();
        profile
            .arguments
            .game
            .push(metadata_parser::ArgumentValue::Plain("--demo".to_string()));
        let merged = crate::merge_into_version(&base, &profile);
        assert!(merged.arguments.is_none());
        let raw = merged.minecraft_arguments.as_deref().unwrap();
        assert!(raw.ends_with(" --demo"), "{raw}");
        assert!(raw.contains("--username ${auth_player_name}"), "{raw}");
    }
}
