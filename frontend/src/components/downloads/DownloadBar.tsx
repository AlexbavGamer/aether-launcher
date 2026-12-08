import { useEffect, useRef, useState } from "react";
import { Download, X } from "lucide-react";
import { api } from "../../services/tauri";
import type { JobDto } from "../../types";
import { ProgressBar } from "../common/ProgressBar";
import { useTranslation } from "../../i18n";

/**
 * Bottom download bar (mockup). Rendered ONLY when there is a real
 * active job (queued/running). Progress, label and stage come from
 * the job; the X cancels the job — there is no pause in Phase 1,
 * so no fake pause button is shown.
 *
 * U-2: the bar shows the first active job's bytes
 * (`downloaded / total`) and a speed estimated from the progress
 * samples the backend reports; the other active jobs are counted
 * (`+N jobs`) instead of being silently hidden.
 */
export function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  const units = ["KB", "MB", "GB", "TB"];
  let value = bytes / 1024;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value.toFixed(1)} ${units[unit]}`;
}

export function DownloadBar({
  jobs,
  onChanged,
}: {
  jobs: JobDto[];
  onChanged: () => void;
}) {
  const { t } = useTranslation();
  const active = jobs.filter((j) => j.state === "queued" || j.state === "running");
  const job = active[0];
  const [speed, setSpeed] = useState<number | null>(null);
  const lastSample = useRef<{ jobId: string; current: number; at: number } | null>(null);

  // Speed from consecutive progress samples of the same job.
  // The backend reports no speed; this is only an estimate from
  // what it does report, and resets when the job changes.
  useEffect(() => {
    if (!job || job.progress_unit !== "bytes" || job.progress_current == null) {
      setSpeed(null);
      lastSample.current = null;
      return;
    }
    const now = Date.now();
    const prev = lastSample.current;
    if (prev && prev.jobId === job.id && now > prev.at && job.progress_current > prev.current) {
      setSpeed(((job.progress_current - prev.current) / (now - prev.at)) * 1000);
    } else if (!prev || prev.jobId !== job.id) {
      setSpeed(null);
    }
    lastSample.current = { jobId: job.id, current: job.progress_current, at: now };
  }, [job]);

  if (active.length === 0 || !job) return null;

  const hasBytes =
    job.progress_unit === "bytes" && job.progress_current != null;
  const stats = [
    hasBytes
      ? `${formatBytes(job.progress_current as number)}${job.progress_total != null ? ` / ${formatBytes(job.progress_total)}` : ""}`
      : null,
    speed !== null ? `${formatBytes(Math.round(speed))}/s` : null,
    job.stage ?? null,
    active.length > 1
      ? t("jobs.more_jobs", { count: active.length - 1 })
      : null,
  ]
    .filter((part) => part !== null && part !== "")
    .join(" · ");

  return (
    <div className="download-bar" role="status">
      <Download size={16} />
      <span className="download-label">
        {t("jobs.downloading", { label: job.label ?? job.job_type })}
      </span>
      <ProgressBar percent={job.progress_percent ?? null} />
      <span className="download-stats">{stats}</span>
      <button
        type="button"
        aria-label={t("jobs.cancel_download_aria")}
        onClick={() =>
          void api
            .cancelJob(job.id)
            .then(onChanged)
            .catch(() => {
              // The job already finished (or is gone): the job
              // list refreshes through events anyway.
            })
        }
      >
        <X size={16} />
      </button>
    </div>
  );
}
