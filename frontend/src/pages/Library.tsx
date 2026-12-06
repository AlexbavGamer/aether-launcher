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

const SORT_OPTIONS: { value: LibrarySort; label: string }[] = [
  { value: "name", label: "Nome (A–Z)" },
  { value: "game_version", label: "Versão do jogo" },
  { value: "created_new", label: "Criação: mais recente" },
  { value: "created_old", label: "Criação: mais antiga" },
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
      "aether-library-sort",
      "name",
      SORT_OPTIONS.map((o) => o.value),
    ),
  );
  const [view, setView] = useState<LibraryView>(() =>
    readStored<LibraryView>("aether-library-view", "grid", ["grid", "list"]),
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
      window.localStorage.setItem("aether-library-sort", value);
    } catch {
      // Persistence is best-effort.
    }
  }

  function handleViewChange(next: LibraryView) {
    setView(next);
    try {
      window.localStorage.setItem("aether-library-view", next);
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
      setInstanceActionMessage(`Pasta de "${instance.name}" aberta.`);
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
        setInstanceActionError(
          "Esta instância não tem um modpack importado para exportar.",
        );
        return;
      }
      const exported = await api.exportModpack(instance.id, "modrinth");
      setInstanceActionMessage(
        exported.skipped.length > 0
          ? `Modpack exportado para ${exported.path} (${exported.skipped.length} arquivo(s) não representado(s)).`
          : `Modpack exportado para ${exported.path}.`,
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
      setInstanceActionMessage(`Instância "${instance.name}" duplicada.`);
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
      setInstanceActionMessage(`Instância "${instanceToDelete.name}" excluída.`);
      setInstanceToDelete(null);
    } catch (err) {
      setInstanceActionError(invokeErrorMessage(err));
    } finally {
      setInstanceActionBusy(false);
    }
  }

  return (
    <div className="library-page">
      <Hero />

      <section className="section" aria-label="Minhas Instâncias">
        <div className="section-head">
          <h2>
            <Box size={20} /> Minhas Instâncias
          </h2>
          <button
            type="button"
            className="link-button"
            onClick={() => {
              setVersionFilter("all");
              setLoaderFilter("all");
            }}
          >
            Ver todas <ArrowRight size={15} />
          </button>
        </div>

        <div className="toolbar" style={{ marginTop: 0 }}>
          <select
            value={versionFilter}
            onChange={(e) => setVersionFilter(e.target.value)}
            aria-label="Filtrar por versão"
          >
            <option value="all">Todas as versões</option>
            {versions.map((v) => (
              <option key={v} value={v}>
                {v}
              </option>
            ))}
          </select>
          <select
            value={loaderFilter}
            onChange={(e) => setLoaderFilter(e.target.value)}
            aria-label="Filtrar por loader"
          >
            <option value="all">Todos os loaders</option>
            {loaders.map((l) => (
              <option key={l} value={l}>
                {l}
              </option>
            ))}
          </select>
          <select
            value={sort}
            onChange={(e) => handleSortChange(e.target.value as LibrarySort)}
            aria-label="Ordenar instâncias"
          >
            {SORT_OPTIONS.map((o) => (
              <option key={o.value} value={o.value}>
                {o.label}
              </option>
            ))}
          </select>
          <div
            className="view-toggle"
            role="group"
            aria-label="Visualização das instâncias"
          >
            <button
              type="button"
              className={view === "grid" ? "active" : ""}
              aria-pressed={view === "grid"}
              aria-label="Visualização em grade"
              title="Visualização em grade"
              onClick={() => handleViewChange("grid")}
            >
              <LayoutGrid size={16} />
            </button>
            <button
              type="button"
              className={view === "list" ? "active" : ""}
              aria-pressed={view === "list"}
              aria-label="Visualização em lista"
              title="Visualização em lista"
              onClick={() => handleViewChange("list")}
            >
              <List size={16} />
            </button>
          </div>
          <Button variant="primary" onClick={() => setShowCreate(true)}>
            <Plus size={16} /> Criar instância
          </Button>
        </div>

        {status === "loading" && (
          <div className="grid" aria-label="Carregando instâncias">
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
            Não foi possível carregar as instâncias: {error}
            <div className="toolbar" style={{ justifyContent: "center" }}>
              <Button onClick={refresh}>Tentar novamente</Button>
            </div>
          </div>
        )}
        {status === "empty" && (
          <div className="empty-state">
            <div className="empty-state-icon" aria-hidden="true">
              <Box size={28} />
            </div>
            <h3>Nenhuma instância ainda</h3>
            <p>
              Crie sua primeira instância para instalar o Minecraft e
              começar a jogar.
            </p>
            <Button variant="primary" onClick={() => setShowCreate(true)}>
              <Plus size={16} /> Criar primeira instância
            </Button>
          </div>
        )}
        {status === "ready" && sorted.length === 0 && (
          <div className="card state-box">
            Nenhuma instância corresponde à busca ou aos filtros.
          </div>
        )}
        {playError && (
          <div className="card state-box error">Não foi possível iniciar o jogo: {playError}</div>
        )}
        {instanceActionError && (
          <div className="card state-box error">{instanceActionError}</div>
        )}
        {instanceActionMessage && (
          <div className="card state-box">{instanceActionMessage}</div>
        )}
        {autoInstallError && (
          <div className="card state-box error">
            Não foi possível iniciar a instalação: {autoInstallError}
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
              aria-label={`Ações de ${instanceContextMenu.instance.name}`}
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
                <Play size={15} /> Jogar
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
                <FolderOpen size={15} /> Abrir pasta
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
                <Pencil size={15} /> Editar detalhes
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
                <Download size={15} /> Exportar modpack (.mrpack)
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
                <Copy size={15} /> Duplicar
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
                <Trash2 size={15} /> Excluir
              </button>
            </div>
          </div>
        )}
      </section>

      <section className="section" aria-label="Modpacks em Destaque">
        <div className="section-head">
          <h2>
            <Star size={20} /> Modpacks em Destaque
          </h2>
          <button
            type="button"
            className="link-button"
            onClick={() => onNavigate("modpacks")}
          >
            Ver mais <ArrowRight size={15} />
          </button>
        </div>
        {featuredStatus === "loading" && (
          <div className="featured-grid" aria-label="Carregando modpacks em destaque">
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
            Não foi possível carregar os modpacks em destaque agora — tente na página
            Modpacks.
          </div>
        )}
        {featuredStatus === "empty" && (
          <div className="card state-box">Nenhum modpack em destaque no momento.</div>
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
        <Modal title="Criar instância" onClose={() => setShowCreate(false)}>
          <div className="form-field">
            <label htmlFor="create-name">Nome</label>
            <input
              id="create-name"
              value={form.name}
              onChange={(e) => setForm({ ...form, name: e.target.value })}
              placeholder="Ex.: Vanilla 1.21.1"
            />
          </div>
          <div className="form-field">
            <label htmlFor="create-version">Versão do Minecraft</label>
            <select
              id="create-version"
              value={form.game_version}
              disabled={versionsStatus !== "ready"}
              onChange={(e) => setForm({ ...form, game_version: e.target.value })}
            >
              {versionsStatus === "loading" && (
                <option value={form.game_version}>
                  Carregando versões…
                </option>
              )}
              {versionsStatus === "ready" && (
                <>
                  <optgroup label="Releases">
                    {releases.map((v) => (
                      <option key={v.id} value={v.id}>
                        {v.id}
                      </option>
                    ))}
                  </optgroup>
                  <optgroup label="Snapshots">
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
                Não foi possível carregar as versões do Minecraft:{" "}
                {versionsError}{" "}
                <button
                  type="button"
                  className="link-button"
                  onClick={() => void refreshVersions()}
                >
                  Tentar novamente
                </button>
              </p>
            )}
            <p style={{ fontSize: 12 }}>
              Versões reais do manifesto oficial da Mojang — releases e
              snapshots.
            </p>
          </div>
          <div className="form-row">
            <div className="form-field">
              <label htmlFor="create-loader">Loader</label>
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
              <label htmlFor="create-loader-version">Versão do loader</label>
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
                  <option value="">Carregando versões…</option>
                )}
                {loaderKind && loaderVersionsStatus === "error" && (
                  <option value="">Falha ao carregar</option>
                )}
                {loaderKind &&
                  loaderVersionsStatus === "ready" &&
                  loaderVersions.length === 0 && (
                    <option value="">
                      Sem versões para o Minecraft {form.game_version}
                    </option>
                  )}
                {loaderVersions.map((v) => (
                  <option key={v.version} value={v.version}>
                    {v.version}
                    {v.recommended ? " (recomendada)" : ""}
                    {!v.stable ? " (instável)" : ""}
                  </option>
                ))}
              </select>
              {loaderKind && loaderVersionsStatus === "error" && (
                <p style={{ color: "var(--error)" }}>
                  Não foi possível carregar as versões do loader:{" "}
                  {loaderVersionsError}{" "}
                  <button
                    type="button"
                    className="link-button"
                    onClick={() => void refreshLoaderVersions()}
                  >
                    Tentar novamente
                  </button>
                </p>
              )}
              {loaderKind && loaderVersionsStatus === "ready" && (
                <p style={{ fontSize: 12 }}>
                  {loaderKind === "forge" || loaderKind === "neoforge"
                    ? "Forge e NeoForge são instalados pelo Aether a partir dos dados prontos do Prism Meta (bibliotecas do Maven oficial, validadas por hash) — nenhum instalador oficial é executado."
                    : "Versões reais da API oficial do loader."}
                </p>
              )}
            </div>
          </div>
          <div className="form-row">
            <div className="form-field">
              <label htmlFor="create-min">Memória mínima (MB)</label>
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
              <label htmlFor="create-max">Memória máxima (MB)</label>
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
          <p>
            Ao criar, a instalação do jogo começa automaticamente e
            a instância fica pronta para jogar quando terminar — se
            escolheu um loader, ele é instalado em seguida. Dá para
            acompanhar o progresso e cancelar no painel de detalhes
            da instância.
          </p>
          <div className="modal-actions">
            <Button onClick={() => setShowCreate(false)}>Cancelar</Button>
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
                  ? "Aguarde as versões do Minecraft carregarem"
                  : loaderKind !== "" && loaderVersionsStatus !== "ready"
                    ? "Aguarde as versões do loader carregarem"
                    : undefined
              }
            >
              Criar e instalar
            </Button>
          </div>
        </Modal>
      )}

      {instanceToDelete && (
        <Modal
          title="Excluir instância?"
          onClose={() => {
            if (!instanceActionBusy) setInstanceToDelete(null);
          }}
        >
          <p>
            Excluir “{instanceToDelete.name}” remove o diretório da instância e
            todos os arquivos dentro dele. Esta ação não pode ser desfeita.
          </p>
          {instanceActionError && (
            <p style={{ color: "var(--error)" }}>{instanceActionError}</p>
          )}
          <div className="modal-actions">
            <Button
              onClick={() => setInstanceToDelete(null)}
              disabled={instanceActionBusy}
            >
              Cancelar
            </Button>
            <Button
              variant="danger"
              onClick={() => void handleDeleteInstance()}
              disabled={instanceActionBusy}
            >
              <Trash2 size={14} /> Excluir instância
            </Button>
          </div>
        </Modal>
      )}
    </div>
  );
}
