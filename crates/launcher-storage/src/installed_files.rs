use std::collections::HashSet;

use chrono::{DateTime, Utc};
use launcher_core::{LauncherError, Result};
use rusqlite::{Connection, params};
use uuid::Uuid;

/// Deduplicate by `(kind, relative_path)`, keeping the first
/// occurrence. The table has a `UNIQUE(instance_id, kind,
/// relative_path)` constraint, so inserting a duplicate row aborts
/// the whole transaction and fails the install (or loader/modpack
/// import) at the very end, after all the downloads — e.g. the
/// real 1.21.1 asset index lists two object names per hash for 23
/// hashes. Upstream callers should already dedupe, but storage is
/// the last line of defence: a duplicate record must never fail an
/// install.
fn dedup(files: &[InstalledFile]) -> Vec<&InstalledFile> {
    let mut seen = HashSet::new();
    files
        .iter()
        .filter(|f| seen.insert((f.kind.as_str(), f.relative_path.as_str())))
        .collect()
}

/// One file recorded as installed for an instance.
/// `relative_path` is relative to the *shared data root* for the
/// game-file kinds (`libraries/…`, `meta/versions/…`,
/// `assets/…` — see `layout::SharedLayout`), and relative to the
/// instance's game directory (`minecraft/`) for `modpack_file`
/// (mods and other pack content live in the instance).
#[derive(Debug, Clone, PartialEq)]
pub struct InstalledFile {
    pub instance_id: Uuid,
    /// `client_jar`, `library`, `native`, `asset`, `version_json`,
    /// `asset_index`.
    pub kind: String,
    pub relative_path: String,
    pub sha1: Option<String>,
    pub size: Option<u64>,
    pub installed_at: DateTime<Utc>,
}

impl InstalledFile {
    pub fn new(
        instance_id: Uuid,
        kind: impl Into<String>,
        relative_path: impl Into<String>,
        sha1: Option<String>,
        size: Option<u64>,
    ) -> Self {
        Self {
            instance_id,
            kind: kind.into(),
            relative_path: relative_path.into(),
            sha1,
            size,
            installed_at: Utc::now(),
        }
    }
}

/// Replace the recorded *loader* files for an instance (kinds
/// `loader_library` / `loader_profile`): the old loader rows are
/// deleted and the new set inserted, in one transaction. Vanilla
/// rows are untouched — `record_all` must never be used for loader
/// files, it would delete the Vanilla records. The `DELETE` runs
/// even when `files` is empty (P-9): a re-install that records
/// zero files must clear the old rows, not leave them behind.
pub fn replace_loader_files(
    conn: &Connection,
    instance_id: &Uuid,
    files: &[InstalledFile],
) -> Result<()> {
    let tx = conn
        .unchecked_transaction()
        .map_err(|e| LauncherError::Storage(e.to_string()))?;
    tx.execute(
        "DELETE FROM installed_files WHERE instance_id = ?1 AND kind LIKE 'loader_%'",
        params![instance_id.to_string()],
    )
    .map_err(|e| LauncherError::Storage(e.to_string()))?;
    for file in dedup(files) {
        tx.execute(
            "INSERT INTO installed_files
                (instance_id, kind, relative_path, sha1, size, installed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                file.instance_id.to_string(),
                file.kind,
                file.relative_path,
                file.sha1,
                file.size.map(|s| s as i64),
                file.installed_at.to_rfc3339(),
            ],
        )
        .map_err(|e| LauncherError::Storage(e.to_string()))?;
    }
    tx.commit()
        .map_err(|e| LauncherError::Storage(e.to_string()))?;
    Ok(())
}

/// Delete the recorded loader files for an instance (used when the
/// loader is removed). Vanilla rows are untouched.
pub fn delete_loader_files(conn: &Connection, instance_id: &Uuid) -> Result<()> {
    conn.execute(
        "DELETE FROM installed_files WHERE instance_id = ?1 AND kind LIKE 'loader_%'",
        params![instance_id.to_string()],
    )
    .map_err(|e| LauncherError::Storage(e.to_string()))?;
    Ok(())
}

/// Replace the recorded *modpack* files for an instance (kind
/// `modpack_file`): the old modpack rows are deleted and the new
/// set inserted, in one transaction. Vanilla and loader rows are
/// untouched. The import record itself lives in
/// `<instance>/modpack.json`; these rows only index the files.
/// The `DELETE` runs even when `files` is empty (P-9).
pub fn replace_modpack_files(
    conn: &Connection,
    instance_id: &Uuid,
    files: &[InstalledFile],
) -> Result<()> {
    let tx = conn
        .unchecked_transaction()
        .map_err(|e| LauncherError::Storage(e.to_string()))?;
    tx.execute(
        "DELETE FROM installed_files WHERE instance_id = ?1 AND kind = 'modpack_file'",
        params![instance_id.to_string()],
    )
    .map_err(|e| LauncherError::Storage(e.to_string()))?;
    for file in dedup(files) {
        tx.execute(
            "INSERT INTO installed_files
                (instance_id, kind, relative_path, sha1, size, installed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                file.instance_id.to_string(),
                file.kind,
                file.relative_path,
                file.sha1,
                file.size.map(|s| s as i64),
                file.installed_at.to_rfc3339(),
            ],
        )
        .map_err(|e| LauncherError::Storage(e.to_string()))?;
    }
    tx.commit()
        .map_err(|e| LauncherError::Storage(e.to_string()))?;
    Ok(())
}
/// Replace the recorded files for an instance, in one transaction:
/// the old set is deleted and the new set inserted, so a re-install
/// never leaves stale rows behind. The `DELETE` runs even when
/// `files` is empty (P-9): a re-install that records zero files
/// must clear the old rows, not leave them behind.
pub fn record_all(conn: &Connection, instance_id: &Uuid, files: &[InstalledFile]) -> Result<()> {
    let tx = conn
        .unchecked_transaction()
        .map_err(|e| LauncherError::Storage(e.to_string()))?;
    tx.execute(
        "DELETE FROM installed_files WHERE instance_id = ?1",
        params![instance_id.to_string()],
    )
    .map_err(|e| LauncherError::Storage(e.to_string()))?;
    for file in dedup(files) {
        tx.execute(
            "INSERT INTO installed_files
                (instance_id, kind, relative_path, sha1, size, installed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                file.instance_id.to_string(),
                file.kind,
                file.relative_path,
                file.sha1,
                file.size.map(|s| s as i64),
                file.installed_at.to_rfc3339(),
            ],
        )
        .map_err(|e| LauncherError::Storage(e.to_string()))?;
    }
    tx.commit()
        .map_err(|e| LauncherError::Storage(e.to_string()))?;
    Ok(())
}

/// Rewrite an instance's version-file rows for the shared
/// layout: version JSON / client jar / loader profile rows were
/// recorded relative to the instance's `.minecraft`
/// (`versions/<id>/…`) and now live under the shared `meta/`
/// root (`meta/versions/<id>/…`). Library, asset and modpack
/// rows keep their paths. Used by the layout migration.
pub fn rewrite_shared_version_paths(conn: &Connection, instance_id: &Uuid) -> Result<()> {
    conn.execute(
        "UPDATE installed_files SET relative_path = 'meta/' || relative_path
         WHERE instance_id = ?1
           AND kind IN ('version_json', 'client_jar', 'loader_profile')
           AND relative_path LIKE 'versions/%'",
        params![instance_id.to_string()],
    )
    .map_err(|e| LauncherError::Storage(e.to_string()))?;
    Ok(())
}

pub fn list_for_instance(conn: &Connection, instance_id: &Uuid) -> Result<Vec<InstalledFile>> {
    let mut stmt = conn
        .prepare(
            "SELECT instance_id, kind, relative_path, sha1, size, installed_at
             FROM installed_files WHERE instance_id = ?1
             ORDER BY kind, relative_path",
        )
        .map_err(|e| LauncherError::Storage(e.to_string()))?;
    let rows = stmt
        .query_map(params![instance_id.to_string()], |row| {
            let installed_at: String = row.get(5)?;
            let installed_at = DateTime::parse_from_rfc3339(&installed_at)
                .map(|dt| dt.with_timezone(&Utc))
                .map_err(|e| {
                    rusqlite::Error::FromSqlConversionFailure(
                        5,
                        rusqlite::types::Type::Text,
                        Box::new(e),
                    )
                })?;
            Ok(InstalledFile {
                instance_id: Uuid::parse_str(&row.get::<_, String>(0)?).map_err(|e| {
                    rusqlite::Error::FromSqlConversionFailure(
                        0,
                        rusqlite::types::Type::Text,
                        Box::new(e),
                    )
                })?,
                kind: row.get(1)?,
                relative_path: row.get(2)?,
                sha1: row.get(3)?,
                size: row.get::<_, Option<i64>>(4)?.map(|s| s as u64),
                installed_at,
            })
        })
        .map_err(|e| LauncherError::Storage(e.to_string()))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| LauncherError::Storage(e.to_string()))?);
    }
    Ok(out)
}

pub fn delete_for_instance(conn: &Connection, instance_id: &Uuid) -> Result<()> {
    conn.execute(
        "DELETE FROM installed_files WHERE instance_id = ?1",
        params![instance_id.to_string()],
    )
    .map_err(|e| LauncherError::Storage(e.to_string()))?;
    Ok(())
}
