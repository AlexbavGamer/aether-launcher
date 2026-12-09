//! Library resolution for a platform.
//!
//! Given a parsed version JSON and a target platform, this crate
//! decides which libraries apply (docs/05), which artifacts must be
//! downloaded, which native classifier to use, and in which order
//! the artifacts form the classpath. It does not download anything:
//! callers feed the returned `LibraryDownload`s to the
//! download-manager.
//!
//! Natives extraction (`extract_natives`) unpacks a native JAR into
//! a directory, honouring the version metadata's `extract.exclude`
//! list, and refuses entries that would escape the destination
//! (zip-slip).

use std::collections::HashSet;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use launcher_core::Platform;
use metadata_parser::{Artifact, Library, VersionJson, library_applies};
use modpack_manager::zip::{
    MAX_ENTRIES, MAX_ENTRY_UNCOMPRESSED_BYTES, MAX_EXPANSION_RATIO, MAX_TOTAL_UNCOMPRESSED_BYTES,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Errors from library resolution / natives extraction.
#[derive(Debug, Error)]
pub enum LibraryError {
    #[error("I/O error: {0}")]
    Io(String),

    #[error("invalid archive: {0}")]
    Archive(String),
}

impl From<io::Error> for LibraryError {
    fn from(err: io::Error) -> Self {
        Self::Io(err.to_string())
    }
}

pub type Result<T> = std::result::Result<T, LibraryError>;

/// One file the installer must download.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibraryDownload {
    /// Maven coordinates of the owning library.
    pub library_name: String,
    /// Path relative to the `libraries/` root, from the metadata.
    pub relative_path: String,
    pub url: String,
    pub sha1: String,
    pub size: u64,
    pub kind: DownloadKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DownloadKind {
    /// Main JAR: goes on the classpath.
    Artifact,
    /// Platform native JAR: extracted, not on the classpath.
    Native,
}

/// Everything the installer needs for one version on one platform.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ResolvedLibraries {
    /// Classpath entries, in version-JSON order, as paths relative
    /// to the `libraries/` root.
    pub classpath: Vec<PathBuf>,
    /// All files to download (artifacts + natives).
    pub downloads: Vec<LibraryDownload>,
}

/// Resolve the libraries of a version for a platform.
///
/// - Libraries whose rules exclude the platform are skipped.
/// - A library without a `downloads.artifact` is skipped (some
///   libraries are only referenced by loaders, or have no direct
///   download).
/// - When the library declares `natives` for the platform OS, the
///   matching classifier artifact is added as a native download and
///   is *not* put on the classpath.
/// - The classpath keeps the version JSON's order (docs/05: never
///   build it by concatenating an unordered set).
/// - A library listed twice collapses to its first occurrence:
///   the same artifact path twice on the launch classpath makes
///   ModLauncher's `UnionFileSystem` refuse the launch with
///   `IllegalStateException: Duplicate key ...`, and the same
///   download twice would be fetched and recorded twice. Two
///   *different* versions of one artifact have different paths
///   and are both kept — choosing between versions is the merge
///   layer's job (`merge_into_version`), not this one.
pub fn resolve_libraries(version: &VersionJson, platform: Platform) -> ResolvedLibraries {
    let mut resolved = ResolvedLibraries::default();
    let mut seen_classpath: HashSet<&str> = HashSet::new();
    let mut seen_downloads: HashSet<(&str, DownloadKind)> = HashSet::new();
    for library in &version.libraries {
        if !library_applies(library, platform) {
            continue;
        }
        let Some(downloads) = &library.downloads else {
            continue;
        };
        if let Some(artifact) = &downloads.artifact {
            if seen_classpath.insert(artifact.path.as_str()) {
                resolved.classpath.push(PathBuf::from(&artifact.path));
            }
            if seen_downloads.insert((artifact.path.as_str(), DownloadKind::Artifact)) {
                resolved
                    .downloads
                    .push(to_download(library, artifact, DownloadKind::Artifact));
            }
        }
        if let Some(native) = native_artifact_for(library, platform, downloads) {
            if seen_downloads.insert((native.path.as_str(), DownloadKind::Native)) {
                resolved
                    .downloads
                    .push(to_download(library, native, DownloadKind::Native));
            }
        }
    }
    resolved
}

fn to_download(library: &Library, artifact: &Artifact, kind: DownloadKind) -> LibraryDownload {
    LibraryDownload {
        library_name: library.name.clone(),
        relative_path: artifact.path.clone(),
        url: artifact.url.clone(),
        sha1: artifact.sha1.clone(),
        size: artifact.size,
        kind,
    }
}

/// The native classifier artifact for this platform, if the library
/// declares natives for the platform OS and the classifier exists.
fn native_artifact_for<'a>(
    library: &'a Library,
    platform: Platform,
    downloads: &'a metadata_parser::LibraryDownloads,
) -> Option<&'a Artifact> {
    let natives = library.natives.as_ref()?;
    let classifier_key = natives.get(platform.os.mojang_name())?;
    let classifiers = downloads.classifiers.as_ref()?;
    classifiers.get(classifier_key)
}

/// Exclusion prefixes for a library's native extraction, from the
/// version metadata (`extract.exclude`, usually `META-INF/`).
pub fn extract_exclusions(library: &Library) -> Vec<String> {
    library
        .extract
        .as_ref()
        .map(|e| e.exclude.clone())
        .unwrap_or_default()
}

/// Extract a native JAR into `dest_dir`, skipping directories and
/// any entry whose name starts with an `exclude` prefix. Returns the
/// extracted file paths. Entries that would escape `dest_dir` are
/// rejected instead of written.
///
/// The same anti-zip-bomb limits as modpack archives apply
/// (`modpack-manager/src/zip.rs`: entry count, total and
/// per-entry uncompressed size, expansion ratio), symlink entries
/// are skipped, and the destination of every entry is validated
/// *before* any directory is created for it.
pub fn extract_natives(
    jar_path: &Path,
    dest_dir: &Path,
    exclude: &[String],
) -> Result<Vec<PathBuf>> {
    let file = std::fs::File::open(jar_path).map_err(|e| LibraryError::Io(e.to_string()))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| LibraryError::Archive(e.to_string()))?;
    let count = archive.len();
    if count > MAX_ENTRIES {
        return Err(LibraryError::Archive(format!(
            "archive has {count} entries, more than the limit of {MAX_ENTRIES}"
        )));
    }
    std::fs::create_dir_all(dest_dir).map_err(|e| LibraryError::Io(e.to_string()))?;
    let dest_dir_canon = dest_dir
        .canonicalize()
        .map_err(|e| LibraryError::Io(e.to_string()))?;
    let mut extracted = Vec::new();
    let mut total_uncompressed: u64 = 0;
    let mut total_compressed: u64 = 0;
    let mut written_total: u64 = 0;
    for i in 0..count {
        let entry = archive
            .by_index(i)
            .map_err(|e| LibraryError::Archive(e.to_string()))?;
        let name = entry
            .name()
            .map_err(|e| {
                LibraryError::Archive(format!("could not read archive entry {i} name: {e}"))
            })?
            .to_string();
        if entry.is_dir()
            || exclude
                .iter()
                .any(|prefix| name.starts_with(prefix.as_str()))
        {
            continue;
        }
        // Skip symlinks: never follow a link out of the
        // destination directory.
        if entry.is_symlink() {
            continue;
        }
        let size = entry.size();
        if size > MAX_ENTRY_UNCOMPRESSED_BYTES {
            return Err(LibraryError::Archive(format!(
                "archive entry '{name}' is {size} bytes, more than the limit of {MAX_ENTRY_UNCOMPRESSED_BYTES}"
            )));
        }
        total_uncompressed = total_uncompressed.saturating_add(size);
        total_compressed = total_compressed.saturating_add(entry.compressed_size());
        if total_uncompressed > MAX_TOTAL_UNCOMPRESSED_BYTES {
            return Err(LibraryError::Archive(format!(
                "archive expands to more than {MAX_TOTAL_UNCOMPRESSED_BYTES} bytes"
            )));
        }
        // Zip-slip guard, before creating any directory: resolve
        // `.`/`..` lexically and require the result to stay
        // inside the destination.
        let dest = normalize_lexical(&dest_dir_canon.join(&name));
        if !dest.starts_with(&dest_dir_canon) {
            return Err(LibraryError::Archive(format!(
                "entry escapes destination: {name}"
            )));
        }
        let parent = dest
            .parent()
            .ok_or_else(|| LibraryError::Archive(format!("entry has no parent: {name}")))?;
        std::fs::create_dir_all(parent).map_err(|e| LibraryError::Io(e.to_string()))?;
        // Defence in depth: the canonical parent must still be
        // inside the destination (catches a pre-existing symlink
        // planted in the destination tree).
        let dest_canon = parent
            .canonicalize()
            .map_err(|e| LibraryError::Io(e.to_string()))?;
        if !dest_canon.starts_with(&dest_dir_canon) {
            return Err(LibraryError::Archive(format!(
                "entry escapes destination: {name}"
            )));
        }
        let mut out = std::fs::File::create(&dest).map_err(|e| LibraryError::Io(e.to_string()))?;
        // Copy through a limiter, not the raw entry: the declared
        // size comes from the archive header, so the bytes
        // actually written are capped and checked.
        let remaining = MAX_TOTAL_UNCOMPRESSED_BYTES.saturating_sub(written_total);
        let written = io::copy(&mut entry.take(remaining.min(size)), &mut out)
            .map_err(|e| LibraryError::Io(e.to_string()))?;
        if written != size {
            return Err(LibraryError::Archive(format!(
                "archive entry '{name}' stopped after {written} of {size} bytes"
            )));
        }
        written_total += written;
        extracted.push(dest);
    }
    if total_compressed > 0 && total_uncompressed / total_compressed.max(1) > MAX_EXPANSION_RATIO {
        return Err(LibraryError::Archive(format!(
            "archive expansion ratio is over {MAX_EXPANSION_RATIO}x (zip bomb?)"
        )));
    }
    Ok(extracted)
}

/// Empty a natives directory before (re-)extraction, so files
/// from an older natives JAR cannot survive between installs of
/// the same version. The directory is scoped to the given path
/// — nothing outside it is touched. A missing directory is fine
/// (extraction recreates it), and the call is idempotent. A
/// symlink at the path is removed as a link, never followed.
///
/// Call this once before the extraction loop, not inside
/// `extract_natives`: a version usually has several native JARs
/// extracted into the same directory, so cleaning per JAR would
/// delete the previous JAR's files.
pub fn clear_natives_dir(dir: &Path) -> Result<()> {
    let meta = match std::fs::symlink_metadata(dir) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(LibraryError::Io(e.to_string())),
    };
    if meta.file_type().is_symlink() {
        // Never follow the link: remove it and recreate an empty
        // real directory in its place.
        std::fs::remove_file(dir).map_err(|e| LibraryError::Io(e.to_string()))?;
        std::fs::create_dir_all(dir).map_err(|e| LibraryError::Io(e.to_string()))?;
        return Ok(());
    }
    if !meta.is_dir() {
        return Err(LibraryError::Io(format!(
            "natives path is not a directory: {}",
            dir.display()
        )));
    }
    // `remove_dir_all` removes links as links, never following
    // them into their targets.
    std::fs::remove_dir_all(dir).map_err(|e| LibraryError::Io(e.to_string()))?;
    std::fs::create_dir_all(dir).map_err(|e| LibraryError::Io(e.to_string()))?;
    Ok(())
}

/// Resolve `.` and `..` components lexically, without touching
/// the filesystem, so a destination can be checked for escape
/// before any directory is created.
fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use launcher_core::{Arch, Os};
    use metadata_parser::parse_version_json;

    fn fixture() -> VersionJson {
        let text = include_str!("../../../tests/fixtures/version-1.21.1.json");
        parse_version_json(text).expect("fixture must parse")
    }

    #[test]
    fn linux_resolution_skips_windows_only_and_picks_linux_natives() {
        let version = fixture();
        let platform = Platform {
            os: Os::Linux,
            arch: Arch::X86_64,
        };
        let resolved = resolve_libraries(&version, platform);
        // logging (artifact) + lwjgl (artifact) + not-osx (artifact).
        assert_eq!(resolved.classpath.len(), 3);
        assert!(
            resolved
                .classpath
                .iter()
                .all(|p| p.to_string_lossy().ends_with(".jar"))
        );
        // Order follows the version JSON.
        assert!(
            resolved.classpath[0]
                .to_string_lossy()
                .contains("logging-1.4.0")
        );
        assert!(
            resolved.classpath[1]
                .to_string_lossy()
                .contains("lwjgl-3.3.3.jar")
        );
        // One native download: lwjgl natives-linux.
        let natives: Vec<_> = resolved
            .downloads
            .iter()
            .filter(|d| d.kind == DownloadKind::Native)
            .collect();
        assert_eq!(natives.len(), 1);
        assert!(natives[0].relative_path.contains("natives-linux"));
        // Windows-only library contributes nothing on Linux.
        assert!(
            !resolved
                .downloads
                .iter()
                .any(|d| d.library_name.contains("windows-only"))
        );
        // Total downloads: 3 artifacts + 1 native.
        assert_eq!(resolved.downloads.len(), 4);
    }

    #[test]
    fn windows_resolution_picks_windows_natives_and_includes_windows_only() {
        let version = fixture();
        let platform = Platform {
            os: Os::Windows,
            arch: Arch::X86_64,
        };
        let resolved = resolve_libraries(&version, platform);
        assert!(
            resolved
                .downloads
                .iter()
                .any(|d| d.library_name.contains("windows-only"))
        );
        let natives: Vec<_> = resolved
            .downloads
            .iter()
            .filter(|d| d.kind == DownloadKind::Native)
            .collect();
        assert_eq!(natives.len(), 1);
        assert!(natives[0].relative_path.contains("natives-windows"));
    }

    #[test]
    fn resolve_libraries_dedupes_duplicate_artifacts() {
        // Safety net for the NeoForge duplicate-key launch
        // failure: a version whose libraries list the same
        // artifact twice (a merged profile before the merge
        // dedup, or a hand-installed profile) must not put the
        // same JAR twice on the classpath — ModLauncher's
        // `UnionFileSystem` refuses that with
        // `IllegalStateException: Duplicate key ...` — and must
        // not record the same download twice either.
        let text = r#"{
            "id": "1.21.1", "type": "release",
            "mainClass": "net.minecraft.client.main.Main",
            "downloads": {"client": {"sha1": "dddddddddddddddddddddddddddddddddddddddd", "size": 1, "url": "https://example.com/client.jar"}},
            "libraries": [
                {"name": "com.google.code.gson:gson:2.10.1", "downloads": {"artifact": {"path": "com/google/code/gson/gson/2.10.1/gson-2.10.1.jar", "sha1": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "size": 1, "url": "https://example.com/gson.jar"}}},
                {"name": "com.google.code.gson:gson:2.10.1", "downloads": {"artifact": {"path": "com/google/code/gson/gson/2.10.1/gson-2.10.1.jar", "sha1": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "size": 1, "url": "https://example.com/gson.jar"}}},
                {"name": "com.example:unique:1.0.0", "downloads": {"artifact": {"path": "com/example/unique/1.0.0/unique-1.0.0.jar", "sha1": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "size": 1, "url": "https://example.com/unique.jar"}}},
                {"name": "com.google.code.gson:gson:2.10.2", "downloads": {"artifact": {"path": "com/google/code/gson/gson/2.10.2/gson-2.10.2.jar", "sha1": "cccccccccccccccccccccccccccccccccccccccc", "size": 1, "url": "https://example.com/gson2.jar"}}}
            ]
        }"#;
        let version = parse_version_json(text).unwrap();
        let platform = Platform {
            os: Os::Linux,
            arch: Arch::X86_64,
        };
        let resolved = resolve_libraries(&version, platform);
        // The identical gson 2.10.1 entry collapses to one
        // classpath entry and one download; the unique library
        // and the *different version* (a different path) stay.
        // Choosing between versions is the merge layer's job,
        // not this one's.
        assert_eq!(resolved.classpath.len(), 3);
        assert_eq!(
            resolved
                .classpath
                .iter()
                .filter(|p| p.to_string_lossy().contains("gson-2.10.1.jar"))
                .count(),
            1,
            "gson 2.10.1 must appear once on the classpath"
        );
        assert_eq!(resolved.downloads.len(), 3);
        assert_eq!(
            resolved
                .downloads
                .iter()
                .filter(|d| d.relative_path.contains("gson-2.10.1.jar"))
                .count(),
            1,
            "gson 2.10.1 must be downloaded once"
        );
    }

    #[test]
    fn extract_natives_honours_exclusions_and_blocks_escape() {
        let dir = std::env::temp_dir().join("stratus-natives-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let jar_path = dir.join("natives.jar");
        // Build a small ZIP with a good entry, an excluded META-INF
        // entry and a zip-slip entry.
        {
            let file = std::fs::File::create(&jar_path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default();
            zip.start_file("liblwjgl.so", options).unwrap();
            use std::io::Write;
            zip.write_all(b"native-bytes").unwrap();
            zip.start_file("META-INF/MANIFEST.MF", options).unwrap();
            zip.write_all(b"Manifest-Version: 1.0").unwrap();
            zip.start_file("../escape.txt", options).unwrap();
            zip.write_all(b"escape").unwrap();
            zip.finish().unwrap();
        }
        let dest = dir.join("out");
        let err = extract_natives(&jar_path, &dest, &["META-INF/".to_string()]).unwrap_err();
        assert!(matches!(err, LibraryError::Archive(_)));
        assert!(!dest.join("escape.txt").exists());
        assert!(!dir.join("escape.txt").exists());
        // Without the slip entry the extraction succeeds and skips
        // META-INF.
        {
            let file = std::fs::File::create(&jar_path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default();
            zip.start_file("liblwjgl.so", options).unwrap();
            use std::io::Write;
            zip.write_all(b"native-bytes").unwrap();
            zip.start_file("META-INF/MANIFEST.MF", options).unwrap();
            zip.write_all(b"Manifest-Version: 1.0").unwrap();
            zip.finish().unwrap();
        }
        let extracted = extract_natives(&jar_path, &dest, &["META-INF/".to_string()]).unwrap();
        assert_eq!(extracted.len(), 1);
        assert_eq!(
            std::fs::read(dest.join("liblwjgl.so")).unwrap(),
            b"native-bytes"
        );
        assert!(!dest.join("META-INF").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extract_natives_skips_symlinks() {
        let dir = std::env::temp_dir().join("stratus-natives-test-symlink");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let jar_path = dir.join("natives.jar");
        {
            let file = std::fs::File::create(&jar_path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default();
            zip.start_file("libgood.so", options).unwrap();
            use std::io::Write;
            zip.write_all(b"good").unwrap();
            // Real symlink entry (the zip crate's
            // `unix_permissions` masks the file-type bits off,
            // so `add_symlink` is the way to build one).
            zip.add_symlink("liblink.so", "/etc/passwd", options)
                .unwrap();
            zip.finish().unwrap();
        }
        let dest = dir.join("out");
        let extracted = extract_natives(&jar_path, &dest, &[]).unwrap();
        assert_eq!(
            extracted,
            vec![dest.canonicalize().unwrap().join("libgood.so")]
        );
        assert!(!dest.join("liblink.so").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clear_natives_dir_empties_and_tolerates_missing() {
        let dir = std::env::temp_dir().join("stratus-natives-test-clear");
        let _ = std::fs::remove_dir_all(&dir);
        // Missing is fine.
        assert!(clear_natives_dir(&dir).is_ok());
        assert!(!dir.exists());
        // Files and subdirectories are removed; the directory
        // itself stays (empty).
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("stale.txt"), b"old").unwrap();
        std::fs::write(dir.join("sub").join("old.so"), b"old").unwrap();
        clear_natives_dir(&dir).unwrap();
        assert!(dir.is_dir());
        assert!(dir.read_dir().unwrap().next().is_none());
        // Idempotent on an already-empty directory.
        assert!(clear_natives_dir(&dir).is_ok());
        assert!(dir.is_dir());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clear_then_extract_removes_stale_natives() {
        // G5: extract, plant a stale file, extract again — the
        // stale file must be gone and the fresh natives there.
        let dir = std::env::temp_dir().join("stratus-natives-test-clear-extract");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let jar_path = dir.join("natives.jar");
        {
            let file = std::fs::File::create(&jar_path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default();
            zip.start_file("liblwjgl.so", options).unwrap();
            use std::io::Write;
            zip.write_all(b"native-bytes").unwrap();
            zip.finish().unwrap();
        }
        let dest = dir.join("out");
        extract_natives(&jar_path, &dest, &[]).unwrap();
        assert!(dest.join("liblwjgl.so").exists());
        // A file from an older natives JAR lingering in the
        // directory.
        std::fs::write(dest.join("stale-old.so"), b"old").unwrap();
        clear_natives_dir(&dest).unwrap();
        extract_natives(&jar_path, &dest, &[]).unwrap();
        assert!(!dest.join("stale-old.so").exists());
        assert_eq!(
            std::fs::read(dest.join("liblwjgl.so")).unwrap(),
            b"native-bytes"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(unix)]
    fn clear_natives_dir_does_not_follow_symlink() {
        let dir = std::env::temp_dir().join("stratus-natives-test-clear-link");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("target");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("keep.txt"), b"keep").unwrap();
        let link = dir.join("natives");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        clear_natives_dir(&link).unwrap();
        // The link is gone, replaced by a real empty directory;
        // the target's contents are untouched.
        assert!(link.is_dir());
        assert!(!link.symlink_metadata().unwrap().file_type().is_symlink());
        assert!(target.join("keep.txt").exists());
        assert!(link.read_dir().unwrap().next().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
