import { useCallback, useEffect, useState } from "react";
import { api, invokeErrorMessage } from "../services/tauri";
import type { GameVersionDto } from "../types";

export type VersionsStatus = "loading" | "ready" | "error";

/**
 * Game versions from the real Mojang manifest (releases +
 * snapshots). No hardcoded list: if the network is down and no
 * cached manifest exists, the hook reports `error` and the UI shows
 * an honest error state with a retry button.
 */
export function useGameVersions() {
  const [versions, setVersions] = useState<GameVersionDto[]>([]);
  const [status, setStatus] = useState<VersionsStatus>("loading");
  const [error, setError] = useState<string | null>(null);

  const refresh = useCallback(async () => {
    setStatus("loading");
    try {
      const list = await api.getGameVersions();
      setVersions(list);
      setError(null);
      setStatus("ready");
    } catch (err) {
      setError(invokeErrorMessage(err));
      setStatus("error");
    }
  }, []);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  const releases = versions.filter((v) => v.version_type === "release");
  const snapshots = versions.filter((v) => v.version_type === "snapshot");
  const latestRelease = releases[0]?.id ?? null;

  return { versions, releases, snapshots, latestRelease, status, error, refresh };
}
