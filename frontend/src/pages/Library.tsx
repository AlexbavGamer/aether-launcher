import { useEffect, useMemo, useRef, useState } from "react";
import {
  ArrowRight,
  Box,
  Copy,
  Download,
  FolderOpen,
  LayoutGrid,
  List,
  Pencil,
  Play,
  Plus,
  Star,
  Trash2,
} from "lucide-react";
import { useTranslation } from "../i18n";
import { useGameVersions } from "../hooks/useGameVersions";
import { useInstances } from "../hooks/useInstances";
import { api, invokeErrorMessage } from "../services/tauri";
import type {
  CreateInstanceRequest,
  InstanceDto,
  JobDto,
  LoaderVersionDto,
  ModpackSummaryDto,
  Page,
} from "../types";
import { Button } from "../components/common/Button";
import { FeaturedCard } from "../components/common/FeaturedCard";
import { Modal } from "../components/common/Modal";
import { Hero } from "../components/layout/Hero";
import { InstanceGrid } from "../components/instances/InstanceGrid";
import { InstanceList } from "../components/instances/InstanceList";

/** Sorting options for the Library. There is no "last played"
 * option: the instance model has no last-played field, so
 * sorting by it would need a backend change. */
type LibrarySort = "name" | "game_version" | "created_new" | "created_old";
type LibraryView = "grid" | "list";

const SORT_OPTIONS: { value: LibrarySort; labelKey: string }[] = [
  { value: "name", labelKey: "library.sort_name" },
  { value: "game_version", labelKey: "library.sort_game_version" },
  { value: "created_new", labelKey: "library.sort_created_new" },
  { value: "created_old", labelKey: "library.sort_created_old" },
];

function readStored<T extends string>(
  key: string,
  fallback: T,
  allowed: readonly T[],
): T {
  try {
    const value = window.localStorage.getItem(key);
    if (value && (allowed as readonly string[]).includes(value)) {
      return value as T;
    }
  } catch {
    // Persistence is best-effort.
  }
  return fallback;
}

/**
 * One auto-install chain, started right after an instance is
 * created in the modal: the game install runs first, then the
 * loader install when the instance has a loader. The
 * DetailsPanel already shows progress, error and cancel for both
 * jobs, so Library only starts the steps in order.
 */
interface AutoInstallChain {
  loaderType: string | null;
  loaderVersion: string | null;
  step: "game" | "loader";
  gameStarted: boolean;
  loaderStarted: boolean;
}

interface InstanceContextMenu {
  instance: InstanceDto;
  x: number;
  y: number;
}

/**
 * Biblioteca — the mockup's home screen: hero, "Minhas Instâncias"
 * (real data only), "Modpacks em Destaque" (real Modrinth data,
 * Fase 6). The header search filters instances by name/version/loader.
 * Selection is owned by App so the right details panel can show it.
 */
export function Library({
  query,
  selected,
  onSelect,
  onNavigate,
  jobs,
}: {
  query: string;
  selected: InstanceDto | null;
  onSelect: (instance: InstanceDto | null) => void;
  onNavigate: (page: Page) => void;
  jobs: JobDto[];
}) {
  const { t } = useTranslation();
  const { instances, status, error, refresh } = useInstances();
  const {
    releases,
    snapshots,
    latestRelease,
    status: versionsStatus,
    error: versionsError,
    refresh: refreshVersions,
  } = useGameVersions();
  const [versionFilter, setVersionFilter] = useState("all");
  const [loaderFilter, setLoaderFilter] = useState("all");
  const [sort, setSort] = useState<LibrarySort>(() =>
    readStored<LibrarySort>(
      "stratus-library-sort",
      "name",
      SORT_OPTIONS.map((o) => o.value),
    ),
  );
  const [view, setView] = useState<LibraryView>(() =>
    readStored<LibraryView>("stratus-library-view", "grid", ["grid", "list"]),
  );
  const [showCreate, setShowCreate] = useState(false);
  const [formError, setFormError] = useState<string | null>(null);
  const [playError, setPlayError] = useState<string | null>(null);
  const [instanceContextMenu, setInstanceContextMenu] =
    useState<InstanceContextMenu | null>(null);
  const [instanceActionMessage, setInstanceActionMessage] = useState<
    string | null
  >(null);
  const [instanceActionError, setInstanceActionError] = useState<string | null>(
    null,
  );
  const [instanceActionBusy, setInstanceActionBusy] = useState(false);
  const [instanceToDelete, setInstanceToDelete] = useState<InstanceDto | null>(
    null,
  );
  const [busy, setBusy] = useState(false);
  // Auto-install chains, one per instance created in the modal
  // (keyed by instance id, so creating a second instance while
  // the first installs does not drop the first chain). A chain
  // is removed when it finishes, fails or is cancelled; the
  // DetailsPanel shows the install/loader error, so a failed
  // step needs no error here — except a failure to even *start*
  // a step, which the panel never sees (autoInstallError).
  const [autoInstalls, setAutoInstalls] = useState<
    Record<string, AutoInstallChain>
  >({});
  const [autoInstallError, setAutoInstallError] = useState<string | null>(
    null,
  );
  // Guards the loader invoke against React StrictMode
  // double-invoking the chaining effect in dev.
  const loaderSentRef = useRef<Set<string>>(new Set());
  // Real loader versions from the loader's official API, for the
  // selected game version (Phase 5). No hardcoded versions.
  const [loaderVersions, setLoaderVersions] = useState<LoaderVersionDto[]>([]);
  const [loaderVersionsStatus, setLoaderVersionsStatus] = useState<
    "idle" | "loading" | "ready" | "error"
  >("idle");
  const [loaderVersionsError, setLoaderVersionsError] = useState<string | null>(null);
  const [form, setForm] = useState<CreateInstanceRequest>({
    name: "",
    game_version: "1.21.1",
    loader_type: null,
    loader_version: null,
    memory_min_mb: 512,
    memory_max_mb: 4096,
  });
  // Memory defaults from Settings (live config): the create form
  // starts with them, and a save in Settings applies to the next
  // created instance. Falls back to 512/4096 when the config
  // cannot be read.
  const [defaultMemory, setDefaultMemory] = useState({ min: 512, max: 4096 });

  useEffect(() => {
    let cancelled = false;
    api
      .getConfig()
      .then((cfg) => {
        if (cancelled) return;
        setDefaultMemory({ min: cfg.memory_min_mb, max: cfg.memory_max_mb });
        setForm((f) => ({
          ...f,
          memory_min_mb: cfg.memory_min_mb,
          memory_max_mb: cfg.memory_max_mb,
        }));
      })
      .catch(() => {
        // Defaults above stay in place.
      });
    return () => {
      cancelled = true;
    };
  }, []);

  // "Modpacks em Destaque" (Fase 6): the most downloaded
  // Modrinth modpacks, from the real API — no sample data.
  const [featured, setFeatured] = useState<ModpackSummaryDto[]>([]);
  const [featuredStatus, setFeaturedStatus] = useState<
    "loading" | "ready" | "error" | "empty"
  >("loading");

  useEffect(() => {
    let cancelled = false;
    api
      .searchModpacks("modrinth", { query: "", limit: 6 })
      .then((data) => {
        if (cancelled) return;
        setFeatured(data);
        setFeaturedStatus(data.length === 0 ? "empty" : "ready");
      })
      .catch(() => {
        if (!cancelled) setFeaturedStatus("error");
      });
    return () => {
      cancelled = true;
    };
  }, []);

  // The version list comes from the real Mojang manifest. Once it
  // loads, default to the latest release unless the current choice
  // is a real version from the list.
  useEffect(() => {
    if (versionsStatus !== "ready") return;
    const ids = new Set([...releases, ...snapshots].map((v) => v.id));
    if (!ids.has(form.game_version) && latestRelease) {
      setForm((f) => ({ ...f, game_version: latestRelease }));
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [versionsStatus, latestRelease]);

  const versions = useMemo(
    () => Array.from(new Set(instances.map((i) => i.game_version))).sort(),
    [instances],
  );
  const loaders = useMemo(
    () => Array.from(new Set(instances.map((i) => i.loader_label))).sort(),
    [instances],
  );

  const filtered = instances.filter((i) => {
    const q = query.trim().toLowerCase();
    if (
      q &&
      !`${i.name} ${i.game_version} ${i.loader_label}`
        .toLowerCase()
        .includes(q)
    ) {
      return false;
    }
    if (versionFilter !== "all" && i.game_version !== versionFilter) return false;
    if (loaderFilter !== "all" && i.loader_label !== loaderFilter) return false;
    return true;
  });

  const sorted = useMemo(() => {
    const list = [...filtered];
    switch (sort) {
      case "game_version":
        list.sort((a, b) =>
          b.game_version.localeCompare(a.game_version, "pt-BR", {
            numeric: true,
          }),
        );
        break;
      case "created_new":
        list.sort(
          (a, b) =>
            Date.parse(b.created_at) - Date.parse(a.created_at),
        );
        break;
      case "created_old":
        list.sort(
          (a, b) =>
            Date.parse(a.created_at) - Date.parse(b.created_at),
        );
        break;
      case "name":
      default:
        list.sort((a, b) =>
          a.name.localeCompare(b.name, "pt-BR", { sensitivity: "base" }),
        );
        break;
    }
    return list;
  }, [filtered, sort]);

  function handleSortChange(value: LibrarySort) {
    setSort(value);
    try {
      window.localStorage.setItem("stratus-library-sort", value);
    } catch {
      // Persistence is best-effort.
    }
  }

  function handleViewChange(next: LibraryView) {
    setView(next);
    try {
      window.localStorage.setItem("stratus-library-view", next);
    } catch {
      // Persistence is best-effort.
    }
  }

  async function handleCreate() {
    setBusy(true);
    setFormError(null);
    try {
      const created = await api.createInstance({
        ...form,
        loader_type: form.loader_type || null,
        loader_version: form.loader_version || null,
      });
      setShowCreate(false);
      setForm({
        name: "",
        game_version: "1.21.1",
        loader_type: null,
        loader_version: null,
        memory_min_mb: defaultMemory.min,
        memory_max_mb: defaultMemory.max,
      });
      await refresh();
      onSelect(created);
      // The install starts right away: the instance is ready to
      // play when it finishes, with no extra click. The loader
      // step (if any) is chained by the effect below once the
      // game install completes. Progress, error and cancel live
      // in the details panel; a failure to even start the
      // install is shown on this page instead.
      setAutoInstallError(null);
      setAutoInstalls((cur) => ({
        ...cur,
        [created.id]: {
          loaderType: created.loader_type ?? null,
          loaderVersion: created.loader_version ?? null,
          step: "game",
          gameStarted: false,
          loaderStarted: false,
        },
      }));
      try {
        await api.installVanilla(created.id);
      } catch (err) {
        setAutoInstalls((cur) => {
          const next = { ...cur };
          delete next[created.id];
          return next;
        });
        setAutoInstallError(invokeErrorMessage(err));
      }
    } catch (err) {
      setFormError(invokeErrorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  // Auto-install chain: instance status is the backend source of
  // truth and refreshes live on `instance-changed`. A cancelled
  // install leaves the instance `not_installed` (backend), which
  // stops the chain; the `*Started` flags guard the gap between
  // the invoke returning and the backend marking the install, so
  // a chain is never dropped before it really started.
  useEffect(() => {
    const ids = Object.keys(autoInstalls);
    if (ids.length === 0) return;
    for (const instanceId of ids) {
      const chain = autoInstalls[instanceId];
      const instance = instances.find((i) => i.id === instanceId);
      const drop = () =>
        setAutoInstalls((cur) => {
          if (!(instanceId in cur)) return cur;
          const next = { ...cur };
          delete next[instanceId];
          return next;
        });
      if (!instance) {
        drop();
        continue;
      }
      if (chain.step === "game") {
        if (instance.install_status === "installing" && !chain.gameStarted) {
          setAutoInstalls((cur) =>
            cur[instanceId]
              ? {
                  ...cur,
                  [instanceId]: { ...cur[instanceId], gameStarted: true },
                }
              : cur,
          );
          continue;
        }
        if (instance.install_status === "installed") {
          if (chain.loaderType && chain.loaderVersion) {
            setAutoInstalls((cur) =>
              cur[instanceId]
                ? { ...cur, [instanceId]: { ...cur[instanceId], step: "loader" } }
                : cur,
            );
            if (!loaderSentRef.current.has(instanceId)) {
              loaderSentRef.current.add(instanceId);
              void api
                .installLoader(
                  instanceId,
                  chain.loaderType,
                  chain.loaderVersion,
                )
                .catch((err) => {
                  drop();
                  setAutoInstallError(invokeErrorMessage(err));
                });
            }
          } else {
            drop();
          }
          continue;
        }
        if (
          instance.install_status === "failed" ||
          (instance.install_status === "not_installed" && chain.gameStarted)
        ) {
          drop();
        }
        continue;
      }
      // step === "loader"
      if (
        instance.loader_install_status === "installing" &&
        !chain.loaderStarted
      ) {
        setAutoInstalls((cur) =>
          cur[instanceId]
            ? {
                ...cur,
                [instanceId]: { ...cur[instanceId], loaderStarted: true },
              }
            : cur,
        );
        continue;
      }
      if (
        instance.loader_install_status === "installed" ||
        instance.loader_install_status === "failed" ||
        (instance.loader_install_status === "not_installed" &&
          chain.loaderStarted)
      ) {
        drop();
      }
    }
  }, [instances, autoInstalls]);

  const loaderKind = form.loader_type ?? "";

  // Loader versions for the selected loader + game version, from
  // the loader's official API. Defaults to the recommended
  // build, else the newest stable, else the newest — unless the
  // current choice is still valid.
  useEffect(() => {
    if (!loaderKind || versionsStatus !== "ready") {
      setLoaderVersions([]);
      setLoaderVersionsStatus("idle");
      setLoaderVersionsError(null);
      return;
    }
    let cancelled = false;
    setLoaderVersionsStatus("loading");
    setLoaderVersionsError(null);
    void api
      .getLoaderVersions(loaderKind, form.game_version)
      .then((data) => {
        if (cancelled) return;
        setLoaderVersions(data);
        setLoaderVersionsStatus("ready");
        setForm((f) => {
          if (
            f.loader_version &&
            data.some((v) => v.version === f.loader_version)
          ) {
            return f;
          }
          const pick =
            data.find((v) => v.recommended) ??
            data.find((v) => v.stable) ??
            data[0];
          return { ...f, loader_version: pick ? pick.version : "" };
        });
      })
      .catch((err) => {
        if (cancelled) return;
        setLoaderVersions([]);
        setLoaderVersionsStatus("error");
        setLoaderVersionsError(invokeErrorMessage(err));
      });
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [loaderKind, form.game_version, versionsStatus]);

  function refreshLoaderVersions() {
    setLoaderVersionsStatus("loading");
    setLoaderVersionsError(null);
    void api
      .getLoaderVersions(loaderKind, form.game_version)
      .then((data) => {
        setLoaderVersions(data);
        setLoaderVersionsStatus("ready");
        setForm((f) => {
          if (
            f.loader_version &&
            data.some((v) => v.version === f.loader_version)
          ) {
            return f;
          }
          const pick =
            data.find((v) => v.recommended) ??
            data.find((v) => v.stable) ??
            data[0];
          return { ...f, loader_version: pick ? pick.version : "" };
        });
      })
      .catch((err) => {
        setLoaderVersions([]);
        setLoaderVersionsStatus("error");
        setLoaderVersionsError(invokeErrorMessage(err));
      });
  }

  // Instances with a running Launch job (the game is playing).
  const runningIds = useMemo(
    () =>
      new Set(
        jobs
          .filter(
            (j) =>
              j.job_type === "launch" &&
              (j.state === "queued" || j.state === "running") &&
              j.instance_id,
          )
          .map((j) => j.instance_id as string),
      ),
    [jobs],
  );

  async function handlePlay(instance: InstanceDto) {
    setPlayError(null);
    try {
      await api.launchInstance(instance.id);
      onSelect(instance);
    } catch (err) {
      setPlayError(invokeErrorMessage(err));
    }
  }

  function openInstanceContextMenu(instance: InstanceDto, x: number, y: number) {
    setInstanceActionMessage(null);
    setInstanceActionError(null);
    setInstanceContextMenu({
      instance,
      x: Math.max(8, Math.min(x, window.innerWidth - 220)),
      y: Math.max(8, Math.min(y, window.innerHeight - 250)),
    });
  }

  async function handleOpenInstanceFolder(instance: InstanceDto) {
    setInstanceActionBusy(true);
    setInstanceActionMessage(null);
    setInstanceActionError(null);
    try {
      await api.openInstanceFolder(instance.id);
      setInstanceActionMessage(t("library.folder_opened", { name: instance.name }));
    } catch (err) {
      setInstanceActionError(invokeErrorMessage(err));
    } finally {
      setInstanceActionBusy(false);
    }
  }

  async function handleExportInstance(instance: InstanceDto) {
    setInstanceActionBusy(true);
    setInstanceActionMessage(null);
    setInstanceActionError(null);
    try {
      const record = await api.getInstanceModpack(instance.id);
      if (!record) {
        setInstanceActionError(t("library.no_modpack_to_export"));
        return;
      }
      // Export in the pack's own format when Stratus can write
      // it; anything else (zip / share-code origin) exports as
      // Modrinth, like before.
      const provider =
        record.provider === "curseforge" ? "curseforge" : "modrinth";
      const exported = await api.exportModpack(instance.id, provider);
      setInstanceActionMessage(
        exported.skipped.length > 0
          ? t("library.modpack_exported_with_skipped", {
              path: exported.path,
              count: exported.skipped.length,
            })
          : t("library.modpack_exported", { path: exported.path }),
      );
    } catch (err) {
      setInstanceActionError(invokeErrorMessage(err));
    } finally {
      setInstanceActionBusy(false);
    }
  }

  async function handleDuplicateInstance(instance: InstanceDto) {
    setInstanceActionBusy(true);
    setInstanceActionMessage(null);
    setInstanceActionError(null);
    try {
      const duplicate = await api.duplicateInstance(instance.id);
      await refresh();
      onSelect(duplicate);
      setInstanceActionMessage(t("library.instance_duplicated", { name: instance.name }));
    } catch (err) {
      setInstanceActionError(invokeErrorMessage(err));
    } finally {
      setInstanceActionBusy(false);
    }
  }

  async function handleDeleteInstance() {
    if (!instanceToDelete) return;
    setInstanceActionBusy(true);
    setInstanceActionMessage(null);
    setInstanceActionError(null);
    try {
      await api.deleteInstance(instanceToDelete.id);
      await refresh();
      if (selected?.id === instanceToDelete.id) onSelect(null);
      setInstanceActionMessage(
        t("library.instance_deleted", { name: instanceToDelete.name }),
      );
      setInstanceToDelete(null);
    } catch (err) {
      setInstanceActionError(invokeErrorMessage(err));
    } finally {
      setInstanceActionBusy(false);
    }
  }

  return (
    <div>
      <Hero />

      <section className="section" aria-label={t("library.my_instances")}>
        <div className="section-head">
          <h2>
            <Box size={20} /> {t("library.my_instances")}
          </h2>
          <button
            type="button"
            className="link-button"
            onClick={() => {
              setVersionFilter("all");
              setLoaderFilter("all");
            }}
          >
            {t("library.view_all")} <ArrowRight size={15} />
          </button>
        </div>

        <div className="toolbar" style={{ marginTop: 0 }}>
          <select
            value={versionFilter}
            onChange={(e) => setVersionFilter(e.target.value)}
            aria-label={t("library.filter_version_aria")}
          >
            <option value="all">{t("library.all_versions")}</option>
            {versions.map((v) => (
              <option key={v} value={v}>
                {v}
              </option>
            ))}
          </select>
          <select
            value={loaderFilter}
            onChange={(e) => setLoaderFilter(e.target.value)}
            aria-label={t("library.filter_loader_aria")}
          >
            <option value="all">{t("library.all_loaders")}</option>
            {loaders.map((l) => (
              <option key={l} value={l}>
                {l}
              </option>
            ))}
          </select>
          <select
            value={sort}
            onChange={(e) => handleSortChange(e.target.value as LibrarySort)}
            aria-label={t("library.sort_aria")}
          >
            {SORT_OPTIONS.map((o) => (
              <option key={o.value} value={o.value}>
                {t(o.labelKey)}
              </option>
            ))}
          </select>
          <div
            className="view-toggle"
            role="group"
            aria-label={t("library.view_group_aria")}
          >
            <button
              type="button"
              className={view === "grid" ? "active" : ""}
              aria-pressed={view === "grid"}
              aria-label={t("library.view_grid")}
              title={t("library.view_grid")}
              onClick={() => handleViewChange("grid")}
            >
              <LayoutGrid size={16} />
            </button>
            <button
              type="button"
              className={view === "list" ? "active" : ""}
              aria-pressed={view === "list"}
              aria-label={t("library.view_list")}
              title={t("library.view_list")}
              onClick={() => handleViewChange("list")}
            >
              <List size={16} />
            </button>
          </div>
          <Button variant="primary" onClick={() => setShowCreate(true)}>
            <Plus size={16} /> {t("library.create_instance")}
          </Button>
        </div>

        {status === "loading" && (
          <div className="grid" aria-label={t("library.loading_instances")}>
            {Array.from({ length: 6 }).map((_, i) => (
              <div key={i} className="card skeleton-card" aria-hidden="true">
                <div className="skeleton skeleton-icon" />
                <div className="skeleton skeleton-line" />
                <div className="skeleton skeleton-line short" />
                <div className="skeleton skeleton-button" />
              </div>
            ))}
          </div>
        )}
        {status === "error" && (
          <div className="card state-box error">
            {t("library.load_instances_error", { error: error ?? "" })}
            <div className="toolbar" style={{ justifyContent: "center" }}>
              <Button onClick={() => void refresh()}>{t("library.retry")}</Button>
            </div>
          </div>
        )}
        {status === "empty" && (
          <div className="empty-state">
            <div className="empty-state-icon" aria-hidden="true">
              <Box size={28} />
            </div>
            <h3>{t("library.empty_title")}</h3>
            <p>{t("library.empty_text")}</p>
            <Button variant="primary" onClick={() => setShowCreate(true)}>
              <Plus size={16} /> {t("library.create_first_instance")}
            </Button>
          </div>
        )}
        {status === "ready" && sorted.length === 0 && (
          <div className="card state-box">
            {t("library.no_results")}
          </div>
        )}
        {playError && (
          <div className="card state-box error">{t("library.play_error", { error: playError })}</div>
        )}
        {instanceActionError && (
          <div className="card state-box error">{instanceActionError}</div>
        )}
        {instanceActionMessage && (
          <div className="card state-box">{instanceActionMessage}</div>
        )}
        {autoInstallError && (
          <div className="card state-box error">
            {t("library.autoinstall_error", { error: autoInstallError })}
          </div>
        )}
        {sorted.length > 0 &&
          (view === "list" ? (
            <InstanceList
              instances={sorted}
              selectedId={selected?.id ?? null}
              runningIds={runningIds}
              onSelect={(i) => onSelect(i)}
              onOpenMenu={openInstanceContextMenu}
              onPlay={(i) => void handlePlay(i)}
            />
          ) : (
            <InstanceGrid
              instances={sorted}
              selectedId={selected?.id ?? null}
              runningIds={runningIds}
              onSelect={(i) => onSelect(i)}
              onOpenMenu={openInstanceContextMenu}
              onPlay={(i) => void handlePlay(i)}
            />
          ))}

        {instanceContextMenu && (
          <div
            className="instance-context-backdrop"
            onClick={() => setInstanceContextMenu(null)}
            onContextMenu={(event) => {
              event.preventDefault();
              setInstanceContextMenu(null);
            }}
            role="presentation"
          >
            <div
              className="instance-context-menu"
              role="menu"
              aria-label={t("library.context_menu_aria", {
                name: instanceContextMenu.instance.name,
              })}
              style={{
                left: instanceContextMenu.x,
                top: instanceContextMenu.y,
              }}
              onClick={(event) => event.stopPropagation()}
            >
              <button
                type="button"
                role="menuitem"
                className="instance-context-item"
                disabled={
                  instanceActionBusy ||
                  runningIds.has(instanceContextMenu.instance.id) ||
                  instanceContextMenu.instance.install_status !== "installed" ||
                  (!!instanceContextMenu.instance.loader_type &&
                    instanceContextMenu.instance.loader_install_status !==
                      "installed")
                }
                onClick={() => {
                  const { instance } = instanceContextMenu;
                  setInstanceContextMenu(null);
                  void handlePlay(instance);
                }}
              >
                <Play size={15} /> {t("library.play")}
              </button>
              <button
                type="button"
                role="menuitem"
                className="instance-context-item"
                disabled={instanceActionBusy}
                onClick={() => {
                  const { instance } = instanceContextMenu;
                  setInstanceContextMenu(null);
                  void handleOpenInstanceFolder(instance);
                }}
              >
                <FolderOpen size={15} /> {t("library.open_folder")}
              </button>
              <button
                type="button"
                role="menuitem"
                className="instance-context-item"
                disabled={instanceActionBusy}
                onClick={() => {
                  onSelect(instanceContextMenu.instance);
                  setInstanceContextMenu(null);
                }}
              >
                <Pencil size={15} /> {t("library.edit_details")}
              </button>
              <button
                type="button"
                role="menuitem"
                className="instance-context-item"
                disabled={instanceActionBusy}
                onClick={() => {
                  const { instance } = instanceContextMenu;
                  setInstanceContextMenu(null);
                  void handleExportInstance(instance);
                }}
              >
                <Download size={15} /> {t("library.export_modpack")}
              </button>
              <button
                type="button"
                role="menuitem"
                className="instance-context-item"
                disabled={
                  instanceActionBusy ||
                  runningIds.has(instanceContextMenu.instance.id)
                }
                onClick={() => {
                  const { instance } = instanceContextMenu;
                  setInstanceContextMenu(null);
                  void handleDuplicateInstance(instance);
                }}
              >
                <Copy size={15} /> {t("library.duplicate")}
              </button>
              <div className="instance-context-separator" />
              <button
                type="button"
                role="menuitem"
                className="instance-context-item danger"
                disabled={
                  instanceActionBusy ||
                  runningIds.has(instanceContextMenu.instance.id)
                }
                onClick={() => {
                  setInstanceToDelete(instanceContextMenu.instance);
                  setInstanceContextMenu(null);
                }}
              >
                <Trash2 size={15} /> {t("library.delete")}
              </button>
            </div>
          </div>
        )}
      </section>

      <section className="section" aria-label={t("library.featured_modpacks")}>
        <div className="section-head">
          <h2>
            <Star size={20} /> {t("library.featured_modpacks")}
          </h2>
          <button
            type="button"
            className="link-button"
            onClick={() => onNavigate("modpacks")}
          >
            {t("library.view_more")} <ArrowRight size={15} />
          </button>
        </div>
        {featuredStatus === "loading" && (
          <div className="featured-grid" aria-label={t("library.loading_featured")}>
            {Array.from({ length: 3 }).map((_, i) => (
              <div key={i} className="card skeleton-card" aria-hidden="true">
                <div className="skeleton skeleton-cover" />
                <div className="skeleton skeleton-line" />
                <div className="skeleton skeleton-line short" />
              </div>
            ))}
          </div>
        )}
        {featuredStatus === "error" && (
          <div className="card state-box">
            {t("library.featured_error")}
          </div>
        )}
        {featuredStatus === "empty" && (
          <div className="card state-box">{t("library.featured_empty")}</div>
        )}
        {featuredStatus === "ready" && (
          <div className="featured-grid">
            {featured.map((pack) => (
              <FeaturedCard
                key={`${pack.provider}:${pack.project_id}`}
                pack={pack}
                onOpen={() => onNavigate("modpacks")}
              />
            ))}
          </div>
        )}
      </section>

      {showCreate && (
        <Modal title={t("library.create_instance")} onClose={() => setShowCreate(false)}>
          <div className="form-field">
            <label htmlFor="create-name">{t("library.field_name")}</label>
            <input
              id="create-name"
              value={form.name}
              onChange={(e) => setForm({ ...form, name: e.target.value })}
              placeholder={t("library.name_placeholder")}
            />
          </div>
          <div className="form-field">
            <label htmlFor="create-version">{t("library.field_game_version")}</label>
            <select
              id="create-version"
              value={form.game_version}
              disabled={versionsStatus !== "ready"}
              onChange={(e) => setForm({ ...form, game_version: e.target.value })}
            >
              {versionsStatus === "loading" && (
                <option value={form.game_version}>
                  {t("library.loading_versions")}
                </option>
              )}
              {versionsStatus === "ready" && (
                <>
                  <optgroup label={t("library.releases")}>
                    {releases.map((v) => (
                      <option key={v.id} value={v.id}>
                        {v.id}
                      </option>
                    ))}
                  </optgroup>
                  <optgroup label={t("library.snapshots")}>
                    {snapshots.map((v) => (
                      <option key={v.id} value={v.id}>
                        {v.id}
                      </option>
                    ))}
                  </optgroup>
                </>
              )}
            </select>
            {versionsStatus === "error" && (
              <p style={{ color: "var(--error)" }}>
                {t("library.load_versions_error", {
                  error: versionsError ?? "",
                })}{" "}
                <button
                  type="button"
                  className="link-button"
                  onClick={() => void refreshVersions()}
                >
                  {t("library.retry")}
                </button>
              </p>
            )}
            <p style={{ fontSize: 12 }}>{t("library.versions_note")}</p>
          </div>
          <div className="form-row">
            <div className="form-field">
              <label htmlFor="create-loader">{t("library.field_loader")}</label>
              <select
                id="create-loader"
                value={loaderKind}
                onChange={(e) => {
                  setLoaderVersions([]);
                  setLoaderVersionsStatus("idle");
                  setForm({
                    ...form,
                    loader_type: e.target.value || null,
                    loader_version: e.target.value ? "" : null,
                  });
                }}
              >
                <option value="">Vanilla</option>
                <option value="fabric">Fabric</option>
                <option value="quilt">Quilt</option>
                <option value="forge">Forge</option>
                <option value="neoforge">NeoForge</option>
              </select>
            </div>
            <div className="form-field">
              <label htmlFor="create-loader-version">{t("library.field_loader_version")}</label>
              <select
                id="create-loader-version"
                value={form.loader_version ?? ""}
                disabled={!loaderKind || loaderVersionsStatus === "loading"}
                onChange={(e) =>
                  setForm({ ...form, loader_version: e.target.value })
                }
              >
                {!loaderKind && <option value="">—</option>}
                {loaderKind && loaderVersionsStatus === "loading" && (
                  <option value="">{t("library.loading_versions")}</option>
                )}
                {loaderKind && loaderVersionsStatus === "error" && (
                  <option value="">{t("library.loader_load_failed")}</option>
                )}
                {loaderKind &&
                  loaderVersionsStatus === "ready" &&
                  loaderVersions.length === 0 && (
                    <option value="">
                      {t("library.no_loader_versions", {
                        version: form.game_version,
                      })}
                    </option>
                  )}
                {loaderVersions.map((v) => (
                  <option key={v.version} value={v.version}>
                    {v.version}
                    {v.recommended ? t("library.recommended_suffix") : ""}
                    {!v.stable ? t("library.unstable_suffix") : ""}
                  </option>
                ))}
              </select>
              {loaderKind && loaderVersionsStatus === "error" && (
                <p style={{ color: "var(--error)" }}>
                  {t("library.load_loader_versions_error", {
                    error: loaderVersionsError ?? "",
                  })}{" "}
                  <button
                    type="button"
                    className="link-button"
                    onClick={() => void refreshLoaderVersions()}
                  >
                    {t("library.retry")}
                  </button>
                </p>
              )}
              {loaderKind && loaderVersionsStatus === "ready" && (
                <p style={{ fontSize: 12 }}>
                  {loaderKind === "forge" || loaderKind === "neoforge"
                    ? t("library.forge_note")
                    : t("library.loader_versions_note")}
                </p>
              )}
            </div>
          </div>
          <div className="form-row">
            <div className="form-field">
              <label htmlFor="create-min">{t("library.field_memory_min")}</label>
              <input
                id="create-min"
                type="number"
                value={form.memory_min_mb ?? defaultMemory.min}
                onChange={(e) =>
                  setForm({ ...form, memory_min_mb: Number(e.target.value) })
                }
              />
            </div>
            <div className="form-field">
              <label htmlFor="create-max">{t("library.field_memory_max")}</label>
              <input
                id="create-max"
                type="number"
                value={form.memory_max_mb ?? defaultMemory.max}
                onChange={(e) =>
                  setForm({ ...form, memory_max_mb: Number(e.target.value) })
                }
              />
            </div>
          </div>
          {formError && <p style={{ color: "var(--error)" }}>{formError}</p>}
          <p>{t("library.create_note")}</p>
          <div className="modal-actions">
            <Button onClick={() => setShowCreate(false)}>{t("library.cancel")}</Button>
            <Button
              variant="primary"
              onClick={handleCreate}
              disabled={
                busy ||
                !form.name.trim() ||
                versionsStatus !== "ready" ||
                (loaderKind !== "" &&
                  (!form.loader_version ||
                    loaderVersionsStatus !== "ready"))
              }
              title={
                versionsStatus !== "ready"
                  ? t("library.wait_versions_title")
                  : loaderKind !== "" && loaderVersionsStatus !== "ready"
                    ? t("library.wait_loader_versions_title")
                    : undefined
              }
            >
              {t("library.create_and_install")}
            </Button>
          </div>
        </Modal>
      )}

      {instanceToDelete && (
        <Modal
          title={t("library.delete_title")}
          onClose={() => {
            if (!instanceActionBusy) setInstanceToDelete(null);
          }}
        >
          <p>
            {t("library.delete_confirm", { name: instanceToDelete.name })}
          </p>
          {instanceActionError && (
            <p style={{ color: "var(--error)" }}>{instanceActionError}</p>
          )}
          <div className="modal-actions">
            <Button
              onClick={() => setInstanceToDelete(null)}
              disabled={instanceActionBusy}
            >
              {t("library.cancel")}
            </Button>
            <Button
              variant="danger"
              onClick={() => void handleDeleteInstance()}
              disabled={instanceActionBusy}
            >
              <Trash2 size={14} /> {t("library.delete_instance_button")}
            </Button>
          </div>
        </Modal>
      )}
    </div>
  );
}
