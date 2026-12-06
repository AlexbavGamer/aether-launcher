import { useMemo, useState } from "react";
import { ArrowUpCircle, RefreshCw, Search, Trash2 } from "lucide-react";
import type { ModDto, ModUpdateDto } from "../../types";
import { Button } from "../common/Button";
import { useTranslation } from "../../i18n";

export interface ModUpdateJobProgress {
  current: number;
  total: number;
  stage: string | null;
}

type ModFilter = "all" | "updates" | "enabled" | "disabled";
type ModSort = "updates" | "name";

const FILTERS: { id: ModFilter; label: string }[] = [
  { id: "all", label: "modlist.filter_all" },
  { id: "updates", label: "modlist.filter_updates" },
  { id: "enabled", label: "modlist.filter_enabled" },
  { id: "disabled", label: "modlist.filter_disabled" },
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
  const { t } = useTranslation();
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
            placeholder={t("modlist.search_placeholder")}
            aria-label={t("modlist.search_label")}
          />
        </div>
        <div className="mod-filters" role="tablist" aria-label={t("modlist.filters_label")}>
          {FILTERS.map(({ id, label }) => (
            <Button
              key={id}
              size="small"
              variant={filter === id ? "primary" : undefined}
              onClick={() => setFilter(id)}
            >
              {t(label)} ({counts[id]})
            </Button>
          ))}
        </div>
        <div className="form-field mod-sort">
          <label htmlFor="mod-sort">{t("modlist.sort_label")}</label>
          <select
            id="mod-sort"
            value={sort}
            onChange={(e) => setSort(e.target.value as ModSort)}
          >
            <option value="updates">{t("modlist.sort_updates")}</option>
            <option value="name">{t("modlist.sort_name")}</option>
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
            ? t("modlist.checking")
            : updates === null
              ? t("modlist.check")
              : t("modlist.check_again")}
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
              ? t("modlist.update_all_title_check_first")
              : updatesAvailable.length === 0
                ? t("modlist.update_all_title_none")
                : undefined
          }
        >
          <ArrowUpCircle size={14} />{" "}
          {t("modlist.update_all", { count: updatesAvailable.length })}
        </Button>
        {updates === null && !checking && (
          <span className="mod-update-hint">{t("modlist.update_hint")}</span>
        )}
      </div>

      {updateJob && (
        <div style={{ marginTop: 8 }}>
          <p style={{ fontSize: 13, margin: "0 0 4px" }}>
            {t("modlist.updating_progress", {
              current: updateJob.current,
              total: updateJob.total,
            })}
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
          {t("modlist.check_error", { error: checkError })}
        </p>
      )}
      {updateMessage && <p style={{ color: "var(--success, green)" }}>{updateMessage}</p>}

      {mods.length === 0 && (
        <p style={{ fontSize: 13 }}>{t("modlist.empty")}</p>
      )}
      {mods.length > 0 && visible.length === 0 && (
        <p style={{ fontSize: 13 }}>{t("modlist.no_match")}</p>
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
                      {t("modlist.update_available", {
                        version: update.latest_version_number,
                      })}
                    </span>
                  )}
                  {update?.status === "unknown" && (
                    <span
                      className="badge"
                      title={update.reason ?? t("modlist.unknown_origin")}
                    >
                      {t("modlist.unknown_origin")}
                    </span>
                  )}
                </div>
                <div className="mod-card-meta">
                  {[
                    m.authors.length > 0
                      ? t("modlist.by_authors", { authors: m.authors.join(", ") })
                      : null,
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
                    {isUpdating ? t("modlist.updating_button") : t("modlist.update_button")}
                  </Button>
                )}
                <Button
                  size="small"
                  onClick={() => onToggle(m)}
                  disabled={busy || running || updating}
                  title={m.enabled ? t("modlist.disable_title") : t("modlist.enable_title")}
                >
                  {m.enabled ? t("modlist.enabled") : t("modlist.disabled")}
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
                      {t("modlist.confirm")}
                    </Button>
                    <Button size="small" onClick={() => setConfirmRemove(null)}>
                      {t("modlist.cancel")}
                    </Button>
                  </>
                ) : (
                  <Button
                    size="small"
                    variant="danger"
                    onClick={() => setConfirmRemove(m.file_name)}
                    disabled={busy || running || updating}
                    title={t("modlist.remove_title")}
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
