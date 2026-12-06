import { Anvil, Box, Gem, Layers } from "lucide-react";
import type { InstanceDto } from "../../types";

/**
 * Large instance icon (mockup style). When the instance has a
 * profile image (`profileImage/` from its modpack), the artwork
 * is shown instead of the loader glyph; without it the
 * per-loader gradient glyph is shown exactly as before. The
 * artwork is the pack's own image, served by the backend as a
 * `data:` URL — never a copied Minecraft texture or a
 * third-party cover.
 */
export function InstanceIcon({
  instance,
  size = 40,
}: {
  instance: InstanceDto;
  size?: number;
}) {
  if (instance.profile_image_url) {
    return (
      <div className="instance-icon instance-icon-image">
        <img src={instance.profile_image_url} alt="" />
      </div>
    );
  }
  const kind = (instance.loader_type ?? "vanilla").toLowerCase();
  const style: Record<string, { bg: string; Icon: typeof Box }> = {
    vanilla: { bg: "linear-gradient(145deg, #3f6212, #65a30d)", Icon: Box },
    fabric: { bg: "linear-gradient(145deg, #6d28d9, #a855f7)", Icon: Gem },
    quilt: { bg: "linear-gradient(145deg, #0f766e, #2dd4bf)", Icon: Layers },
    forge: { bg: "linear-gradient(145deg, #475569, #94a3b8)", Icon: Anvil },
    neoforge: { bg: "linear-gradient(145deg, #9a3412, #f97316)", Icon: Anvil },
  };
  const { bg, Icon } = style[kind] ?? style.vanilla;
  return (
    <div className="instance-icon" style={{ background: bg }}>
      <Icon size={size} />
    </div>
  );
}

/** Deterministic cover gradient for the details panel. */
export function instanceCoverGradient(instance: InstanceDto): string {
  const kind = (instance.loader_type ?? "vanilla").toLowerCase();
  switch (kind) {
    case "fabric":
      return "linear-gradient(160deg, #2e1065, #7c3aed 60%, #a855f7)";
    case "forge":
      return "linear-gradient(160deg, #1e293b, #475569 60%, #94a3b8)";
    case "neoforge":
      return "linear-gradient(160deg, #431407, #9a3412 60%, #f97316)";
    default:
      return "linear-gradient(160deg, #1e3a5f, #3b2a6b 55%, #7c3aed)";
  }
}
