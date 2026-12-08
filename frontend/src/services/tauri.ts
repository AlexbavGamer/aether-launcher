import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { t } from "../i18n";
import type {
  AccountDto,
  AppConfigDto,
  BackupSelection,
  CreateInstanceRequest,
  DataRootChangeDto,
  DataRootInfoDto,
  DataRootInspectionDto,
  DeviceCodeStartDto,
  ExportModpackDto,
  FileOutputDto,
  GameLogDto,
  GameVersionDto,
  ImportModpackInput,
  InstanceDto,
  InstanceLogDto,
  JavaRuntimeDto,
  JobDto,
  LaunchStatusDto,
  LauncherLogContentDto,
  LauncherLogDto,
  LoaderVersionDto,
  LoginStartDto,
  MemoryMeasurementDto,
  MemorySuggestionDto,
  ModDto,
  ModpackRecordDto,
  ModpackSummaryDto,
  ModpackVersionDto,
  ModUpdateDto,
  ProviderStatusDto,
  ResourcePackDto,
  SearchModpacksFilters,
  ServerDto,
  ServerStatusDto,
  ShaderDto,
  ShareCodeDto,
  UpdateAppConfigRequest,
  WorldDto,
} from "../types";

/**
 * Typed IPC client. Every call goes to a real Tauri command; there
 * is no mock/fallback data — if the backend is not reachable the
 * call rejects and the page shows its error state.
 */

/**
 * Collapse simultaneous duplicate reads of the same getter into
 * one IPC call: App and Library both mount `useInstances`, App
 * and Downloads both refresh jobs on every job event, and
 * Library + DetailsPanel both read the game versions. Only for
 * read-only getters — a call that starts after the in-flight
 * one settles still hits the backend, so post-mutation
 * refreshes are never stale.
 */
const inflightReads = new Map<string, Promise<unknown>>();

function dedupRead<T>(key: string, call: () => Promise<T>): Promise<T> {
  const existing = inflightReads.get(key);
  if (existing !== undefined) return existing as Promise<T>;
  const promise = call();
  inflightReads.set(key, promise);
  const clear = () => {
    if (inflightReads.get(key) === promise) inflightReads.delete(key);
  };
  promise.then(clear, clear);
  return promise;
}

export const api = {
  getInstances: () =>
    dedupRead("get_instances", () => invoke<InstanceDto[]>("get_instances")),
  createInstance: (input: CreateInstanceRequest) =>
    invoke<InstanceDto>("create_instance", { input }),
  renameInstance: (id: string, newName: string) =>
    invoke<InstanceDto>("rename_instance", { input: { id, new_name: newName } }),
  deleteInstance: (id: string) => invoke<void>("delete_instance", { id }),
  openInstanceFolder: (id: string) =>
    invoke<void>("open_instance_folder", { id }),
  getDownloadJobs: () =>
    dedupRead("get_download_jobs", () => invoke<JobDto[]>("get_download_jobs")),
  cancelJob: (id: string) => invoke<JobDto>("cancel_job", { id }),
  clearFinishedJobs: () => invoke<number>("clear_finished_jobs"),
  getConfig: () => invoke<AppConfigDto>("get_config"),
  updateConfig: (input: UpdateAppConfigRequest) =>
    invoke<AppConfigDto>("update_config", { input }),
  getDataRootInfo: () => invoke<DataRootInfoDto>("get_data_root_info"),
  inspectDataRoot: (path: string) =>
    invoke<DataRootInspectionDto>("inspect_data_root", { path }),
  changeDataRoot: (newRoot: string, mode: string) =>
    invoke<DataRootChangeDto>("change_data_root", {
      newRoot,
      mode,
    }),
  restartApp: () => invoke<void>("restart_app"),
  getGameVersions: () =>
    dedupRead("get_game_versions", () =>
      invoke<GameVersionDto[]>("get_game_versions"),
    ),
  installVanilla: (id: string) => invoke<JobDto>("install_vanilla", { id }),
  changeGameVersion: (id: string, gameVersion: string) =>
    invoke<JobDto>("change_game_version", { id, gameVersion }),
  getLoaderVersions: (loaderType: string, gameVersion: string) =>
    invoke<LoaderVersionDto[]>("get_loader_versions", {
      loaderType,
      gameVersion,
    }),
  installLoader: (id: string, loaderType: string, loaderVersion: string) =>
    invoke<JobDto>("install_loader", {
      id,
      loaderType,
      loaderVersion,
    }),
  verifyLoaderInstall: (id: string) =>
    invoke<InstanceDto>("verify_loader_install", { id }),
  removeLoader: (id: string) => invoke<InstanceDto>("remove_loader", { id }),
  listJavaRuntimes: () => invoke<JavaRuntimeDto[]>("list_java_runtimes"),
  installJavaRuntime: (component: string) =>
    invoke<JavaRuntimeDto>("install_java_runtime", { component }),
  installJavaRuntimeForInstance: (id: string) =>
    invoke<JavaRuntimeDto>("install_java_runtime_for_instance", { id }),
  removeJavaRuntime: (component: string) =>
    invoke<boolean>("remove_java_runtime", { component }),
  setInstanceJava: (id: string, javaExecutable: string | null) =>
    invoke<InstanceDto>("set_instance_java", {
      id,
      javaExecutable,
    }),
  // Memória automática: estimativa a partir dos mods instalados
  // e medição real da última sessão. `setInstanceMemory` é o
  // que o botão "Aplicar sugestão" chama — nada muda sozinho.
  suggestInstanceMemory: (id: string) =>
    invoke<MemorySuggestionDto>("suggest_instance_memory", { id }),
  setInstanceMemory: (
    id: string,
    memoryMinMb: number,
    memoryMaxMb: number,
  ) =>
    invoke<InstanceDto>("set_instance_memory", {
      id,
      memoryMinMb,
      memoryMaxMb,
    }),
  getMemoryMeasurement: (id: string) =>
    invoke<MemoryMeasurementDto | null>("get_memory_measurement", { id }),
  launchInstance: (id: string, server?: string | null) =>
    invoke<JobDto>("launch_instance", { id, server: server ?? null }),
  stopInstance: (id: string) => invoke<void>("stop_instance", { id }),
  getLaunchStatus: (id: string) =>
    invoke<LaunchStatusDto>("get_launch_status", { id }),
  getGameLogs: (id: string) => invoke<GameLogDto[]>("get_game_logs", { id }),
  // Servidores salvos (`servers.dat`) e Server List Ping.
  // `server` em launchInstance é `host` ou `host:port` — o jogo
  // abre e conecta direto nele (`--server/--port`).
  listInstanceServers: (id: string) =>
    invoke<ServerDto[]>("list_instance_servers", { id }),
  pingMinecraftServer: (host: string, port: number) =>
    invoke<ServerStatusDto>("ping_minecraft_server", { host, port }),
  // Logs do launcher (página "Logs"): os arquivos de log do
  // próprio launcher em `<data-root>/logs/` — não os logs do
  // jogo por instância (`getGameLogs`). Tauri 2 renomeia os
  // parâmetros planos para camelCase no IPC: `fileName`,
  // `maxBytes`, `outputPath`.
  listLauncherLogs: () =>
    invoke<LauncherLogDto[]>("list_launcher_logs"),
  readLauncherLog: (fileName: string, maxBytes?: number | null) =>
    invoke<LauncherLogContentDto>("read_launcher_log", {
      fileName,
      maxBytes: maxBytes ?? null,
    }),
  exportLauncherLog: (fileName: string, outputPath: string) =>
    invoke<FileOutputDto>("export_launcher_log", { fileName, outputPath }),
  openLogsFolder: () => invoke<void>("open_logs_folder"),
  // Logs que o jogo escreveu para uma instância
  // (`<game-dir>/logs/` e `<game-dir>/crash-reports/`).
  // `source` é "game" ou "crash-report".
  listInstanceLogs: (id: string) =>
    invoke<InstanceLogDto[]>("list_instance_logs", { id }),
  readInstanceLog: (
    id: string,
    source: string,
    fileName: string,
    maxBytes?: number | null,
  ) =>
    invoke<LauncherLogContentDto>("read_instance_log", {
      id,
      source,
      fileName,
      maxBytes: maxBytes ?? null,
    }),
  exportInstanceLog: (
    id: string,
    source: string,
    fileName: string,
    outputPath: string,
  ) =>
    invoke<FileOutputDto>("export_instance_log", {
      id,
      source,
      fileName,
      outputPath,
    }),
  openInstanceLogsFolder: (id: string) =>
    invoke<void>("open_instance_logs_folder", { id }),
  openUrl: (url: string) => invoke<void>("open_url", { url }),
  beginAccountLogin: () => invoke<LoginStartDto>("begin_account_login"),
  finishAccountLogin: () => invoke<AccountDto>("finish_account_login"),
  cancelAccountLogin: () => invoke<void>("cancel_account_login"),
  beginDeviceCodeLogin: () =>
    invoke<DeviceCodeStartDto>("begin_device_code_login"),
  finishDeviceCodeLogin: () =>
    invoke<AccountDto>("finish_device_code_login"),
  cancelDeviceCodeLogin: () => invoke<void>("cancel_device_code_login"),
  listAccounts: () => invoke<AccountDto[]>("list_accounts"),
  getDefaultAccount: () => invoke<AccountDto | null>("get_default_account"),
  setDefaultAccount: (id: string) =>
    invoke<AccountDto>("set_default_account", { id }),
  removeAccount: (id: string) => invoke<void>("remove_account", { id }),
  refreshAccount: (id: string) => invoke<AccountDto>("refresh_account", { id }),
  addOfflineAccount: (name: string) =>
    invoke<AccountDto>("add_offline_account", { name }),
  getProviderStatus: () =>
    invoke<ProviderStatusDto[]>("get_provider_status"),
  searchModpacks: (provider: string, filters: SearchModpacksFilters) =>
    invoke<ModpackSummaryDto[]>("search_modpacks", { provider, filters }),
  getModpackProject: (provider: string, projectId: string) =>
    invoke<ModpackSummaryDto>("get_modpack_project", {
      provider,
      projectId,
    }),
  getModpackVersions: (
    provider: string,
    projectId: string,
    gameVersion?: string | null,
    loader?: string | null,
  ) =>
    invoke<ModpackVersionDto[]>("get_modpack_versions", {
      provider,
      projectId,
      gameVersion: gameVersion ?? null,
      loader: loader ?? null,
    }),
  importModpack: (input: ImportModpackInput) =>
    invoke<JobDto>("import_modpack", { input }),
  exportModpack: (id: string, provider: string, outputPath?: string | null) =>
    invoke<ExportModpackDto>("export_modpack", {
      id,
      provider,
      outputPath: outputPath ?? null,
    }),
  getInstanceModpack: (id: string) =>
    invoke<ModpackRecordDto | null>("get_instance_modpack", { id }),
  generateModpackShareCode: (id: string, includeOverrides?: boolean) =>
    invoke<ShareCodeDto>("generate_modpack_share_code", {
      id,
      includeOverrides: includeOverrides ?? true,
    }),
  importModpackFromCode: (code: string, name?: string | null) =>
    invoke<JobDto>("import_modpack_from_code", {
      code,
      name: name ?? null,
    }),
  // Mods de provedores (Modrinth / CurseForge).
  searchMods: (provider: string, filters: SearchModpacksFilters) =>
    invoke<ModpackSummaryDto[]>("search_mods", { provider, filters }),
  getModVersions: (
    provider: string,
    projectId: string,
    gameVersion?: string | null,
    loader?: string | null,
  ) =>
    invoke<ModpackVersionDto[]>("get_mod_versions", {
      provider,
      projectId,
      gameVersion: gameVersion ?? null,
      loader: loader ?? null,
    }),
  installMod: (
    id: string,
    provider: string,
    projectId: string,
    versionId: string,
  ) =>
    invoke<ModDto>("install_mod", {
      id,
      provider,
      projectId,
      versionId,
    }),
  // Fase 7 — Gestão avançada.
  listMods: (id: string) => invoke<ModDto[]>("list_mods", { id }),
  setModEnabled: (id: string, fileName: string, enabled: boolean) =>
    invoke<ModDto>("set_mod_enabled", {
      id,
      fileName,
      enabled,
    }),
  removeMod: (id: string, fileName: string) =>
    invoke<void>("remove_mod", { id, fileName }),
  addMod: (id: string, sourcePath: string) =>
    invoke<ModDto>("add_mod", { id, sourcePath }),
  // Mod updates (Modrinth hash lookup — see `check_mod_updates`).
  checkModUpdates: (id: string) =>
    invoke<ModUpdateDto[]>("check_mod_updates", { id }),
  updateMod: (
    id: string,
    fileName: string,
    provider: string,
    projectId: string,
    versionId: string,
  ) =>
    invoke<ModDto>("update_mod", {
      id,
      fileName,
      provider,
      projectId,
      versionId,
    }),
  updateAllMods: (id: string, fileNames: string[]) =>
    invoke<JobDto>("update_all_mods", { id, fileNames }),
  listResourcePacks: (id: string) =>
    invoke<ResourcePackDto[]>("list_resource_packs", { id }),
  setResourcePackEnabled: (id: string, fileName: string, enabled: boolean) =>
    invoke<ResourcePackDto>("set_resource_pack_enabled", {
      id,
      fileName,
      enabled,
    }),
  removeResourcePack: (id: string, fileName: string) =>
    invoke<void>("remove_resource_pack", { id, fileName }),
  addResourcePack: (id: string, sourcePath: string) =>
    invoke<ResourcePackDto>("add_resource_pack", {
      id,
      sourcePath,
    }),
  listShaders: (id: string) => invoke<ShaderDto[]>("list_shaders", { id }),
  setShaderEnabled: (id: string, fileName: string, enabled: boolean) =>
    invoke<ShaderDto>("set_shader_enabled", {
      id,
      fileName,
      enabled,
    }),
  removeShader: (id: string, fileName: string) =>
    invoke<void>("remove_shader", { id, fileName }),
  addShader: (id: string, sourcePath: string) =>
    invoke<ShaderDto>("add_shader", { id, sourcePath }),
  listWorlds: (id: string) => invoke<WorldDto[]>("list_worlds", { id }),
  removeWorld: (id: string, fileName: string) =>
    invoke<void>("remove_world", { id, fileName }),
  addWorld: (id: string, sourcePath: string) =>
    invoke<WorldDto>("add_world", { id, sourcePath }),
  duplicateInstance: (id: string) =>
    invoke<InstanceDto>("duplicate_instance", { id }),
  backupInstance: (
    id: string,
    selection?: BackupSelection | null,
    outputPath?: string | null,
  ) =>
    invoke<FileOutputDto>("backup_instance", {
      id,
      selection: selection ?? null,
      outputPath: outputPath ?? null,
    }),
  restoreInstance: (zipPath: string, name?: string | null) =>
    invoke<InstanceDto>("restore_instance", {
      zipPath,
      name: name ?? null,
    }),
  exportDiagnostics: () => invoke<FileOutputDto>("export_diagnostics"),
};

export function onStratusEvent(
  event: string,
  handler: (payload: unknown) => void,
): Promise<UnlistenFn> {
  return listen<unknown>(event, (e) => handler(e.payload));
}

/**
 * Human-readable message for an invoke() rejection. Commands
 * reject with a structured `{code, message}` object (T-4);
 * older plain-string rejections are still handled. The
 * last-resort fallback is translated with the module-level
 * `t` (fresh language on every call — no React hook needed
 * here, since this is not a component).
 */
export function invokeErrorMessage(err: unknown): string {
  if (typeof err === "string") return err;
  if (err instanceof Error) return err.message;
  if (typeof err === "object" && err !== null && "message" in err) {
    const message = (err as { message?: unknown }).message;
    if (typeof message === "string" && message.length > 0) return message;
  }
  return t("common.backend_unreachable");
}
