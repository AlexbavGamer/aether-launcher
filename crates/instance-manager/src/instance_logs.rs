//! Log files the game writes for one instance.
//!
//! The game writes its logs to `<game-dir>/logs/` (`latest.log`,
//! `debug.log`, rotated `*.log.gz`) and crash reports to
//! `<game-dir>/crash-reports/`. This module only READS those
//! files — the game owns them, so Stratus never writes or deletes
//! them. It reuses the tail/export/validation helpers in
//! `launcher_core::crash_log` (bare file name only; the resolved
//! path must stay inside the directory it was listed from), so a
//! crafted file name can never read a file outside the
//! instance's game directory. Log content is never executed.

use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use chrono::{DateTime, Utc};
use launcher_core::crash_log::LauncherLogContent;
use launcher_core::{LauncherError, Result};
use uuid::Uuid;

use crate::instance_manager::InstanceManager;
use crate::layout::SharedLayout;

/// Where an instance log file lives inside the game dir. The
/// frontend sends this as a plain string (`"game"` or
/// `"crash-report"`); it is never a path, so it cannot escape
/// the game directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstanceLogSource {
    /// `<game-dir>/logs/` (`latest.log`, `debug.log`, rotated).
    Game,
    /// `<game-dir>/crash-reports/`.
    CrashReport,
}

impl InstanceLogSource {
    /// Parse the frontend's `source` string (`"game"` or
    /// `"crash-report"`). Anything else is rejected — the
    /// value only ever picks one of the two directories.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "game" => Some(Self::Game),
            "crash-report" => Some(Self::CrashReport),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Game => "game",
            Self::CrashReport => "crash-report",
        }
    }

    fn dir_name(&self) -> &'static str {
        match self {
            Self::Game => "logs",
            Self::CrashReport => "crash-reports",
        }
    }
}

/// One log file of an instance, for the Logs page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstanceLogFile {
    pub name: String,
    pub size_bytes: u64,
    pub modified_at: DateTime<Utc>,
    pub source: InstanceLogSource,
}

impl InstanceManager {
    /// Log files of an instance: the game logs first
    /// (`latest.log`, `debug.log`, then newest first) and the
    /// crash reports after (newest first). An instance that
    /// never ran has no files and returns an empty list.
    pub fn list_instance_logs(&self, id: Uuid) -> Result<Vec<InstanceLogFile>> {
        let instance = self.get_instance(id)?;
        let game_dir = SharedLayout::game_dir(&instance);
        list_instance_logs(&game_dir)
    }

    /// The tail of one instance log file (same 2 MiB cap and
    /// line-boundary rule as the launcher logs).
    pub fn read_instance_log(
        &self,
        id: Uuid,
        source: InstanceLogSource,
        name: &str,
        max_bytes: u64,
    ) -> Result<LauncherLogContent> {
        let instance = self.get_instance(id)?;
        let dir = SharedLayout::game_dir(&instance).join(source.dir_name());
        launcher_core::crash_log::read_launcher_log_tail(&dir, name, max_bytes)
    }

    /// Copy one instance log file to a user-chosen destination
    /// (the Export button: raw bytes, the exact file).
    pub fn export_instance_log(
        &self,
        id: Uuid,
        source: InstanceLogSource,
        name: &str,
        output_path: &Path,
    ) -> Result<PathBuf> {
        let instance = self.get_instance(id)?;
        let dir = SharedLayout::game_dir(&instance).join(source.dir_name());
        launcher_core::crash_log::export_launcher_log(&dir, name, output_path)
    }

    /// The `<game-dir>/logs/` directory, creating it when the
    /// instance never ran so the file manager has a folder to
    /// open.
    pub fn instance_logs_dir(&self, id: Uuid) -> Result<PathBuf> {
        let instance = self.get_instance(id)?;
        let dir = SharedLayout::game_dir(&instance).join("logs");
        std::fs::create_dir_all(&dir).map_err(|err| {
            LauncherError::Io(format!("could not create instance logs directory: {err}"))
        })?;
        Ok(dir)
    }
}

/// List the log files in `<game-dir>/logs/` and
/// `<game-dir>/crash-reports/`. A missing directory is an empty
/// list, not an error — the instance may never have run.
pub fn list_instance_logs(game_dir: &Path) -> Result<Vec<InstanceLogFile>> {
    let mut files = Vec::new();
    collect_dir(&game_dir.join("logs"), InstanceLogSource::Game, &mut files)?;
    collect_dir(
        &game_dir.join("crash-reports"),
        InstanceLogSource::CrashReport,
        &mut files,
    )?;
    files.sort_by(|a, b| {
        // Game logs before crash reports; inside `logs/`,
        // `latest.log` first, `debug.log` second, the rest by
        // recency; crash reports by recency.
        match (a.source, b.source) {
            (InstanceLogSource::Game, InstanceLogSource::CrashReport) => std::cmp::Ordering::Less,
            (InstanceLogSource::CrashReport, InstanceLogSource::Game) => {
                std::cmp::Ordering::Greater
            }
            (InstanceLogSource::Game, InstanceLogSource::Game) => {
                let rank = |name: &str| match name {
                    "latest.log" => 0,
                    "debug.log" => 1,
                    _ => 2,
                };
                rank(a.name.as_str())
                    .cmp(&rank(b.name.as_str()))
                    .then_with(|| {
                        b.modified_at
                            .cmp(&a.modified_at)
                            .then_with(|| a.name.cmp(&b.name))
                    })
            }
            (InstanceLogSource::CrashReport, InstanceLogSource::CrashReport) => b
                .modified_at
                .cmp(&a.modified_at)
                .then_with(|| a.name.cmp(&b.name)),
        }
    });
    Ok(files)
}

fn collect_dir(
    dir: &Path,
    source: InstanceLogSource,
    out: &mut Vec<InstanceLogFile>,
) -> Result<()> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err.into()),
    };
    for entry in entries {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if !file_type.is_file() {
            continue;
        }
        let metadata = entry.metadata()?;
        let modified_at = metadata
            .modified()
            .map(DateTime::<Utc>::from)
            .unwrap_or(DateTime::<Utc>::from(UNIX_EPOCH));
        out.push(InstanceLogFile {
            name: entry.file_name().to_string_lossy().to_string(),
            size_bytes: metadata.len(),
            modified_at,
            source,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("stratus-instance-logs-test-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_log(dir: &Path, rel: &str, bytes: &[u8]) {
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&path, bytes).unwrap();
    }

    #[test]
    fn lists_game_logs_latest_first_then_crash_reports() {
        let dir = tmp_dir("order");
        // Write oldest first so mtimes order the rotated logs
        // (a small sleep between writes keeps the order stable
        // on filesystems with coarse timestamp granularity).
        write_log(&dir, "logs/2026-12-01-1.log.gz", b"old");
        std::thread::sleep(std::time::Duration::from_millis(15));
        write_log(&dir, "logs/2026-12-05-1.log.gz", b"new");
        std::thread::sleep(std::time::Duration::from_millis(15));
        write_log(&dir, "logs/debug.log", b"debug");
        std::thread::sleep(std::time::Duration::from_millis(15));
        write_log(&dir, "logs/latest.log", b"latest");
        std::thread::sleep(std::time::Duration::from_millis(15));
        write_log(&dir, "crash-reports/crash-2026-12-05.txt", b"crash");

        let files = list_instance_logs(&dir).unwrap();
        let names: Vec<&str> = files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "latest.log",
                "debug.log",
                "2026-12-05-1.log.gz",
                "2026-12-01-1.log.gz",
                "crash-2026-12-05.txt",
            ]
        );
        assert_eq!(files[0].source, InstanceLogSource::Game);
        assert_eq!(files[4].source, InstanceLogSource::CrashReport);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_log_dirs_are_an_empty_list() {
        let dir = tmp_dir("missing");
        assert_eq!(list_instance_logs(&dir).unwrap(), Vec::new());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn subdirectories_are_skipped() {
        let dir = tmp_dir("subdir");
        write_log(&dir, "logs/latest.log", b"latest");
        std::fs::create_dir_all(dir.join("logs/nested")).unwrap();
        let files = list_instance_logs(&dir).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].name, "latest.log");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn traversal_names_are_rejected() {
        let dir = tmp_dir("traversal");
        write_log(&dir, "logs/latest.log", b"latest");
        let game = InstanceLogSource::Game;
        let logs_dir = dir.join("logs");
        // A `..` that would escape the logs directory, a
        // separator, and a name that is not a bare file name.
        for bad in [
            "../instance.json",
            "..\\instance.json",
            "sub/latest.log",
            "..",
            "",
        ] {
            assert!(
                launcher_core::crash_log::read_launcher_log_tail(&logs_dir, bad, 1024).is_err(),
                "{bad} should be rejected"
            );
        }
        // And the plain name still reads fine.
        let content =
            launcher_core::crash_log::read_launcher_log_tail(&logs_dir, "latest.log", 1024)
                .unwrap();
        assert_eq!(content.content, "latest");
        let _ = game;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_tail_and_export_round_trip() {
        let dir = tmp_dir("roundtrip");
        let body = (0..50).map(|i| format!("line {i}\n")).collect::<String>();
        write_log(&dir, "logs/latest.log", body.as_bytes());
        let logs_dir = dir.join("logs");
        let tail =
            launcher_core::crash_log::read_launcher_log_tail(&logs_dir, "latest.log", 64).unwrap();
        assert!(tail.truncated);
        assert!(tail.content.ends_with("line 49\n"));
        assert!(!tail.content.contains("line 0\n"));
        let out = dir.join("exported.log");
        launcher_core::crash_log::export_launcher_log(&logs_dir, "latest.log", &out).unwrap();
        assert_eq!(std::fs::read(&out).unwrap(), body.as_bytes());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
