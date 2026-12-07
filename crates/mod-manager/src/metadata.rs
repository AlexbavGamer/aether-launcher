//! Best-effort metadata read from mod JARs and resource packs.
//!
//! Nothing here executes mod code: a JAR is opened as a ZIP and
//! only its metadata files are read (`fabric.mod.json`,
//! `quilt.mod.json`, `META-INF/mods.toml`). A resource pack's
//! `pack.mcmeta` is read the same way. Any failure to read or
//! parse metadata is *not* an error — the caller lists the file
//! with its file name instead.
//!
//! `mods.toml` is parsed with a small purpose-built reader for the
//! fields this crate needs (`modId`, `version`, `displayName`,
//! `description`, `authors`) instead of adding a TOML dependency
//! for one best-effort read: the Forge/NeoForge format puts them
//! in a `[[mods]]` table, and the reader only looks inside that
//! table. Anything it cannot understand is ignored.

use std::io::Read;
use std::path::Path;

use crate::model::ModInfo;

/// Maximum bytes read from one metadata entry inside a mod JAR
/// (1 MiB). Metadata files are small JSON/TOML documents; the cap
/// keeps a crafted entry from being read unbounded into memory.
pub const MAX_METADATA_ENTRY_BYTES: u64 = 1 << 20;

/// Metadata extracted from a mod JAR, if any.
#[derive(Debug, Clone, Default)]
pub struct ModMetadata {
    pub name: Option<String>,
    pub version: Option<String>,
    pub authors: Vec<String>,
    pub description: Option<String>,
    /// `fabric` / `quilt` / `forge` / `none`.
    pub source: String,
}

impl ModMetadata {
    pub fn none() -> Self {
        Self {
            source: "none".to_string(),
            ..Default::default()
        }
    }
}

/// Read the metadata of a mod JAR at `path`. Never fails: on any
/// problem it returns `ModMetadata::none()`.
pub fn read_mod_metadata(path: &Path) -> ModMetadata {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(_) => return ModMetadata::none(),
    };
    let mut archive = match zip::ZipArchive::new(file) {
        Ok(archive) => archive,
        Err(_) => return ModMetadata::none(),
    };
    // Fabric first (most common), then Quilt, then Forge/NeoForge.
    if let Ok(text) = read_entry(&mut archive, "fabric.mod.json") {
        if let Some(meta) = parse_fabric_json(&text) {
            return meta;
        }
    }
    if let Ok(text) = read_entry(&mut archive, "quilt.mod.json") {
        if let Some(meta) = parse_quilt_json(&text) {
            return meta;
        }
    }
    if let Ok(text) = read_entry(&mut archive, "META-INF/mods.toml") {
        if let Some(meta) = parse_mods_toml(&text) {
            return meta;
        }
    }
    ModMetadata::none()
}

fn read_entry(archive: &mut zip::ZipArchive<std::fs::File>, name: &str) -> std::io::Result<String> {
    let entry = archive.by_name(name)?;
    // Read through a limiter (cap + 1) so an oversized entry is
    // rejected instead of read whole into memory; the declared
    // size comes from the archive header and is not trusted.
    let mut text = String::new();
    entry
        .take(MAX_METADATA_ENTRY_BYTES + 1)
        .read_to_string(&mut text)?;
    if text.len() as u64 > MAX_METADATA_ENTRY_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "metadata entry '{name}' exceeds the limit of {MAX_METADATA_ENTRY_BYTES} bytes"
            ),
        ));
    }
    Ok(text)
}

fn parse_fabric_json(text: &str) -> Option<ModMetadata> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let mut meta = ModMetadata {
        source: "fabric".to_string(),
        ..Default::default()
    };
    meta.name = value
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .or_else(|| value.get("id").and_then(|v| v.as_str()).map(str::to_string));
    meta.version = value
        .get("version")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    meta.description = value
        .get("description")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    if let Some(authors) = value.get("authors").and_then(|v| v.as_array()) {
        meta.authors = authors
            .iter()
            .filter_map(|a| {
                a.as_str()
                    .map(str::to_string)
                    .or_else(|| a.get("name").and_then(|n| n.as_str()).map(str::to_string))
            })
            .collect();
    }
    Some(meta)
}

fn parse_quilt_json(text: &str) -> Option<ModMetadata> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let loader = value.get("quilt_loader")?;
    let mut meta = ModMetadata {
        source: "quilt".to_string(),
        ..Default::default()
    };
    meta.name = loader
        .get("metadata")
        .and_then(|m| m.get("name"))
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .or_else(|| {
            loader
                .get("id")
                .and_then(|v| v.as_str())
                .map(str::to_string)
        });
    meta.version = loader
        .get("version")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    meta.description = loader
        .get("metadata")
        .and_then(|m| m.get("description"))
        .and_then(|v| v.as_str())
        .map(str::to_string);
    if let Some(contributors) = loader
        .get("metadata")
        .and_then(|m| m.get("contributors"))
        .and_then(|v| v.as_object())
    {
        meta.authors = contributors.keys().cloned().collect();
    }
    Some(meta)
}

/// Best-effort reader for the `[[mods]]` table of a Forge /
/// NeoForge `mods.toml`. Only the fields this crate displays are
/// extracted; anything else (including `[[dependencies]]`) is
/// ignored.
fn parse_mods_toml(text: &str) -> Option<ModMetadata> {
    let mut meta = ModMetadata {
        source: "forge".to_string(),
        ..Default::default()
    };
    let mut in_mods_table = false;
    let mut found = false;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            in_mods_table = line == "[[mods]]";
            continue;
        }
        if !in_mods_table {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        match key {
            "modId" => {
                if meta.name.is_none() {
                    meta.name = unquote(value).map(str::to_string);
                }
                found = true;
            }
            "displayName" => {
                meta.name = unquote(value).map(str::to_string);
                found = true;
            }
            "version" => {
                meta.version = unquote(value).map(str::to_string);
                found = true;
            }
            "description" => {
                meta.description = unquote(value).map(str::to_string);
                found = true;
            }
            "authors" => {
                meta.authors = parse_string_array(value);
                found = true;
            }
            _ => {}
        }
    }
    if found { Some(meta) } else { None }
}

/// Remove surrounding quotes from a TOML basic/literal string,
/// if present. Multi-line strings are not supported (best effort).
fn unquote(value: &str) -> Option<&str> {
    let value = value.trim();
    if value.len() >= 2
        && ((value.starts_with('"') && value.ends_with('"'))
            || (value.starts_with('\'') && value.ends_with('\'')))
    {
        Some(&value[1..value.len() - 1])
    } else {
        None
    }
}

fn parse_string_array(value: &str) -> Vec<String> {
    let value = value.trim();
    let Some(inner) = value.strip_prefix('[').and_then(|v| v.strip_suffix(']')) else {
        return Vec::new();
    };
    inner
        .split(',')
        .filter_map(|item| unquote(item.trim()).map(str::to_string))
        .collect()
}

/// Build the `ModInfo` for one file in `mods/`, reading its
/// metadata when possible.
pub fn mod_info_for(file_name: &str, path: &Path, enabled: bool, size_bytes: u64) -> ModInfo {
    let metadata = read_mod_metadata(path);
    let stem = file_name
        .strip_suffix(".jar.disabled")
        .or_else(|| file_name.strip_suffix(".jar"))
        .unwrap_or(file_name);
    ModInfo {
        file_name: file_name.to_string(),
        name: metadata.name.unwrap_or_else(|| stem.to_string()),
        version: metadata.version,
        authors: metadata.authors,
        description: metadata.description,
        source: metadata.source,
        enabled,
        size_bytes,
    }
}

/// Description of a resource pack from its `pack.mcmeta`
/// (`pack.description`), read from a `.zip` file or from a folder.
/// Returns `None` when it cannot be read.
pub fn read_pack_description(path: &Path) -> Option<String> {
    if path.is_dir() {
        let text = std::fs::read_to_string(path.join("pack.mcmeta")).ok()?;
        return parse_pack_mcmeta(&text);
    }
    let file = std::fs::File::open(path).ok()?;
    let mut archive = zip::ZipArchive::new(file).ok()?;
    let text = read_entry(&mut archive, "pack.mcmeta").ok()?;
    parse_pack_mcmeta(&text)
}

fn parse_pack_mcmeta(text: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let description = value.get("pack")?.get("description")?;
    match description {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Array(parts) => Some(
            parts
                .iter()
                .filter_map(|p| {
                    p.as_str()
                        .map(str::to_string)
                        .or_else(|| p.get("text").and_then(|t| t.as_str()).map(str::to_string))
                })
                .collect::<String>(),
        ),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn jar_with(entries: &[(&str, &str)]) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("stratus-modmeta-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.jar");
        let file = std::fs::File::create(&path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();
        for (name, content) in entries {
            zip.start_file(*name, options).unwrap();
            zip.write_all(content.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        path
    }

    #[test]
    fn reads_fabric_metadata() {
        let path = jar_with(&[(
            "fabric.mod.json",
            r#"{"schemaVersion": 1, "id": "testmod", "version": "1.2.3",
                "name": "Test Mod", "description": "A test mod",
                "authors": ["Alice", {"name": "Bob"}]}"#,
        )]);
        let meta = read_mod_metadata(&path);
        assert_eq!(meta.source, "fabric");
        assert_eq!(meta.name.as_deref(), Some("Test Mod"));
        assert_eq!(meta.version.as_deref(), Some("1.2.3"));
        assert_eq!(meta.authors, vec!["Alice", "Bob"]);
        assert_eq!(meta.description.as_deref(), Some("A test mod"));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn reads_forge_mods_toml() {
        let path = jar_with(&[(
            "META-INF/mods.toml",
            "# comment\nmodLoader=\"javafml\"\n[[mods]]\nmodId=\"testmod\"\nversion=\"2.0\"\ndisplayName=\"Forge Test\"\ndescription=\"Forge mod\"\nauthors=\"Carol, Dave\"\n[[dependencies.testmod]]\n",
        )]);
        // Note: `authors` as a plain string is not an array, so it
        // is ignored by the array reader — name/version still parse.
        let meta = read_mod_metadata(&path);
        assert_eq!(meta.source, "forge");
        assert_eq!(meta.name.as_deref(), Some("Forge Test"));
        assert_eq!(meta.version.as_deref(), Some("2.0"));
        assert_eq!(meta.description.as_deref(), Some("Forge mod"));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn reads_forge_mods_toml_with_author_array() {
        let path = jar_with(&[(
            "META-INF/mods.toml",
            "[[mods]]\nmodId=\"m\"\nversion=\"1.0\"\nauthors=[\"Eve\", \"Frank\"]\n",
        )]);
        let meta = read_mod_metadata(&path);
        assert_eq!(meta.authors, vec!["Eve", "Frank"]);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn unreadable_jar_reports_none_source() {
        let dir =
            std::env::temp_dir().join(format!("stratus-modmeta-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("plain.jar");
        std::fs::write(&path, b"not a zip at all").unwrap();
        let meta = read_mod_metadata(&path);
        assert_eq!(meta.source, "none");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reads_quilt_metadata() {
        let path = jar_with(&[(
            "quilt.mod.json",
            r#"{"quilt_loader": {"id": "qmod", "version": "0.5",
                "metadata": {"name": "Quilt Mod", "description": "Q",
                "contributors": {"Grace": "Author"}}}}"#,
        )]);
        let meta = read_mod_metadata(&path);
        assert_eq!(meta.source, "quilt");
        assert_eq!(meta.name.as_deref(), Some("Quilt Mod"));
        assert_eq!(meta.authors, vec!["Grace"]);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
