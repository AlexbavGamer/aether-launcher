//! Export of an instance as a modpack ZIP (docs/06).
//!
//! Two formats, matching the two import formats:
//!
//! - **Modrinth (`.mrpack`)** — `modrinth.index.json` with
//!   `formatVersion: 1`, `dependencies` and `files[]` (path,
//!   SHA-1, download URLs, size), plus an `overrides` directory.
//! - **CurseForge** — `manifest.json` with
//!   `manifestType: "minecraftModpack"`, `minecraft.version` /
//!   `modLoaders`, `files[]` (project/file ids) and `overrides`,
//!   plus a generated `modlist.html`.
//!
//! Redistribution rule (docs/06): only files whose download URL
//! (Modrinth) or project/file id (CurseForge) is known from the
//! import record are listed in `files[]` — the archive then
//! references them instead of containing them. Mod JARs are
//! **never** copied into the archive: their redistribution is
//! generally not permitted. What *is* copied into `overrides`
//! is the pack's own configuration (`config/`,
//! `resourcepacks/`, `shaderpacks/`, `kubejs/`, `options.txt`,
//! `servers.dat`). Files that cannot be represented in the
//! target format are reported in `skipped` instead of being
//! silently dropped.

use std::io::{Cursor, Write};
use std::path::Path;

use launcher_core::LoaderType;
use serde_json::json;

use crate::error::Result;
use crate::manifest::ModpackFileRef;
use crate::record::ImportedModpack;

/// What an export produced, and what it left out.
#[derive(Debug, Clone)]
pub struct ExportOutcome {
    /// The ZIP bytes of the exported pack.
    pub bytes: Vec<u8>,
    /// Human-readable file name for the archive, e.g.
    /// `my-pack-1.0.0.mrpack`.
    pub file_name: String,
    /// Files that could not be represented in the target format
    /// (no download URL / no project id) and were left out.
    pub skipped: Vec<String>,
}

/// Directories (under `.minecraft`) copied into `overrides`.
const OVERRIDE_DIRS: &[&str] = &["config", "resourcepacks", "shaderpacks", "kubejs"];
/// Top-level files (under `.minecraft`) copied into `overrides`.
const OVERRIDE_FILES: &[&str] = &["options.txt", "servers.dat"];

/// Build a Modrinth `.mrpack` export from an instance's
/// `.minecraft` directory and its import record.
pub fn build_modrinth_export(
    mc_dir: &Path,
    record: &ImportedModpack,
    name: &str,
    version: &str,
) -> Result<ExportOutcome> {
    let mut files_json = Vec::new();
    let mut skipped = Vec::new();
    for file in &record.files {
        match modrinth_file_entry(file) {
            Some(entry) => files_json.push(entry),
            None => skipped.push(describe(file)),
        }
    }
    let mut dependencies = json!({ "minecraft": record.game_version });
    if let Some(loader) = &record.loader {
        let key = match loader.kind {
            LoaderType::Fabric => "fabric-loader",
            LoaderType::Quilt => "quilt-loader",
            LoaderType::Forge => "forge",
            LoaderType::NeoForge => "neoforge",
        };
        dependencies[key] = json!(loader.version);
    }
    let manifest = json!({
        "formatVersion": 1,
        "game": "minecraft",
        "versionId": version,
        "name": name,
        "files": files_json,
        "dependencies": dependencies,
    });
    let manifest_text = serde_json::to_string_pretty(&manifest)
        .map_err(|e| crate::error::ModpackError::Manifest(e.to_string()))?;
    let bytes = build_zip("modrinth.index.json", &manifest_text, None, mc_dir)?;
    Ok(ExportOutcome {
        bytes,
        file_name: format!("{}-{version}.mrpack", slugify(name)),
        skipped,
    })
}

/// Build a CurseForge export ZIP from an instance's `.minecraft`
/// directory and its import record.
pub fn build_curseforge_export(
    mc_dir: &Path,
    record: &ImportedModpack,
    name: &str,
    version: &str,
) -> Result<ExportOutcome> {
    let mut files_json = Vec::new();
    let mut skipped = Vec::new();
    for file in &record.files {
        match (file.project_id, file.file_id) {
            (Some(project_id), Some(file_id)) => {
                files_json.push(json!({
                    "projectID": project_id,
                    "fileID": file_id,
                    "required": file.required,
                }));
            }
            _ => skipped.push(describe(file)),
        }
    }
    let loader_id = record.loader.as_ref().map(|loader| {
        let prefix = match loader.kind {
            LoaderType::Fabric => "fabric",
            LoaderType::Quilt => "quilt",
            LoaderType::Forge => "forge",
            LoaderType::NeoForge => "neoforge",
        };
        format!("{prefix}-{}", loader.version)
    });
    let manifest = json!({
        "minecraft": {
            "version": record.game_version,
            "modLoaders": loader_id.map(|id| vec![json!({"id": id, "primary": true})]).unwrap_or_default(),
        },
        "manifestType": "minecraftModpack",
        "manifestVersion": 1,
        "name": name,
        "version": version,
        "author": "Stratus Launcher",
        "files": files_json,
        "overrides": "overrides",
    });
    let manifest_text = serde_json::to_string_pretty(&manifest)
        .map_err(|e| crate::error::ModpackError::Manifest(e.to_string()))?;
    let modlist = render_modlist(&record.files);
    let bytes = build_zip("manifest.json", &manifest_text, Some(&modlist), mc_dir)?;
    Ok(ExportOutcome {
        bytes,
        file_name: format!("{}-{version}.zip", slugify(name)),
        skipped,
    })
}

fn modrinth_file_entry(file: &ModpackFileRef) -> Option<serde_json::Value> {
    let url = file.url.as_ref().filter(|u| !u.trim().is_empty())?;
    let mut hashes = serde_json::Map::new();
    if let Some(sha1) = &file.sha1 {
        hashes.insert("sha1".to_string(), json!(sha1));
    }
    let mut entry = json!({
        "path": file.path,
        "hashes": hashes,
        "downloads": [url],
    });
    if let Some(size) = file.size {
        entry["fileSize"] = json!(size);
    }
    Some(entry)
}

fn describe(file: &ModpackFileRef) -> String {
    match (file.project_id, file.file_id) {
        (Some(project), Some(file_id)) => {
            format!("CurseForge project {project} file {file_id}")
        }
        _ => file.path.clone(),
    }
}

/// Render `modlist.html` (D-12): like the CurseForge original,
/// each file links to its project/download when one is known —
/// the direct URL for Modrinth files, the CurseForge project
/// page when only the project id is known. Names and URLs are
/// HTML-escaped: both come from modpack data, not from trusted
/// literals.
fn render_modlist(files: &[ModpackFileRef]) -> String {
    let mut html = String::from("<ul>\n");
    for file in files {
        let name = file.path.rsplit('/').next().unwrap_or(&file.path);
        let escaped_name = escape_html(name);
        let href = file
            .url
            .as_ref()
            .filter(|u| !u.trim().is_empty())
            .cloned()
            .or_else(|| {
                file.project_id
                    .map(|id| format!("https://www.curseforge.com/minecraft/mc-mods/{id}"))
            });
        match href {
            Some(url) => html.push_str(&format!(
                "<li><a href=\"{}\">{escaped_name}</a></li>\n",
                escape_html(&url)
            )),
            None => html.push_str(&format!("<li>{escaped_name}</li>\n")),
        }
    }
    html.push_str("</ul>\n");
    html
}

fn escape_html(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

fn build_zip(
    manifest_name: &str,
    manifest_text: &str,
    modlist: Option<&str>,
    mc_dir: &Path,
) -> Result<Vec<u8>> {
    let mut buf = Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut buf);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        zip.start_file(manifest_name, options)
            .map_err(|e| crate::error::ModpackError::Io(e.to_string()))?;
        zip.write_all(manifest_text.as_bytes())
            .map_err(|e| crate::error::ModpackError::Io(e.to_string()))?;
        if let Some(html) = modlist {
            zip.start_file("modlist.html", options)
                .map_err(|e| crate::error::ModpackError::Io(e.to_string()))?;
            zip.write_all(html.as_bytes())
                .map_err(|e| crate::error::ModpackError::Io(e.to_string()))?;
        }
        for dir in OVERRIDE_DIRS {
            let source = mc_dir.join(dir);
            if !source.is_dir() {
                continue;
            }
            add_dir_to_zip(&mut zip, &source, &format!("overrides/{dir}"), options)?;
        }
        for file in OVERRIDE_FILES {
            let source = mc_dir.join(file);
            if !source.is_file() {
                continue;
            }
            let data = std::fs::read(&source)?;
            zip.start_file(format!("overrides/{file}"), options)
                .map_err(|e| crate::error::ModpackError::Io(e.to_string()))?;
            zip.write_all(&data)
                .map_err(|e| crate::error::ModpackError::Io(e.to_string()))?;
        }
        zip.finish()
            .map_err(|e| crate::error::ModpackError::Io(e.to_string()))?;
    }
    Ok(buf.into_inner())
}

fn add_dir_to_zip<W: std::io::Write + std::io::Seek>(
    zip: &mut zip::ZipWriter<W>,
    source: &Path,
    prefix: &str,
    options: zip::write::SimpleFileOptions,
) -> Result<()> {
    let mut stack = vec![(source.to_path_buf(), prefix.to_string())];
    while let Some((dir, dir_prefix)) = stack.pop() {
        let mut entries: Vec<_> = std::fs::read_dir(&dir)?.filter_map(|e| e.ok()).collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            let zip_path = format!("{dir_prefix}/{name}");
            let file_type = entry.file_type()?;
            if file_type.is_dir() {
                stack.push((path, zip_path));
            } else if file_type.is_file() {
                // Never follow symlinks out of the instance.
                if path.is_symlink() {
                    continue;
                }
                let data = std::fs::read(&path)?;
                zip.start_file(zip_path, options)
                    .map_err(|e| crate::error::ModpackError::Io(e.to_string()))?;
                zip.write_all(&data)
                    .map_err(|e| crate::error::ModpackError::Io(e.to_string()))?;
            }
        }
    }
    Ok(())
}

fn slugify(name: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in name.trim().to_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    let slug = out.trim_matches('-').to_string();
    if slug.is_empty() {
        "modpack".to_string()
    } else {
        slug
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::ModpackFormat;
    use crate::model::ProviderKind;

    fn record() -> ImportedModpack {
        ImportedModpack {
            provider: Some(ProviderKind::Modrinth),
            format: ModpackFormat::Modrinth,
            project_id: Some("abc123".to_string()),
            version_id: Some("v1".to_string()),
            name: "Test Pack".to_string(),
            version: Some("1.0.0".to_string()),
            game_version: "1.21.1".to_string(),
            loader: Some(launcher_core::Loader {
                kind: LoaderType::Fabric,
                version: "0.16.9".to_string(),
            }),
            files: vec![
                ModpackFileRef {
                    path: "mods/jei.jar".to_string(),
                    sha1: Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string()),
                    md5: None,
                    size: Some(10),
                    url: Some("https://cdn.modrinth.com/data/jei.jar".to_string()),
                    project_id: None,
                    file_id: None,
                    required: true,
                    unverified: false,
                },
                ModpackFileRef {
                    path: "mods/no-url.jar".to_string(),
                    sha1: None,
                    md5: None,
                    size: None,
                    url: None,
                    project_id: Some(1),
                    file_id: Some(2),
                    required: true,
                    unverified: false,
                },
            ],
            unavailable: Vec::new(),
            source: None,
        }
    }

    #[test]
    fn modrinth_export_references_files_and_skips_unresolvable() {
        let dir = std::env::temp_dir().join("stratus-modpack-export-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("config")).unwrap();
        std::fs::write(dir.join("config/test.cfg"), b"key=value").unwrap();
        let outcome = build_modrinth_export(&dir, &record(), "Test Pack", "1.0.0").unwrap();
        assert_eq!(outcome.file_name, "test-pack-1.0.0.mrpack");
        assert_eq!(outcome.skipped, vec!["CurseForge project 1 file 2"]);
        // Round-trip: the exported archive parses as a Modrinth pack.
        let inspected = crate::zip::inspect_archive(&outcome.bytes).unwrap();
        assert_eq!(inspected.manifest.name, "Test Pack");
        assert_eq!(inspected.manifest.files.len(), 1);
        assert_eq!(inspected.manifest.files[0].path, "mods/jei.jar");
        assert!(
            inspected
                .entries
                .contains(&"modrinth.index.json".to_string())
        );
        assert!(!inspected.entries.contains(&"manifest.json".to_string()));
        assert!(
            inspected
                .entries
                .contains(&"overrides/config/test.cfg".to_string())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn curseforge_export_round_trips() {
        let dir = std::env::temp_dir().join("stratus-modpack-export-cf-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let outcome = build_curseforge_export(&dir, &record(), "Test Pack", "1.0.0").unwrap();
        assert_eq!(outcome.file_name, "test-pack-1.0.0.zip");
        assert_eq!(outcome.skipped, vec!["mods/jei.jar"]);
        let inspected = crate::zip::inspect_archive(&outcome.bytes).unwrap();
        assert_eq!(inspected.manifest.format, ModpackFormat::CurseForge);
        assert_eq!(inspected.manifest.files.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn modlist_links_to_known_urls_and_escapes_names() {
        let files = vec![
            ModpackFileRef {
                path: "mods/jei.jar".to_string(),
                sha1: None,
                md5: None,
                size: None,
                url: Some("https://cdn.modrinth.com/data/jei.jar".to_string()),
                project_id: None,
                file_id: None,
                required: true,
                unverified: false,
            },
            ModpackFileRef {
                path: "mods/cf-mod.jar".to_string(),
                sha1: None,
                md5: None,
                size: None,
                url: None,
                project_id: Some(238222),
                file_id: Some(2),
                required: true,
                unverified: false,
            },
            ModpackFileRef {
                path: "mods/a<b>&\"c.jar".to_string(),
                sha1: None,
                md5: None,
                size: None,
                url: None,
                project_id: None,
                file_id: None,
                required: true,
                unverified: false,
            },
        ];
        let html = render_modlist(&files);
        assert!(
            html.contains("<a href=\"https://cdn.modrinth.com/data/jei.jar\">jei.jar</a>"),
            "{html}"
        );
        assert!(
            html.contains(
                "<a href=\"https://www.curseforge.com/minecraft/mc-mods/238222\">cf-mod.jar</a>"
            ),
            "{html}"
        );
        assert!(html.contains("a&lt;b&gt;&amp;&quot;c.jar"), "{html}");
        assert!(!html.contains("a<b>"), "{html}");
    }
}
