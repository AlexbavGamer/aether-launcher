import { useState } from "react";
import { api, invokeErrorMessage } from "../../services/tauri";
import type { JobDto } from "../../types";
import { Button } from "../common/Button";
import { ProgressBar } from "../common/ProgressBar";
import { formatBytes } from "./DownloadBar";
import { formatEta, useJobSpeed } from "../../hooks/useJobSpeed";
import { useTranslation } from "../../i18n";

const STATE_LABEL_KEY: Record<string, string> = {
  queued: "jobs.state_queued",
  running: "jobs.state_running",
  cancelling: "jobs.state_cancelling",
  completed: "jobs.state_completed",
  failed: "jobs.state_failed",
  cancelled: "jobs.state_cancelled",
};

const STATE_BADGE: Record<string, string> = {
  completed: "success",
  failed: "error",
  cancelled: "warning",
};

export function DownloadCard({
  job,
  onChanged,
}: {
  job: JobDto;
  onChanged: () => void;
}) {
  const { t } = useTranslation();
  const cancellable = job.state === "queued" || job.state === "running";
  const { speed, etaSeconds } = useJobSpeed(job);
  const stateKey = STATE_LABEL_KEY[job.state];
  const [cancelError, setCancelError] = useState<string | null>(null);
  return (
    <article className="card">
      <h2>{job.label ?? job.job_type}</h2>
      <p>
        <span className={`badge ${STATE_BADGE[job.state] ?? ""}`}>
          {stateKey ? t(stateKey) : job.state}
        </span>{" "}
        {job.stage ? `· ${job.stage}` : ""}
      </p>
      <div style={{ margin: "12px 0" }}>
        <ProgressBar percent={job.progress_percent ?? null} />
      </div>
      {job.progress_unit === "bytes" && job.progress_current != null && (
        <p>
          {formatBytes(job.progress_current)}
          {job.progress_total != null && ` / ${formatBytes(job.progress_total)}`}
        </p>
      )}
      {cancellable && speed !== null && (
        <p>
          {formatBytes(Math.round(speed))}/s
          {etaSeconds !== null && ` · ${formatEta(etaSeconds)}`}
        </p>
      )}
      {job.progress_unit != null &&
        job.progress_unit !== "bytes" &&
        job.progress_current != null && (
          <p>
            {job.progress_current}
            {job.progress_total != null && ` / ${job.progress_total}`}{" "}
            {job.progress_unit}
          </p>
        )}
      {job.error_message && (
        <p style={{ color: "var(--error)" }}>
          {job.error_code ? `${job.error_code}: ` : ""}
          {job.error_message}
        </p>
      )}
      <p>
        {t("jobs.created_at", { date: new Date(job.created_at).toLocaleString() })}
      </p>
      {cancelError && (
        <p style={{ color: "var(--error)" }}>
          {t("jobs.cancel_error", { error: cancelError })}
        </p>
      )}
      {cancellable && (
        <div className="toolbar">
          <Button
            size="small"
            onClick={() =>
              api
                .cancelJob(job.id)
                .then(onChanged)
                .catch((err: unknown) => setCancelError(invokeErrorMessage(err)))
            }
          >
            {t("jobs.cancel")}
          </Button>
        </div>
      )}
    </article>
  );
}
