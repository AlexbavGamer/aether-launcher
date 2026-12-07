import { useEffect, useState } from "react";
import { AlertTriangle, Download } from "lucide-react";
import { api, invokeErrorMessage } from "../../services/tauri";
import type {
  InstanceDto,
  ModSearchResultDto,
  ModVersionDto,
} from "../../types";
import { Button } from "../common/Button";
import { Modal } from "../common/Modal";
import { PackIcon } from "../common/PackIcon";
import { BlockedDownloadFallback } from "../common/BlockedDownloadFallback";
import { curseforgeDownloadUrl } from "../common/providerLinks";
import { useTranslation } from "../../i18n";
import type { TranslationVars } from "../../i18n";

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
 * The mod detail modal for the global search palette
 * (Ctrl+K): full project details, an instance picker, a
 * version selector and "Instalar na instância" — the same
 * install flow as the Mods page modal, no second copy of it.
 *
 * The version list follows the chosen instance (a mod must
 * match its Minecraft version and loader). A version whose
 * file has no direct download URL (a CurseForge author
 * blocked distribution) shows the browser-download fallback
 * instead of a failing install button.
 */
export function ModDetailModal({
  mod,
  instances,
  onClose,
}: {
  mod: ModSearchResultDto;
  instances: InstanceDto[];
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const [selected, setSelected] = useState<ModSearchResultDto>(mod);
  // Prefer an instance that can actually run mods; fall back
  // to the first one (the no-loader warning covers it).
  const [selectedInstanceId, setSelectedInstanceId] = useState<string | null>(
    () =>
      instances.find((i) => i.loader_type != null)?.id ??
      instances[0]?.id ??
      null,
  );
  const selectedInstance =
    instances.find((i) => i.id === selectedInstanceId) ?? null;
  const [versions, setVersions] = useState<ModVersionDto[]>([]);
  const [versionsStatus, setVersionsStatus] = useState<ListStatus>("loading");
  const [versionsError, setVersionsError] = useState<string | null>(null);
  const [selectedVersionId, setSelectedVersionId] = useState<string | null>(
    null,
  );
  const [installing, setInstalling] = useState(false);
  const [installMessage, setInstallMessage] = useState<string | null>(null);
  const [installError, setInstallError] = useState<string | null>(null);

  const instanceHasNoLoader =
    selectedInstance != null && selectedInstance.loader_type == null;

  useEffect(() => {
    let cancelled = false;
    // Full project details (icon, summary, downloads) come
    // from `getModpackProject`, not just the search hit.
    void api
      .getModpackProject(mod.provider, mod.project_id)
      .then((details) => {
        if (!cancelled) setSelected(details);
      })
      .catch(() => {
        // Search data is enough to list versions; keep it.
      });
    return () => {
      cancelled = true;
    };
    // Re-run only when a different mod is opened.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [mod.provider, mod.project_id]);

  useEffect(() => {
    const instance =
      instances.find((i) => i.id === selectedInstanceId) ?? null;
    if (!instance) {
      setVersions([]);
      setVersionsStatus("empty");
      return;
    }
    let cancelled = false;
    setVersions([]);
    setVersionsStatus("loading");
    setVersionsError(null);
    setSelectedVersionId(null);
    void (async () => {
      try {
        const data = await api.getModVersions(
          mod.provider,
          mod.project_id,
          instance.game_version,
          instance.loader_type ?? "",
        );
        if (cancelled) return;
        setVersions(data);
        setVersionsStatus(data.length === 0 ? "empty" : "ready");
        // Newest first: the latest version is pre-selected.
        setSelectedVersionId(data.length > 0 ? data[0].version_id : null);
      } catch (err) {
        if (cancelled) return;
        setVersionsError(invokeErrorMessage(err));
        setVersionsStatus("error");
      }
    })();
    return () => {
      cancelled = true;
    };
    // The instance id is the only thing that matters here —
    // the instances list itself refreshes independently.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [mod.provider, mod.project_id, selectedInstanceId]);

  const selectedVersion =
    versions.find((v) => v.version_id === selectedVersionId) ?? null;
  const blockedDownloadUrl =
    selectedVersion != null &&
    selected.provider === "curseforge" &&
    (selectedVersion.files[0]?.url ?? null) == null
      ? curseforgeDownloadUrl(selected.slug, selectedVersion.version_id)
      : null;

  async function handleInstall() {
    if (!selectedInstance || !selectedVersionId) return;
    const version = versions.find((v) => v.version_id === selectedVersionId);
    if (!version) return;
    setInstalling(true);
    setInstallMessage(null);
    setInstallError(null);
    try {
      const installed = await api.installMod(
        selectedInstance.id,
        selected.provider,
        selected.project_id,
        version.version_id,
      );
      setInstallMessage(
        t("mods.install_success", {
          mod: installed.name,
          instance: selectedInstance.name,
        }),
      );
    } catch (err) {
      setInstallError(invokeErrorMessage(err));
    } finally {
      setInstalling(false);
    }
  }

  return (
    <Modal title={selected.name} onClose={onClose} wide>
      <p>
        <PackIcon iconUrl={selected.icon_url} name={selected.name} size={24} />{" "}
        {selected.provider === "modrinth" ? "Modrinth" : "CurseForge"}
        {selected.downloads != null && <> · {formatDownloads(selected.downloads, t)}</>}
      </p>
      <p>{selected.summary ?? t("mods.no_summary")}</p>

      {instances.length === 0 && (
        <div className="card state-box">
          <h2>{t("mods.empty_title")}</h2>
          <p>{t("mods.empty_text")}</p>
        </div>
      )}

      {selectedInstance && (
        <>
          <div className="form-field">
            <label htmlFor="palette-mod-instance">{t("mods.instance_label")}</label>
            <select
              id="palette-mod-instance"
              value={selectedInstance.id}
              onChange={(e) => setSelectedInstanceId(e.target.value || null)}
            >
              {instances.map((i) => (
                <option key={i.id} value={i.id}>
                  {i.name} — {i.loader_label} {i.game_version}
                </option>
              ))}
            </select>
          </div>
          <p>
            {t("mods.install_in")}{" "}
            <strong>
              {selectedInstance.name} — {selectedInstance.loader_label}{" "}
              {selectedInstance.game_version}
            </strong>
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

          {installMessage && <div className="card state-box">{installMessage}</div>}
          {installError && (
            <div className="card state-box error">
              {t("mods.install_error", { error: installError })}
            </div>
          )}
          {versionsStatus === "loading" && (
            <div className="card state-box">{t("mods.loading_versions")}</div>
          )}
          {versionsStatus === "error" && (
            <div className="card state-box error">
              {t("mods.versions_error", { error: versionsError })}
            </div>
          )}
          {versionsStatus === "empty" && (
            <div className="card state-box">{t("mods.versions_empty")}</div>
          )}
          {versionsStatus === "ready" && (
            <>
              <div className="form-field">
                <label htmlFor="palette-mod-version-select">
                  {t("mods.version_label")}
                </label>
                <select
                  id="palette-mod-version-select"
                  value={selectedVersionId ?? ""}
                  onChange={(e) => setSelectedVersionId(e.target.value)}
                >
                  {versions.map((version) => (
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
                <Button onClick={onClose}>{t("mods.close")}</Button>
                <Button
                  variant="primary"
                  disabled={
                    installing ||
                    !selectedVersionId ||
                    instanceHasNoLoader ||
                    blockedDownloadUrl != null
                  }
                  onClick={() => void handleInstall()}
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
        </>
      )}
    </Modal>
  );
}
