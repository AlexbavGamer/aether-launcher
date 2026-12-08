import { useCallback, useEffect, useState } from "react";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import {
  AlertTriangle,
  Check,
  ChevronLeft,
  ChevronRight,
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
  ProviderStatusDto,
  ShareCodeDto,
} from "../types";
import { Button } from "../components/common/Button";
import { ModpackResultCard } from "../components/common/ModpackResultCard";
import { ModpackDetailModal } from "../components/search/ModpackDetailModal";
import {
  PROVIDER_LABELS,
  PROVIDER_ORDER,
} from "../components/common/providers";
import type { ModpackProvider } from "../components/common/providers";
import { useTranslation } from "../i18n";

type Provider = ModpackProvider;
/// Export is only supported in the Modrinth (.mrpack) and
/// CurseForge formats — ATLauncher, FTB and Technic publish
/// no export format Stratus can write.
type ExportProvider = "modrinth" | "curseforge";
type ListStatus = "loading" | "ready" | "error" | "empty";

/// Results per search page (the backend returns at most
/// this many; "Próxima" is disabled on a short page).
const PAGE_SIZE = 20;

/**
 * Modpacks (Fase 6): real search on Modrinth and CurseForge,
 * version details, install into a new instance, and ZIP import
 * (.mrpack / CurseForge export). No sample data: with no
 * results the page says so, and CurseForge without an API key
 * shows its honest "not configured" state instead of a search.
 */
export function Modpacks() {
  const { t } = useTranslation();
  const [provider, setProvider] = useState<Provider>("modrinth");
  const [providerStatus, setProviderStatus] = useState<ProviderStatusDto[]>([]);
  const [query, setQuery] = useState("");
  const [gameVersion, setGameVersion] = useState("");
  const [loader, setLoader] = useState("");
  const [results, setResults] = useState<ModpackSummaryDto[]>([]);
  const [status, setStatus] = useState<ListStatus>("loading");
  const [error, setError] = useState<string | null>(null);
  const [page, setPage] = useState(1);

  const [selected, setSelected] = useState<ModpackSummaryDto | null>(null);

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
  const [shareIncludeOverrides, setShareIncludeOverrides] = useState(true);
  const [shareOutcome, setShareOutcome] = useState<ShareCodeDto | null>(null);
  const [shareError, setShareError] = useState<string | null>(null);
  const [shareBusy, setShareBusy] = useState(false);
  const [copied, setCopied] = useState<"code" | "link" | null>(null);

  // T-1: exportar uma instância importada de modpack.
  const [exportProvider, setExportProvider] = useState<ExportProvider>("modrinth");
  const [exportBusy, setExportBusy] = useState(false);
  const [exportMessage, setExportMessage] = useState<string | null>(null);
  const [exportError, setExportError] = useState<string | null>(null);

  // Importar por código ou link stratus://.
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

  const search = useCallback(async (kind: Provider, q: string, gv: string, ld: string, p = 1) => {
    setStatus("loading");
    setError(null);
    setSelected(null);
    try {
      const data = await api.searchModpacks(kind, {
        query: q,
        game_version: gv.trim() || null,
        loader: ld || null,
        limit: PAGE_SIZE,
        offset: (p - 1) * PAGE_SIZE,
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
    setPage(1);
    void search(provider, "", "", "", 1);
  }, [provider, search]);

  async function handleSearch(e: React.FormEvent) {
    e.preventDefault();
    setPage(1);
    await search(provider, query, gameVersion, loader, 1);
  }

  async function handlePage(next: number) {
    if (next < 1) return;
    setPage(next);
    await search(provider, query, gameVersion, loader, next);
  }

  async function handleSelect(pack: ModpackSummaryDto) {
    // The detail modal (shared with the Ctrl+K palette) loads
    // the versions and handles the install itself.
    setSelected(pack);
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
      setZipError(t("modpacks.choose_file_first"));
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
        t("modpacks.import_started", { job: job.id.slice(0, 8) }),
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
      setExportError(t("modpacks.choose_instance_first"));
      return;
    }
    setExportBusy(true);
    setExportError(null);
    setExportMessage(null);
    try {
      const out = await api.exportModpack(shareInstanceId, exportProvider);
      setExportMessage(
        t("modpacks.exported_to", { path: out.path }) +
          (out.skipped.length > 0
            ? t("modpacks.export_skipped", { count: out.skipped.length })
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
      setShareError(t("modpacks.choose_instance_first"));
      return;
    }
    setShareBusy(true);
    setShareError(null);
    setShareOutcome(null);
    try {
      const outcome = await api.generateModpackShareCode(shareInstanceId, shareIncludeOverrides);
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
      setShareCodeError(t("modpacks.import_code_empty"));
      return;
    }
    setShareCodeBusy(true);
    setShareCodeMessage(null);
    setShareCodeError(null);
    try {
      const job = await api.importModpackFromCode(code, shareCodeName.trim() || null);
      setShareCodeMessage(
        t("modpacks.import_started", { job: job.id.slice(0, 8) }),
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
      <p>
        {t("modpacks.intro")}
      </p>

      <div className="toolbar" role="tablist" aria-label={t("modpacks.provider_label")}>
        {PROVIDER_ORDER.map((kind) => (
          <Button
            key={kind}
            variant={provider === kind ? "primary" : "default"}
            onClick={() => setProvider(kind)}
            aria-selected={provider === kind}
          >
            {PROVIDER_LABELS[kind]}
          </Button>
        ))}
        <span className="badge">
          {provider === "curseforge"
            ? configured("curseforge")
              ? t("modpacks.api_key_configured")
              : t("modpacks.api_key_not_configured")
            : t("modpacks.public_api")}
        </span>
      </div>

      {curseforgeBlocked && (
        <div className="card state-box">
          <AlertTriangle size={20} />
          <p>
            <strong>{t("modpacks.curseforge_blocked_title")}</strong>{" "}
            {notConfiguredReason("curseforge") ??
              t("modpacks.curseforge_needs_key")}{" "}
            {t("modpacks.curseforge_blocked_before")}{" "}
            <code>CURSEFORGE_API_KEY</code>{" "}
            {t("modpacks.curseforge_blocked_middle")}{" "}
            <strong>{t("mods.curseforge_blocked_settings")}</strong>{" "}
            {t("modpacks.curseforge_blocked_after")}
          </p>
        </div>
      )}

      {!curseforgeBlocked && (
        <form onSubmit={handleSearch}>
          <div className="form-row">
            <div className="form-field">
              <label htmlFor="modpack-query">{t("modpacks.search_label")}</label>
              <input
                id="modpack-query"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder={t("modpacks.search_placeholder")}
              />
            </div>
            <div className="form-field">
              <label htmlFor="modpack-version">{t("modpacks.game_version_label")}</label>
              <input
                id="modpack-version"
                value={gameVersion}
                onChange={(e) => setGameVersion(e.target.value)}
                placeholder={t("modpacks.game_version_placeholder")}
              />
            </div>
            <div className="form-field">
              <label htmlFor="modpack-loader">{t("modpacks.loader_label")}</label>
              <select
                id="modpack-loader"
                value={loader}
                onChange={(e) => setLoader(e.target.value)}
              >
                <option value="">{t("modpacks.loader_any")}</option>
                <option value="fabric">Fabric</option>
                <option value="quilt">Quilt</option>
                <option value="forge">Forge</option>
                <option value="neoforge">NeoForge</option>
              </select>
            </div>
          </div>
          <div className="toolbar" style={{ marginTop: 0 }}>
            <Button variant="primary" type="submit">
              <Search size={15} /> {t("modpacks.search_button")}
            </Button>
          </div>
        </form>
      )}

      {!curseforgeBlocked && status === "loading" && (
        <div className="card state-box">{t("modpacks.searching")}</div>
      )}
      {!curseforgeBlocked && status === "error" && (
        <div className="card state-box error">
          {t("modpacks.search_failed", { error: error ?? "" })}{" "}
          <Button size="small" onClick={() => void search(provider, query, gameVersion, loader, page)}>
            {t("modpacks.retry")}
          </Button>
        </div>
      )}
      {!curseforgeBlocked && status === "empty" && (
        <div className="card state-box">
          {t("modpacks.search_empty")}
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
      {!curseforgeBlocked && (status === "ready" || (status === "empty" && page > 1)) && (
        <div className="toolbar" style={{ justifyContent: "center", marginTop: 16 }}>
          <Button size="small" disabled={page <= 1} onClick={() => void handlePage(page - 1)}>
            <ChevronLeft size={15} /> {t("modpacks.previous_page")}
          </Button>
          <span>{t("modpacks.page", { page })}</span>
          <Button
            size="small"
            disabled={results.length < PAGE_SIZE}
            onClick={() => void handlePage(page + 1)}
          >
            {t("modpacks.next_page")} <ChevronRight size={15} />
          </Button>
        </div>
      )}

      {selected && (
        <ModpackDetailModal
          pack={selected}
          gameVersion={gameVersion}
          loader={loader}
          onClose={() => setSelected(null)}
        />
      )}

      <section className="card" style={{ marginTop: 20 }}>
        <h2>{t("modpacks.import_file_title")}</h2>
        <p>
          {t("modpacks.import_file_before")}
          <code>.mrpack</code>
          {t("modpacks.import_file_middle1")}
          <code>.zip</code>
          {t("modpacks.import_file_middle2")}
          <code>manifest.json</code>
          {t("modpacks.import_file_after")}
        </p>
        <form onSubmit={handleImportZip}>
          <div className="toolbar">
            <Button onClick={() => void handlePickZip()}>
              <Upload size={15} /> {t("modpacks.choose_file")}
            </Button>
            {(pickerFailed || zipPath) && (
              <input
                value={zipPath}
                onChange={(e) => setZipPath(e.target.value)}
                placeholder={t("modpacks.zip_path_placeholder")}
                aria-label={t("modpacks.zip_path_label")}
                style={{ flex: 1 }}
              />
            )}
          </div>
          {zipPath && <p>{t("modpacks.chosen_file", { path: zipPath })}</p>}
          {zipMessage && <div className="card state-box">{zipMessage}</div>}
          {zipError && <div className="card state-box error">{zipError}</div>}
          <div className="toolbar" style={{ marginTop: 0 }}>
            <Button variant="primary" type="submit" disabled={zipBusy || !zipPath.trim()}>
              {zipBusy ? t("modpacks.importing") : t("modpacks.import_button")}
            </Button>
          </div>
        </form>
      </section>

      <section className="card" style={{ marginTop: 20 }}>
        <h2>{t("modpacks.share_title")}</h2>
        <p>
          {t("modpacks.share_before")}
          <code>stratus://modpack?code=…</code>
          {t("modpacks.share_middle")}
          <strong>{t("modpacks.share_strong")}</strong>
          {t("modpacks.share_after")}
          <code>.mrpack</code>.
        </p>
        {shareableInstances.length === 0 ? (
          <div className="card state-box">
            {t("modpacks.share_none")}
          </div>
        ) : (
          <form onSubmit={handleGenerateShareCode}>
            <div className="form-row">
              <div className="form-field">
                <label htmlFor="share-instance">{t("modpacks.share_instance_label")}</label>
                <select
                  id="share-instance"
                  value={shareInstanceId}
                  onChange={(e) => setShareInstanceId(e.target.value)}
                >
                  <option value="">{t("modpacks.choose")}</option>
                  {shareableInstances.map((instance) => (
                    <option key={instance.id} value={instance.id}>
                      {instance.modpack_name ?? instance.name} — Minecraft{" "}
                      {instance.game_version}
                    </option>
                  ))}
                </select>
              </div>
            </div>
            <div className="form-row">
              <label>
                <input
                  type="checkbox"
                  checked={shareIncludeOverrides}
                  onChange={(e) => setShareIncludeOverrides(e.target.checked)}
                />{" "}
                {t("modpacks.share_include_overrides")}
              </label>
            </div>
            <div className="toolbar" style={{ marginTop: 0 }}>
              <Button variant="primary" type="submit" disabled={shareBusy || !shareInstanceId}>
                <Share2 size={15} /> {shareBusy ? t("modpacks.generating") : t("modpacks.generate_code")}
              </Button>
            </div>
          </form>
        )}
        {shareError && (
          <div className="card state-box error">{t("modpacks.generate_failed", { error: shareError })}</div>
        )}
        <form onSubmit={handleExportShareInstance} style={{ marginTop: 12 }}>
          <div className="form-row">
            <div className="form-field">
              <label htmlFor="export-provider">{t("modpacks.export_as_label")}</label>
              <select
                id="export-provider"
                value={exportProvider}
                onChange={(e) => setExportProvider(e.target.value as ExportProvider)}
              >
                <option value="modrinth">Modrinth (.mrpack)</option>
                <option value="curseforge">CurseForge (.zip)</option>
              </select>
            </div>
          </div>
          <div className="toolbar" style={{ marginTop: 0 }}>
            <Button variant="default" type="submit" disabled={exportBusy || !shareInstanceId}>
              <Download size={15} />{" "}
              {exportBusy ? t("modpacks.exporting") : t("modpacks.export_button")}
            </Button>
          </div>
        </form>
        {exportMessage && <div className="card state-box">{exportMessage}</div>}
        {exportError && (
          <div className="card state-box error">{t("modpacks.export_failed", { error: exportError })}</div>
        )}
        {shareOutcome && (
          <div style={{ marginTop: 12 }}>
            <p>
              {t(
                shareOutcome.file_count === 1
                  ? "modpacks.share_file_count_one"
                  : "modpacks.share_file_count_other",
                { count: shareOutcome.file_count },
              )}
            </p>
            {shareOutcome.overrides_count > 0 && (
              <p>
                {t(
                  shareOutcome.overrides_count === 1
                    ? "modpacks.share_override_count_one"
                    : "modpacks.share_override_count_other",
                  { count: shareOutcome.overrides_count },
                )}
              </p>
            )}
            {shareOutcome.warnings.map((warning) => (
              <div key={warning} className="card state-box">
                <AlertTriangle size={20} />
                <p>{warning}</p>
              </div>
            ))}
            <div className="form-field">
              <label htmlFor="share-code">{t("modpacks.code_label")}</label>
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
                {copied === "code" ? t("modpacks.copied") : t("modpacks.copy_code")}
              </Button>
              <Button onClick={() => void copyText(shareOutcome.link, "link")}>
                {copied === "link" ? <Check size={15} /> : <Link2 size={15} />}{" "}
                {copied === "link" ? t("modpacks.copied") : t("modpacks.copy_link")}
              </Button>
            </div>
            <p>
              {t("modpacks.link_label")} <code>{shareOutcome.link}</code>
            </p>
          </div>
        )}
      </section>

      <section className="card" style={{ marginTop: 20 }}>
        <h2>{t("modpacks.import_code_title")}</h2>
        <p>
          {t("modpacks.import_code_before")}
          <code>STRATUS2-…</code>
          {t("modpacks.import_code_middle")}
          <code>stratus://modpack?code=…</code>
          {t("modpacks.import_code_after")}
        </p>
        <form onSubmit={handleImportShareCode}>
          <div className="form-row">
            <div className="form-field">
              <label htmlFor="import-code">{t("modpacks.import_code_label")}</label>
              <textarea
                id="import-code"
                value={shareCode}
                onChange={(e) => setShareCode(e.target.value)}
                placeholder={t("modpacks.import_code_placeholder")}
                rows={3}
                style={{ width: "100%" }}
              />
            </div>
            <div className="form-field">
              <label htmlFor="import-code-name">{t("modpacks.instance_name_label")}</label>
              <input
                id="import-code-name"
                value={shareCodeName}
                onChange={(e) => setShareCodeName(e.target.value)}
                placeholder={t("modpacks.instance_name_placeholder")}
              />
            </div>
          </div>
          {shareCodeMessage && <div className="card state-box">{shareCodeMessage}</div>}
          {shareCodeError && (
            <div className="card state-box error">
              {t("modpacks.import_failed", { error: shareCodeError })}
            </div>
          )}
          <div className="toolbar" style={{ marginTop: 0 }}>
            <Button variant="primary" type="submit" disabled={shareCodeBusy || !shareCode.trim()}>
              <Download size={15} />{" "}
              {shareCodeBusy ? t("modpacks.importing") : t("modpacks.import_button")}
            </Button>
          </div>
        </form>
      </section>
    </div>
  );
}
