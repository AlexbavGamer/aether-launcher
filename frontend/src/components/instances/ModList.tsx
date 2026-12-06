import { useMemo, useState } from "react";
import { ArrowUpCircle, RefreshCw, Search, Trash2 } from "lucide-react";
import type { ModDto, ModUpdateDto } from "../../types";
import { Button } from "../common/Button";

export interface ModUpdateJobProgress {
  current: number;
  total: number;
  stage: string | null;
}

type ModFilter = "all" | "updates" | "enabled" | "disabled";
type ModSort = "updates" | "name";

const FILTERS: { id: ModFilter; label: string }[] = [
  { id: "all", label: "Todos" },
  { id: "updates", label: "Com atualização" },
  { id: "enabled", label: "Ativados" },
  { id: "disabled", label: "Desativados" },
];

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
  return `${(bytes / 1024 / 1024 / 1024).toFixed(2)} GB`;
}

function sourceLabel(source: string): string {
  switch (source) {
    case "fabric":
      return "Fabric";
    case "quilt":
      return "Quilt";
    case "forge":
      return "Forge";
    default:
      return "";
  }
}

/**
 * Installed-mods list (Mods page and instance details panel):
 * one readable card per mod — name, installed version, authors,
 * loader flavour and size — with the update state next to it:
 * a purple "Atualização disponível → vX.Y.Z" badge and a
 * per-mod update button when the check found one, or a muted
 * "Origem desconhecida" badge when the mod could not be
 * identified on Modrinth. Search, filters (all / with update /
 * enabled / disabled) and sorting (updates first, or name)
 * sit above the list; "Verificar atualizações" runs the
 * check on demand and "Atualizar todos" updates every mod
 * with an available update as one background job.
 */
export function ModList({
  mods,
  updates,
  checking,
  checkError,
  updatingFile,
  updateJob,
  updateMessage,
  busy,
  running,
  onCheckUpdates,
  onUpdateMod,
  onUpdateAll,
  onToggle,
  onRemove,
}: {
  mods: ModDto[];
  updates: Map<string, ModUpdateDto> | null;
  checking: boolean;
  checkError: string | null;
  updatingFile: string | null;
  updateJob: ModUpdateJobProgress | null;
  updateMessage: string | null;
  busy: boolean;
  running: boolean;
  onCheckUpdates: () => void;
  onUpdateMod: (update: ModUpdateDto) => void;
  onUpdateAll: () => void;
  onToggle: (mod: ModDto) => void;
  onRemove: (mod: ModDto) => void;
}) {
  const [query, setQuery] = useState("");
  const [filter, setFilter] = useState<ModFilter>("all");
  const [sort, setSort] = useState<ModSort>("updates");
  const [confirmRemove, setConfirmRemove] = useState<string | null>(null);

  const updatesAvailable = useMemo(
    () =>
      updates == null
        ? []
        : [...updates.values()].filter((u) => u.status === "update_available"),
    [updates],
  );

  const counts = useMemo(
    () => ({
      all: mods.length,
      updates: updatesAvailable.length,
      enabled: mods.filter((m) => m.enabled).length,
      disabled: mods.filter((m) => !m.enabled).length,
    }),
    [mods, updatesAvailable],
  );

  const visible = useMemo(() => {
    const q = query.trim().toLowerCase();
    const filtered = mods.filter((m) => {
      if (q) {
        const haystack = `${m.name} ${m.file_name} ${m.authors.join(" ")}`.toLowerCase();
        if (!haystack.includes(q)) return false;
      }
      const update = updates?.get(m.file_name);
      switch (filter) {
        case "updates":
          return update?.status === "update_available";
        case "enabled":
          return m.enabled;
        case "disabled":
          return !m.enabled;
        default:
          return true;
      }
    });
    const updateRank = (m: ModDto) =>
      updates?.get(m.file_name)?.status === "update_available" ? 0 : 1;
    filtered.sort((a, b) => {
      if (sort === "updates") {
        const rank = updateRank(a) - updateRank(b);
        if (rank !== 0) return rank;
      }
      return a.name.toLowerCase().localeCompare(b.name.toLowerCase());
    });
    return filtered;
  }, [mods, updates, query, filter, sort]);

  const updating = updatingFile != null || updateJob != null;

  return (
    <div>
      <div className="mod-toolbar">
        <div className="mod-search">
          <Search size={15} />
          <input
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="Buscar mods instalados…"
            aria-label="Buscar mods instalados"
          />
        </div>
        <div className="mod-filters" role="tablist" aria-label="Filtrar mods">
          {FILTERS.map(({ id, label }) => (
            <Button
              key={id}
              size="small"
              variant={filter === id ? "primary" : undefined}
              onClick={() => setFilter(id)}
            >
              {label} ({counts[id]})
            </Button>
          ))}
        </div>
        <div className="form-field mod-sort">
          <label htmlFor="mod-sort">Ordenar</label>
          <select
            id="mod-sort"
            value={sort}
            onChange={(e) => setSort(e.target.value as ModSort)}
          >
            <option value="updates">Atualização primeiro</option>
            <option value="name">Nome A–Z</option>
          </select>
        </div>
      </div>

      <div className="mod-update-bar">
        <Button
          size="small"
          onClick={onCheckUpdates}
          disabled={checking || busy || running || updateJob != null}
        >
          <RefreshCw size={14} />{" "}
          {checking
            ? "Verificando…"
            : updates === null
              ? "Verificar atualizações"
              : "Verificar novamente"}
        </Button>
        <Button
          size="small"
          variant="primary"
          onClick={onUpdateAll}
          disabled={
            updatesAvailable.length === 0 ||
            checking ||
            busy ||
            running ||
            updateJob != null
          }
          title={
            updates === null
              ? "Verifique as atualizações primeiro"
              : updatesAvailable.length === 0
                ? "Nenhum mod com atualização disponível"
                : undefined
          }
        >
          <ArrowUpCircle size={14} /> Atualizar todos ({updatesAvailable.length})
        </Button>
        {updates === null && !checking && (
          <span className="mod-update-hint">
            Verifique as atualizações para ver quais mods têm versão nova no Modrinth.
          </span>
        )}
      </div>

      {updateJob && (
        <div style={{ marginTop: 8 }}>
          <p style={{ fontSize: 13, margin: "0 0 4px" }}>
            Atualizando mods… {updateJob.current}/{updateJob.total}
            {updateJob.stage ? ` — ${updateJob.stage}` : ""}
          </p>
          <div className="progress">
            <div
              style={{
                width: `${updateJob.total > 0 ? (updateJob.current / updateJob.total) * 100 : 0}%`,
              }}
            />
          </div>
        </div>
      )}
      {checkError && (
        <p style={{ color: "var(--error)" }}>
          Não foi possível verificar atualizações: {checkError}
        </p>
      )}
      {updateMessage && <p style={{ color: "var(--success, green)" }}>{updateMessage}</p>}

      {mods.length === 0 && (
        <p style={{ fontSize: 13 }}>Nenhum mod instalado. Adicione um arquivo .jar abaixo.</p>
      )}
      {mods.length > 0 && visible.length === 0 && (
        <p style={{ fontSize: 13 }}>Nenhum mod corresponde à busca ou aos filtros.</p>
      )}

      <div>
        {visible.map((m) => {
          const update = updates?.get(m.file_name);
          const hasUpdate =
            update?.status === "update_available" &&
            update.provider != null &&
            update.project_id != null &&
            update.latest_version_id != null;
          const isUpdating = updatingFile === m.file_name;
          return (
            <div key={m.file_name} className="mod-card">
              <div className="mod-card-main">
                <div className="mod-card-title">
                  <strong>{m.name}</strong>
                  {m.version && <span className="badge">v{m.version}</span>}
                  {hasUpdate && update.latest_version_number && (
                    <span className="badge update">
                      Atualização disponível → v{update.latest_version_number}
                    </span>
                  )}
                  {update?.status === "unknown" && (
                    <span
                      className="badge"
                      title={update.reason ?? "Origem desconhecida"}
                    >
                      Origem desconhecida
                    </span>
                  )}
                </div>
                <div className="mod-card-meta">
                  {[
                    m.authors.length > 0 ? `por ${m.authors.join(", ")}` : null,
                    sourceLabel(m.source) || null,
                    formatBytes(m.size_bytes),
                    m.file_name,
                  ]
                    .filter(Boolean)
                    .join(" · ")}
                </div>
                {m.description && <p className="mod-card-desc">{m.description}</p>}
                {update?.status === "unknown" && update.reason && (
                  <p className="mod-card-note">{update.reason}</p>
                )}
              </div>
              <div className="mod-card-actions">
                {hasUpdate && (
                  <Button
                    size="small"
                    variant="primary"
                    onClick={() => onUpdateMod(update)}
                    disabled={busy || running || updating}
                  >
                    {isUpdating ? "Atualizando…" : "Atualizar"}
                  </Button>
                )}
                <Button
                  size="small"
                  onClick={() => onToggle(m)}
                  disabled={busy || running || updating}
                  title={m.enabled ? "Desabilitar" : "Habilitar"}
                >
                  {m.enabled ? "Ativo" : "Inativo"}
                </Button>
                {confirmRemove === m.file_name ? (
                  <>
                    <Button
                      size="small"
                      variant="danger"
                      onClick={() => {
                        setConfirmRemove(null);
                        onRemove(m);
                      }}
                      disabled={busy || running || updating}
                    >
                      Confirmar
                    </Button>
                    <Button size="small" onClick={() => setConfirmRemove(null)}>
                      Cancelar
                    </Button>
                  </>
                ) : (
                  <Button
                    size="small"
                    variant="danger"
                    onClick={() => setConfirmRemove(m.file_name)}
                    disabled={busy || running || updating}
                    title="Remover"
                  >
                    <Trash2 size={14} />
                  </Button>
                )}
              </div>
            </div>
          );
        })}
      </div>
    </div>
  );
}
