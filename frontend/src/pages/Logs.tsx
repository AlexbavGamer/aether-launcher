import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { save as saveDialog } from "@tauri-apps/plugin-dialog";
import { api, invokeErrorMessage } from "../services/tauri";
import type { LauncherLogContentDto, LauncherLogDto } from "../types";
import { Button } from "../components/common/Button";
import { formatBytes } from "../components/downloads/DownloadBar";

/**
 * Logs do próprio launcher (`<data-root>/logs/`): o arquivo
 * principal `aether.log`, as rotações e os relatórios de
 * encerramento inesperado. Não confundir com os logs do jogo —
 * esses continuam no painel de cada instância, na Biblioteca.
 * Somente leitura: nada aqui escreve ou apaga logs; Exportar
 * só copia o arquivo para um caminho escolhido pelo usuário.
 */
export function Logs() {
  const [files, setFiles] = useState<LauncherLogDto[]>([]);
  const [filesStatus, setFilesStatus] = useState<
    "loading" | "ready" | "error" | "empty"
  >("loading");
  const [filesError, setFilesError] = useState<string | null>(null);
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

  // The selected file name is mirrored in a ref so the
  // refresh flow (list + re-read) always agrees on which file
  // it is showing, even when the list changes underneath.
  const selectedRef = useRef<string | null>(null);

  const loadContent = useCallback(async (name: string) => {
    setContentStatus("loading");
    setContentError(null);
    try {
      const data = await api.readLauncherLog(name);
      setContent(data);
      setContentStatus("ready");
    } catch (err) {
      setContentError(invokeErrorMessage(err));
      setContentStatus("error");
    }
  }, []);

  const refreshAll = useCallback(async () => {
    setFilesStatus("loading");
    setFilesError(null);
    setExportMessage(null);
    setExportError(null);
    try {
      const data = await api.listLauncherLogs();
      setFiles(data);
      if (data.length === 0) {
        setFilesStatus("empty");
        selectedRef.current = null;
        setSelected(null);
        setContent(null);
        return;
      }
      setFilesStatus("ready");
      // Keep the current file when it still exists; the
      // backend already sorts `aether.log` first.
      const current = selectedRef.current;
      const name =
        current && data.some((f) => f.name === current)
          ? current
          : data[0].name;
      selectedRef.current = name;
      setSelected(name);
      await loadContent(name);
    } catch (err) {
      setFilesError(invokeErrorMessage(err));
      setFilesStatus("error");
    }
  }, [loadContent]);

  useEffect(() => {
    void refreshAll();
  }, [refreshAll]);

  function pickFile(name: string) {
    selectedRef.current = name;
    setSelected(name);
    void loadContent(name);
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

  const selectedMeta = files.find((f) => f.name === selected) ?? null;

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
    if (!selected) return;
    setExportBusy(true);
    setExportError(null);
    setExportMessage(null);
    try {
      const picked = await saveDialog({ defaultPath: selected });
      if (!picked) return; // O usuário cancelou o diálogo.
      const out = await api.exportLauncherLog(selected, picked);
      setExportMessage(`Log exportado para ${out.path}`);
    } catch (err) {
      setExportError(invokeErrorMessage(err));
    } finally {
      setExportBusy(false);
    }
  }

  async function handleOpenFolder() {
    setFolderError(null);
    try {
      await api.openLogsFolder();
    } catch (err) {
      setFolderError(invokeErrorMessage(err));
    }
  }

  return (
    <div>
      <p>
        Logs do próprio launcher — o arquivo principal e os relatórios de
        encerramento inesperado ficam aqui. Os logs do jogo continuam no
        painel de cada instância, na Biblioteca.
      </p>
      <div className="toolbar">
        <input
          className="logs-search"
          type="search"
          value={search}
          onChange={(e) => setSearch(e.target.value)}
          placeholder="Buscar no log…"
          aria-label="Buscar no log"
        />
        <Button onClick={() => void refreshAll()}>Atualizar</Button>
        <Button onClick={() => void handleCopy()} disabled={!content}>
          {copied ? "Copiado!" : "Copiar"}
        </Button>
        <Button
          onClick={() => void handleExport()}
          disabled={!selected || exportBusy}
        >
          Exportar
        </Button>
        <Button onClick={() => void handleOpenFolder()}>
          Abrir pasta de logs
        </Button>
      </div>
      {exportMessage && (
        <div className="card state-box" role="status">
          {exportMessage}
        </div>
      )}
      {exportError && (
        <div className="card state-box error" role="alert">
          Não foi possível exportar o log: {exportError}
        </div>
      )}
      {folderError && (
        <div className="card state-box error" role="alert">
          Não foi possível abrir a pasta de logs: {folderError}
        </div>
      )}
      {filesStatus === "loading" && (
        <div className="grid" aria-label="Carregando logs">
          <div className="card skeleton-card" aria-hidden="true">
            <div className="skeleton skeleton-line" />
            <div className="skeleton skeleton-line short" />
          </div>
        </div>
      )}
      {filesStatus === "error" && (
        <div className="card state-box error" role="alert">
          Não foi possível listar os logs: {filesError}
        </div>
      )}
      {filesStatus === "empty" && (
        <div className="card state-box">
          Nenhum arquivo de log ainda. Eles aparecem aqui quando o launcher
          escreve o primeiro log.
        </div>
      )}
      {filesStatus === "ready" && (
        <div className="logs-layout">
          <div
            className="card logs-file-list"
            role="listbox"
            aria-label="Arquivos de log"
          >
            {files.map((f) => (
              <button
                key={f.name}
                type="button"
                role="option"
                aria-selected={selected === f.name}
                className={`logs-file-item${
                  selected === f.name ? " selected" : ""
                }`}
                onClick={() => pickFile(f.name)}
              >
                <span className="logs-file-name">{f.name}</span>
                <span className="logs-file-meta">
                  {formatBytes(f.size_bytes)} •{" "}
                  {formatDate(f.modified_at)}
                </span>
              </button>
            ))}
          </div>
          <div>
            {contentStatus === "loading" && (
              <div className="card state-box">Carregando log…</div>
            )}
            {contentStatus === "error" && (
              <div className="card state-box error" role="alert">
                Não foi possível ler o log: {contentError}
              </div>
            )}
            {contentStatus === "ready" && content && (
              <>
                <p className="logs-meta">
                  {content.name} — {formatBytes(content.size_bytes)}
                  {selectedMeta &&
                    ` — modificado em ${formatDate(selectedMeta.modified_at)}`}
                  {` — ${visibleLines.length} de ${lines.length} linhas`}
                  {query ? ` (filtro: “${search.trim()}”)` : ""}
                </p>
                {content.truncated && (
                  <p className="logs-meta">
                    Mostrando só a parte final do arquivo (até 2 MB). Exporte
                    para ver o arquivo completo.
                  </p>
                )}
                <pre className="game-log logs-viewer">
                  {visibleText.length > 0
                    ? visibleText
                    : "Nenhuma linha corresponde à busca."}
                </pre>
              </>
            )}
          </div>
        </div>
      )}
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
