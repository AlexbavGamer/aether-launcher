//! Shared instance persistence (audit P-2, P-3).
//!
//! `persist_instance` used to exist in four copies
//! (`instance_manager.rs`, `install.rs`, `loader.rs`,
//! `modpack.rs`), each writing `instance.json` with a plain
//! `fs::write` and then the SQLite row, with no rollback. There
//! is one now: the JSON file is written first, atomically
//! (temp + fsync + rename + directory sync, via
//! `launcher_core::atomic_write`), and only then the SQLite
//! index row. The JSON file is the source of truth; the index
//! is repaired from it when it is missing, and the row is read
//! back and checked after the write.

use std::path::Path;

use launcher_core::{Instance, LauncherError, Result, atomic_write};
use launcher_storage::instances as instance_store;

/// Persist an instance record (`instance.json` + SQLite row).
///
/// Order: JSON first (atomic), SQLite second. If the index row
/// is missing — a lost or never-written row — it is re-created
/// from the JSON instead of failing. After the write, the row
/// is read back and checked against the instance that was
/// written, so a silent divergence is reported, not hidden.
pub(crate) fn persist_instance(db_path: &Path, instance: &Instance) -> Result<()> {
    let dir = Path::new(&instance.game_directory);
    let config_path = dir.join("instance.json");
    let text = serde_json::to_string_pretty(instance)
        .map_err(|e| LauncherError::Storage(e.to_string()))?;
    atomic_write(&config_path, text.as_bytes())?;
    let conn = launcher_storage::open(db_path)?;
    match instance_store::update(&conn, instance) {
        Ok(()) => {}
        Err(LauncherError::InstanceNotFound(_)) => {
            // The index lost the row (or never had it); repair it
            // from the source of truth instead of failing.
            tracing::info!(
                instance_id = %instance.id,
                "SQLite index row missing for instance; re-creating it from instance.json"
            );
            instance_store::insert(&conn, instance)?;
        }
        Err(err) => return Err(err),
    }
    // Verify the index now reflects the JSON that was written.
    let stored = instance_store::get(&conn, &instance.id.to_string())?.ok_or_else(|| {
        LauncherError::Storage(format!(
            "instance {} vanished from the SQLite index right after persisting",
            instance.id
        ))
    })?;
    if stored.id != instance.id
        || stored.name != instance.name
        || stored.game_directory != instance.game_directory
    {
        return Err(LauncherError::Storage(format!(
            "SQLite index row for instance {} does not match instance.json after persisting",
            instance.id
        )));
    }
    Ok(())
}

/// Read an `instance.json` file. Used by the startup
/// reconciliation (P-1) and anywhere else the JSON on disk —
/// the source of truth — must be read instead of the index.
pub(crate) fn read_instance_json(path: &Path) -> Result<Instance> {
    let text = std::fs::read_to_string(path).map_err(|e| LauncherError::Io(e.to_string()))?;
    serde_json::from_str(&text).map_err(|e| {
        LauncherError::Config(format!("invalid instance.json at {}: {e}", path.display()))
    })
}
