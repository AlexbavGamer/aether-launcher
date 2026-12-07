//! SQLite storage (`launcher-storage`).
//!
//! Schema v3 drops the `settings` table (audit P-10: it was dead
//! code — settings live in `config.json`, nothing ever read or
//! wrote the table). Schema v2 adds the `installed_files` table
//! (Phase 2): every file a Vanilla install promotes into an
//! instance is recorded there, so the launcher can tell what is
//! installed without scanning the disk. Schema v1 creates
//! `instances` and `download_jobs`; a v1 database is migrated
//! to v3 with a backup of the file taken first (see `migrate`).
//!
//! Instance detail lives in a versioned `instance.json` next to the
//! instance directory; SQLite keeps an index (id, name, version,
//! loader, directory, timestamps) so listing is a single query.

use std::path::Path;

use launcher_core::{LauncherError, Result, STORAGE_SCHEMA_VERSION};
use rusqlite::{Connection, params};

pub mod installed_files;
pub mod instances;
pub mod jobs;

pub use installed_files::InstalledFile;
pub use instances::InstanceRow;
pub use jobs::JobRow;

/// Open (creating parent directories) and migrate a database file.
/// A v1 database is backed up to `<file>.v1.bak` before migration.
pub fn open(path: &Path) -> Result<Connection> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| LauncherError::Io(e.to_string()))?;
    }
    let needs_backup = needs_v1_migration(path);
    if needs_backup {
        let backup = path.with_extension("db.v1.bak");
        std::fs::copy(path, &backup).map_err(|e| {
            LauncherError::Storage(format!(
                "could not back up v1 database to {}: {e}",
                backup.display()
            ))
        })?;
    }
    let conn = Connection::open(path).map_err(|e| LauncherError::Storage(e.to_string()))?;
    migrate(&conn)?;
    Ok(conn)
}

fn needs_v1_migration(path: &Path) -> bool {
    let Ok(conn) = Connection::open(path) else {
        return false;
    };
    let Ok(version) = conn.query_row("PRAGMA user_version", [], |row| row.get::<_, u32>(0)) else {
        return false;
    };
    version == 1
}

/// Open an in-memory database (used by tests).
pub fn open_in_memory() -> Result<Connection> {
    let conn = Connection::open_in_memory().map_err(|e| LauncherError::Storage(e.to_string()))?;
    migrate(&conn)?;
    Ok(conn)
}

const V2_DDL: &str = "
    CREATE TABLE IF NOT EXISTS installed_files (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        instance_id TEXT NOT NULL,
        kind TEXT NOT NULL,
        relative_path TEXT NOT NULL,
        sha1 TEXT,
        size INTEGER,
        installed_at TEXT NOT NULL,
        UNIQUE(instance_id, kind, relative_path)
    );
    CREATE INDEX IF NOT EXISTS idx_installed_files_instance
        ON installed_files(instance_id);";

fn migrate(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "PRAGMA foreign_keys = ON;
         PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA busy_timeout = 5000;",
    )
    .map_err(|e| LauncherError::Storage(e.to_string()))?;

    let version: u32 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|e| LauncherError::Storage(e.to_string()))?;
    if version > STORAGE_SCHEMA_VERSION {
        return Err(LauncherError::Storage(format!(
            "database schema version {version} is newer than supported {STORAGE_SCHEMA_VERSION}"
        )));
    }
    if version == 0 {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS instances (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                game_version TEXT NOT NULL,
                loader_type TEXT,
                loader_version TEXT,
                game_directory TEXT NOT NULL UNIQUE,
                config_json TEXT NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_instances_name ON instances(name);
            CREATE INDEX IF NOT EXISTS idx_instances_game_version ON instances(game_version);
            CREATE TABLE IF NOT EXISTS download_jobs (
                id TEXT PRIMARY KEY,
                type TEXT NOT NULL,
                state TEXT NOT NULL,
                instance_id TEXT,
                label TEXT,
                progress_current INTEGER,
                progress_total INTEGER,
                progress_unit TEXT,
                progress_stage TEXT,
                error_code TEXT,
                error_message TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_jobs_state ON download_jobs(state);
            CREATE INDEX IF NOT EXISTS idx_jobs_instance ON download_jobs(instance_id);",
        )
        .map_err(|e| LauncherError::Storage(e.to_string()))?;
        conn.execute_batch(V2_DDL)
            .map_err(|e| LauncherError::Storage(e.to_string()))?;
        conn.execute_batch("PRAGMA user_version = 2;")
            .map_err(|e| LauncherError::Storage(e.to_string()))?;
    } else if version == 1 {
        // v1 -> v2: only the new table. The caller (`open`) already
        // backed the file up before this runs; in-memory databases
        // have nothing to back up.
        conn.execute_batch(V2_DDL)
            .map_err(|e| LauncherError::Storage(e.to_string()))?;
        conn.execute_batch("PRAGMA user_version = 2;")
            .map_err(|e| LauncherError::Storage(e.to_string()))?;
    }
    if version <= 2 {
        // v2 -> v3: drop the `settings` table (audit P-10). It was
        // dead code — settings live in `config.json` and nothing
        // ever read or wrote the table — so dropping it loses no
        // data. A v1 database keeps its `settings` rows in the
        // `.v1.bak` backup taken by `open`.
        conn.execute_batch(
            "DROP TABLE IF EXISTS settings;
             PRAGMA user_version = 3;",
        )
        .map_err(|e| LauncherError::Storage(e.to_string()))?;
    }
    Ok(())
}

/// Convenience: does a row with this id exist in `instances`?
pub fn instance_exists(conn: &Connection, id: &str) -> Result<bool> {
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM instances WHERE id = ?1",
            params![id],
            |row| row.get(0),
        )
        .map_err(|e| LauncherError::Storage(e.to_string()))?;
    Ok(count > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migration_creates_v3_tables() {
        let conn = open_in_memory().unwrap();
        let version: u32 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, STORAGE_SCHEMA_VERSION);
        for table in ["instances", "download_jobs", "installed_files"] {
            let count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
                    params![table],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(count, 1, "missing table {table}");
        }
        // P-10: the dead `settings` table is gone.
        let settings: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='settings'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(settings, 0);
        // P-8: writers wait instead of failing instantly on a lock.
        let busy_timeout: i64 = conn
            .query_row("PRAGMA busy_timeout", [], |row| row.get(0))
            .unwrap();
        assert_eq!(busy_timeout, 5000);
    }

    #[test]
    fn v1_database_migrates_to_v3_with_backup() {
        let dir = std::env::temp_dir().join("stratus-storage-migrate-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("stratus.db");
        // Build a genuine v1 database by hand: v1 tables only,
        // user_version = 1, one instance row.
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE instances (
                    id TEXT PRIMARY KEY, name TEXT NOT NULL,
                    game_version TEXT NOT NULL, loader_type TEXT,
                    loader_version TEXT, game_directory TEXT NOT NULL UNIQUE,
                    config_json TEXT NOT NULL, created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL);
                 CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL, updated_at TEXT NOT NULL);
                 CREATE TABLE download_jobs (
                    id TEXT PRIMARY KEY, type TEXT NOT NULL, state TEXT NOT NULL,
                    instance_id TEXT, label TEXT, progress_current INTEGER,
                    progress_total INTEGER, progress_unit TEXT, progress_stage TEXT,
                    error_code TEXT, error_message TEXT,
                    created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
                 PRAGMA user_version = 1;",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO instances (id, name, game_version, game_directory, config_json, created_at, updated_at)
                 VALUES ('00000000-0000-0000-0000-000000000001', 'Vanilla 1.21.1', '1.21.1', '/tmp/x', '{}', '2026-12-05T00:00:00Z', '2026-12-05T00:00:00Z')",
                [],
            )
            .unwrap();
        }
        let conn = open(&path).unwrap();
        let version: u32 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, 3);
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='installed_files'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
        // The v1 instance row survived the migration.
        let name: String = conn
            .query_row(
                "SELECT name FROM instances WHERE id='00000000-0000-0000-0000-000000000001'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(name, "Vanilla 1.21.1");
        drop(conn);
        // The backup is a v1 database.
        let backup = dir.join("stratus.db.v1.bak");
        assert!(backup.exists());
        let backup_conn = Connection::open(&backup).unwrap();
        let backup_version: u32 = backup_conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(backup_version, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn v2_database_migrates_to_v3_dropping_settings() {
        let dir = std::env::temp_dir().join("stratus-storage-migrate-v2-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("stratus.db");
        // Build a genuine v2 database by hand: v2 tables
        // (including the dead `settings` table) + one instance
        // row and one settings row.
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE instances (
                    id TEXT PRIMARY KEY, name TEXT NOT NULL,
                    game_version TEXT NOT NULL, loader_type TEXT,
                    loader_version TEXT, game_directory TEXT NOT NULL UNIQUE,
                    config_json TEXT NOT NULL, created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL);
                 CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL, updated_at TEXT NOT NULL);
                 CREATE TABLE download_jobs (
                    id TEXT PRIMARY KEY, type TEXT NOT NULL, state TEXT NOT NULL,
                    instance_id TEXT, label TEXT, progress_current INTEGER,
                    progress_total INTEGER, progress_unit TEXT, progress_stage TEXT,
                    error_code TEXT, error_message TEXT,
                    created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
                 CREATE TABLE installed_files (
                    id INTEGER PRIMARY KEY AUTOINCREMENT, instance_id TEXT NOT NULL,
                    kind TEXT NOT NULL, relative_path TEXT NOT NULL, sha1 TEXT,
                    size INTEGER, installed_at TEXT NOT NULL,
                    UNIQUE(instance_id, kind, relative_path));
                 PRAGMA user_version = 2;",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO instances (id, name, game_version, game_directory, config_json, created_at, updated_at)
                 VALUES ('00000000-0000-0000-0000-000000000002', 'Vanilla 1.21.1', '1.21.1', '/tmp/y', '{}', '2026-12-05T00:00:00Z', '2026-12-05T00:00:00Z')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO settings (key, value, updated_at) VALUES ('dead', 'row', '2026-12-05T00:00:00Z')",
                [],
            )
            .unwrap();
        }
        let conn = open(&path).unwrap();
        let version: u32 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, 3);
        // The instance row survived; the settings table is gone.
        let name: String = conn
            .query_row(
                "SELECT name FROM instances WHERE id='00000000-0000-0000-0000-000000000002'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(name, "Vanilla 1.21.1");
        let settings: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='settings'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(settings, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn installed_files_round_trip() {
        use crate::installed_files as files;
        let conn = open_in_memory().unwrap();
        let id = uuid::Uuid::new_v4();
        files::record_all(
            &conn,
            &id,
            &[
                InstalledFile::new(
                    id,
                    "client_jar",
                    "versions/1.21.1/1.21.1.jar",
                    Some("a".repeat(40)),
                    Some(123),
                ),
                InstalledFile::new(id, "library", "libraries/a/b.jar", None, None),
            ],
        )
        .unwrap();
        let listed = files::list_for_instance(&conn, &id).unwrap();
        assert_eq!(listed.len(), 2);
        // Re-recording replaces the set (re-install).
        files::record_all(
            &conn,
            &id,
            &[InstalledFile::new(
                id,
                "client_jar",
                "versions/1.21.1/1.21.1.jar",
                None,
                None,
            )],
        )
        .unwrap();
        assert_eq!(files::list_for_instance(&conn, &id).unwrap().len(), 1);
        // P-9: an empty re-record clears the rows instead of
        // leaving the stale set behind — and the same holds for
        // the loader/modpack variants.
        files::record_all(&conn, &id, &[]).unwrap();
        assert!(files::list_for_instance(&conn, &id).unwrap().is_empty());
        files::record_all(
            &conn,
            &id,
            &[InstalledFile::new(
                id,
                "loader_library",
                "libraries/a/b.jar",
                None,
                None,
            )],
        )
        .unwrap();
        assert_eq!(files::list_for_instance(&conn, &id).unwrap().len(), 1);
        files::replace_loader_files(&conn, &id, &[]).unwrap();
        assert!(files::list_for_instance(&conn, &id).unwrap().is_empty());
        files::replace_modpack_files(&conn, &id, &[]).unwrap();
        files::delete_for_instance(&conn, &id).unwrap();
        assert!(files::list_for_instance(&conn, &id).unwrap().is_empty());
    }

    #[test]
    fn record_all_tolerates_duplicate_rows() {
        use crate::installed_files as files;
        let conn = open_in_memory().unwrap();
        let id = uuid::Uuid::new_v4();
        // Same (kind, relative_path) twice, as produced by an asset
        // index where two object names share one hash. Before the
        // dedup this failed with:
        // UNIQUE constraint failed: installed_files.instance_id,
        // installed_files.kind, installed_files.relative_path.
        let dup_asset = InstalledFile::new(
            id,
            "asset",
            "assets/objects/aa/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            Some("a".repeat(40)),
            Some(10),
        );
        files::record_all(
            &conn,
            &id,
            &[
                dup_asset.clone(),
                dup_asset.clone(),
                InstalledFile::new(id, "library", "libraries/a/b.jar", None, None),
            ],
        )
        .unwrap();
        let listed = files::list_for_instance(&conn, &id).unwrap();
        assert_eq!(listed.len(), 2);
        assert_eq!(
            listed.iter().filter(|f| f.kind == "asset").count(),
            1,
            "first duplicate kept, second dropped: {listed:?}"
        );
        // Same tolerance in the loader/modpack variants: a profile
        // listing one library twice, or two modpack files resolving
        // to the same path, must not fail the import either.
        let dup_lib = InstalledFile::new(id, "loader_library", "libraries/a/b.jar", None, None);
        files::replace_loader_files(&conn, &id, &[dup_lib.clone(), dup_lib]).unwrap();
        assert_eq!(
            files::list_for_instance(&conn, &id)
                .unwrap()
                .iter()
                .filter(|f| f.kind == "loader_library")
                .count(),
            1
        );
        let dup_mod = InstalledFile::new(id, "modpack_file", "mods/a.jar", None, None);
        files::replace_modpack_files(&conn, &id, &[dup_mod.clone(), dup_mod]).unwrap();
        assert_eq!(
            files::list_for_instance(&conn, &id)
                .unwrap()
                .iter()
                .filter(|f| f.kind == "modpack_file")
                .count(),
            1
        );
    }

    #[test]
    fn opening_twice_reuses_schema() {
        let dir = std::env::temp_dir().join("stratus-storage-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("stratus.db");
        drop(open(&path).unwrap());
        drop(open(&path).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
