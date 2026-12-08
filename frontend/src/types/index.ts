/** IPC DTOs — mirror apps/desktop/src/commands/dto.rs (api_version 1). */

export interface Resolution {
  width: number;
  height: number;
}

export interface InstanceDto {
  api_version: number;
  id: string;
  name: string;
  game_version: string;
  loader_type?: string | null;
  loader_version?: string | null;
  loader_label: string;
  game_directory: string;
  java_executable?: string | null;
  memory_min_mb: number;
  memory_max_mb: number;
  resolution?: Resolution | null;
  jvm_arguments: string[];
  game_arguments: string[];
  /** not_installed | installing | installed | failed */
  install_status: string;
  install_error?: string | null;
  /** Name of the modpack this instance was imported from, if any. */
  modpack_name?: string | null;
  /** Where the instance's modpack came from (`modrinth` | `curseforge` | `zip` | `share-code`), if any. */
  modpack_provider?: string | null;
  /** Profile artwork of the instance's modpack (`profileImage/`), as a `data:` URL, when the instance has one. */
  profile_image_url?: string | null;
  /** Loader install state (same values). Only meaningful when a
   * loader is selected; Vanilla instances report not_installed. */
  loader_install_status: string;
  loader_install_error?: string | null;
  installed_at?: string | null;
  created_at: string;
  updated_at: string;
  schema_version: number;
}

/** Memory estimate for an instance (see `suggest_instance_memory`). */
export interface MemorySuggestionDto {
  api_version: number;
  min_mb: number;
  max_mb: number;
  /** Human-readable derivation of the numbers. */
  reason: string;
  mod_count: number;
  mods_total_mb: number;
  total_ram_mb?: number | null;
  capped_by_ram: boolean;
}

/** Last measured session of an instance, with the derived verdict. */
export interface MemoryMeasurementDto {
  api_version: number;
  peak_mb: number;
  xmx_mb: number;
  measured_at: string;
  partial: boolean;
  /** "increase" | "decrease" | "adequate" */
  verdict: string;
  suggested_min_mb: number;
  suggested_max_mb: number;
  reason: string;
}

/** One entry of the Mojang version manifest (see get_game_versions). */
export interface GameVersionDto {
  api_version: number;
  id: string;
  /** release | snapshot | old_alpha | old_beta | experiment */
  version_type: string;
  release_time?: string | null;
}

/** One loader version available for a Minecraft version (see
 * get_loader_versions). `version` is the loader version as
 * published (`0.16.9` for Fabric, `47.2.0` for Forge,
 * `21.1.133` for NeoForge). */
export interface LoaderVersionDto {
  api_version: number;
  version: string;
  stable: boolean;
  recommended: boolean;
  min_java_version?: number | null;
}

export interface JobDto {
  api_version: number;
  id: string;
  job_type: string;
  state: string;
  instance_id?: string | null;
  label?: string | null;
  progress_percent?: number | null;
  /** Progress so far, in the unit named by `progress_unit`. */
  progress_current?: number | null;
  /** Total in the same unit, when known. */
  progress_total?: number | null;
  /** Unit of `progress_current`/`progress_total` (`bytes`, `files`, …). */
  progress_unit?: string | null;
  stage?: string | null;
  error_code?: string | null;
  error_message?: string | null;
  created_at: string;
  updated_at: string;
}

export interface CreateInstanceRequest {
  name: string;
  game_version: string;
  loader_type?: string | null;
  loader_version?: string | null;
  memory_min_mb?: number | null;
  memory_max_mb?: number | null;
  resolution?: Resolution | null;
  java_executable?: string | null;
}

export interface LaunchStatusDto {
  api_version: number;
  instance_id: string;
  running: boolean;
  /** Exit code of the last run, if the game has exited. */
  exit_code?: number | null;
  /** Java major the installed version requires, if known. */
  required_java_major?: number | null;
}

/** One game log line (buffered, or live through `game-log`). */
export interface GameLogDto {
  api_version: number;
  /** `stdout` or `stderr`. */
  stream: string;
  line: string;
  timestamp: string;
}

/** One server saved in an instance's `servers.dat`. Mirrors
 * `ServerDto` in `apps/desktop/src/commands/dto.rs` (api_version
 * 1). `icon` is the raw base64 PNG from the file; render it as
 * `data:image/png;base64,…`. */
export interface ServerDto {
  api_version: number;
  name: string;
  address: string;
  port: number;
  icon?: string | null;
}

/** Result of a Server List Ping (see `ping_minecraft_server`).
 * When `online` is false the server did not answer; the other
 * fields are only present when the server reported them.
 * Mirrors `ServerStatusDto` in
 * `apps/desktop/src/commands/dto.rs` (api_version 1). */
export interface ServerStatusDto {
  api_version: number;
  online: boolean;
  players_online?: number | null;
  players_max?: number | null;
  version?: string | null;
  motd?: string | null;
  latency_ms?: number | null;
}

/** One launcher log file in `<data-root>/logs/` (see
 * `list_launcher_logs`). Mirrors `LauncherLogDto` in
 * `apps/desktop/src/commands/dto.rs` (api_version 1). */
export interface LauncherLogDto {
  api_version: number;
  name: string;
  size_bytes: number;
  /** RFC 3339 timestamp of the last modification. */
  modified_at: string;
}

/** Tail of a launcher log file (see `read_launcher_log`).
 * `truncated` means the file is longer than `content` — export
 * it to see it whole. Mirrors `LauncherLogContentDto` in
 * `apps/desktop/src/commands/dto.rs` (api_version 1). */
export interface LauncherLogContentDto {
  api_version: number;
  name: string;
  content: string;
  truncated: boolean;
  size_bytes: number;
}

/** One log file the game wrote for an instance (see
 * `list_instance_logs`). Mirrors `InstanceLogDto` in
 * `apps/desktop/src/commands/dto.rs` (api_version 1). */
export interface InstanceLogDto {
  api_version: number;
  name: string;
  size_bytes: number;
  /** RFC 3339 timestamp of the last modification. */
  modified_at: string;
  /** `"game"` (`<game-dir>/logs/`) or `"crash-report"`
   * (`<game-dir>/crash-reports/`). */
  source: "game" | "crash-report";
}

/** Payload of the `game-log` Tauri event. */
export interface GameLogEvent {
  event: "game-log";
  instance_id: string;
  job_id?: string | null;
  stream: string;
  line: string;
  timestamp: string;
}

/** Payload of the `game-exited` Tauri event. */
export interface GameExitedEvent {
  event: "game-exited";
  instance_id: string;
  job_id?: string | null;
  /** `null` when the process was terminated by a signal. */
  exit_code?: number | null;
  timestamp: string;
}

/** An account (Microsoft or offline). Never carries a token. */
export interface AccountDto {
  api_version: number;
  id: string;
  minecraft_uuid: string;
  minecraft_name: string;
  /** `"microsoft"` for Microsoft accounts, `"offline"` for offline accounts. */
  account_type: string;
  skin_url?: string | null;
  /** `active` | `refresh_failed` */
  status: string;
  is_default: boolean;
  created_at: string;
  updated_at: string;
  last_refreshed_at?: string | null;
}

/** What `begin_account_login` returns: the authorization URL. */
export interface LoginStartDto {
  api_version: number;
  auth_url: string;
}

/** What `begin_device_code_login` returns: the public part of the device-code answer. */
export interface DeviceCodeStartDto {
  api_version: number;
  /** Short code the user types at microsoft.com/link. */
  user_code: string;
  verification_uri: string;
  /** Verification URL with the code pre-filled. */
  verification_uri_complete: string;
  /** Lifetime of the code, in seconds (usually 900). */
  expires_in: number;
  /** How often the launcher polls, in seconds (usually 5). */
  interval: number;
}

/**
 * Navigation pages — the mockup's Portuguese sidebar. There is no
 * separate Dashboard page: Biblioteca is the home screen (hero +
 * instances + featured modpacks), as in the mockup.
 */
export type Page =
  | "library"
  | "modpacks"
  | "mods"
  | "downloads"
  | "accounts"
  | "logs"
  | "settings"
  | "about";

/** IPC DTOs — Fase 6, Modpacks (mirror apps/desktop/src/commands/dto.rs). */

/** One modpack in a search result. */
export interface ModpackSummaryDto {
  api_version: number;
  /** `modrinth` | `curseforge` */
  provider: string;
  project_id: string;
  slug?: string | null;
  name: string;
  summary?: string | null;
  icon_url?: string | null;
  downloads?: number | null;
  game_versions: string[];
  loaders: string[];
}

/** One downloadable file of a modpack version (the pack archive). */
export interface ModpackFileDto {
  path: string;
  url?: string | null;
  sha1?: string | null;
  size?: number | null;
}

/** One version of a modpack on a provider. */
export interface ModpackVersionDto {
  api_version: number;
  provider: string;
  project_id: string;
  version_id: string;
  version_number: string;
  name?: string | null;
  game_versions: string[];
  loaders: string[];
  files: ModpackFileDto[];
}

/** Whether a provider is usable right now. */
export interface ProviderStatusDto {
  api_version: number;
  provider: string;
  configured: boolean;
  reason?: string | null;
}

/** One file that could not be resolved at import time. */
export interface UnavailableFileDto {
  description: string;
  reason: string;
  required: boolean;
}

/** The import record of an instance (`<instance>/modpack.json`). */
export interface ModpackRecordDto {
  api_version: number;
  provider?: string | null;
  format: string;
  project_id?: string | null;
  version_id?: string | null;
  name: string;
  version?: string | null;
  game_version: string;
  loader_type?: string | null;
  loader_version?: string | null;
  files: ModpackFileDto[];
  unavailable: UnavailableFileDto[];
}

/** What `export_modpack` produced. */
export interface ExportModpackDto {
  api_version: number;
  path: string;
  skipped: string[];
}

/** What `generate_modpack_share_code` produced: the code, the
 * `stratus://` link, how many files the code carries, files that
 * could not be represented in a code, and the warnings the UI
 * must show (the code never includes overrides). */
export interface ShareCodeDto {
  api_version: number;
  code: string;
  link: string;
  file_count: number;
  skipped: string[];
  warnings: string[];
  overrides_count: number;
}

export type ImportModpackSource =
  | { type: "zip"; zip_path: string }
  | {
      type: "provider";
      provider: string;
      project_id: string;
      version_id: string;
    };

export interface ImportModpackInput {
  source: ImportModpackSource;
  name?: string | null;
}

export interface SearchModpacksFilters {
  query: string;
  game_version?: string | null;
  loader?: string | null;
  limit?: number | null;
  offset?: number | null;
}

/**
 * Mods de provedores: os DTOs são os mesmos da busca de
 * modpacks (mesmos endpoints e formatos) — os aliases deixam
 * a intenção clara no código da página de Mods.
 */
export type ModSearchResultDto = ModpackSummaryDto;
export type ModVersionDto = ModpackVersionDto;

/** IPC DTOs — Fase 7, Gestão avançada (mirror apps/desktop/src/commands/dto.rs). */

/** One installed mod. */
export interface ModDto {
  api_version: number;
  file_name: string;
  name: string;
  version?: string | null;
  authors: string[];
  description?: string | null;
  /** `fabric` | `quilt` | `forge` | `none` */
  source: string;
  enabled: boolean;
  size_bytes: number;
}

/** One installed mod and its update state (see `check_mod_updates`).
 * `status` is `up_to_date` | `update_available` | `unknown`;
 * `unknown` means the origin could not be established (with a
 * `reason`) and no update is offered — never a guessed update. */
export interface ModUpdateDto {
  api_version: number;
  file_name: string;
  name: string;
  status: string;
  provider?: string | null;
  project_id?: string | null;
  latest_version_id?: string | null;
  latest_version_number?: string | null;
  reason?: string | null;
}

/** One resource pack. */
export interface ResourcePackDto {
  api_version: number;
  file_name: string;
  name: string;
  description?: string | null;
  /** `zip` | `folder` */
  kind: string;
  enabled: boolean;
  size_bytes: number;
}

/** One shader pack. */
export interface ShaderDto {
  api_version: number;
  file_name: string;
  name: string;
  /** `zip` | `folder` */
  kind: string;
  enabled: boolean;
  size_bytes: number;
}

/** One world. */
export interface WorldDto {
  api_version: number;
  file_name: string;
  name: string;
  has_level_dat: boolean;
  size_bytes: number;
  last_modified?: string | null;
}

/** Which user-data directories a backup includes. */
export interface BackupSelection {
  saves: boolean;
  mods: boolean;
  resource_packs: boolean;
  shaders: boolean;
  config: boolean;
  options: boolean;
}

/** What `backup_instance` / `export_diagnostics` produced. */
export interface FileOutputDto {
  api_version: number;
  path: string;
}

/** Global launcher configuration (see `get_config` /
 * `update_config`). Mirrors `AppConfigDto` in
 * `apps/desktop/src/commands/dto.rs` (api_version 1). */
export interface AppConfigDto {
  api_version: number;
  schema_version: number;
  language: string;
  /** `dark` | `light` | `system` */
  theme: string;
  data_root?: string | null;
  instances_root?: string | null;
  memory_min_mb: number;
  memory_max_mb: number;
  default_java_executable?: string | null;
  concurrent_downloads: number;
  speed_limit_kbps?: number | null;
  microsoft_client_id?: string | null;
  curseforge_api_key?: string | null;
}

/** Data-root state for the Settings page (see `get_data_root_info`). */
export interface DataRootInfoDto {
  api_version: number;
  /** The root this running session actually uses. */
  current_root: string;
  /** The root configured for the next restart (null = system default). */
  configured_root?: string | null;
  /** The OS default root (what "back to default" means). */
  default_root: string;
  /** True when `STRATUS_DATA_DIR` is set: the env wins, picker disabled. */
  env_override: boolean;
  /** Set when the configured root could not be used this session. */
  warning?: string | null;
  /** The instances root when set separately. */
  instances_root?: string | null;
}

/** Result of validating a candidate data root (no changes made). */
export interface DataRootInspectionDto {
  api_version: number;
  /** `empty` | `adopt` | `refused`. */
  kind: string;
  reason?: string | null;
  /** Instances found at the destination (adopt only). */
  instance_count: number;
  files: number;
  bytes: number;
  instances_root_separate?: string | null;
}

/** Result of `change_data_root`. */
export interface DataRootChangeDto {
  api_version: number;
  new_root: string;
  old_root: string;
  /** `move` | `fresh` | `adopt`. */
  mode: string;
  files_copied: number;
  bytes_copied: number;
  skipped_symlinks: number;
  needs_restart: boolean;
}

/** Partial update for `update_config`: only the fields present
 * change. `speed_limit_kbps: null` clears the limit; empty
 * strings clear `microsoft_client_id`, `curseforge_api_key`
 * and `default_java_executable`. */
export interface UpdateAppConfigRequest {
  language?: string | null;
  theme?: string | null;
  memory_min_mb?: number | null;
  memory_max_mb?: number | null;
  default_java_executable?: string | null;
  concurrent_downloads?: number | null;
  speed_limit_kbps?: number | null;
  microsoft_client_id?: string | null;
  curseforge_api_key?: string | null;
}

/** One Mojang Java runtime downloaded by Stratus into
 * `<data-root>/java/<component>/<version>/`. */
export interface JavaRuntimeDto {
  api_version: number;
  /** e.g. `java-runtime-gamma`. */
  component: string;
  /** e.g. `17.0.2`. */
  version: string;
  version_major?: number | null;
  released: string;
  path: string;
  java_executable: string;
}
