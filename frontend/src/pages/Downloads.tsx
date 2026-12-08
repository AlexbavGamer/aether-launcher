import { useCallback, useEffect, useState } from "react";
import { api, invokeErrorMessage, onStratusEvent } from "../services/tauri";
import { useTranslation } from "../i18n";
import type { JobDto } from "../types";
import { Button } from "../components/common/Button";
import { DownloadCard } from "../components/downloads/DownloadCard";

export function Downloads() {
  const { t } = useTranslation();
  const [jobs, setJobs] = useState<JobDto[]>([]);
  const [status, setStatus] = useState<"loading" | "ready" | "error" | "empty">("loading");
  const [error, setError] = useState<string | null>(null);
  const [filter, setFilter] = useState<"all" | "active" | "done">("all");
  const [clearError, setClearError] = useState<string | null>(null);
  const [clearBusy, setClearBusy] = useState(false);

  const counts = {
    all: jobs.length,
    active: jobs.filter(
      (j) => j.state === "queued" || j.state === "running" || j.state === "cancelling",
    ).length,
    done: jobs.filter(
      (j) =>
        j.state === "completed" ||
        j.state === "failed" ||
        j.state === "cancelled",
    ).length,
  };
  const visibleJobs = jobs.filter((job) => {
    if (filter === "active")
      return (
        job.state === "queued" ||
        job.state === "running" ||
        job.state === "cancelling"
      );
    if (filter === "done")
      return (
        job.state === "completed" ||
        job.state === "failed" ||
        job.state === "cancelled"
      );
    return true;
  });

  // `silent` is for event-driven refreshes (job-progress fires
  // often): they update the list without flashing the loading
  // skeletons. Initial load and the manual Refresh button use
  // the visible loading state.
  const refresh = useCallback(async (silent = false) => {
    if (!silent) setStatus("loading");
    try {
      const data = await api.getDownloadJobs();
      setJobs(data);
      setStatus(data.length === 0 ? "empty" : "ready");
    } catch (err) {
      setError(invokeErrorMessage(err));
      setStatus("error");
    }
  }, []);

  useEffect(() => {
    void refresh();
    const events = ["job-created", "job-progress", "job-stage-changed", "job-completed", "job-failed", "job-cancelled"];
    const unlistens: Array<() => void> = [];
    for (const event of events) {
      void onStratusEvent(event, () => void refresh(true)).then((fn) => unlistens.push(fn));
    }
    return () => unlistens.forEach((fn) => fn());
  }, [refresh]);

  // Limpeza: remove os jobs terminados (concluídos, com falha
  // ou cancelados) do histórico. Jobs ativos nunca são tocados.
  async function handleClearFinished() {
    if (counts.done === 0 || clearBusy) return;
    setClearBusy(true);
    setClearError(null);
    try {
      await api.clearFinishedJobs();
      await refresh();
    } catch (err) {
      setClearError(invokeErrorMessage(err));
    } finally {
      setClearBusy(false);
    }
  }

  return (
    <div>
      <p>{t("downloads.title")}</p>
      <div className="toolbar">
        <div
          className="filter-tabs"
          role="group"
          aria-label={t("downloads.filter_label")}
        >
          {(
            [
              ["all", t("downloads.filter_all")],
              ["active", t("downloads.filter_active")],
              ["done", t("downloads.filter_done")],
            ] as const
          ).map(([value, label]) => (
            <button
              key={value}
              type="button"
              className={`btn btn-small${filter === value ? " filter-tab-active" : ""}`}
              aria-pressed={filter === value}
              onClick={() => setFilter(value)}
            >
              {label} ({counts[value]})
            </button>
          ))}
        </div>
        <Button onClick={() => void refresh()}>{t("downloads.refresh")}</Button>
        <Button
          onClick={() => void handleClearFinished()}
          disabled={counts.done === 0 || clearBusy}
          title={t("downloads.clear_finished_title")}
        >
          {t("downloads.clear_finished")} ({counts.done})
        </Button>
      </div>
      {clearError && (
        <div className="card state-box error" role="alert">
          {t("downloads.clear_error", { error: clearError })}
        </div>
      )}
      {status === "loading" && (
        <div className="grid" aria-label={t("downloads.loading_jobs_label")}>
          {Array.from({ length: 3 }).map((_, i) => (
            <div key={i} className="card skeleton-card" aria-hidden="true">
              <div className="skeleton skeleton-line" />
              <div className="skeleton skeleton-line short" />
              <div className="skeleton skeleton-button" />
            </div>
          ))}
        </div>
      )}
      {status === "error" && (
        <div className="card state-box error">
          {t("downloads.load_error", { error })}
        </div>
      )}
      {status === "empty" && (
        <div className="card state-box">
          {t("downloads.empty")}
        </div>
      )}
      {status === "ready" && visibleJobs.length === 0 && (
        <div className="card state-box">
          {filter === "active"
            ? t("downloads.no_jobs_active")
            : filter === "done"
              ? t("downloads.no_jobs_done")
              : t("downloads.no_jobs_all")}
        </div>
      )}
      <div className="grid">
        {visibleJobs.map((job) => (
          <DownloadCard key={job.id} job={job} onChanged={() => void refresh(true)} />
        ))}
      </div>
    </div>
  );
}
