import { useState } from "react";
import type { ModpackSummaryDto } from "../../types";
import { useTranslation } from "../../i18n";
import type { TranslationVars } from "../../i18n";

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

/**
 * Search-result card for provider browsing (modpacks and mods):
 * the project's real art (`icon_url`) as a cover banner on top
 * (own gradient + initial when there is no icon or it fails to
 * load — never a copied cover), then a compact body with the
 * name, the description verbatim clamped to 3 lines, and the
 * metadata (downloads, Minecraft versions, loaders). Uniform
 * height comes from the grid (`grid-auto-rows: 1fr`) plus the
 * flex-column body; the description keeps its original
 * language — nothing here translates or invents data.
 */
export function ModpackResultCard({
  pack,
  onOpen,
  labelContext,
}: {
  pack: ModpackSummaryDto;
  onOpen: () => void;
  labelContext?: string;
}) {
  const { t } = useTranslation();
  const [imgFailed, setImgFailed] = useState(false);
  const showArt = !!pack.icon_url && !imgFailed;
  return (
    <button
      type="button"
      className="card modpack-result-card"
      onClick={onOpen}
      aria-label={t("common.open_aria", {
        name: pack.name,
        context: labelContext ?? t("common.open_in_modpacks_page"),
      })}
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
          {pack.summary ?? t("common.no_description")}
        </p>
        <span className="modpack-result-meta">
          {formatDownloads(pack.downloads, t)}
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
