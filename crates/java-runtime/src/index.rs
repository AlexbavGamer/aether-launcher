//! Parsing and validation of Mojang's Java runtime index and
//! per-release manifests.
//!
//! Source of truth is the public index at
//! `https://launchermeta.mojang.com/v1/products/java-runtime/2ec0cc96c44e5a76b9c8b7c39df7210883d12871/all.json`
//! (same host as the version manifest). Its shape, verified against
//! the live index:
//!
//! ```json
//! {
//!   "linux": {
//!     "java-runtime-gamma": [
//!       {
//!         "availability": {"group": 5753, "progress": 100},
//!         "manifest": {"sha1": "…", "size": 82705,
//!                      "url": "https://piston-meta.mojang.com/v1/packages/…/manifest.json"},
//!         "version": {"name": "17.0.21.1-1", "released": "2026-11-30T12:19:35+00:00"}
//!       }
//!     ]
//!   }
//! }
//! ```
//!
//! A release manifest (`{"files": {…}}`) lists one entry per path:
//! `{"type": "file", "downloads": {"lzma": {sha1,size,url}, "raw":
//! {…}}, "executable": true}`, `{"type": "directory"}` or
//! `{"type": "link", "target": "../java.base/…"}`. Every entry is
//! validated here before anything is downloaded or written: paths
//! must be relative and contained, hashes must be 40-hex SHA-1,
//! sizes must be positive, download URLs must be HTTPS (loopback
//! `http://` only when the caller explicitly allows it for tests).

use std::collections::HashMap;

use launcher_core::Platform;
use serde::{Deserialize, Serialize};

use crate::JavaRuntimeError;

/// Map a platform to the key Mojang uses for it in the runtime
/// index. The index keys are `gamecore`, `linux`, `linux-i386`,
/// `mac-os`, `mac-os-arm64`, `windows-arm64`, `windows-x64` and
/// `windows-x86` — note that 64-bit Linux is plain `linux`, there
/// is no `linux-x64` key, and there is no Linux/arm64 runtime at
/// all (`None`).
pub fn platform_key(platform: Platform) -> Option<&'static str> {
    use launcher_core::{Arch, Os};
    match (platform.os, platform.arch) {
        (Os::Linux, Arch::X86_64) => Some("linux"),
        (Os::Linux, Arch::X86) => Some("linux-i386"),
        (Os::MacOs, Arch::X86_64) => Some("mac-os"),
        (Os::MacOs, Arch::Aarch64) => Some("mac-os-arm64"),
        (Os::Windows, Arch::X86_64) => Some("windows-x64"),
        (Os::Windows, Arch::X86) => Some("windows-x86"),
        (Os::Windows, Arch::Aarch64) => Some("windows-arm64"),
        _ => None,
    }
}

/// Component published by Mojang for a Java major version, when the
/// version JSON does not name one. `jre-legacy` is Java 8,
/// `java-runtime-alpha` Java 16, `java-runtime-gamma` Java 17,
/// `java-runtime-delta` Java 21 and `java-runtime-epsilon` Java 25
/// (`java-runtime-beta` is also Java 17; `gamma` is the component
/// the version JSONs name, so it is the one used here).
pub fn component_for_major(major: u32) -> Option<&'static str> {
    match major {
        8 => Some("jre-legacy"),
        16 => Some("java-runtime-alpha"),
        17 => Some("java-runtime-gamma"),
        21 => Some("java-runtime-delta"),
        25 => Some("java-runtime-epsilon"),
        _ => None,
    }
}

/// Major version parsed from a runtime version name
/// (`"17.0.21.1-1"` → 17, `"8u202"` → 8). `None` when the name does
/// not start with a number.
pub fn version_name_major(name: &str) -> Option<u32> {
    let digits: String = name.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse().ok()
    }
}

/// A SHA-1/size/URL triple, as published for manifests, manifest
/// files and per-file downloads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadInfo {
    pub sha1: String,
    pub size: u64,
    pub url: String,
}

/// One release of one component on one platform, from the index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeRelease {
    #[serde(default)]
    pub availability: ReleaseAvailability,
    pub manifest: DownloadInfo,
    pub version: ReleaseVersion,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ReleaseAvailability {
    #[serde(default)]
    pub group: u32,
    /// Rollout progress 0–100; 100 means fully available.
    #[serde(default)]
    pub progress: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseVersion {
    /// e.g. `"17.0.21.1-1"`. Used as the directory name under
    /// `<data-root>/java/<component>/`.
    pub name: String,
    /// ISO 8601 timestamp, e.g. `"2026-11-30T12:19:35+00:00"`.
    /// Lexicographic order matches chronological order.
    #[serde(default)]
    pub released: String,
}

/// The runtime index: platform key → component → releases.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeIndex {
    #[serde(flatten)]
    pub platforms: HashMap<String, HashMap<String, Vec<RuntimeRelease>>>,
}

impl RuntimeIndex {
    /// Parse and validate an index document.
    pub fn parse(text: &str, allow_insecure: bool) -> Result<Self, JavaRuntimeError> {
        let index: RuntimeIndex =
            serde_json::from_str(text).map_err(|e| JavaRuntimeError::Parse(e.to_string()))?;
        if index.platforms.is_empty() {
            return Err(JavaRuntimeError::Parse(
                "java runtime index has no platforms".to_string(),
            ));
        }
        for (platform, components) in &index.platforms {
            for (component, releases) in components {
                validate_name(component, "component")?;
                for release in releases {
                    validate_download_info(&release.manifest, allow_insecure).map_err(|e| {
                        JavaRuntimeError::Parse(format!(
                            "invalid manifest for {platform}/{component} {}: {e}",
                            release.version.name
                        ))
                    })?;
                    validate_name(&release.version.name, "version name")?;
                    if release.version.released.trim().is_empty() {
                        return Err(JavaRuntimeError::Parse(format!(
                            "release {} of {platform}/{component} has no release date",
                            release.version.name
                        )));
                    }
                }
            }
        }
        Ok(index)
    }

    /// Releases of `component` on `platform`, if the index lists
    /// the combination at all.
    pub fn releases(&self, platform: Platform, component: &str) -> Option<&[RuntimeRelease]> {
        let key = platform_key(platform)?;
        self.platforms
            .get(key)
            .and_then(|components| components.get(component))
            .map(Vec::as_slice)
    }

    /// The release to install: fully rolled out (`progress == 100`)
    /// when one exists, otherwise the furthest along; newest
    /// `released` date wins within that group.
    pub fn select_release(
        &self,
        platform: Platform,
        component: &str,
    ) -> Result<&RuntimeRelease, JavaRuntimeError> {
        let releases = self.releases(platform, component).ok_or_else(|| {
            JavaRuntimeError::NotAvailable(format!(
                "no Java runtime {component} for platform {}",
                platform_key(platform).unwrap_or("unknown")
            ))
        })?;
        if releases.is_empty() {
            return Err(JavaRuntimeError::NotAvailable(format!(
                "no Java runtime {component} for platform {}",
                platform_key(platform).unwrap_or("unknown")
            )));
        }
        let fully_available = releases.iter().any(|r| r.availability.progress >= 100);
        let mut candidates: Vec<&RuntimeRelease> = releases
            .iter()
            .filter(|r| !fully_available || r.availability.progress >= 100)
            .collect();
        candidates.sort_by(|a, b| {
            b.availability
                .progress
                .cmp(&a.availability.progress)
                .then(b.version.released.cmp(&a.version.released))
        });
        candidates.into_iter().next().ok_or_else(|| {
            JavaRuntimeError::NotAvailable(format!(
                "no Java runtime {component} for platform {}",
                platform_key(platform).unwrap_or("unknown")
            ))
        })
    }
}

/// One entry of a release manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeFileEntry {
    /// `"file"`, `"directory"` or `"link"`.
    #[serde(rename = "type")]
    pub kind: FileKind,
    /// Download variants by name (`"raw"`, `"lzma"`). Absent for
    /// directories and links.
    #[serde(default)]
    pub downloads: Option<HashMap<String, DownloadInfo>>,
    /// Set the executable bit (Unix) after installing the file.
    #[serde(default)]
    pub executable: bool,
    /// Symlink target, for `link` entries. Relative to the link's
    /// parent directory.
    #[serde(default)]
    pub target: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileKind {
    File,
    Directory,
    Link,
}

/// A release manifest: relative path → entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeManifest {
    pub files: HashMap<String, RuntimeFileEntry>,
}

impl RuntimeManifest {
    /// Parse and validate a manifest document. Every path and every
    /// download is checked; the first problem is an error.
    pub fn parse(text: &str, allow_insecure: bool) -> Result<Self, JavaRuntimeError> {
        let manifest: RuntimeManifest =
            serde_json::from_str(text).map_err(|e| JavaRuntimeError::Parse(e.to_string()))?;
        if manifest.files.is_empty() {
            return Err(JavaRuntimeError::Parse(
                "java runtime manifest has no files".to_string(),
            ));
        }
        for (path, entry) in &manifest.files {
            validate_relative_path(path)?;
            match entry.kind {
                FileKind::File => {
                    let downloads = entry.downloads.as_ref().ok_or_else(|| {
                        JavaRuntimeError::Parse(format!("file {path} has no downloads"))
                    })?;
                    if !downloads.contains_key("raw") && !downloads.contains_key("lzma") {
                        return Err(JavaRuntimeError::Parse(format!(
                            "file {path} has neither a raw nor an lzma download"
                        )));
                    }
                    for (kind, info) in downloads {
                        if kind != "raw" && kind != "lzma" {
                            return Err(JavaRuntimeError::Parse(format!(
                                "file {path} has unknown download kind {kind}"
                            )));
                        }
                        validate_download_info(info, allow_insecure).map_err(|e| {
                            JavaRuntimeError::Parse(format!(
                                "invalid {kind} download for {path}: {e}"
                            ))
                        })?;
                    }
                    if entry.target.is_some() {
                        return Err(JavaRuntimeError::Parse(format!(
                            "file {path} must not have a symlink target"
                        )));
                    }
                }
                FileKind::Directory => {
                    if entry.downloads.is_some() || entry.target.is_some() {
                        return Err(JavaRuntimeError::Parse(format!(
                            "directory {path} must not have downloads or a target"
                        )));
                    }
                }
                FileKind::Link => {
                    let target = entry.target.as_deref().ok_or_else(|| {
                        JavaRuntimeError::Parse(format!("link {path} has no target"))
                    })?;
                    if !link_target_stays_inside(path, target) {
                        return Err(JavaRuntimeError::Parse(format!(
                            "link {path} target {target:?} escapes the runtime directory"
                        )));
                    }
                    if entry.downloads.is_some() {
                        return Err(JavaRuntimeError::Parse(format!(
                            "link {path} must not have downloads"
                        )));
                    }
                }
            }
        }
        Ok(manifest)
    }

    /// Total bytes to download when preferring `raw` (falling back
    /// to `lzma` per file), for progress reporting.
    pub fn total_download_size(&self) -> u64 {
        self.files
            .values()
            .filter(|e| e.kind == FileKind::File)
            .filter_map(|e| {
                let downloads = e.downloads.as_ref()?;
                downloads
                    .get("raw")
                    .or_else(|| downloads.get("lzma"))
                    .map(|info| info.size)
            })
            .sum()
    }
}

/// A component or version name as used in a directory name: no
/// separators, no `..`, no empty string. Names come from the
/// Mojang index (external data), so they are checked before they
/// touch the filesystem.
pub fn validate_name(name: &str, what: &str) -> Result<(), JavaRuntimeError> {
    if name.is_empty()
        || name == ".."
        || name.contains(['/', '\\', '\0'])
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+'))
    {
        return Err(JavaRuntimeError::Parse(format!(
            "invalid java runtime {what}: {name:?}"
        )));
    }
    Ok(())
}

/// A manifest path must be relative, use `/` separators, and never
/// escape its root: no empty segments, no `.`/`..`, no backslash,
/// no leading `/`, no NUL.
pub fn validate_relative_path(path: &str) -> Result<(), JavaRuntimeError> {
    if path.is_empty()
        || path.starts_with('/')
        || path.contains(['\\', '\0'])
        || path
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return Err(JavaRuntimeError::Parse(format!(
            "unsafe java runtime path: {path:?}"
        )));
    }
    Ok(())
}

/// Is a symlink `target` (relative to the link's parent
/// directory) safe — i.e. does it resolve to a path inside the
/// runtime directory? Real Mojang manifests link the per-module
/// legal files back to `java.base` with targets like
/// `../java.base/LICENSE`, so a plain `validate_relative_path`
/// (which rejects every `..`) would reject every real runtime.
/// The target is resolved lexically against the link's parent
/// directory: `..` pops one directory and fails when it would
/// leave the root; absolute targets, backslashes and empty
/// segments are rejected outright.
pub fn link_target_stays_inside(link_path: &str, target: &str) -> bool {
    if target.is_empty() || target.starts_with('/') || target.contains(['\\', '\0']) {
        return false;
    }
    let mut depth = link_path
        .rsplit_once('/')
        .map(|(parent, _)| parent.split('/').filter(|s| !s.is_empty()).count())
        .unwrap_or(0);
    for seg in target.split('/') {
        match seg {
            "" | "." => return false,
            ".." => {
                if depth == 0 {
                    return false;
                }
                depth -= 1;
            }
            _ => depth += 1,
        }
    }
    true
}

/// SHA-1 of zero bytes. Mojang's jre-legacy manifest legitimately
/// lists one empty file — `lib/security/trusted.libraries` — with
/// this hash and `size: 0`. A zero-size download is only accepted
/// with exactly this hash: an empty file cannot have any other
/// SHA-1, so `size == 0` with a different hash is still a
/// malformed manifest.
pub const EMPTY_CONTENT_SHA1: &str = "da39a3ee5e6b4b0d3255bfef95601890afd80709";

fn validate_download_info(
    info: &DownloadInfo,
    allow_insecure: bool,
) -> Result<(), JavaRuntimeError> {
    if info.sha1.len() != 40 || !info.sha1.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(JavaRuntimeError::Parse(format!(
            "invalid sha1 for {}: {:?}",
            info.url, info.sha1
        )));
    }
    if info.size == 0 && !info.sha1.eq_ignore_ascii_case(EMPTY_CONTENT_SHA1) {
        return Err(JavaRuntimeError::Parse(format!(
            "invalid size for {}: 0",
            info.url
        )));
    }
    if info.url.starts_with("https://") {
        return Ok(());
    }
    if allow_insecure
        && (info.url.starts_with("http://127.0.0.1")
            || info.url.starts_with("http://localhost")
            || info.url.starts_with("http://[::1]"))
    {
        return Ok(());
    }
    Err(JavaRuntimeError::Parse(format!(
        "refusing non-HTTPS download url: {}",
        info.url
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use launcher_core::{Arch, Os};

    /// Minimal index fixture: one platform, one component, one
    /// release. Served by the integration tests as well.
    pub fn fixture_index_json(base: &str) -> String {
        let manifest_sha1 = "a9993e364706816aba3e25717850c26c9cd0d89d";
        format!(
            r#"{{
              "linux": {{
                "java-runtime-gamma": [{{
                  "availability": {{"group": 1, "progress": 100}},
                  "manifest": {{"sha1": "{manifest_sha1}", "size": 123,
                                "url": "{base}/gamma-manifest.json"}},
                  "version": {{"name": "17.0.2-test", "released": "2024-01-01T00:00:00+00:00"}}
                }}]
              }},
              "windows-x64": {{ "java-runtime-gamma": [] }}
            }}"#
        )
    }

    /// Minimal manifest fixture: a raw file, an lzma-only file, a
    /// symlink and an executable, plus a directory entry.
    pub fn fixture_manifest_json(base: &str, raw: &DownloadInfo, lzma: &DownloadInfo) -> String {
        format!(
            r#"{{
              "files": {{
                "bin": {{"type": "directory"}},
                "bin/java": {{
                  "type": "file", "executable": true,
                  "downloads": {{"raw": {{"sha1": "{}", "size": {}, "url": "{}/bin-java"}}}}
                }},
                "bin/tool": {{
                  "type": "file",
                  "downloads": {{"lzma": {{"sha1": "{}", "size": {}, "url": "{}/bin-tool"}}}}
                }},
                "lib/data.txt": {{
                  "type": "file",
                  "downloads": {{"raw": {{"sha1": "{}", "size": {}, "url": "{}/data"}}}}
                }},
                "bin/java-link": {{"type": "link", "target": "java"}}
              }}
            }}"#,
            raw.sha1, raw.size, base, lzma.sha1, lzma.size, base, raw.sha1, raw.size, base,
        )
    }

    fn platform() -> Platform {
        Platform {
            os: Os::Linux,
            arch: Arch::X86_64,
        }
    }

    #[test]
    fn platform_keys_match_the_live_index() {
        assert_eq!(
            platform_key(Platform {
                os: Os::Linux,
                arch: Arch::X86_64
            }),
            Some("linux")
        );
        assert_eq!(
            platform_key(Platform {
                os: Os::MacOs,
                arch: Arch::Aarch64
            }),
            Some("mac-os-arm64")
        );
        assert_eq!(
            platform_key(Platform {
                os: Os::Windows,
                arch: Arch::X86_64
            }),
            Some("windows-x64")
        );
        // Mojang publishes no Linux/arm64 runtime.
        assert_eq!(
            platform_key(Platform {
                os: Os::Linux,
                arch: Arch::Aarch64
            }),
            None
        );
    }

    #[test]
    fn component_for_major_mapping() {
        assert_eq!(component_for_major(8), Some("jre-legacy"));
        assert_eq!(component_for_major(17), Some("java-runtime-gamma"));
        assert_eq!(component_for_major(21), Some("java-runtime-delta"));
        assert_eq!(component_for_major(25), Some("java-runtime-epsilon"));
        assert_eq!(component_for_major(22), None);
        assert_eq!(version_name_major("17.0.21.1-1"), Some(17));
        assert_eq!(version_name_major("8u202"), Some(8));
        assert_eq!(version_name_major("beta"), None);
    }

    #[test]
    fn index_fixture_parses_and_selects() {
        let index = RuntimeIndex::parse(&fixture_index_json("http://127.0.0.1:9"), true).unwrap();
        let release = index
            .select_release(platform(), "java-runtime-gamma")
            .unwrap();
        assert_eq!(release.version.name, "17.0.2-test");
        assert!(
            index
                .select_release(platform(), "java-runtime-delta")
                .is_err()
        );
        assert!(
            index
                .select_release(
                    Platform {
                        os: Os::Linux,
                        arch: Arch::Aarch64
                    },
                    "java-runtime-gamma"
                )
                .is_err()
        );
    }

    #[test]
    fn manifest_fixture_parses() {
        let raw = DownloadInfo {
            sha1: "a9993e364706816aba3e25717850c26c9cd0d89d".to_string(),
            size: 3,
            url: "https://example.com/bin-java".to_string(),
        };
        let lzma = DownloadInfo {
            sha1: "a9993e364706816aba3e25717850c26c9cd0d89d".to_string(),
            size: 3,
            url: "https://example.com/bin-tool".to_string(),
        };
        let manifest = RuntimeManifest::parse(
            &fixture_manifest_json("https://example.com", &raw, &lzma),
            false,
        )
        .unwrap();
        assert_eq!(manifest.files.len(), 5);
        assert_eq!(manifest.files["bin/java"].kind, FileKind::File);
        assert!(manifest.files["bin/java"].executable);
        assert_eq!(manifest.files["bin/java-link"].kind, FileKind::Link);
        assert_eq!(
            manifest.files["bin/java-link"].target.as_deref(),
            Some("java")
        );
        assert_eq!(manifest.total_download_size(), 9);
    }

    #[test]
    fn unsafe_paths_are_rejected() {
        for bad in [
            "",
            "/abs/path",
            "../escape",
            "a//b",
            "a/./b",
            "a\\b",
            "a/../b",
        ] {
            assert!(validate_relative_path(bad).is_err(), "{bad}");
        }
        assert!(validate_relative_path("bin/java").is_ok());
        assert!(validate_relative_path("../x").is_err());
        for bad in ["", "..", "a/b", "a\\b", "a b", "a:b"] {
            assert!(validate_name(bad, "component").is_err(), "{bad}");
        }
        assert!(validate_name("java-runtime-gamma", "component").is_ok());
        assert!(validate_name("17.0.2-test", "version name").is_ok());
    }

    #[test]
    fn manifest_with_traversal_link_target_is_rejected() {
        let text = r#"{"files": {
            "bin/java": {"type": "link", "target": "../../evil"}
        }}"#;
        assert!(RuntimeManifest::parse(text, false).is_err());
    }

    #[test]
    fn link_target_stays_inside_allows_mojang_legal_links() {
        // Real Mojang manifests link the per-module legal files
        // back to java.base (`legal/java.compiler/LICENSE` ->
        // `../java.base/LICENSE`): the `..` stays inside the
        // runtime directory, so it must parse.
        assert!(link_target_stays_inside(
            "legal/java.compiler/LICENSE",
            "../java.base/LICENSE"
        ));
        assert!(link_target_stays_inside(
            "legal/java.compiler/ADDITIONAL_LICENSE_INFO",
            "../java.base/ADDITIONAL_LICENSE_INFO"
        ));
        assert!(link_target_stays_inside("bin/java-link", "java"));
        // Escapes are still rejected.
        assert!(!link_target_stays_inside("legal/LICENSE", "../../evil"));
        assert!(!link_target_stays_inside("LICENSE", "../evil"));
        assert!(!link_target_stays_inside("bin/java-link", "/etc/passwd"));
        assert!(!link_target_stays_inside("bin/java-link", "a//b"));
        assert!(!link_target_stays_inside("bin/java-link", ""));
    }

    #[test]
    fn manifest_with_mojang_legal_link_parses() {
        // The shape of a real Mojang runtime manifest: a link
        // whose target climbs one directory to a sibling module.
        // Before the fix this failed `parse` (`validate_relative_
        // path` rejected every `..`), so no real Mojang runtime
        // could ever be installed.
        let text = r#"{"files": {
            "legal/java.base/LICENSE": {"type": "file",
                "downloads": {"raw": {"sha1": "a9993e364706816aba3e25717850c26c9cd0d89d",
                                      "size": 3, "url": "https://example.com/LICENSE"}}},
            "legal/java.compiler/LICENSE": {"type": "link", "target": "../java.base/LICENSE"}
        }}"#;
        let manifest = RuntimeManifest::parse(text, false).unwrap();
        assert_eq!(manifest.files.len(), 2);
    }

    #[test]
    fn empty_file_with_empty_content_hash_is_accepted() {
        // The real jre-legacy manifest lists `lib/security/
        // trusted.libraries` as an empty file (size 0, SHA-1 of
        // zero bytes). Before the fix this failed `parse` and no
        // Java 8 runtime could ever be downloaded.
        let empty = DownloadInfo {
            sha1: EMPTY_CONTENT_SHA1.to_string(),
            size: 0,
            url: "https://piston-data.mojang.com/v1/objects/da39a3ee5e6b4b0d3255bfef95601890afd80709/trusted.libraries".to_string(),
        };
        assert!(validate_download_info(&empty, false).is_ok());
        // Same hash in uppercase is the same hash.
        let upper = DownloadInfo {
            sha1: EMPTY_CONTENT_SHA1.to_uppercase(),
            size: 0,
            url: "https://example.com/empty".to_string(),
        };
        assert!(validate_download_info(&upper, false).is_ok());
        // Size 0 with any other hash is still malformed: an
        // empty file cannot hash to anything else.
        let wrong_hash = DownloadInfo {
            sha1: "a9993e364706816aba3e25717850c26c9cd0d89d".to_string(),
            size: 0,
            url: "https://example.com/empty".to_string(),
        };
        assert!(validate_download_info(&wrong_hash, false).is_err());
        // Non-empty files are unchanged.
        let normal = DownloadInfo {
            sha1: "a9993e364706816aba3e25717850c26c9cd0d89d".to_string(),
            size: 3,
            url: "https://example.com/file".to_string(),
        };
        assert!(validate_download_info(&normal, false).is_ok());
    }

    #[test]
    fn manifest_with_empty_trusted_libraries_parses() {
        // The exact shape of the real jre-legacy manifest entry.
        let text = r#"{"files": {
            "lib/security": {"type": "directory"},
            "lib/security/trusted.libraries": {"type": "file",
                "downloads": {"raw": {"sha1": "da39a3ee5e6b4b0d3255bfef95601890afd80709",
                                      "size": 0, "url": "https://piston-data.mojang.com/v1/objects/da39a3ee5e6b4b0d3255bfef95601890afd80709/trusted.libraries"}}}
        }}"#;
        let manifest = RuntimeManifest::parse(text, false).unwrap();
        assert_eq!(manifest.files.len(), 2);
        assert_eq!(manifest.total_download_size(), 0);
    }

    #[test]
    fn manifest_with_non_https_download_is_rejected() {
        let text = r#"{"files": {
            "bin/java": {"type": "file",
                "downloads": {"raw": {"sha1": "a9993e364706816aba3e25717850c26c9cd0d89d",
                                      "size": 3, "url": "http://example.com/java"}}}
        }}"#;
        assert!(RuntimeManifest::parse(text, false).is_err());
    }

    #[test]
    fn index_with_empty_platforms_is_rejected() {
        assert!(RuntimeIndex::parse("{}", true).is_err());
        assert!(RuntimeIndex::parse("{oops", true).is_err());
    }
}
