import { useCallback, useEffect, useMemo, useState } from "react";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { Box, Globe, Plus, Puzzle, Trash2 } from "lucide-react";
import { api, invokeErrorMessage } from "../../services/tauri";
import type {
  ModDto,
  ModUpdateDto,
  ResourcePackDto,
  ShaderDto,
  WorldDto,
} from "../../types";
import { Button } from "../common/Button";
import { ModList } from "./ModList";
import { useTranslation } from "../../i18n";

export interface ContentCounts {
  mods: number;
  resourcePacks: number;
  shaders: number;
  worlds: number;
}

type Tab = "mods" | "packs" | "shaders" | "worlds";

const TABS: { id: Tab; label: string; icon: typeof Puzzle }[] = [
  { id: "mods", label: "content.tab_mods", icon: Puzzle },
  { id: "packs", label: "content.tab_packs", icon: Box },
  { id: "shaders", label: "content.tab_shaders", icon: Globe },
  { id: "worlds", label: "content.tab_worlds", icon: Globe },
];

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
  return `${(bytes / 1024 / 1024 / 1024).toFixed(2)} GB`;
}

/**
 * Fase 7 content manager: the Mods / Resource Packs / Shaders /
 * Worlds tabs of an instance. Every row comes from the backend —
 * mods with their metadata (when the JAR carries it), packs and
 * shaders with their enabled state from `options.txt`, worlds
 * with their size. The Mods tab is a dedicated `ModList` with
 * search, filters, sorting and the Modrinth update check
 * ("Verificar atualizações" / "Atualizar todos"). Adding a file
 * uses the desktop file dialog with a path field as fallback
 * (browser dev mode); nothing is ever faked. Content changes
 * are blocked while the game runs.
 */
export function ContentManager({
  instanceId,
  running,
  onCounts,
}: {
  instanceId: string;
  running: boolean;
  onCounts?: (counts: ContentCounts) => void;
}) {
  const { t } = useTranslation();
  const [tab, setTab] = useState<Tab>("mods");
  const [mods, setMods] = useState<ModDto[]>([]);
  const [packs, setPacks] = useState<ResourcePackDto[]>([]);
  const [shaders, setShaders] = useState<ShaderDto[]>([]);
  const [worlds, setWorlds] = useState<WorldDto[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [addPath, setAddPath] = useState("");
  const [pickerFailed, setPickerFailed] = useState(false);
  const [confirmRemove, setConfirmRemove] = useState<string | null>(null);
  const [message, setMessage] = useState<string | null>(null);

  // Mod updates (Modrinth hash lookup). `null` means the check
  // never ran for this instance — the badges only appear after
  // "Verificar atualizações". Entries whose file no longer
  // exists (renamed by a toggle, removed, replaced by an
  // update) are pruned on the next refresh.
  const [updates, setUpdates] = useState<ModUpdateDto[] | null>(null);
  const [checkingUpdates, setCheckingUpdates] = useState(false);
  const [checkError, setCheckError] = useState<string | null>(null);
  const [updatingFile, setUpdatingFile] = useState<string | null>(null);
  const [updateJob, setUpdateJob] = useState<{
    jobId: string;
    current: number;
    total: number;
    stage: string | null;
  } | null>(null);
  const [updateMessage, setUpdateMessage] = useState<string | null>(null);

  const updatesByFile = useMemo(
    () =>
      updates == null ? null : new Map(updates.map((u) => [u.file_name, u] as const)),
    [updates],
  );

  const refresh = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const [m, p, s, w] = await Promise.all([
        api.listMods(instanceId),
        api.listResourcePacks(instanceId),
        api.listShaders(instanceId),
        api.listWorlds(instanceId),
      ]);
      setMods(m);
      setPacks(p);
      setShaders(s);
      setWorlds(w);
      // Drop update entries for files that are gone (toggled
      // files change name; updated files are replaced).
      setUpdates((current) =>
        current == null
          ? null
          : current.filter((u) => m.some((mod) => mod.file_name === u.file_name)),
      );
      onCounts?.({
        mods: m.length,
        resourcePacks: p.length,
        shaders: s.length,
        worlds: w.length,
      });
    } catch (err) {
      setError(invokeErrorMessage(err));
    } finally {
      setLoading(false);
    }
  }, [instanceId, onCounts]);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  // A different instance starts with no update state.
  useEffect(() => {
    setUpdates(null);
    setCheckError(null);
    setUpdateMessage(null);
    setUpdateJob(null);
    setUpdatingFile(null);
  }, [instanceId]);

  const handleCheckUpdates = useCallback(async () => {
    setCheckingUpdates(true);
    setCheckError(null);
    setUpdateMessage(null);
    try {
      const data = await api.checkModUpdates(instanceId);
      setUpdates(data);
    } catch (err) {
      setCheckError(invokeErrorMessage(err));
    } finally {
      setCheckingUpdates(false);
    }
  }, [instanceId]);

  async function handleUpdateMod(update: ModUpdateDto) {
    if (
      update.provider == null ||
      update.project_id == null ||
      update.latest_version_id == null
    ) {
      return;
    }
    setUpdatingFile(update.file_name);
    setUpdateMessage(null);
    setCheckError(null);
    try {
      await api.updateMod(
        instanceId,
        update.file_name,
        update.provider,
        update.project_id,
        update.latest_version_id,
      );
      setUpdateMessage(
        t("content.mod_updated", {
          name: update.name,
          version: update.latest_version_number ?? "",
        }),
      );
      await refresh();
      await handleCheckUpdates();
    } catch (err) {
      setCheckError(invokeErrorMessage(err));
    } finally {
      setUpdatingFile(null);
    }
  }

  async function handleUpdateAll() {
    const targets = (updates ?? []).filter((u) => u.status === "update_available");
    if (targets.length === 0) return;
    setUpdateMessage(null);
    setCheckError(null);
    try {
      const job = await api.updateAllMods(
        instanceId,
        targets.map((u) => u.file_name),
      );
      setUpdateJob({ jobId: job.id, current: 0, total: targets.length, stage: null });
    } catch (err) {
      setCheckError(invokeErrorMessage(err));
    }
  }

  // Poll the update-all job until it reaches a terminal
  // state, then refresh the list and re-check so the badges
  // reflect the new versions. A failed poll never kills the
  // view — the next tick retries.
  const updateJobId = updateJob?.jobId;
  useEffect(() => {
    if (updateJobId == null) return;
    const timer = window.setInterval(() => {
      void api
        .getDownloadJobs()
        .then((jobs) => {
          const job = jobs.find((j) => j.id === updateJobId);
          if (!job) {
            window.clearInterval(timer);
            setUpdateJob(null);
            void refresh().then(() => void handleCheckUpdates());
            return;
          }
          setUpdateJob((current) =>
            current == null
              ? null
              : {
                  ...current,
                  current: job.progress_current ?? current.current,
                  total: job.progress_total ?? current.total,
                  stage: job.stage ?? current.stage,
                },
          );
          if (
            job.state === "completed" ||
            job.state === "failed" ||
            job.state === "cancelled"
          ) {
            window.clearInterval(timer);
            setUpdateJob(null);
            if (job.state === "completed") {
              setUpdateMessage(job.stage ?? t("content.update_all_done"));
            } else {
              setCheckError(job.error_message ?? t("content.update_all_failed"));
            }
            void refresh().then(() => void handleCheckUpdates());
          }
        })
        .catch(() => {
          // Next tick retries.
        });
    }, 1500);
    return () => window.clearInterval(timer);
    // Only the job identity matters here.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [updateJobId]);

  async function run(action: () => Promise<unknown>, okMessage?: string) {
    setBusy(true);
    setError(null);
    setMessage(null);
    try {
      await action();
      if (okMessage) setMessage(okMessage);
      await refresh();
    } catch (err) {
      setError(invokeErrorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  async function handlePickFile() {
    const filters =
      tab === "mods"
        ? [{ name: t("content.filter_mod"), extensions: ["jar"] }]
        : [{ name: t("content.filter_file"), extensions: ["zip"] }];
    try {
      const picked = await openDialog({
        multiple: false,
        directory: false,
        filters,
      });
      if (typeof picked === "string" && picked.length > 0) {
        setAddPath(picked);
        setPickerFailed(false);
      }
    } catch {
      setPickerFailed(true);
    }
  }

  async function handleAdd(e: React.FormEvent) {
    e.preventDefault();
    const path = addPath.trim();
    if (!path) {
      setError(t("content.choose_file_first"));
      return;
    }
    await run(async () => {
      if (tab === "mods") await api.addMod(instanceId, path);
      else if (tab === "packs") await api.addResourcePack(instanceId, path);
      else if (tab === "shaders") await api.addShader(instanceId, path);
      else await api.addWorld(instanceId, path);
      setAddPath("");
    }, t("content.file_added"));
  }

  const addLabel =
    tab === "mods"
      ? t("content.add_mod")
      : tab === "packs"
        ? t("content.add_pack")
        : tab === "shaders"
          ? t("content.add_shader")
          : t("content.add_world");

  return (
    <div>
      <div className="content-tabs" role="tablist" aria-label={t("content.tabs_label")}>
        {TABS.map(({ id, label, icon: Icon }) => (
          <Button
            key={id}
            size="small"
            variant={tab === id ? "primary" : undefined}
            onClick={() => {
              setTab(id);
              setMessage(null);
              setError(null);
            }}
          >
            <Icon size={14} /> {t(label)}
          </Button>
        ))}
      </div>

      {loading && <p>{t("content.loading")}</p>}
      {error && <p style={{ color: "var(--error)" }}>{error}</p>}
      {message && <p style={{ color: "var(--success, green)" }}>{message}</p>}

      {!loading && !error && (
        <>
          {tab === "mods" && (
            <ModList
              mods={mods}
              updates={updatesByFile}
              checking={checkingUpdates}
              checkError={checkError}
              updatingFile={updatingFile}
              updateJob={
                updateJob == null
                  ? null
                  : {
                      current: updateJob.current,
                      total: updateJob.total,
                      stage: updateJob.stage,
                    }
              }
              updateMessage={updateMessage}
              busy={busy}
              running={running}
              onCheckUpdates={() => void handleCheckUpdates()}
              onUpdateMod={(u) => void handleUpdateMod(u)}
              onUpdateAll={() => void handleUpdateAll()}
              onToggle={(m) =>
                void run(() => api.setModEnabled(instanceId, m.file_name, !m.enabled))
              }
              onRemove={(m) => void run(() => api.removeMod(instanceId, m.file_name))}
            />
          )}
          {tab === "packs" && (
            <ContentList
              empty={t("content.empty_packs")}
              items={packs.map((p) => ({
                key: p.file_name,
                title: p.name,
                subtitle: p.kind === "folder" ? t("content.kind_folder") : ".zip",
                description: p.description ?? undefined,
                size: formatBytes(p.size_bytes),
                enabled: p.enabled,
                onToggle: () =>
                  void run(() =>
                    api.setResourcePackEnabled(instanceId, p.file_name, !p.enabled),
                  ),
                onRemove: () =>
                  void run(() => api.removeResourcePack(instanceId, p.file_name)),
              }))}
              busy={busy}
              running={running}
              confirmRemove={confirmRemove}
              setConfirmRemove={setConfirmRemove}
            />
          )}
          {tab === "shaders" && (
            <ContentList
              empty={t("content.empty_shaders")}
              items={shaders.map((s) => ({
                key: s.file_name,
                title: s.name,
                subtitle: s.kind === "folder" ? t("content.kind_folder") : ".zip",
                description: undefined,
                size: formatBytes(s.size_bytes),
                enabled: s.enabled,
                onToggle: () =>
                  void run(() =>
                    api.setShaderEnabled(instanceId, s.file_name, !s.enabled),
                  ),
                onRemove: () => void run(() => api.removeShader(instanceId, s.file_name)),
              }))}
              busy={busy}
              running={running}
              confirmRemove={confirmRemove}
              setConfirmRemove={setConfirmRemove}
            />
          )}
          {tab === "worlds" && (
            <ContentList
              empty={t("content.empty_worlds")}
              items={worlds.map((w) => ({
                key: w.file_name,
                title: w.name,
                subtitle: w.has_level_dat
                  ? t("content.world_valid")
                  : t("content.world_no_level_dat"),
                description: w.last_modified
                  ? t("content.world_modified", {
                      date: new Date(w.last_modified).toLocaleString("pt-BR"),
                    })
                  : undefined,
                size: formatBytes(w.size_bytes),
                enabled: null,
                onToggle: null,
                onRemove: () => void run(() => api.removeWorld(instanceId, w.file_name)),
              }))}
              busy={busy}
              running={running}
              confirmRemove={confirmRemove}
              setConfirmRemove={setConfirmRemove}
            />
          )}
        </>
      )}

      <form onSubmit={handleAdd} style={{ marginTop: 12 }}>
        <div className="form-field">
          <label htmlFor="content-add-path">{addLabel}</label>
          <div style={{ display: "flex", gap: 8 }}>
            <input
              id="content-add-path"
              value={addPath}
              onChange={(e) => setAddPath(e.target.value)}
              placeholder={t("content.add_path_placeholder")}
              style={{ flex: 1, minWidth: 0 }}
              disabled={busy || running}
            />
            <Button
              size="small"
              onClick={handlePickFile}
              disabled={busy || running}
            >
              {t("content.pick_file")}
            </Button>
          </div>
          {pickerFailed && (
            <p style={{ fontSize: 12 }}>{t("content.picker_unavailable")}</p>
          )}
        </div>
        <div className="modal-actions">
          <Button
            size="small"
            variant="primary"
            type="submit"
            disabled={busy || running || !addPath.trim()}
          >
            <Plus size={14} /> {t("content.add_button")}
          </Button>
        </div>
        {running && (
          <p style={{ fontSize: 12 }}>{t("content.running_note")}</p>
        )}
        {tab === "shaders" && (
          <p style={{ fontSize: 12 }}>
            {t("content.shaders_note_prefix")}
            <code>shaderPack</code>
            {t("content.shaders_note_suffix")}
          </p>
        )}
        {tab === "worlds" && (
          <p style={{ fontSize: 12 }}>{t("content.worlds_note")}</p>
        )}
      </form>
    </div>
  );
}

interface ContentRow {
  key: string;
  title: string;
  subtitle: string;
  description?: string;
  size: string;
  /** null: no toggle (worlds). */
  enabled: boolean | null;
  onToggle: (() => void) | null;
  onRemove: () => void;
}

function ContentList({
  empty,
  items,
  busy,
  running,
  confirmRemove,
  setConfirmRemove,
}: {
  empty: string;
  items: ContentRow[];
  busy: boolean;
  running: boolean;
  confirmRemove: string | null;
  setConfirmRemove: (key: string | null) => void;
}) {
  const { t } = useTranslation();
  if (items.length === 0) {
    return <p style={{ fontSize: 13 }}>{empty}</p>;
  }
  return (
    <div>
      {items.map((item) => (
        <div key={item.key} className="details-row" style={{ alignItems: "flex-start" }}>
          <span style={{ flex: 1 }}>
            <strong>{item.title}</strong>
            {item.subtitle && (
              <span style={{ display: "block", fontSize: 12 }}>{item.subtitle}</span>
            )}
            {item.description && (
              <span style={{ display: "block", fontSize: 12 }}>{item.description}</span>
            )}
            <span style={{ display: "block", fontSize: 12 }}>{item.size}</span>
          </span>
          <span style={{ display: "flex", gap: 6, alignItems: "center" }}>
            {item.onToggle && (
              <Button
                size="small"
                onClick={item.onToggle}
                disabled={busy || running}
                title={item.enabled ? t("content.disable_title") : t("content.enable_title")}
              >
                {item.enabled ? t("content.enabled") : t("content.disabled")}
              </Button>
            )}
            {confirmRemove === item.key ? (
              <>
                <Button
                  size="small"
                  variant="danger"
                  onClick={() => {
                    setConfirmRemove(null);
                    item.onRemove();
                  }}
                  disabled={busy || running}
                >
                  {t("content.confirm")}
                </Button>
                <Button size="small" onClick={() => setConfirmRemove(null)}>
                  {t("content.cancel")}
                </Button>
              </>
            ) : (
              <Button
                size="small"
                variant="danger"
                onClick={() => setConfirmRemove(item.key)}
                disabled={busy || running}
                title={t("content.remove_title")}
              >
                <Trash2 size={14} />
              </Button>
            )}
          </span>
        </div>
      ))}
    </div>
  );
}
