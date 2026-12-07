use launcher_core::{Job, JobError, JobProgress, JobState, JobType, LauncherError, Result};
use rusqlite::{Connection, OptionalExtension, params};

/// Row stored in `download_jobs`. Kept separate from `Job` so the
/// storage shape can evolve without changing the domain type.
#[derive(Debug, Clone)]
pub struct JobRow {
    pub job: Job,
}

fn row_to_job(row: &rusqlite::Row) -> rusqlite::Result<Job> {
    let kind_str: String = row.get("type")?;
    let state_str: String = row.get("state")?;
    // P-6: every `JobType` the app can persist must map back,
    // and an unknown value is an error, never a silent
    // relabelling (a job stored as `install_loader` used to
    // come back as `download`).
    let kind = JobType::parse(&kind_str).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            1,
            rusqlite::types::Type::Text,
            Box::new(LauncherError::Storage(format!(
                "unknown job type in database: {kind_str}"
            ))),
        )
    })?;
    let state = JobState::parse(&state_str).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            2,
            rusqlite::types::Type::Text,
            Box::new(LauncherError::Storage(format!(
                "unknown job state in database: {state_str}"
            ))),
        )
    })?;
    let id: String = row.get("id")?;
    let instance_id: Option<String> = row.get("instance_id")?;
    let progress_current: Option<i64> = row.get("progress_current")?;
    let progress_total: Option<i64> = row.get("progress_total")?;
    let progress_unit: Option<String> = row.get("progress_unit")?;
    let progress_stage: Option<String> = row.get("progress_stage")?;
    let error_code: Option<String> = row.get("error_code")?;
    let error_message: Option<String> = row.get("error_message")?;
    let created_at: String = row.get("created_at")?;
    let updated_at: String = row.get("updated_at")?;
    let label: Option<String> = row.get("label")?;

    let parse_time = |s: &str| {
        chrono::DateTime::parse_from_rfc3339(s)
            .map(|dt| dt.with_timezone(&chrono::Utc))
            .unwrap_or_else(|_| chrono::Utc::now())
    };
    let parse_uuid = |s: &str| uuid::Uuid::parse_str(s).unwrap_or_else(|_| uuid::Uuid::nil());

    Ok(Job {
        id: parse_uuid(&id),
        kind,
        state,
        instance_id: instance_id.as_deref().map(parse_uuid),
        label,
        progress: progress_current.map(|current| JobProgress {
            current: current.max(0) as u64,
            total: progress_total.map(|t| t.max(0) as u64),
            unit: progress_unit,
            stage: progress_stage,
        }),
        error: match (error_code, error_message) {
            (Some(code), Some(message)) => Some(JobError { code, message }),
            (Some(code), None) => Some(JobError {
                code,
                message: String::new(),
            }),
            _ => None,
        },
        created_at: parse_time(&created_at),
        updated_at: parse_time(&updated_at),
    })
}

pub fn insert(conn: &Connection, job: &Job) -> Result<()> {
    conn.execute(
        "INSERT INTO download_jobs
            (id, type, state, instance_id, label,
             progress_current, progress_total, progress_unit, progress_stage,
             error_code, error_message, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        params![
            job.id.to_string(),
            job.kind.as_str(),
            state_str(job.state),
            job.instance_id.map(|id| id.to_string()),
            job.label,
            job.progress.as_ref().map(|p| p.current as i64),
            job.progress
                .as_ref()
                .and_then(|p| p.total.map(|t| t as i64)),
            job.progress.as_ref().and_then(|p| p.unit.clone()),
            job.progress.as_ref().and_then(|p| p.stage.clone()),
            job.error.as_ref().map(|e| e.code.clone()),
            job.error.as_ref().map(|e| e.message.clone()),
            job.created_at.to_rfc3339(),
            job.updated_at.to_rfc3339(),
        ],
    )
    .map_err(|e| LauncherError::Storage(e.to_string()))?;
    Ok(())
}

pub fn update(conn: &Connection, job: &Job) -> Result<()> {
    let changed = conn
        .execute(
            "UPDATE download_jobs SET state=?2, label=?3,
             progress_current=?4, progress_total=?5, progress_unit=?6,
             progress_stage=?7, error_code=?8, error_message=?9,
             updated_at=?10 WHERE id=?1",
            params![
                job.id.to_string(),
                state_str(job.state),
                job.label,
                job.progress.as_ref().map(|p| p.current as i64),
                job.progress
                    .as_ref()
                    .and_then(|p| p.total.map(|t| t as i64)),
                job.progress.as_ref().and_then(|p| p.unit.clone()),
                job.progress.as_ref().and_then(|p| p.stage.clone()),
                job.error.as_ref().map(|e| e.code.clone()),
                job.error.as_ref().map(|e| e.message.clone()),
                job.updated_at.to_rfc3339(),
            ],
        )
        .map_err(|e| LauncherError::Storage(e.to_string()))?;
    if changed == 0 {
        return Err(LauncherError::JobNotFound(job.id.to_string()));
    }
    Ok(())
}

pub fn get(conn: &Connection, id: &str) -> Result<Option<Job>> {
    let result = conn
        .query_row(
            "SELECT id, type, state, instance_id, label, progress_current,
             progress_total, progress_unit, progress_stage, error_code,
             error_message, created_at, updated_at FROM download_jobs WHERE id = ?1",
            params![id],
            row_to_job,
        )
        .optional()
        .map_err(|e| LauncherError::Storage(e.to_string()))?;
    Ok(result)
}

pub fn list(conn: &Connection) -> Result<Vec<Job>> {
    let mut stmt = conn
        .prepare(
            "SELECT id, type, state, instance_id, label, progress_current,
             progress_total, progress_unit, progress_stage, error_code,
             error_message, created_at, updated_at
             FROM download_jobs ORDER BY created_at DESC",
        )
        .map_err(|e| LauncherError::Storage(e.to_string()))?;
    let rows = stmt
        .query_map([], row_to_job)
        .map_err(|e| LauncherError::Storage(e.to_string()))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| LauncherError::Storage(e.to_string()))?);
    }
    Ok(out)
}

fn state_str(state: JobState) -> &'static str {
    match state {
        JobState::Queued => "queued",
        JobState::Running => "running",
        JobState::Cancelling => "cancelling",
        JobState::Completed => "completed",
        JobState::Failed => "failed",
        JobState::Cancelled => "cancelled",
    }
}

/// Delete every job in a terminal state (completed, failed,
/// cancelled). Active jobs are never touched — the Downloads
/// page's "clear finished" button uses this so the history can
/// be tidied without cancelling anything in flight.
/// Returns how many rows were removed.
pub fn delete_finished(conn: &Connection) -> Result<usize> {
    let deleted = conn
        .execute(
            "DELETE FROM download_jobs WHERE state IN (?1, ?2, ?3)",
            params![
                state_str(JobState::Completed),
                state_str(JobState::Failed),
                state_str(JobState::Cancelled),
            ],
        )
        .map_err(|e| LauncherError::Storage(e.to_string()))?;
    Ok(deleted)
}

/// Delete every job recorded for an instance, except the one
/// doing the deleting (P-4: deleting an instance drops its
/// history; the in-flight `DeleteInstance` job itself must
/// survive so it can be completed normally afterwards).
pub fn delete_for_instance_except(
    conn: &Connection,
    instance_id: &uuid::Uuid,
    except_job_id: &uuid::Uuid,
) -> Result<()> {
    conn.execute(
        "DELETE FROM download_jobs WHERE instance_id = ?1 AND id != ?2",
        params![instance_id.to_string(), except_job_id.to_string()],
    )
    .map_err(|e| LauncherError::Storage(e.to_string()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use launcher_core::Job;

    #[test]
    fn job_type_round_trips_for_all_seven_types() {
        let conn = crate::open_in_memory().unwrap();
        let kinds = [
            JobType::CreateInstance,
            JobType::DeleteInstance,
            JobType::InstallGame,
            JobType::InstallLoader,
            JobType::InstallModpack,
            JobType::Download,
            JobType::Launch,
        ];
        let mut ids = Vec::new();
        for kind in kinds {
            let job = Job::new(kind, Some(uuid::Uuid::new_v4()), None);
            ids.push((job.id, kind));
            insert(&conn, &job).unwrap();
        }
        let listed = list(&conn).unwrap();
        assert_eq!(listed.len(), kinds.len());
        for (id, kind) in ids {
            let found = listed.iter().find(|j| j.id == id).unwrap();
            assert_eq!(found.kind, kind, "job {id} changed type on reload");
        }
    }

    #[test]
    fn unknown_job_type_or_state_is_an_error_not_a_relabel() {
        let conn = crate::open_in_memory().unwrap();
        let job = Job::new(JobType::Download, None, None);
        insert(&conn, &job).unwrap();
        conn.execute(
            "UPDATE download_jobs SET type = 'teleport' WHERE id = ?1",
            params![job.id.to_string()],
        )
        .unwrap();
        assert!(get(&conn, &job.id.to_string()).is_err());
        conn.execute(
            "UPDATE download_jobs SET type = 'download', state = 'levitating' WHERE id = ?1",
            params![job.id.to_string()],
        )
        .unwrap();
        assert!(get(&conn, &job.id.to_string()).is_err());
    }

    #[test]
    fn delete_finished_removes_only_terminal_jobs() {
        let conn = crate::open_in_memory().unwrap();
        let mut done = Job::new(JobType::Download, None, None);
        done.state = JobState::Completed;
        let mut failed = Job::new(JobType::Download, None, None);
        failed.state = JobState::Failed;
        let mut cancelled = Job::new(JobType::Download, None, None);
        cancelled.state = JobState::Cancelled;
        let mut running = Job::new(JobType::Download, None, None);
        running.state = JobState::Running;
        let queued = Job::new(JobType::Download, None, None);
        for job in [&done, &failed, &cancelled, &running, &queued] {
            insert(&conn, job).unwrap();
        }
        assert_eq!(delete_finished(&conn).unwrap(), 3);
        let listed = list(&conn).unwrap();
        assert_eq!(listed.len(), 2);
        assert!(listed.iter().all(|j| !j.state.is_terminal()));
        // Nothing left to delete the second time.
        assert_eq!(delete_finished(&conn).unwrap(), 0);
    }

    #[test]
    fn delete_for_instance_except_keeps_the_delete_job() {
        let conn = crate::open_in_memory().unwrap();
        let instance_id = uuid::Uuid::new_v4();
        let keep = Job::new(JobType::DeleteInstance, Some(instance_id), None);
        let drop = Job::new(JobType::InstallGame, Some(instance_id), None);
        let other = Job::new(JobType::Download, Some(uuid::Uuid::new_v4()), None);
        insert(&conn, &keep).unwrap();
        insert(&conn, &drop).unwrap();
        insert(&conn, &other).unwrap();
        delete_for_instance_except(&conn, &instance_id, &keep.id).unwrap();
        let listed = list(&conn).unwrap();
        assert_eq!(listed.len(), 2);
        assert!(listed.iter().any(|j| j.id == keep.id));
        assert!(listed.iter().any(|j| j.id == other.id));
    }
}
