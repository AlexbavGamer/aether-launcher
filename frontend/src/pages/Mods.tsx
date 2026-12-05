import { useCallback, useEffect, useState } from "react";
import { AlertTriangle, Download, Search } from "lucide-react";
import { useInstances } from "../hooks/useInstances";
import { ContentManager } from "../components/instances/ContentManager";
import { Button } from "../components/common/Button";
import { Modal } from "../components/common/Modal";
import { ModpackResultCard } from "../components/common/ModpackResultCard";
import { PackIcon } from "../components/common/PackIcon";
import { api, invokeErrorMessage } from "../services/tauri";
import type {
  ModSearchResultDto,
  ModVersionDto,
  ProviderStatusDto,
} from "../types";

type Provider = "modrinth" | "curseforge";
type ListStatus = "loading" | "ready" | "error" | "empty";

const LOADER_LABELS: Record<string, string> = {
  fabric: "Fabric",
  quilt: "Quilt",
  forge: "Forge",
  neoforge: "NeoForge",
};

function loaderLabel(loader: string): string {
  return LOADER_LABELS[loader] ?? loader;
}

function formatDownloads(count?: number | null): string {
  if (count == null) return "";
  return `${count.toLocaleString("pt-BR")} downloads`;
}

function formatSize(bytes: number): string {
  if (bytes >= 1_048_576) {
    return `${(bytes / 1_048_576).toLocaleString("pt-BR", { maximumFractionDigits: 1 })} MB`;
  }
  return `${(bytes / 1024).toLocaleString("pt-BR", { maximumFractionDigits: 0 })} KB`;
}

/**
 * One-line label for a version in the version selector
 * (CurseForge style): number, Minecraft versions, loaders and
 * the file size — all from the provider's data.
 */
function versionLabel(version: ModVersionDto): string {
  const parts = [version.version_number];
  if (version.game_versions.length > 0) {
    parts.push(`Minecraft ${version.game_versions.join(", ")}`);
  }
  if (version.loaders.length > 0) {
    parts.push(version.loaders.map(loaderLabel).join(", "));
  }
  const size = version.files[0]?.size;
  if (size != null) {
    parts.push(formatSize(size));
  }
  return parts.join(" — ");
}

/**
 * Mods page (Fase 7): pick an instance and manage its real
 * content — mods, resource packs, shaders and worlds. The same
 * manager lives in the instance details panel. Below it, mods
 * can be searched on Modrinth and CurseForge and installed
 * straight into the selected instance (same version-selector
 * modal as the Modpacks page).
 */
export function Mods() {
  const { instances, status, error } = useInstances();
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const selected =
    instances.find((i) => i.id === selectedId) ?? instances[0] ?? null;
  // Bump after a successful provider install so the installed
  // list above (ContentManager) refetches.
  const [modsRefresh, setModsRefresh] = useState(0);

  const [provider, setProvider] = useState<Provider>("modrinth");
  const [providerStatus, setProviderStatus] = useState<ProviderStatusDto[]>([]);
  const [query, setQuery] = useState("");
  const [gameVersion, setGameVersion] = useState("");
  const [loader, setLoader] = useState("");
  const [results, setResults] = useState<ModSearchResultDto[]>([]);
  const [listStatus, setListStatus] = useState<ListStatus>("loading");
  const [listError, setListError] = useState<string | null>(null);

  const [selectedMod, setSelectedMod] = useState<ModSearchResultDto | null>(null);
  const [modVersions, setModVersions] = useState<ModVersionDto[]>([]);
  const [versionsStatus, setVersionsStatus] = useState<ListStatus>("loading");
  const [versionsError, setVersionsError] = useState<string | null>(null);
  const [selectedModVersionId, setSelectedModVersionId] = useState<string | null>(null);
  const [installing, setInstalling] = useState(false);
  const [installMessage, setInstallMessage] = useState<string | null>(null);
  const [installError, setInstallError] = useState<string | null>(null);

  const configured = (kind: Provider): boolean => {
    const entry = providerStatus.find((s) => s.provider === kind);
    return entry?.configured ?? false;
  };

  const notConfiguredReason = (kind: Provider): string | null => {
    const entry = providerStatus.find((s) => s.provider === kind);
    return entry && !entry.configured ? (entry.reason ?? null) : null;
  };

  const search = useCallback(async (kind: Provider, q: string, gv: string, ld: string) => {
    setListStatus("loading");
    setListError(null);
    setSelectedMod(null);
    try {
      const data = await api.searchMods(kind, {
        query: q,
        game_version: gv.trim() || null,
        loader: ld || null,
        limit: 20,
      });
      setResults(data);
      setListStatus(data.length === 0 ? "empty" : "ready");
    } catch (err) {
      setListError(invokeErrorMessage(err));
      setListStatus("error");
    }
  }, []);

  useEffect(() => {
    let cancelled = false;
    api
      .getProviderStatus()
      .then((data) => {
        if (!cancelled) setProviderStatus(data);
      })
      .catch(() => {
        if (!cancelled) setProviderStatus([]);
      });
    return () => {
      cancelled = true;
    };
  }, []);

  // The search filters follow the selected instance (a mod
  // must match its Minecraft version and loader), and the
  // browse list refreshes when the instance or provider
  // changes.
  const selectedIdValue = selected?.id;
  useEffect(() => {
    if (!selected) return;
    setGameVersion(selected.game_version);
    setLoader(selected.loader_type ?? "");
    void search(
      provider,
      "",
      selected.game_version,
      selected.loader_type ?? "",
    );
    // Only the identity of the instance / provider matters
    // here — typing in the filters must not re-search.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [provider, selectedIdValue, search]);

  async function handleSearch(e: React.FormEvent) {
    e.preventDefault();
    await search(provider, query, gameVersion, loader);
  }

  async function handleSelectMod(mod: ModSearchResultDto) {
    setSelectedMod(mod);
    setModVersions([]);
    setVersionsStatus("loading");
    setVersionsError(null);
    setSelectedModVersionId(null);
    setInstallMessage(null);
    setInstallError(null);
    // Full project details (icon, summary, downloads) come
    // from `getModpackProject`, not just the search hit.
    void api
      .getModpackProject(mod.provider, mod.project_id)
      .then((details) => {
        setSelectedMod((current) =>
          current !== null &&
          current.provider === details.provider &&
          current.project_id === details.project_id
            ? details
            : current,
        );
      })
      .catch(() => {
        // Search data is enough to list versions; keep it.
      });
    try {
      const data = await api.getModVersions(
        mod.provider,
        mod.project_id,
        gameVersion.trim() || null,
        loader || null,
      );
      setModVersions(data);
      setVersionsStatus(data.length === 0 ? "empty" : "ready");
      // Newest first: the latest version is pre-selected.
      setSelectedModVersionId(data.length > 0 ? data[0].version_id : null);
    } catch (err) {
      setVersionsError(invokeErrorMessage(err));
      setVersionsStatus("error");
    }
  }

  function handleCloseMod() {
    setSelectedMod(null);
    setModVersions([]);
    setVersionsStatus("loading");
    setVersionsError(null);
    setSelectedModVersionId(null);
    setInstallMessage(null);
    setInstallError(null);
  }

  async function handleInstallMod() {
    if (!selected || !selectedMod || !selectedModVersionId) return;
    const version = modVersions.find((v) => v.version_id === selectedModVersionId);
    if (!version) return;
    setInstalling(true);
    setInstallMessage(null);
    setInstallError(null);
    try {
      const installed = await api.installMod(
        selected.id,
        selectedMod.provider,
        selectedMod.project_id,
        version.version_id,
      );
      setInstallMessage(
        `"${installed.name}" instalado na instância "${selected.name}" e já aparece na lista acima.`,
      );
      setModsRefresh((n) => n + 1);
    } catch (err) {
      setInstallError(invokeErrorMessage(err));
    } finally {
      setInstalling(false);
    }
  }

  const curseforgeBlocked = provider === "curseforge" && !configured("curseforge");
  const instanceHasNoLoader = selected != null && selected.loader_type == null;

  return (
    <div>
      <p>Mods instalados por instância.</p>
      {status === "loading" && <p>Carregando instâncias…</p>}
      {status === "error" && (
        <p style={{ color: "var(--error)" }}>
          Não foi possível listar as instâncias: {error}
        </p>
      )}
      {status === "empty" && (
        <div className="card state-box" style={{ marginTop: 20 }}>
          <h2>Mods</h2>
          <p>
            Nenhuma instância ainda. Crie uma instância na Biblioteca
            para gerenciar mods, resource packs, shaders e mundos.
          </p>
        </div>
      )}
      {selected && (
        <div className="card" style={{ marginTop: 20 }}>
          <div className="form-field">
            <label htmlFor="mods-instance">Instância</label>
            <select
              id="mods-instance"
              value={selected.id}
              onChange={(e) => setSelectedId(e.target.value)}
            >
              {instances.map((i) => (
                <option key={i.id} value={i.id}>
                  {i.name} — {i.loader_label} {i.game_version}
                </option>
              ))}
            </select>
          </div>
          <ContentManager
            key={`${selected.id}:${modsRefresh}`}
            instanceId={selected.id}
            running={false}
          />
        </div>
      )}

      {selected && (
        <section className="card" style={{ marginTop: 20 }}>
          <h2>Buscar mods</h2>
          <p>
            Busque mods no Modrinth e na CurseForge e instale direto
            na instância selecionada (
            <strong>
              {selected.name} — {selected.loader_label} {selected.game_version}
            </strong>
            ). Os filtros já vêm da instância, porque o mod precisa
            ser compatível com a versão do Minecraft e o loader dela.
          </p>

          {instanceHasNoLoader && (
            <div className="card state-box">
              <AlertTriangle size={20} />
              <p>
                <strong>Esta instância não tem loader.</strong> Mods
                precisam de Fabric, Quilt, Forge ou NeoForge — instale
                um loader na instância antes de instalar mods.
              </p>
            </div>
          )}

          <div className="toolbar" role="tablist" aria-label="Provedor">
            {(["modrinth", "curseforge"] as Provider[]).map((kind) => (
              <Button
                key={kind}
                variant={provider === kind ? "primary" : "default"}
                onClick={() => setProvider(kind)}
                aria-selected={provider === kind}
              >
                {kind === "modrinth" ? "Modrinth" : "CurseForge"}
              </Button>
            ))}
            <span className="badge">
              {provider === "modrinth"
                ? "Sem chave — API pública"
                : configured("curseforge")
                  ? "API key configurada"
                  : "API key não configurada"}
            </span>
          </div>

          {curseforgeBlocked && (
            <div className="card state-box">
              <AlertTriangle size={20} />
              <p>
                <strong>CurseForge não configurado.</strong>{" "}
                {notConfiguredReason("curseforge") ??
                  "A pesquisa na CurseForge precisa de uma chave de API."}{" "}
                Defina a variável de ambiente <code>CURSEFORGE_API_KEY</code> ou
                a chave em <strong>Configurações</strong> (campo “Chave da
                API CurseForge”) e reinicie o launcher — a chave só passa
                a valer para as pesquisas depois do reinício.
              </p>
            </div>
          )}

          {!curseforgeBlocked && (
            <form onSubmit={handleSearch}>
              <div className="form-row">
                <div className="form-field">
                  <label htmlFor="mod-query">Buscar mods</label>
                  <input
                    id="mod-query"
                    value={query}
                    onChange={(e) => setQuery(e.target.value)}
                    placeholder="Ex.: JEI, sodium, create…"
                  />
                </div>
                <div className="form-field">
                  <label htmlFor="mod-version">Versão do Minecraft</label>
                  <input
                    id="mod-version"
                    value={gameVersion}
                    onChange={(e) => setGameVersion(e.target.value)}
                    placeholder="Ex.: 1.21.1"
                  />
                </div>
                <div className="form-field">
                  <label htmlFor="mod-loader">Loader</label>
                  <select
                    id="mod-loader"
                    value={loader}
                    onChange={(e) => setLoader(e.target.value)}
                  >
                    <option value="">Qualquer</option>
                    <option value="fabric">Fabric</option>
                    <option value="quilt">Quilt</option>
                    <option value="forge">Forge</option>
                    <option value="neoforge">NeoForge</option>
                  </select>
                </div>
              </div>
              <div className="toolbar" style={{ marginTop: 0 }}>
                <Button variant="primary" type="submit">
                  <Search size={15} /> Buscar
                </Button>
              </div>
            </form>
          )}

          {!curseforgeBlocked && listStatus === "loading" && (
            <div className="card state-box">Buscando mods…</div>
          )}
          {!curseforgeBlocked && listStatus === "error" && (
            <div className="card state-box error">
              Não foi possível buscar mods: {listError}{" "}
              <Button
                size="small"
                onClick={() => void search(provider, query, gameVersion, loader)}
              >
                Tentar novamente
              </Button>
            </div>
          )}
          {!curseforgeBlocked && listStatus === "empty" && (
            <div className="card state-box">
              Nenhum mod encontrado para essa busca. Tente outro termo ou remova os filtros.
            </div>
          )}
          {!curseforgeBlocked && listStatus === "ready" && (
            <div className="modpack-results-grid">
              {results.map((mod) => (
                <ModpackResultCard
                  key={`${mod.provider}:${mod.project_id}`}
                  pack={mod}
                  onOpen={() => void handleSelectMod(mod)}
                  labelContext="na página de mods"
                />
              ))}
            </div>
          )}
        </section>
      )}

      {selectedMod && selected && (
        <Modal title={selectedMod.name} onClose={handleCloseMod} wide>
          <p>
            <PackIcon iconUrl={selectedMod.icon_url} name={selectedMod.name} size={24} />{" "}
            {selectedMod.provider === "modrinth" ? "Modrinth" : "CurseForge"}
            {selectedMod.downloads != null && <> · {formatDownloads(selectedMod.downloads)}</>}
          </p>
          <p>{selectedMod.summary ?? "Sem descrição."}</p>
          <p>
            Instalar em:{" "}
            <strong>
              {selected.name} — {selected.loader_label} {selected.game_version}
            </strong>
          </p>
          {installMessage && <div className="card state-box">{installMessage}</div>}
          {installError && (
            <div className="card state-box error">
              Não foi possível instalar: {installError}
            </div>
          )}
          {versionsStatus === "loading" && <div className="card state-box">Carregando versões…</div>}
          {versionsStatus === "error" && (
            <div className="card state-box error">
              Não foi possível carregar as versões: {versionsError}
            </div>
          )}
          {versionsStatus === "empty" && (
            <div className="card state-box">
              Nenhuma versão deste mod para os filtros atuais.
            </div>
          )}
          {versionsStatus === "ready" && (
            <>
              <div className="form-field">
                <label htmlFor="mod-version-select">Versão</label>
                <select
                  id="mod-version-select"
                  value={selectedModVersionId ?? ""}
                  onChange={(e) => setSelectedModVersionId(e.target.value)}
                >
                  {modVersions.map((version) => (
                    <option key={version.version_id} value={version.version_id}>
                      {versionLabel(version)}
                    </option>
                  ))}
                </select>
              </div>
              <div className="modal-actions">
                <Button onClick={handleCloseMod}>Fechar</Button>
                <Button
                  variant="primary"
                  disabled={installing || !selectedModVersionId || instanceHasNoLoader}
                  onClick={() => void handleInstallMod()}
                  title={
                    instanceHasNoLoader
                      ? "Esta instância não tem loader — instale um loader antes de instalar mods"
                      : undefined
                  }
                >
                  <Download size={15} />{" "}
                  {installing ? "Instalando…" : "Instalar na instância"}
                </Button>
              </div>
            </>
          )}
        </Modal>
      )}
    </div>
  );
}
