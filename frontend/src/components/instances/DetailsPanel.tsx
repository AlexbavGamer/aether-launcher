import { useEffect, useRef, useState } from "react";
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
import type {
  AccountDto,
  InstanceDto,
  JavaInstallationDto,
  JavaRuntimeDto,
  JobDto,
  MemoryMeasurementDto,
  MemorySuggestionDto,
  ModpackRecordDto,
  ServerDto,
  ServerStatusDto,
} from "../../types";
import { useLaunch } from "../../hooks/useLaunch";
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
 *   available. While the game runs it becomes Parar; the live
 *   game log is shown below. The session uses the default
 *   Microsoft account (Phase 4) when one is selected, and is
 *   offline otherwise — the note under the button says which.
 * - Java: the detected installations can be picked per instance
 *   (or left on Automático); the requirement comes from the
 *   installed version's metadata.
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
  const [renaming, setRenaming] = useState(false);
  const [newName, setNewName] = useState(instance.name);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [javas, setJavas] = useState<JavaInstallationDto[]>([]);
  const [javasError, setJavasError] = useState<string | null>(null);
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
  // Managed Java runtimes (downloaded by Aether) + download state.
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

  useEffect(() => {
    let cancelled = false;
    setMemorySuggestion(null);
    setMemorySuggestionError(null);
    setMemoryMeasurement(null);
    setMemoryMessage(null);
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
        `Memória atualizada para ${formatMemoryMb(minMb)} – ${formatMemoryMb(maxMb)}.`,
      );
      onChanged();
    } catch (err: unknown) {
      setMemoryMessage(`Falha ao aplicar: ${invokeErrorMessage(err)}`);
    } finally {
      setMemoryApplying(false);
    }
  }
  const { lines, running, exitCode, requiredJavaMajor } = useLaunch(
    instance.id,
  );
  const logRef = useRef<HTMLDivElement>(null);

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

  // Detected Javas, for the per-instance selector.
  useEffect(() => {
    let cancelled = false;
    void api
      .getJavaInstallations()
      .then((data) => {
        if (!cancelled) setJavas(data);
      })
      .catch((err) => {
        if (!cancelled) setJavasError(invokeErrorMessage(err));
      });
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

  // Keep the log view pinned to the newest line.
  useEffect(() => {
    const el = logRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [lines]);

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

  async function handleExportModpack() {
    setBusy(true);
    setError(null);
    setExportMessage(null);
    try {
      const out = await api.exportModpack(instance.id, exportProvider);
      setExportMessage(`Modpack exportado para ${out.path}`);
      if (out.skipped.length > 0) {
        setExportMessage(
          `Modpack exportado para ${out.path} — ${out.skipped.length} arquivo(s) não puderam ser representados nesse formato.`,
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
        `Runtime Java ${runtime.version} (${runtime.component}) baixado em ${runtime.path}. Para usá-lo nesta instância, escolha o executável dele no seletor acima.`,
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

  async function handleInstallLoader() {
    if (!instance.loader_type || !instance.loader_version) return;
    setBusy(true);
    setError(null);
    try {
      await api.installLoader(
        instance.id,
        instance.loader_type,
        instance.loader_version,
      );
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
      setBackupMessage(`Cópia criada: “${copy.name}”.`);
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
      setBackupMessage(`Backup salvo em ${out.path}`);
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
        filters: [{ name: "Backup", extensions: ["zip"] }],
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
      setError("Escolha um arquivo de backup (.zip) primeiro.");
      return;
    }
    setBusy(true);
    setError(null);
    setBackupMessage(null);
    try {
      const restored = await api.restoreInstance(path);
      setBackupMessage(
        `Backup restaurado como “${restored.name}”. Instale o jogo nela para jogar — os arquivos do jogo não vão no backup.`,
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
    ? "Instale o jogo antes de jogar"
    : !isVanilla && !loaderInstalled
      ? "Instale o loader antes de jogar"
      : running
        ? "O jogo já está rodando"
        : undefined;
  return (
    <aside className="details-panel-wrap" aria-label="Detalhes da instância">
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
          aria-label="Editar nome"
          title="Editar nome"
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
        Instância {isVanilla ? "Vanilla" : instance.loader_label} do Minecraft
        Java Edition.
      </p>

      {running ? (
        <Button
          variant="danger"
          className="details-play"
          onClick={handleStop}
          disabled={busy}
        >
          <Square size={16} /> Parar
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
            <Play size={16} /> Jogar
          </Button>
          <Button
            variant="primary"
            className="details-play-chevron"
            onClick={() => setServerMenuOpen((open) => !open)}
            disabled={busy || !canPlay}
            title="Entrar em servidor"
            aria-label="Entrar em servidor"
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
                aria-label="Servidores salvos"
              >
                {serversLoading && (
                  <p className="server-menu-note">
                    Carregando servidores…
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
                      Nenhum servidor salvo — adicione servidores dentro
                      do jogo.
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
                          "Offline"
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
          ? "O jogo está rodando. Os logs aparecem abaixo em tempo real."
          : !installed
            ? "Instale o jogo abaixo para poder jogar."
            : !isVanilla && !loaderInstalled
              ? "Instale o loader abaixo para poder jogar com ele."
              : defaultAccount
                ? `Sessão Microsoft — ${defaultAccount.minecraft_name}.`
                : "Sessão offline — sem conta Microsoft selecionada. Servidores que exigem autenticação não vão aceitar esta sessão."}
      </p>
      {!running && exitCode !== null && (
        <p className="details-play-note">
          {exitCode === 0
            ? "O jogo foi encerrado."
            : `O jogo saiu com o código ${exitCode}. Veja os logs abaixo.`}
        </p>
      )}
      {!loaderInstalled && instance.loader_install_error && (
        <p style={{ color: "var(--error)" }}>
          <AlertTriangle size={14} /> A instalação do loader falhou
          (o jogo e os arquivos do modpack, se houver, estão
          instalados): {instance.loader_install_error} Tente
          instalar o loader novamente na seção Loader abaixo.
        </p>
      )}

      {(running || lines.length > 0) && (
        <div className="details-section">
          <h3>Logs do jogo</h3>
          <div className="game-log" ref={logRef} aria-live="polite">
            {lines.length === 0 && (
              <div className="log-line">Aguardando saída do jogo…</div>
            )}
            {lines.map((line, i) => (
              <div
                key={`${line.timestamp}-${i}`}
                className={`log-line${line.stream === "stderr" ? " log-stderr" : ""}`}
              >
                {line.line}
              </div>
            ))}
          </div>
        </div>
      )}

      <div className="details-section">
        <h3>Instalação</h3>
        {instance.install_status === "installed" && (
          <p>
            <span className="badge success">
              <CheckCircle2 size={13} /> Instalada
            </span>{" "}
            {instance.installed_at
              ? `em ${new Date(instance.installed_at).toLocaleString("pt-BR")}`
              : ""}
          </p>
        )}
        {installing && (
          <div>
            <p>
              <span className="badge warning">Instalando…</span>{" "}
              {installJob?.stage ?? "Preparando instalação"}
            </p>
            <ProgressBar percent={installJob?.progress_percent ?? null} />
            {installJob?.progress_percent !== undefined &&
              installJob?.progress_percent !== null && (
                <p style={{ fontSize: 12 }}>
                  {Math.round(installJob.progress_percent)}% concluído
                </p>
              )}
            <div className="modal-actions">
              <Button
                size="small"
                onClick={handleCancelInstall}
                disabled={busy || !installJob}
              >
                <X size={14} /> Cancelar instalação
              </Button>
            </div>
          </div>
        )}
        {!installing && instance.install_status !== "installed" && (
          <div>
            {instance.install_status === "failed" && (
              <p style={{ color: "var(--error)" }}>
                <AlertTriangle size={14} /> Falha na instalação:{" "}
                {instance.install_error ?? "erro desconhecido"}
              </p>
            )}
            {isVanilla ? (
              <>
                <p>
                  O jogo ainda não está instalado nesta instância. A
                  instalação baixa o client, as bibliotecas e os
                  assets do Minecraft {instance.game_version} e só
                  marca a instância como instalada depois de validar
                  tudo.
                </p>
                <Button
                  variant="primary"
                  onClick={handleInstall}
                  disabled={busy}
                >
                  <Download size={16} />{" "}
                  {instance.install_status === "failed"
                    ? "Tentar instalar novamente"
                    : "Instalar Vanilla"}
                </Button>
              </>
            ) : (
              <>
                <p>
                  A base do jogo ainda não está instalada. A
                  instalação baixa o client, as bibliotecas e os
                  assets do Minecraft {instance.game_version} e só
                  marca a instância como instalada depois de validar
                  tudo. O loader {instance.loader_label} é instalado
                  em seguida, na seção Loader abaixo.
                </p>
                <Button
                  variant="primary"
                  onClick={handleInstall}
                  disabled={busy}
                >
                  <Download size={16} />{" "}
                  {instance.install_status === "failed"
                    ? "Tentar instalar novamente"
                    : "Instalar Minecraft"}
                </Button>
              </>
            )}
          </div>
        )}
      </div>

      {!isVanilla && (
        <div className="details-section">
          <h3>Loader — {instance.loader_label}</h3>
          {loaderInstalled && (
            <div>
              <p>
                <span className="badge success">
                  <CheckCircle2 size={13} /> Loader instalado
                </span>{" "}
                O jogo será lançado com o perfil do loader
                (bibliotecas e argumentos do {instance.loader_label}).
              </p>
              <div className="modal-actions">
                <Button
                  size="small"
                  onClick={handleRemoveLoader}
                  disabled={busy || running}
                >
                  <Trash2 size={14} /> Remover loader
                </Button>
              </div>
            </div>
          )}
          {loaderInstalling && (
            <div>
              <p>
                <span className="badge warning">Instalando loader…</span>{" "}
                {loaderJob?.stage ?? "Preparando instalação"}
              </p>
              <ProgressBar percent={loaderJob?.progress_percent ?? null} />
              {loaderJob?.progress_percent !== undefined &&
                loaderJob?.progress_percent !== null && (
                  <p style={{ fontSize: 12 }}>
                    {Math.round(loaderJob.progress_percent)}% concluído
                  </p>
                )}
              <div className="modal-actions">
                <Button
                  size="small"
                  onClick={handleCancelLoaderInstall}
                  disabled={busy || !loaderJob}
                >
                  <X size={14} /> Cancelar instalação do loader
                </Button>
              </div>
            </div>
          )}
          {!loaderInstalling && !loaderInstalled && (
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
              <p>
                O loader ainda não está instalado nesta instância. A
                instalação baixa o perfil e as bibliotecas do{" "}
                {instance.loader_label} — para Forge e NeoForge, a
                partir dos dados prontos do Prism Meta, com as
                bibliotecas baixadas do Maven oficial e validadas por
                hash; nenhum instalador oficial é executado — e só
                marca o loader como instalado depois de validar tudo.
              </p>
              {!installed && (
                <p style={{ fontSize: 12 }}>
                  Instale o jogo (base Vanilla) primeiro, na seção
                  Instalação acima.
                </p>
              )}
              <div className="modal-actions">
                <Button
                  variant="primary"
                  onClick={handleInstallLoader}
                  disabled={busy || !installed}
                >
                  <Download size={16} /> Instalar Loader
                </Button>
                <Button
                  onClick={handleVerifyLoader}
                  disabled={busy || !installed}
                  title="Confere o perfil e as bibliotecas do loader já instalados"
                >
                  Verificar instalação
                </Button>
              </div>
            </div>
          )}
        </div>
      )}

      <div className="details-section">
        <h3>Java</h3>
        {javasError ? (
          <p style={{ color: "var(--error)" }}>
            Não foi possível listar os Javas instalados: {javasError}
          </p>
        ) : (
          <>
            <div className="form-field">
              <label htmlFor="java-select">Executável Java</label>
              <select
                id="java-select"
                value={instance.java_executable ?? ""}
                onChange={(e) => void handleJavaChange(e.target.value)}
                disabled={busy || running}
              >
                <option value="">Automático (recomendado)</option>
                {javas.map((java) => (
                  <option key={java.executable} value={java.executable}>
                    {java.vendor} {java.version_major} ({java.arch}) —{" "}
                    {java.executable}
                  </option>
                ))}
              </select>
            </div>
            <p style={{ fontSize: 12 }}>
              {requiredJavaMajor !== null
                ? `O Minecraft ${instance.game_version} precisa de Java ${requiredJavaMajor} ou mais. `
                : ""}
              {javas.length === 0
                ? "Nenhum Java foi detectado neste computador — baixe o runtime Java desta versão abaixo ou instale um Java (por exemplo, Eclipse Temurin) para poder jogar."
                : "No modo automático, o Aether escolhe o melhor Java detectado para a versão do jogo."}
            </p>
            {runtimes.length > 0 && (
              <p style={{ fontSize: 12 }}>
                Runtimes baixados pelo Aether:{" "}
                {runtimes
                  .map((r) => `${r.component} ${r.version}`)
                  .join(", ")}
                .
              </p>
            )}
            <div className="modal-actions">
              <Button
                size="small"
                onClick={handleInstallJavaRuntime}
                disabled={busy || runtimeBusy || !installed}
                title={
                  installed
                    ? "Baixa o runtime Java que a versão instalada desta instância pede (índice público da Mojang)"
                    : "Instale o jogo primeiro para saber qual runtime esta versão pede"
                }
              >
                <Download size={14} />{" "}
                {runtimeBusy
                  ? "Baixando runtime Java…"
                  : "Baixar runtime Java desta versão"}
              </Button>
            </div>
            {runtimeMessage && <p style={{ fontSize: 12 }}>{runtimeMessage}</p>}
          </>
        )}
      </div>

      <div className="details-section">
        <h3>Detalhes da Instância</h3>
        <div className="details-row">
          <span>
            <Gamepad2 size={15} /> Versão do Jogo
          </span>
          <span>{instance.game_version}</span>
        </div>
        <div className="details-row">
          <span>
            <Cpu size={15} /> Java
          </span>
          <span>
            {instance.java_executable ?? "Automático"}
            {requiredJavaMajor !== null ? ` (requer ${requiredJavaMajor}+)` : ""}
          </span>
        </div>
        <div className="details-row">
          <span>
            <Box size={15} /> Memória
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
                <strong>Sugerido:</strong>{" "}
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
                  Aplicar sugestão
                </Button>
              ) : (
                <p>Já usando a sugestão.</p>
              )}
            </>
          ) : memorySuggestionError ? (
            <p>
              Não foi possível calcular a sugestão:{" "}
              {memorySuggestionError}
            </p>
          ) : (
            <p>Calculando sugestão…</p>
          )}
          {memoryMeasurement ? (
            <>
              <p>
                <strong>Última sessão:</strong> pico de{" "}
                {formatMemoryMb(memoryMeasurement.peak_mb)} de{" "}
                {formatMemoryMb(memoryMeasurement.xmx_mb)}
                {memoryMeasurement.partial ? " (parcial)" : ""} —{" "}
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
                  Aplicar sugestão da última sessão
                </Button>
              ) : null}
            </>
          ) : (
            <p>
              Ainda sem medição: jogue uma sessão para medir o uso
              real de memória.
            </p>
          )}
          {memoryMessage ? <p>{memoryMessage}</p> : null}
        </div>
        <div className="details-row">
          <span>
            <Monitor size={15} /> Resolução
          </span>
          <span>
            {instance.resolution
              ? `${instance.resolution.width}×${instance.resolution.height}`
              : "Padrão"}
          </span>
        </div>
        <div className="details-row">
          <span>
            <Folder size={15} /> Diretório
          </span>
          <span title={instance.game_directory}>{instance.game_directory}</span>
        </div>
        <div className="details-row">
          <span>Criada em</span>
          <span>
            {new Date(instance.created_at).toLocaleString("pt-BR")}
          </span>
        </div>
        <div className="details-args-block">
          <span className="details-args-label">Argumentos JVM</span>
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
              : "Padrão do launcher"}
          </code>
        </div>
        {instance.game_arguments.length > 0 && (
          <div className="details-args-block">
            <span className="details-args-label">Argumentos do jogo</span>
            <code
              className="details-args"
              title={instance.game_arguments.join(" ")}
            >
              {instance.game_arguments.join(" ")}
            </code>
          </div>
        )}
        <p style={{ fontSize: 12 }}>
          Resolução e argumentos JVM são só leitura aqui — ainda não
          existe comando no backend para alterá-los por instância. A
          memória pode ser alterada com o botão Aplicar sugestão
          acima (nada muda sem clicar).
        </p>
      </div>

      <div className="details-section">
        <h3>Conteúdo</h3>
        <div className="details-row">
          <span>
            <Puzzle size={15} /> Mods
          </span>
          <span>{counts ? counts.mods : "…"}</span>
        </div>
        <div className="details-row">
          <span>
            <Box size={15} /> Resource Packs
          </span>
          <span>{counts ? counts.resourcePacks : "…"}</span>
        </div>
        <div className="details-row">
          <span>
            <Globe size={15} /> Shaders
          </span>
          <span>{counts ? counts.shaders : "…"}</span>
        </div>
        <div className="details-row">
          <span>
            <Globe size={15} /> Mundos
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
          <h3>Modpack — {modpackRecord.name}</h3>
          <div className="details-row">
            <span>Origem</span>
            <span>
              {modpackRecord.provider ?? modpackRecord.format} · Minecraft{" "}
              {modpackRecord.game_version}
            </span>
          </div>
          {modpackRecord.version && (
            <div className="details-row">
              <span>Versão do pacote</span>
              <span>{modpackRecord.version}</span>
            </div>
          )}
          {modpackRecord.loader_type && (
            <div className="details-row">
              <span>Loader</span>
              <span>
                {modpackRecord.loader_type} {modpackRecord.loader_version ?? ""}
              </span>
            </div>
          )}
          <div className="details-row">
            <span>Arquivos</span>
            <span>
              {modpackRecord.files.length} registrado(s)
              {modpackRecord.unavailable.length > 0 &&
                ` · ${modpackRecord.unavailable.length} indisponível(is) na importação`}
            </span>
          </div>
          {modpackRecord.unavailable.length > 0 && (
            <ul style={{ fontSize: 12 }}>
              {modpackRecord.unavailable.map((file) => (
                <li key={file.description}>
                  {file.description} — {file.reason}
                  {file.required ? " (obrigatório)" : " (opcional)"}
                </li>
              ))}
            </ul>
          )}
          <p style={{ fontSize: 12 }}>
            Exporta esta instância como um pacote no formato do
            provedor escolhido (os arquivos são referenciados, não
            redistribuídos).
          </p>
          <div className="form-field">
            <label htmlFor="export-provider">Formato da exportação</label>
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
              <Download size={14} /> Exportar modpack
            </Button>
          </div>
          {exportMessage && <p style={{ fontSize: 12 }}>{exportMessage}</p>}
        </div>
      )}

      {renaming && (
        <div className="form-field" style={{ marginTop: 16 }}>
          <label htmlFor="rename-input">Novo nome</label>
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
              Salvar nome
            </Button>
          </div>
        </div>
      )}

      {error && <p style={{ color: "var(--error)" }}>{error}</p>}
      {backupMessage && <p>{backupMessage}</p>}

      <div className="details-actions">
        <Button size="small" onClick={() => setRenaming((v) => !v)}>
          <Pencil size={14} /> Editar
        </Button>
        <Button size="small" onClick={handleDuplicate} disabled={busy || running}>
          <Copy size={14} /> Duplicar
        </Button>
        <Button size="small" onClick={handleBackup} disabled={busy}>
          <Archive size={14} /> Backup
        </Button>
        <Button size="small" onClick={handleRestorePick} disabled={busy}>
          <Download size={14} /> Restaurar
        </Button>
        <Button
          size="small"
          variant="danger"
          onClick={() => setConfirmDelete((v) => !v)}
        >
          <Trash2 size={14} /> Excluir
        </Button>
      </div>

      {showRestoreInput && (
        <div className="form-field" style={{ marginTop: 12 }}>
          <label htmlFor="restore-input">Arquivo de backup (.zip)</label>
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
              Restaurar backup
            </Button>
          </div>
          <p style={{ fontSize: 12 }}>
            A restauração cria uma nova instância a partir do backup.
            Os arquivos do jogo não vão no backup — instale o jogo na
            instância restaurada para jogar.
          </p>
        </div>
      )}

      {confirmDelete && (
        <div className="card" style={{ marginTop: 12 }}>
          <p>
            Excluir “{instance.name}” remove o diretório da instância e
            todos os arquivos dentro dele. Esta ação não pode ser desfeita.
          </p>
          <div className="modal-actions">
            <Button size="small" onClick={() => setConfirmDelete(false)}>
              Cancelar
            </Button>
            <Button
              size="small"
              variant="danger"
              onClick={handleDelete}
              disabled={busy}
            >
              Excluir instância
            </Button>
          </div>
        </div>
      )}
    </aside>
  );
}
