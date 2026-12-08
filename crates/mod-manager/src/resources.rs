//! Resource packs, shader packs and worlds.
//!
//! - **Resource packs** live in `resourcepacks/` as `.zip` files
//!   or folders. Enabling one adds `file/<name>` (zip) or
//!   `folder/<name>` (folder) to the `resourcePacks` list in
//!   `options.txt`; disabling removes it. The description comes
//!   from `pack.mcmeta` when it can be read.
//! - **Shader packs** live in `shaderpacks/` as `.zip` files or
//!   folders. Enabling one writes the OptiFine `shaderPack` key
//!   in `options.txt` (the single selected pack). Iris does not
//!   use that key — it keeps its selection in
//!   `config/iris.properties` — so a shader chosen only in Iris
//!   shows as disabled here; enabling one here selects it for
//!   OptiFine-style loaders and is a no-op for Iris-only setups.
//!   This is documented in the README.
//! - **Worlds** live in `saves/` as directories with a
//!   `level.dat`. There is no enable/disable for worlds in
//!   Minecraft (they are picked in-game), so only list / add /
//!   remove exist. Adding a world takes a local `.zip` whose
//!   root (or single top-level folder) contains a `level.dat`;
//!   the archive is validated with the same safety rules as the
//!   modpack importer (no traversal, size and entry caps, no
//!   symlinks, nothing executed).

use std::path::Path;

use crate::error::{ModError, Result};
use crate::metadata::read_pack_description;
use crate::model::{ResourcePackInfo, ShaderInfo, WorldInfo};
use crate::mods::dir_size;
use crate::options::OptionsFile;

/// Maximum size of a single resource/shader pack file (512 MiB).
pub const MAX_PACK_BYTES: u64 = 512 << 20;

/// Maximum uncompressed size of a world ZIP (1 GiB) and of a
/// single entry (512 MiB); same caps as the modpack importer.
pub const MAX_WORLD_ZIP_BYTES: u64 = 1 << 30;
pub const MAX_WORLD_ENTRY_BYTES: u64 = 512 << 20;
pub const MAX_WORLD_ENTRIES: usize = 10_000;

// ----------------------------------------------------------------
// Resource packs
// ----------------------------------------------------------------

/// List the resource packs of an instance. A missing
/// `resourcepacks/` directory is an empty list.
pub fn list_resource_packs(mc_dir: &Path) -> Result<Vec<ResourcePackInfo>> {
    let options = OptionsFile::load(mc_dir)?;
    let enabled = options.resource_packs();
    let dir = mc_dir.join("resourcepacks");
    let mut packs = Vec::new();
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(packs),
        Err(err) => return Err(err.into()),
    };
    for entry in entries {
        let entry = entry?;
        let file_name = entry.file_name().to_string_lossy().to_string();
        let file_type = entry.file_type()?;
        let (kind, size) = if file_type.is_dir() {
            ("folder", dir_size(&entry.path()))
        } else if file_type.is_file() && file_name.to_ascii_lowercase().ends_with(".zip") {
            ("zip", entry.metadata().map(|m| m.len()).unwrap_or(0))
        } else {
            continue;
        };
        let option_name = if kind == "zip" {
            format!("file/{file_name}")
        } else {
            format!("folder/{file_name}")
        };
        let description = read_pack_description(&entry.path());
        packs.push(ResourcePackInfo {
            name: file_name.clone(),
            file_name,
            description,
            kind: kind.to_string(),
            enabled: enabled.iter().any(|p| p == &option_name),
            size_bytes: size,
        });
    }
    packs.sort_by_key(|a| a.name.to_lowercase());
    Ok(packs)
}

/// Enable or disable a resource pack in `options.txt`.
pub fn set_resource_pack_enabled(
    mc_dir: &Path,
    file_name: &str,
    enabled: bool,
) -> Result<ResourcePackInfo> {
    let safe_name = validate_pack_name(file_name)?;
    let pack_path = mc_dir.join("resourcepacks").join(&safe_name);
    let kind = if pack_path.is_dir() {
        "folder"
    } else if pack_path.is_file() && safe_name.to_ascii_lowercase().ends_with(".zip") {
        "zip"
    } else {
        return Err(ModError::not_found(format!(
            "resource pack '{file_name}' is not installed in this instance"
        )));
    };
    let option_name = if kind == "zip" {
        format!("file/{safe_name}")
    } else {
        format!("folder/{safe_name}")
    };
    let mut options = OptionsFile::load(mc_dir)?;
    let mut packs = options.resource_packs();
    if enabled {
        if !packs.iter().any(|p| p == &option_name) {
            packs.push(option_name);
        }
    } else {
        packs.retain(|p| p != &option_name);
    }
    options.set_resource_packs(packs);
    options.save(mc_dir)?;
    let size = if kind == "folder" {
        dir_size(&pack_path)
    } else {
        pack_path.metadata().map(|m| m.len()).unwrap_or(0)
    };
    Ok(ResourcePackInfo {
        name: safe_name.clone(),
        file_name: safe_name,
        description: read_pack_description(&pack_path),
        kind: kind.to_string(),
        enabled,
        size_bytes: size,
    })
}

/// Remove a resource pack (`.zip` file or folder).
pub fn remove_resource_pack(mc_dir: &Path, file_name: &str) -> Result<()> {
    let safe_name = validate_pack_name(file_name)?;
    let path = mc_dir.join("resourcepacks").join(&safe_name);
    remove_pack_entry(mc_dir, &path, "resource pack", &safe_name)?;
    // Also drop it from options.txt so the game does not look for
    // a pack that is gone.
    let mut options = OptionsFile::load(mc_dir)?;
    let mut packs = options.resource_packs();
    let before = packs.len();
    packs.retain(|p| p != &format!("file/{safe_name}") && p != &format!("folder/{safe_name}"));
    if packs.len() != before {
        options.set_resource_packs(packs);
        options.save(mc_dir)?;
    }
    Ok(())
}

/// Add a local resource pack (`.zip` file) to the instance.
pub fn add_resource_pack(mc_dir: &Path, source: &Path) -> Result<ResourcePackInfo> {
    let file_name = add_pack_file(mc_dir, "resourcepacks", source)?;
    let path = mc_dir.join("resourcepacks").join(&file_name);
    Ok(ResourcePackInfo {
        name: file_name.clone(),
        file_name,
        description: read_pack_description(&path),
        kind: "zip".to_string(),
        enabled: false,
        size_bytes: path.metadata().map(|m| m.len()).unwrap_or(0),
    })
}

// ----------------------------------------------------------------
// Shaders
// ----------------------------------------------------------------

/// List the shader packs of an instance.
pub fn list_shaders(mc_dir: &Path) -> Result<Vec<ShaderInfo>> {
    let options = OptionsFile::load(mc_dir)?;
    let selected = options.shader_pack();
    let dir = mc_dir.join("shaderpacks");
    let mut shaders = Vec::new();
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(shaders),
        Err(err) => return Err(err.into()),
    };
    for entry in entries {
        let entry = entry?;
        let file_name = entry.file_name().to_string_lossy().to_string();
        let file_type = entry.file_type()?;
        let (kind, size) = if file_type.is_dir() {
            ("folder", dir_size(&entry.path()))
        } else if file_type.is_file() && file_name.to_ascii_lowercase().ends_with(".zip") {
            ("zip", entry.metadata().map(|m| m.len()).unwrap_or(0))
        } else {
            continue;
        };
        shaders.push(ShaderInfo {
            name: file_name.clone(),
            file_name: file_name.clone(),
            kind: kind.to_string(),
            enabled: selected.as_deref() == Some(file_name.as_str()),
            size_bytes: size,
        });
    }
    shaders.sort_by_key(|a| a.name.to_lowercase());
    Ok(shaders)
}

/// Enable (select) or disable a shader pack via the OptiFine
/// `shaderPack` key in `options.txt`. Disabling a pack that is
/// not the selected one is a no-op that still returns its info.
pub fn set_shader_enabled(mc_dir: &Path, file_name: &str, enabled: bool) -> Result<ShaderInfo> {
    let safe_name = validate_pack_name(file_name)?;
    let path = mc_dir.join("shaderpacks").join(&safe_name);
    let kind = if path.is_dir() {
        "folder"
    } else if path.is_file() && safe_name.to_ascii_lowercase().ends_with(".zip") {
        "zip"
    } else {
        return Err(ModError::not_found(format!(
            "shader pack '{file_name}' is not installed in this instance"
        )));
    };
    let mut options = OptionsFile::load(mc_dir)?;
    if enabled {
        options.set_shader_pack(Some(&safe_name));
    } else if options.shader_pack().as_deref() == Some(safe_name.as_str()) {
        options.set_shader_pack(None);
    }
    options.save(mc_dir)?;
    let selected = OptionsFile::load(mc_dir)?.shader_pack();
    let size = if kind == "folder" {
        dir_size(&path)
    } else {
        path.metadata().map(|m| m.len()).unwrap_or(0)
    };
    Ok(ShaderInfo {
        name: safe_name.clone(),
        file_name: safe_name.clone(),
        kind: kind.to_string(),
        enabled: selected.as_deref() == Some(safe_name.as_str()),
        size_bytes: size,
    })
}

/// Remove a shader pack (`.zip` file or folder).
pub fn remove_shader(mc_dir: &Path, file_name: &str) -> Result<()> {
    let safe_name = validate_pack_name(file_name)?;
    let path = mc_dir.join("shaderpacks").join(&safe_name);
    remove_pack_entry(mc_dir, &path, "shader pack", &safe_name)?;
    let mut options = OptionsFile::load(mc_dir)?;
    if options.shader_pack().as_deref() == Some(safe_name.as_str()) {
        options.set_shader_pack(None);
        options.save(mc_dir)?;
    }
    Ok(())
}

/// Add a local shader pack (`.zip` file) to the instance.
pub fn add_shader(mc_dir: &Path, source: &Path) -> Result<ShaderInfo> {
    let file_name = add_pack_file(mc_dir, "shaderpacks", source)?;
    let path = mc_dir.join("shaderpacks").join(&file_name);
    Ok(ShaderInfo {
        name: file_name.clone(),
        file_name,
        kind: "zip".to_string(),
        enabled: false,
        size_bytes: path.metadata().map(|m| m.len()).unwrap_or(0),
    })
}

// ----------------------------------------------------------------
// Worlds
// ----------------------------------------------------------------

/// List the worlds of an instance (`saves/`), largest first.
pub fn list_worlds(mc_dir: &Path) -> Result<Vec<WorldInfo>> {
    let dir = mc_dir.join("saves");
    let mut worlds = Vec::new();
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(worlds),
        Err(err) => return Err(err.into()),
    };
    for entry in entries {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let file_name = entry.file_name().to_string_lossy().to_string();
        let path = entry.path();
        let last_modified = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .map(|t| chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339());
        worlds.push(WorldInfo {
            name: file_name.clone(),
            file_name,
            has_level_dat: path.join("level.dat").is_file(),
            size_bytes: dir_size(&path),
            last_modified,
        });
    }
    worlds.sort_by_key(|a| std::cmp::Reverse(a.size_bytes));
    Ok(worlds)
}

/// Remove a world directory. The game must not be running (the
/// caller checks); the directory is only deleted when it is
/// inside the instance's `saves/` directory.
pub fn remove_world(mc_dir: &Path, file_name: &str) -> Result<()> {
    let safe_name = validate_pack_name(file_name)?;
    let saves = mc_dir.join("saves");
    let path = saves.join(&safe_name);
    if !path.is_dir() {
        return Err(ModError::not_found(format!(
            "world '{file_name}' is not installed in this instance"
        )));
    }
    // Defence in depth: the validated name cannot escape, but
    // check the joined path anyway.
    if !path.starts_with(&saves) {
        return Err(ModError::validation(format!(
            "world path '{file_name}' escapes the saves directory"
        )));
    }
    std::fs::remove_dir_all(&path)?;
    tracing::info!(world = %safe_name, "world removed");
    Ok(())
}

/// Add a world from a local `.zip`: the archive must contain a
/// `level.dat` at its root, or inside a single top-level folder
/// (the usual export shape). The world is extracted under
/// `saves/<folder-name>`. Nothing in the archive is executed.
pub fn add_world(mc_dir: &Path, source: &Path) -> Result<WorldInfo> {
    let file_name = source
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .ok_or_else(|| ModError::validation("the world file has no file name"))?;
    if !file_name.to_ascii_lowercase().ends_with(".zip") {
        return Err(ModError::validation(format!(
            "only .zip files can be added as worlds (got '{file_name}')"
        )));
    }
    let bytes = std::fs::read(source).map_err(|_| {
        ModError::not_found(format!("world file '{}' does not exist", source.display()))
    })?;
    if bytes.len() as u64 > MAX_WORLD_ZIP_BYTES {
        return Err(ModError::validation(format!(
            "world archive is over the limit of {MAX_WORLD_ZIP_BYTES} bytes"
        )));
    }
    let mut world_name = inspect_world_zip(&bytes)?;
    if world_name.is_empty() {
        // `level.dat` at the archive root: name the world after
        // the archive file itself.
        world_name = source
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ModError::validation("the world file has no usable name"))?;
        validate_pack_name(&world_name)?;
    }
    let saves = mc_dir.join("saves");
    std::fs::create_dir_all(&saves)?;
    let dest = saves.join(&world_name);
    if dest.exists() {
        return Err(ModError::validation(format!(
            "a world named '{world_name}' already exists"
        )));
    }
    extract_world_zip(&bytes, &dest)?;
    Ok(WorldInfo {
        name: world_name.clone(),
        file_name: world_name,
        has_level_dat: true,
        size_bytes: dir_size(&dest),
        last_modified: None,
    })
}

/// Validate a world ZIP and return the world (folder) name it
/// would create: the folder containing `level.dat`, or the ZIP
/// file stem when `level.dat` is at the root.
fn inspect_world_zip(bytes: &[u8]) -> Result<String> {
    use std::io::Cursor;
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| ModError::InvalidArchive(format!("could not open world archive: {e}")))?;
    if archive.is_empty() || archive.len() > MAX_WORLD_ENTRIES {
        return Err(ModError::InvalidArchive(format!(
            "world archive has {} entries (limit {MAX_WORLD_ENTRIES})",
            archive.len()
        )));
    }
    let mut total_uncompressed: u64 = 0;
    let mut level_paths: Vec<String> = Vec::new();
    for i in 0..archive.len() {
        let entry = archive.by_index(i).map_err(|e| {
            ModError::InvalidArchive(format!("could not read world archive entry {i}: {e}"))
        })?;
        let name = entry
            .name()
            .map_err(|e| {
                ModError::InvalidArchive(format!(
                    "could not read world archive entry {i} name: {e}"
                ))
            })?
            .to_string();
        validate_zip_path(&name)?;
        if entry.is_dir() {
            continue;
        }
        if entry.size() > MAX_WORLD_ENTRY_BYTES {
            return Err(ModError::InvalidArchive(format!(
                "world archive entry '{name}' is over the limit of {MAX_WORLD_ENTRY_BYTES} bytes"
            )));
        }
        total_uncompressed = total_uncompressed.saturating_add(entry.size());
        if total_uncompressed > MAX_WORLD_ZIP_BYTES {
            return Err(ModError::InvalidArchive(format!(
                "world archive expands to more than {MAX_WORLD_ZIP_BYTES} bytes"
            )));
        }
        if name == "level.dat" || name.ends_with("/level.dat") {
            level_paths.push(name);
        }
    }
    let Some(level_path) = level_paths.first() else {
        return Err(ModError::InvalidArchive(
            "world archive has no level.dat at its root or in a top-level folder".to_string(),
        ));
    };
    // `level.dat` at the root means the world name comes from the
    // archive file name — the caller passes it via the folder
    // name; here we return the top-level folder, or an empty
    // marker the caller replaces.
    let folder = level_path
        .strip_suffix("/level.dat")
        .unwrap_or("")
        .to_string();
    if folder.is_empty() || folder.contains('/') {
        // level.dat at root, or nested deeper than one folder:
        // only a single top-level folder is accepted.
        if level_path == "level.dat" {
            return Ok(String::new());
        }
        return Err(ModError::InvalidArchive(
            "level.dat must be at the archive root or in a single top-level folder".to_string(),
        ));
    }
    Ok(folder)
}

fn extract_world_zip(bytes: &[u8], dest: &Path) -> Result<()> {
    use std::io::Cursor;
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| ModError::InvalidArchive(format!("could not open world archive: {e}")))?;
    // When level.dat is at the root, the world folder is `dest`
    // itself; otherwise strip the single top-level folder.
    let mut prefix: Option<String> = None;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| {
            ModError::InvalidArchive(format!("could not read world archive entry {i}: {e}"))
        })?;
        let name = entry
            .name()
            .map_err(|e| {
                ModError::InvalidArchive(format!(
                    "could not read world archive entry {i} name: {e}"
                ))
            })?
            .to_string();
        let relative = validate_zip_path(&name)?;
        if entry.is_dir() || is_symlink(&entry) {
            continue;
        }
        let relative = if relative == "level.dat" {
            // Root-level world: entries go straight into `dest`.
            relative.clone()
        } else {
            // Strip the top-level folder.
            let Some((top, rest)) = relative.split_once('/') else {
                continue;
            };
            if prefix.as_ref().is_none() {
                prefix = Some(top.to_string());
            }
            if prefix.as_deref() != Some(top) {
                return Err(ModError::InvalidArchive(
                    "world archive must contain a single top-level folder".to_string(),
                ));
            }
            rest.to_string()
        };
        if relative.is_empty() {
            continue;
        }
        let target = dest.join(&relative);
        if !target.starts_with(dest) {
            return Err(ModError::InvalidArchive(format!(
                "world archive entry escapes the destination: '{name}'"
            )));
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut file = std::fs::File::create(&target)?;
        std::io::copy(&mut entry, &mut file)?;
    }
    Ok(())
}

fn is_symlink(entry: &zip::read::ZipFile<'_, std::io::Cursor<&[u8]>>) -> bool {
    entry
        .unix_mode()
        .is_some_and(|mode| mode & 0o170000 == 0o120000)
}

/// A ZIP entry path is safe when it is relative, has no `..`
/// component and no Windows drive. Same rule the modpack
/// importer uses.
pub fn validate_zip_path(name: &str) -> Result<String> {
    if name.is_empty() || name.starts_with('/') || name.starts_with('\\') {
        return Err(ModError::InvalidArchive(format!(
            "archive entry has an unsafe path: '{name}'"
        )));
    }
    let path = Path::new(name);
    if path.components().any(|c| {
        matches!(
            c,
            std::path::Component::ParentDir
                | std::path::Component::RootDir
                | std::path::Component::Prefix(_)
        )
    }) {
        return Err(ModError::InvalidArchive(format!(
            "archive entry has an unsafe path: '{name}'"
        )));
    }
    Ok(name.to_string())
}

// ----------------------------------------------------------------
// Shared helpers
// ----------------------------------------------------------------

/// A pack/world file or directory name: a plain name with no
/// separators. Rejects `.` / `..` and empty names.
pub fn validate_pack_name(name: &str) -> Result<String> {
    if name.is_empty()
        || name.contains(['/', '\\', '\0'])
        || name == "."
        || name == ".."
        || Path::new(name).components().count() != 1
    {
        return Err(ModError::validation(format!("invalid name: '{name}'")));
    }
    Ok(name.to_string())
}

fn remove_pack_entry(mc_dir: &Path, path: &Path, what: &str, name: &str) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| ModError::validation(format!("invalid {what} path: '{name}'")))?;
    if !parent.starts_with(mc_dir) {
        return Err(ModError::validation(format!(
            "{what} path '{name}' escapes the instance directory"
        )));
    }
    if path.is_dir() {
        std::fs::remove_dir_all(path)?;
    } else if path.is_file() {
        std::fs::remove_file(path)?;
    } else {
        return Err(ModError::not_found(format!(
            "{what} '{name}' is not installed in this instance"
        )));
    }
    tracing::info!(name = %name, "{what} removed");
    Ok(())
}

/// Validate and copy a local `.zip` pack file (resource pack or
/// shader) into `mc_dir/<subdir>/`. Returns the file name.
fn add_pack_file(mc_dir: &Path, subdir: &str, source: &Path) -> Result<String> {
    let file_name = source
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .ok_or_else(|| ModError::validation("the pack file has no file name"))?;
    if !file_name.to_ascii_lowercase().ends_with(".zip") {
        return Err(ModError::validation(format!(
            "only .zip files can be added as packs (got '{file_name}')"
        )));
    }
    validate_pack_name(&file_name)?;
    let metadata = std::fs::metadata(source).map_err(|_| {
        ModError::not_found(format!("pack file '{}' does not exist", source.display()))
    })?;
    if !metadata.is_file() {
        return Err(ModError::validation(format!(
            "'{}' is not a file",
            source.display()
        )));
    }
    if metadata.len() > MAX_PACK_BYTES {
        return Err(ModError::validation(format!(
            "pack file is {} bytes, over the limit of {MAX_PACK_BYTES}",
            metadata.len()
        )));
    }
    // Must open as a ZIP; the contents are never executed.
    let file = std::fs::File::open(source)?;
    zip::ZipArchive::new(file).map_err(|e| {
        ModError::validation(format!(
            "'{}' is not a valid ZIP file: {e}",
            source.display()
        ))
    })?;
    let dest_dir = mc_dir.join(subdir);
    std::fs::create_dir_all(&dest_dir)?;
    let target = dest_dir.join(&file_name);
    if target.exists() {
        return Err(ModError::validation(format!(
            "a pack named '{file_name}' is already installed"
        )));
    }
    std::fs::copy(source, &target)?;
    tracing::info!(file_name = %file_name, subdir = %subdir, "pack added");
    Ok(file_name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::path::PathBuf;

    fn setup() -> PathBuf {
        let root = std::env::temp_dir().join(format!("stratus-res-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join(".minecraft")).unwrap();
        root.join(".minecraft")
    }

    fn pack_zip(dir: &Path, name: &str, mcmeta: Option<&str>) -> PathBuf {
        let path = dir.join(name);
        let file = std::fs::File::create(&path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();
        if let Some(meta) = mcmeta {
            zip.start_file("pack.mcmeta", options).unwrap();
            zip.write_all(meta.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        path
    }

    fn world_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut buf = std::io::Cursor::new(Vec::new());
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

    #[test]
    fn resource_pack_enable_uses_options_txt() {
        let mc = setup();
        let rp = mc.join("resourcepacks");
        std::fs::create_dir_all(&rp).unwrap();
        pack_zip(
            &rp,
            "faithful.zip",
            Some(r#"{"pack": {"pack_format": 15, "description": "Faithful"}}"#),
        );
        let packs = list_resource_packs(&mc).unwrap();
        assert_eq!(packs.len(), 1);
        assert_eq!(packs[0].description.as_deref(), Some("Faithful"));
        assert!(!packs[0].enabled);
        let enabled = set_resource_pack_enabled(&mc, "faithful.zip", true).unwrap();
        assert!(enabled.enabled);
        assert!(list_resource_packs(&mc).unwrap()[0].enabled);
        let text = std::fs::read_to_string(mc.join("options.txt")).unwrap();
        assert!(text.contains("file/faithful.zip"));
        let disabled = set_resource_pack_enabled(&mc, "faithful.zip", false).unwrap();
        assert!(!disabled.enabled);
        let _ = std::fs::remove_dir_all(mc.parent().unwrap());
    }

    #[test]
    fn shader_enable_uses_shader_pack_key() {
        let mc = setup();
        let sp = mc.join("shaderpacks");
        std::fs::create_dir_all(&sp).unwrap();
        pack_zip(&sp, "bsl.zip", None);
        let shaders = list_shaders(&mc).unwrap();
        assert_eq!(shaders.len(), 1);
        assert!(!shaders[0].enabled);
        let enabled = set_shader_enabled(&mc, "bsl.zip", true).unwrap();
        assert!(enabled.enabled);
        let text = std::fs::read_to_string(mc.join("options.txt")).unwrap();
        assert!(text.contains("shaderPack:bsl.zip"));
        let disabled = set_shader_enabled(&mc, "bsl.zip", false).unwrap();
        assert!(!disabled.enabled);
        let _ = std::fs::remove_dir_all(mc.parent().unwrap());
    }

    #[test]
    fn world_add_from_zip_and_list() {
        let mc = setup();
        let bytes = world_zip(&[
            ("My World/level.dat", b"fake level data"),
            ("My World/region/r.0.0.mca", b"region"),
        ]);
        let zip_path = mc.parent().unwrap().join("world.zip");
        std::fs::write(&zip_path, &bytes).unwrap();
        let world = add_world(&mc, &zip_path).unwrap();
        assert_eq!(world.name, "My World");
        assert!(world.has_level_dat);
        assert!(mc.join("saves").join("My World").join("level.dat").exists());
        let worlds = list_worlds(&mc).unwrap();
        assert_eq!(worlds.len(), 1);
        remove_world(&mc, "My World").unwrap();
        assert!(list_worlds(&mc).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(mc.parent().unwrap());
    }

    #[test]
    fn world_zip_without_level_dat_is_rejected() {
        let mc = setup();
        let bytes = world_zip(&[("nope/file.txt", b"x")]);
        let zip_path = mc.parent().unwrap().join("world.zip");
        std::fs::write(&zip_path, &bytes).unwrap();
        assert!(matches!(
            add_world(&mc, &zip_path),
            Err(ModError::InvalidArchive(_))
        ));
        let _ = std::fs::remove_dir_all(mc.parent().unwrap());
    }

    #[test]
    fn world_zip_with_traversal_is_rejected() {
        let mc = setup();
        let bytes = world_zip(&[("level.dat", b"x"), ("../evil.txt", b"evil")]);
        let zip_path = mc.parent().unwrap().join("world.zip");
        std::fs::write(&zip_path, &bytes).unwrap();
        assert!(add_world(&mc, &zip_path).is_err());
        let _ = std::fs::remove_dir_all(mc.parent().unwrap());
    }
}
