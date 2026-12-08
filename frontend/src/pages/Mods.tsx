import { useCallback, useEffect, useState } from "react";
import { AlertTriangle, ChevronLeft, ChevronRight, Download, Search } from "lucide-react";
import { useInstances } from "../hooks/useInstances";
import { ContentManager } from "../components/instances/ContentManager";
import { Button } from "../components/common/Button";
import { Modal } from "../components/common/Modal";
import { ModpackResultCard } from "../components/common/ModpackResultCard";
import { PackIcon } from "../components/common/PackIcon";
import { api, invokeErrorMessage } from "../services/tauri";
import { useTranslation } from "../i18n";
import type { TranslationVars } from "../i18n";
import { BlockedDownloadFallback } from "../components/common/BlockedDownloadFallback";
import { curseforgeDownloadUrl } from "../components/common/providerLinks";
import type {
  ModSearchResultDto,
  ModVersionDto,
  ProviderStatusDto,
} from "../types";

type Provider = "modrinth" | "curseforge";
type ListStatus = "loading" | "ready" | "error" | "empty";

/// Results per search page (the backend returns at most
/// this many; "Próxima" is disabled on a short page).
const PAGE_SIZE = 20;

const LOADER_LABELS: Record<string, string> = {
  fabric: "Fabric",
  quilt: "Quilt",
  forge: "Forge",
  neoforge: "NeoForge",
};

function loaderLabel(loader: string): string {
  return LOADER_LABELS[loader] ?? loader;
}

function formatDownloads(
  count: number | null | undefined,
  t: (key: string, vars?: TranslationVars) => string,
): string {
  if (count == null) return "";
  return t("mods.downloads_count", {
    count: count.toLocaleString("pt-BR"),
  });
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
  const { t } = useTranslation();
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
  const [page, setPage] = useState(1);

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

  const search = useCallback(async (kind: Provider, q: string, gv: string, ld: string, p = 1) => {
    setListStatus("loading");
    setListError(null);
    setSelectedMod(null);
    try {
      const data = await api.searchMods(kind, {
        query: q,
        game_version: gv.trim() || null,
        loader: ld || null,
        limit: PAGE_SIZE,
        offset: (p - 1) * PAGE_SIZE,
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
    setPage(1);
    void search(
      provider,
      "",
      selected.game_version,
      selected.loader_type ?? "",
      1,
    );
    // Only the identity of the instance / provider matters
    // here — typing in the filters must not re-search.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [provider, selectedIdValue, search]);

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
        t("mods.install_success", {
          mod: installed.name,
          instance: selected.name,
        }),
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

  // Download bloqueado: a versão escolhida não tem URL de
  // download direto (o autor bloqueou a distribuição no
  // CurseForge). O modal mostra o fallback para baixar pelo
  // navegador em vez de falhar na instalação.
  const selectedModVersion =
    modVersions.find((v) => v.version_id === selectedModVersionId) ?? null;
  const blockedDownloadUrl =
    selectedMod != null &&
    selectedModVersion != null &&
    selectedMod.provider === "curseforge" &&
    (selectedModVersion.files[0]?.url ?? null) == null
      ? curseforgeDownloadUrl(selectedMod.slug, selectedModVersion.version_id)
      : null;

  return (
    <div>
      <p>{t("mods.title")}</p>
      {status === "loading" && <p>{t("mods.loading_instances")}</p>}
      {status === "error" && (
        <p style={{ color: "var(--error)" }}>
          {t("mods.list_instances_error", { error })}
        </p>
      )}
      {status === "empty" && (
        <div className="card state-box" style={{ marginTop: 20 }}>
          <h2>{t("mods.empty_title")}</h2>
          <p>{t("mods.empty_text")}</p>
        </div>
      )}
      {selected && (
        <div className="card" style={{ marginTop: 20 }}>
          <div className="form-field">
            <label htmlFor="mods-instance">{t("mods.instance_label")}</label>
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
          <h2>{t("mods.search_title")}</h2>
          <p>
            {t("mods.search_intro_prefix")}
            <strong>
              {selected.name} — {selected.loader_label} {selected.game_version}
            </strong>
            {t("mods.search_intro_suffix")}
          </p>

          {instanceHasNoLoader && (
            <div className="card state-box">
              <AlertTriangle size={20} />
              <p>
                <strong>{t("mods.no_loader_strong")}</strong>{" "}
                {t("mods.no_loader_text")}
              </p>
            </div>
          )}

          <div className="toolbar" role="tablist" aria-label={t("mods.provider_label")}>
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
                ? t("mods.badge_public")
                : configured("curseforge")
                  ? t("mods.badge_key_configured")
                  : t("mods.badge_key_missing")}
            </span>
          </div>

          {curseforgeBlocked && (
            <div className="card state-box">
              <AlertTriangle size={20} />
              <p>
                <strong>{t("mods.curseforge_blocked_strong")}</strong>{" "}
                {notConfiguredReason("curseforge") ??
                  t("mods.curseforge_blocked_default_reason")}{" "}
                {t("mods.curseforge_blocked_text_prefix")}
                <code>CURSEFORGE_API_KEY</code>
                {t("mods.curseforge_blocked_text_middle")}
                <strong>{t("mods.curseforge_blocked_settings")}</strong>
                {t("mods.curseforge_blocked_text_suffix")}
              </p>
            </div>
          )}

          {!curseforgeBlocked && (
            <form onSubmit={handleSearch}>
              <div className="form-row">
                <div className="form-field">
                  <label htmlFor="mod-query">{t("mods.search_label")}</label>
                  <input
                    id="mod-query"
                    value={query}
                    onChange={(e) => setQuery(e.target.value)}
                    placeholder={t("mods.search_placeholder")}
                  />
                </div>
                <div className="form-field">
                  <label htmlFor="mod-version">{t("mods.game_version_label")}</label>
                  <input
                    id="mod-version"
                    value={gameVersion}
                    onChange={(e) => setGameVersion(e.target.value)}
                    placeholder={t("mods.game_version_placeholder")}
                  />
                </div>
                <div className="form-field">
                  <label htmlFor="mod-loader">{t("mods.loader_label")}</label>
                  <select
                    id="mod-loader"
                    value={loader}
                    onChange={(e) => setLoader(e.target.value)}
                  >
                    <option value="">{t("mods.loader_any")}</option>
                    <option value="fabric">Fabric</option>
                    <option value="quilt">Quilt</option>
                    <option value="forge">Forge</option>
                    <option value="neoforge">NeoForge</option>
                  </select>
                </div>
              </div>
              <div className="toolbar" style={{ marginTop: 0 }}>
                <Button variant="primary" type="submit">
                  <Search size={15} /> {t("mods.search_button")}
                </Button>
              </div>
            </form>
          )}

          {!curseforgeBlocked && listStatus === "loading" && (
            <div className="card state-box">{t("mods.searching")}</div>
          )}
          {!curseforgeBlocked && listStatus === "error" && (
            <div className="card state-box error">
              {t("mods.search_error", { error: listError })}{" "}
              <Button
                size="small"
                onClick={() => void search(provider, query, gameVersion, loader, page)}
              >
                {t("mods.retry")}
              </Button>
            </div>
          )}
          {!curseforgeBlocked && listStatus === "empty" && (
            <div className="card state-box">
              {t("mods.search_empty")}
            </div>
          )}
          {!curseforgeBlocked && listStatus === "ready" && (
            <div className="modpack-results-grid">
              {results.map((mod) => (
                <ModpackResultCard
                  key={`${mod.provider}:${mod.project_id}`}
                  pack={mod}
                  onOpen={() => void handleSelectMod(mod)}
                  labelContext={t("mods.label_context")}
                />
              ))}
            </div>
          )}
          {!curseforgeBlocked && (listStatus === "ready" || (listStatus === "empty" && page > 1)) && (
            <div className="toolbar" style={{ justifyContent: "center", marginTop: 16 }}>
              <Button size="small" disabled={page <= 1} onClick={() => void handlePage(page - 1)}>
                <ChevronLeft size={15} /> {t("mods.previous_page")}
              </Button>
              <span>{t("mods.page", { page })}</span>
              <Button
                size="small"
                disabled={results.length < PAGE_SIZE}
                onClick={() => void handlePage(page + 1)}
              >
                {t("mods.next_page")} <ChevronRight size={15} />
              </Button>
            </div>
          )}
        </section>
      )}

      {selectedMod && selected && (
        <Modal title={selectedMod.name} onClose={handleCloseMod} wide>
          <p>
            <PackIcon iconUrl={selectedMod.icon_url} name={selectedMod.name} size={24} />{" "}
            {selectedMod.provider === "modrinth" ? "Modrinth" : "CurseForge"}
            {selectedMod.downloads != null && <> · {formatDownloads(selectedMod.downloads, t)}</>}
          </p>
          <p>{selectedMod.summary ?? t("mods.no_summary")}</p>
          <p>
            {t("mods.install_in")}{" "}
            <strong>
              {selected.name} — {selected.loader_label} {selected.game_version}
            </strong>
          </p>
          {installMessage && <div className="card state-box">{installMessage}</div>}
          {installError && (
            <div className="card state-box error">
              {t("mods.install_error", { error: installError })}
            </div>
          )}
          {versionsStatus === "loading" && <div className="card state-box">{t("mods.loading_versions")}</div>}
          {versionsStatus === "error" && (
            <div className="card state-box error">
              {t("mods.versions_error", { error: versionsError })}
            </div>
          )}
          {versionsStatus === "empty" && (
            <div className="card state-box">
              {t("mods.versions_empty")}
            </div>
          )}
          {versionsStatus === "ready" && (
            <>
              <div className="form-field">
                <label htmlFor="mod-version-select">{t("mods.version_label")}</label>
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
              {blockedDownloadUrl && (
                <BlockedDownloadFallback url={blockedDownloadUrl} />
              )}
              <div className="modal-actions">
                <Button onClick={handleCloseMod}>{t("mods.close")}</Button>
                <Button
                  variant="primary"
                  disabled={
                    installing || !selectedModVersionId || instanceHasNoLoader ||
                    blockedDownloadUrl != null
                  }
                  onClick={() => void handleInstallMod()}
                  title={
                    blockedDownloadUrl != null
                      ? t("mods.install_blocked_title")
                      : instanceHasNoLoader
                        ? t("mods.install_no_loader_title")
                        : undefined
                  }
                >
                  <Download size={15} />{" "}
                  {installing ? t("mods.installing") : t("mods.install_button")}
                </Button>
              </div>
            </>
          )}
        </Modal>
      )}
    </div>
  );
}
