//! Safe inspection and extraction of modpack ZIPs (docs/06).
//!
//! Every archive is inspected *before* anything is extracted:
//!
//! - entry names are validated (no absolute paths, no `..`,
//!   no Windows drives — the same rule manifests use);
//! - the entry count, the total uncompressed size and the
//!   expansion ratio are capped, so a zip bomb cannot fill the
//!   disk;
//! - entries that are not regular files (directories, symlinks)
//!   are skipped, never followed;
//! - nothing inside the archive is ever executed — extraction
//!   only writes files; `.jar` mod files, scripts and binaries
//!   alike are inert data to the importer.
//!
//! Extraction is always confined under a destination directory
//! chosen by the caller.

use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

use crate::error::{ModpackError, Result};
use crate::manifest::{ParsedModpack, parse_manifest, parse_modlist_html, validate_relative_path};

/// Safety limits for a modpack archive.
pub const MAX_ENTRIES: usize = 10_000;
/// 1 GiB of uncompressed data.
pub const MAX_TOTAL_UNCOMPRESSED_BYTES: u64 = 1 << 30;
/// 512 MiB for a single entry.
pub const MAX_ENTRY_UNCOMPRESSED_BYTES: u64 = 512 << 20;
/// Expansion ratio (uncompressed / compressed) above which the
/// archive is treated as a zip bomb.
pub const MAX_EXPANSION_RATIO: u64 = 100;

/// The outcome of inspecting an archive: the parsed manifest
/// plus the entry list, so the caller can decide before
/// extracting.
#[derive(Debug, Clone)]
pub struct InspectedArchive {
    pub manifest: ParsedModpack,
    /// Names of every entry in the archive (validated).
    pub entries: Vec<String>,
    /// Total uncompressed size of all entries.
    pub total_uncompressed_bytes: u64,
}

/// Read and validate a modpack archive from bytes. The manifest
/// must be present at the archive root (`manifest.json`); a
/// `modlist.html` at the root is parsed best-effort.
pub fn inspect_archive(bytes: &[u8]) -> Result<InspectedArchive> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| ModpackError::InvalidZip(format!("could not open archive as ZIP: {e}")))?;
    let count = archive.len();
    if count == 0 {
        return Err(ModpackError::InvalidZip("archive is empty".to_string()));
    }
    if count > MAX_ENTRIES {
        return Err(ModpackError::InvalidZip(format!(
            "archive has {count} entries, more than the limit of {MAX_ENTRIES}"
        )));
    }
    let mut entries = Vec::with_capacity(count);
    let mut total_uncompressed: u64 = 0;
    let mut total_compressed: u64 = 0;
    let mut manifest_text: Option<String> = None;
    let mut modlist_text: Option<String> = None;
    for i in 0..count {
        let mut entry = archive.by_index(i).map_err(|e| {
            ModpackError::InvalidZip(format!("could not read archive entry {i}: {e}"))
        })?;
        let name = entry.name().to_string();
        // A-1: directory entries (`overrides/`) end in `/`, which
        // `validate_relative_path` rejects (empty segment). Skip
        // directories before validating, as `extract_overrides`
        // already does — but still validate the stripped name, so
        // a directory entry cannot smuggle in `..` either.
        if entry.is_dir() {
            let dir_name = name.trim_end_matches('/');
            let validated = validate_relative_path(dir_name).ok_or_else(|| {
                ModpackError::InvalidZip(format!("archive entry has an unsafe path: '{name}'"))
            })?;
            entries.push(validated);
            continue;
        }
        let validated = validate_relative_path(&name).ok_or_else(|| {
            ModpackError::InvalidZip(format!("archive entry has an unsafe path: '{name}'"))
        })?;
        let size = entry.size();
        if size > MAX_ENTRY_UNCOMPRESSED_BYTES {
            return Err(ModpackError::InvalidZip(format!(
                "archive entry '{name}' is {size} bytes, more than the limit of {MAX_ENTRY_UNCOMPRESSED_BYTES}"
            )));
        }
        total_uncompressed = total_uncompressed.saturating_add(size);
        total_compressed = total_compressed.saturating_add(entry.compressed_size());
        if total_uncompressed > MAX_TOTAL_UNCOMPRESSED_BYTES {
            return Err(ModpackError::InvalidZip(format!(
                "archive expands to more than {MAX_TOTAL_UNCOMPRESSED_BYTES} bytes"
            )));
        }
        entries.push(validated.clone());
        // Only the manifest (and the optional modlist) are read
        // during inspection; everything else is extracted later.
        if validated == "manifest.json" {
            let mut text = String::new();
            entry.read_to_string(&mut text).map_err(|e| {
                ModpackError::Manifest(format!("manifest.json is not valid UTF-8: {e}"))
            })?;
            manifest_text = Some(text);
        } else if validated == "modlist.html" {
            let mut text = String::new();
            if entry.read_to_string(&mut text).is_ok() {
                modlist_text = Some(text);
            }
        }
    }
    if total_compressed > 0 && total_uncompressed / total_compressed.max(1) > MAX_EXPANSION_RATIO {
        return Err(ModpackError::InvalidZip(format!(
            "archive expansion ratio is over {MAX_EXPANSION_RATIO}x (zip bomb?)"
        )));
    }
    let manifest_text = manifest_text.ok_or_else(|| {
        ModpackError::Manifest("archive has no manifest.json at its root".to_string())
    })?;
    let mut manifest = parse_manifest(&manifest_text)?;
    if let Some(html) = modlist_text {
        manifest.modlist_names = parse_modlist_html(&html);
    }
    Ok(InspectedArchive {
        manifest,
        entries,
        total_uncompressed_bytes: total_uncompressed,
    })
}

/// Extract the overrides directory of an inspected archive into
/// `destination` (the instance's `.minecraft` directory).
/// Entries outside the overrides directory are ignored.
/// Returns the list of extracted relative paths. Symlink entries
/// are skipped (the `zip` crate exposes them as files with a
/// unix mode symlink bit; they are never followed).
pub fn extract_overrides(
    bytes: &[u8],
    overrides_dir: &str,
    destination: &Path,
) -> Result<Vec<PathBuf>> {
    let prefix = format!("{overrides_dir}/");
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| ModpackError::InvalidZip(format!("could not open archive as ZIP: {e}")))?;
    let mut extracted = Vec::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| {
            ModpackError::InvalidZip(format!("could not read archive entry {i}: {e}"))
        })?;
        let name = entry.name().to_string();
        let Some(relative) = name.strip_prefix(&prefix) else {
            continue;
        };
        if relative.is_empty() || entry.is_dir() {
            continue;
        }
        // Skip symlinks: never follow a link out of the
        // destination directory.
        if is_symlink(&entry) {
            tracing::warn!(entry = %name, "skipping symlink entry in modpack archive");
            continue;
        }
        let relative = validate_relative_path(relative).ok_or_else(|| {
            ModpackError::InvalidZip(format!("archive entry has an unsafe path: '{name}'"))
        })?;
        let target = destination.join(&relative);
        // Defence in depth: the validated relative path cannot
        // escape, but check the joined path anyway.
        if !target.starts_with(destination) {
            return Err(ModpackError::InvalidZip(format!(
                "archive entry escapes the destination: '{name}'"
            )));
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut file = std::fs::File::create(&target)?;
        std::io::copy(&mut entry, &mut file)?;
        extracted.push(PathBuf::from(relative));
    }
    Ok(extracted)
}

fn is_symlink(entry: &zip::read::ZipFile<'_, Cursor<&[u8]>>) -> bool {
    // Unix symlink bit: file type 0o120000 in the mode.
    entry
        .unix_mode()
        .is_some_and(|mode| mode & 0o170000 == 0o120000)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn build_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut buf = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut buf);
            let options = zip::write::SimpleFileOptions::default();
            for (name, data) in entries {
                zip.start_file(*name, options).unwrap();
                zip.write_all(data).unwrap();
            }
            zip.finish().unwrap();
        }
        buf.into_inner()
    }

    const MANIFEST: &str = r#"{
        "formatVersion": 1, "game": "minecraft", "versionId": "1.0",
        "name": "Zip Pack",
        "files": [],
        "dependencies": {"minecraft": "1.21.1", "fabric-loader": "0.16.9"},
        "overrides": "overrides"
    }"#;

    #[test]
    fn inspects_valid_archive() {
        let bytes = build_zip(&[
            ("manifest.json", MANIFEST.as_bytes()),
            ("overrides/config/test.cfg", b"key=value"),
            ("overrides/mods/readme.txt", b"hello"),
        ]);
        let inspected = inspect_archive(&bytes).expect("valid archive");
        assert_eq!(inspected.manifest.name, "Zip Pack");
        assert_eq!(inspected.entries.len(), 3);
    }

    #[test]
    fn rejects_archive_without_manifest() {
        let bytes = build_zip(&[("overrides/x.txt", b"x")]);
        assert!(matches!(
            inspect_archive(&bytes),
            Err(ModpackError::Manifest(_))
        ));
    }

    #[test]
    fn rejects_path_traversal_entry() {
        let bytes = build_zip(&[
            ("manifest.json", MANIFEST.as_bytes()),
            ("../evil.txt", b"evil"),
        ]);
        assert!(matches!(
            inspect_archive(&bytes),
            Err(ModpackError::InvalidZip(_))
        ));
    }

    #[test]
    fn rejects_absolute_entry() {
        let bytes = build_zip(&[
            ("manifest.json", MANIFEST.as_bytes()),
            ("/tmp/evil.txt", b"evil"),
        ]);
        assert!(matches!(
            inspect_archive(&bytes),
            Err(ModpackError::InvalidZip(_))
        ));
    }

    #[test]
    fn rejects_non_zip() {
        assert!(matches!(
            inspect_archive(b"this is not a zip"),
            Err(ModpackError::InvalidZip(_))
        ));
    }

    #[test]
    fn extracts_overrides_only() {
        let bytes = build_zip(&[
            ("manifest.json", MANIFEST.as_bytes()),
            ("overrides/config/test.cfg", b"key=value"),
            ("other.txt", b"ignored"),
        ]);
        let dir = std::env::temp_dir().join("aether-modpack-test-overrides");
        let _ = std::fs::remove_dir_all(&dir);
        let extracted = extract_overrides(&bytes, "overrides", &dir).expect("extract");
        assert_eq!(extracted, vec![PathBuf::from("config/test.cfg")]);
        assert_eq!(
            std::fs::read_to_string(dir.join("config/test.cfg")).unwrap(),
            "key=value"
        );
        assert!(!dir.join("other.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
