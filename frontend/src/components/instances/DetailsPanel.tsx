import { useEffect, useState } from "react";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import {
  AlertTriangle,
  Archive,
  Box,
  CheckCircle2,
  ChevronDown,
  Copy,
  Cpu,
  Download,
  Folder,
  Gamepad2,
  Globe,
  Monitor,
  Pencil,
  Play,
  Puzzle,
  Server,
  Square,
  Trash2,
  Users,
  X,
} from "lucide-react";
import { api, invokeErrorMessage } from "../../services/tauri";
import { useTranslation } from "../../i18n";
import type {
  AccountDto,
  InstanceDto,
  JavaRuntimeDto,
  JobDto,
  LoaderVersionDto,
  MemoryMeasurementDto,
  MemorySuggestionDto,
  ModpackRecordDto,
  ServerDto,
  ServerStatusDto,
} from "../../types";
import { useLaunch } from "../../hooks/useLaunch";
import { useGameVersions } from "../../hooks/useGameVersions";
import { Button } from "../common/Button";
import { ProgressBar } from "../common/ProgressBar";
import { instanceCoverGradient, InstanceIcon } from "./InstanceIcon";
import { formatMemoryMb } from "./instanceStatus";
import { ContentManager, type ContentCounts } from "./ContentManager";

/**
 * Right-hand details panel from the mockup.
 *
 * - Cover: our own gradient + instance icon (no third-party art).
 * - Instalação: real install state (Phase 2). Vanilla instances
 *   can be installed here; the button starts a real `install_game`
 *   job and the panel shows its live progress and stage. A failed
 *   install shows the backend error and a retry button.
 * - Jogar: the big purple button really launches the game (Phase
 *   3) for installed Vanilla instances, when a suitable Java is
 *   available. While the game runs it becomes Parar. The live
 *   game log lives on the Logs page, not here. The session uses
 *   the default Microsoft account (Phase 4) when one is selected,
 *   and is offline otherwise — the note under the button says which.
 * - Java: only runtimes the launcher itself downloaded
 *   (`<data-root>/java/`) can be picked per instance (or left on
 *   Automático); the requirement comes from the installed
 *   version's metadata. When the required Java is missing, the
 *   launch downloads it automatically.
 * - Conteúdo counts are real values, loaded from the backend
 *   (Phase 7), and the Mods / Resource Packs / Shaders / Mundos
 *   tabs manage the instance's real content.
 * - Duplicar copies the whole instance (Phase 7); Backup exports
 *   a ZIP with the instance's user data and Restaurar imports one.
 * - Editar renames (real); Excluir deletes with confirmation (real).
 */
export function DetailsPanel({
  instance,
  jobs,
  onChanged,
  onClose,
}: {
  instance: InstanceDto;
  jobs: JobDto[];
  onChanged: () => void;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const [renaming, setRenaming] = useState(false);
  const [newName, setNewName] = useState(instance.name);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [defaultAccount, setDefaultAccount] = useState<AccountDto | null>(null);
  const [counts, setCounts] = useState<ContentCounts | null>(null);
  const [backupMessage, setBackupMessage] = useState<string | null>(null);
  const [restorePath, setRestorePath] = useState("");
  const [showRestoreInput, setShowRestoreInput] = useState(false);
  // T-1: the import record of this instance (null when it was
  // not imported from a modpack) + export state.
  const [modpackRecord, setModpackRecord] = useState<ModpackRecordDto | null>(null);
  const [exportProvider, setExportProvider] = useState<"modrinth" | "curseforge">("modrinth");
  const [exportMessage, setExportMessage] = useState<string | null>(null);
  // Managed Java runtimes (downloaded by Stratus) + download state.
  const [runtimes, setRuntimes] = useState<JavaRuntimeDto[]>([]);
  const [runtimeBusy, setRuntimeBusy] = useState(false);
  const [runtimeMessage, setRuntimeMessage] = useState<string | null>(null);
  // Quick join: saved servers (`servers.dat`) + their ping
  // status, for the menu next to Jogar.
  const [serverMenuOpen, setServerMenuOpen] = useState(false);
  const [servers, setServers] = useState<ServerDto[] | null>(null);
  const [serversLoading, setServersLoading] = useState(false);
  const [serversError, setServersError] = useState<string | null>(null);
  const [serverStatus, setServerStatus] = useState<
    Record<string, ServerStatusDto>
  >({});
  // Memória automática: estimativa a partir dos mods instalados
  // + medição real da última sessão. Carregadas quando o painel
  // abre/troca de instância; nada é aplicado sozinho.
  const [memorySuggestion, setMemorySuggestion] =
    useState<MemorySuggestionDto | null>(null);
  const [memorySuggestionError, setMemorySuggestionError] =
    useState<string | null>(null);
  const [memoryMeasurement, setMemoryMeasurement] =
    useState<MemoryMeasurementDto | null>(null);
  const [memoryApplying, setMemoryApplying] = useState(false);
  const [memoryMessage, setMemoryMessage] = useState<string | null>(null);
  // Edição manual de memória (MB): começa com os valores atuais
  // da instância e é resetada quando o painel troca de instância.
  const [memoryMinInput, setMemoryMinInput] = useState(
    String(instance.memory_min_mb),
  );
  const [memoryMaxInput, setMemoryMaxInput] = useState(
    String(instance.memory_max_mb),
  );
  // Loader picker: a Vanilla instance can gain a loader here,
  // and an instance with a loader can swap it. The kind/version
  // are picked here (not frozen at creation); the install itself
  // reuses the `install_loader` job. No version limit is imposed
  // in the UI — the backend decides what a game version
  // supports (1.6.4 and older stay `Unsupported`).
  const [loaderKind, setLoaderKind] = useState(
    instance.loader_type ?? "fabric",
  );
  const [loaderVersion, setLoaderVersion] = useState(
    instance.loader_version ?? "",
  );
  const [loaderVersions, setLoaderVersions] = useState<LoaderVersionDto[]>(
    [],
  );
  const [loaderVersionsStatus, setLoaderVersionsStatus] = useState<
    "idle" | "loading" | "ready" | "error"
  >("idle");
  const [loaderVersionsError, setLoaderVersionsError] = useState<
    string | null
  >(null);
  const [showLoaderChange, setShowLoaderChange] = useState(false);
  // Minecraft version change: the game is reinstalled for the
  // new version and the loader is cleared (it belongs to the old
  // version). Versions come from the shared `useGameVersions`
  // hook (same list as the create form).
  const {
    releases: gameReleases,
    snapshots: gameSnapshots,
    status: gameVersionsStatus,
    error: gameVersionsError,
    refresh: refreshGameVersions,
  } = useGameVersions();
  const [newGameVersion, setNewGameVersion] = useState(instance.game_version);
  const [showVersionChange, setShowVersionChange] = useState(false);

  useEffect(() => {
    let cancelled = false;
    setMemorySuggestion(null);
    setMemorySuggestionError(null);
    setMemoryMeasurement(null);
    setMemoryMessage(null);
    setMemoryMinInput(String(instance.memory_min_mb));
    setMemoryMaxInput(String(instance.memory_max_mb));
    void api
      .suggestInstanceMemory(instance.id)
      .then((suggestion) => {
        if (!cancelled) setMemorySuggestion(suggestion);
      })
      .catch((err: unknown) => {
        if (!cancelled) setMemorySuggestionError(invokeErrorMessage(err));
      });
    void api
      .getMemoryMeasurement(instance.id)
      .then((measurement) => {
        if (!cancelled) setMemoryMeasurement(measurement);
      })
      .catch(() => {
        // A medição é um extra: se falhar, o painel segue sem
        // ela em vez de mostrar erro.
      });
    return () => {
      cancelled = true;
    };
  }, [instance.id]);

  async function applyMemory(minMb: number, maxMb: number) {
    setMemoryApplying(true);
    setMemoryMessage(null);
    try {
      await api.setInstanceMemory(instance.id, minMb, maxMb);
      setMemoryMessage(
        t("details.memory_updated", {
          min: formatMemoryMb(minMb),
          max: formatMemoryMb(maxMb),
        }),
      );
      onChanged();
    } catch (err: unknown) {
      setMemoryMessage(
        `${t("details.memory_apply_failed_prefix")} ${invokeErrorMessage(err)}`,
      );
    } finally {
      setMemoryApplying(false);
    }
  }

  // Salva os valores digitados (MB). Validação espelha o backend
  // (`validate_memory`: mínimo 256–65536, máximo >= mínimo e
  // <= 65536); o erro do backend, se houver, aparece do mesmo
  // jeito em `memoryMessage`.
  async function saveMemory() {
    const minMb = Number.parseInt(memoryMinInput, 10);
    const maxMb = Number.parseInt(memoryMaxInput, 10);
    if (
      !Number.isInteger(minMb) ||
      !Number.isInteger(maxMb) ||
      minMb < 256 ||
      minMb > 65_536 ||
      maxMb < minMb ||
      maxMb > 65_536
    ) {
      setMemoryMessage(t("details.memory_invalid"));
      return;
    }
    await applyMemory(minMb, maxMb);
  }
  const { running, exitCode, requiredJavaMajor } = useLaunch(
    instance.id,
  );

  // Default Microsoft account, for the session note under Jogar.
  useEffect(() => {
    let cancelled = false;
    void api
      .getDefaultAccount()
      .then((account) => {
        if (!cancelled) setDefaultAccount(account);
      })
      .catch(() => {
        if (!cancelled) setDefaultAccount(null);
      });
    return () => {
      cancelled = true;
    };
  }, [instance.id]);

  // Quick join: when the server menu opens, load the saved
  // servers (`servers.dat`) and ping each one in parallel; the
  // rows update as the pings answer, and a dead server just shows
  // "Offline" instead of blocking the list.
  useEffect(() => {
    if (!serverMenuOpen) return;
    let cancelled = false;
    setServersLoading(true);
    setServersError(null);
    setServerStatus({});
    void api
      .listInstanceServers(instance.id)
      .then((data) => {
        if (cancelled) return;
        setServers(data);
        setServersLoading(false);
        for (const server of data) {
          const key = `${server.address}:${server.port}`;
          void api
            .pingMinecraftServer(server.address, server.port)
            .then((status) => {
              if (cancelled) return;
              setServerStatus((prev) => ({ ...prev, [key]: status }));
            })
            .catch(() => {
              if (cancelled) return;
              setServerStatus((prev) => ({
                ...prev,
                [key]: { api_version: 1, online: false },
              }));
            });
        }
      })
      .catch((err) => {
        if (cancelled) return;
        setServers([]);
        setServersLoading(false);
        setServersError(invokeErrorMessage(err));
      });
    return () => {
      cancelled = true;
    };
  }, [serverMenuOpen, instance.id]);

  // Esc closes the quick-join menu.
  useEffect(() => {
    if (!serverMenuOpen) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") setServerMenuOpen(false);
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [serverMenuOpen]);

  // Managed Java runtimes, for the per-instance selector.
  useEffect(() => {
    let cancelled = false;
    void api
      .listJavaRuntimes()
      .then((data) => {
        if (!cancelled) setRuntimes(data);
      })
      .catch(() => {
        if (!cancelled) setRuntimes([]);
      });
    return () => {
      cancelled = true;
    };
  }, [instance.id]);

  // T-1: import record of this instance, for the Modpack section.
  useEffect(() => {
    let cancelled = false;
    void api
      .getInstanceModpack(instance.id)
      .then((record) => {
        if (!cancelled) setModpackRecord(record);
      })
      .catch(() => {
        if (!cancelled) setModpackRecord(null);
      });
    return () => {
      cancelled = true;
    };
  }, [instance.id]);

  const installJob = jobs.find(
    (j) =>
      j.job_type === "install_game" &&
      j.instance_id === instance.id &&
      (j.state === "queued" || j.state === "running"),
  );
  // The backend status is the source of truth; the live job only
  // supplies progress while the install is running.
  const installing = instance.install_status === "installing" || installJob !== undefined;

  // Phase 5: loader install job + state.
  const loaderJob = jobs.find(
    (j) =>
      j.job_type === "install_loader" &&
      j.instance_id === instance.id &&
      (j.state === "queued" || j.state === "running"),
  );
  const loaderInstalling =
    instance.loader_install_status === "installing" || loaderJob !== undefined;
  const loaderInstalled = instance.loader_install_status === "installed";
  // D-11: an import can finish `Completed` with the loader
  // failed (the game and the pack files are installed, the
  // loader error stays on the instance). The banner below the
  // Jogar button and the Loader section both surface it, so
  // the instance never looks "fully installed" by mistake.

  // Reset the picker when another instance is selected.
  useEffect(() => {
    setLoaderKind(instance.loader_type ?? "fabric");
    setLoaderVersion(instance.loader_version ?? "");
    setLoaderVersions([]);
    setLoaderVersionsStatus("idle");
    setLoaderVersionsError(null);
    setShowLoaderChange(false);
    setNewGameVersion(instance.game_version);
    setShowVersionChange(false);
    // Only the identity matters here: the values come from the
    // instance record, and the fetch effect below refetches.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [instance.id]);

  // Loader versions for the picked kind + this instance's game
  // version, from the loader's official API (same as the create
  // form). When the fresh list arrives, the picked version is
  // kept when it is still valid, otherwise the recommended
  // version (or the first) is selected.
  useEffect(() => {
    if (!loaderKind) {
      setLoaderVersions([]);
      setLoaderVersionsStatus("idle");
      setLoaderVersionsError(null);
      return;
    }
    let cancelled = false;
    setLoaderVersionsStatus("loading");
    setLoaderVersionsError(null);
    void api
      .getLoaderVersions(loaderKind, instance.game_version)
      .then((data) => {
        if (cancelled) return;
        setLoaderVersions(data);
        setLoaderVersionsStatus("ready");
        setLoaderVersion((current) => {
          if (current && data.some((v) => v.version === current)) {
            return current;
          }
          const recommended =
            data.find((v) => v.recommended) ?? data[0];
          return recommended ? recommended.version : "";
        });
      })
      .catch((err: unknown) => {
        if (cancelled) return;
        setLoaderVersions([]);
        setLoaderVersionsStatus("error");
        setLoaderVersionsError(invokeErrorMessage(err));
      });
    return () => {
      cancelled = true;
    };
  }, [loaderKind, instance.game_version, instance.id]);

  function refreshLoaderVersions() {
    if (!loaderKind) return;
    setLoaderVersionsStatus("loading");
    setLoaderVersionsError(null);
    void api
      .getLoaderVersions(loaderKind, instance.game_version)
      .then((data) => {
        setLoaderVersions(data);
        setLoaderVersionsStatus("ready");
        setLoaderVersion((current) => {
          if (current && data.some((v) => v.version === current)) {
            return current;
          }
          const recommended =
            data.find((v) => v.recommended) ?? data[0];
          return recommended ? recommended.version : "";
        });
      })
      .catch((err: unknown) => {
        setLoaderVersions([]);
        setLoaderVersionsStatus("error");
        setLoaderVersionsError(invokeErrorMessage(err));
      });
  }

  async function handleExportModpack() {
    setBusy(true);
    setError(null);
    setExportMessage(null);
    try {
      const out = await api.exportModpack(instance.id, exportProvider);
      setExportMessage(t("details.modpack_exported", { path: out.path }));
      if (out.skipped.length > 0) {
        setExportMessage(
          t("details.modpack_exported_skipped", {
            path: out.path,
            count: out.skipped.length,
          }),
        );
      }
    } catch (err) {
      setError(invokeErrorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  async function handleInstallJavaRuntime() {
    setRuntimeBusy(true);
    setRuntimeMessage(null);
    setError(null);
    try {
      const runtime = await api.installJavaRuntimeForInstance(instance.id);
      setRuntimeMessage(
        t("details.runtime_downloaded", {
          version: runtime.version,
          component: runtime.component,
          path: runtime.path,
        }),
      );
      const data = await api.listJavaRuntimes();
      setRuntimes(data);
    } catch (err) {
      setError(invokeErrorMessage(err));
    } finally {
      setRuntimeBusy(false);
    }
  }

  async function handleRename() {
    setBusy(true);
    setError(null);
    try {
      await api.renameInstance(instance.id, newName.trim());
      setRenaming(false);
      onChanged();
    } catch (err) {
      setError(invokeErrorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  async function handleDelete() {
    setBusy(true);
    setError(null);
    try {
      await api.deleteInstance(instance.id);
      onChanged();
      onClose();
    } catch (err) {
      setError(invokeErrorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  async function handleInstall() {
    setBusy(true);
    setError(null);
    try {
      await api.installVanilla(instance.id);
      onChanged();
    } catch (err) {
      setError(invokeErrorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  async function handleCancelInstall() {
    if (!installJob) return;
    setBusy(true);
    setError(null);
    try {
      await api.cancelJob(installJob.id);
      onChanged();
    } catch (err) {
      setError(invokeErrorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  // Install the loader picked in the Loader section (kind +
  // version chosen here, not frozen at creation).
  async function handleInstallLoaderPicked() {
    if (!loaderKind || !loaderVersion) return;
    setBusy(true);
    setError(null);
    try {
      await api.installLoader(instance.id, loaderKind, loaderVersion);
      setShowLoaderChange(false);
      onChanged();
    } catch (err) {
      setError(invokeErrorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  // Swap the loader: the backend refuses to install over an
  // installed loader, so this is remove-then-install, in order.
  // The old loader is gone even if the install fails afterwards
  // — the intro text above the form says so.
  async function handleChangeLoader() {
    if (!loaderKind || !loaderVersion) return;
    setBusy(true);
    setError(null);
    try {
      await api.removeLoader(instance.id);
      await api.installLoader(instance.id, loaderKind, loaderVersion);
      setShowLoaderChange(false);
      onChanged();
    } catch (err) {
      setError(invokeErrorMessage(err));
      onChanged();
    } finally {
      setBusy(false);
    }
  }

  async function handleChangeGameVersion() {
    if (!newGameVersion || newGameVersion === instance.game_version) return;
    setBusy(true);
    setError(null);
    try {
      await api.changeGameVersion(instance.id, newGameVersion);
      setShowVersionChange(false);
      onChanged();
    } catch (err) {
      setError(invokeErrorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  async function handleCancelLoaderInstall() {
    if (!loaderJob) return;
    setBusy(true);
    setError(null);
    try {
      await api.cancelJob(loaderJob.id);
      onChanged();
    } catch (err) {
      setError(invokeErrorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  async function handleVerifyLoader() {
    setBusy(true);
    setError(null);
    try {
      await api.verifyLoaderInstall(instance.id);
      onChanged();
    } catch (err) {
      setError(invokeErrorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  async function handleRemoveLoader() {
    setBusy(true);
    setError(null);
    try {
      await api.removeLoader(instance.id);
      setLoaderKind("fabric");
      setLoaderVersion("");
      setShowLoaderChange(false);
      onChanged();
    } catch (err) {
      setError(invokeErrorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  async function handlePlay() {
    setBusy(true);
    setError(null);
    try {
      await api.launchInstance(instance.id);
      onChanged();
    } catch (err) {
      setError(invokeErrorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  /// Quick join: launch the game direct-connecting to a saved
  /// server (quick play `--quickPlayMultiplayer <host:port>` on
  /// 1.20+, `--server <host> --port <port>` on older versions —
  /// the backend picks by the version's metadata). IPv6 literals
  /// go in brackets so the backend parses host and port apart.
  async function handlePlayOnServer(server: ServerDto) {
    setServerMenuOpen(false);
    setBusy(true);
    setError(null);
    try {
      const target = server.address.includes(":")
        ? `[${server.address}]:${server.port}`
        : `${server.address}:${server.port}`;
      await api.launchInstance(instance.id, target);
      onChanged();
    } catch (err) {
      setError(invokeErrorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  async function handleStop() {
    setBusy(true);
    setError(null);
    try {
      await api.stopInstance(instance.id);
      onChanged();
    } catch (err) {
      setError(invokeErrorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  async function handleJavaChange(value: string) {
    setBusy(true);
    setError(null);
    try {
      await api.setInstanceJava(instance.id, value === "" ? null : value);
      onChanged();
    } catch (err) {
      setError(invokeErrorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  async function handleDuplicate() {
    setBusy(true);
    setError(null);
    setBackupMessage(null);
    try {
      const copy = await api.duplicateInstance(instance.id);
      setBackupMessage(t("details.copy_created", { name: copy.name }));
      onChanged();
    } catch (err) {
      setError(invokeErrorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  async function handleBackup() {
    setBusy(true);
    setError(null);
    setBackupMessage(null);
    try {
      const out = await api.backupInstance(instance.id);
      setBackupMessage(t("details.backup_saved", { path: out.path }));
    } catch (err) {
      setError(invokeErrorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  async function handleRestorePick() {
    try {
      const picked = await openDialog({
        multiple: false,
        directory: false,
        filters: [{ name: t("details.backup_filter"), extensions: ["zip"] }],
      });
      if (typeof picked === "string" && picked.length > 0) {
        await handleRestore(picked);
      }
    } catch {
      setShowRestoreInput(true);
    }
  }

  async function handleRestore(zipPath: string) {
    const path = zipPath.trim();
    if (!path) {
      setError(t("details.choose_backup_first"));
      return;
    }
    setBusy(true);
    setError(null);
    setBackupMessage(null);
    try {
      const restored = await api.restoreInstance(path);
      setBackupMessage(
        t("details.backup_restored", { name: restored.name }),
      );
      setRestorePath("");
      setShowRestoreInput(false);
      onChanged();
    } catch (err) {
      setError(invokeErrorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  const isVanilla = !instance.loader_type;
  const installed = instance.install_status === "installed";
  const canPlay =
    installed && !installing && !running && (isVanilla || loaderInstalled);
  const playDisabledReason = !installed
    ? t("details.play_disabled_install_game")
    : !isVanilla && !loaderInstalled
      ? t("details.play_disabled_install_loader")
      : running
        ? t("details.play_disabled_running")
        : undefined;

  // Loader picker, shared by the add flow (Vanilla instance) and
  // the swap flow (installed loader + "Trocar loader"). Only one
  // of the two forms is on screen at a time, so the ids below
  // never collide.
  const loaderPicker = (
    <>
      <div className="form-field">
        <label htmlFor="loader-kind">{t("details.loader_type_label")}</label>
        <select
          id="loader-kind"
          value={loaderKind}
          onChange={(e) => {
            setLoaderKind(e.target.value);
            setLoaderVersion("");
          }}
          disabled={busy || running}
        >
          <option value="fabric">Fabric</option>
          <option value="quilt">Quilt</option>
          <option value="forge">Forge</option>
          <option value="neoforge">NeoForge</option>
        </select>
      </div>
      <div className="form-field">
        <label htmlFor="loader-version">
          {t("details.loader_version_label")}
        </label>
        <select
          id="loader-version"
          value={loaderVersion}
          disabled={
            !loaderKind ||
            loaderVersionsStatus === "loading" ||
            loaderVersionsStatus === "idle" ||
            busy ||
            running
          }
          onChange={(e) => setLoaderVersion(e.target.value)}
        >
          {(loaderVersionsStatus === "loading" ||
            loaderVersionsStatus === "idle") && (
            <option value="">{t("library.loading_versions")}</option>
          )}
          {loaderVersionsStatus === "error" && (
            <option value="">{t("library.loader_load_failed")}</option>
          )}
          {loaderVersionsStatus === "ready" &&
            loaderVersions.length === 0 && (
              <option value="">
                {t("library.no_loader_versions", {
                  version: instance.game_version,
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
        {loaderVersionsStatus === "error" && (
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
        {loaderVersionsStatus === "ready" && (
          <p style={{ fontSize: 12 }}>
            {loaderKind === "forge" || loaderKind === "neoforge"
              ? t("library.forge_note")
              : t("library.loader_versions_note")}
          </p>
        )}
      </div>
    </>
  );

  return (
    <aside className="details-panel-wrap" aria-label={t("details.panel_aria_label")}>
      <div
        className="details-cover"
        style={
          instance.profile_image_url
            ? { backgroundImage: `url(${instance.profile_image_url})` }
            : { background: instanceCoverGradient(instance) }
        }
      >
        {!instance.profile_image_url && (
          <InstanceIcon instance={instance} size={52} />
        )}
        <button
          type="button"
          className="details-edit"
          aria-label={t("details.edit_name")}
          title={t("details.edit_name")}
          onClick={() => setRenaming((v) => !v)}
        >
          <Pencil size={16} />
        </button>
      </div>

      <h2>{instance.name}</h2>
      <p>
        <span className={`badge ${isVanilla ? "vanilla" : ""}`}>
          {instance.loader_label}
        </span>
      </p>
      <p className="details-desc">
        {isVanilla
          ? t("details.desc_vanilla")
          : t("details.desc_loader", { loader: instance.loader_label })}
      </p>

      {running ? (
        <Button
          variant="danger"
          className="details-play"
          onClick={handleStop}
          disabled={busy}
        >
          <Square size={16} /> {t("details.stop")}
        </Button>
      ) : (
        <div className="details-play-split">
          <Button
            variant="primary"
            className="details-play"
            onClick={handlePlay}
            disabled={busy || !canPlay}
            title={playDisabledReason}
          >
            <Play size={16} /> {t("details.play")}
          </Button>
          <Button
            variant="primary"
            className="details-play-chevron"
            onClick={() => setServerMenuOpen((open) => !open)}
            disabled={busy || !canPlay}
            title={t("details.join_server")}
            aria-label={t("details.join_server")}
            aria-expanded={serverMenuOpen}
          >
            <ChevronDown size={16} />
          </Button>
          {serverMenuOpen && (
            <>
              <div
                className="server-menu-backdrop"
                onClick={() => setServerMenuOpen(false)}
                aria-hidden="true"
              />
              <div
                className="server-menu"
                role="menu"
                aria-label={t("details.saved_servers_aria_label")}
              >
                {serversLoading && (
                  <p className="server-menu-note">
                    {t("details.loading_servers")}
                  </p>
                )}
                {serversError && (
                  <p className="server-menu-note server-menu-error">
                    {serversError}
                  </p>
                )}
                {!serversLoading &&
                  !serversError &&
                  servers !== null &&
                  servers.length === 0 && (
                    <p className="server-menu-note">
                      {t("details.no_servers_saved")}
                    </p>
                  )}
                {servers?.map((server, index) => {
                  const key = `${server.address}:${server.port}`;
                  const status = serverStatus[key];
                  return (
                    <button
                      key={`${key}:${index}`}
                      type="button"
                      className="server-menu-item"
                      role="menuitem"
                      onClick={() => void handlePlayOnServer(server)}
                    >
                      {server.icon ? (
                        <img
                          className="server-menu-icon"
                          src={`data:image/png;base64,${server.icon}`}
                          alt=""
                        />
                      ) : (
                        <span className="server-menu-icon server-menu-icon-fallback">
                          <Server size={16} />
                        </span>
                      )}
                      <span className="server-menu-main">
                        <span className="server-menu-name">
                          {server.name}
                        </span>
                        <span className="server-menu-address">
                          {server.address}:{server.port}
                          {status?.version
                            ? ` · ${status.version}`
                            : ""}
                        </span>
                        {status?.motd && (
                          <span className="server-menu-motd">
                            {status.motd}
                          </span>
                        )}
                      </span>
                      <span className="server-menu-players">
                        {status === undefined ? (
                          "…"
                        ) : status.online ? (
                          <>
                            <Users size={14} />{" "}
                            {status.players_online ?? "?"}
                            {"/"}
                            {status.players_max ?? "?"}
                          </>
                        ) : (
                          t("details.server_offline")
                        )}
                      </span>
                    </button>
                  );
                })}
              </div>
            </>
          )}
        </div>
      )}
      <p className="details-play-note">
        {running
          ? t("details.note_running")
          : !installed
            ? t("details.note_install_game")
            : !isVanilla && !loaderInstalled
              ? t("details.note_install_loader")
              : defaultAccount
                ? t("details.note_session_microsoft", {
                    name: defaultAccount.minecraft_name,
                  })
                : t("details.note_session_offline")}
      </p>
      {!running && exitCode !== null && (
        <p className="details-play-note">
          {exitCode === 0
            ? t("details.note_game_closed")
            : t("details.note_game_exit_code", { code: exitCode })}
        </p>
      )}
      {!loaderInstalled && instance.loader_install_error && (
        <p style={{ color: "var(--error)" }}>
          <AlertTriangle size={14} />{" "}
          {t("details.loader_install_failed_prefix")}{" "}
          {instance.loader_install_error}{" "}
          {t("details.loader_install_failed_suffix")}
        </p>
      )}

      <div className="details-section">
        <h3>{t("details.installation")}</h3>
        {instance.install_status === "installed" && (
          <p>
            <span className="badge success">
              <CheckCircle2 size={13} /> {t("details.installed")}
            </span>{" "}
            {instance.installed_at
              ? t("details.installed_at", {
                  date: new Date(instance.installed_at).toLocaleString(
                    "pt-BR",
                  ),
                })
              : ""}
          </p>
        )}
        {installing && (
          <div>
            <p>
              <span className="badge warning">{t("details.installing")}</span>{" "}
              {installJob?.stage ?? t("details.preparing_install")}
            </p>
            <ProgressBar percent={installJob?.progress_percent ?? null} />
            {installJob?.progress_percent !== undefined &&
              installJob?.progress_percent !== null && (
                <p style={{ fontSize: 12 }}>
                  {t("details.percent_done", {
                    percent: Math.round(installJob.progress_percent),
                  })}
                </p>
              )}
            <div className="modal-actions">
              <Button
                size="small"
                onClick={handleCancelInstall}
                disabled={busy || !installJob}
              >
                <X size={14} /> {t("details.cancel_install")}
              </Button>
            </div>
          </div>
        )}
        {!installing && instance.install_status !== "installed" && (
          <div>
            {instance.install_status === "failed" && (
              <p style={{ color: "var(--error)" }}>
                <AlertTriangle size={14} />{" "}
                {t("details.install_failed_prefix")}{" "}
                {instance.install_error ?? t("details.unknown_error")}
              </p>
            )}
            {isVanilla ? (
              <>
                <p>
                  {t("details.install_vanilla_intro", {
                    version: instance.game_version,
                  })}
                </p>
                <Button
                  variant="primary"
                  onClick={handleInstall}
                  disabled={busy}
                >
                  <Download size={16} />{" "}
                  {instance.install_status === "failed"
                    ? t("details.retry_install")
                    : t("details.install_vanilla")}
                </Button>
              </>
            ) : (
              <>
                <p>
                  {t("details.install_base_intro", {
                    version: instance.game_version,
                    loader: instance.loader_label,
                  })}
                </p>
                <Button
                  variant="primary"
                  onClick={handleInstall}
                  disabled={busy}
                >
                  <Download size={16} />{" "}
                  {instance.install_status === "failed"
                    ? t("details.retry_install")
                    : t("details.install_minecraft")}
                </Button>
              </>
            )}
          </div>
        )}
      </div>

      <div className="details-section">
        <h3>
          {instance.loader_type
            ? t("details.loader_title", { loader: instance.loader_label })
            : t("details.loader")}
        </h3>
        {loaderInstalled && !showLoaderChange && (
          <div>
            <p>
              <span className="badge success">
                <CheckCircle2 size={13} /> {t("details.loader_installed")}
              </span>{" "}
              {t("details.loader_installed_note", {
                loader: instance.loader_label,
              })}
            </p>
            <div className="modal-actions">
              <Button
                size="small"
                onClick={handleRemoveLoader}
                disabled={busy || running}
              >
                <Trash2 size={14} /> {t("details.remove_loader")}
              </Button>
              <Button
                size="small"
                onClick={() => setShowLoaderChange(true)}
                disabled={busy || running || installing}
              >
                {t("details.loader_change_button")}
              </Button>
            </div>
          </div>
        )}
        {loaderInstalling && (
          <div>
            <p>
              <span className="badge warning">
                {t("details.installing_loader")}
              </span>{" "}
              {loaderJob?.stage ?? t("details.preparing_install")}
            </p>
            <ProgressBar percent={loaderJob?.progress_percent ?? null} />
            {loaderJob?.progress_percent !== undefined &&
              loaderJob?.progress_percent !== null && (
                <p style={{ fontSize: 12 }}>
                  {t("details.percent_done", {
                    percent: Math.round(loaderJob.progress_percent),
                  })}
                </p>
              )}
            <div className="modal-actions">
              <Button
                size="small"
                onClick={handleCancelLoaderInstall}
                disabled={busy || !loaderJob}
              >
                <X size={14} /> {t("details.cancel_loader_install")}
              </Button>
            </div>
          </div>
        )}
        {loaderInstalled && showLoaderChange && !loaderInstalling && (
          <div>
            <p>
              {t("details.loader_change_intro", {
                loader: instance.loader_label,
              })}
            </p>
            {loaderPicker}
            <div className="modal-actions">
              <Button
                size="small"
                variant="primary"
                onClick={handleChangeLoader}
                disabled={
                  busy ||
                  running ||
                  !loaderKind ||
                  !loaderVersion ||
                  loaderVersionsStatus !== "ready"
                }
              >
                {t("details.loader_change_button")}
              </Button>
              <Button
                size="small"
                onClick={() => setShowLoaderChange(false)}
                disabled={busy}
              >
                {t("common.cancel")}
              </Button>
            </div>
          </div>
        )}
        {!loaderInstalled && !loaderInstalling && (
          <div>
            {instance.loader_install_status === "failed" &&
              instance.loader_install_error && (
                <p
                  style={{ color: "var(--error)", whiteSpace: "pre-wrap" }}
                >
                  <AlertTriangle size={14} />{" "}
                  {instance.loader_install_error}
                </p>
              )}
            {isVanilla ? (
              <p>{t("details.loader_none")}</p>
            ) : (
              <p>
                {t("details.loader_not_installed_intro", {
                  loader: instance.loader_label,
                })}
              </p>
            )}
            {isVanilla && (
              <p style={{ fontSize: 12 }}>
                {t("details.loader_add_intro")}
              </p>
            )}
            {!installed && (
              <p style={{ fontSize: 12 }}>
                {t("details.install_base_first")}
              </p>
            )}
            {loaderPicker}
            <div className="modal-actions">
              <Button
                variant="primary"
                onClick={handleInstallLoaderPicked}
                disabled={
                  busy ||
                  !installed ||
                  !loaderKind ||
                  !loaderVersion ||
                  loaderVersionsStatus !== "ready"
                }
              >
                <Download size={16} /> {t("details.install_loader")}
              </Button>
              {!isVanilla && (
                <Button
                  onClick={handleVerifyLoader}
                  disabled={busy || !installed}
                  title={t("details.verify_loader_title")}
                >
                  {t("details.verify_loader")}
                </Button>
              )}
            </div>
          </div>
        )}
      </div>

      <div className="details-section">
        <h3>{t("details.game_version_section")}</h3>
        <div className="details-row">
          <span>
            <Gamepad2 size={15} /> {t("details.game_version")}
          </span>
          <span>{instance.game_version}</span>
        </div>
        {!showVersionChange ? (
          <div className="modal-actions">
            <Button
              size="small"
              onClick={() => setShowVersionChange(true)}
              disabled={busy || running || installing || loaderInstalling}
            >
              {t("details.game_version_change")}
            </Button>
          </div>
        ) : (
          <div>
            <div className="form-field">
              <label htmlFor="new-game-version">
                {t("details.game_version_new_label")}
              </label>
              <select
                id="new-game-version"
                value={newGameVersion}
                disabled={gameVersionsStatus !== "ready"}
                onChange={(e) => setNewGameVersion(e.target.value)}
              >
                {gameVersionsStatus === "loading" && (
                  <option value={newGameVersion}>
                    {t("library.loading_versions")}
                  </option>
                )}
                {gameVersionsStatus === "ready" && (
                  <>
                    <optgroup label={t("library.releases")}>
                      {gameReleases.map((v) => (
                        <option key={v.id} value={v.id}>
                          {v.id}
                        </option>
                      ))}
                    </optgroup>
                    <optgroup label={t("library.snapshots")}>
                      {gameSnapshots.map((v) => (
                        <option key={v.id} value={v.id}>
                          {v.id}
                        </option>
                      ))}
                    </optgroup>
                  </>
                )}
              </select>
              {gameVersionsStatus === "error" && (
                <p style={{ color: "var(--error)" }}>
                  {t("library.load_versions_error", {
                    error: gameVersionsError ?? "",
                  })}{" "}
                  <button
                    type="button"
                    className="link-button"
                    onClick={() => void refreshGameVersions()}
                  >
                    {t("library.retry")}
                  </button>
                </p>
              )}
            </div>
            <p style={{ fontSize: 12 }}>
              {t("details.game_version_warning")}
            </p>
            {newGameVersion === instance.game_version && (
              <p style={{ fontSize: 12 }}>
                {t("details.game_version_same")}
              </p>
            )}
            <div className="modal-actions">
              <Button
                size="small"
                variant="primary"
                onClick={handleChangeGameVersion}
                disabled={
                  busy ||
                  !newGameVersion ||
                  newGameVersion === instance.game_version
                }
              >
                {t("details.game_version_confirm")}
              </Button>
              <Button
                size="small"
                onClick={() => setShowVersionChange(false)}
                disabled={busy}
              >
                {t("common.cancel")}
              </Button>
            </div>
          </div>
        )}
      </div>

      <div className="details-section">
        <h3>{t("details.java")}</h3>
        <div className="form-field">
          <label htmlFor="java-select">
            {t("details.java_executable")}
          </label>
          <select
            id="java-select"
            value={instance.java_executable ?? ""}
            onChange={(e) => void handleJavaChange(e.target.value)}
            disabled={busy || running}
          >
            <option value="">{t("details.java_auto")}</option>
            {runtimes.map((runtime) => (
              <option
                key={runtime.java_executable}
                value={runtime.java_executable}
              >
                Java {runtime.version_major ?? "?"} — {runtime.component}{" "}
                {runtime.version}
              </option>
            ))}
            {instance.java_executable &&
              !runtimes.some(
                (r) => r.java_executable === instance.java_executable,
              ) && (
                <option value={instance.java_executable}>
                  {instance.java_executable}
                </option>
              )}
          </select>
        </div>
        <p style={{ fontSize: 12 }}>
          {requiredJavaMajor !== null
            ? `${t(
                // Java 8 is exact, not a minimum: "or newer" would
                // be wrong for versions that require 8.
                requiredJavaMajor === 8
                  ? "details.java_required_exact"
                  : "details.java_required",
                {
                  version: instance.game_version,
                  major: requiredJavaMajor,
                },
              )} `
            : ""}
          {runtimes.length === 0
            ? t("details.no_java_runtime")
            : t("details.java_auto_note")}
        </p>
        {runtimes.length > 0 && (
          <p style={{ fontSize: 12 }}>
            {t("details.downloaded_runtimes", {
              list: runtimes
                .map((r) => `${r.component} ${r.version}`)
                .join(", "),
            })}
          </p>
        )}
        <div className="modal-actions">
          <Button
            size="small"
            onClick={handleInstallJavaRuntime}
            disabled={busy || runtimeBusy || !installed}
            title={
              installed
                ? t("details.download_runtime_title_installed")
                : t("details.download_runtime_title_not_installed")
            }
          >
            <Download size={14} />{" "}
            {runtimeBusy
              ? t("details.downloading_runtime")
              : t("details.download_runtime")}
          </Button>
        </div>
        {runtimeMessage && <p style={{ fontSize: 12 }}>{runtimeMessage}</p>}
      </div>

      <div className="details-section">
        <h3>{t("details.instance_details")}</h3>
        <div className="details-row">
          <span>
            <Gamepad2 size={15} /> {t("details.game_version")}
          </span>
          <span>{instance.game_version}</span>
        </div>
        <div className="details-row">
          <span>
            <Cpu size={15} /> {t("details.java")}
          </span>
          <span>
            {instance.java_executable ?? t("details.java_auto_short")}
            {requiredJavaMajor !== null
              ? ` ${t(
                  // Java 8 is exact, not a minimum (see above).
                  requiredJavaMajor === 8
                    ? "details.java_requires_exact"
                    : "details.java_requires",
                  { major: requiredJavaMajor },
                )}`
              : ""}
          </span>
        </div>
        <div className="details-row">
          <span>
            <Box size={15} /> {t("details.memory")}
          </span>
          <span>
            {formatMemoryMb(instance.memory_min_mb)} –{" "}
            {formatMemoryMb(instance.memory_max_mb)}
          </span>
        </div>
        <div className="details-memory-auto">
          {memorySuggestion ? (
            <>
              <p>
                <strong>{t("details.memory_suggested_label")}</strong>{" "}
                {formatMemoryMb(memorySuggestion.min_mb)} –{" "}
                {formatMemoryMb(memorySuggestion.max_mb)}
              </p>
              <p title={memorySuggestion.reason}>
                {memorySuggestion.reason}
              </p>
              {memorySuggestion.min_mb !== instance.memory_min_mb ||
              memorySuggestion.max_mb !== instance.memory_max_mb ? (
                <Button
                  size="small"
                  onClick={() =>
                    void applyMemory(
                      memorySuggestion.min_mb,
                      memorySuggestion.max_mb,
                    )
                  }
                  disabled={memoryApplying}
                >
                  {t("details.apply_suggestion")}
                </Button>
              ) : (
                <p>{t("details.already_using_suggestion")}</p>
              )}
            </>
          ) : memorySuggestionError ? (
            <p>
              {t("details.memory_suggestion_error_prefix")}{" "}
              {memorySuggestionError}
            </p>
          ) : (
            <p>{t("details.calculating_suggestion")}</p>
          )}
          <div className="form-field">
            <label htmlFor="memory-min-input">
              {t("details.memory_min_label")}
            </label>
            <input
              id="memory-min-input"
              type="number"
              min={256}
              max={65536}
              step={256}
              value={memoryMinInput}
              onChange={(e) => setMemoryMinInput(e.target.value)}
              disabled={memoryApplying}
            />
          </div>
          <div className="form-field">
            <label htmlFor="memory-max-input">
              {t("details.memory_max_label")}
            </label>
            <input
              id="memory-max-input"
              type="number"
              min={256}
              max={65536}
              step={256}
              value={memoryMaxInput}
              onChange={(e) => setMemoryMaxInput(e.target.value)}
              disabled={memoryApplying}
            />
          </div>
          <div className="modal-actions">
            <Button
              size="small"
              variant="primary"
              onClick={() => void saveMemory()}
              disabled={
                memoryApplying ||
                (Number.parseInt(memoryMinInput, 10) ===
                  instance.memory_min_mb &&
                  Number.parseInt(memoryMaxInput, 10) ===
                    instance.memory_max_mb)
              }
            >
              {t("details.memory_save")}
            </Button>
          </div>
          {memoryMeasurement ? (
            <>
              <p>
                <strong>{t("details.last_session_label")}</strong>{" "}
                {t("details.last_session_peak", {
                  peak: formatMemoryMb(memoryMeasurement.peak_mb),
                  xmx: formatMemoryMb(memoryMeasurement.xmx_mb),
                })}
                {memoryMeasurement.partial
                  ? ` ${t("details.last_session_partial")}`
                  : ""}{" "}
                —{" "}
                {new Date(memoryMeasurement.measured_at).toLocaleString(
                  "pt-BR",
                )}
              </p>
              <p>{memoryMeasurement.reason}</p>
              {memoryMeasurement.verdict !== "adequate" &&
              (memoryMeasurement.suggested_min_mb !==
                instance.memory_min_mb ||
                memoryMeasurement.suggested_max_mb !==
                  instance.memory_max_mb) ? (
                <Button
                  size="small"
                  onClick={() =>
                    void applyMemory(
                      memoryMeasurement.suggested_min_mb,
                      memoryMeasurement.suggested_max_mb,
                    )
                  }
                  disabled={memoryApplying}
                >
                  {t("details.apply_last_session_suggestion")}
                </Button>
              ) : null}
            </>
          ) : (
            <p>{t("details.no_measurement")}</p>
          )}
          {memoryMessage ? <p>{memoryMessage}</p> : null}
        </div>
        <div className="details-row">
          <span>
            <Monitor size={15} /> {t("details.resolution")}
          </span>
          <span>
            {instance.resolution
              ? `${instance.resolution.width}×${instance.resolution.height}`
              : t("details.default_resolution")}
          </span>
        </div>
        <div className="details-row">
          <span>
            <Folder size={15} /> {t("details.directory")}
          </span>
          <span title={instance.game_directory}>{instance.game_directory}</span>
        </div>
        <div className="details-row">
            <span>{t("details.created_at")}</span>
          <span>
            {new Date(instance.created_at).toLocaleString("pt-BR")}
          </span>
        </div>
        <div className="details-args-block">
          <span className="details-args-label">{t("details.jvm_args")}</span>
          <code
            className="details-args"
            title={
              instance.jvm_arguments.length > 0
                ? instance.jvm_arguments.join(" ")
                : undefined
            }
          >
            {instance.jvm_arguments.length > 0
              ? instance.jvm_arguments.join(" ")
              : t("details.launcher_default")}
          </code>
        </div>
        {instance.game_arguments.length > 0 && (
          <div className="details-args-block">
            <span className="details-args-label">{t("details.game_args")}</span>
            <code
              className="details-args"
              title={instance.game_arguments.join(" ")}
            >
              {instance.game_arguments.join(" ")}
            </code>
          </div>
        )}
        <p style={{ fontSize: 12 }}>{t("details.readonly_note")}</p>
      </div>

      <div className="details-section">
        <h3>{t("details.content")}</h3>
        <div className="details-row">
          <span>
            <Puzzle size={15} /> {t("details.mods")}
          </span>
          <span>{counts ? counts.mods : "…"}</span>
        </div>
        <div className="details-row">
          <span>
            <Box size={15} /> {t("details.resource_packs")}
          </span>
          <span>{counts ? counts.resourcePacks : "…"}</span>
        </div>
        <div className="details-row">
          <span>
            <Globe size={15} /> {t("details.shaders")}
          </span>
          <span>{counts ? counts.shaders : "…"}</span>
        </div>
        <div className="details-row">
          <span>
            <Globe size={15} /> {t("details.worlds")}
          </span>
          <span>{counts ? counts.worlds : "…"}</span>
        </div>
        <ContentManager
          instanceId={instance.id}
          running={running}
          onCounts={setCounts}
        />
      </div>

      {modpackRecord && (
        <div className="details-section">
          <h3>{t("details.modpack_title", { name: modpackRecord.name })}</h3>
          <div className="details-row">
            <span>{t("details.origin")}</span>
            <span>
              {modpackRecord.provider ?? modpackRecord.format} · Minecraft{" "}
              {modpackRecord.game_version}
            </span>
          </div>
          {modpackRecord.version && (
            <div className="details-row">
              <span>{t("details.package_version")}</span>
              <span>{modpackRecord.version}</span>
            </div>
          )}
          {modpackRecord.loader_type && (
            <div className="details-row">
              <span>{t("details.loader")}</span>
              <span>
                {modpackRecord.loader_type} {modpackRecord.loader_version ?? ""}
              </span>
            </div>
          )}
          <div className="details-row">
            <span>{t("details.files")}</span>
            <span>
              {t("details.files_registered", {
                count: modpackRecord.files.length,
              })}
              {modpackRecord.unavailable.length > 0 &&
                ` · ${t("details.files_unavailable", {
                  count: modpackRecord.unavailable.length,
                })}`}
            </span>
          </div>
          {modpackRecord.unavailable.length > 0 && (
            <ul style={{ fontSize: 12 }}>
              {modpackRecord.unavailable.map((file) => (
                <li key={file.description}>
                  {file.description} — {file.reason}{" "}
                  {file.required
                    ? t("details.file_required")
                    : t("details.file_optional")}
                </li>
              ))}
            </ul>
          )}
          <p style={{ fontSize: 12 }}>{t("details.export_note")}</p>
          <div className="form-field">
            <label htmlFor="export-provider">
              {t("details.export_format")}
            </label>
            <select
              id="export-provider"
              value={exportProvider}
              onChange={(e) =>
                setExportProvider(e.target.value as "modrinth" | "curseforge")
              }
              disabled={busy}
            >
              <option value="modrinth">Modrinth (.mrpack)</option>
              <option value="curseforge">CurseForge (.zip)</option>
            </select>
          </div>
          <div className="modal-actions">
            <Button size="small" onClick={handleExportModpack} disabled={busy}>
              <Download size={14} /> {t("details.export_modpack")}
            </Button>
          </div>
          {exportMessage && <p style={{ fontSize: 12 }}>{exportMessage}</p>}
        </div>
      )}

      {renaming && (
        <div className="form-field" style={{ marginTop: 16 }}>
          <label htmlFor="rename-input">{t("details.new_name")}</label>
          <input
            id="rename-input"
            value={newName}
            onChange={(e) => setNewName(e.target.value)}
          />
          <div className="modal-actions">
            <Button
              size="small"
              variant="primary"
              onClick={handleRename}
              disabled={busy || !newName.trim()}
            >
              {t("details.save_name")}
            </Button>
          </div>
        </div>
      )}

      {error && <p style={{ color: "var(--error)" }}>{error}</p>}
      {backupMessage && <p>{backupMessage}</p>}

      <div className="details-actions">
        <Button size="small" onClick={() => setRenaming((v) => !v)}>
          <Pencil size={14} /> {t("details.edit")}
        </Button>
        <Button size="small" onClick={handleDuplicate} disabled={busy || running}>
          <Copy size={14} /> {t("details.duplicate")}
        </Button>
        <Button size="small" onClick={handleBackup} disabled={busy}>
          <Archive size={14} /> {t("details.backup")}
        </Button>
        <Button size="small" onClick={handleRestorePick} disabled={busy}>
          <Download size={14} /> {t("details.restore")}
        </Button>
        <Button
          size="small"
          variant="danger"
          onClick={() => setConfirmDelete((v) => !v)}
        >
          <Trash2 size={14} /> {t("details.delete")}
        </Button>
      </div>

      {showRestoreInput && (
        <div className="form-field" style={{ marginTop: 12 }}>
          <label htmlFor="restore-input">{t("details.backup_file")}</label>
          <input
            id="restore-input"
            value={restorePath}
            onChange={(e) => setRestorePath(e.target.value)}
            placeholder="/caminho/do/backup.zip"
          />
          <div className="modal-actions">
            <Button
              size="small"
              variant="primary"
              onClick={() => void handleRestore(restorePath)}
              disabled={busy || !restorePath.trim()}
            >
              {t("details.restore_backup")}
            </Button>
          </div>
          <p style={{ fontSize: 12 }}>{t("details.restore_note")}</p>
        </div>
      )}

      {confirmDelete && (
        <div className="card" style={{ marginTop: 12 }}>
          <p>{t("details.delete_confirm", { name: instance.name })}</p>
          <div className="modal-actions">
            <Button size="small" onClick={() => setConfirmDelete(false)}>
              {t("details.cancel")}
            </Button>
            <Button
              size="small"
              variant="danger"
              onClick={handleDelete}
              disabled={busy}
            >
              {t("details.delete_instance")}
            </Button>
          </div>
        </div>
      )}
    </aside>
  );
}
