import { useCallback, useEffect, useState } from "react";
import { api, invokeErrorMessage, onStratusEvent } from "../services/tauri";
import type { InstanceDto } from "../types";

export type InstancesStatus = "loading" | "ready" | "error" | "empty";

export function useInstances() {
  const [instances, setInstances] = useState<InstanceDto[]>([]);
  const [status, setStatus] = useState<InstancesStatus>("loading");
  const [error, setError] = useState<string | null>(null);

  // `silent` is for the `instance-changed` event (installs
  // fire it often): it updates the list without flashing the
  // loading skeletons in the Library. Explicit refreshes
  // (initial load, after create/delete/duplicate) use the
  // visible loading state.
  const refresh = useCallback(async (silent = false) => {
    if (!silent) setStatus("loading");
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
    void onStratusEvent("instance-changed", () => void refresh(true)).then(
      (fn) => {
        unlisten = fn;
      },
    );
    return () => unlisten?.();
  }, [refresh]);

  return { instances, status, error, refresh };
}
