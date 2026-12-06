import { useState } from "react";
import { User } from "lucide-react";
import type { AccountDto } from "../../types";

/**
 * Player-head avatar for a Microsoft account.
 *
 * Why this is not just `<img src={account.skin_url}>`: the
 * `skin_url` the Minecraft profile API returns is the FULL
 * 64x64 skin texture (`textures.minecraft.net`), not a headshot —
 * rendering it in a square squashes head, torso, legs and arms
 * into one blob, so no face ever shows. The head is the 8x8
 * region at (8,8) of the texture, with the hat/overlay layer at
 * (40,8); this component shows only the head, scaled up with
 * `pixelated` rendering so the face stays crisp.
 *
 * Fallback chain (no relogin needed for any of it):
 * 1. head cropped from the stored skin texture, when the
 *    account has one;
 * 2. head rendered from the UUID by Crafatar
 *    (`crafatar.com/avatars/<uuid>`), when the account has no
 *    stored skin (accounts saved before skin support, or a
 *    profile that returned no skins) or the texture fails to
 *    load — the UUID is already public profile data;
 * 3. generic icon, only when the head cannot be loaded at all
 *    (offline renderer, unknown UUID).
 *
 * The profile API returns the skin texture as plain
 * `http://textures.minecraft.net/...`, which the app CSP blocks
 * (`img-src ... https:`) — the image would fail and fall through
 * to Crafatar (which can serve a stale default face). The backend
 * now stores the URL as `https:`, and the texture is normalized
 * here too, so accounts saved before that fix show the real skin
 * without a relogin.
 */
export function AccountAvatar({
  account,
  size = 48,
}: {
  account: AccountDto;
  size?: number;
}) {
  const [skinFailed, setSkinFailed] = useState(false);
  const [hatFailed, setHatFailed] = useState(false);
  const [crafatarFailed, setCrafatarFailed] = useState(false);

  // The stored skin URL, with the Mojang texture host normalized
  // to https (see the note above).
  const skinUrl = account.skin_url
    ? normalizeSkinUrl(account.skin_url)
    : null;

  // 1. Head cropped from the stored skin texture. The offsets
  // are resolution-independent: the head always starts at 1/8
  // of the texture and is 1/8 wide, so a `size` px box needs the
  // texture scaled to `size * 8` px and shifted by `-size` px
  // (the hat layer sits 5 head-widths to the right).
  if (skinUrl && !skinFailed) {
    const scaled = size * 8;
    const imgStyle: React.CSSProperties = {
      width: scaled,
      height: scaled,
      display: "block",
      imageRendering: "pixelated",
    };
    return (
      <div
        style={{
          width: size,
          height: size,
          overflow: "hidden",
          borderRadius: 8,
          position: "relative",
          flexShrink: 0,
        }}
      >
        <img
          src={skinUrl}
          alt=""
          onError={() => setSkinFailed(true)}
          style={{ ...imgStyle, marginLeft: -size, marginTop: -size }}
        />
        {!hatFailed && (
          <div
            aria-hidden="true"
            style={{
              position: "absolute",
              inset: 0,
              overflow: "hidden",
              pointerEvents: "none",
            }}
          >
            <img
              src={skinUrl}
              alt=""
              onError={() => setHatFailed(true)}
              style={{
                ...imgStyle,
                marginLeft: -size * 5,
                marginTop: -size,
              }}
            />
          </div>
        )}
      </div>
    );
  }

  // 2. Head from the UUID (works without a stored skin).
  if (!crafatarFailed) {
    return (
      <img
        src={crafatarAvatarUrl(account.minecraft_uuid)}
        alt=""
        width={size}
        height={size}
        onError={() => setCrafatarFailed(true)}
        style={{
          borderRadius: 8,
          flexShrink: 0,
          imageRendering: "pixelated",
        }}
      />
    );
  }

  // 3. Last resort: generic icon.
  return (
    <span
      className="avatar"
      aria-hidden="true"
      style={{ width: size, height: size, borderRadius: 8 }}
    >
      <User size={Math.round(size / 2)} />
    </span>
  );
}

/** Public head render for a Minecraft UUID (Crafatar). */
function crafatarAvatarUrl(minecraftUuid: string): string {
  const bare = minecraftUuid.replace(/-/g, "");
  return `https://crafatar.com/avatars/${bare}?size=64&overlay`;
}

/**
 * Rewrite `http://textures.minecraft.net/...` to `https://...`.
 * Only the Mojang texture host is rewritten; any other URL is
 * returned unchanged. The backend stores the URL normalized
 * already; this covers `skin_url` values saved before that fix.
 */
function normalizeSkinUrl(url: string): string {
  const prefix = "http://textures.minecraft.net/";
  return url.startsWith(prefix)
    ? `https://textures.minecraft.net/${url.slice(prefix.length)}`
    : url;
}
