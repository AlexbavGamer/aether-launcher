//! Instance backup (export) and restore (import).
//!
//! A backup is a ZIP with, at its root:
//!
//! - `backup.json` — the manifest (`BackupManifest`): instance
//!   name, game version, loader, what was included;
//! - `instance.json` — the instance record as exported (the
//!   restore rewrites its id and directory);
//! - the selected user-data directories under `minecraft/`
//!   (`saves/`, `mods/`, `resourcepacks/`, `shaderpacks/`,
//!   `config/`, plus `options.txt`).
//!
//! Game files (`libraries/`, `meta/`, `assets/`, natives) are
//! **not** backed up: they are re-downloaded with "Instalar
//! Vanilla" after a restore, which keeps backups small and
//! portable. A restored instance therefore starts as
//! `NotInstalled` (the caller marks it so explicitly).
//!
//! Backups written before the shared layout used the
//! `.minecraft/` prefix instead of `minecraft/`; `extract_backup`
//! accepts both, so old backups still restore.
//!
//! Safety follows the modpack importer: every archive is
//! inspected before anything is extracted (no absolute paths, no
//! `..`, no Windows drives), with caps on entries (10.000),
//! total uncompressed size (1 GiB), single-entry size
//! (512 MiB) and expansion ratio (100x); symlinks are skipped
//! and nothing in the archive is ever executed.

use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};

use chrono::Utc;
use launcher_core::Instance;

use crate::error::{ModError, Result};
use crate::model::{BackupManifest, BackupSelection};
use crate::resources::validate_zip_path;

/// Safety limits for a backup archive (same as the modpack
/// importer, docs/06).
pub const MAX_ENTRIES: usize = 10_000;
/// 1 GiB of uncompressed data.
pub const MAX_TOTAL_UNCOMPRESSED_BYTES: u64 = 1 << 30;
/// 512 MiB for a single entry.
pub const MAX_ENTRY_UNCOMPRESSED_BYTES: u64 = 512 << 20;
/// Expansion ratio above which the archive is treated as a zip bomb.
pub const MAX_EXPANSION_RATIO: u64 = 100;

/// The outcome of inspecting a backup archive before restoring
/// it: the manifest, the exported instance record, and the entry
/// list.
#[derive(Debug, Clone)]
pub struct InspectedBackup {
    pub manifest: BackupManifest,
    /// The exported `instance.json`, parsed.
    pub instance: Instance,
    pub entries: Vec<String>,
    pub total_uncompressed_bytes: u64,
}

/// Directories inside `minecraft/` that a selection maps to.
fn selected_dirs(selection: &BackupSelection) -> Vec<&'static str> {
    let mut dirs = Vec::new();
    if selection.saves {
        dirs.push("saves");
    }
    if selection.mods {
        dirs.push("mods");
    }
    if selection.resource_packs {
        dirs.push("resourcepacks");
    }
    if selection.shaders {
        dirs.push("shaderpacks");
    }
    if selection.config {
        dirs.push("config");
    }
    dirs
}

/// Export an instance to a backup ZIP at `output_path`.
/// `instance_dir` is the instance root (contains `instance.json`
/// and `minecraft/`). Returns the written path and the manifest.
pub fn export_backup(
    instance: &Instance,
    instance_dir: &Path,
    selection: &BackupSelection,
    output_path: &Path,
) -> Result<(PathBuf, BackupManifest)> {
    let mc_dir = instance_dir.join("minecraft");

    // Collect every file to include first, so the manifest can
    // list the exact entries the archive will contain.
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    for dir in selected_dirs(selection) {
        let dir_path = mc_dir.join(dir);
        if !dir_path.is_dir() {
            continue;
        }
        let mut stack = vec![dir_path.clone()];
        let mut found_files = Vec::new();
        while let Some(current) = stack.pop() {
            let mut names: Vec<_> = match std::fs::read_dir(&current) {
                Ok(entries) => entries.flatten().map(|e| e.path()).collect(),
                Err(_) => continue,
            };
            names.sort();
            for path in names {
                let file_type = match std::fs::symlink_metadata(&path) {
                    Ok(meta) => meta.file_type(),
                    Err(_) => continue,
                };
                if file_type.is_symlink() {
                    tracing::warn!(path = %path.display(), "skipping symlink in backup");
                    continue;
                }
                if file_type.is_dir() {
                    stack.push(path);
                } else if file_type.is_file() {
                    found_files.push(path);
                }
            }
        }
        found_files.sort();
        for path in found_files {
            let relative = path
                .strip_prefix(instance_dir)
                .map_err(|_| ModError::Operation("backup path escapes the instance".into()))?;
            let name = relative.to_string_lossy().replace('\\', "/");
            let size = path.metadata().map(|m| m.len()).unwrap_or(0);
            if size > MAX_ENTRY_UNCOMPRESSED_BYTES {
                tracing::warn!(entry = %name, "skipping oversized file in backup");
                continue;
            }
            files.push((name, path));
        }
    }
    // options.txt (a file, not a directory).
    if selection.options && mc_dir.join("options.txt").is_file() {
        files.push((
            "minecraft/options.txt".to_string(),
            mc_dir.join("options.txt"),
        ));
    }

    let entries: Vec<String> = std::iter::once("backup.json".to_string())
        .chain(std::iter::once("instance.json".to_string()))
        .chain(files.iter().map(|(name, _)| name.clone()))
        .collect();
    let manifest = BackupManifest {
        format_version: 1,
        instance_name: instance.name.clone(),
        game_version: instance.game_version.clone(),
        loader_type: instance
            .loader
            .as_ref()
            .map(|l| l.kind.as_str().to_string()),
        loader_version: instance.loader.as_ref().map(|l| l.version.clone()),
        created_at: Utc::now().to_rfc3339(),
        selection: selection.clone(),
        entries: entries.clone(),
    };

    let file = std::fs::File::create(output_path)?;
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);

    let manifest_text = serde_json::to_string_pretty(&manifest)
        .map_err(|e| ModError::Operation(format!("could not serialise backup manifest: {e}")))?;
    zip.start_file("backup.json", options)?;
    zip.write_all(manifest_text.as_bytes())?;

    let instance_json = std::fs::read_to_string(instance_dir.join("instance.json"))
        .map_err(|e| ModError::Io(format!("could not read instance.json: {e}")))?;
    zip.start_file("instance.json", options)?;
    zip.write_all(instance_json.as_bytes())?;

    for (name, path) in &files {
        let data = std::fs::read(path)?;
        zip.start_file(name, options)?;
        zip.write_all(&data)?;
    }

    zip.finish().map_err(|e| ModError::Io(e.to_string()))?;
    Ok((output_path.to_path_buf(), manifest))
}

/// Inspect a backup archive (bytes) before restoring it: validate
/// every entry, parse `backup.json` and `instance.json`.
pub fn inspect_backup(bytes: &[u8]) -> Result<InspectedBackup> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| ModError::InvalidArchive(format!("could not open backup archive: {e}")))?;
    if archive.is_empty() {
        return Err(ModError::InvalidArchive(
            "backup archive is empty".to_string(),
        ));
    }
    if archive.len() > MAX_ENTRIES {
        return Err(ModError::InvalidArchive(format!(
            "backup archive has {} entries, more than the limit of {MAX_ENTRIES}",
            archive.len()
        )));
    }
    let mut entries = Vec::with_capacity(archive.len());
    let mut total_uncompressed: u64 = 0;
    let mut total_compressed: u64 = 0;
    let mut manifest_text: Option<String> = None;
    let mut instance_text: Option<String> = None;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| {
            ModError::InvalidArchive(format!("could not read backup entry {i}: {e}"))
        })?;
        let name = entry
            .name()
            .map_err(|e| {
                ModError::InvalidArchive(format!("could not read backup entry {i} name: {e}"))
            })?
            .to_string();
        let validated = validate_zip_path(&name)?;
        if entry.is_dir() {
            entries.push(validated);
            continue;
        }
        let size = entry.size();
        if size > MAX_ENTRY_UNCOMPRESSED_BYTES {
            return Err(ModError::InvalidArchive(format!(
                "backup entry '{name}' is {size} bytes, more than the limit of {MAX_ENTRY_UNCOMPRESSED_BYTES}"
            )));
        }
        total_uncompressed = total_uncompressed.saturating_add(size);
        total_compressed = total_compressed.saturating_add(entry.compressed_size());
        if total_uncompressed > MAX_TOTAL_UNCOMPRESSED_BYTES {
            return Err(ModError::InvalidArchive(format!(
                "backup expands to more than {MAX_TOTAL_UNCOMPRESSED_BYTES} bytes"
            )));
        }
        entries.push(validated.clone());
        if validated == "backup.json" {
            let mut text = String::new();
            entry.read_to_string(&mut text).map_err(|e| {
                ModError::InvalidArchive(format!("backup.json is not valid UTF-8: {e}"))
            })?;
            manifest_text = Some(text);
        } else if validated == "instance.json" {
            let mut text = String::new();
            entry.read_to_string(&mut text).map_err(|e| {
                ModError::InvalidArchive(format!("instance.json is not valid UTF-8: {e}"))
            })?;
            instance_text = Some(text);
        }
    }
    if total_compressed > 0 && total_uncompressed / total_compressed.max(1) > MAX_EXPANSION_RATIO {
        return Err(ModError::InvalidArchive(format!(
            "backup expansion ratio is over {MAX_EXPANSION_RATIO}x (zip bomb?)"
        )));
    }
    let manifest_text = manifest_text
        .ok_or_else(|| ModError::InvalidArchive("backup has no backup.json at its root".into()))?;
    let manifest: BackupManifest = serde_json::from_str(&manifest_text)
        .map_err(|e| ModError::InvalidArchive(format!("backup.json is not valid: {e}")))?;
    if manifest.format_version != 1 {
        return Err(ModError::InvalidArchive(format!(
            "unsupported backup format version {}",
            manifest.format_version
        )));
    }
    let instance_text = instance_text.ok_or_else(|| {
        ModError::InvalidArchive("backup has no instance.json at its root".into())
    })?;
    let instance: Instance = serde_json::from_str(&instance_text).map_err(|e| {
        ModError::InvalidArchive(format!("instance.json in backup is not valid: {e}"))
    })?;
    Ok(InspectedBackup {
        manifest,
        instance,
        entries,
        total_uncompressed_bytes: total_uncompressed,
    })
}

/// Extract a backup archive into `dest` (a fresh instance
/// directory). Only entries under `minecraft/` are extracted —
/// `backup.json` and `instance.json` are metadata, and the
/// caller writes the new instance record itself. Entries under
/// the legacy `.minecraft/` prefix (backups written before the
/// shared layout) are accepted too and land in `minecraft/`.
/// Symlinks are skipped; nothing is executed.
pub fn extract_backup(bytes: &[u8], dest: &Path) -> Result<Vec<PathBuf>> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| ModError::InvalidArchive(format!("could not open backup archive: {e}")))?;
    let mut extracted = Vec::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| {
            ModError::InvalidArchive(format!("could not read backup entry {i}: {e}"))
        })?;
        let name = entry
            .name()
            .map_err(|e| {
                ModError::InvalidArchive(format!("could not read backup entry {i} name: {e}"))
            })?
            .to_string();
        if name == "backup.json" || name == "instance.json" {
            continue;
        }
        let Some(relative) = name
            .strip_prefix("minecraft/")
            .or_else(|| name.strip_prefix(".minecraft/"))
        else {
            tracing::warn!(entry = %name, "skipping backup entry outside minecraft/");
            continue;
        };
        if relative.is_empty() || entry.is_dir() {
            continue;
        }
        if entry
            .unix_mode()
            .is_some_and(|mode| mode & 0o170000 == 0o120000)
        {
            tracing::warn!(entry = %name, "skipping symlink entry in backup");
            continue;
        }
        let relative = validate_zip_path(relative)?;
        let target = dest.join("minecraft").join(&relative);
        if !target.starts_with(dest.join("minecraft")) {
            return Err(ModError::InvalidArchive(format!(
                "backup entry escapes the destination: '{name}'"
            )));
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut file = std::fs::File::create(&target)?;
        std::io::copy(&mut entry, &mut file)?;
        extracted.push(PathBuf::from(format!("minecraft/{relative}")));
    }
    Ok(extracted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use launcher_core::Instance;

    fn setup_instance(name: &str) -> (PathBuf, Instance) {
        let root =
            std::env::temp_dir().join(format!("stratus-backup-test-{}", uuid::Uuid::new_v4()));
        let dir = root.join("instances").join(name);
        std::fs::create_dir_all(dir.join("minecraft").join("mods")).unwrap();
        std::fs::create_dir_all(dir.join("minecraft").join("saves").join("World 1")).unwrap();
        std::fs::write(
            dir.join("minecraft").join("mods").join("a.jar"),
            b"PK\x03\x04fake",
        )
        .unwrap();
        std::fs::write(
            dir.join("minecraft")
                .join("saves")
                .join("World 1")
                .join("level.dat"),
            b"level",
        )
        .unwrap();
        std::fs::write(dir.join("minecraft").join("options.txt"), "version:1\n").unwrap();
        let mut instance = Instance::new(
            "Test Pack".to_string(),
            "1.21.1".to_string(),
            None,
            dir.to_string_lossy().to_string(),
        );
        instance.touch();
        let text = serde_json::to_string_pretty(&instance).unwrap();
        std::fs::write(dir.join("instance.json"), text).unwrap();
        (root, instance)
    }

    #[test]
    fn backup_round_trip() {
        let (root, instance) = setup_instance("test-pack");
        let out = root.join("backup.zip");
        let (path, manifest) = export_backup(
            &instance,
            Path::new(&instance.game_directory),
            &BackupSelection::default(),
            &out,
        )
        .unwrap();
        assert_eq!(path, out);
        assert!(manifest.entries.iter().any(|e| e.contains("mods/a.jar")));
        assert!(
            manifest
                .entries
                .iter()
                .any(|e| e.contains("saves/World 1/level.dat"))
        );
        assert!(
            manifest
                .entries
                .iter()
                .any(|e| e == "minecraft/options.txt")
        );

        let bytes = std::fs::read(&out).unwrap();
        let inspected = inspect_backup(&bytes).unwrap();
        assert_eq!(inspected.manifest.instance_name, "Test Pack");
        assert_eq!(inspected.instance.name, "Test Pack");
        assert_eq!(inspected.instance.game_version, "1.21.1");

        let dest = root.join("restored");
        std::fs::create_dir_all(dest.join("minecraft")).unwrap();
        let extracted = extract_backup(&bytes, &dest).unwrap();
        assert!(dest.join("minecraft").join("mods").join("a.jar").exists());
        assert!(
            dest.join("minecraft")
                .join("saves")
                .join("World 1")
                .join("level.dat")
                .exists()
        );
        assert!(extracted.iter().any(|p| p.ends_with("mods/a.jar")));
        // instance.json is NOT extracted — the caller writes it.
        assert!(!dest.join("instance.json").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn legacy_dot_minecraft_backup_still_restores() {
        // A backup written before the shared layout used the
        // `.minecraft/` prefix; it must still restore, landing
        // in the new `minecraft/` game directory.
        use std::io::Write;
        let mut buf = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut buf);
            let options = zip::write::SimpleFileOptions::default();
            zip.start_file("backup.json", options).unwrap();
            zip.write_all(br#"{"format_version":1,"instance_name":"Old","game_version":"1.21.1","created_at":"2026-01-01T00:00:00Z","selection":{"saves":true,"mods":true,"resource_packs":true,"shaders":true,"config":true,"options":true},"entries":[".minecraft/mods/a.jar"]}"#).unwrap();
            zip.start_file("instance.json", options).unwrap();
            zip.write_all(br#"{"id":"00000000-0000-0000-0000-000000000000","name":"Old","game_version":"1.21.1","game_directory":"/tmp/old","memory_min_mb":512,"memory_max_mb":4096,"created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-01T00:00:00Z","schema_version":1}"#).unwrap();
            zip.start_file(".minecraft/mods/a.jar", options).unwrap();
            zip.write_all(b"PK\x03\x04fake").unwrap();
            zip.finish().unwrap();
        }
        let bytes = buf.into_inner();
        let root =
            std::env::temp_dir().join(format!("stratus-backup-test-{}", uuid::Uuid::new_v4()));
        let dest = root.join("restored");
        std::fs::create_dir_all(dest.join("minecraft")).unwrap();
        let extracted = extract_backup(&bytes, &dest).unwrap();
        assert!(dest.join("minecraft").join("mods").join("a.jar").exists());
        assert!(extracted.iter().any(|p| p.ends_with("mods/a.jar")));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_traversal_backup() {
        use std::io::Write;
        let mut buf = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut buf);
            let options = zip::write::SimpleFileOptions::default();
            zip.start_file("backup.json", options).unwrap();
            zip.write_all(br#"{"format_version":1,"instance_name":"x","game_version":"1.21.1","created_at":"2026-01-01T00:00:00Z","selection":{"saves":true,"mods":true,"resource_packs":true,"shaders":true,"config":true,"options":true},"entries":[]}"#).unwrap();
            zip.start_file("instance.json", options).unwrap();
            zip.write_all(b"{}").unwrap();
            zip.start_file("../evil.txt", options).unwrap();
            zip.write_all(b"evil").unwrap();
            zip.finish().unwrap();
        }
        let bytes = buf.into_inner();
        assert!(matches!(
            inspect_backup(&bytes),
            Err(ModError::InvalidArchive(_))
        ));
        let _ = std::fs::remove_dir_all(std::env::temp_dir().join("stratus-backup-test-x"));
    }
}
