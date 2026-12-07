import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { save as saveDialog } from "@tauri-apps/plugin-dialog";
import { api, invokeErrorMessage } from "../services/tauri";
import { useTranslation } from "../i18n";
import type {
  InstanceDto,
  InstanceLogDto,
  LauncherLogContentDto,
  LauncherLogDto,
} from "../types";
import { Button } from "../components/common/Button";
import { formatBytes } from "../components/downloads/DownloadBar";
import { useLaunch } from "../hooks/useLaunch";

/**
 * Página de Logs — o foco é o LOG DA INSTÂNCIA: os arquivos
 * que o jogo escreve em `<instância>/minecraft/logs/`
 * (`latest.log`, `debug.log`, rotacionados) e os relatórios de
 * crash em `<instância>/minecraft/crash-reports/`, mais a
 * sessão atual ao vivo. Os logs do próprio launcher
 * (`stratus.log` etc.) ficam na segunda aba, "Aplicativo", com
 * o comportamento de antes. Somente leitura: nada aqui escreve
 * ou apaga logs; Exportar só copia o arquivo para um caminho
 * escolhido pelo usuário.
 */

type LogTab = "instance" | "app";
type FilesStatus = "loading" | "ready" | "error";

/** A entrada "Sessão atual (ao vivo)" não é um arquivo. */
const LIVE_KEY = "__live__";

const LAST_INSTANCE_KEY = "stratus-logs-instance";

export function Logs() {
  const { t } = useTranslation();
  const [tab, setTab] = useState<LogTab>("instance");
  return (
    <div>
      <p>{t("logs.intro")}</p>
      <div className="logs-tab-row">
        <div className="filter-tabs" role="tablist" aria-label={t("logs.tablist_label")}>
          {(
            [
              ["instance", t("logs.tab_instance")],
              ["app", t("logs.tab_app")],
            ] as const
          ).map(([value, label]) => (
            <button
              key={value}
              type="button"
              role="tab"
              aria-selected={tab === value}
              className={`btn btn-small${
                tab === value ? " filter-tab-active" : ""
              }`}
              onClick={() => setTab(value)}
            >
              {label}
            </button>
          ))}
        </div>
      </div>
      {tab === "instance" ? <InstanceLogsTab /> : <LauncherLogsTab />}
    </div>
  );
}

// ----------------------------------------------------------------
// Visualizador genérico (lista de arquivos + busca + copiar +
// exportar + atualizar), usado pelas duas abas.
// ----------------------------------------------------------------

interface ViewerFile {
  key: string;
  name: string;
  meta: string;
  badge?: string;
  exportable: boolean;
  /** Origem no backend (só a aba da instância usa). */
  source?: "game" | "crash-report";
  /** RFC 3339, para a linha de metadados do conteúdo. */
  modifiedAt?: string;
}

interface LogViewerProps {
  files: ViewerFile[];
  status: FilesStatus;
  error: string | null;
  /** Muda quando o escopo muda (outra instância): reseta a seleção. */
  scopeKey: string;
  loadContent: (file: ViewerFile) => Promise<LauncherLogContentDto>;
  exportFile: (file: ViewerFile, outputPath: string) => Promise<string>;
  refreshFiles: () => Promise<void>;
  openFolder: () => Promise<void>;
  folderLabel: string;
  emptyMessage: string;
  /** Chave da entrada ao vivo, quando a aba tem uma. */
  liveKey?: string;
  /** Conteúdo da entrada ao vivo, atualizado pelo pai. */
  liveContent?: LauncherLogContentDto | null;
  /** Texto extra na linha de metadados quando a entrada ao vivo está selecionada. */
  liveExtraMeta?: string | null;
}

function LogViewer({
  files,
  status,
  error,
  scopeKey,
  loadContent,
  exportFile,
  refreshFiles,
  openFolder,
  folderLabel,
  emptyMessage,
  liveKey,
  liveContent,
  liveExtraMeta,
}: LogViewerProps) {
  const { t } = useTranslation();
  const [selected, setSelected] = useState<string | null>(null);
  const [content, setContent] = useState<LauncherLogContentDto | null>(null);
  const [contentStatus, setContentStatus] = useState<
    "loading" | "ready" | "error"
  >("loading");
  const [contentError, setContentError] = useState<string | null>(null);
  const [search, setSearch] = useState("");
  const [copied, setCopied] = useState(false);
  const [exportMessage, setExportMessage] = useState<string | null>(null);
  const [exportError, setExportError] = useState<string | null>(null);
  const [exportBusy, setExportBusy] = useState(false);
  const [folderError, setFolderError] = useState<string | null>(null);

  // The selected file key is mirrored in a ref so the refresh
  // flow always agrees on which file it is showing, even when
  // the list changes underneath.
  const selectedRef = useRef<string | null>(null);

  // O visualizador do log (o <pre> rolável) e quantas linhas
  // visíveis ele mostrava na última renderização — o efeito de
  // auto-scroll abaixo compara os dois.
  const viewerRef = useRef<HTMLPreElement>(null);
  const shownRef = useRef<{ key: string | null; count: number }>({
    key: null,
    count: 0,
  });

  // Callbacks em refs: os efeitos abaixo só dependem da lista
  // de arquivos, não da identidade das funções do pai.
  const loadContentRef = useRef(loadContent);
  loadContentRef.current = loadContent;
  const refreshFilesRef = useRef(refreshFiles);
  refreshFilesRef.current = refreshFiles;

  const loadFor = useCallback(
    async (file: ViewerFile) => {
      if (liveKey && file.key === liveKey) {
        setContent(liveContent ?? null);
        setContentStatus(liveContent ? "ready" : "loading");
        setContentError(null);
        return;
      }
      setContentStatus("loading");
      setContentError(null);
      try {
        const data = await loadContentRef.current(file);
        setContent(data);
        setContentStatus("ready");
      } catch (err) {
        setContentError(invokeErrorMessage(err));
        setContentStatus("error");
      }
    },
    [liveKey, liveContent],
  );
  const loadForRef = useRef(loadFor);
  loadForRef.current = loadFor;

  // Reseta a seleção quando o escopo muda (outra instância);
  // o efeito da lista abaixo escolhe o primeiro arquivo.
  const scopeRef = useRef(scopeKey);
  useEffect(() => {
    if (scopeRef.current !== scopeKey) {
      scopeRef.current = scopeKey;
      selectedRef.current = null;
      setSelected(null);
      setContent(null);
    }
  }, [scopeKey]);

  // Mantém a seleção quando o arquivo ainda existe, senão
  // escolhe o primeiro da lista — e (re)lê o conteúdo, o que
  // também é o que o Atualizar faz depois de relistar.
  useEffect(() => {
    if (status !== "ready" || files.length === 0) {
      selectedRef.current = null;
      setSelected(null);
      setContent(null);
      return;
    }
    const current = selectedRef.current;
    const target =
      current && files.some((f) => f.key === current)
        ? current
        : files[0].key;
    const file = files.find((f) => f.key === target);
    if (!file) return;
    selectedRef.current = target;
    setSelected(target);
    void loadForRef.current(file);
  }, [files, status]);

  // A entrada ao vivo atualiza sozinha quando chegam linhas.
  useEffect(() => {
    if (liveKey && selected === liveKey && liveContent) {
      setContent(liveContent);
      setContentStatus("ready");
    }
  }, [liveContent, liveKey, selected]);

  function pickFile(file: ViewerFile) {
    selectedRef.current = file.key;
    setSelected(file.key);
    void loadFor(file);
  }

  // Search filters lines (case-insensitive). The viewer, the
  // line count and Copiar all use the visible lines.
  const query = search.trim().toLowerCase();
  const lines = useMemo(() => {
    if (!content || content.content.length === 0) return [];
    const all = content.content.split("\n");
    // A trailing newline is not an extra empty line.
    if (all.length > 0 && all[all.length - 1] === "") all.pop();
    return all;
  }, [content]);
  const visibleLines = useMemo(
    () =>
      query ? lines.filter((l) => l.toLowerCase().includes(query)) : lines,
    [lines, query],
  );
  const visibleText = visibleLines.join("\n");

  // Auto-scroll: quando chegam linhas novas no mesmo arquivo,
  // o visualizador desce até o final para a linha mais recente
  // ficar visível sem o usuário precisar rolar. Trocar de
  // arquivo não rola (a leitura começa do topo) e com uma busca
  // ativa o scroll não é forçado, para não atrapalhar quem está
  // procurando algo no meio do log.
  useEffect(() => {
    const prev = shownRef.current;
    if (prev.key !== selected) {
      shownRef.current = { key: selected, count: visibleLines.length };
      return;
    }
    if (visibleLines.length > prev.count && !query) {
      const el = viewerRef.current;
      if (el) el.scrollTop = el.scrollHeight;
    }
    shownRef.current = { key: selected, count: visibleLines.length };
  }, [visibleLines.length, selected, query]);

  const selectedFile = files.find((f) => f.key === selected) ?? null;

  async function handleCopy() {
    try {
      await navigator.clipboard.writeText(visibleText);
    } catch {
      // Fallback para contextos sem permissão de clipboard.
      const area = document.createElement("textarea");
      area.value = visibleText;
      document.body.appendChild(area);
      area.select();
      document.execCommand("copy");
      document.body.removeChild(area);
    }
    setCopied(true);
    window.setTimeout(() => setCopied(false), 2000);
  }

  async function handleExport() {
    if (!selectedFile) return;
    setExportBusy(true);
    setExportError(null);
    setExportMessage(null);
    try {
      const picked = await saveDialog({ defaultPath: selectedFile.name });
      if (!picked) return; // O usuário cancelou o diálogo.
      const out = await exportFile(selectedFile, picked);
      setExportMessage(t("logs.exported_to", { path: out }));
    } catch (err) {
      setExportError(invokeErrorMessage(err));
    } finally {
      setExportBusy(false);
    }
  }

  async function handleRefresh() {
    setExportMessage(null);
    setExportError(null);
    await refreshFilesRef.current();
    // O efeito da lista relê a seleção quando a nova lista chega.
  }

  async function handleOpenFolder() {
    setFolderError(null);
    try {
      await openFolder();
    } catch (err) {
      setFolderError(invokeErrorMessage(err));
    }
  }

  return (
    <div>
      <div className="toolbar">
        <input
          className="logs-search"
          type="search"
          value={search}
          onChange={(e) => setSearch(e.target.value)}
          placeholder={t("logs.search_placeholder")}
          aria-label={t("logs.search_label")}
        />
        <Button onClick={() => void handleRefresh()}>{t("logs.refresh")}</Button>
        <Button onClick={() => void handleCopy()} disabled={!content}>
          {copied ? t("logs.copied") : t("logs.copy")}
        </Button>
        <Button
          onClick={() => void handleExport()}
          disabled={!selectedFile || !selectedFile.exportable || exportBusy}
          title={
            selectedFile && !selectedFile.exportable
              ? t("logs.export_live_title")
              : undefined
          }
        >
          {t("logs.export")}
        </Button>
        <Button onClick={() => void handleOpenFolder()}>{folderLabel}</Button>
      </div>
      {exportMessage && (
        <div className="card state-box" role="status">
          {exportMessage}
        </div>
      )}
      {exportError && (
        <div className="card state-box error" role="alert">
          {t("logs.export_error", { error: exportError })}
        </div>
      )}
      {folderError && (
        <div className="card state-box error" role="alert">
          {t("logs.open_folder_error", { error: folderError })}
        </div>
      )}
      {status === "loading" && (
        <div className="grid" aria-label={t("logs.loading_logs_label")}>
          <div className="card skeleton-card" aria-hidden="true">
            <div className="skeleton skeleton-line" />
            <div className="skeleton skeleton-line short" />
          </div>
        </div>
      )}
      {status === "error" && (
        <div className="card state-box error" role="alert">
          {t("logs.list_error", { error: error })}
        </div>
      )}
      {status === "ready" && files.length === 0 && (
        <div className="card state-box">{emptyMessage}</div>
      )}
      {status === "ready" && files.length > 0 && (
        <div className="logs-layout">
          <div
            className="card logs-file-list"
            role="listbox"
            aria-label={t("logs.files_label")}
          >
            {files.map((f) => (
              <button
                key={f.key}
                type="button"
                role="option"
                aria-selected={selected === f.key}
                className={`logs-file-item${
                  selected === f.key ? " selected" : ""
                }`}
                onClick={() => pickFile(f)}
              >
                <span className="logs-file-name">{f.name}</span>
                <span className="logs-file-meta">
                  {f.badge && <span className="badge warning">{f.badge}</span>}{" "}
                  {f.meta}
                </span>
              </button>
            ))}
          </div>
          <div>
            {contentStatus === "loading" && (
              <div className="card state-box">{t("logs.loading_log")}</div>
            )}
            {contentStatus === "error" && (
              <div className="card state-box error" role="alert">
                {t("logs.read_error", { error: contentError })}
              </div>
            )}
            {contentStatus === "ready" && content && (
              <>
                <p className="logs-meta">
                  {content.name} — {formatBytes(content.size_bytes)}
                  {selectedFile?.modifiedAt &&
                    ` — ${t("logs.meta_modified", { date: formatDate(selectedFile.modifiedAt) })}`}
                  {selectedFile?.key === liveKey &&
                    liveExtraMeta &&
                    ` — ${liveExtraMeta}`}
                  {` — ${
                    lines.length === 1
                      ? t("logs.meta_lines.one", {
                          visible: visibleLines.length,
                          total: lines.length,
                        })
                      : t("logs.meta_lines.other", {
                          visible: visibleLines.length,
                          total: lines.length,
                        })
                  }`}
                  {query ? ` ${t("logs.meta_filter", { query: search.trim() })}` : ""}
                </p>
                {content.truncated && (
                  <p className="logs-meta">
                    {t("logs.truncated_note")}
                  </p>
                )}
                <pre ref={viewerRef} className="game-log logs-viewer">
                  {visibleText.length > 0
                    ? visibleText
                    : t("logs.no_lines_match")}
                </pre>
              </>
            )}
          </div>
        </div>
      )}
    </div>
  );
}

// ----------------------------------------------------------------
// Aba "Instância": logs do jogo + sessão ao vivo.
// ----------------------------------------------------------------

function InstanceLogsTab() {
  const { t } = useTranslation();
  const [instances, setInstances] = useState<InstanceDto[]>([]);
  const [instancesStatus, setInstancesStatus] = useState<
    "loading" | "ready" | "error"
  >("loading");
  const [instancesError, setInstancesError] = useState<string | null>(null);
  const [selectedId, setSelectedId] = useState<string | null>(() => {
    try {
      return localStorage.getItem(LAST_INSTANCE_KEY);
    } catch {
      return null;
    }
  });
  const [files, setFiles] = useState<InstanceLogDto[]>([]);
  const [filesStatus, setFilesStatus] = useState<FilesStatus>("loading");
  const [filesError, setFilesError] = useState<string | null>(null);

  // Sessão atual ao vivo: linhas bufferizadas via
  // `get_game_logs` + linhas que chegam pelo evento `game-log`
  // (o mesmo padrão do painel de detalhes).
  const { lines, running } = useLaunch(selectedId);

  useEffect(() => {
    let cancelled = false;
    void api
      .getInstances()
      .then((data) => {
        if (cancelled) return;
        setInstances(data);
        setInstancesStatus("ready");
        setSelectedId((prev) => {
          if (prev && data.some((i) => i.id === prev)) return prev;
          return data.length > 0 ? data[0].id : null;
        });
      })
      .catch((err) => {
        if (cancelled) return;
        setInstancesError(invokeErrorMessage(err));
        setInstancesStatus("error");
      });
    return () => {
      cancelled = true;
    };
  }, []);

  useEffect(() => {
    try {
      if (selectedId) localStorage.setItem(LAST_INSTANCE_KEY, selectedId);
      else localStorage.removeItem(LAST_INSTANCE_KEY);
    } catch {
      // Modo privado etc. — a seleção só não é lembrada.
    }
  }, [selectedId]);

  const refreshFiles = useCallback(async () => {
    if (!selectedId) return;
    setFilesStatus("loading");
    setFilesError(null);
    try {
      const data = await api.listInstanceLogs(selectedId);
      setFiles(data);
      setFilesStatus("ready");
    } catch (err) {
      setFilesError(invokeErrorMessage(err));
      setFilesStatus("error");
    }
  }, [selectedId]);

  useEffect(() => {
    setFiles([]);
    setFilesStatus("loading");
    setFilesError(null);
    if (!selectedId) return;
    void refreshFiles();
  }, [selectedId, refreshFiles]);

  const liveContent = useMemo<LauncherLogContentDto>(() => {
    const text = lines.map((l) => l.line).join("\n");
    return {
      api_version: 1,
      name: t("logs.live_session"),
      content:
        text.length > 0 ? text : t("logs.live_empty"),
      truncated: false,
      size_bytes: new TextEncoder().encode(text).length,
    };
  }, [lines, t]);

  const viewerFiles = useMemo<ViewerFile[]>(
    () => [
      {
        key: LIVE_KEY,
        name: t("logs.live_session"),
        meta: t("logs.live_meta"),
        exportable: false,
      },
      ...files.map((f) => ({
        key: `${f.source}:${f.name}`,
        name: f.name,
        meta: `${formatBytes(f.size_bytes)} • ${formatDate(f.modified_at)}`,
        badge: f.source === "crash-report" ? "Crash report" : undefined,
        exportable: true,
        source: f.source,
        modifiedAt: f.modified_at,
      })),
    ],
    [files, t],
  );

  const loadContent = useCallback(
    async (file: ViewerFile) => {
      if (!selectedId || !file.source) {
        throw new Error(t("logs.no_instance_selected"));
      }
      return api.readInstanceLog(selectedId, file.source, file.name);
    },
    [selectedId, t],
  );

  const exportFile = useCallback(
    async (file: ViewerFile, outputPath: string) => {
      if (!selectedId || !file.source) {
        throw new Error(t("logs.no_instance_selected"));
      }
      const out = await api.exportInstanceLog(
        selectedId,
        file.source,
        file.name,
        outputPath,
      );
      return out.path;
    },
    [selectedId, t],
  );

  const openFolder = useCallback(async () => {
    if (!selectedId) return;
    await api.openInstanceLogsFolder(selectedId);
  }, [selectedId]);

  if (instancesStatus === "loading") {
    return <div className="card state-box">{t("logs.loading_instances")}</div>;
  }
  if (instancesStatus === "error") {
    return (
      <div className="card state-box error" role="alert">
        {t("logs.list_instances_error", { error: instancesError })}
      </div>
    );
  }
  if (instances.length === 0 || !selectedId) {
    return (
      <div className="card state-box">
        {t("logs.no_instances")}
      </div>
    );
  }

  return (
    <div>
      <div className="logs-instance-row">
        <label htmlFor="logs-instance">{t("logs.instance_label")}</label>
        <select
          id="logs-instance"
          value={selectedId}
          onChange={(e) => setSelectedId(e.target.value || null)}
        >
          {instances.map((i) => (
            <option key={i.id} value={i.id}>
              {i.name} — {i.game_version}
              {i.loader_label ? ` (${i.loader_label})` : ""}
            </option>
          ))}
        </select>
      </div>
      <LogViewer
        files={viewerFiles}
        status={filesStatus}
        error={filesError}
        scopeKey={selectedId}
        loadContent={loadContent}
        exportFile={exportFile}
        refreshFiles={refreshFiles}
        openFolder={openFolder}
        folderLabel={t("logs.open_folder")}
        emptyMessage={t("logs.empty_instance")}
        liveKey={LIVE_KEY}
        liveContent={liveContent}
        liveExtraMeta={running ? t("logs.live_running") : t("logs.live_not_running")}
      />
    </div>
  );
}

// ----------------------------------------------------------------
// Aba "Aplicativo": logs do próprio launcher, como antes.
// ----------------------------------------------------------------

function LauncherLogsTab() {
  const { t } = useTranslation();
  const [files, setFiles] = useState<LauncherLogDto[]>([]);
  const [filesStatus, setFilesStatus] = useState<FilesStatus>("loading");
  const [filesError, setFilesError] = useState<string | null>(null);

  const refreshFiles = useCallback(async () => {
    setFilesStatus("loading");
    setFilesError(null);
    try {
      const data = await api.listLauncherLogs();
      setFiles(data);
      setFilesStatus("ready");
    } catch (err) {
      setFilesError(invokeErrorMessage(err));
      setFilesStatus("error");
    }
  }, []);

  useEffect(() => {
    void refreshFiles();
  }, [refreshFiles]);

  const viewerFiles = useMemo<ViewerFile[]>(
    () =>
      files.map((f) => ({
        key: f.name,
        name: f.name,
        meta: `${formatBytes(f.size_bytes)} • ${formatDate(f.modified_at)}`,
        exportable: true,
        modifiedAt: f.modified_at,
      })),
    [files],
  );

  return (
    <div>
      <p>{t("logs.app_intro")}</p>
      <LogViewer
        files={viewerFiles}
        status={filesStatus}
        error={filesError}
        scopeKey="app"
        loadContent={(file) => api.readLauncherLog(file.name)}
        exportFile={async (file, outputPath) => {
          const out = await api.exportLauncherLog(file.name, outputPath);
          return out.path;
        }}
        refreshFiles={refreshFiles}
        openFolder={() => api.openLogsFolder()}
        folderLabel={t("logs.open_folder")}
        emptyMessage={t("logs.empty_app")}
      />
    </div>
  );
}

function formatDate(iso: string): string {
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return iso;
  return date.toLocaleString("pt-BR", {
    day: "2-digit",
    month: "2-digit",
    year: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  });
}
