import { useState } from "react";

/**
 * A modpack's real icon from the provider (`icon_url`), with a
 * fallback to the pack's initial letter when there is no icon
 * or it fails to load (U-1). The icon is the provider's own
 * image — nothing is copied.
 */
export function PackIcon({
  iconUrl,
  name,
  size,
}: {
  iconUrl?: string | null;
  name: string;
  size: number;
}) {
  const [failed, setFailed] = useState(false);
  if (!iconUrl || failed) {
    return <span aria-hidden="true">{name.slice(0, 1)}</span>;
  }
  return (
    <img
      src={iconUrl}
      alt=""
      width={size}
      height={size}
      style={{ borderRadius: 4, objectFit: "cover", display: "block" }}
      onError={() => setFailed(true)}
    />
  );
}
