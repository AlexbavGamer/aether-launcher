import { useState } from "react";
import { Download } from "lucide-react";
import type { ModpackSummaryDto } from "../../types";

/**
 * "Modpacks em Destaque" card (mockup): the pack's real cover
 * art from the provider (`icon_url`) fills a 16/9 cover on top,
 * with the name and metadata below on the card surface — all
 * real API data, never hardcoded. The Modrinth/CurseForge search
 * APIs only expose the icon — there is no separate wide cover —
 * so the icon is shown full-bleed in the cover (`object-fit:
 * cover`). When there is no icon, or it fails to load, an own
 * gradient placeholder with the pack's initial is used instead
 * — never a copied cover.
 */
export function FeaturedCard({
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
      className="card featured-card"
      onClick={onOpen}
      aria-label={`Abrir ${pack.name} na página de modpacks`}
    >
      <span className="featured-cover" aria-hidden="true">
        {showArt ? (
          <img
            className="featured-art"
            src={pack.icon_url as string}
            alt=""
            onError={() => setImgFailed(true)}
          />
        ) : (
          <span className="featured-art-fallback">
            {pack.name.slice(0, 1)}
          </span>
        )}
      </span>
      <span className="featured-body">
        <h3>{pack.name}</h3>
        <p>
          Modpack
          {pack.game_versions.length > 0 && ` • ${pack.game_versions[0]}`}
        </p>
        {pack.downloads != null && (
          <p>
            <Download size={12} /> {pack.downloads.toLocaleString("pt-BR")}{" "}
            downloads
          </p>
        )}
      </span>
    </button>
  );
}
