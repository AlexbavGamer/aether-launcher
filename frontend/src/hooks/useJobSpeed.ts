import { useEffect, useRef, useState } from "react";
import type { JobDto } from "../types";

/**
 * Download speed (bytes/s) and ETA (seconds) estimated from the
 * progress samples the backend reports. The backend reports no
 * speed; this is only an estimate, computed the same way the
 * bottom download bar does it. Both are `null` when the job has
 * no byte progress to measure (or is not running anymore).
 */
export function useJobSpeed(job: JobDto): {
  speed: number | null;
  etaSeconds: number | null;
} {
  const [speed, setSpeed] = useState<number | null>(null);
  const lastSample = useRef<{
    jobId: string;
    current: number;
    at: number;
  } | null>(null);

  useEffect(() => {
    if (job.progress_unit !== "bytes" || job.progress_current == null) {
      setSpeed(null);
      lastSample.current = null;
      return;
    }
    const now = Date.now();
    const prev = lastSample.current;
    if (
      prev &&
      prev.jobId === job.id &&
      now > prev.at &&
      job.progress_current > prev.current
    ) {
      setSpeed(
        ((job.progress_current - prev.current) / (now - prev.at)) * 1000,
      );
    } else if (!prev || prev.jobId !== job.id) {
      setSpeed(null);
    }
    lastSample.current = {
      jobId: job.id,
      current: job.progress_current,
      at: now,
    };
  }, [job]);

  const etaSeconds =
    speed !== null &&
    speed > 0 &&
    job.progress_total != null &&
    job.progress_current != null
      ? Math.max(
          0,
          Math.round((job.progress_total - job.progress_current) / speed),
        )
      : null;
  return { speed, etaSeconds };
}

/** Human-readable ETA, e.g. `~3 min restantes`. */
export function formatEta(seconds: number): string {
  if (seconds < 60) return `~${seconds} s restantes`;
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `~${minutes} min restantes`;
  const hours = Math.floor(minutes / 60);
  return `~${hours} h ${minutes % 60} min restantes`;
}
