import { useEffect, useState } from "react";
import { Download } from "lucide-react";
import { api, invokeErrorMessage } from "../../services/tauri";
import type { ModpackSummaryDto, ModpackVersionDto } from "../../types";
import { Button } from "../common/Button";
import { Modal } from "../common/Modal";
import { PackIcon } from "../common/PackIcon";
import { PROVIDER_LABELS } from "../common/providers";
import type { ModpackProvider } from "../common/providers";
import { useTranslation } from "../../i18n";
import type { TranslationVars } from "../../i18n";

type ListStatus = "loading" | "ready" | "error" | "empty";

const LOADER_LABELS: Record<string, string> = {
  fabric: "Fabric",
  quilt: "Quilt",
  forge: "Forge",
  neoforge: "NeoForge",
};

function formatDownloads(
  count: number | null | undefined,
  t: (key: string, vars?: TranslationVars) => string,
): string {
  if (count == null) return "";
  return t("common.downloads", { count: count.toLocaleString("pt-BR") });
}

function loaderLabel(loader: string): string {
  return LOADER_LABELS[loader] ?? loader;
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
 * the archive size — all from the provider's data.
 */
function versionLabel(version: ModpackVersionDto): string {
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
 * The modpack detail modal, shared by the Modpacks page and
 * the global search palette (Ctrl+K): full project details,
 * version selector and "Instalar em nova instância" — one
 * install flow, used in both places. There is no sample data:
 * versions come from the provider, and a failed load shows
 * its error state.
 *
 * `gameVersion` / `loader` narrow the version list, exactly
 * like the filters on the Modpacks page; the palette passes
 * neither, so it lists every version.
 */
export function ModpackDetailModal({
  pack,
  gameVersion,
  loader,
  onClose,
}: {
  pack: ModpackSummaryDto;
  gameVersion?: string | null;
  loader?: string | null;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const [selected, setSelected] = useState<ModpackSummaryDto>(pack);
  const [versions, setVersions] = useState<ModpackVersionDto[]>([]);
  const [versionsStatus, setVersionsStatus] = useState<ListStatus>("loading");
  const [versionsError, setVersionsError] = useState<string | null>(null);
  const [selectedVersionId, setSelectedVersionId] = useState<string | null>(null);
  const [installing, setInstalling] = useState(false);
  const [installMessage, setInstallMessage] = useState<string | null>(null);
  const [installError, setInstallError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    // Full project details (icon, summary, downloads) come
    // from `get_modpack_project`, not just the search hit.
    void api
      .getModpackProject(pack.provider, pack.project_id)
      .then((details) => {
        if (!cancelled) setSelected(details);
      })
      .catch(() => {
        // Search data is enough to list versions; keep it.
      });
    void (async () => {
      try {
        const data = await api.getModpackVersions(
          pack.provider,
          pack.project_id,
          gameVersion?.trim() || null,
          loader || null,
        );
        if (cancelled) return;
        setVersions(data);
        setVersionsStatus(data.length === 0 ? "empty" : "ready");
        // Newest first (the provider returns them that way):
        // the latest version is pre-selected.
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
    // Re-run only when a different pack is opened.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [pack.provider, pack.project_id]);

  async function handleInstall() {
    if (!selectedVersionId) return;
    const version = versions.find((v) => v.version_id === selectedVersionId);
    if (!version) return;
    setInstalling(true);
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
        t("modpacks.detail_install_started", {
          name: selected.name,
          job: job.id.slice(0, 8),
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
        {PROVIDER_LABELS[selected.provider as ModpackProvider] ?? selected.provider}
        {selected.downloads != null && <> · {formatDownloads(selected.downloads, t)}</>}
      </p>
      <p>{selected.summary ?? t("common.no_description")}</p>
      {installMessage && <div className="card state-box">{installMessage}</div>}
      {installError && (
        <div className="card state-box error">{t("modpacks.import_failed", { error: installError })}</div>
      )}
      {versionsStatus === "loading" && <div className="card state-box">{t("modpacks.detail_loading_versions")}</div>}
      {versionsStatus === "error" && (
        <div className="card state-box error">
          {t("modpacks.detail_load_versions_failed", { error: versionsError })}
        </div>
      )}
      {versionsStatus === "empty" && (
        <div className="card state-box">
          {t("modpacks.detail_no_versions")}
        </div>
      )}
      {versionsStatus === "ready" && (
        <>
          <div className="form-field">
            <label htmlFor="modpack-version-select">{t("modpacks.detail_version_label")}</label>
            <select
              id="modpack-version-select"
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
          <div className="modal-actions">
            <Button onClick={onClose}>{t("common.close")}</Button>
            <Button
              variant="primary"
              disabled={installing || !selectedVersionId}
              onClick={() => void handleInstall()}
            >
              <Download size={15} />{" "}
              {installing ? t("modpacks.detail_installing") : t("modpacks.detail_install_button")}
            </Button>
          </div>
        </>
      )}
    </Modal>
  );
}
