import { useState } from "react";
import { Download } from "lucide-react";
import type { ModpackSummaryDto } from "../../types";
import { useTranslation } from "../../i18n";

/**
 * "Modpacks em Destaque" card (mockup): the pack's real cover
 * art from the provider (`icon_url`) fills the whole card, with
 * the name and metadata overlaid on the bottom over a gradient
 * scrim. The Modrinth/CurseForge search APIs only expose the
 * icon — there is no separate wide cover — so the icon is shown
 * full-bleed (`object-fit: cover`). When there is no icon, or
 * it fails to load, an own gradient placeholder with the pack's
 * initial is used instead — never a copied cover.
 */
export function FeaturedCard({
  pack,
  onOpen,
}: {
  pack: ModpackSummaryDto;
  onOpen: () => void;
}) {
  const { t } = useTranslation();
  const [imgFailed, setImgFailed] = useState(false);
  const showArt = !!pack.icon_url && !imgFailed;
  return (
    <button
      type="button"
      className="card featured-card"
      onClick={onOpen}
      aria-label={t("common.featured_open_aria", { name: pack.name })}
    >
      {showArt ? (
        <img
          className="featured-art"
          src={pack.icon_url as string}
          alt=""
          onError={() => setImgFailed(true)}
        />
      ) : (
        <div className="featured-art-fallback" aria-hidden="true">
          {pack.name.slice(0, 1)}
        </div>
      )}
      <div className="featured-scrim" aria-hidden="true" />
      <div className="featured-overlay">
        <h3>{pack.name}</h3>
        <p>
          {t("common.modpack_label")}
          {pack.game_versions.length > 0 && ` • ${pack.game_versions[0]}`}
        </p>
        {pack.downloads != null && (
          <p>
            <Download size={12} />{" "}
            {t("common.downloads", {
              count: pack.downloads.toLocaleString("pt-BR"),
            })}
          </p>
        )}
      </div>
    </button>
  );
}
