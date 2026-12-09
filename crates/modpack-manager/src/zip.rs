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

use std::io::{Cursor, Read, Seek};
use std::path::{Path, PathBuf};

use launcher_core::LoaderType;

use crate::error::{ModpackError, Result};
use crate::manifest::{
    ParsedModpack, TechnicZipLoader, parse_forge_install_profile, parse_manifest,
    parse_modlist_html, parse_technic_version_json, validate_relative_path,
};

/// Safety limits for a modpack archive.
pub const MAX_ENTRIES: usize = 10_000;
/// 1 GiB of uncompressed data.
pub const MAX_TOTAL_UNCOMPRESSED_BYTES: u64 = 1 << 30;
/// 512 MiB for a single entry.
pub const MAX_ENTRY_UNCOMPRESSED_BYTES: u64 = 512 << 20;
/// Expansion ratio (uncompressed / compressed) above which the
/// archive is treated as a zip bomb.
pub const MAX_EXPANSION_RATIO: u64 = 100;

/// The limits an archive inspection/extraction enforces.
struct Limits {
    max_entries: usize,
    max_total_uncompressed_bytes: u64,
    max_entry_uncompressed_bytes: u64,
    max_expansion_ratio: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_entries: MAX_ENTRIES,
            max_total_uncompressed_bytes: MAX_TOTAL_UNCOMPRESSED_BYTES,
            max_entry_uncompressed_bytes: MAX_ENTRY_UNCOMPRESSED_BYTES,
            max_expansion_ratio: MAX_EXPANSION_RATIO,
        }
    }
}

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
/// must be present at the archive root (`modrinth.index.json` or
/// `manifest.json`); a `modlist.html` at the root is parsed best-effort.
pub fn inspect_archive(bytes: &[u8]) -> Result<InspectedArchive> {
    let archive = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| ModpackError::InvalidZip(format!("could not open archive as ZIP: {e}")))?;
    inspect_archive_inner(archive, &Limits::default())
}

/// Read and validate a modpack archive from a file on disk,
/// without loading the whole archive into memory. Prefer this
/// over `inspect_archive` for archives of unbounded size: a
/// modpack archive can be up to 2 GiB, and holding it in RAM
/// next to the game install is what used to kill the process
/// with an out-of-memory abort (no error shown).
pub fn inspect_archive_file(path: &Path) -> Result<InspectedArchive> {
    let file = std::fs::File::open(path)
        .map_err(|e| ModpackError::InvalidZip(format!("could not open archive file: {e}")))?;
    let archive = zip::ZipArchive::new(file)
        .map_err(|e| ModpackError::InvalidZip(format!("could not open archive as ZIP: {e}")))?;
    inspect_archive_inner(archive, &Limits::default())
}

fn inspect_archive_inner<R: Read + Seek>(
    mut archive: zip::ZipArchive<R>,
    limits: &Limits,
) -> Result<InspectedArchive> {
    let count = archive.len();
    if count == 0 {
        return Err(ModpackError::InvalidZip("archive is empty".to_string()));
    }
    if count > limits.max_entries {
        return Err(ModpackError::InvalidZip(format!(
            "archive has {count} entries, more than the limit of {}",
            limits.max_entries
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
        let name = entry
            .name()
            .map_err(|e| {
                ModpackError::InvalidZip(format!("could not read archive entry {i} name: {e}"))
            })?
            .to_string();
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
        if size > limits.max_entry_uncompressed_bytes {
            return Err(ModpackError::InvalidZip(format!(
                "archive entry '{name}' is {size} bytes, more than the limit of {}",
                limits.max_entry_uncompressed_bytes
            )));
        }
        total_uncompressed = total_uncompressed.saturating_add(size);
        total_compressed = total_compressed.saturating_add(entry.compressed_size());
        if total_uncompressed > limits.max_total_uncompressed_bytes {
            return Err(ModpackError::InvalidZip(format!(
                "archive expands to more than {} bytes",
                limits.max_total_uncompressed_bytes
            )));
        }
        entries.push(validated.clone());
        // Only the manifest (and the optional modlist) are read
        // during inspection; everything else is extracted later.
        // Read through a limiter: a header that understates the
        // real size must not let an entry grow unbounded in
        // memory (the size check above trusts the header).
        if matches!(validated.as_str(), "manifest.json" | "modrinth.index.json") {
            if manifest_text.is_some() {
                return Err(ModpackError::Manifest(
                    "archive has multiple manifests at its root".to_string(),
                ));
            }
            let mut text = String::new();
            let mut limited = (&mut entry).take(size + 1);
            limited.read_to_string(&mut text).map_err(|e| {
                ModpackError::Manifest(format!("{validated} is not valid UTF-8: {e}"))
            })?;
            if text.len() as u64 > size {
                return Err(ModpackError::InvalidZip(format!(
                    "archive entry '{validated}' expands past its declared size"
                )));
            }
            manifest_text = Some(text);
        } else if validated == "modlist.html" {
            let mut text = String::new();
            let mut limited = (&mut entry).take(size + 1);
            if limited.read_to_string(&mut text).is_ok() && (text.len() as u64) <= size {
                modlist_text = Some(text);
            }
        }
    }
    if total_compressed > 0
        && total_uncompressed / total_compressed.max(1) > limits.max_expansion_ratio
    {
        return Err(ModpackError::InvalidZip(format!(
            "archive expansion ratio is over {}x (zip bomb?)",
            limits.max_expansion_ratio
        )));
    }
    let manifest_text = manifest_text.ok_or_else(|| {
        ModpackError::Manifest(
            "archive has no modrinth.index.json or manifest.json at its root".to_string(),
        )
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
    let archive = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| ModpackError::InvalidZip(format!("could not open archive as ZIP: {e}")))?;
    let prefix = format!("{overrides_dir}/");
    extract_overrides_inner(archive, &prefix, destination, &Limits::default())
}

/// Extract the overrides directory of an archive file on disk
/// into `destination`, without loading the archive into memory.
/// The same safety limits as `inspect_archive` are enforced
/// here too (entry count, per-entry and total uncompressed
/// size, expansion ratio), so extraction is safe even for an
/// archive that was never inspected first.
pub fn extract_overrides_file(
    path: &Path,
    overrides_dir: &str,
    destination: &Path,
) -> Result<Vec<PathBuf>> {
    let file = std::fs::File::open(path)
        .map_err(|e| ModpackError::InvalidZip(format!("could not open archive file: {e}")))?;
    let archive = zip::ZipArchive::new(file)
        .map_err(|e| ModpackError::InvalidZip(format!("could not open archive as ZIP: {e}")))?;
    let prefix = format!("{overrides_dir}/");
    extract_overrides_inner(archive, &prefix, destination, &Limits::default())
}

/// Extract *every* entry of an archive file on disk into
/// `destination`, without loading the archive into memory.
/// The same safety limits as the overrides extraction (entry
/// count, per-entry and total uncompressed size, expansion
/// ratio) are enforced here too, so extraction is safe even
/// for an archive that was never inspected first. Symlink
/// entries are skipped; nothing inside is executed.
///
/// Used where the archive *is* the game content, not a
/// wrapper around it: ATLauncher's `Configs.zip`, a Technic
/// single-zip pack, and each Technic per-mod ZIP.
pub fn extract_archive_file(path: &Path, destination: &Path) -> Result<Vec<PathBuf>> {
    let file = std::fs::File::open(path)
        .map_err(|e| ModpackError::InvalidZip(format!("could not open archive file: {e}")))?;
    let archive = zip::ZipArchive::new(file)
        .map_err(|e| ModpackError::InvalidZip(format!("could not open archive as ZIP: {e}")))?;
    extract_overrides_inner(archive, "", destination, &Limits::default())
}

/// Largest `bin/modpack.jar` read while inspecting a Technic
/// single-zip pack (a Forge installer jar is ~6 MB).
pub const MAX_TECHNIC_MODPACK_JAR_BYTES: u64 = 64 * 1024 * 1024;
/// Largest `bin/version.json` / `install_profile.json` read
/// while inspecting a Technic single-zip pack (both are small
/// JSON documents).
pub const MAX_TECHNIC_JSON_BYTES: u64 = 1024 * 1024;

/// What a Technic single-zip pack says about its loader (see
/// `inspect_technic_zip_file`).
#[derive(Debug, Clone, Default)]
pub struct TechnicZipInfo {
    /// Loader evidence from `bin/version.json` (Fabric) or from
    /// `bin/modpack.jar` (Forge). `None` when the zip carries
    /// neither file — the pack then has no identifiable loader
    /// and must not be launched as Vanilla silently.
    pub loader: Option<TechnicZipLoader>,
    /// `bin/modpack.jar` present: the Forge-patched jar, even
    /// when its version could not be determined (a universal
    /// jar ≤1.12.2 carries no version).
    pub has_modpack_jar: bool,
}

/// Inspect a Technic single-zip pack (a pack without Solder,
/// installed from its `url` zip) for loader evidence. The
/// Platform API reports no loader for these packs, so the zip
/// itself is the only source — see the Solder docs
/// (`docs.solder.io/guides/adding-mods/`):
///
/// - `bin/modpack.jar` is the Forge jar (universal ≤1.12.2,
///   installer 1.13+). Its presence means Forge; the version
///   comes from the installer's `install_profile.json` when
///   present, and is unknown otherwise (a universal jar's
///   manifest carries no version — verified against Forge
///   1.12.2-14.23.5.2860: `Tweak-Class` is there, a version
///   is not).
/// - `bin/version.json` is the Fabric case: a version document
///   whose `id`, `mainClass` and `arguments` name the loader
///   and the launch arguments.
///
/// Only the entry names plus the two small JSON documents are
/// read — the archive is never extracted and `bin/modpack.jar`
/// is never executed; a nested jar over the size cap, or one
/// that is not a readable ZIP, keeps the Forge-kind evidence
/// with an unknown version instead of failing the inspection.
pub fn inspect_technic_zip_file(path: &Path) -> Result<TechnicZipInfo> {
    let file = std::fs::File::open(path)
        .map_err(|e| ModpackError::InvalidZip(format!("could not open archive file: {e}")))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|e| ModpackError::InvalidZip(format!("could not open archive as ZIP: {e}")))?;
    let limits = Limits::default();
    let count = archive.len();
    if count > limits.max_entries {
        return Err(ModpackError::InvalidZip(format!(
            "archive has {count} entries, more than the limit of {}",
            limits.max_entries
        )));
    }
    let mut version_json: Option<String> = None;
    let mut modpack_jar_size: Option<u64> = None;
    for i in 0..count {
        let mut entry = archive.by_index(i).map_err(|e| {
            ModpackError::InvalidZip(format!("could not read archive entry {i}: {e}"))
        })?;
        let name = entry
            .name()
            .map_err(|e| {
                ModpackError::InvalidZip(format!("could not read archive entry {i} name: {e}"))
            })?
            .to_string();
        if entry.is_dir() || is_symlink(&entry) {
            continue;
        }
        // Only the two loader files matter here; anything else
        // is game content, read at install time.
        if name != "bin/version.json" && name != "bin/modpack.jar" {
            continue;
        }
        let size = entry.size();
        if name == "bin/version.json" {
            if size > MAX_TECHNIC_JSON_BYTES {
                continue;
            }
            let mut text = String::new();
            let mut limited = (&mut entry).take(size + 1);
            if limited.read_to_string(&mut text).is_ok() && (text.len() as u64) <= size {
                version_json = Some(text);
            }
        } else if size <= MAX_TECHNIC_MODPACK_JAR_BYTES {
            modpack_jar_size = Some(size);
        }
    }
    let has_modpack_jar = modpack_jar_size.is_some();
    // `bin/version.json` (Fabric) wins over `bin/modpack.jar`:
    // a pack ships one loader, and the version document is the
    // precise statement of it.
    if let Some(text) = version_json
        && let Some(loader) = parse_technic_version_json(&text)
    {
        return Ok(TechnicZipInfo {
            loader: Some(loader),
            has_modpack_jar,
        });
    }
    if has_modpack_jar {
        let version = read_technic_modpack_jar_forge_version(&mut archive);
        return Ok(TechnicZipInfo {
            loader: Some(TechnicZipLoader {
                kind: LoaderType::Forge,
                version,
                main_class: None,
                game_args: Vec::new(),
                jvm_args: Vec::new(),
            }),
            has_modpack_jar: true,
        });
    }
    Ok(TechnicZipInfo::default())
}

/// Read the Forge version out of a `bin/modpack.jar` entry:
/// the installer jar (1.13+) carries `install_profile.json`
/// with the full version id; the universal jar (≤1.12.2) does
/// not, so its version is `None`. A jar that cannot be read
/// as a ZIP is not an error here — the Forge-kind evidence
/// stands, only the version is unknown.
fn read_technic_modpack_jar_forge_version<R: Read + Seek>(
    archive: &mut zip::ZipArchive<R>,
) -> Option<String> {
    let mut entry = archive.by_name("bin/modpack.jar").ok()?;
    let size = entry.size();
    if size > MAX_TECHNIC_MODPACK_JAR_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    let mut limited = (&mut entry).take(size + 1);
    if limited.read_to_end(&mut bytes).is_err() || (bytes.len() as u64) > size {
        return None;
    }
    drop(entry);
    let mut nested = zip::ZipArchive::new(Cursor::new(bytes)).ok()?;
    let mut profile = nested.by_name("install_profile.json").ok()?;
    let profile_size = profile.size();
    if profile_size > MAX_TECHNIC_JSON_BYTES {
        return None;
    }
    let mut text = String::new();
    let mut limited = (&mut profile).take(profile_size + 1);
    if limited.read_to_string(&mut text).is_err() || (text.len() as u64) > profile_size {
        return None;
    }
    parse_forge_install_profile(&text).map(|loader| loader.version)
}

/// Directory at the root of a CurseForge export ZIP that may
/// hold the pack's profile artwork (a single image). Only
/// CurseForge packs have it — `.mrpack` files do not.
pub const PROFILE_IMAGE_DIR: &str = "profileImage";
/// Largest profile image accepted (5 MiB).
pub const MAX_PROFILE_IMAGE_BYTES: u64 = 5 << 20;
/// Image extensions accepted for a profile image.
pub const PROFILE_IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp", "gif"];

/// Whether a file name has an accepted profile-image extension
/// (case-insensitive).
pub fn is_profile_image_extension(name: &str) -> bool {
    Path::new(name)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| PROFILE_IMAGE_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
}

/// Extract the pack's profile image (see `PROFILE_IMAGE_DIR`)
/// from an archive file on disk into
/// `destination/profileImage/`. The first image file by name
/// wins when there is more than one; anything else in the
/// directory is ignored. An archive without a usable profile
/// image returns `Ok(None)` — a missing or invalid image never
/// fails an import, it just means the instance keeps the loader
/// icon. The same entry rules as the overrides extraction
/// apply (no symlinks, no path traversal, per-entry size cap).
pub fn extract_profile_image_file(path: &Path, destination: &Path) -> Result<Option<PathBuf>> {
    let file = std::fs::File::open(path)
        .map_err(|e| ModpackError::InvalidZip(format!("could not open archive file: {e}")))?;
    let archive = zip::ZipArchive::new(file)
        .map_err(|e| ModpackError::InvalidZip(format!("could not open archive as ZIP: {e}")))?;
    extract_profile_image_inner(archive, destination, MAX_PROFILE_IMAGE_BYTES)
}

fn extract_profile_image_inner<R: Read + Seek>(
    mut archive: zip::ZipArchive<R>,
    destination: &Path,
    max_bytes: u64,
) -> Result<Option<PathBuf>> {
    let limits = Limits::default();
    let prefix = format!("{PROFILE_IMAGE_DIR}/");
    let count = archive.len();
    if count > limits.max_entries {
        return Err(ModpackError::InvalidZip(format!(
            "archive has {count} entries, more than the limit of {}",
            limits.max_entries
        )));
    }
    // Collect the image candidates first: the first by file
    // name wins, and the archive order is not significant.
    let mut candidates: Vec<(String, u64)> = Vec::new();
    for i in 0..count {
        let entry = archive.by_index(i).map_err(|e| {
            ModpackError::InvalidZip(format!("could not read archive entry {i}: {e}"))
        })?;
        let name = entry
            .name()
            .map_err(|e| {
                ModpackError::InvalidZip(format!("could not read archive entry {i} name: {e}"))
            })?
            .to_string();
        let Some(relative) = name.strip_prefix(&prefix) else {
            continue;
        };
        // Only direct children of `profileImage/` — a nested
        // path (`sub/img.png`) or a traversal (`../evil.png`)
        // is not the pack's artwork.
        if relative.is_empty()
            || entry.is_dir()
            || relative.contains('/')
            || relative.contains('\\')
        {
            continue;
        }
        if is_symlink(&entry) {
            tracing::warn!(entry = %name, "skipping symlink entry in modpack archive");
            continue;
        }
        if !is_profile_image_extension(relative) {
            continue;
        }
        let size = entry.size();
        if size > max_bytes {
            tracing::warn!(entry = %name, size, "skipping oversized profile image");
            continue;
        }
        candidates.push((relative.to_string(), size));
    }
    candidates.sort();
    let Some((name, size)) = candidates.into_iter().next() else {
        return Ok(None);
    };
    let relative = validate_relative_path(&name).ok_or_else(|| {
        ModpackError::InvalidZip(format!("archive entry has an unsafe path: '{name}'"))
    })?;
    let target = destination.join(PROFILE_IMAGE_DIR).join(&relative);
    // Defence in depth: the validated relative path cannot
    // escape, but check the joined path anyway.
    if !target.starts_with(destination) {
        return Err(ModpackError::InvalidZip(format!(
            "archive entry escapes the destination: '{name}'"
        )));
    }
    // Re-open the chosen entry by name (the scan above only
    // collected candidates).
    let mut entry = archive.by_name(&format!("{prefix}{name}")).map_err(|e| {
        ModpackError::InvalidZip(format!("could not read archive entry '{name}': {e}"))
    })?;
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut file = std::fs::File::create(&target)?;
    // Copy through a limiter: a header that understates the
    // real size must not let an entry fill the disk.
    let mut limited = (&mut entry).take(size + 1);
    let copied = std::io::copy(&mut limited, &mut file)?;
    if copied > size {
        return Err(ModpackError::InvalidZip(format!(
            "archive entry '{name}' expands past its declared size"
        )));
    }
    Ok(Some(PathBuf::from(PROFILE_IMAGE_DIR).join(relative)))
}

fn extract_overrides_inner<R: Read + Seek>(
    mut archive: zip::ZipArchive<R>,
    prefix: &str,
    destination: &Path,
    limits: &Limits,
) -> Result<Vec<PathBuf>> {
    let count = archive.len();
    if count > limits.max_entries {
        return Err(ModpackError::InvalidZip(format!(
            "archive has {count} entries, more than the limit of {}",
            limits.max_entries
        )));
    }
    let mut extracted = Vec::new();
    let mut total_uncompressed: u64 = 0;
    let mut total_compressed: u64 = 0;
    for i in 0..count {
        let mut entry = archive.by_index(i).map_err(|e| {
            ModpackError::InvalidZip(format!("could not read archive entry {i}: {e}"))
        })?;
        let name = entry
            .name()
            .map_err(|e| {
                ModpackError::InvalidZip(format!("could not read archive entry {i} name: {e}"))
            })?
            .to_string();
        let Some(relative) = name.strip_prefix(prefix) else {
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
        let size = entry.size();
        if size > limits.max_entry_uncompressed_bytes {
            return Err(ModpackError::InvalidZip(format!(
                "archive entry '{name}' is {size} bytes, more than the limit of {}",
                limits.max_entry_uncompressed_bytes
            )));
        }
        total_uncompressed = total_uncompressed.saturating_add(size);
        total_compressed = total_compressed.saturating_add(entry.compressed_size());
        if total_uncompressed > limits.max_total_uncompressed_bytes {
            return Err(ModpackError::InvalidZip(format!(
                "archive expands to more than {} bytes",
                limits.max_total_uncompressed_bytes
            )));
        }
        if total_compressed > 0
            && total_uncompressed / total_compressed.max(1) > limits.max_expansion_ratio
        {
            return Err(ModpackError::InvalidZip(format!(
                "archive expansion ratio is over {}x (zip bomb?)",
                limits.max_expansion_ratio
            )));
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
        // Copy through a limiter: a header that understates the
        // real size must not let an entry fill the disk.
        let mut limited = (&mut entry).take(size + 1);
        let copied = std::io::copy(&mut limited, &mut file)?;
        if copied > size {
            return Err(ModpackError::InvalidZip(format!(
                "archive entry '{name}' expands past its declared size"
            )));
        }
        extracted.push(PathBuf::from(relative));
    }
    Ok(extracted)
}

fn is_symlink<R: Read + Seek>(entry: &zip::read::ZipFile<'_, R>) -> bool {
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
    fn inspects_archive_from_file_without_loading_it() {
        let bytes = build_zip(&[
            ("manifest.json", MANIFEST.as_bytes()),
            ("overrides/config/test.cfg", b"key=value"),
        ]);
        let dir = std::env::temp_dir().join("stratus-modpack-test-inspect-file");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("pack.mrpack");
        std::fs::write(&path, &bytes).unwrap();
        let inspected = inspect_archive_file(&path).expect("inspect from file");
        assert_eq!(inspected.manifest.name, "Zip Pack");
        assert_eq!(inspected.entries.len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extracts_overrides_from_file_without_loading_it() {
        let bytes = build_zip(&[
            ("manifest.json", MANIFEST.as_bytes()),
            ("overrides/config/test.cfg", b"key=value"),
        ]);
        let dir = std::env::temp_dir().join("stratus-modpack-test-extract-file");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("pack.mrpack");
        std::fs::write(&path, &bytes).unwrap();
        let out = dir.join("mc");
        let extracted = extract_overrides_file(&path, "overrides", &out).expect("extract file");
        assert_eq!(extracted, vec![PathBuf::from("config/test.cfg")]);
        assert_eq!(
            std::fs::read_to_string(out.join("config/test.cfg")).unwrap(),
            "key=value"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extraction_enforces_size_limits_even_without_inspection() {
        let bytes = build_zip(&[
            ("manifest.json", MANIFEST.as_bytes()),
            ("overrides/big.bin", b"0123456789"),
        ]);
        let archive = zip::ZipArchive::new(Cursor::new(bytes.clone())).unwrap();
        let limits = Limits {
            max_entry_uncompressed_bytes: 5,
            ..Default::default()
        };
        let dir = std::env::temp_dir().join("stratus-modpack-test-extract-limits");
        let _ = std::fs::remove_dir_all(&dir);
        assert!(matches!(
            extract_overrides_inner(archive, "overrides", &dir, &limits),
            Err(ModpackError::InvalidZip(_))
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extracts_profile_image_from_file() {
        let bytes = build_zip(&[
            ("manifest.json", MANIFEST.as_bytes()),
            ("profileImage/dragonminez.png", b"fake-png-bytes"),
        ]);
        let dir = std::env::temp_dir().join("stratus-modpack-test-profile-image");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("pack.zip");
        std::fs::write(&path, &bytes).unwrap();
        let out = dir.join("instance");
        let extracted = extract_profile_image_file(&path, &out).expect("extract profile image");
        assert_eq!(
            extracted,
            Some(PathBuf::from("profileImage/dragonminez.png"))
        );
        assert_eq!(
            std::fs::read(out.join("profileImage/dragonminez.png")).unwrap(),
            b"fake-png-bytes"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn profile_image_absent_returns_none() {
        let bytes = build_zip(&[
            ("manifest.json", MANIFEST.as_bytes()),
            ("overrides/config/test.cfg", b"key=value"),
        ]);
        let dir = std::env::temp_dir().join("stratus-modpack-test-profile-absent");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("pack.zip");
        std::fs::write(&path, &bytes).unwrap();
        let out = dir.join("instance");
        assert_eq!(extract_profile_image_file(&path, &out).unwrap(), None);
        assert!(!out.join("profileImage").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn profile_image_ignores_non_image_files() {
        let bytes = build_zip(&[
            ("manifest.json", MANIFEST.as_bytes()),
            ("profileImage/readme.txt", b"not an image"),
        ]);
        let dir = std::env::temp_dir().join("stratus-modpack-test-profile-nonimage");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("pack.zip");
        std::fs::write(&path, &bytes).unwrap();
        let out = dir.join("instance");
        assert_eq!(extract_profile_image_file(&path, &out).unwrap(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn profile_image_picks_first_by_name() {
        let bytes = build_zip(&[
            ("manifest.json", MANIFEST.as_bytes()),
            ("profileImage/b.png", b"b"),
            ("profileImage/a.jpg", b"a"),
        ]);
        let dir = std::env::temp_dir().join("stratus-modpack-test-profile-first");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("pack.zip");
        std::fs::write(&path, &bytes).unwrap();
        let out = dir.join("instance");
        assert_eq!(
            extract_profile_image_file(&path, &out).unwrap(),
            Some(PathBuf::from("profileImage/a.jpg"))
        );
        assert!(!out.join("profileImage/b.png").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn profile_image_skips_oversized_and_traversal() {
        // Oversized: the inner function takes the cap, so the
        // test does not need a real 5 MiB entry.
        let bytes = build_zip(&[
            ("manifest.json", MANIFEST.as_bytes()),
            ("profileImage/big.png", b"0123456789"),
        ]);
        let archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        let dir = std::env::temp_dir().join("stratus-modpack-test-profile-big");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(extract_profile_image_inner(archive, &dir, 5).unwrap(), None);
        // Traversal and nested paths are not the pack's artwork.
        let bytes = build_zip(&[
            ("manifest.json", MANIFEST.as_bytes()),
            ("profileImage/../evil.png", b"evil"),
            ("profileImage/sub/nested.png", b"nested"),
        ]);
        let archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        assert_eq!(
            extract_profile_image_inner(archive, &dir, MAX_PROFILE_IMAGE_BYTES).unwrap(),
            None
        );
        assert!(!dir.join("evil.png").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extracts_every_entry_from_archive_file() {
        // ATLauncher Configs.zip / Technic zips: the archive
        // itself is the game content (config/, scripts/, mods/).
        let bytes = build_zip(&[
            ("config/test.cfg", b"cfg"),
            ("scripts/startup.zs", b"zs"),
            ("mods/mod.jar", b"jar"),
        ]);
        let path = std::env::temp_dir().join("stratus-modpack-test-extract-all.zip");
        std::fs::write(&path, &bytes).unwrap();
        let dir = std::env::temp_dir().join("stratus-modpack-test-extract-all");
        let _ = std::fs::remove_dir_all(&dir);
        let extracted = extract_archive_file(&path, &dir).unwrap();
        assert_eq!(extracted.len(), 3);
        assert!(dir.join("config/test.cfg").exists());
        assert!(dir.join("mods/mod.jar").exists());
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn extract_all_rejects_traversal_entry() {
        let bytes = build_zip(&[("../evil.txt", b"evil"), ("mods/mod.jar", b"jar")]);
        let path = std::env::temp_dir().join("stratus-modpack-test-extract-all-evil.zip");
        std::fs::write(&path, &bytes).unwrap();
        let dir = std::env::temp_dir().join("stratus-modpack-test-extract-all-evil");
        let _ = std::fs::remove_dir_all(&dir);
        assert!(extract_archive_file(&path, &dir).is_err());
        assert!(!dir.join("evil.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn garbage_bytes_never_panic() {
        // Malformed archives must fail as errors, never panic
        // (a panic in a background import task used to leave the
        // job stuck; a panic on the wrong thread kills the app).
        let samples: &[&[u8]] = &[
            b"",
            b"PK",
            b"PK\x03\x04",
            b"PK\x03\x04\x14\x00\x00\x00\x08\x00",
            &vec![0xff; 512],
            &vec![b'P'; 4096],
        ];
        for sample in samples {
            assert!(
                inspect_archive(sample).is_err(),
                "inspect must reject garbage"
            );
            let dir = std::env::temp_dir().join("stratus-modpack-test-garbage");
            let _ = std::fs::remove_dir_all(&dir);
            assert!(
                extract_overrides(sample, "overrides", &dir).is_err(),
                "extract must reject garbage"
            );
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// Write a zip to a temp file and inspect it as a Technic
    /// single-zip pack.
    fn inspect_technic(entries: &[(&str, &[u8])]) -> TechnicZipInfo {
        let bytes = build_zip(entries);
        static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("stratus-modpack-test-technic-zip-{n}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("pack.zip");
        std::fs::write(&path, &bytes).unwrap();
        let info = inspect_technic_zip_file(&path).expect("technic zip inspection");
        let _ = std::fs::remove_dir_all(&dir);
        info
    }

    #[test]
    fn technic_zip_forge_installer_jar_identifies_version() {
        // A 1.13+ pack ships the Forge *installer* jar as
        // `bin/modpack.jar`; its `install_profile.json` states
        // the full version id.
        let installer_jar = build_zip(&[(
            "install_profile.json",
            br#"{"spec":1,"profile":"forge","version":"1.20.1-forge-47.2.0","minecraft":"1.20.1"}"#,
        )]);
        let info = inspect_technic(&[
            ("bin/modpack.jar", &installer_jar),
            ("mods/mod.jar", b"jar"),
            ("config/test.cfg", b"cfg"),
        ]);
        assert!(info.has_modpack_jar);
        let loader = info.loader.expect("forge loader");
        assert_eq!(loader.kind, LoaderType::Forge);
        assert_eq!(loader.version.as_deref(), Some("47.2.0"));
        assert_eq!(
            loader.as_loader(),
            Some(launcher_core::Loader {
                kind: LoaderType::Forge,
                version: "47.2.0".to_string()
            })
        );
    }

    #[test]
    fn technic_zip_forge_universal_jar_has_unknown_version() {
        // A ≤1.12.2 pack ships the Forge *universal* jar: its
        // manifest names the tweak class but no version
        // (verified against Forge 1.12.2-14.23.5.2860), so the
        // loader kind is known and the version honestly is not.
        let universal_jar = build_zip(&[(
            "META-INF/MANIFEST.MF",
            b"Manifest-Version: 1.0\nTweak-Class: net.minecraftforge.fml.common.launcher.FMLTweaker\n",
        )]);
        let info = inspect_technic(&[
            ("bin/modpack.jar", &universal_jar),
            ("mods/mod.jar", b"jar"),
        ]);
        assert!(info.has_modpack_jar);
        let loader = info.loader.expect("forge loader");
        assert_eq!(loader.kind, LoaderType::Forge);
        assert!(loader.version.is_none());
        assert!(loader.as_loader().is_none());
    }

    #[test]
    fn technic_zip_fabric_version_json_identifies_loader() {
        // The Solder-documented Fabric case: `bin/version.json`
        // names the loader, the main class and the arguments.
        let info = inspect_technic(&[
            (
                "bin/version.json",
                br#"{"id":"fabric-loader-0.16.9-1.21.1","mainClass":"net.fabricmc.loader.impl.launch.knot.KnotClient","arguments":{"game":["--foo"],"jvm":["-Xmx2G"]}}"#,
            ),
            ("mods/mod.jar", b"jar"),
        ]);
        assert!(!info.has_modpack_jar);
        let loader = info.loader.expect("fabric loader");
        assert_eq!(loader.kind, LoaderType::Fabric);
        assert_eq!(loader.version.as_deref(), Some("0.16.9"));
        assert_eq!(
            loader.main_class.as_deref(),
            Some("net.fabricmc.loader.impl.launch.knot.KnotClient")
        );
        assert_eq!(loader.game_args, vec!["--foo"]);
        assert_eq!(loader.jvm_args, vec!["-Xmx2G"]);
    }

    #[test]
    fn technic_zip_without_loader_files_has_no_loader() {
        // No `bin/modpack.jar`, no `bin/version.json`: the pack
        // has no identifiable loader — the importer must not
        // silently launch it as Vanilla.
        let info = inspect_technic(&[("mods/mod.jar", b"jar"), ("config/test.cfg", b"cfg")]);
        assert!(!info.has_modpack_jar);
        assert!(info.loader.is_none());
    }

    #[test]
    fn technic_zip_version_json_wins_over_modpack_jar() {
        // Both loader files present (should not happen in a
        // well-formed pack): the precise version document wins.
        let installer_jar = build_zip(&[(
            "install_profile.json",
            br#"{"version":"1.20.1-forge-47.2.0"}"#,
        )]);
        let info = inspect_technic(&[
            ("bin/modpack.jar", &installer_jar),
            (
                "bin/version.json",
                br#"{"id":"fabric-loader-0.16.9-1.21.1"}"#,
            ),
        ]);
        assert!(info.has_modpack_jar);
        let loader = info.loader.expect("fabric loader");
        assert_eq!(loader.kind, LoaderType::Fabric);
        assert_eq!(loader.version.as_deref(), Some("0.16.9"));
    }

    #[test]
    fn technic_zip_garbage_is_rejected() {
        let dir = std::env::temp_dir().join("stratus-modpack-test-technic-garbage");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("pack.zip");
        std::fs::write(&path, b"this is not a zip").unwrap();
        assert!(inspect_technic_zip_file(&path).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
