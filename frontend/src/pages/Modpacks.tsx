import { useCallback, useEffect, useState } from "react";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import {
  AlertTriangle,
  Check,
  Copy,
  Download,
  Link2,
  Search,
  Share2,
  Upload,
} from "lucide-react";
import { api, invokeErrorMessage } from "../services/tauri";
import type {
  InstanceDto,
  ModpackSummaryDto,
  ModpackVersionDto,
  ProviderStatusDto,
  ShareCodeDto,
} from "../types";
import { Button } from "../components/common/Button";
import { PackIcon } from "../components/common/PackIcon";

type Provider = "modrinth" | "curseforge";
type ListStatus = "loading" | "ready" | "error" | "empty";

const LOADER_LABELS: Record<string, string> = {
  fabric: "Fabric",
  quilt: "Quilt",
  forge: "Forge",
  neoforge: "NeoForge",
};

function formatDownloads(count?: number | null): string {
  if (count == null) return "";
  return `${count.toLocaleString("pt-BR")} downloads`;
}

function loaderLabel(loader: string): string {
  return LOADER_LABELS[loader] ?? loader;
}

/**
 * Search-result card for the Modpacks page: the pack's real art
 * (`icon_url`) as a cover banner on top (own gradient + initial
 * when there is no icon or it fails to load — never a copied
 * cover), then a compact body with the name, the description
 * verbatim clamped to 3 lines, and the metadata (downloads,
 * Minecraft versions, loaders). Uniform height comes from the
 * grid (`grid-auto-rows: 1fr`) plus the flex-column body; the
 * description keeps its original language — nothing here
 * translates or invents data.
 */
function ModpackResultCard({
  pack,
  onOpen,
}: {
  pack: ModpackSummaryDto;
  onOpen: () => void;
}) {
  const [imgFailed, setImgFailed] = useState(false);
  const showArt = !!pack.icon_url && !imgFailed;
  return (
    <button
      type="button"
      className="card modpack-result-card"
      onClick={onOpen}
      aria-label={`Abrir ${pack.name} na página de modpacks`}
    >
      <span className="modpack-result-art">
        {showArt && (
          <img
            className="modpack-result-art-img"
            src={pack.icon_url as string}
            alt=""
            onError={() => setImgFailed(true)}
          />
        )}
        <span className="modpack-result-art-fallback" aria-hidden="true">
          {pack.name.slice(0, 1)}
        </span>
      </span>
      <span className="modpack-result-body">
        <h3 title={pack.name}>{pack.name}</h3>
        <p
          className="modpack-result-desc"
          title={pack.summary ?? undefined}
        >
          {pack.summary ?? "Sem descrição."}
        </p>
        <span className="modpack-result-meta">
          {formatDownloads(pack.downloads)}
          {pack.game_versions.length > 0 && (
            <>
              {" "}
              · Minecraft {pack.game_versions.slice(0, 3).join(", ")}
            </>
          )}
        </span>
        {pack.loaders.length > 0 && (
          <span className="modpack-result-meta">
            {pack.loaders.map(loaderLabel).join(" · ")}
          </span>
        )}
      </span>
    </button>
  );
}

/**
 * Modpacks (Fase 6): real search on Modrinth and CurseForge,
 * version details, install into a new instance, and ZIP import
 * (.mrpack / CurseForge export). No sample data: with no
 * results the page says so, and CurseForge without an API key
 * shows its honest "not configured" state instead of a search.
 */
export function Modpacks() {
  const [provider, setProvider] = useState<Provider>("modrinth");
  const [providerStatus, setProviderStatus] = useState<ProviderStatusDto[]>([]);
  const [query, setQuery] = useState("");
  const [gameVersion, setGameVersion] = useState("");
  const [loader, setLoader] = useState("");
  const [results, setResults] = useState<ModpackSummaryDto[]>([]);
  const [status, setStatus] = useState<ListStatus>("loading");
  const [error, setError] = useState<string | null>(null);

  const [selected, setSelected] = useState<ModpackSummaryDto | null>(null);
  const [versions, setVersions] = useState<ModpackVersionDto[]>([]);
  const [versionsStatus, setVersionsStatus] = useState<ListStatus>("loading");
  const [versionsError, setVersionsError] = useState<string | null>(null);
  const [installingVersion, setInstallingVersion] = useState<string | null>(null);
  const [installMessage, setInstallMessage] = useState<string | null>(null);
  const [installError, setInstallError] = useState<string | null>(null);

  const [zipPath, setZipPath] = useState("");
  const [zipMessage, setZipMessage] = useState<string | null>(null);
  const [zipError, setZipError] = useState<string | null>(null);
  const [zipBusy, setZipBusy] = useState(false);
  const [pickerFailed, setPickerFailed] = useState(false);

  // Compartilhar por código (extra da Fase 7): só instâncias
  // importadas de um modpack têm uma lista de arquivos para
  // compartilhar; instâncias Vanilla não aparecem aqui.
  const [instances, setInstances] = useState<InstanceDto[]>([]);
  const [shareInstanceId, setShareInstanceId] = useState("");
  const [shareOutcome, setShareOutcome] = useState<ShareCodeDto | null>(null);
  const [shareError, setShareError] = useState<string | null>(null);
  const [shareBusy, setShareBusy] = useState(false);
  const [copied, setCopied] = useState<"code" | "link" | null>(null);

  // T-1: exportar uma instância importada de modpack.
  const [exportProvider, setExportProvider] = useState<Provider>("modrinth");
  const [exportBusy, setExportBusy] = useState(false);
  const [exportMessage, setExportMessage] = useState<string | null>(null);
  const [exportError, setExportError] = useState<string | null>(null);

  // Importar por código ou link aether://.
  const [shareCode, setShareCode] = useState("");
  const [shareCodeName, setShareCodeName] = useState("");
  const [shareCodeMessage, setShareCodeMessage] = useState<string | null>(null);
  const [shareCodeError, setShareCodeError] = useState<string | null>(null);
  const [shareCodeBusy, setShareCodeBusy] = useState(false);

  const shareableInstances = instances.filter((i) => i.modpack_name != null);

  const configured = (kind: Provider): boolean => {
    const entry = providerStatus.find((s) => s.provider === kind);
    // Unknown status (backend unreachable) is not "configured":
    // the search below will surface the real error.
    return entry?.configured ?? false;
  };

  const notConfiguredReason = (kind: Provider): string | null => {
    const entry = providerStatus.find((s) => s.provider === kind);
    return entry && !entry.configured ? (entry.reason ?? null) : null;
  };

  const search = useCallback(async (kind: Provider, q: string, gv: string, ld: string) => {
    setStatus("loading");
    setError(null);
    setSelected(null);
    try {
      const data = await api.searchModpacks(kind, {
        query: q,
        game_version: gv.trim() || null,
        loader: ld || null,
        limit: 20,
      });
      setResults(data);
      setStatus(data.length === 0 ? "empty" : "ready");
    } catch (err) {
      setError(invokeErrorMessage(err));
      setStatus("error");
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
    api
      .getInstances()
      .then((data) => {
        if (!cancelled) setInstances(data);
      })
      .catch(() => {
        if (!cancelled) setInstances([]);
      });
    return () => {
      cancelled = true;
    };
  }, []);

  // Browse the most downloaded packs when the provider changes.
  useEffect(() => {
    void search(provider, "", "", "");
  }, [provider, search]);

  async function handleSearch(e: React.FormEvent) {
    e.preventDefault();
    await search(provider, query, gameVersion, loader);
  }

  async function handleSelect(pack: ModpackSummaryDto) {
    setSelected(pack);
    setVersions([]);
    setVersionsStatus("loading");
    setVersionsError(null);
    setInstallMessage(null);
    setInstallError(null);
    // T-1: full project details (icon, summary, downloads) come
    // from `get_modpack_project`, not just the search hit.
    void api
      .getModpackProject(pack.provider, pack.project_id)
      .then((details) => {
        setSelected((current) =>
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
      const data = await api.getModpackVersions(
        pack.provider,
        pack.project_id,
        gameVersion.trim() || null,
        loader || null,
      );
      setVersions(data);
      setVersionsStatus(data.length === 0 ? "empty" : "ready");
    } catch (err) {
      setVersionsError(invokeErrorMessage(err));
      setVersionsStatus("error");
    }
  }

  async function handleInstall(version: ModpackVersionDto) {
    if (!selected) return;
    setInstallingVersion(version.version_id);
    setInstallMessage(null);
    setInstallError(null);
    try {
      const job = await api.importModpack({
        source: {
          type: "provider",
          provider: version.provider,
          project_id: version.project_id,
          version_id: version.version_id,
        },
        name: selected.name,
      });
      setInstallMessage(
        `Importação iniciada: a instância "${selected.name}" está sendo criada ` +
          `(job ${job.id.slice(0, 8)}…). Acompanhe o progresso em Downloads; ` +
          `quando terminar, ela aparece na Biblioteca.`,
      );
    } catch (err) {
      setInstallError(invokeErrorMessage(err));
    } finally {
      setInstallingVersion(null);
    }
  }

  async function handlePickZip() {
    try {
      const picked = await openDialog({
        multiple: false,
        directory: false,
        filters: [{ name: "Modpack", extensions: ["mrpack", "zip"] }],
      });
      if (typeof picked === "string" && picked.length > 0) {
        setZipPath(picked);
        setZipError(null);
      }
    } catch {
      // No desktop dialog available (e.g. running in the browser
      // during development): fall back to typing the path.
      setPickerFailed(true);
    }
  }

  async function handleImportZip(e: React.FormEvent) {
    e.preventDefault();
    const path = zipPath.trim();
    if (!path) {
      setZipError("Escolha um arquivo .mrpack ou .zip primeiro.");
      return;
    }
    setZipBusy(true);
    setZipMessage(null);
    setZipError(null);
    try {
      const job = await api.importModpack({
        source: { type: "zip", zip_path: path },
      });
      setZipMessage(
        `Importação iniciada (job ${job.id.slice(0, 8)}…). Acompanhe o progresso em Downloads; ` +
          `quando terminar, a nova instância aparece na Biblioteca.`,
      );
      setZipPath("");
    } catch (err) {
      setZipError(invokeErrorMessage(err));
    } finally {
      setZipBusy(false);
    }
  }

  async function handleExportShareInstance(e: React.FormEvent) {
    e.preventDefault();
    if (!shareInstanceId) {
      setExportError("Escolha uma instância importada de um modpack.");
      return;
    }
    setExportBusy(true);
    setExportError(null);
    setExportMessage(null);
    try {
      const out = await api.exportModpack(shareInstanceId, exportProvider);
      setExportMessage(
        `Modpack exportado para ${out.path}` +
          (out.skipped.length > 0
            ? ` — ${out.skipped.length} arquivo(s) não puderam ser representados nesse formato.`
            : ""),
      );
    } catch (err) {
      setExportError(invokeErrorMessage(err));
    } finally {
      setExportBusy(false);
    }
  }

  async function handleGenerateShareCode(e: React.FormEvent) {
    e.preventDefault();
    if (!shareInstanceId) {
      setShareError("Escolha uma instância importada de um modpack.");
      return;
    }
    setShareBusy(true);
    setShareError(null);
    setShareOutcome(null);
    try {
      const outcome = await api.generateModpackShareCode(shareInstanceId);
      setShareOutcome(outcome);
    } catch (err) {
      setShareError(invokeErrorMessage(err));
    } finally {
      setShareBusy(false);
    }
  }

  async function copyText(text: string, which: "code" | "link") {
    try {
      await navigator.clipboard.writeText(text);
    } catch {
      // Fallback para contextos sem permissão de clipboard.
      const area = document.createElement("textarea");
      area.value = text;
      document.body.appendChild(area);
      area.select();
      document.execCommand("copy");
      document.body.removeChild(area);
    }
    setCopied(which);
    window.setTimeout(() => setCopied(null), 2000);
  }

  async function handleImportShareCode(e: React.FormEvent) {
    e.preventDefault();
    const code = shareCode.trim();
    if (!code) {
      setShareCodeError("Cole um código de compartilhamento ou um link aether://.");
      return;
    }
    setShareCodeBusy(true);
    setShareCodeMessage(null);
    setShareCodeError(null);
    try {
      const job = await api.importModpackFromCode(code, shareCodeName.trim() || null);
      setShareCodeMessage(
        `Importação iniciada (job ${job.id.slice(0, 8)}…). Acompanhe o progresso em Downloads; ` +
          `quando terminar, a nova instância aparece na Biblioteca.`,
      );
      setShareCode("");
      setShareCodeName("");
    } catch (err) {
      setShareCodeError(invokeErrorMessage(err));
    } finally {
      setShareCodeBusy(false);
    }
  }

  const curseforgeBlocked = provider === "curseforge" && !configured("curseforge");

  return (
    <div>
      <p>Descoberta e importação de modpacks — dados reais de Modrinth e CurseForge.</p>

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
            a valer para as pesquisas depois do reinício. A
            importação de arquivos .zip continua funcionando sem a
            chave.
          </p>
        </div>
      )}

      {!curseforgeBlocked && (
        <form onSubmit={handleSearch}>
          <div className="form-row">
            <div className="form-field">
              <label htmlFor="modpack-query">Buscar modpacks</label>
              <input
                id="modpack-query"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder="Ex.: ATM, Better Minecraft, skyblock…"
              />
            </div>
            <div className="form-field">
              <label htmlFor="modpack-version">Versão do Minecraft</label>
              <input
                id="modpack-version"
                value={gameVersion}
                onChange={(e) => setGameVersion(e.target.value)}
                placeholder="Ex.: 1.21.1"
              />
            </div>
            <div className="form-field">
              <label htmlFor="modpack-loader">Loader</label>
              <select
                id="modpack-loader"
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

      {!curseforgeBlocked && status === "loading" && (
        <div className="card state-box">Buscando modpacks…</div>
      )}
      {!curseforgeBlocked && status === "error" && (
        <div className="card state-box error">
          Não foi possível buscar modpacks: {error}{" "}
          <Button size="small" onClick={() => void search(provider, query, gameVersion, loader)}>
            Tentar novamente
          </Button>
        </div>
      )}
      {!curseforgeBlocked && status === "empty" && (
        <div className="card state-box">
          Nenhum modpack encontrado para essa busca. Tente outro termo ou remova os filtros.
        </div>
      )}
      {!curseforgeBlocked && status === "ready" && (
        <div className="modpack-results-grid">
          {results.map((pack) => (
            <ModpackResultCard
              key={`${pack.provider}:${pack.project_id}`}
              pack={pack}
              onOpen={() => void handleSelect(pack)}
            />
          ))}
        </div>
      )}

      {selected && (
        <section className="card" style={{ marginTop: 20 }}>
          <h2>
            <PackIcon iconUrl={selected.icon_url} name={selected.name} size={24} />{" "}
            {selected.name}
          </h2>
          <p>{selected.summary ?? "Sem descrição."}</p>
          <p>
            {selected.provider === "modrinth" ? "Modrinth" : "CurseForge"}
            {selected.downloads != null && <> · {formatDownloads(selected.downloads)}</>}
          </p>
          {installMessage && <div className="card state-box">{installMessage}</div>}
          {installError && (
            <div className="card state-box error">Não foi possível importar: {installError}</div>
          )}
          {versionsStatus === "loading" && <div className="card state-box">Carregando versões…</div>}
          {versionsStatus === "error" && (
            <div className="card state-box error">
              Não foi possível carregar as versões: {versionsError}
            </div>
          )}
          {versionsStatus === "empty" && (
            <div className="card state-box">
              Nenhuma versão deste modpack para os filtros atuais.
            </div>
          )}
          {versionsStatus === "ready" && (
            <ul>
              {versions.map((version) => (
                <li key={version.version_id} className="toolbar">
                  <span>
                    <strong>{version.version_number}</strong>
                    {version.game_versions.length > 0 && (
                      <> — Minecraft {version.game_versions.join(", ")}</>
                    )}
                    {version.loaders.length > 0 && (
                      <> — {version.loaders.map(loaderLabel).join(", ")}</>
                    )}
                    {version.files[0]?.size != null && (
                      <> — {(version.files[0].size / 1_048_576).toFixed(1)} MB</>
                    )}
                  </span>
                  <Button
                    variant="primary"
                    size="small"
                    disabled={installingVersion === version.version_id}
                    onClick={() => void handleInstall(version)}
                  >
                    <Download size={15} />{" "}
                    {installingVersion === version.version_id ? "Iniciando…" : "Instalar em nova instância"}
                  </Button>
                </li>
              ))}
            </ul>
          )}
        </section>
      )}

      <section className="card" style={{ marginTop: 20 }}>
        <h2>Importar de arquivo</h2>
        <p>
          Importe um modpack já baixado: um arquivo Modrinth (<code>.mrpack</code>) ou um ZIP de
          exportação CurseForge (<code>.zip</code> com <code>manifest.json</code>). O arquivo é
          inspecionado antes de extrair; arquivos que o manifesto referencia mas que não podem ser
          baixados (por exemplo, arquivos CurseForge sem a chave de API configurada) são listados
          na instância em vez de interromper a importação.
        </p>
        <form onSubmit={handleImportZip}>
          <div className="toolbar">
            <Button onClick={() => void handlePickZip()}>
              <Upload size={15} /> Escolher arquivo…
            </Button>
            {(pickerFailed || zipPath) && (
              <input
                value={zipPath}
                onChange={(e) => setZipPath(e.target.value)}
                placeholder="/caminho/para/modpack.mrpack"
                aria-label="Caminho do arquivo do modpack"
                style={{ flex: 1 }}
              />
            )}
          </div>
          {zipPath && <p>Arquivo: {zipPath}</p>}
          {zipMessage && <div className="card state-box">{zipMessage}</div>}
          {zipError && <div className="card state-box error">{zipError}</div>}
          <div className="toolbar" style={{ marginTop: 0 }}>
            <Button variant="primary" type="submit" disabled={zipBusy || !zipPath.trim()}>
              {zipBusy ? "Importando…" : "Importar em nova instância"}
            </Button>
          </div>
        </form>
      </section>

      <section className="card" style={{ marginTop: 20 }}>
        <h2>Compartilhar modpack</h2>
        <p>
          Gere um código (e um link <code>aether://modpack?code=…</code>) para uma instância
          importada de um modpack, sem servidor: quem receber o código importa o mesmo pacote
          em uma nova instância. O código leva apenas o nome do pacote, a versão do Minecraft,
          o loader e a lista de arquivos — <strong>configurações e arquivos personalizados
          (overrides) não vão no código</strong>. Para fidelidade total, use a exportação{" "}
          <code>.mrpack</code>.
        </p>
        {shareableInstances.length === 0 ? (
          <div className="card state-box">
            Nenhuma instância importada de um modpack ainda. Importe um modpack (por busca,
            por arquivo ou por código) para poder compartilhá-lo.
          </div>
        ) : (
          <form onSubmit={handleGenerateShareCode}>
            <div className="form-row">
              <div className="form-field">
                <label htmlFor="share-instance">Instância do modpack</label>
                <select
                  id="share-instance"
                  value={shareInstanceId}
                  onChange={(e) => setShareInstanceId(e.target.value)}
                >
                  <option value="">Escolher…</option>
                  {shareableInstances.map((instance) => (
                    <option key={instance.id} value={instance.id}>
                      {instance.modpack_name ?? instance.name} — Minecraft{" "}
                      {instance.game_version}
                    </option>
                  ))}
                </select>
              </div>
            </div>
            <div className="toolbar" style={{ marginTop: 0 }}>
              <Button variant="primary" type="submit" disabled={shareBusy || !shareInstanceId}>
                <Share2 size={15} /> {shareBusy ? "Gerando…" : "Gerar código de compartilhamento"}
              </Button>
            </div>
          </form>
        )}
        {shareError && (
          <div className="card state-box error">Não foi possível gerar o código: {shareError}</div>
        )}
        <form onSubmit={handleExportShareInstance} style={{ marginTop: 12 }}>
          <div className="form-row">
            <div className="form-field">
              <label htmlFor="export-provider">Exportar como</label>
              <select
                id="export-provider"
                value={exportProvider}
                onChange={(e) => setExportProvider(e.target.value as Provider)}
              >
                <option value="modrinth">Modrinth (.mrpack)</option>
                <option value="curseforge">CurseForge (.zip)</option>
              </select>
            </div>
          </div>
          <div className="toolbar" style={{ marginTop: 0 }}>
            <Button variant="default" type="submit" disabled={exportBusy || !shareInstanceId}>
              <Download size={15} />{" "}
              {exportBusy ? "Exportando…" : "Exportar modpack"}
            </Button>
          </div>
        </form>
        {exportMessage && <div className="card state-box">{exportMessage}</div>}
        {exportError && (
          <div className="card state-box error">Não foi possível exportar: {exportError}</div>
        )}
        {shareOutcome && (
          <div style={{ marginTop: 12 }}>
            <p>
              Código com {shareOutcome.file_count}{" "}
              {shareOutcome.file_count === 1 ? "arquivo" : "arquivos"}.
            </p>
            {shareOutcome.warnings.map((warning) => (
              <div key={warning} className="card state-box">
                <AlertTriangle size={20} />
                <p>{warning}</p>
              </div>
            ))}
            <div className="form-field">
              <label htmlFor="share-code">Código</label>
              <textarea
                id="share-code"
                readOnly
                value={shareOutcome.code}
                rows={4}
                style={{ width: "100%" }}
              />
            </div>
            <div className="toolbar">
              <Button onClick={() => void copyText(shareOutcome.code, "code")}>
                {copied === "code" ? <Check size={15} /> : <Copy size={15} />}{" "}
                {copied === "code" ? "Copiado!" : "Copiar código"}
              </Button>
              <Button onClick={() => void copyText(shareOutcome.link, "link")}>
                {copied === "link" ? <Check size={15} /> : <Link2 size={15} />}{" "}
                {copied === "link" ? "Copiado!" : "Copiar link"}
              </Button>
            </div>
            <p>
              Link: <code>{shareOutcome.link}</code>
            </p>
          </div>
        )}
      </section>

      <section className="card" style={{ marginTop: 20 }}>
        <h2>Importar por código</h2>
        <p>
          Cole um código de compartilhamento (<code>AETHER1-…</code>) ou um link{" "}
          <code>aether://modpack?code=…</code> recebido de outra pessoa. O código é validado
          antes de criar a instância; um código inválido não deixa instância órfã. A
          importação instala o jogo, o loader e os arquivos do pacote em uma nova instância,
          como na importação por arquivo — mas sem os overrides do pacote original.
        </p>
        <form onSubmit={handleImportShareCode}>
          <div className="form-row">
            <div className="form-field">
              <label htmlFor="import-code">Código ou link</label>
              <textarea
                id="import-code"
                value={shareCode}
                onChange={(e) => setShareCode(e.target.value)}
                placeholder="AETHER1-… ou aether://modpack?code=…"
                rows={3}
                style={{ width: "100%" }}
              />
            </div>
            <div className="form-field">
              <label htmlFor="import-code-name">Nome da instância (opcional)</label>
              <input
                id="import-code-name"
                value={shareCodeName}
                onChange={(e) => setShareCodeName(e.target.value)}
                placeholder="Padrão: nome do pacote"
              />
            </div>
          </div>
          {shareCodeMessage && <div className="card state-box">{shareCodeMessage}</div>}
          {shareCodeError && (
            <div className="card state-box error">
              Não foi possível importar: {shareCodeError}
            </div>
          )}
          <div className="toolbar" style={{ marginTop: 0 }}>
            <Button variant="primary" type="submit" disabled={shareCodeBusy || !shareCode.trim()}>
              <Download size={15} />{" "}
              {shareCodeBusy ? "Importando…" : "Importar em nova instância"}
            </Button>
          </div>
        </form>
      </section>
    </div>
  );
}
