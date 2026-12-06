//! Startup reconciliation (audit P-1, P-5).
//!
//! `instance.json` is the source of truth and SQLite is only an
//! index over it — but until now nothing ever read the JSON
//! files, so a lost or corrupt database made instances
//! invisible, and a row pointing at a deleted directory kept
//! being listed. On startup (called from the desktop app's
//! `setup`, after `JobManager::new` already marked interrupted
//! jobs `Failed`):
//!
//! - every directory under the instances root that holds an
//!   `instance.json` is read; rows missing from the index are
//!   re-created from the JSON, and rows that disagree with the
//!   JSON are repaired from it;
//! - instances still on the old per-instance layout
//!   (`<instance>/.minecraft/` holding `versions/` +
//!   `libraries/` + `assets/`) are migrated to the shared
//!   layout (`libraries/`, `meta/`, `assets/` under the data
//!   root; the instance keeps only its `minecraft/` game
//!   directory) — see `layout::migrate_instance_files`. Worlds,
//!   mods and config are moved, never deleted; a conflict is
//!   reported, never silently resolved by deleting data;
//! - rows whose directory no longer exists are reported as
//!   orphans (logged as errors, never deleted silently — the
//!   row is the only trace left of that instance);
//! - instances stuck in `Installing` with no install job
//!   active are reset to `Failed` with `install_error =
//!   "interrupted"` (same for the loader install status).
//!
//! A directory whose `instance.json` cannot be parsed is left
//! alone and reported, so a corrupt file never destroys data.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use launcher_core::{InstallStatus, Instance, JobType, Result};
use launcher_storage::installed_files;
use launcher_storage::{instances as instance_store, jobs as job_store};
use uuid::Uuid;

use crate::instance_manager::InstanceManager;
use crate::layout::{LayoutMigration, SharedLayout, migrate_instance_files};
use crate::persist::{persist_instance, read_instance_json};

/// Outcome of a startup reconciliation, for logging in the
/// desktop app's setup. All counts are "what was found", so an
/// empty report means disk and index already agreed.
#[derive(Debug, Default)]
pub struct StartupReconciliation {
    /// Directories re-indexed into SQLite (row was missing).
    pub reindexed: Vec<Uuid>,
    /// Index rows repaired from their `instance.json`.
    pub repaired_rows: Vec<Uuid>,
    /// Index rows whose directory no longer exists on disk.
    pub orphan_rows: Vec<Uuid>,
    /// Directories that could not be reconciled (unparsable
    /// `instance.json`, or a duplicate id seen twice on disk).
    pub orphan_dirs: Vec<PathBuf>,
    /// Instances reset from `Installing` to `Failed`.
    pub reset_installing: Vec<Uuid>,
    /// Instances whose loader install was reset from
    /// `Installing` to `Failed`.
    pub reset_loader_installing: Vec<Uuid>,
    /// Instances migrated from the old per-instance layout to
    /// the shared layout (`libraries/`/`meta/`/`assets/` under
    /// the data root).
    pub migrated_layouts: Vec<Uuid>,
    /// Instances whose layout migration was only partial
    /// (id + short summary — see the log for the parked files).
    pub layout_partials: Vec<(Uuid, String)>,
    /// Instances whose layout migration was skipped entirely
    /// (id + reason).
    pub layout_skipped: Vec<(Uuid, String)>,
}

impl StartupReconciliation {
    pub fn is_empty(&self) -> bool {
        self.reindexed.is_empty()
            && self.repaired_rows.is_empty()
            && self.orphan_rows.is_empty()
            && self.orphan_dirs.is_empty()
            && self.reset_installing.is_empty()
            && self.reset_loader_installing.is_empty()
            && self.migrated_layouts.is_empty()
            && self.layout_partials.is_empty()
            && self.layout_skipped.is_empty()
    }
}

impl InstanceManager {
    /// Reconcile `instance.json` files on disk with the SQLite
    /// index, and reset installs interrupted by a crash (P-1,
    /// P-5). Synchronous: it runs in the desktop app's `setup`
    /// before any command can run. Best-effort per item — one
    /// bad directory never aborts the whole pass — but a
    /// database that cannot be opened at all is an error.
    pub fn reconcile_on_startup(&self) -> Result<StartupReconciliation> {
        let mut report = StartupReconciliation::default();
        let conn = self.connect()?;
        let db_instances = instance_store::list(&conn)?;
        let mut by_id: HashMap<Uuid, Instance> =
            db_instances.iter().map(|i| (i.id, i.clone())).collect();

        // Jobs that are still active after the reload (the job
        // manager already marked interrupted ones `Failed` when
        // it was constructed): only these may legitimately leave
        // an instance in `Installing`.
        let active_installs: HashSet<Uuid> = job_store::list(&conn)?
            .into_iter()
            .filter(|job| {
                !job.state.is_terminal()
                    && matches!(
                        job.kind,
                        JobType::InstallGame | JobType::InstallLoader | JobType::InstallModpack
                    )
            })
            .filter_map(|job| job.instance_id)
            .collect();

        // Scan the instances root for `instance.json` files.
        let root = self.config.effective_instances_root();
        let mut seen_on_disk: HashSet<Uuid> = HashSet::new();
        if root.exists() {
            let entries = match std::fs::read_dir(&root) {
                Ok(entries) => entries,
                Err(err) => {
                    return Err(launcher_core::LauncherError::Io(format!(
                        "could not scan instances root {}: {err}",
                        root.display()
                    )));
                }
            };
            for entry in entries {
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(err) => {
                        tracing::warn!("could not read an entry of {}: {err}", root.display());
                        continue;
                    }
                };
                let dir = entry.path();
                if !dir.is_dir() {
                    continue;
                }
                let json_path = dir.join("instance.json");
                if !json_path.exists() {
                    continue;
                }
                let mut disk = match read_instance_json(&json_path) {
                    Ok(instance) => instance,
                    Err(err) => {
                        tracing::error!(
                            path = %json_path.display(),
                            "{err}; leaving the directory alone"
                        );
                        report.orphan_dirs.push(dir.clone());
                        continue;
                    }
                };
                if !seen_on_disk.insert(disk.id) {
                    tracing::error!(
                        instance_id = %disk.id,
                        path = %dir.display(),
                        "two instance directories share one id; only the first was reconciled"
                    );
                    report.orphan_dirs.push(dir.clone());
                    continue;
                }
                // The directory the file was found in is where
                // the instance lives; a stale path inside the
                // JSON (e.g. after a manual move) is corrected.
                if Path::new(&disk.game_directory) != dir.as_path() {
                    tracing::info!(
                        instance_id = %disk.id,
                        old = %disk.game_directory,
                        new = %dir.display(),
                        "instance.json points at a different directory; correcting it to where the file lives"
                    );
                    disk.game_directory = dir.to_string_lossy().to_string();
                    disk.touch();
                }
                // Layout migration: an instance still on the old
                // per-instance layout (`.minecraft/` with
                // `versions/` + `libraries/` + `assets/`) moves
                // its shared files to the shared roots and its
                // game content to `minecraft/`. Runs before the
                // index logic below, so the record it reconciles
                // is already the migrated one.
                let layout = self.layout();
                match migrate_instance_files(&layout, &dir, &disk.id.to_string()) {
                    LayoutMigration::NotLegacy => {}
                    LayoutMigration::Migrated(migration) => {
                        self.after_layout_migration(&conn, &layout, &mut disk, &migration)?;
                        report.migrated_layouts.push(disk.id);
                    }
                    LayoutMigration::Partial(migration) => {
                        let summary = format!(
                            "{} file(s) moved, {} deduped, {} conflict(s): {}",
                            migration.moved_files,
                            migration.deduped_files,
                            migration.conflicts.len(),
                            migration.conflicts.join("; ")
                        );
                        tracing::warn!(
                            instance_id = %disk.id,
                            "{summary}; the game directory is in place, but the instance may need a reinstall — see migration-conflicts/ for parked files"
                        );
                        self.after_layout_migration(&conn, &layout, &mut disk, &migration)?;
                        report.layout_partials.push((disk.id, summary));
                    }
                    LayoutMigration::Skipped(reason) => {
                        tracing::warn!(
                            instance_id = %disk.id,
                            "layout migration skipped: {reason}; the instance keeps its old directory until it is fixed by hand"
                        );
                        report.layout_skipped.push((disk.id, reason));
                    }
                }
                match by_id.get(&disk.id) {
                    None => {
                        instance_store::insert(&conn, &disk)?;
                        tracing::info!(
                            instance_id = %disk.id,
                            name = %disk.name,
                            "instance found on disk but missing from the SQLite index; re-indexed from instance.json"
                        );
                        report.reindexed.push(disk.id);
                    }
                    Some(row) => {
                        let row_json = serde_json::to_string(row).unwrap_or_default();
                        let disk_json = serde_json::to_string(&disk).unwrap_or_default();
                        if row_json != disk_json {
                            instance_store::update(&conn, &disk)?;
                            tracing::info!(
                                instance_id = %disk.id,
                                "SQLite index row disagreed with instance.json; repaired from the file"
                            );
                            report.repaired_rows.push(disk.id);
                        }
                    }
                }
                by_id.insert(disk.id, disk);
            }
        }

        // Orphan rows and installs interrupted by a crash.
        for (id, mut instance) in by_id {
            if !seen_on_disk.contains(&id) {
                tracing::error!(
                    instance_id = %id,
                    directory = %instance.game_directory,
                    "instance row in SQLite has no directory on disk; the row is kept so nothing is lost silently"
                );
                report.orphan_rows.push(id);
            }
            let mut changed = false;
            if instance.install_status == InstallStatus::Installing
                && !active_installs.contains(&id)
            {
                instance.install_status = InstallStatus::Failed;
                instance.install_error = Some("interrupted".to_string());
                instance.touch();
                report.reset_installing.push(id);
                changed = true;
            }
            if instance.loader_install_status == InstallStatus::Installing
                && !active_installs.contains(&id)
            {
                instance.loader_install_status = InstallStatus::Failed;
                instance.loader_install_error = Some("interrupted".to_string());
                instance.touch();
                report.reset_loader_installing.push(id);
                changed = true;
            }
            if changed {
                if seen_on_disk.contains(&id) {
                    persist_instance(&self.db_path, &instance)?;
                } else {
                    // Orphan row: there is no directory to write
                    // `instance.json` into, so only the index
                    // row is updated.
                    instance_store::update(&conn, &instance)?;
                }
            }
        }
        Ok(report)
    }

    /// Bookkeeping after a layout migration moved an instance's
    /// files: rewrite its version-file rows to the shared paths,
    /// and fail the install status honestly when a file the
    /// instance claims to have is not at its shared location
    /// after the move (the user reinstalls the game/loader
    /// instead of hitting a cryptic launch error). The row
    /// rewrite is best effort: the launch never reads these
    /// rows, so a failure only leaves stale bookkeeping behind.
    fn after_layout_migration(
        &self,
        conn: &rusqlite::Connection,
        layout: &SharedLayout,
        disk: &mut Instance,
        migration: &crate::layout::MigrationReport,
    ) -> Result<()> {
        if let Err(err) = installed_files::rewrite_shared_version_paths(conn, &disk.id) {
            tracing::warn!(
                instance_id = %disk.id,
                "could not rewrite installed-file rows for the shared layout: {err}"
            );
        }
        let mut changed = false;
        if disk.install_status == InstallStatus::Installed
            && !layout.version_json(&disk.game_version).exists()
        {
            disk.install_status = InstallStatus::Failed;
            disk.install_error = Some(
                "the game files are missing from the shared storage after the layout migration — install the game again"
                    .to_string(),
            );
            disk.touch();
            changed = true;
        }
        if disk.loader_install_status == InstallStatus::Installed {
            if let Some(loader) = &disk.loader {
                let pid =
                    loader_manager::profile_id(loader.kind, &disk.game_version, &loader.version);
                if !layout.version_json(&pid).exists() {
                    disk.loader_install_status = InstallStatus::Failed;
                    disk.loader_install_error = Some(
                        "the loader profile is missing from the shared storage after the layout migration — install the loader again"
                            .to_string(),
                    );
                    disk.touch();
                    changed = true;
                }
            }
        }
        if changed {
            persist_instance(&self.db_path, disk)?;
        }
        tracing::info!(
            instance_id = %disk.id,
            moved = migration.moved_files,
            deduped = migration.deduped_files,
            "instance migrated to the shared layout"
        );
        Ok(())
    }
}
