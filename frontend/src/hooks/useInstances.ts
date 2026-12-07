import { useCallback, useEffect, useState } from "react";
import { api, invokeErrorMessage, onStratusEvent } from "../services/tauri";
import type { InstanceDto } from "../types";

export type InstancesStatus = "loading" | "ready" | "error" | "empty";

export function useInstances() {
  const [instances, setInstances] = useState<InstanceDto[]>([]);
  const [status, setStatus] = useState<InstancesStatus>("loading");
  const [error, setError] = useState<string | null>(null);

  const refresh = useCallback(async () => {
    setStatus("loading");
    setError(null);
    try {
      const data = await api.getInstances();
      setInstances(data);
      setStatus(data.length === 0 ? "empty" : "ready");
    } catch (err) {
      setError(invokeErrorMessage(err));
      setStatus("error");
    }
  }, []);

  useEffect(() => {
    void refresh();
    // Re-read after any instance change; job events also refresh
    // the Downloads page, which listens separately.
    let unlisten: (() => void) | undefined;
    void onStratusEvent("instance-changed", () => void refresh()).then(
      (fn) => {
        unlisten = fn;
      },
    );
    return () => unlisten?.();
  }, [refresh]);

  return { instances, status, error, refresh };
}
