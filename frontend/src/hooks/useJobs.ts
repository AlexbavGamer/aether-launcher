import { useCallback, useEffect, useState } from "react";
import { api, invokeErrorMessage, onStratusEvent } from "../services/tauri";
import type { JobDto } from "../types";

export function useJobs() {
  const [jobs, setJobs] = useState<JobDto[]>([]);
  const [error, setError] = useState<string | null>(null);

  const refresh = useCallback(async () => {
    try {
      setJobs(await api.getDownloadJobs());
      setError(null);
    } catch (err) {
      // Outside Tauri (plain browser) the backend is unreachable;
      // treat as "no jobs" instead of breaking the whole shell.
      setError(invokeErrorMessage(err));
      setJobs([]);
    }
  }, []);

  useEffect(() => {
    void refresh();
    const events = [
      "job-created",
      "job-progress",
      // T-2: a stage-only change (set_stage) also refreshes,
      // so the stage shown never lags behind the backend.
      "job-stage-changed",
      "job-completed",
      "job-failed",
      "job-cancelled",
    ];
    const unlistens: Array<() => void> = [];
    for (const event of events) {
      void onStratusEvent(event, () => void refresh()).then((fn) =>
        unlistens.push(fn),
      );
    }
    return () => unlistens.forEach((fn) => fn());
  }, [refresh]);

  const activeCount = jobs.filter(
    (j) =>
      j.state === "queued" || j.state === "running" || j.state === "cancelling",
  ).length;
  return { jobs, activeCount, error, refresh };
}
