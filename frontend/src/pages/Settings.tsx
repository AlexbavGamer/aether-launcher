import { useEffect, useState } from "react";
import { api, invokeErrorMessage } from "../services/tauri";
import type { AppConfigDto, JavaRuntimeDto } from "../types";
import { Button } from "../components/common/Button";
import { applyLanguage, SUPPORTED_LANGUAGES, useTranslation } from "../i18n";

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
        window.localStorage.setItem("aether-theme", resolvedTheme);
        window.dispatchEvent(new Event("aether-theme-changed"));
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
              {config.data_root ?? t("settings.system_default")}
            </code>
          </div>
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
    </div>
  );
}
