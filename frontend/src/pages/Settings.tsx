import { useEffect, useState } from "react";
import { api, invokeErrorMessage } from "../services/tauri";
import type { AppConfigDto, JavaRuntimeDto } from "../types";
import { Button } from "../components/common/Button";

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
      setSaveError(
        "A memória mínima e a máxima precisam ser pelo menos 256 MB.",
      );
      setSaving(false);
      return;
    }
    if (memoryMin > memoryMax) {
      setSaveError(
        "A memória mínima não pode ser maior que a memória máxima.",
      );
      setSaving(false);
      return;
    }
    if (concurrentDownloads < 1 || concurrentDownloads > 16) {
      setSaveError("Downloads simultâneos precisam estar entre 1 e 16.");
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
      setSaveMessage(
        "Configurações salvas e aplicadas. O client ID da Microsoft e a chave da CurseForge só passam a valer depois de reiniciar o launcher.",
      );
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
        `Runtime ${runtime.component} ${runtime.version} instalado em ${runtime.path}.`,
      );
      setRuntimes(await api.listJavaRuntimes());
    } catch (err) {
      setRuntimeError(invokeErrorMessage(err));
    } finally {
      setInstallingRuntime(null);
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
      <p>Configurações do launcher.</p>

      <div className="card state-box" style={{ marginTop: 20 }}>
        <h2>Configurações</h2>
        {configError && (
          <p style={{ color: "var(--error)" }}>
            Não foi possível carregar as configurações: {configError}
          </p>
        )}
        {!config && !configError && <p>Carregando configurações…</p>}
        {config && (
          <form onSubmit={handleSave}>
            <div className="form-row">
              <div className="form-field">
                <label htmlFor="cfg-language">Idioma</label>
                <select
                  id="cfg-language"
                  value={language}
                  onChange={(e) => setLanguage(e.target.value)}
                >
                  <option value="pt-BR">Português (Brasil)</option>
                  <option value="en-US">English (US)</option>
                </select>
                <p style={{ fontSize: 12 }}>
                  A interface ainda está só em português — a escolha
                  fica guardada para quando a tradução existir.
                </p>
              </div>
              <div className="form-field">
                <label htmlFor="cfg-theme">Tema</label>
                <select
                  id="cfg-theme"
                  value={theme}
                  onChange={(e) => setTheme(e.target.value)}
                >
                  <option value="dark">Escuro</option>
                  <option value="light">Claro</option>
                  <option value="system">Sistema</option>
                </select>
              </div>
            </div>
            <div className="form-row">
              <div className="form-field">
                <label htmlFor="cfg-mem-min">Memória mínima (MB)</label>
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
                <label htmlFor="cfg-mem-max">Memória máxima (MB)</label>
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
              <label htmlFor="cfg-java">Executável Java padrão (opcional)</label>
              <input
                id="cfg-java"
                value={defaultJava}
                onChange={(e) => setDefaultJava(e.target.value)}
                placeholder="/caminho/para/java (vazio = automático)"
              />
            </div>
            <div className="form-row">
              <div className="form-field">
                <label htmlFor="cfg-concurrent">Downloads simultâneos (1–16)</label>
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
                <label htmlFor="cfg-speed">Limite de velocidade (KB/s, vazio = sem limite)</label>
                <input
                  id="cfg-speed"
                  type="number"
                  min={0}
                  value={speedLimit}
                  onChange={(e) => setSpeedLimit(e.target.value)}
                  placeholder="Sem limite"
                />
              </div>
            </div>
            <div className="form-field">
              <label htmlFor="cfg-client-id">
                Client ID Microsoft (opcional — vazio usa o padrão do app)
              </label>
              <input
                id="cfg-client-id"
                type="password"
                autoComplete="off"
                value={clientId}
                onChange={(e) => setClientId(e.target.value)}
                placeholder="xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx"
              />
              <p style={{ fontSize: 12 }}>
                Só mude se recriar o app no Microsoft Entra — o
                redirect URI registrado tem que continuar sendo o
                mesmo. Vale após reiniciar o launcher.
              </p>
            </div>
            <div className="form-field">
              <label htmlFor="cfg-curseforge">Chave da API CurseForge (opcional)</label>
              <input
                id="cfg-curseforge"
                type="password"
                autoComplete="off"
                value={curseforgeKey}
                onChange={(e) => setCurseforgeKey(e.target.value)}
                placeholder="Chave obtida no console do desenvolvedor CurseForge"
              />
              <p style={{ fontSize: 12 }}>
                Sem ela, a pesquisa na CurseForge fica indisponível
                (a importação de .zip continua funcionando). Vale
                após reiniciar o launcher.
              </p>
            </div>
            <div className="modal-actions">
              <Button variant="primary" type="submit" disabled={saving}>
                {saving ? "Salvando…" : "Salvar configurações"}
              </Button>
            </div>
            {saveMessage && <p>{saveMessage}</p>}
            {saveError && (
              <p style={{ color: "var(--error)" }}>
                Não foi possível salvar: {saveError}
              </p>
            )}
          </form>
        )}
      </div>

      {config && (
        <div className="card state-box" style={{ marginTop: 20 }}>
          <h2>Diretórios</h2>
          <p>
            Onde o launcher guarda instâncias, bibliotecas e dados.
            Estes caminhos são definidos pelo sistema e só podem ser
            alterados por variável de ambiente — não há opção para
            mudá-los por aqui.
          </p>
          <div className="form-field">
            <label>Diretório de dados</label>
            <code className="details-args">
              {config.data_root ?? "Padrão do sistema"}
            </code>
          </div>
          <div className="form-field">
            <label>Diretório das instâncias</label>
            <code className="details-args">
              {config.instances_root ?? "Padrão do sistema"}
            </code>
          </div>
        </div>
      )}

      <div className="card state-box" style={{ marginTop: 20 }}>
        <h2>Runtimes Java (Mojang)</h2>
        <p>
          Runtimes Java baixados pelo Aether a partir do índice
          público da Mojang, guardados em{" "}
          <code>&lt;diretório de dados&gt;/java/</code>. O jogo usa
          o melhor Java detectado automaticamente; estes runtimes
          entram nessa detecção. Baixar aqui evita instalar um JDK
          manualmente.
        </p>
        {runtimesError && (
          <p style={{ color: "var(--error)" }}>
            Não foi possível listar os runtimes: {runtimesError}
          </p>
        )}
        {runtimes.length === 0 && !runtimesError && (
          <p>Nenhum runtime baixado ainda.</p>
        )}
        {runtimes.length > 0 && (
          <ul>
            {runtimes.map((runtime) => (
              <li key={`${runtime.component}/${runtime.version}`}>
                {runtime.component} {runtime.version}
                {runtime.version_major != null && (
                  <> (Java {runtime.version_major})</>
                )}{" "}
                — <code>{runtime.java_executable}</code>
              </li>
            ))}
          </ul>
        )}
        <div className="toolbar">
          {RUNTIME_COMPONENTS.map(({ major, component }) => (
            <Button
              key={component}
              size="small"
              onClick={() => void handleInstallRuntime(component)}
              disabled={installingRuntime !== null}
            >
              {installingRuntime === component
                ? `Baixando Java ${major}…`
                : `Baixar Java ${major}`}
            </Button>
          ))}
        </div>
        {runtimeMessage && <p>{runtimeMessage}</p>}
        {runtimeError && (
          <p style={{ color: "var(--error)" }}>
            Não foi possível baixar o runtime: {runtimeError}
          </p>
        )}
      </div>

      <div className="card state-box" style={{ marginTop: 20 }}>
        <h2>Diagnóstico</h2>
        <p>
          Exporta um relatório JSON com as versões do launcher, do
          Java e do sistema operacional, as instâncias e os jobs
          recentes — útil para reportar um problema. O relatório{" "}
          <strong>não inclui</strong> tokens, senhas, chaves de API
          nem caminhos com o nome da sua pasta pessoal: esses dados
          são removidos ou substituídos antes de escrever o arquivo.
        </p>
        <div className="modal-actions">
          <Button
            variant="primary"
            onClick={handleExportDiagnostics}
            disabled={diagBusy}
          >
            Exportar diagnóstico
          </Button>
        </div>
        {diagPath && <p>Diagnóstico salvo em {diagPath}</p>}
        {diagError && (
          <p style={{ color: "var(--error)" }}>
            Não foi possível exportar o diagnóstico: {diagError}
          </p>
        )}
      </div>
    </div>
  );
}
