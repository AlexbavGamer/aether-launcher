import { useEffect, useState } from "react";
import { check, type Update } from "@tauri-apps/plugin-updater";
import { relaunch } from "@tauri-apps/plugin-process";

/**
 * Auto-updater (Tauri v2, canal stable via GitHub Releases).
 *
 * One shared check for the whole app: the silent check on startup
 * (App.tsx) and the manual check on the About page read the same
 * state, so the app never checks twice and the banner and the
 * About page never disagree.
 *
 * The update object returned by `check()` is kept at module level
 * (it holds a Rust-side resource); `dismissUpdate()` closes it
 * when the user dismisses the banner without installing.
 *
 * Silent check: errors and "no update" stay invisible (back to
 * `idle`) — the user is only interrupted when an update is found.
 * Manual check: "up-to-date" and errors are shown.
 */
export type UpdaterStatus =
  | "idle"
  | "checking"
  | "available"
  | "downloading"
  | "ready"
  | "up-to-date"
  | "error";

export interface UpdaterState {
  status: UpdaterStatus;
  /** Version announced by latest.json, when an update was found. */
  availableVersion: string | null;
  /** 0..100 while downloading; null when the size is unknown. */
  progress: number | null;
  /** Raw error message from the updater (backend string, not translated). */
  error: string | null;
}

const initialState: UpdaterState = {
  status: "idle",
  availableVersion: null,
  progress: null,
  error: null,
};

let shared: UpdaterState = initialState;
let pendingUpdate: Update | null = null;
let checkPromise: Promise<void> | null = null;
const listeners = new Set<() => void>();

function setShared(next: Partial<UpdaterState>): void {
  shared = { ...shared, ...next };
  listeners.forEach((listener) => listener());
}

function closePendingUpdate(): void {
  if (pendingUpdate) {
    const update = pendingUpdate;
    pendingUpdate = null;
    // Best-effort: releasing the Rust-side resource must never
    // break the UI state update that follows.
    void update.close().catch(() => undefined);
  }
}

/**
 * Check for updates. Concurrent calls share the in-flight check.
 * `silent` is the startup check: no update / error → back to idle.
 */
export async function checkForUpdates(options?: {
  silent?: boolean;
}): Promise<void> {
  const silent = options?.silent ?? false;
  if (checkPromise) return checkPromise;
  checkPromise = (async () => {
    setShared({ status: "checking", progress: null, error: null });
    try {
      closePendingUpdate();
      const update = await check();
      if (update) {
        pendingUpdate = update;
        setShared({ status: "available", availableVersion: update.version });
      } else if (silent) {
        setShared({ status: "idle", availableVersion: null });
      } else {
        setShared({ status: "up-to-date", availableVersion: null });
      }
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      if (silent) {
        setShared({ status: "idle", availableVersion: null, error: null });
      } else {
        setShared({ status: "error", availableVersion: null, error: message });
      }
    } finally {
      checkPromise = null;
    }
  })();
  return checkPromise;
}

/**
 * Download the pending update (with progress), install it and
 * restart the app. On Windows the installer quits the app itself
 * before installing; on Linux the relaunch runs the new AppImage.
 */
export async function downloadAndInstallUpdate(): Promise<void> {
  const update = pendingUpdate;
  if (!update) return;
  setShared({ status: "downloading", progress: null, error: null });
  let downloaded = 0;
  let contentLength: number | null = null;
  try {
    await update.downloadAndInstall((event) => {
      switch (event.event) {
        case "Started":
          contentLength = event.data.contentLength ?? null;
          break;
        case "Progress":
          downloaded += event.data.chunkLength;
          setShared({
            progress:
              contentLength !== null && contentLength > 0
                ? Math.min(
                    100,
                    Math.round((downloaded / contentLength) * 100),
                  )
                : null,
          });
          break;
        case "Finished":
          setShared({ progress: 100 });
          break;
      }
    });
    pendingUpdate = null;
    setShared({ status: "ready" });
    await relaunch();
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    setShared({ status: "error", error: message });
  }
}

/** Hide the update banner for this session (About can check again). */
export function dismissUpdate(): void {
  closePendingUpdate();
  setShared({
    status: "idle",
    availableVersion: null,
    progress: null,
    error: null,
  });
}

export function useUpdater(): UpdaterState & {
  checkForUpdates: (options?: { silent?: boolean }) => Promise<void>;
  downloadAndInstallUpdate: () => Promise<void>;
  dismissUpdate: () => void;
} {
  const [, setTick] = useState(0);
  useEffect(() => {
    const listener = () => setTick((tick) => tick + 1);
    listeners.add(listener);
    return () => {
      listeners.delete(listener);
    };
  }, []);
  return {
    ...shared,
    checkForUpdates,
    downloadAndInstallUpdate,
    dismissUpdate,
  };
}
