import { useCallback, useEffect, useState } from "react";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { Box, Globe, Plus, Puzzle, Trash2 } from "lucide-react";
import { api, invokeErrorMessage } from "../../services/tauri";
import type {
  ModDto,
  ResourcePackDto,
  ShaderDto,
  WorldDto,
} from "../../types";
import { Button } from "../common/Button";

export interface ContentCounts {
  mods: number;
  resourcePacks: number;
  shaders: number;
  worlds: number;
}

type Tab = "mods" | "packs" | "shaders" | "worlds";

const TABS: { id: Tab; label: string; icon: typeof Puzzle }[] = [
  { id: "mods", label: "Mods", icon: Puzzle },
  { id: "packs", label: "Resource Packs", icon: Box },
  { id: "shaders", label: "Shaders", icon: Globe },
  { id: "worlds", label: "Mundos", icon: Globe },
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
 * with their size. Adding a file uses the desktop file dialog
 * with a path field as fallback (browser dev mode); nothing is
 * ever faked. Content changes are blocked while the game runs.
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
        ? [{ name: "Mod", extensions: ["jar"] }]
        : [{ name: "Arquivo", extensions: ["zip"] }];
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
      setError("Escolha um arquivo primeiro.");
      return;
    }
    await run(async () => {
      if (tab === "mods") await api.addMod(instanceId, path);
      else if (tab === "packs") await api.addResourcePack(instanceId, path);
      else if (tab === "shaders") await api.addShader(instanceId, path);
      else await api.addWorld(instanceId, path);
      setAddPath("");
    }, "Arquivo adicionado.");
  }

  const addLabel =
    tab === "mods"
      ? "Adicionar mod (.jar)"
      : tab === "packs"
        ? "Adicionar resource pack (.zip)"
        : tab === "shaders"
          ? "Adicionar shader (.zip)"
          : "Adicionar mundo (.zip com level.dat)";

  return (
    <div>
      <div className="content-tabs" role="tablist" aria-label="Conteúdo da instância">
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
            <Icon size={14} /> {label}
          </Button>
        ))}
      </div>

      {loading && <p>Carregando conteúdo…</p>}
      {error && <p style={{ color: "var(--error)" }}>{error}</p>}
      {message && <p style={{ color: "var(--success, green)" }}>{message}</p>}

      {!loading && !error && (
        <>
          {tab === "mods" && (
            <ContentList
              empty="Nenhum mod instalado. Adicione um arquivo .jar abaixo."
              items={mods.map((m) => ({
                key: m.file_name,
                title: m.name,
                subtitle: [
                  m.version ? `v${m.version}` : null,
                  m.authors.length > 0 ? `por ${m.authors.join(", ")}` : null,
                  m.source !== "none" ? m.source : null,
                ]
                  .filter(Boolean)
                  .join(" · "),
                description: m.description ?? undefined,
                size: formatBytes(m.size_bytes),
                enabled: m.enabled,
                onToggle: () =>
                  void run(() =>
                    api.setModEnabled(instanceId, m.file_name, !m.enabled),
                  ),
                onRemove: () => void run(() => api.removeMod(instanceId, m.file_name)),
              }))}
              busy={busy}
              running={running}
              confirmRemove={confirmRemove}
              setConfirmRemove={setConfirmRemove}
            />
          )}
          {tab === "packs" && (
            <ContentList
              empty="Nenhum resource pack instalado. Adicione um arquivo .zip abaixo."
              items={packs.map((p) => ({
                key: p.file_name,
                title: p.name,
                subtitle: p.kind === "folder" ? "pasta" : ".zip",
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
              empty="Nenhum shader instalado. Adicione um arquivo .zip abaixo."
              items={shaders.map((s) => ({
                key: s.file_name,
                title: s.name,
                subtitle: s.kind === "folder" ? "pasta" : ".zip",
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
              empty="Nenhum mundo salvo. Adicione um arquivo .zip com level.dat abaixo."
              items={worlds.map((w) => ({
                key: w.file_name,
                title: w.name,
                subtitle: w.has_level_dat
                  ? "mundo válido"
                  : "sem level.dat — cópia incompleta?",
                description: w.last_modified
                  ? `Modificado em ${new Date(w.last_modified).toLocaleString("pt-BR")}`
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
              placeholder="/caminho/do/arquivo"
              style={{ flex: 1, minWidth: 0 }}
              disabled={busy || running}
            />
            <Button
              size="small"
              onClick={handlePickFile}
              disabled={busy || running}
            >
              Escolher…
            </Button>
          </div>
          {pickerFailed && (
            <p style={{ fontSize: 12 }}>
              A janela de arquivos não está disponível aqui — digite o
              caminho do arquivo.
            </p>
          )}
        </div>
        <div className="modal-actions">
          <Button
            size="small"
            variant="primary"
            type="submit"
            disabled={busy || running || !addPath.trim()}
          >
            <Plus size={14} /> Adicionar
          </Button>
        </div>
        {running && (
          <p style={{ fontSize: 12 }}>
            O jogo está rodando — pare o jogo para mudar o conteúdo da
            instância.
          </p>
        )}
        {tab === "shaders" && (
          <p style={{ fontSize: 12 }}>
            A seleção de shaders usa a chave <code>shaderPack</code> do
            options.txt (convenção OptiFine). Shaders escolhidos só no
            Iris aparecem como desabilitados aqui.
          </p>
        )}
        {tab === "worlds" && (
          <p style={{ fontSize: 12 }}>
            Mundos não têm ativar/desativar: eles são escolhidos dentro
            do jogo.
          </p>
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
                title={item.enabled ? "Desabilitar" : "Habilitar"}
              >
                {item.enabled ? "Ativo" : "Inativo"}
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
                onClick={() => setConfirmRemove(item.key)}
                disabled={busy || running}
                title="Remover"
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
