import { useEffect, useState } from "react";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { api, invokeErrorMessage } from "../services/tauri";
import type {
  AppConfigDto,
  DataRootChangeDto,
  DataRootInfoDto,
  DataRootInspectionDto,
  JavaRuntimeDto,
} from "../types";
import { Button } from "../components/common/Button";
import { Modal } from "../components/common/Modal";
import { applyLanguage, SUPPORTED_LANGUAGES, useTranslation } from "../i18n";

/** Human-readable byte size (same shape as the one in
 * ContentManager/ModList, kept local to this page). */
function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  const units = ["KB", "MB", "GB", "TB"];
  let value = bytes / 1024;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value.toFixed(value >= 100 ? 0 : 1)} ${units[unit]}`;
}

/** Mojang runtime components offered for download (D-8):
 * the component for the Java major the user picks. */
const RUNTIME_COMPONENTS: { major: number; component: string }[] = [
  { major: 8, component: "jre-legacy" },
  { major: 16, component: "java-runtime-alpha" },
  { major: 17, component: "java-runtime-gamma" },
  { major: 21, component: "java-runtime-delta" },
  { major: 25, component: "java-runtime-epsilon" },
];

export function Settings() {
  const { t } = useTranslation();
  const [config, setConfig] = useState<AppConfigDto | null>(null);
  const [configError, setConfigError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [saveMessage, setSaveMessage] = useState<string | null>(null);
  const [saveError, setSaveError] = useState<string | null>(null);

  // Form state, filled from the loaded config.
  const [language, setLanguage] = useState("pt-BR");
  const [theme, setTheme] = useState("dark");
  const [memoryMin, setMemoryMin] = useState(512);
  const [memoryMax, setMemoryMax] = useState(4096);
  const [defaultJava, setDefaultJava] = useState("");
  const [concurrentDownloads, setConcurrentDownloads] = useState(4);
  const [speedLimit, setSpeedLimit] = useState("");
  const [clientId, setClientId] = useState("");
  const [curseforgeKey, setCurseforgeKey] = useState("");

  const [runtimes, setRuntimes] = useState<JavaRuntimeDto[]>([]);
  const [runtimesError, setRuntimesError] = useState<string | null>(null);
  const [installingRuntime, setInstallingRuntime] = useState<string | null>(null);
  const [removingRuntime, setRemovingRuntime] = useState<string | null>(null);
  const [runtimeMessage, setRuntimeMessage] = useState<string | null>(null);
  const [runtimeError, setRuntimeError] = useState<string | null>(null);

  const [diagBusy, setDiagBusy] = useState(false);
  const [diagPath, setDiagPath] = useState<string | null>(null);
  const [diagError, setDiagError] = useState<string | null>(null);

  // Data root (Directories card): the session root, the
  // configured root, and the change flow (pick -> inspect ->
  // confirm -> change -> restart).
  const [dataRootInfo, setDataRootInfo] = useState<DataRootInfoDto | null>(null);
  const [dataRootInfoError, setDataRootInfoError] = useState<string | null>(null);
  const [dataRootBusy, setDataRootBusy] = useState(false);
  const [dataRootError, setDataRootError] = useState<string | null>(null);
  const [dataRootConfirm, setDataRootConfirm] = useState<{
    path: string;
    inspection: DataRootInspectionDto;
  } | null>(null);
  const [dataRootMode, setDataRootMode] = useState<"move" | "fresh" | "adopt">("move");
  const [dataRootDone, setDataRootDone] = useState<DataRootChangeDto | null>(null);
  const [restarting, setRestarting] = useState(false);

  useEffect(() => {
    let cancelled = false;
    api
      .getConfig()
      .then((cfg) => {
        if (cancelled) return;
        setConfig(cfg);
        setLanguage(cfg.language);
        applyLanguage(cfg.language);
        setTheme(cfg.theme);
        setMemoryMin(cfg.memory_min_mb);
        setMemoryMax(cfg.memory_max_mb);
        setDefaultJava(cfg.default_java_executable ?? "");
        setConcurrentDownloads(cfg.concurrent_downloads);
        setSpeedLimit(cfg.speed_limit_kbps != null ? String(cfg.speed_limit_kbps) : "");
        setClientId(cfg.microsoft_client_id ?? "");
        setCurseforgeKey(cfg.curseforge_api_key ?? "");
      })
      .catch((err) => {
        if (!cancelled) setConfigError(invokeErrorMessage(err));
      });
    api
      .listJavaRuntimes()
      .then((data) => {
        if (!cancelled) setRuntimes(data);
      })
      .catch((err) => {
        if (!cancelled) setRuntimesError(invokeErrorMessage(err));
      });
    api
      .getDataRootInfo()
      .then((info) => {
        if (!cancelled) setDataRootInfo(info);
      })
      .catch((err) => {
        if (!cancelled) setDataRootInfoError(invokeErrorMessage(err));
      });
    return () => {
      cancelled = true;
    };
  }, []);

  async function handleSave(e: React.FormEvent) {
    e.preventDefault();
    setSaving(true);
    setSaveError(null);
    setSaveMessage(null);
    if (memoryMin < 256 || memoryMax < 256) {
      setSaveError(t("settings.error_memory_min"));
      setSaving(false);
      return;
    }
    if (memoryMin > memoryMax) {
      setSaveError(t("settings.error_memory_order"));
      setSaving(false);
      return;
    }
    if (concurrentDownloads < 1 || concurrentDownloads > 16) {
      setSaveError(t("settings.error_concurrent"));
      setSaving(false);
      return;
    }
    try {
      const updated = await api.updateConfig({
        language,
        theme,
        memory_min_mb: memoryMin,
        memory_max_mb: memoryMax,
        default_java_executable: defaultJava,
        concurrent_downloads: concurrentDownloads,
        speed_limit_kbps: speedLimit.trim() === "" ? null : Number(speedLimit),
        microsoft_client_id: clientId,
        curseforge_api_key: curseforgeKey,
      });
      setConfig(updated);
      // The theme applies immediately: App.tsx listens for this
      // event and re-reads localStorage. "system" resolves to the
      // OS preference here, because the app only stores
      // light/dark. Everything else that takes effect on save
      // (memory defaults, default Java, download limits) is
      // applied by the backend's `update_config`; the Microsoft
      // client ID and the CurseForge key still need a restart.
      try {
        const resolvedTheme =
          theme === "system"
            ? window.matchMedia("(prefers-color-scheme: light)").matches
              ? "light"
              : "dark"
            : theme;
        window.localStorage.setItem("stratus-theme", resolvedTheme);
        window.dispatchEvent(new Event("stratus-theme-changed"));
      } catch {
        // Theme application is best-effort; the config is saved.
      }
      // The language applies immediately too, with no restart.
      applyLanguage(language);
      setSaveMessage(t("settings.save_success"));
    } catch (err) {
      setSaveError(invokeErrorMessage(err));
    } finally {
      setSaving(false);
    }
  }

  async function handleInstallRuntime(component: string) {
    setInstallingRuntime(component);
    setRuntimeError(null);
    setRuntimeMessage(null);
    try {
      const runtime = await api.installJavaRuntime(component);
      setRuntimeMessage(
        t("settings.runtime_installed", {
          component: runtime.component,
          version: runtime.version,
          path: runtime.path,
        }),
      );
      setRuntimes(await api.listJavaRuntimes());
    } catch (err) {
      setRuntimeError(
        t("settings.runtime_download_error", {
          error: invokeErrorMessage(err),
        }),
      );
    } finally {
      setInstallingRuntime(null);
    }
  }

  async function handleRemoveRuntime(component: string, major: number) {
    setRemovingRuntime(component);
    setRuntimeError(null);
    setRuntimeMessage(null);
    try {
      await api.removeJavaRuntime(component);
      setRuntimeMessage(
        t("settings.runtime_removed", { major, component }),
      );
      setRuntimes(await api.listJavaRuntimes());
    } catch (err) {
      setRuntimeError(
        t("settings.runtime_remove_error", {
          error: invokeErrorMessage(err),
        }),
      );
    } finally {
      setRemovingRuntime(null);
    }
  }

  async function handleExportDiagnostics() {
    setDiagBusy(true);
    setDiagError(null);
    setDiagPath(null);
    try {
      const out = await api.exportDiagnostics();
      setDiagPath(out.path);
    } catch (err) {
      setDiagError(invokeErrorMessage(err));
    } finally {
      setDiagBusy(false);
    }
  }

  async function refreshDataRootInfo() {
    try {
      setDataRootInfo(await api.getDataRootInfo());
    } catch (err) {
      setDataRootInfoError(invokeErrorMessage(err));
    }
  }

  async function inspectDataRootPath(path: string) {
    setDataRootBusy(true);
    setDataRootError(null);
    try {
      const inspection = await api.inspectDataRoot(path);
      if (inspection.kind === "refused") {
        setDataRootError(
          inspection.reason ?? t("settings.data_root_refused"),
        );
        return;
      }
      setDataRootMode(inspection.kind === "adopt" ? "adopt" : "move");
      setDataRootConfirm({ path, inspection });
    } catch (err) {
      setDataRootError(
        t("settings.data_root_inspect_error", {
          error: invokeErrorMessage(err),
        }),
      );
    } finally {
      setDataRootBusy(false);
    }
  }

  async function handleChooseDataRoot() {
    setDataRootError(null);
    setDataRootDone(null);
    try {
      const picked = await openDialog({ directory: true, multiple: false });
      if (typeof picked === "string" && picked.length > 0) {
        await inspectDataRootPath(picked);
      }
    } catch (err) {
      setDataRootError(
        t("settings.data_root_choose_error", {
          error: invokeErrorMessage(err),
        }),
      );
    }
  }

  async function handleResetDataRoot() {
    if (!dataRootInfo) return;
    setDataRootError(null);
    setDataRootDone(null);
    await inspectDataRootPath(dataRootInfo.default_root);
  }

  async function handleConfirmDataRootChange() {
    if (!dataRootConfirm) return;
    setDataRootBusy(true);
    setDataRootError(null);
    try {
      const done = await api.changeDataRoot(
        dataRootConfirm.path,
        dataRootMode,
      );
      setDataRootDone(done);
      setDataRootConfirm(null);
      await refreshDataRootInfo();
    } catch (err) {
      setDataRootError(
        t("settings.data_root_change_error", {
          error: invokeErrorMessage(err),
        }),
      );
    } finally {
      setDataRootBusy(false);
    }
  }

  function handleRestartNow() {
    // `restart_app` never resolves (the process restarts), so
    // do not await it: show "restarting" and let the app go.
    setRestarting(true);
    void api.restartApp();
  }

  return (
    <div>
      <p>{t("settings.title")}</p>

      <div className="card state-box" style={{ marginTop: 20 }}>
        <h2>{t("settings.section_title")}</h2>
        {configError && (
          <p style={{ color: "var(--error)" }}>
            {t("settings.load_error", { error: configError })}
          </p>
        )}
        {!config && !configError && <p>{t("settings.loading")}</p>}
        {config && (
          <form onSubmit={handleSave}>
            <div className="form-row">
              <div className="form-field">
                <label htmlFor="cfg-language">{t("settings.language_label")}</label>
                <select
                  id="cfg-language"
                  value={language}
                  onChange={(e) => setLanguage(e.target.value)}
                >
                  {SUPPORTED_LANGUAGES.map(({ code, label }) => (
                    <option key={code} value={code}>
                      {label}
                    </option>
                  ))}
                </select>
                <p style={{ fontSize: 12 }}>{t("settings.language_note")}</p>
              </div>
              <div className="form-field">
                <label htmlFor="cfg-theme">{t("settings.theme_label")}</label>
                <select
                  id="cfg-theme"
                  value={theme}
                  onChange={(e) => setTheme(e.target.value)}
                >
                  <option value="dark">{t("settings.theme_dark")}</option>
                  <option value="light">{t("settings.theme_light")}</option>
                  <option value="system">{t("settings.theme_system")}</option>
                </select>
              </div>
            </div>
            <div className="form-row">
              <div className="form-field">
                <label htmlFor="cfg-mem-min">{t("settings.memory_min_label")}</label>
                <input
                  id="cfg-mem-min"
                  type="number"
                  min={256}
                  max={65536}
                  value={memoryMin}
                  onChange={(e) => setMemoryMin(Number(e.target.value))}
                />
              </div>
              <div className="form-field">
                <label htmlFor="cfg-mem-max">{t("settings.memory_max_label")}</label>
                <input
                  id="cfg-mem-max"
                  type="number"
                  min={256}
                  max={65536}
                  value={memoryMax}
                  onChange={(e) => setMemoryMax(Number(e.target.value))}
                />
              </div>
            </div>
            <div className="form-field">
              <label htmlFor="cfg-java">{t("settings.java_label")}</label>
              <select
                id="cfg-java"
                value={defaultJava}
                onChange={(e) => setDefaultJava(e.target.value)}
              >
                <option value="">{t("settings.java_auto")}</option>
                {runtimes.map((runtime) => (
                  <option
                    key={runtime.java_executable}
                    value={runtime.java_executable}
                  >
                    Java {runtime.version_major ?? "?"} — {runtime.component}{" "}
                    {runtime.version}
                  </option>
                ))}
                {defaultJava !== "" &&
                  !runtimes.some(
                    (r) => r.java_executable === defaultJava,
                  ) && (
                    <option value={defaultJava}>{defaultJava}</option>
                  )}
              </select>
            </div>
            <div className="form-row">
              <div className="form-field">
                <label htmlFor="cfg-concurrent">{t("settings.concurrent_label")}</label>
                <input
                  id="cfg-concurrent"
                  type="number"
                  min={1}
                  max={16}
                  value={concurrentDownloads}
                  onChange={(e) => setConcurrentDownloads(Number(e.target.value))}
                />
              </div>
              <div className="form-field">
                <label htmlFor="cfg-speed">{t("settings.speed_label")}</label>
                <input
                  id="cfg-speed"
                  type="number"
                  min={0}
                  value={speedLimit}
                  onChange={(e) => setSpeedLimit(e.target.value)}
                  placeholder={t("settings.speed_placeholder")}
                />
              </div>
            </div>
            <div className="form-field">
              <label htmlFor="cfg-client-id">
                {t("settings.client_id_label")}
              </label>
              <input
                id="cfg-client-id"
                type="password"
                autoComplete="off"
                value={clientId}
                onChange={(e) => setClientId(e.target.value)}
                placeholder="xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx"
              />
              <p style={{ fontSize: 12 }}>{t("settings.client_id_note")}</p>
            </div>
            <div className="form-field">
              <label htmlFor="cfg-curseforge">{t("settings.curseforge_label")}</label>
              <input
                id="cfg-curseforge"
                type="password"
                autoComplete="off"
                value={curseforgeKey}
                onChange={(e) => setCurseforgeKey(e.target.value)}
                placeholder={t("settings.curseforge_placeholder")}
              />
              <p style={{ fontSize: 12 }}>{t("settings.curseforge_note")}</p>
            </div>
            <div className="modal-actions">
              <Button variant="primary" type="submit" disabled={saving}>
                {saving ? t("settings.saving") : t("settings.save")}
              </Button>
            </div>
            {saveMessage && <p>{saveMessage}</p>}
            {saveError && (
              <p style={{ color: "var(--error)" }}>
                {t("settings.save_error", { error: saveError })}
              </p>
            )}
          </form>
        )}
      </div>

      {config && (
        <div className="card state-box" style={{ marginTop: 20 }}>
          <h2>{t("settings.directories_title")}</h2>
          <p>{t("settings.directories_desc")}</p>
          <div className="form-field">
            <label>{t("settings.data_root_label")}</label>
            <code className="details-args">
              {dataRootInfo?.current_root ??
                config.data_root ??
                t("settings.system_default")}
            </code>
          </div>
          {dataRootInfo?.configured_root &&
            dataRootInfo.configured_root !== dataRootInfo.current_root && (
              <p>
                {t("settings.data_root_pending", {
                  path: dataRootInfo.configured_root,
                })}
              </p>
            )}
          {dataRootInfo?.env_override && (
            <p>{t("settings.data_root_env_note")}</p>
          )}
          {dataRootInfo?.warning && (
            <p style={{ color: "var(--error)" }}>{dataRootInfo.warning}</p>
          )}
          <div className="modal-actions">
            <Button
              onClick={() => void handleChooseDataRoot()}
              disabled={!!dataRootInfo?.env_override || dataRootBusy}
            >
              {t("settings.data_root_choose")}
            </Button>{" "}
            {dataRootInfo?.configured_root && (
              <Button
                onClick={() => void handleResetDataRoot()}
                disabled={!!dataRootInfo?.env_override || dataRootBusy}
              >
                {t("settings.data_root_reset")}
              </Button>
            )}
          </div>
          {dataRootInfoError && (
            <p style={{ color: "var(--error)" }}>
              {t("settings.data_root_info_error", {
                error: dataRootInfoError,
              })}
            </p>
          )}
          {dataRootError && (
            <p style={{ color: "var(--error)" }}>{dataRootError}</p>
          )}
          {dataRootDone && (
            <div>
              <p>
                {t("settings.data_root_done", {
                  path: dataRootDone.new_root,
                })}
              </p>
              {dataRootDone.files_copied > 0 && (
                <p>
                  {t("settings.data_root_copied", {
                    files: dataRootDone.files_copied,
                    size: formatBytes(dataRootDone.bytes_copied),
                  })}
                </p>
              )}
              <p>{t("settings.data_root_restart_note")}</p>
              <div className="modal-actions">
                <Button
                  variant="primary"
                  onClick={handleRestartNow}
                  disabled={restarting}
                >
                  {restarting
                    ? t("settings.data_root_restarting")
                    : t("settings.data_root_restart_now")}
                </Button>
              </div>
            </div>
          )}
          <div className="form-field">
            <label>{t("settings.instances_root_label")}</label>
            <code className="details-args">
              {config.instances_root ?? t("settings.system_default")}
            </code>
          </div>
        </div>
      )}

      <div className="card state-box" style={{ marginTop: 20 }}>
        <h2>{t("settings.runtimes_title")}</h2>
        <p>
          {t("settings.runtimes_desc_prefix")}{" "}
          <code>{t("settings.runtimes_desc_code")}</code>
          {t("settings.runtimes_desc_suffix")}
        </p>
        {runtimesError && (
          <p style={{ color: "var(--error)" }}>
            {t("settings.runtimes_list_error", { error: runtimesError })}
          </p>
        )}
        <ul>
          {RUNTIME_COMPONENTS.map(({ major, component }) => {
            const installed = runtimes.find(
              (r) => r.version_major === major,
            );
            return (
              <li key={component}>
                Java {major} —{" "}
                {installed
                  ? `${installed.component} ${installed.version}`
                  : t("settings.runtime_not_installed")}{" "}
                <Button
                  size="small"
                  onClick={() => void handleInstallRuntime(component)}
                  disabled={
                    installingRuntime !== null || removingRuntime !== null
                  }
                >
                  {installingRuntime === component
                    ? t("settings.runtime_downloading", { major })
                    : t("settings.runtime_download", { major })}
                </Button>{" "}
                <Button
                  size="small"
                  onClick={() => void handleRemoveRuntime(component, major)}
                  disabled={
                    !installed ||
                    installingRuntime !== null ||
                    removingRuntime !== null
                  }
                >
                  {removingRuntime === component
                    ? t("settings.runtime_removing", { major })
                    : t("settings.runtime_remove", { major })}
                </Button>
              </li>
            );
          })}
        </ul>
        {runtimeMessage && <p>{runtimeMessage}</p>}
        {runtimeError && <p style={{ color: "var(--error)" }}>{runtimeError}</p>}
      </div>

      <div className="card state-box" style={{ marginTop: 20 }}>
        <h2>{t("settings.diagnostics_title")}</h2>
        <p>
          {t("settings.diagnostics_desc_prefix")}{" "}
          <strong>{t("settings.diagnostics_desc_strong")}</strong>
          {t("settings.diagnostics_desc_suffix")}
        </p>
        <div className="modal-actions">
          <Button
            variant="primary"
            onClick={handleExportDiagnostics}
            disabled={diagBusy}
          >
            {t("settings.export_diagnostics")}
          </Button>
        </div>
        {diagPath && <p>{t("settings.diagnostics_saved", { path: diagPath })}</p>}
        {diagError && (
          <p style={{ color: "var(--error)" }}>
            {t("settings.diagnostics_error", { error: diagError })}
          </p>
        )}
      </div>

      {dataRootConfirm && (
        <Modal
          title={
            dataRootConfirm.inspection.kind === "adopt"
              ? t("settings.data_root_adopt_title")
              : t("settings.data_root_confirm_title")
          }
          onClose={() => {
            if (!dataRootBusy) setDataRootConfirm(null);
          }}
        >
          <p>
            {t("settings.data_root_from", {
              path: dataRootInfo?.current_root ?? "",
            })}
          </p>
          <p>
            {t("settings.data_root_to", { path: dataRootConfirm.path })}
          </p>
          {dataRootConfirm.inspection.kind === "adopt" ? (
            <p>
              {t("settings.data_root_adopt_desc", {
                instances: dataRootConfirm.inspection.instance_count,
                files: dataRootConfirm.inspection.files,
                size: formatBytes(dataRootConfirm.inspection.bytes),
              })}
            </p>
          ) : (
            <div className="form-field">
              <label>
                <input
                  type="radio"
                  name="data-root-mode"
                  checked={dataRootMode === "move"}
                  onChange={() => setDataRootMode("move")}
                  disabled={dataRootBusy}
                />{" "}
                {t("settings.data_root_mode_move")}
              </label>
              <p style={{ fontSize: 12 }}>
                {t("settings.data_root_mode_move_desc")}
              </p>
              <label>
                <input
                  type="radio"
                  name="data-root-mode"
                  checked={dataRootMode === "fresh"}
                  onChange={() => setDataRootMode("fresh")}
                  disabled={dataRootBusy}
                />{" "}
                {t("settings.data_root_mode_fresh")}
              </label>
              <p style={{ fontSize: 12 }}>
                {t("settings.data_root_mode_fresh_desc")}
              </p>
            </div>
          )}
          {dataRootConfirm.inspection.instances_root_separate && (
            <p style={{ color: "var(--error)" }}>
              {t("settings.data_root_instances_separate")}
            </p>
          )}
          <p>{t("settings.data_root_old_kept")}</p>
          <p>{t("settings.data_root_restart_note")}</p>
          <div className="modal-actions">
            <Button
              variant="primary"
              onClick={() => void handleConfirmDataRootChange()}
              disabled={dataRootBusy}
            >
              {dataRootBusy
                ? t("settings.data_root_changing")
                : t("settings.data_root_confirm")}
            </Button>{" "}
            <Button
              onClick={() => setDataRootConfirm(null)}
              disabled={dataRootBusy}
            >
              {t("common.cancel")}
            </Button>
          </div>
        </Modal>
      )}
    </div>
  );
}
