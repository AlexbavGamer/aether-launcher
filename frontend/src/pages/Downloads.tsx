import { useCallback, useEffect, useState } from "react";
import { api, invokeErrorMessage, onAetherEvent } from "../services/tauri";
import type { JobDto } from "../types";
import { Button } from "../components/common/Button";
import { DownloadCard } from "../components/downloads/DownloadCard";

export function Downloads() {
  const [jobs, setJobs] = useState<JobDto[]>([]);
  const [status, setStatus] = useState<"loading" | "ready" | "error" | "empty">("loading");
  const [error, setError] = useState<string | null>(null);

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
        <Button onClick={refresh}>Atualizar</Button>
      </div>
      {status === "loading" && <div className="card state-box">Carregando jobs…</div>}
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
      <div className="grid">
        {jobs.map((job) => (
          <DownloadCard key={job.id} job={job} onChanged={refresh} />
        ))}
      </div>
    </div>
  );
}
