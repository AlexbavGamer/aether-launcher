import { useCallback, useEffect, useRef, useState } from "react";
import { api, onStratusEvent } from "../services/tauri";
import type {
  GameExitedEvent,
  GameLogDto,
  GameLogEvent,
  LaunchStatusDto,
} from "../types";

/**
 * Live launch state for one instance: buffered log lines (plus
 * lines arriving through `game-log`), whether the game is running,
 * its last exit code, and the Java major the installed version
 * requires. The buffer is re-read whenever the instance changes,
 * so reopening the panel shows the current session's logs.
 */
export function useLaunch(instanceId: string | null) {
  const [lines, setLines] = useState<GameLogDto[]>([]);
  const [running, setRunning] = useState(false);
  const [exitCode, setExitCode] = useState<number | null>(null);
  const [requiredJavaMajor, setRequiredJavaMajor] = useState<number | null>(
    null,
  );
  const [status, setStatus] = useState<LaunchStatusDto | null>(null);
  const instanceIdRef = useRef(instanceId);
  instanceIdRef.current = instanceId;

  const refreshStatus = useCallback(async () => {
    const id = instanceIdRef.current;
    if (!id) return;
    try {
      const s = await api.getLaunchStatus(id);
      setStatus(s);
      setRunning(s.running);
      setExitCode(s.exit_code ?? null);
      setRequiredJavaMajor(s.required_java_major ?? null);
    } catch {
      // Outside Tauri (plain browser) the backend is unreachable;
      // the panel shows its error state instead.
    }
  }, []);

  useEffect(() => {
    if (!instanceId) {
      setLines([]);
      setRunning(false);
      setExitCode(null);
      setRequiredJavaMajor(null);
      setStatus(null);
      return;
    }
    let cancelled = false;
    void api
      .getGameLogs(instanceId)
      .then((data) => {
        if (!cancelled) setLines(data);
      })
      .catch(() => {
        if (!cancelled) setLines([]);
      });
    void refreshStatus();
    const unlistens: Array<() => void> = [];
    void onStratusEvent("game-log", (payload) => {
      const event = payload as GameLogEvent;
      if (event.instance_id !== instanceIdRef.current) return;
      setLines((prev) => [
        ...prev.slice(-999),
        {
          api_version: 1,
          stream: event.stream,
          line: event.line,
          timestamp: event.timestamp,
        },
      ]);
    }).then((fn) => unlistens.push(fn));
    void onStratusEvent("game-exited", (payload) => {
      const event = payload as GameExitedEvent;
      if (event.instance_id !== instanceIdRef.current) return;
      setRunning(false);
      setExitCode(event.exit_code ?? null);
      void refreshStatus();
    }).then((fn) => unlistens.push(fn));
    // A launch job completing/failing also settles the state.
    for (const name of ["job-completed", "job-failed", "job-cancelled"]) {
      void onStratusEvent(name, () => void refreshStatus()).then((fn) =>
        unlistens.push(fn),
      );
    }
    return () => {
      cancelled = true;
      unlistens.forEach((fn) => fn());
    };
  }, [instanceId, refreshStatus]);

  return {
    lines,
    running,
    exitCode,
    requiredJavaMajor,
    status,
    refreshStatus,
  };
}
