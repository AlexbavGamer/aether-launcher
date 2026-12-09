//! Choosing where the launcher's data lives (the data root).
//!
//! The canonical config lives INSIDE the data root it describes
//! (`<root>/config/config.json`), so the choice itself cannot be
//! stored there alone: the next startup would read the config
//! from the DEFAULT root and forget the choice. The choice is
//! therefore kept in a tiny pointer file at the DEFAULT root,
//! `<default>/config/data-root.json`, holding only the chosen
//! path. Startup resolves: env `STRATUS_DATA_DIR` > pointer >
//! default. Every save writes the canonical config at the
//! effective root AND syncs the pointer (see
//! `AppConfig::save_with_pointer`), so the two can never disagree
//! — except when the env override is active or the pointer target
//! is temporarily missing, in which case the pointer is left
//! untouched (the env session must not disturb it, and a missing
//! drive must not erase the choice).

use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use launcher_core::{LauncherError, Result};
use serde::{Deserialize, Serialize};

use crate::AppConfig;

/// Name of the pointer file, stored at `<default data root>/config/`.
pub const DATA_ROOT_POINTER_FILE: &str = "data-root.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DataRootPointer {
    data_root: PathBuf,
}

/// Path of the pointer file for a default data root.
pub fn data_root_pointer_path(default_root: &Path) -> PathBuf {
    default_root.join("config").join(DATA_ROOT_POINTER_FILE)
}

/// Read the pointer: the chosen data root, or `None` when there
/// is no pointer, it is unreadable, or it names a relative path
/// (a pointer must always be absolute).
pub fn read_data_root_pointer(default_root: &Path) -> Option<PathBuf> {
    let text = fs::read_to_string(data_root_pointer_path(default_root)).ok()?;
    let pointer: DataRootPointer = serde_json::from_str(&text).ok()?;
    if pointer.data_root.is_absolute() {
        Some(pointer.data_root)
    } else {
        None
    }
}

/// Write the pointer (atomic), or remove it when `target` is
/// `None` (the data root is back to the default).
pub fn write_data_root_pointer(default_root: &Path, target: Option<&Path>) -> Result<()> {
    let path = data_root_pointer_path(default_root);
    match target {
        Some(target) => {
            let pointer = DataRootPointer {
                data_root: target.to_path_buf(),
            };
            let text = serde_json::to_string_pretty(&pointer)
                .map_err(|e| LauncherError::Config(e.to_string()))?;
            launcher_core::atomic_write(&path, text.as_bytes())
        }
        None => match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(LauncherError::Io(err.to_string())),
        },
    }
}

/// Sync the pointer file with the effective root: point at it, or
/// remove the pointer when the effective root is the default.
pub fn sync_pointer(effective: &Path) -> Result<()> {
    sync_pointer_at(effective, &AppConfig::default_data_root())
}

/// Same as `sync_pointer`, but against an explicit default root
/// (used by tests and by `AppConfig::save_with_pointer`).
pub fn sync_pointer_at(effective: &Path, default_root: &Path) -> Result<()> {
    let target = if paths_equal(effective, default_root) {
        None
    } else {
        Some(effective)
    };
    write_data_root_pointer(default_root, target)
}

/// Where the effective data root came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataRootSource {
    /// `STRATUS_DATA_DIR` is set: it wins over everything.
    Env,
    /// The pointer at the default root named this root.
    Pointer,
    /// No env override and no pointer: the OS default.
    Default,
}

/// The outcome of resolving the effective data root.
#[derive(Debug, Clone)]
pub struct DataRootResolution {
    pub effective: PathBuf,
    pub source: DataRootSource,
    /// Set when the pointer named a root that does not exist: the
    /// launcher falls back to the default root for this session
    /// and the pointer is left untouched, so plugging the drive
    /// back in restores the choice on the next start.
    pub warning: Option<String>,
}

/// Resolve the effective data root: env override > pointer >
/// default. A pointer to a root that does not exist (drive
/// unplugged, folder deleted) falls back to the default root with
/// a warning instead of failing to start.
pub fn resolve_data_root(env_override: Option<PathBuf>) -> DataRootResolution {
    resolve_data_root_at(env_override, &AppConfig::default_data_root())
}

/// Same as `resolve_data_root`, but against an explicit default
/// root (used by tests, which cannot stub the process-global
/// default).
pub fn resolve_data_root_at(
    env_override: Option<PathBuf>,
    default_root: &Path,
) -> DataRootResolution {
    let default = default_root.to_path_buf();
    if let Some(env) = env_override {
        return DataRootResolution {
            effective: env,
            source: DataRootSource::Env,
            warning: None,
        };
    }
    if let Some(target) = read_data_root_pointer(&default) {
        if target.is_dir() {
            return DataRootResolution {
                effective: target,
                source: DataRootSource::Pointer,
                warning: None,
            };
        }
        return DataRootResolution {
            effective: default,
            source: DataRootSource::Default,
            warning: Some(format!(
                "a pasta de dados escolhida ({}) não foi encontrada; usando a pasta padrão",
                target.display()
            )),
        };
    }
    DataRootResolution {
        effective: default,
        source: DataRootSource::Default,
        warning: None,
    }
}

// ----------------------------------------------------------------
// Path comparison helpers. Containment checks must work for paths
// that do not exist yet, so they normalize lexically (`.`/`..`
// resolved without touching the filesystem) and compare
// case-insensitively on Windows.
// ----------------------------------------------------------------

/// Lexically normalize a path: drop `.`, resolve `..` against the
/// components seen so far. Only meaningful for absolute paths
/// (a leading `..` past the root is dropped, matching what the
/// filesystem would do).
fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn normalize_for_compare(path: &Path) -> PathBuf {
    // Canonicalize the longest existing prefix so a path that does
    // not exist yet compares in the same form as an existing one
    // (Windows may spell the same directory with 8.3 short names).
    let lexical = lexical_normalize(path);
    let mut ancestor = lexical.as_path();
    let mut missing = Vec::new();
    while !ancestor.exists() {
        match ancestor.file_name() {
            Some(name) => {
                missing.push(name.to_os_string());
                ancestor = ancestor.parent().unwrap_or_else(|| Path::new(""));
            }
            None => break,
        }
    }
    let out = if ancestor.as_os_str().is_empty() {
        lexical
    } else {
        let mut resolved = ancestor
            .canonicalize()
            .unwrap_or_else(|_| ancestor.to_path_buf());
        for name in missing.into_iter().rev() {
            resolved.push(name);
        }
        resolved
    };
    // canonicalize() adds a \\?\ prefix on Windows; lexical paths have none.
    #[cfg(windows)]
    {
        let text = out.to_string_lossy();
        if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = text.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    out
}

fn components_equal(a: &Path, b: &Path) -> bool {
    let (ca, cb): (Vec<_>, Vec<_>) = (a.components().collect(), b.components().collect());
    ca.len() == cb.len()
        && ca.iter().zip(cb.iter()).all(|(x, y)| {
            if cfg!(windows) {
                x.as_os_str().eq_ignore_ascii_case(y.as_os_str())
            } else {
                x.as_os_str() == y.as_os_str()
            }
        })
}

/// Whether two paths name the same location (symlinks resolved
/// when possible, case-insensitive on Windows).
pub fn paths_equal(a: &Path, b: &Path) -> bool {
    components_equal(&normalize_for_compare(a), &normalize_for_compare(b))
}

/// Whether `path` is strictly inside `ancestor` (not equal to it).
pub fn path_is_inside(path: &Path, ancestor: &Path) -> bool {
    if paths_equal(path, ancestor) {
        return false;
    }
    let (np, na) = (normalize_for_compare(path), normalize_for_compare(ancestor));
    let (cp, ca): (Vec<_>, Vec<_>) = (np.components().collect(), na.components().collect());
    cp.len() > ca.len()
        && ca.iter().zip(cp.iter()).all(|(x, y)| {
            if cfg!(windows) {
                x.as_os_str().eq_ignore_ascii_case(y.as_os_str())
            } else {
                x.as_os_str() == y.as_os_str()
            }
        })
}

/// Whether the path is itself a drive root (`C:\` on Windows, `/`
/// on Unix).
fn is_drive_root(path: &Path) -> bool {
    let normalized = lexical_normalize(path);
    let mut components = normalized.components();
    match components.next() {
        Some(Component::Prefix(_)) => {
            matches!(components.next(), Some(Component::RootDir)) && components.next().is_none()
        }
        Some(Component::RootDir) => components.next().is_none(),
        _ => false,
    }
}

fn system_roots() -> (Vec<PathBuf>, Vec<PathBuf>) {
    // (refuse equal-or-inside, refuse only when equal)
    let mut inside = Vec::new();
    let mut exact = Vec::new();
    if cfg!(windows) {
        for var in ["WINDIR", "ProgramFiles", "ProgramFiles(x86)"] {
            if let Ok(dir) = std::env::var(var) {
                inside.push(PathBuf::from(dir));
            }
        }
        if let Ok(home) = std::env::var("USERPROFILE") {
            exact.push(PathBuf::from(home));
        }
    } else {
        for dir in [
            "/usr", "/etc", "/bin", "/sbin", "/boot", "/proc", "/sys", "/dev", "/var",
        ] {
            inside.push(PathBuf::from(dir));
        }
        if let Ok(home) = std::env::var("HOME") {
            exact.push(PathBuf::from(home));
        }
    }
    (inside, exact)
}

fn is_system_location_for(
    path: &Path,
    inside_roots: &[PathBuf],
    exact_roots: &[PathBuf],
) -> Option<String> {
    if is_drive_root(path) {
        return Some("escolha uma pasta dentro do drive, não o drive em si".to_string());
    }
    for root in inside_roots {
        if paths_equal(path, root) || path_is_inside(path, root) {
            return Some(format!(
                "não é possível usar uma pasta do sistema ({})",
                root.display()
            ));
        }
    }
    for root in exact_roots {
        if paths_equal(path, root) {
            return Some(
                "escolha uma pasta dentro da sua pasta de usuário, não ela em si".to_string(),
            );
        }
    }
    None
}

/// Why the path cannot be a data root, or `None` when it is not a
/// system location.
pub fn is_system_location(path: &Path) -> Option<String> {
    let (inside, exact) = system_roots();
    is_system_location_for(path, &inside, &exact)
}

/// Whether the directory looks like an Stratus data root: it has a
/// config file, a database, or a non-empty instances directory.
pub fn looks_like_data_root(path: &Path) -> bool {
    if !path.is_dir() {
        return false;
    }
    if path.join("config").join("config.json").is_file() {
        return true;
    }
    if path.join("database").join("stratus.db").is_file() {
        return true;
    }
    match fs::read_dir(path.join("instances")) {
        Ok(mut entries) => entries.next().is_some(),
        Err(_) => false,
    }
}

/// Whether the data root's own config file (when present) parses
/// as a config. A present-but-corrupt config refuses adoption:
/// the destination's settings would be lost on the next start.
pub fn data_root_config_is_valid(path: &Path) -> bool {
    let config_path = path.join("config").join("config.json");
    match AppConfig::load_from(&config_path) {
        Ok(_) => true,
        Err(_) => !config_path.is_file(),
    }
}

fn is_dir_empty(path: &Path) -> bool {
    match fs::read_dir(path) {
        Ok(mut entries) => entries.next().is_none(),
        Err(_) => false,
    }
}

/// Whether the path (when it exists) can be written to: a probe
/// file in an existing directory, or the nearest existing
/// ancestor for a path that does not exist yet.
fn is_writable_dir(path: &Path) -> bool {
    if path.is_dir() {
        let probe = path.join(".stratus-write-test");
        match fs::write(&probe, b"ok") {
            Ok(()) => {
                let _ = fs::remove_file(&probe);
                true
            }
            Err(_) => false,
        }
    } else {
        let mut ancestor = path.parent();
        while let Some(dir) = ancestor {
            if dir.exists() {
                return is_writable_dir(dir);
            }
            ancestor = dir.parent();
        }
        false
    }
}

/// Collect the regular files under `root` (relative paths) and
/// their total size. Symlinks are skipped, never followed.
fn collect_files(root: &Path, files: &mut HashSet<PathBuf>, bytes: &mut u64) -> Result<()> {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = fs::read_dir(&dir).map_err(|e| LauncherError::Io(e.to_string()))?;
        for entry in entries {
            let entry = entry.map_err(|e| LauncherError::Io(e.to_string()))?;
            let file_type = entry
                .file_type()
                .map_err(|e| LauncherError::Io(e.to_string()))?;
            let path = entry.path();
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                stack.push(path);
            } else {
                let len = entry
                    .metadata()
                    .map_err(|e| LauncherError::Io(e.to_string()))?
                    .len();
                *bytes += len;
                files.insert(path.strip_prefix(root).unwrap_or(&path).to_path_buf());
            }
        }
    }
    Ok(())
}

fn count_tree(path: &Path) -> (u64, u64) {
    let mut files = HashSet::new();
    let mut bytes = 0u64;
    match collect_files(path, &mut files, &mut bytes) {
        Ok(()) => (files.len() as u64, bytes),
        Err(_) => (0, 0),
    }
}

fn count_instances(path: &Path) -> usize {
    match fs::read_dir(path.join("instances")) {
        Ok(entries) => entries
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
            .count(),
        Err(_) => 0,
    }
}

// ----------------------------------------------------------------
// Candidate inspection
// ----------------------------------------------------------------

/// What a candidate destination is good for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataRootTargetKind {
    /// Empty or missing: the data can be moved here, or the
    /// launcher can start fresh here.
    Empty,
    /// Already holds Stratus data: adopt it instead of copying
    /// over it.
    Adopt,
    /// Non-empty and not an Stratus root: refuse.
    Refused,
}

/// The outcome of validating a candidate data root. No changes
/// are made by the inspection itself.
#[derive(Debug, Clone)]
pub struct DataRootInspection {
    pub kind: DataRootTargetKind,
    /// Why the destination was refused (`Refused`), or a note
    /// for adopt.
    pub reason: Option<String>,
    /// Instances found at the destination (adopt only).
    pub instance_count: usize,
    /// Files / bytes at the destination (adopt only).
    pub files: u64,
    pub bytes: u64,
    /// Set when the current instances root is set separately:
    /// those instances live outside the data root and are not
    /// moved with it.
    pub instances_root_separate: Option<PathBuf>,
}

/// Validate a candidate data root against the current one.
/// Hard problems (relative path, nesting, system folder, file
/// instead of folder, not writable, corrupt config on adopt)
/// are errors; a non-empty folder that is not an Stratus root is
/// `Refused` (the UI shows the reason and lets the user pick
/// another folder).
pub fn inspect_data_root_candidate(
    current: &Path,
    candidate: &Path,
    instances_root: Option<&Path>,
) -> Result<DataRootInspection> {
    if !candidate.is_absolute() {
        return Err(LauncherError::validation(
            "escolha uma pasta com caminho absoluto",
        ));
    }
    if paths_equal(candidate, current) {
        return Err(LauncherError::validation(
            "essa já é a pasta de dados atual",
        ));
    }
    if path_is_inside(candidate, current) {
        return Err(LauncherError::validation(
            "a pasta nova não pode ficar dentro da pasta atual",
        ));
    }
    if path_is_inside(current, candidate) {
        return Err(LauncherError::validation(
            "a pasta nova não pode conter a pasta atual",
        ));
    }
    if let Some(reason) = is_system_location(candidate) {
        return Err(LauncherError::validation(reason));
    }
    if candidate.is_file() {
        return Err(LauncherError::validation(
            "o caminho escolhido é um arquivo, não uma pasta",
        ));
    }
    if !is_writable_dir(candidate) {
        return Err(LauncherError::validation(
            "não foi possível escrever nessa pasta — verifique as permissões",
        ));
    }
    let instances_root_separate = instances_root
        .filter(|root| !paths_equal(root, &current.join("instances")))
        .map(|p| p.to_path_buf());
    if !candidate.exists() || is_dir_empty(candidate) {
        return Ok(DataRootInspection {
            kind: DataRootTargetKind::Empty,
            reason: None,
            instance_count: 0,
            files: 0,
            bytes: 0,
            instances_root_separate,
        });
    }
    if looks_like_data_root(candidate) {
        if candidate.join("config").join("config.json").is_file()
            && !data_root_config_is_valid(candidate)
        {
            return Err(LauncherError::validation(
                "essa pasta tem um arquivo de configuração do Stratus que não foi possível ler; escolha outra pasta",
            ));
        }
        let (files, bytes) = count_tree(candidate);
        return Ok(DataRootInspection {
            kind: DataRootTargetKind::Adopt,
            reason: Some(
                "essa pasta já tem dados do Stratus; o launcher passará a usá-los".to_string(),
            ),
            instance_count: count_instances(candidate),
            files,
            bytes,
            instances_root_separate,
        });
    }
    Ok(DataRootInspection {
        kind: DataRootTargetKind::Refused,
        reason: Some(
            "essa pasta não está vazia e não parece ser uma pasta do Stratus; escolha uma pasta vazia ou uma que já tenha dados do Stratus"
                .to_string(),
        ),
        instance_count: 0,
        files: 0,
        bytes: 0,
        instances_root_separate,
    })
}

// ----------------------------------------------------------------
// Migration: copy the tree, then verify it.
// ----------------------------------------------------------------

/// What a data-root copy moved.
#[derive(Debug, Clone, Default)]
pub struct CopyReport {
    pub files: u64,
    pub bytes: u64,
    pub skipped_symlinks: u64,
}

fn copy_dir_recursive(src: &Path, dst: &Path, report: &mut CopyReport) -> Result<()> {
    fs::create_dir_all(dst).map_err(|e| LauncherError::Io(e.to_string()))?;
    let mut entries: Vec<_> = fs::read_dir(src)
        .map_err(|e| LauncherError::Io(e.to_string()))?
        .collect::<std::io::Result<_>>()
        .map_err(|e| LauncherError::Io(e.to_string()))?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let file_type = entry
            .file_type()
            .map_err(|e| LauncherError::Io(e.to_string()))?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if file_type.is_symlink() {
            // Never follow a link out of the tree: skip it and say
            // so in the report instead of silently dropping data.
            report.skipped_symlinks += 1;
            continue;
        }
        if file_type.is_dir() {
            copy_dir_recursive(&from, &to, report)?;
        } else {
            let copied = fs::copy(&from, &to).map_err(|e| {
                LauncherError::Io(format!("não foi possível copiar {}: {e}", from.display()))
            })?;
            report.files += 1;
            report.bytes += copied;
        }
    }
    Ok(())
}

/// Copy the whole data root tree. The source is never touched:
/// on any failure the original stays intact and the partial
/// destination is left in place (the error names it).
pub fn copy_data_root_tree(src: &Path, dst: &Path) -> Result<CopyReport> {
    let mut report = CopyReport::default();
    copy_dir_recursive(src, dst, &mut report)?;
    Ok(report)
}

/// Verify a copy: the destination must hold exactly the source's
/// regular files (same relative paths, same total size) and the
/// copied config must parse. Any mismatch is an error and the
/// switch must not happen.
pub fn verify_data_root_copy(src: &Path, dst: &Path, report: &CopyReport) -> Result<()> {
    let mut src_files = HashSet::new();
    let mut src_bytes = 0u64;
    collect_files(src, &mut src_files, &mut src_bytes)?;
    let mut dst_files = HashSet::new();
    let mut dst_bytes = 0u64;
    collect_files(dst, &mut dst_files, &mut dst_bytes)?;
    if src_files != dst_files {
        return Err(LauncherError::validation(format!(
            "a cópia ficou incompleta: {} arquivos na origem, {} no destino",
            src_files.len(),
            dst_files.len()
        )));
    }
    if src_bytes != dst_bytes || src_files.len() as u64 != report.files || src_bytes != report.bytes
    {
        return Err(LauncherError::validation(
            "a cópia ficou incompleta: o tamanho total não confere",
        ));
    }
    let src_config = src.join("config").join("config.json");
    if src_config.is_file()
        && AppConfig::load_from(&dst.join("config").join("config.json")).is_err()
    {
        return Err(LauncherError::validation(
            "a cópia ficou incompleta: o arquivo de configuração copiado não foi possível ler",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn test_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("stratus-data-root-test-{name}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_file(path: &Path, contents: &[u8]) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let mut file = fs::File::create(path).unwrap();
        file.write_all(contents).unwrap();
    }

    fn make_fake_root(dir: &Path) {
        write_file(
            &dir.join("config").join("config.json"),
            serde_json::to_string_pretty(&AppConfig::default())
                .unwrap()
                .as_bytes(),
        );
        write_file(
            &dir.join("instances").join("inst-1").join("instance.json"),
            b"{}",
        );
        write_file(&dir.join("libraries").join("foo.jar"), b"fake-jar-bytes");
        write_file(
            &dir.join("meta").join("versions").join("1.21.1.json"),
            b"{}",
        );
    }

    #[test]
    fn pointer_round_trip_and_removal() {
        let base = test_dir("pointer");
        let default = base.join("default");
        let custom = base.join("custom");
        fs::create_dir_all(&custom).unwrap();
        assert_eq!(read_data_root_pointer(&default), None);
        write_data_root_pointer(&default, Some(&custom)).unwrap();
        assert_eq!(read_data_root_pointer(&default), Some(custom.clone()));
        write_data_root_pointer(&default, None).unwrap();
        assert_eq!(read_data_root_pointer(&default), None);
        // Removing twice is fine.
        write_data_root_pointer(&default, None).unwrap();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn pointer_rejects_relative_and_garbage() {
        let base = test_dir("pointer-bad");
        let default = base.join("default");
        fs::create_dir_all(default.join("config")).unwrap();
        write_file(
            &default.join("config").join(DATA_ROOT_POINTER_FILE),
            b"not json at all",
        );
        assert_eq!(read_data_root_pointer(&default), None);
        write_file(
            &default.join("config").join(DATA_ROOT_POINTER_FILE),
            br#"{"data_root": "relative/path"}"#,
        );
        assert_eq!(read_data_root_pointer(&default), None);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn resolve_without_pointer_uses_default() {
        let base = test_dir("resolve-default");
        let default = base.join("default");
        let resolution = resolve_data_root_at(None, &default);
        assert_eq!(resolution.source, DataRootSource::Default);
        assert_eq!(resolution.effective, default);
        assert!(resolution.warning.is_none());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn resolve_pointer_to_custom_root() {
        let base = test_dir("resolve-pointer");
        let default = base.join("default");
        let custom = base.join("custom");
        fs::create_dir_all(&custom).unwrap();
        write_data_root_pointer(&default, Some(&custom)).unwrap();
        let resolution = resolve_data_root_at(None, &default);
        assert_eq!(resolution.source, DataRootSource::Pointer);
        assert_eq!(resolution.effective, custom);
        assert!(resolution.warning.is_none());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn resolve_env_wins_over_pointer() {
        let base = test_dir("resolve-env");
        let default = base.join("default");
        let custom = base.join("custom");
        let env_root = base.join("env-root");
        fs::create_dir_all(&custom).unwrap();
        write_data_root_pointer(&default, Some(&custom)).unwrap();
        let resolution = resolve_data_root_at(Some(env_root.clone()), &default);
        assert_eq!(resolution.source, DataRootSource::Env);
        assert_eq!(resolution.effective, env_root);
        assert!(resolution.warning.is_none());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn resolve_pointer_to_missing_dir_falls_back_with_warning() {
        // A pointer naming a missing directory resolves to the
        // default root with a warning, and the pointer file is
        // left untouched (a temporarily unplugged drive must not
        // erase the choice).
        let base = test_dir("resolve-missing");
        let default = base.join("default");
        let missing = base.join("gone");
        write_data_root_pointer(&default, Some(&missing)).unwrap();
        let resolution = resolve_data_root_at(None, &default);
        assert_eq!(resolution.source, DataRootSource::Default);
        assert_eq!(resolution.effective, default);
        assert!(resolution.warning.is_some());
        assert!(resolution.warning.unwrap().contains("não foi encontrada"));
        // The pointer is still there for the next start.
        assert_eq!(read_data_root_pointer(&default), Some(missing));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn pointer_persists_across_save_and_resolve() {
        // The core guarantee: a config saved with a custom root
        // still resolves to that root afterwards (the choice
        // survives a restart).
        let base = test_dir("persist");
        let default = base.join("default");
        let custom = base.join("custom");
        fs::create_dir_all(&custom).unwrap();
        let config = AppConfig {
            data_root: Some(custom.clone()),
            ..Default::default()
        };
        config.save_to(&AppConfig::default_path(&custom)).unwrap();
        write_data_root_pointer(&default, Some(&custom)).unwrap();
        let resolution = resolve_data_root_at(None, &default);
        assert_eq!(resolution.effective, custom);
        let loaded = AppConfig::load_from(&AppConfig::default_path(&custom)).unwrap();
        assert_eq!(loaded.data_root, Some(custom.clone()));
        // And clearing the root removes the pointer again.
        write_data_root_pointer(&default, None).unwrap();
        assert_eq!(read_data_root_pointer(&default), None);
        assert_eq!(resolve_data_root_at(None, &default).effective, default);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn paths_equal_and_inside() {
        let base = test_dir("paths");
        let a = base.join("a").join("b");
        let b = base.join("a").join(".").join("b");
        let c = base.join("a").join("b").join("..").join("b");
        assert!(paths_equal(&a, &b));
        assert!(paths_equal(&a, &c));
        assert!(!paths_equal(&a, &base.join("a")));
        assert!(path_is_inside(&a, &base.join("a")));
        assert!(!path_is_inside(&base.join("a"), &a));
        assert!(!path_is_inside(&a, &a));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn inspect_rejects_bad_candidates() {
        let base = test_dir("inspect-bad");
        let current = base.join("current");
        fs::create_dir_all(&current).unwrap();
        // Relative.
        assert!(inspect_data_root_candidate(&current, Path::new("relative"), None).is_err());
        // Same as current.
        assert!(inspect_data_root_candidate(&current, &current, None).is_err());
        // Inside current.
        assert!(inspect_data_root_candidate(&current, &current.join("sub"), None).is_err());
        // Containing current.
        assert!(inspect_data_root_candidate(&current, &base, None).is_err());
        // A file, not a folder.
        let file = base.join("a-file");
        write_file(&file, b"x");
        assert!(inspect_data_root_candidate(&current, &file, None).is_err());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn inspect_empty_and_refused_and_adopt() {
        let base = test_dir("inspect-kinds");
        let current = base.join("current");
        fs::create_dir_all(&current).unwrap();
        // Missing -> Empty.
        let missing = base.join("missing");
        let inspection = inspect_data_root_candidate(&current, &missing, None).unwrap();
        assert_eq!(inspection.kind, DataRootTargetKind::Empty);
        // Empty dir -> Empty.
        let empty = base.join("empty");
        fs::create_dir_all(&empty).unwrap();
        let inspection = inspect_data_root_candidate(&current, &empty, None).unwrap();
        assert_eq!(inspection.kind, DataRootTargetKind::Empty);
        // Unrelated files -> Refused.
        let other = base.join("other");
        write_file(&other.join("random.txt"), b"hello");
        let inspection = inspect_data_root_candidate(&current, &other, None).unwrap();
        assert_eq!(inspection.kind, DataRootTargetKind::Refused);
        assert!(inspection.reason.is_some());
        // Stratus data -> Adopt.
        let adopted = base.join("adopted");
        make_fake_root(&adopted);
        let inspection = inspect_data_root_candidate(&current, &adopted, None).unwrap();
        assert_eq!(inspection.kind, DataRootTargetKind::Adopt);
        assert_eq!(inspection.instance_count, 1);
        assert!(inspection.files > 0);
        // Corrupt config on an adopt candidate -> error.
        let broken = base.join("broken");
        make_fake_root(&broken);
        write_file(&broken.join("config").join("config.json"), b"{ not json");
        assert!(inspect_data_root_candidate(&current, &broken, None).is_err());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn inspect_notes_separate_instances_root() {
        let base = test_dir("inspect-instances");
        let current = base.join("current");
        fs::create_dir_all(&current).unwrap();
        let separate = base.join("elsewhere");
        let inspection =
            inspect_data_root_candidate(&current, &base.join("new"), Some(&separate)).unwrap();
        assert_eq!(inspection.instances_root_separate, Some(separate));
        // The default location (under the current root) is not
        // "separate".
        let inspection = inspect_data_root_candidate(
            &current,
            &base.join("new"),
            Some(&current.join("instances")),
        )
        .unwrap();
        assert_eq!(inspection.instances_root_separate, None);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    #[cfg(unix)]
    fn inspect_rejects_system_locations() {
        let base = test_dir("inspect-system");
        let current = base.join("current");
        fs::create_dir_all(&current).unwrap();
        assert!(inspect_data_root_candidate(&current, Path::new("/usr"), None).is_err());
        assert!(inspect_data_root_candidate(&current, Path::new("/etc"), None).is_err());
        assert!(inspect_data_root_candidate(&current, Path::new("/"), None).is_err());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn copy_and_verify_round_trip_keeps_original() {
        let base = test_dir("copy");
        let src = base.join("src");
        make_fake_root(&src);
        let dst = base.join("dst");
        let report = copy_data_root_tree(&src, &dst).unwrap();
        assert_eq!(report.files, 4);
        assert!(report.bytes > 0);
        assert_eq!(report.skipped_symlinks, 0);
        verify_data_root_copy(&src, &dst, &report).unwrap();
        // The source is untouched.
        assert!(src.join("config").join("config.json").is_file());
        assert!(src.join("libraries").join("foo.jar").is_file());
        // Corrupting the copy breaks verification.
        write_file(&dst.join("libraries").join("foo.jar"), b"different-bytes!!");
        assert!(verify_data_root_copy(&src, &dst, &report).is_err());
        // A missing file breaks it too.
        fs::remove_file(dst.join("meta").join("versions").join("1.21.1.json")).unwrap();
        assert!(verify_data_root_copy(&src, &dst, &report).is_err());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    #[cfg(unix)]
    fn copy_skips_symlinks_without_following_them() {
        use std::os::unix::fs::symlink;
        let base = test_dir("copy-symlink");
        let src = base.join("src");
        make_fake_root(&src);
        let outside = base.join("outside.txt");
        write_file(&outside, b"secret");
        symlink(&outside, src.join("link.txt")).unwrap();
        let dst = base.join("dst");
        let report = copy_data_root_tree(&src, &dst).unwrap();
        assert_eq!(report.skipped_symlinks, 1);
        assert!(!dst.join("link.txt").exists());
        verify_data_root_copy(&src, &dst, &report).unwrap();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn looks_like_data_root_markers() {
        let base = test_dir("looks-like");
        let empty = base.join("empty");
        fs::create_dir_all(&empty).unwrap();
        assert!(!looks_like_data_root(&empty));
        let with_db = base.join("with-db");
        write_file(&with_db.join("database").join("stratus.db"), b"db");
        assert!(looks_like_data_root(&with_db));
        let with_instances = base.join("with-instances");
        write_file(
            &with_instances
                .join("instances")
                .join("x")
                .join("instance.json"),
            b"{}",
        );
        assert!(looks_like_data_root(&with_instances));
        let _ = fs::remove_dir_all(&base);
    }
}
