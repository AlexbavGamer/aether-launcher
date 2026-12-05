import { useCallback, useEffect, useState } from "react";
import { api, invokeErrorMessage, onAetherEvent } from "../services/tauri";
import type { JobDto } from "../types";
import { Button } from "../components/common/Button";
import { DownloadCard } from "../components/downloads/DownloadCard";

export function Downloads() {
  const [jobs, setJobs] = useState<JobDto[]>([]);
  const [status, setStatus] = useState<"loading" | "ready" | "error" | "empty">("loading");
  const [error, setError] = useState<string | null>(null);
  const [filter, setFilter] = useState<"all" | "active" | "done">("all");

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

  const refresh = useCallback(async () => {
    setStatus("loading");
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
      void onAetherEvent(event, () => void refresh()).then((fn) => unlistens.push(fn));
    }
    return () => unlistens.forEach((fn) => fn());
  }, [refresh]);

  return (
    <div>
      <p>Jobs reais do backend — progresso e estado vêm do Rust, nunca simulados.</p>
      <div className="toolbar">
        <div
          className="filter-tabs"
          role="group"
          aria-label="Filtrar jobs por estado"
        >
          {(
            [
              ["all", "Todos"],
              ["active", "Ativos"],
              ["done", "Concluídos"],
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
        <Button onClick={refresh}>Atualizar</Button>
      </div>
      {status === "loading" && (
        <div className="grid" aria-label="Carregando jobs">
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
          Não foi possível carregar os jobs: {error}
        </div>
      )}
      {status === "empty" && (
        <div className="card state-box">
          Nenhum job ainda. Criar ou excluir uma instância gera um job aqui.
        </div>
      )}
      {status === "ready" && visibleJobs.length === 0 && (
        <div className="card state-box">
          Nenhum job{" "}
          {filter === "active"
            ? "ativo"
            : filter === "done"
              ? "concluído"
              : ""}{" "}
          no momento.
        </div>
      )}
      <div className="grid">
        {visibleJobs.map((job) => (
          <DownloadCard key={job.id} job={job} onChanged={refresh} />
        ))}
      </div>
    </div>
  );
}
