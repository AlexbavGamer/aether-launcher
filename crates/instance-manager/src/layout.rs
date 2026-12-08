//! Shared storage layout (Prism-style) and migration from the
//! old per-instance layout.
//!
//! ## The layout
//!
//! Shared files live once under the data root, no matter how many
//! instances use them (Prism Launcher keeps the same split: the
//! launcher root holds `libraries/`, `meta/`, `assets/` and
//! `java/`; an instance holds only its game directory plus its
//! record):
//!
//! ```text
//! <data-root>/
//!   libraries/            all libraries, natives jars and the
//!                         Forge/NeoForge client-jar Maven copies
//!   meta/
//!     versions/<id>/     version JSONs (Vanilla + loader profiles)
//!       <id>.json
//!       <id>.jar          Vanilla client jar
//!       <id>-natives/     extracted natives, per Minecraft version
//!   assets/               asset index + objects
//!   java/                 downloaded Java runtimes (unchanged)
//!   instances/<slug>/
//!     instance.json
//!     modpack.json        (modpack instances only)
//!     minecraft/          the game directory: mods, saves, config,
//!                         resourcepacks, shaderpacks, options.txt…
//! ```
//!
//! Before this layout, every instance duplicated `versions/`,
//! `libraries/` and `assets/` inside its own `.minecraft/`
//! directory. The installers now stage and promote into the
//! shared roots, and launches read from there.
//!
//! ## Migration
//!
//! `migrate_instance_files` moves one legacy instance
//! (`<instance>/.minecraft/`) to the new layout. It runs from the
//! startup reconciliation, before any install or launch can run,
//! and is idempotent: a migrated instance has no `.minecraft`
//! left, so later startups are a no-op for it.
//!
//! Safety rules:
//!
//! - Worlds, mods, config, saves and everything else in the
//!   game directory is *moved*, never deleted: shared files go
//!   to the shared roots, the rest of `.minecraft/` becomes
//!   `minecraft/` (a rename when nothing else uses that name).
//! - Shared files are deduplicated by content hash: when the
//!   shared copy already exists with identical bytes, the
//!   instance's copy is dropped; when the bytes differ, the
//!   copy matching the SHA-1 published in the version JSON (or,
//!   for asset objects, the hash in the path itself — they are
//!   content-addressed) wins; a copy that matches neither is
//!   parked under `<data-root>/migration-conflicts/<id>/…`
//!   instead of being deleted or overwriting the shared file.
//! - A conflict never aborts the whole migration: the instance
//!   is reported as partial, with the parked paths, so the user
//!   can sort it out and reinstall the affected game/loader if
//!   needed.

use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use launcher_config::AppConfig;
use launcher_core::Instance;
use sha1::{Digest, Sha1};

/// The shared roots, derived from the effective data root.
#[derive(Debug, Clone)]
pub struct SharedLayout {
    root: PathBuf,
}

impl SharedLayout {
    pub fn from_config(config: &AppConfig) -> Self {
        Self {
            root: config.effective_data_root(),
        }
    }

    pub fn from_data_root(root: PathBuf) -> Self {
        Self { root }
    }

    /// The data root itself (`%APPDATA%\stratus-launcher`).
    pub fn data_root(&self) -> &Path {
        &self.root
    }

    /// `<data-root>/libraries` — every library jar.
    pub fn libraries_root(&self) -> PathBuf {
        self.root.join("libraries")
    }

    /// `<data-root>/meta` — version metadata.
    pub fn meta_root(&self) -> PathBuf {
        self.root.join("meta")
    }

    /// `<data-root>/meta/versions/<id>` — one version's JSON,
    /// client jar and natives directory.
    pub fn version_dir(&self, version_id: &str) -> PathBuf {
        self.meta_root().join("versions").join(version_id)
    }

    /// `<data-root>/meta/versions/<id>/<id>.json`.
    pub fn version_json(&self, version_id: &str) -> PathBuf {
        self.version_dir(version_id)
            .join(format!("{version_id}.json"))
    }

    /// `<data-root>/meta/versions/<mc>/<mc>-natives` — extracted
    /// natives for a Minecraft version (shared: the same
    /// version's natives are identical for every instance).
    pub fn natives_dir(&self, mc_version: &str) -> PathBuf {
        self.version_dir(mc_version)
            .join(format!("{mc_version}-natives"))
    }

    /// `<data-root>/assets` — asset index + objects.
    pub fn assets_root(&self) -> PathBuf {
        self.root.join("assets")
    }

    /// The instance's game directory: `<instance>/minecraft`.
    pub fn game_dir(instance: &Instance) -> PathBuf {
        PathBuf::from(&instance.game_directory).join("minecraft")
    }

    /// The legacy game directory: `<instance>/.minecraft`.
    pub fn legacy_game_dir(instance: &Instance) -> PathBuf {
        PathBuf::from(&instance.game_directory).join(".minecraft")
    }

    /// The game directory of an instance directory (no record
    /// needed — used by the migration, which only has paths).
    pub fn game_dir_for(instance_dir: &Path) -> PathBuf {
        instance_dir.join("minecraft")
    }

    /// The legacy game directory of an instance directory.
    pub fn legacy_game_dir_for(instance_dir: &Path) -> PathBuf {
        instance_dir.join(".minecraft")
    }
}

/// What a migration run did. `Partial` means the instance was
/// left usable (its game directory is in place) but something
/// could not be migrated cleanly — see the notes; the user may
/// need to reinstall the game or loader for that instance.
#[derive(Debug)]
pub enum LayoutMigration {
    /// No `.minecraft/` directory: already migrated, or never
    /// installed anything into one.
    NotLegacy,
    Migrated(MigrationReport),
    Partial(MigrationReport),
    /// The legacy directory could not be migrated at all
    /// (unreadable, or `.minecraft` is a file, not a
    /// directory). Nothing was moved.
    Skipped(String),
}

/// Counts and notes from one migration run.
#[derive(Debug, Default)]
pub struct MigrationReport {
    /// Files moved into the shared roots or the game directory.
    pub moved_files: usize,
    /// Files whose identical bytes already existed at the shared
    /// destination (the duplicate copy was dropped).
    pub deduped_files: usize,
    /// Same path, different bytes, no published hash to decide
    /// with — the shared copy was kept and the instance's copy
    /// parked under `migration-conflicts/`.
    pub conflicts: Vec<String>,
    /// Human-readable notes (parked paths, leftovers).
    pub notes: Vec<String>,
}

/// SHA-1 of a file, streamed (64 KiB chunks) so a 20 MB client
/// jar never sits whole in memory. `None` when the file cannot
/// be read.
fn sha1_file_sync(path: &Path) -> Option<String> {
    let mut file = fs::File::open(path).ok()?;
    let mut hasher = Sha1::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    // No `{:x}` on the digest output: `sha1` 0.11's output
    // type has no `LowerHex` impl (the dependency upgrade
    // broke the two `format!("{:x}", ...)` calls in this
    // file); the manual hex encoding is the pattern the rest
    // of the workspace already uses.
    Some(
        hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
    )
}

/// Move a file, falling back to copy+delete when a rename fails
/// (e.g. across filesystems — same disk in practice).
fn move_file(source: &Path, dest: &Path) -> std::io::Result<()> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    match fs::rename(source, dest) {
        Ok(()) => Ok(()),
        Err(_) => {
            fs::copy(source, dest)?;
            fs::remove_file(source)?;
            Ok(())
        }
    }
}

/// Collect every regular file under `dir`, recursively, as
/// paths relative to `dir`.
fn collect_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                stack.push(path);
            } else if file_type.is_file() {
                if let Ok(rel) = path.strip_prefix(dir) {
                    out.push(rel.to_path_buf());
                }
            }
            // Symlinks are not followed and not moved: a legacy
            // tree has none, and silently moving a link target
            // would be a surprise.
        }
    }
    out.sort();
    out
}

/// Remove empty directories under `dir`, deepest first (best
/// effort — a non-empty directory is simply left alone).
fn remove_empty_dirs(dir: &Path) {
    let mut stack = vec![dir.to_path_buf()];
    let mut dirs = Vec::new();
    while let Some(current) = stack.pop() {
        let Ok(entries) = fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                stack.push(entry.path());
            }
        }
        dirs.push(current);
    }
    dirs.sort_by_key(|a| std::cmp::Reverse(a.components().count()));
    for dir in dirs {
        let _ = fs::remove_dir(&dir);
    }
}

/// Expected SHA-1s for the shared files of one legacy instance,
/// keyed by shared-relative path (`libraries/…`,
/// `meta/versions/<id>/<id>.jar`, `assets/indexes/<id>.json`).
/// Built by parsing every version JSON in the legacy
/// `versions/` directory (Vanilla JSONs carry the client and
/// library hashes; loader profiles carry their libraries and
/// installer files). A JSON that cannot be parsed simply
/// contributes nothing — its files fall back to first-wins.
fn expected_hashes(legacy_versions: &Path) -> HashMap<String, String> {
    let mut map: HashMap<String, String> = HashMap::new();
    let Ok(entries) = fs::read_dir(legacy_versions) else {
        return map;
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let Some(id) = dir.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Ok(text) = fs::read_to_string(dir.join(format!("{id}.json"))) else {
            continue;
        };
        // Vanilla version JSON first; a loader profile second.
        // Both shapes carry `libraries[].downloads.artifact`
        // entries with `path` + `sha1`.
        if let Ok(version) = metadata_parser::parse_version_json(&text) {
            if let Some(client) = version.downloads.as_ref().and_then(|d| d.client.as_ref()) {
                if !client.sha1.is_empty() {
                    map.insert(format!("meta/versions/{id}/{id}.jar"), client.sha1.clone());
                }
            }
            if let Some(index) = &version.asset_index {
                if !index.sha1.is_empty() {
                    map.insert(
                        format!("assets/indexes/{}.json", index.id),
                        index.sha1.clone(),
                    );
                }
            }
            for library in &version.libraries {
                if let Some(artifact) = library.downloads.as_ref().and_then(|d| d.artifact.as_ref())
                {
                    if !artifact.sha1.is_empty() {
                        map.insert(
                            format!("libraries/{}", artifact.path),
                            artifact.sha1.clone(),
                        );
                    }
                }
            }
        } else if let Ok(profile) = loader_manager::parse_loader_profile(&text, false) {
            for library in profile.libraries.iter().chain(profile.maven_files.iter()) {
                if let Some(artifact) = library.downloads.as_ref().and_then(|d| d.artifact.as_ref())
                {
                    if !artifact.sha1.is_empty() {
                        map.insert(
                            format!("libraries/{}", artifact.path),
                            artifact.sha1.clone(),
                        );
                    }
                }
            }
        }
    }
    map
}

/// Decide what happens to one shared file whose destination
/// already exists: returns `true` when the source copy is gone
/// (dropped or parked), `false` when the destination was
/// overwritten by the source.
fn resolve_shared_conflict(
    source: &Path,
    dest: &Path,
    dest_rel: &str,
    expected: &HashMap<String, String>,
    conflicts_root: &Path,
    instance_id: &str,
    report: &mut MigrationReport,
) {
    let source_hash = sha1_file_sync(source);
    let dest_hash = sha1_file_sync(dest);
    if source_hash.is_some() && source_hash == dest_hash {
        // Identical bytes: the shared copy already has it.
        let _ = fs::remove_file(source);
        report.deduped_files += 1;
        return;
    }
    // Asset objects are content-addressed: the hash in the path
    // is the expected hash, so a copy whose bytes match its own
    // name is valid by construction.
    let asset_object_hash = dest_rel
        .strip_prefix("assets/objects/")
        .and_then(|rest| rest.split('/').nth(1))
        .filter(|hash| hash.len() == 40 && hash.chars().all(|c| c.is_ascii_hexdigit()));
    let expected_hash = expected
        .get(dest_rel)
        .map(|s| s.as_str())
        .or(asset_object_hash);
    match (expected_hash, source_hash.as_deref(), dest_hash.as_deref()) {
        (Some(expected), Some(s_hash), Some(d_hash))
            if s_hash == expected && d_hash != expected =>
        {
            // The source is the valid copy; the shared one is
            // corrupt or stale — replace it.
            if move_file(source, dest).is_ok() {
                report.moved_files += 1;
                report.notes.push(format!(
                    "replaced a corrupt shared copy of {dest_rel} with the instance's valid copy"
                ));
            } else {
                report.conflicts.push(format!(
                    "{dest_rel}: could not replace the shared copy (I/O error)"
                ));
            }
        }
        (Some(expected), Some(_), Some(dest)) if dest == expected => {
            // The shared copy is already the valid one.
            let _ = fs::remove_file(source);
            report.deduped_files += 1;
        }
        _ => {
            // No published hash decides, or neither copy
            // matches it: keep the shared copy, park the
            // instance's copy where the user can find it.
            let parked = conflicts_root.join(instance_id).join(dest_rel);
            match move_file(source, &parked) {
                Ok(()) => {
                    report.conflicts.push(format!(
                        "{dest_rel}: differing copies, no hash to decide — shared copy kept, instance copy parked at {}",
                        parked.display()
                    ));
                }
                Err(err) => {
                    report.conflicts.push(format!(
                        "{dest_rel}: differing copies, could not park the instance copy: {err}"
                    ));
                }
            }
        }
    }
}

/// Migrate one legacy instance directory (`<dir>/.minecraft`)
/// to the shared layout. `instance_id` is only used to name the
/// `migration-conflicts/` parking directory. The instance record
/// itself (`instance.json`, `modpack.json`) is untouched — only
/// files move.
///
/// Returns `NotLegacy` when there is no `.minecraft` directory,
/// `Skipped` when it cannot be migrated at all, and
/// `Migrated`/`Partial` otherwise.
pub fn migrate_instance_files(
    layout: &SharedLayout,
    instance_dir: &Path,
    instance_id: &str,
) -> LayoutMigration {
    let legacy = SharedLayout::legacy_game_dir_for(instance_dir);
    let game = SharedLayout::game_dir_for(instance_dir);
    match fs::metadata(&legacy) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => {
            return LayoutMigration::Skipped(
                ".minecraft exists but is not a directory; left alone".to_string(),
            );
        }
        Err(_) => return LayoutMigration::NotLegacy,
    }
    let mut report = MigrationReport::default();
    let conflicts_root = layout.data_root().join("migration-conflicts");
    let expected = expected_hashes(&legacy.join("versions"));

    // 1. Shared files out of the legacy tree: versions → meta,
    //    libraries → libraries, assets → assets.
    for (sub, map_rel) in [
        (
            "versions",
            (|rel: &Path| -> Option<String> {
                // `versions/<id>/…` → `meta/versions/<id>/…`
                Some(format!(
                    "meta/versions/{}",
                    rel.to_string_lossy().replace('\\', "/")
                ))
            }) as fn(&Path) -> Option<String>,
        ),
        (
            "libraries",
            (|rel: &Path| -> Option<String> {
                Some(format!(
                    "libraries/{}",
                    rel.to_string_lossy().replace('\\', "/")
                ))
            }) as fn(&Path) -> Option<String>,
        ),
        (
            "assets",
            (|rel: &Path| -> Option<String> {
                Some(format!(
                    "assets/{}",
                    rel.to_string_lossy().replace('\\', "/")
                ))
            }) as fn(&Path) -> Option<String>,
        ),
    ] {
        let sub_dir = legacy.join(sub);
        if !sub_dir.is_dir() {
            continue;
        }
        for rel in collect_files(&sub_dir) {
            let Some(dest_rel) = map_rel(&rel) else {
                continue;
            };
            let source = sub_dir.join(&rel);
            let dest = layout.data_root().join(&dest_rel);
            if !dest.exists() {
                match move_file(&source, &dest) {
                    Ok(()) => report.moved_files += 1,
                    Err(err) => report.conflicts.push(format!(
                        "{dest_rel}: could not move the file out of the instance: {err}"
                    )),
                }
            } else {
                resolve_shared_conflict(
                    &source,
                    &dest,
                    &dest_rel,
                    &expected,
                    &conflicts_root,
                    instance_id,
                    &mut report,
                );
            }
        }
        remove_empty_dirs(&sub_dir);
    }

    // 2. Everything left in `.minecraft/` is game content
    //    (mods, saves, config, …): it becomes `minecraft/`.
    //    A rename is the fast path when `minecraft/` does not
    //    exist yet; otherwise merge file by file, parking
    //    conflicts instead of overwriting them.
    let remaining: Vec<PathBuf> = match fs::read_dir(&legacy) {
        Ok(entries) => entries.flatten().map(|e| e.path()).collect(),
        Err(err) => {
            report.conflicts.push(format!(
                "could not list the legacy game directory after moving the shared files: {err}"
            ));
            Vec::new()
        }
    };
    if !remaining.is_empty() {
        if !game.exists() {
            match fs::rename(&legacy, &game) {
                Ok(()) => {
                    report.moved_files += remaining.len();
                }
                Err(_) => {
                    // Cross-filesystem or a stray entry: fall
                    // back to the per-file merge below.
                    merge_game_content(&legacy, &game, &conflicts_root, instance_id, &mut report);
                }
            }
        } else {
            merge_game_content(&legacy, &game, &conflicts_root, instance_id, &mut report);
        }
    }

    // 3. The legacy directory must be gone (or empty) now.
    match fs::read_dir(&legacy) {
        Ok(mut entries) => {
            if entries.next().is_some() {
                report.notes.push(
                    ".minecraft still has entries after migration; left in place for manual inspection"
                        .to_string(),
                );
                return LayoutMigration::Partial(report);
            }
            let _ = fs::remove_dir(&legacy);
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            report.notes.push(format!(
                "could not confirm the legacy directory is gone: {err}"
            ));
            return LayoutMigration::Partial(report);
        }
    }
    if report.conflicts.is_empty() {
        LayoutMigration::Migrated(report)
    } else {
        LayoutMigration::Partial(report)
    }
}

/// Merge the remaining game content of `legacy` into `game`,
/// file by file. Identical files are deduped; differing files
/// are parked under `migration-conflicts/` (never overwritten,
/// never deleted).
fn merge_game_content(
    legacy: &Path,
    game: &Path,
    conflicts_root: &Path,
    instance_id: &str,
    report: &mut MigrationReport,
) {
    if let Err(err) = fs::create_dir_all(game) {
        report.conflicts.push(format!(
            "could not create the minecraft/ game directory: {err}"
        ));
        return;
    }
    for rel in collect_files(legacy) {
        let source = legacy.join(&rel);
        let dest = game.join(&rel);
        let rel_display = rel.to_string_lossy().replace('\\', "/");
        if !dest.exists() {
            match move_file(&source, &dest) {
                Ok(()) => report.moved_files += 1,
                Err(err) => report.conflicts.push(format!(
                    "minecraft/{rel_display}: could not move the file: {err}"
                )),
            }
            continue;
        }
        let source_hash = sha1_file_sync(&source);
        let dest_hash = sha1_file_sync(&dest);
        if source_hash.is_some() && source_hash == dest_hash {
            let _ = fs::remove_file(&source);
            report.deduped_files += 1;
            continue;
        }
        let parked = conflicts_root
            .join(instance_id)
            .join("minecraft")
            .join(&rel);
        match move_file(&source, &parked) {
            Ok(()) => {
                report.conflicts.push(format!(
                    "minecraft/{rel_display}: differing copies — kept the existing file, parked the legacy copy at {}",
                    parked.display()
                ));
            }
            Err(err) => {
                report.conflicts.push(format!(
                    "minecraft/{rel_display}: differing copies, could not park the legacy copy: {err}"
                ));
            }
        }
    }
    remove_empty_dirs(legacy);
}

/// SHA-1 of `bytes`, for tests.
#[cfg(test)]
pub(crate) fn sha1_of(bytes: &[u8]) -> String {
    let mut hasher = Sha1::new();
    hasher.update(bytes);
    // See `sha1_file_sync`: no `{:x}` on the digest output
    // since the `sha1` 0.11 upgrade.
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write_file(path: &Path, bytes: &[u8]) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let mut file = fs::File::create(path).unwrap();
        file.write_all(bytes).unwrap();
    }

    fn legacy_instance(root: &Path, name: &str) -> PathBuf {
        let dir = root.join("instances").join(name);
        let mc = dir.join(".minecraft");
        // A Vanilla 1.21.1 install: version JSON + client jar,
        // one library, one asset object, one native, plus game
        // content the user cares about.
        let version_json = serde_json::json!({
            "id": "1.21.1",
            "mainClass": "net.minecraft.client.main.Main",
            "downloads": {
                "client": {"sha1": sha1_of(b"fake-client"), "size": 11, "url": "https://example.com/client.jar"}
            },
            "assetIndex": {"id": "17", "sha1": sha1_of(b"fake-index"), "size": 10, "url": "https://example.com/17.json", "totalSize": 10},
            "libraries": [
                {"name": "com.example:lib:1.0", "downloads": {"artifact": {"path": "com/example/lib/1.0/lib-1.0.jar", "sha1": sha1_of(b"fake-lib"), "size": 8, "url": "https://example.com/lib.jar"}}}
            ],
            "assets": "17"
        });
        write_file(
            &mc.join("versions/1.21.1/1.21.1.json"),
            serde_json::to_string(&version_json).unwrap().as_bytes(),
        );
        write_file(&mc.join("versions/1.21.1/1.21.1.jar"), b"fake-client");
        write_file(
            &mc.join("libraries/com/example/lib/1.0/lib-1.0.jar"),
            b"fake-lib",
        );
        write_file(
            &mc.join("versions/1.21.1/1.21.1-natives/libnative.so"),
            b"native",
        );
        write_file(&mc.join("assets/indexes/17.json"), b"fake-index");
        let asset_hash = sha1_of(b"fake-asset");
        write_file(
            &mc.join(format!(
                "assets/objects/{}/{}",
                &asset_hash[..2],
                asset_hash
            )),
            b"fake-asset",
        );
        write_file(&mc.join("mods/cool-mod.jar"), b"PK\x03\x04mod");
        write_file(&mc.join("saves/World 1/level.dat"), b"level");
        write_file(&mc.join("config/options.txt"), b"config");
        write_file(&mc.join("options.txt"), b"version:1\n");
        dir
    }

    #[test]
    fn migrates_a_legacy_instance() {
        let root =
            std::env::temp_dir().join(format!("stratus-layout-test-{}", uuid::Uuid::new_v4()));
        let _ = fs::remove_dir_all(&root);
        let layout = SharedLayout::from_data_root(root.clone());
        let dir = legacy_instance(&root, "vanilla");
        let outcome = migrate_instance_files(&layout, &dir, "vanilla-id");
        let report = match outcome {
            LayoutMigration::Migrated(report) => report,
            other => panic!("expected Migrated, got {other:?}"),
        };
        assert_eq!(report.conflicts.len(), 0, "{:?}", report.conflicts);
        // Shared files are at the shared roots…
        assert!(root.join("meta/versions/1.21.1/1.21.1.json").exists());
        assert!(root.join("meta/versions/1.21.1/1.21.1.jar").exists());
        assert!(
            root.join("libraries/com/example/lib/1.0/lib-1.0.jar")
                .exists()
        );
        assert!(
            root.join("meta/versions/1.21.1/1.21.1-natives/libnative.so")
                .exists()
        );
        assert!(root.join("assets/indexes/17.json").exists());
        // …the game content is in minecraft/…
        assert!(dir.join("minecraft/mods/cool-mod.jar").exists());
        assert!(dir.join("minecraft/saves/World 1/level.dat").exists());
        assert!(dir.join("minecraft/config/options.txt").exists());
        assert!(dir.join("minecraft/options.txt").exists());
        // …and the legacy directory is gone.
        assert!(!dir.join(".minecraft").exists());
        // Idempotent: a second run is a no-op.
        assert!(matches!(
            migrate_instance_files(&layout, &dir, "vanilla-id"),
            LayoutMigration::NotLegacy
        ));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn dedupes_a_shared_file_between_two_instances() {
        let root =
            std::env::temp_dir().join(format!("stratus-layout-test-{}", uuid::Uuid::new_v4()));
        let _ = fs::remove_dir_all(&root);
        let layout = SharedLayout::from_data_root(root.clone());
        let first = legacy_instance(&root, "first");
        let second = legacy_instance(&root, "second");
        assert!(matches!(
            migrate_instance_files(&layout, &first, "first-id"),
            LayoutMigration::Migrated(_)
        ));
        let report = match migrate_instance_files(&layout, &second, "second-id") {
            LayoutMigration::Migrated(report) => report,
            other => panic!("expected Migrated, got {other:?}"),
        };
        // Every shared file already existed with identical
        // bytes: all deduped, nothing conflicting.
        assert!(report.deduped_files >= 5, "{report:?}");
        assert!(report.conflicts.is_empty(), "{:?}", report.conflicts);
        assert!(root.join("meta/versions/1.21.1/1.21.1.jar").exists());
        assert!(second.join("minecraft/mods/cool-mod.jar").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn parks_a_conflicting_shared_file_instead_of_overwriting() {
        let root =
            std::env::temp_dir().join(format!("stratus-layout-test-{}", uuid::Uuid::new_v4()));
        let _ = fs::remove_dir_all(&root);
        let layout = SharedLayout::from_data_root(root.clone());
        let dir = legacy_instance(&root, "conflict");
        // Corrupt the shared destination first (a different
        // instance migrated a tampered copy), with no published
        // hash able to decide: use a library whose JSON hash was
        // removed by writing a version JSON without it.
        let lib_dest = root.join("libraries/com/example/lib/1.0/lib-1.0.jar");
        write_file(&lib_dest, b"tampered-bytes-differ");
        // Strip the library hash from the migrating instance's
        // version JSON so no expected hash decides.
        let version_path = dir.join(".minecraft/versions/1.21.1/1.21.1.json");
        let mut version: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&version_path).unwrap()).unwrap();
        version["libraries"][0]["downloads"]["artifact"]["sha1"] =
            serde_json::Value::String(String::new());
        fs::write(&version_path, serde_json::to_string(&version).unwrap()).unwrap();
        let outcome = migrate_instance_files(&layout, &dir, "conflict-id");
        let report = match outcome {
            LayoutMigration::Partial(report) => report,
            LayoutMigration::Migrated(report) => report,
            other => panic!("expected Partial/Migrated, got {other:?}"),
        };
        assert!(
            report.conflicts.iter().any(|c| c.contains("lib-1.0.jar")),
            "{report:?}"
        );
        // The shared copy was kept, the instance's copy parked.
        assert_eq!(fs::read(&lib_dest).unwrap(), b"tampered-bytes-differ");
        assert!(
            root.join("migration-conflicts/conflict-id/libraries/com/example/lib/1.0/lib-1.0.jar")
                .exists()
        );
        assert!(dir.join("minecraft/mods/cool-mod.jar").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn no_legacy_directory_is_a_noop() {
        let root =
            std::env::temp_dir().join(format!("stratus-layout-test-{}", uuid::Uuid::new_v4()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let layout = SharedLayout::from_data_root(root.clone());
        let dir = root.join("instances").join("fresh");
        fs::create_dir_all(dir.join("minecraft")).unwrap();
        assert!(matches!(
            migrate_instance_files(&layout, &dir, "fresh-id"),
            LayoutMigration::NotLegacy
        ));
        let _ = fs::remove_dir_all(&root);
    }
}
