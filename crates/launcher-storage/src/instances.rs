use launcher_core::{Instance, LauncherError, Result};
use rusqlite::{Connection, OptionalExtension, params};

/// Row stored in `instances`. `config_json` is the full versioned
/// `Instance` JSON; the other columns are the queryable index.
#[derive(Debug, Clone)]
pub struct InstanceRow {
    pub instance: Instance,
}

fn row_to_instance(row: &rusqlite::Row) -> rusqlite::Result<Instance> {
    let config_json: String = row.get("config_json")?;
    serde_json::from_str(&config_json).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
    })
}

pub fn insert(conn: &Connection, instance: &Instance) -> Result<()> {
    let config_json =
        serde_json::to_string(instance).map_err(|e| LauncherError::Storage(e.to_string()))?;
    let loader_type = instance
        .loader
        .as_ref()
        .map(|l| l.kind.as_str().to_string());
    let loader_version = instance.loader.as_ref().map(|l| l.version.clone());
    conn.execute(
        "INSERT INTO instances
            (id, name, game_version, loader_type, loader_version,
             game_directory, config_json, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            instance.id.to_string(),
            instance.name,
            instance.game_version,
            loader_type,
            loader_version,
            instance.game_directory,
            config_json,
            instance.created_at.to_rfc3339(),
            instance.updated_at.to_rfc3339(),
        ],
    )
    .map_err(|e| LauncherError::Storage(e.to_string()))?;
    Ok(())
}

pub fn update(conn: &Connection, instance: &Instance) -> Result<()> {
    let config_json =
        serde_json::to_string(instance).map_err(|e| LauncherError::Storage(e.to_string()))?;
    let loader_type = instance
        .loader
        .as_ref()
        .map(|l| l.kind.as_str().to_string());
    let loader_version = instance.loader.as_ref().map(|l| l.version.clone());
    let changed = conn
        .execute(
            "UPDATE instances SET name=?2, game_version=?3, loader_type=?4,
             loader_version=?5, game_directory=?6, config_json=?7, updated_at=?8
             WHERE id=?1",
            params![
                instance.id.to_string(),
                instance.name,
                instance.game_version,
                loader_type,
                loader_version,
                instance.game_directory,
                config_json,
                instance.updated_at.to_rfc3339(),
            ],
        )
        .map_err(|e| LauncherError::Storage(e.to_string()))?;
    if changed == 0 {
        return Err(LauncherError::InstanceNotFound(instance.id.to_string()));
    }
    Ok(())
}

pub fn delete(conn: &Connection, id: &str) -> Result<()> {
    let changed = conn
        .execute("DELETE FROM instances WHERE id = ?1", params![id])
        .map_err(|e| LauncherError::Storage(e.to_string()))?;
    if changed == 0 {
        return Err(LauncherError::InstanceNotFound(id.to_string()));
    }
    Ok(())
}

pub fn get(conn: &Connection, id: &str) -> Result<Option<Instance>> {
    let result = conn
        .query_row(
            "SELECT config_json FROM instances WHERE id = ?1",
            params![id],
            row_to_instance,
        )
        .optional()
        .map_err(|e| LauncherError::Storage(e.to_string()))?;
    Ok(result)
}

pub fn list(conn: &Connection) -> Result<Vec<Instance>> {
    let mut stmt = conn
        .prepare("SELECT config_json FROM instances ORDER BY name COLLATE NOCASE ASC")
        .map_err(|e| LauncherError::Storage(e.to_string()))?;
    let rows = stmt
        .query_map([], row_to_instance)
        .map_err(|e| LauncherError::Storage(e.to_string()))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| LauncherError::Storage(e.to_string()))?);
    }
    Ok(out)
}
