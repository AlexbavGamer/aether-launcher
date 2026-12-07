//! Mod management inside an instance's `.minecraft/mods/`.
//!
//! Conventions (documented here and in the README):
//!
//! - an enabled mod is a `.jar` file; a disabled mod is the same
//!   file renamed to `.jar.disabled`. Toggling never touches the
//!   file's contents, only its name — the same convention
//!   PrismLauncher and the CurseForge app use for a disabled mod.
//! - `add_mod` only accepts a local `.jar` that opens as a ZIP
//!   (the JAR magic `PK`). The file is copied, never executed.
//! - file size is capped at 512 MiB, the same per-entry cap the
//!   modpack importer uses.

use std::path::Path;

use crate::error::{ModError, Result};
use crate::metadata::mod_info_for;
use crate::model::ModInfo;

/// Maximum size of a single mod file (512 MiB).
pub const MAX_MOD_BYTES: u64 = 512 << 20;

/// List the mods of an instance (`.minecraft/mods/`), enabled
/// first, then by name. A missing `mods/` directory is an empty
/// list, not an error — a fresh instance has no mods yet.
pub fn list_mods(mc_dir: &Path) -> Result<Vec<ModInfo>> {
    let mods_dir = mc_dir.join("mods");
    let mut mods = Vec::new();
    let entries = match std::fs::read_dir(&mods_dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(mods),
        Err(err) => return Err(ModError::from(err)),
    };
    for entry in entries {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if !file_type.is_file() {
            continue;
        }
        let file_name = entry.file_name().to_string_lossy().to_string();
        let (enabled, is_mod) = if file_name.ends_with(".jar") {
            (true, true)
        } else if file_name.ends_with(".jar.disabled") {
            (false, true)
        } else {
            (false, false)
        };
        if !is_mod {
            continue;
        }
        let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
        mods.push(mod_info_for(&file_name, &entry.path(), enabled, size));
    }
    mods.sort_by(|a, b| {
        b.enabled
            .cmp(&a.enabled)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(mods)
}

/// Enable or disable a mod by renaming it between `.jar` and
/// `.jar.disabled`. `file_name` must be the exact file name as
/// listed by `list_mods` (no path separators allowed).
pub fn set_mod_enabled(mc_dir: &Path, file_name: &str, enabled: bool) -> Result<ModInfo> {
    let safe_name = validate_mod_file_name(file_name)?;
    let mods_dir = mc_dir.join("mods");
    let current = mods_dir.join(&safe_name);
    if !current.is_file() {
        return Err(ModError::not_found(format!(
            "mod '{file_name}' is not installed in this instance"
        )));
    }
    let is_enabled = safe_name.ends_with(".jar");
    if is_enabled == enabled {
        let size = current.metadata().map(|m| m.len()).unwrap_or(0);
        return Ok(mod_info_for(&safe_name, &current, enabled, size));
    }
    let target_name = if enabled {
        safe_name
            .strip_suffix(".jar.disabled")
            .map(|s| format!("{s}.jar"))
    } else {
        safe_name
            .strip_suffix(".jar")
            .map(|s| format!("{s}.jar.disabled"))
    };
    let Some(target_name) = target_name else {
        return Err(ModError::validation(format!(
            "mod file '{file_name}' has an unexpected name"
        )));
    };
    let target = mods_dir.join(&target_name);
    if target.exists() {
        return Err(ModError::validation(format!(
            "a mod named '{target_name}' already exists"
        )));
    }
    std::fs::rename(&current, &target)?;
    let size = target.metadata().map(|m| m.len()).unwrap_or(0);
    Ok(mod_info_for(&target_name, &target, enabled, size))
}

/// Remove a mod file (enabled or disabled) from the instance.
pub fn remove_mod(mc_dir: &Path, file_name: &str) -> Result<()> {
    let safe_name = validate_mod_file_name(file_name)?;
    let path = mc_dir.join("mods").join(&safe_name);
    if !path.is_file() {
        return Err(ModError::not_found(format!(
            "mod '{file_name}' is not installed in this instance"
        )));
    }
    std::fs::remove_file(&path)?;
    tracing::info!(file_name = %safe_name, "mod removed");
    Ok(())
}

/// Add a local mod file to the instance: validate it, then copy it
/// into `mods/` as an enabled `.jar`. The source file is never
/// executed; only its ZIP header is inspected.
pub fn add_mod(mc_dir: &Path, source: &Path) -> Result<ModInfo> {
    let file_name = source
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .ok_or_else(|| ModError::validation("the mod file has no file name"))?;
    if !file_name.to_ascii_lowercase().ends_with(".jar") {
        return Err(ModError::validation(format!(
            "only .jar files can be added as mods (got '{file_name}')"
        )));
    }
    validate_no_separators(&file_name)?;
    let metadata = std::fs::metadata(source).map_err(|_| {
        ModError::not_found(format!("mod file '{}' does not exist", source.display()))
    })?;
    if !metadata.is_file() {
        return Err(ModError::validation(format!(
            "'{}' is not a file",
            source.display()
        )));
    }
    if metadata.len() > MAX_MOD_BYTES {
        return Err(ModError::validation(format!(
            "mod file is {} bytes, over the limit of {MAX_MOD_BYTES}",
            metadata.len()
        )));
    }
    validate_jar(source)?;
    let mods_dir = mc_dir.join("mods");
    std::fs::create_dir_all(&mods_dir)?;
    let target = mods_dir.join(&file_name);
    if target.exists() {
        return Err(ModError::validation(format!(
            "a mod named '{file_name}' is already installed"
        )));
    }
    std::fs::copy(source, &target)?;
    tracing::info!(file_name = %file_name, "mod added");
    Ok(mod_info_for(&file_name, &target, true, metadata.len()))
}

/// A mod file name as listed / supplied: a plain file name ending
/// in `.jar` or `.jar.disabled`, with no separators.
pub fn validate_mod_file_name(file_name: &str) -> Result<String> {
    validate_no_separators(file_name)?;
    if !(file_name.ends_with(".jar") || file_name.ends_with(".jar.disabled")) {
        return Err(ModError::validation(format!(
            "'{file_name}' is not a mod file (.jar or .jar.disabled)"
        )));
    }
    Ok(file_name.to_string())
}

fn validate_no_separators(name: &str) -> Result<()> {
    if name.is_empty()
        || name.contains(['/', '\\', '\0'])
        || name == "."
        || name == ".."
        || Path::new(name).components().count() != 1
    {
        return Err(ModError::validation(format!("invalid file name: '{name}'")));
    }
    Ok(())
}

/// Confirm the file is a ZIP/JAR: it must start with the ZIP
/// local-file magic (`PK\x03\x04`) or be an empty ZIP
/// (`PK\x05\x06`), and the `zip` crate must be able to open it.
/// The contents are never executed.
fn validate_jar(path: &Path) -> Result<()> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic).map_err(|_| {
        ModError::validation(format!(
            "'{}' is not a valid mod JAR (too small to be a ZIP)",
            path.display()
        ))
    })?;
    if magic != *b"PK\x03\x04" && magic != *b"PK\x05\x06" {
        return Err(ModError::validation(format!(
            "'{}' is not a valid mod JAR (not a ZIP file)",
            path.display()
        )));
    }
    let file = std::fs::File::open(path)?;
    zip::ZipArchive::new(file).map_err(|e| {
        ModError::validation(format!("'{}' is not a valid mod JAR: {e}", path.display()))
    })?;
    Ok(())
}

/// Total size of a directory tree (used for worlds/packs), with a
/// cap on the number of entries visited so a pathological tree
/// cannot hang the scan. Symlinks are not followed.
pub fn dir_size(path: &Path) -> u64 {
    dir_size_limited(path, 0, 100_000)
}

fn dir_size_limited(path: &Path, depth: usize, budget: usize) -> u64 {
    if depth > 32 || budget == 0 {
        return 0;
    }
    let mut total = 0u64;
    let mut remaining = budget;
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    for entry in entries.flatten() {
        if remaining == 0 {
            break;
        }
        remaining -= 1;
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            total = total.saturating_add(dir_size_limited(&entry.path(), depth + 1, remaining));
        } else if let Ok(meta) = entry.metadata() {
            total = total.saturating_add(meta.len());
        }
    }
    total
}

/// Copy a directory tree recursively (used by instance
/// duplication). Symlinks are skipped, never followed.
pub fn copy_dir_recursive(src: &Path, dest: &Path) -> Result<u64> {
    std::fs::create_dir_all(dest)?;
    let mut copied_bytes = 0u64;
    let entries = std::fs::read_dir(src)?;
    for entry in entries {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            tracing::warn!(path = %entry.path().display(), "skipping symlink while copying");
            continue;
        }
        let target = dest.join(entry.file_name());
        if file_type.is_dir() {
            copied_bytes += copy_dir_recursive(&entry.path(), &target)?;
        } else if file_type.is_file() {
            copied_bytes += std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(copied_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::path::PathBuf;

    fn fake_jar(dir: &Path, name: &str, fabric_json: Option<&str>) -> PathBuf {
        let path = dir.join(name);
        let file = std::fs::File::create(&path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();
        if let Some(json) = fabric_json {
            zip.start_file("fabric.mod.json", options).unwrap();
            zip.write_all(json.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        path
    }

    fn setup() -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("stratus-mods-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join(".minecraft").join("mods")).unwrap();
        let mc = root.join(".minecraft");
        (root, mc)
    }

    #[test]
    fn lists_mods_with_metadata_and_disabled_state() {
        let (root, mc) = setup();
        fake_jar(
            &mc.join("mods"),
            "coolmod.jar",
            Some(r#"{"id":"cool","version":"1.0","name":"Cool Mod","authors":["Ann"]}"#),
        );
        fake_jar(&mc.join("mods"), "oldmod.jar.disabled", None);
        std::fs::write(mc.join("mods").join("notes.txt"), b"not a mod").unwrap();
        let mods = list_mods(&mc).unwrap();
        assert_eq!(mods.len(), 2);
        assert_eq!(mods[0].name, "Cool Mod");
        assert!(mods[0].enabled);
        assert_eq!(mods[0].authors, vec!["Ann"]);
        assert_eq!(mods[1].file_name, "oldmod.jar.disabled");
        assert!(!mods[1].enabled);
        assert_eq!(mods[1].name, "oldmod");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn empty_mods_dir_lists_empty() {
        let (root, mc) = setup();
        assert!(list_mods(&mc).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn toggle_renames_jar() {
        let (root, mc) = setup();
        fake_jar(&mc.join("mods"), "toggle.jar", None);
        let disabled = set_mod_enabled(&mc, "toggle.jar", false).unwrap();
        assert!(!disabled.enabled);
        assert_eq!(disabled.file_name, "toggle.jar.disabled");
        assert!(!mc.join("mods").join("toggle.jar").exists());
        let enabled = set_mod_enabled(&mc, "toggle.jar.disabled", true).unwrap();
        assert!(enabled.enabled);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_path_traversal_name() {
        let (root, mc) = setup();
        assert!(matches!(
            set_mod_enabled(&mc, "../evil.jar", true),
            Err(ModError::Validation(_))
        ));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn add_mod_validates_and_copies() {
        let (root, mc) = setup();
        let source_dir = root.join("src");
        std::fs::create_dir_all(&source_dir).unwrap();
        let source = fake_jar(
            &source_dir,
            "newmod.jar",
            Some(r#"{"id":"n","version":"0.1"}"#),
        );
        let added = add_mod(&mc, &source).unwrap();
        assert_eq!(added.name, "n");
        assert!(mc.join("mods").join("newmod.jar").exists());
        // Adding the same file again is rejected.
        assert!(add_mod(&mc, &source).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn add_mod_rejects_non_jar() {
        let (root, mc) = setup();
        let bad = root.join("bad.txt");
        std::fs::write(&bad, b"hello").unwrap();
        assert!(matches!(add_mod(&mc, &bad), Err(ModError::Validation(_))));
        let fake = root.join("fake.jar");
        std::fs::write(&fake, b"this is not a zip").unwrap();
        assert!(matches!(add_mod(&mc, &fake), Err(ModError::Validation(_))));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn remove_mod_deletes_file() {
        let (root, mc) = setup();
        fake_jar(&mc.join("mods"), "gone.jar", None);
        remove_mod(&mc, "gone.jar").unwrap();
        assert!(!mc.join("mods").join("gone.jar").exists());
        assert!(matches!(
            remove_mod(&mc, "gone.jar"),
            Err(ModError::NotFound(_))
        ));
        let _ = std::fs::remove_dir_all(&root);
    }
}
