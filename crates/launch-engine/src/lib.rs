//! Build the Java command line for Minecraft and run the game.
//!
//! This crate is pure domain + process plumbing: it does not know
//! about Tauri, the frontend, or how instances are stored. Given a
//! parsed version JSON, an instance and a Java executable it builds
//! the exact command the official launcher would build from the
//! same public metadata (docs/05):
//!
//! - classpath: the client JAR plus the platform's library artifacts
//!   in version-JSON order (via `library-resolver`) — except for
//!   Forge/NeoForge launches, where the Vanilla client JAR is left
//!   out (see [`build_launch_command`]);
//! - JVM arguments: the version's rule-guarded JVM arguments with
//!   `${placeholders}` substituted, plus `-Xms`/`-Xmx` from the
//!   instance and the instance's custom JVM arguments, plus
//!   `-Djava.library.path=<natives>` when neither the metadata
//!   nor the instance sets it (legacy versions carry no
//!   `arguments`, so without this the game never finds its
//!   natives), plus `-cp <classpath>` when neither the metadata
//!   nor the instance passes a classpath (legacy versions carry
//!   no `arguments`, so without this the JVM never finds the
//!   main class);
//! - game arguments: the version's game arguments with
//!   authentication and directory placeholders substituted, plus
//!   the instance's custom game arguments and `--width`/`--height`
//!   when a resolution is set.
//!
//! The command is built with `std::process`/`tokio::process`
//! argument vectors, never by concatenating a shell string, so no
//! quoting is ever needed and no argument can be reinterpreted by a
//! shell.
//!
//! Authentication (Phase 4) is not implemented yet. Until then,
//! launches use an **offline session** (`AuthInfo::offline`): the
//! player name defaults to `Player`, the UUID is the standard
//! offline UUID (MD5 of `OfflinePlayer:<name>`, the same
//! construction the vanilla server uses for offline-mode players),
//! and the access token is the literal `"0"`. No Microsoft token
//! is invented or implied: the UI must say the session is offline,
//! and servers that require authentication will refuse it. Phase 4
//! replaces the `AuthInfo` with a real Microsoft session.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use chrono::{DateTime, Utc};
use launcher_core::{Instance, LoaderType, Platform, ServerAddress};
use library_resolver::resolve_libraries;
use metadata_parser::{VersionJson, expand_arguments};
use serde::{Deserialize, Serialize};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, RefreshKind, System};
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{Mutex, mpsc};
use tracing::{debug, info, warn};
use uuid::Uuid;

/// Re-attach to a game that outlived the launcher.
pub mod attach;

pub use attach::{AttachExpectation, attach_game, process_start_time};

/// Errors from building a launch command or running the game.
#[derive(Debug, Error)]
pub enum LaunchError {
    #[error("cannot launch: {0}")]
    Validation(String),

    #[error("I/O error: {0}")]
    Io(String),

    #[error("the game process is not running")]
    NotRunning,
}

impl From<std::io::Error> for LaunchError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err.to_string())
    }
}

pub type Result<T> = std::result::Result<T, LaunchError>;

/// Maximum game log lines kept in a handle's in-memory buffer.
pub const MAX_LOG_LINES: usize = 1000;

/// How often the game monitor samples the process RSS while the
/// game runs (5 s). The peak feeds the per-instance memory
/// measurement; sampling is cheap (one sysinfo refresh of a
/// single PID) and the interval is coarse on purpose — the peak
/// only needs to be approximately right.
pub const MEMORY_SAMPLE_INTERVAL_SECS: u64 = 5;

/// Player name used for offline sessions (Phase 3). The UI shows
/// this session as offline; it is not a Microsoft account.
pub const OFFLINE_PLAYER_NAME: &str = "Player";

/// Authentication/session information substituted into the game's
/// arguments. Phase 3 only constructs the offline variant; Phase 4
/// will construct the Microsoft variant from a real account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthInfo {
    pub player_name: String,
    pub uuid: Uuid,
    /// Access token. `"0"` for offline sessions; a real token only
    /// ever comes from the Phase 4 auth flow.
    pub access_token: String,
    /// `legacy` for offline sessions, `msa` for Microsoft accounts.
    pub user_type: String,
}

impl AuthInfo {
    /// A Microsoft session for `player_name` / `uuid` with a real
    /// Minecraft access token (Phase 4). `user_type` is `msa`.
    pub fn microsoft(
        player_name: impl Into<String>,
        uuid: Uuid,
        access_token: impl Into<String>,
    ) -> Self {
        Self {
            player_name: player_name.into(),
            uuid,
            access_token: access_token.into(),
            user_type: "msa".to_string(),
        }
    }

    /// An offline session for `player_name`: deterministic offline
    /// UUID, token `"0"`, user type `legacy`. Honest about being
    /// offline — see the module docs.
    pub fn offline(player_name: impl Into<String>) -> Self {
        let player_name = player_name.into();
        Self {
            uuid: offline_uuid(&player_name),
            player_name,
            access_token: "0".to_string(),
            user_type: "legacy".to_string(),
        }
    }
}

/// The standard offline UUID: MD5 of `OfflinePlayer:<name>`, with
/// the version (3) and variant bits set — the same construction the
/// vanilla server uses for offline-mode players, so single-player
/// data is keyed consistently.
pub fn offline_uuid(player_name: &str) -> Uuid {
    let digest = md5::compute(format!("OfflinePlayer:{player_name}").as_bytes());
    let mut bytes = digest.0;
    bytes[6] = (bytes[6] & 0x0f) | 0x30;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes)
}

/// Which stream a game log line came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogStream {
    Stdout,
    Stderr,
}

impl LogStream {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Stdout => "stdout",
            Self::Stderr => "stderr",
        }
    }
}

/// One line of game output, as captured in real time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameLogLine {
    pub stream: LogStream,
    pub line: String,
    pub timestamp: DateTime<Utc>,
}

/// Events the monitor task reports for a running game.
#[derive(Debug, Clone)]
pub enum GameEvent {
    Log(GameLogLine),
    Exited {
        /// `None` when the process was terminated by a signal.
        code: Option<i32>,
        stopped_by_user: bool,
    },
}

/// Everything needed to build a launch command. Paths are absolute.
#[derive(Debug, Clone)]
pub struct LaunchRequest<'a> {
    pub java_executable: &'a Path,
    pub version: &'a VersionJson,
    pub instance: &'a Instance,
    /// `<game>/.minecraft/versions/<id>/<id>.jar`. The game JAR for
    /// Vanilla, Fabric and Quilt launches — but NOT for Forge/
    /// NeoForge launches: there the Forge-patched client JAR is
    /// the game JAR (FML locates it by its marker file) and this
    /// Vanilla JAR is left off the launch classpath, or the JPMS
    /// module layer sees the game classes twice (see
    /// [`build_launch_command`]).
    pub client_jar: &'a Path,
    /// `<game>/.minecraft/libraries`.
    pub libraries_root: &'a Path,
    /// `<game>/.minecraft/assets`.
    pub assets_root: &'a Path,
    /// `<game>/.minecraft/versions/<id>/<id>-natives`.
    pub natives_dir: &'a Path,
    /// The instance's `.minecraft` directory (the game's working
    /// directory and `game_directory` placeholder).
    pub game_dir: &'a Path,
    pub auth: &'a AuthInfo,
    pub platform: Platform,
    /// Direct-connect target for a quick join (the server the
    /// user picked in the UI). Appended AFTER the instance's own
    /// game arguments, so it wins if the instance also carries a
    /// `--server` argument. `None` launches normally. 1.20+
    /// versions receive `--quickPlayMultiplayer <host:port>`;
    /// older versions receive `--server <host> --port <port>`
    /// (see `version_supports_quick_play_multiplayer`).
    pub quick_join: Option<&'a ServerAddress>,
}

/// The built command: executable + argument vector + working
/// directory. Never rendered as a shell string.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchCommand {
    pub executable: PathBuf,
    pub args: Vec<String>,
    pub working_dir: PathBuf,
}

fn path_separator() -> &'static str {
    if cfg!(target_os = "windows") {
        ";"
    } else {
        ":"
    }
}

/// The `javaw.exe` sitting next to a `java.exe`, if the given
/// executable is a `java.exe` (case-insensitive). `None` for any
/// other name — an already-`javaw.exe` path, a custom launcher
/// name, or a bare `java` without extension.
fn javaw_sibling(executable: &Path) -> Option<PathBuf> {
    let name = executable.file_name()?.to_str()?;
    if !name.eq_ignore_ascii_case("java.exe") {
        return None;
    }
    Some(executable.with_file_name("javaw.exe"))
}

/// Prefer the `javaw.exe` sibling of the selected `java.exe` on
/// Windows, when it exists. `javaw` runs the same JVM without
/// creating a console window; stdout/stderr keep flowing through
/// the pipes, so live log capture is unaffected. Falls back to the
/// given executable when there is no sibling (or off Windows,
/// where the distinction does not exist).
fn prefer_javaw(executable: &Path) -> PathBuf {
    if !cfg!(windows) {
        return executable.to_path_buf();
    }
    match javaw_sibling(executable) {
        Some(candidate) if candidate.is_file() => candidate,
        _ => executable.to_path_buf(),
    }
}

/// The classic LaunchWrapper main class — the main class of
/// every Forge profile for Minecraft pre-1.13. Those versions
/// launch straight through LaunchWrapper with `--tweakClass`
/// (see `loader-manager`'s `meta.rs`); the ForgeWrapper is a
/// modern (1.13+) invention. Defined here instead of imported:
/// `launch-engine` does not depend on `loader-manager`.
const LAUNCHWRAPPER_MAIN_CLASS: &str = "net.minecraft.launchwrapper.Launch";

/// `true` when the instance launches through Forge/NeoForge
/// (ForgeWrapper or a hand-installed Forge profile). The loader
/// kind on the instance is the signal — not the merged version's
/// main class, which is `BootstrapLauncher` for a hand-installed
/// Forge profile and would be missed by a main-class check (see
/// `expected_main_classes` in instance-manager).
fn launches_through_forge(instance: &Instance) -> bool {
    matches!(
        instance.loader.as_ref().map(|loader| loader.kind),
        Some(LoaderType::Forge | LoaderType::NeoForge)
    )
}

/// Does this version's metadata declare quick-play multiplayer
/// (`--quickPlayMultiplayer`, 1.20+)? Mojang replaced the old
/// `--server`/`--port` arguments with quick play in 1.20: the
/// version JSON carries a game-argument rule guarded by the
/// `is_quick_play_multiplayer` feature, and the client no longer
/// honours `--server`/`--port`. The rule itself is never emitted
/// by `expand_arguments` (feature-guarded rules never apply in
/// Stratus), so this only answers "does the version know quick
/// play" for the quick-join branch above.
fn version_supports_quick_play_multiplayer(version: &VersionJson) -> bool {
    let Some(arguments) = &version.arguments else {
        return false;
    };
    arguments.game.iter().any(|arg| match arg {
        metadata_parser::ArgumentValue::Ruled { rules, .. } => rules.iter().any(|rule| {
            rule.features.as_ref().is_some_and(|features| {
                features
                    .get("is_quick_play_multiplayer")
                    .copied()
                    .unwrap_or(false)
            })
        }),
        metadata_parser::ArgumentValue::Plain(_) => false,
    })
}

/// `true` when `arg` sets the native library path
/// (`-Djava.library.path=<dir>`; the bare form without `=`
/// counts too, so a second flag is never appended next to it).
fn is_library_path_arg(arg: &str) -> bool {
    arg == "-Djava.library.path" || arg.starts_with("-Djava.library.path=")
}

/// `true` when `arg` selects the classpath. The JVM accepts
/// three spellings (`-cp`, `-classpath`, `--class-path` — the
/// same three the blocklist in `launcher-core` knows); any of
/// them counts, so a fallback `-cp` is never appended next to
/// an existing classpath selector, where the later one would
/// silently win and discard the earlier classpath.
fn is_classpath_arg(arg: &str) -> bool {
    matches!(arg, "-cp" | "-classpath" | "--class-path")
}

/// The absolute paths the launch classpath is built from:
/// the client JAR first, then the platform's library artifacts
/// in version-JSON order — except for Forge/NeoForge launches,
/// where the Vanilla client JAR is left out entirely, **unless
/// the launch goes through the classic LaunchWrapper** (Forge
/// pre-1.13): LaunchWrapper loads the game classes from the
/// client JAR, so it stays on the classpath there — the
/// duplicate-module problem below does not apply (no JPMS
/// modules before Java 9).
///
/// Why: Forge/NeoForge launch through the ForgeWrapper, and
/// FML registers the Forge-patched client JAR as the `minecraft`
/// module of the game layer (it locates it by the
/// `.forge_patched_minecraft` marker). BootstrapLauncher also
/// turns every non-ignored classpath JAR into a module of the
/// `MC-BOOTSTRAP` layer, and the Vanilla client JAR
/// (`<mc>.jar`, e.g. `1.20.1.jar`) matches nothing in the
/// ignore list — the list only covers the Maven-path name
/// (`minecraft-<mc>-client.jar`), the layout Prism uses. The
/// Vanilla JAR has no `Automatic-Module-Name` and no
/// `module-info.class`, so JPMS derives the automatic module
/// name `_1._20._1` from its file name. The game classes then
/// exist in two modules at once, and the first mod that reads
/// a `net.minecraft.*` package fails the launch with
/// `ResolutionException: Modules minecraft and _1._20._1 export
/// package ...`. The Vanilla JAR is still the installer's
/// input (the Maven-path copy under `libraries/`), it is only
/// kept off the launch classpath here. Vanilla, Fabric and
/// Quilt keep it: for them it IS the game JAR.
///
/// Shared by `build_launch_command` and `missing_launch_file`
/// so the pre-launch check covers exactly the files the launch
/// is about to use — the two can never drift apart.
fn launch_classpath_entries(
    version: &VersionJson,
    instance: &Instance,
    client_jar: &Path,
    libraries_root: &Path,
    platform: Platform,
) -> Vec<PathBuf> {
    let resolved = resolve_libraries(version, platform);
    let mut entries: Vec<PathBuf> = Vec::new();
    // Legacy Forge launches through LaunchWrapper, which loads
    // the game classes from the Vanilla client JAR — it stays
    // on the classpath. Modern Forge/NeoForge launch through
    // the ForgeWrapper/BootstrapLauncher and the Vanilla JAR is
    // left out (JPMS duplicate-module problem, see above).
    if !launches_through_forge(instance) || version.main_class == LAUNCHWRAPPER_MAIN_CLASS {
        entries.push(client_jar.to_path_buf());
    }
    for entry in &resolved.classpath {
        entries.push(libraries_root.join(entry));
    }
    entries
}

/// The first launch file missing from disk, if any: the client
/// JAR (unless the launch goes through Forge/NeoForge, which
/// uses the Forge-patched client instead) or a resolved library
/// artifact. Existence only — hashes were already validated at
/// install time. `None` means every file the launch is about
/// to use is present.
///
/// Deliberately NOT checked here: the natives directory. A
/// version with no native libraries for the platform has no
/// natives directory at all, so requiring one would falsely
/// block it; a missing natives directory for a version that
/// has natives fails later inside the game (LWJGL error), not
/// with a misleading "file missing" here.
pub fn missing_launch_file(
    version: &VersionJson,
    instance: &Instance,
    client_jar: &Path,
    libraries_root: &Path,
    platform: Platform,
) -> Option<PathBuf> {
    launch_classpath_entries(version, instance, client_jar, libraries_root, platform)
        .into_iter()
        .find(|entry| !entry.is_file())
}

/// Build the full Java command for a launch. Pure and testable:
/// no process is started here.
pub fn build_launch_command(request: &LaunchRequest<'_>) -> Result<LaunchCommand> {
    let version = request.version;
    let instance = request.instance;
    if version.main_class.trim().is_empty() {
        return Err(LaunchError::Validation(
            "version metadata has no mainClass".to_string(),
        ));
    }
    if !request.java_executable.is_file() {
        return Err(LaunchError::Validation(format!(
            "Java executable does not exist: {}",
            request.java_executable.display()
        )));
    }

    // Classpath: client JAR first, then the platform's library
    // artifacts in version-JSON order (see
    // `launch_classpath_entries` for why Forge/NeoForge launches
    // leave the Vanilla client JAR out).
    let classpath = launch_classpath_entries(
        version,
        instance,
        request.client_jar,
        request.libraries_root,
        request.platform,
    )
    .iter()
    .map(|entry| entry.to_string_lossy().to_string())
    .collect::<Vec<_>>()
    .join(path_separator());

    // JVM arguments from the metadata, with placeholders
    // substituted, then memory, then the instance's custom args.
    let mut jvm_vars: HashMap<String, String> = HashMap::new();
    jvm_vars.insert(
        "natives_directory".to_string(),
        request.natives_dir.to_string_lossy().to_string(),
    );
    jvm_vars.insert("launcher_name".to_string(), "Stratus".to_string());
    jvm_vars.insert(
        "launcher_version".to_string(),
        env!("CARGO_PKG_VERSION").to_string(),
    );
    jvm_vars.insert("classpath".to_string(), classpath.clone());
    // Phase 5: loader profiles (Forge/NeoForge) use these in their
    // JVM arguments (`-DlibraryDirectory=${library_directory}`,
    // `${classpath_separator}`, `${version_name}` in `-DignoreList`).
    // Vanilla metadata never references them, so adding them is
    // backwards compatible.
    jvm_vars.insert("version_name".to_string(), version.id.clone());
    jvm_vars.insert(
        "library_directory".to_string(),
        request.libraries_root.to_string_lossy().to_string(),
    );
    jvm_vars.insert(
        "classpath_separator".to_string(),
        path_separator().to_string(),
    );
    let mut args: Vec<String> = vec![
        format!("-Xms{}M", instance.memory_min_mb),
        format!("-Xmx{}M", instance.memory_max_mb),
    ];
    if let Some(arguments) = &version.arguments {
        args.extend(expand_arguments(
            &arguments.jvm,
            request.platform,
            &jvm_vars,
        ));
    }
    args.extend(instance_arguments(
        &instance.jvm_arguments,
        instance.custom_args_trusted,
        "jvm",
    ));

    // Legacy versions (pre-1.13) carry no `arguments` at all —
    // only `minecraftArguments` — so nothing in their metadata
    // sets `-Djava.library.path`, and the game cannot find its
    // natives (`UnsatisfiedLinkError: no lwjgl in
    // java.library.path`, exit code 1 right after launch). The
    // natives ARE extracted at install time; they just never
    // reach the command line. Modern versions declare the flag
    // themselves in `arguments.jvm` (and loader profiles may
    // too), so only add it when no JVM argument already provides
    // it — never duplicated. The flag is blocklisted for
    // instance arguments, so a trusted user value is the only
    // other source, and it stands as-is.
    if !args.iter().any(|a| is_library_path_arg(a)) {
        args.push(format!(
            "-Djava.library.path={}",
            request.natives_dir.to_string_lossy()
        ));
    }

    // Legacy versions (pre-1.13) carry no `arguments` at all, so
    // nothing in their metadata passes the classpath to the JVM:
    // modern version JSON ends `arguments.jvm` with `-cp`
    // `${classpath}`, but a legacy version has no such entry and
    // the launch would start with no classpath at all — the JVM
    // cannot find the main class (`Could not find or load main
    // class net.minecraft.client.main.Main`, exit code 1 right
    // after launch). The classpath is already built above
    // (client JAR + resolved libraries), so pass it explicitly
    // when no JVM argument already does — never duplicated. `-cp`
    // (and its synonyms) is blocklisted for untrusted instance
    // arguments, so an existing one can only come from the
    // metadata, a loader profile, or a trusted user value, and it
    // stands as-is.
    if !args.iter().any(|a| is_classpath_arg(a)) {
        args.push("-cp".to_string());
        args.push(classpath.clone());
    }

    // Main class.
    args.push(version.main_class.clone());

    // Game arguments from the metadata, with placeholders
    // substituted, then the instance's custom args, then the
    // resolution flags.
    let mut game_vars: HashMap<String, String> = HashMap::new();
    game_vars.insert(
        "auth_player_name".to_string(),
        request.auth.player_name.clone(),
    );
    game_vars.insert("version_name".to_string(), version.id.clone());
    game_vars.insert(
        "game_directory".to_string(),
        request.game_dir.to_string_lossy().to_string(),
    );
    game_vars.insert(
        "assets_root".to_string(),
        request.assets_root.to_string_lossy().to_string(),
    );
    game_vars.insert(
        "assets_index_name".to_string(),
        version
            .assets
            .clone()
            .or_else(|| version.asset_index.as_ref().map(|i| i.id.clone()))
            .unwrap_or_default(),
    );
    game_vars.insert("auth_uuid".to_string(), request.auth.uuid.to_string());
    game_vars.insert(
        "auth_access_token".to_string(),
        request.auth.access_token.clone(),
    );
    game_vars.insert("user_type".to_string(), request.auth.user_type.clone());
    game_vars.insert("user_properties".to_string(), "{}".to_string());
    game_vars.insert("version_type".to_string(), version.version_type.clone());
    if let Some(resolution) = &instance.resolution {
        game_vars.insert("resolution_width".to_string(), resolution.width.to_string());
        game_vars.insert(
            "resolution_height".to_string(),
            resolution.height.to_string(),
        );
    }
    let mut game_args: Vec<String> = Vec::new();
    match &version.arguments {
        Some(arguments) => {
            game_args.extend(expand_arguments(
                &arguments.game,
                request.platform,
                &game_vars,
            ));
        }
        None => {
            // Legacy single-string game arguments.
            if let Some(raw) = &version.minecraft_arguments {
                for token in raw.split_whitespace() {
                    game_args.push(substitute(token, &game_vars));
                }
            }
        }
    }
    game_args.extend(instance_arguments(
        &instance.game_arguments,
        instance.custom_args_trusted,
        "game",
    ));
    // Classic Forge (pre-1.13) launches through LaunchWrapper:
    // each tweak class from the loader profile goes on the game
    // arguments as `--tweakClass <class>`. The tweakers travel
    // in `version.tweakers` (merged from the loader profile by
    // `merge_into_version`); modern versions never carry them,
    // so this is a no-op for Vanilla and modern loaders. They
    // go after the version's own game arguments and the
    // instance's game arguments, before the resolution flags —
    // the same position the official installer used. A tweak
    // class the instance already passes is not repeated.
    if version.main_class == LAUNCHWRAPPER_MAIN_CLASS {
        for tweaker in &version.tweakers {
            let already_present = game_args
                .windows(2)
                .any(|pair| pair[0] == "--tweakClass" && pair[1] == *tweaker);
            if !already_present {
                game_args.push("--tweakClass".to_string());
                game_args.push(tweaker.clone());
            }
        }
    }
    if let Some(resolution) = &instance.resolution {
        game_args.push("--width".to_string());
        game_args.push(resolution.width.to_string());
        game_args.push("--height".to_string());
        game_args.push(resolution.height.to_string());
    }
    // Quick join: direct-connect to the chosen server. Appended
    // last so it wins over any `--server` in the instance's own
    // game arguments. How the target is passed depends on the
    // version: 1.20+ dropped `--server`/`--port` in favour of
    // quick play, so those versions get `--quickPlayMultiplayer
    // <host:port>`; older versions keep `--server <host> --port
    // <port>`. This mirrors PrismLauncher
    // (`MinecraftInstance::processMinecraftArgs`): quick play
    // when the profile has `feature:is_quick_play_multiplayer`,
    // the legacy pair otherwise.
    if let Some(server) = request.quick_join {
        if version_supports_quick_play_multiplayer(version) {
            game_args.push("--quickPlayMultiplayer".to_string());
            game_args.push(server.to_address_string());
        } else {
            game_args.push("--server".to_string());
            game_args.push(server.host.clone());
            game_args.push("--port".to_string());
            game_args.push(server.port.to_string());
        }
    }
    args.extend(game_args);

    // On Windows, run the game with `javaw.exe` (same directory
    // as the selected `java.exe`) when it exists, so no console
    // window stays open while the game runs. Falls back to
    // `java.exe` when there is no `javaw.exe` next to it.
    let executable = prefer_javaw(request.java_executable);

    debug!(
        java = %executable.display(),
        main_class = %version.main_class,
        args = args.len(),
        "built launch command"
    );
    Ok(LaunchCommand {
        executable,
        args,
        working_dir: request.game_dir.to_path_buf(),
    })
}

fn substitute(text: &str, vars: &HashMap<String, String>) -> String {
    let mut out = text.to_string();
    for (key, value) in vars {
        out = out.replace(&format!("${{{key}}}"), value);
    }
    out
}

/// The instance's own arguments, sanitized when they come from
/// an untrusted origin (S-2, defence in depth — the same
/// sanitization already runs at restore/load time, but the
/// launch command is the last place where a dangerous argument
/// could reach the JVM, so it is enforced here too). Trusted
/// arguments (typed by the user in the UI) pass through
/// untouched. Version-metadata arguments never go through this
/// helper.
fn instance_arguments(args: &[String], trusted: bool, what: &str) -> Vec<String> {
    if trusted {
        return args.to_vec();
    }
    let (kept, dropped) = launcher_core::instance::sanitize_launch_arguments(args);
    if !dropped.is_empty() {
        warn!(
            what = what,
            dropped = ?dropped,
            "dropping dangerous launch arguments from untrusted instance data"
        );
    }
    kept
}

/// A running (or finished) game process.
///
/// The monitor task owns the child process and reports through the
/// `on_event` callback given to [`launch`]; this handle is the
/// control surface: stop the game, read its exit code and read the
/// buffered log lines.
#[derive(Debug)]
pub struct GameHandle {
    pub pid: Option<u32>,
    stop_tx: mpsc::Sender<()>,
    finished: Arc<AtomicBool>,
    exit_code: Arc<Mutex<Option<i32>>>,
    stopped_by_user: Arc<AtomicBool>,
    logs: Arc<Mutex<VecDeque<GameLogLine>>>,
    /// Peak RSS (MiB) observed by the monitor while the game
    /// ran. Read after exit; 0 means nothing was sampled (the
    /// game exited before the first 5 s tick, or sampling
    /// failed) — never presented as a measurement.
    peak_memory_mb: Arc<Mutex<u64>>,
}

impl GameHandle {
    /// Ask the game to stop. On Unix this sends SIGTERM and waits
    /// up to 5 s before SIGKILL; on other platforms the process is
    /// killed. Returns `Ok` when the stop was requested or the game
    /// had already exited.
    pub async fn stop(&self) -> Result<()> {
        if self.finished.load(Ordering::SeqCst) {
            return Ok(());
        }
        self.stopped_by_user.store(true, Ordering::SeqCst);
        // The monitor task may already be gone (game exited
        // between the check and the send); that is also a success.
        let _ = self.stop_tx.send(()).await;
        Ok(())
    }

    /// `true` while the process has not exited yet.
    pub async fn is_running(&self) -> bool {
        !self.finished.load(Ordering::SeqCst)
    }

    /// Exit code once the process has ended; `None` while running
    /// or when terminated by a signal.
    pub async fn exit_code(&self) -> Option<i32> {
        *self.exit_code.lock().await
    }

    /// Whether the user asked for the stop (as opposed to the game
    /// exiting on its own).
    pub fn stopped_by_user(&self) -> bool {
        self.stopped_by_user.load(Ordering::SeqCst)
    }

    /// Buffered log lines, oldest first (capped at
    /// [`MAX_LOG_LINES`]).
    pub async fn logs(&self) -> Vec<GameLogLine> {
        self.logs.lock().await.iter().cloned().collect()
    }

    /// Peak RSS (MiB) the monitor sampled while the game ran.
    /// `0` means nothing was sampled yet.
    pub async fn peak_memory_mb(&self) -> u64 {
        *self.peak_memory_mb.lock().await
    }
}

/// Start the game described by `command`.
///
/// Spawns the process with stdout/stderr piped, forwards every
/// line (as it arrives) to `on_event` and into the handle's log
/// buffer, and reports the exit through `on_event` too. The
/// returned handle stays usable after the game exits (exit code and
/// logs remain readable).
///
/// The process is tracked by its PID/handle only — it is never
/// found by name (docs/05).
pub async fn launch(
    command: &LaunchCommand,
    on_event: Arc<dyn Fn(GameEvent) + Send + Sync>,
) -> Result<Arc<GameHandle>> {
    let mut cmd = Command::new(&command.executable);
    cmd.args(&command.args)
        .current_dir(&command.working_dir)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    // No console window on Windows: the game runs for hours and
    // its logs already flow through the pipes.
    #[cfg(windows)]
    cmd.creation_flags(launcher_core::process::CREATE_NO_WINDOW);
    let mut child: Child = cmd.spawn().map_err(|e| {
        LaunchError::Io(format!(
            "could not start {}: {e}",
            command.executable.display()
        ))
    })?;
    let pid = child.id();
    info!(pid = ?pid, java = %command.executable.display(), "game process started");

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let (log_tx, log_rx) = mpsc::channel::<GameLogLine>(256);
    let (stop_tx, stop_rx) = mpsc::channel::<()>(1);
    let finished = Arc::new(AtomicBool::new(false));
    let exit_code = Arc::new(Mutex::new(None));
    let stopped_by_user = Arc::new(AtomicBool::new(false));
    let logs = Arc::new(Mutex::new(VecDeque::new()));
    let peak_memory_mb = Arc::new(Mutex::new(0u64));

    if let Some(stdout) = stdout {
        spawn_reader_any(stdout, LogStream::Stdout, log_tx.clone());
    }
    if let Some(stderr) = stderr {
        spawn_reader_any(stderr, LogStream::Stderr, log_tx);
    }

    let handle = Arc::new(GameHandle {
        pid,
        stop_tx,
        finished: Arc::clone(&finished),
        exit_code: Arc::clone(&exit_code),
        stopped_by_user: Arc::clone(&stopped_by_user),
        logs: Arc::clone(&logs),
        peak_memory_mb: Arc::clone(&peak_memory_mb),
    });
    let monitor_events = Arc::clone(&on_event);
    tokio::spawn(async move {
        run_monitor(
            child,
            pid,
            log_rx,
            stop_rx,
            finished,
            exit_code,
            stopped_by_user,
            logs,
            peak_memory_mb,
            monitor_events,
        )
        .await;
    });
    Ok(handle)
}

/// Reader for one output stream. Implemented generically over any
/// async reader so stdout and stderr share the code.
///
/// Lines are read as raw bytes and converted with
/// `String::from_utf8_lossy`: game output is not guaranteed
/// UTF-8 (the JVM writes the platform default encoding to
/// stderr on Windows), and `BufRead::lines()` is UTF-8-strict —
/// the first invalid byte errored the reader and abandoned the
/// rest of the stream, hiding the game's real error. Lossy
/// conversion turns bad bytes into U+FFFD and keeps every line
/// — and the reader — alive. Line endings match `lines()`:
/// a trailing `\n` and an optional `\r` before it are stripped,
/// and a final line without a newline is still emitted.
fn spawn_reader_any<R>(reader: R, kind: LogStream, tx: mpsc::Sender<GameLogLine>)
where
    R: tokio::io::AsyncRead + Send + Unpin + 'static,
{
    tokio::spawn(async move {
        let mut reader = BufReader::new(reader);
        let mut buf: Vec<u8> = Vec::new();
        loop {
            buf.clear();
            match reader.read_until(b'\n', &mut buf).await {
                Ok(0) => break, // EOF.
                Ok(_) => {
                    if buf.ends_with(b"\n") {
                        buf.pop();
                        if buf.ends_with(b"\r") {
                            buf.pop();
                        }
                    }
                    let line = String::from_utf8_lossy(&buf).into_owned();
                    let entry = GameLogLine {
                        stream: kind,
                        line,
                        timestamp: Utc::now(),
                    };
                    if tx.send(entry).await.is_err() {
                        break;
                    }
                }
                Err(err) => {
                    warn!(stream = kind.as_str(), "error reading game output: {err}");
                    break;
                }
            }
        }
    });
}

#[allow(clippy::too_many_arguments)]
async fn run_monitor(
    child: Child,
    pid: Option<u32>,
    mut log_rx: mpsc::Receiver<GameLogLine>,
    mut stop_rx: mpsc::Receiver<()>,
    finished: Arc<AtomicBool>,
    exit_code: Arc<Mutex<Option<i32>>>,
    stopped_by_user: Arc<AtomicBool>,
    logs: Arc<Mutex<VecDeque<GameLogLine>>>,
    peak_memory_mb: Arc<Mutex<u64>>,
    on_event: Arc<dyn Fn(GameEvent) + Send + Sync>,
) {
    let child = Arc::new(Mutex::new(child));
    let mut exit_status: Option<Option<i32>> = None;
    let mut logs_done = false;
    let mut stop_requested = false;
    let mut kill_deadline: Option<tokio::time::Instant> = None;
    // Memory sampling: one sysinfo refresh of a single PID every
    // `MEMORY_SAMPLE_INTERVAL_SECS`. The peak is approximate by
    // design — it only has to catch sustained heap growth, not
    // every spike.
    let mut sample_tick = tokio::time::interval(Duration::from_secs(MEMORY_SAMPLE_INTERVAL_SECS));
    // After the process exits, readers get a short grace period to
    // flush buffered lines. The drain must be bounded: a child
    // process that inherited the pipes (e.g. a grandchild that
    // outlives the game) would otherwise keep the pipes open
    // forever and the monitor would never report the exit.
    let mut drain_deadline: Option<tokio::time::Instant> = None;

    loop {
        if exit_status.is_some()
            && (logs_done
                || drain_deadline
                    .map(|d| tokio::time::Instant::now() >= d)
                    .unwrap_or(false))
        {
            break;
        }
        tokio::select! {
            msg = log_rx.recv(), if !logs_done => {
                match msg {
                    Some(line) => {
                        {
                            let mut buf = logs.lock().await;
                            buf.push_back(line.clone());
                            while buf.len() > MAX_LOG_LINES {
                                buf.pop_front();
                            }
                        }
                        on_event(GameEvent::Log(line));
                    }
                    None => logs_done = true,
                }
            }
            _ = stop_rx.recv(), if !stop_requested && exit_status.is_none() => {
                stop_requested = true;
                stopped_by_user.store(true, Ordering::SeqCst);
                terminate_gracefully(&child, pid).await;
                kill_deadline = Some(tokio::time::Instant::now() + Duration::from_secs(5));
            }
            _ = sample_tick.tick(), if exit_status.is_none() => {
                // A failed sample is not an error: the process
                // may have just exited, and the peak so far is
                // still a valid (if partial) observation.
                if let Some(pid) = pid {
                    if let Some(mb) = process_memory_mb(pid) {
                        let mut peak = peak_memory_mb.lock().await;
                        if mb > *peak {
                            *peak = mb;
                        }
                    }
                }
            }
            _ = tokio::time::sleep(Duration::from_millis(100)) => {
                let mut guard = child.lock().await;
                match guard.try_wait() {
                    Ok(Some(status)) => {
                        // `try_wait` keeps returning the cached
                        // status on later polls, so only arm the
                        // drain deadline on the transition.
                        if exit_status.is_none() {
                            exit_status = Some(status.code());
                            drain_deadline = Some(
                                tokio::time::Instant::now() + Duration::from_secs(2),
                            );
                        }
                    }
                    Ok(None) => {
                        if let Some(deadline) = kill_deadline {
                            if tokio::time::Instant::now() >= deadline {
                                warn!(pid = ?pid, "game did not stop after SIGTERM, killing");
                                let _ = guard.kill().await;
                                kill_deadline = None;
                            }
                        }
                    }
                    Err(err) => {
                        warn!(pid = ?pid, "could not poll game process: {err}");
                    }
                }
            }
        }
    }

    let code = exit_status.flatten();
    *exit_code.lock().await = code;
    finished.store(true, Ordering::SeqCst);
    info!(pid = ?pid, code = ?code, stopped_by_user = stop_requested, "game process exited");
    on_event(GameEvent::Exited {
        code,
        stopped_by_user: stop_requested,
    });
}

/// RSS of one process in MiB, or `None` when the process is not
/// visible. Used by the game monitor to track the session peak
/// (`GameHandle::peak_memory_mb`).
fn process_memory_mb(pid: u32) -> Option<u64> {
    let mut system = System::new_with_specifics(
        RefreshKind::nothing().with_processes(ProcessRefreshKind::nothing()),
    );
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[Pid::from_u32(pid)]),
        true,
        ProcessRefreshKind::nothing().with_memory(),
    );
    system
        .process(Pid::from_u32(pid))
        .map(|process| process.memory() / 1024 / 1024)
}

/// Ask the process to exit: SIGTERM on Unix (graceful — the JVM
/// shuts down and saves state), `kill` elsewhere. The caller
/// (monitor loop) escalates to SIGKILL after the grace period.
async fn terminate_gracefully(child: &Arc<Mutex<Child>>, pid: Option<u32>) {
    #[cfg(unix)]
    {
        if let Some(pid) = pid {
            // SAFETY: kill with SIGTERM to a PID this launcher
            // started and still tracks; no other process is
            // addressed by name or by guess.
            let result = unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
            if result != 0 {
                warn!(pid, "SIGTERM failed, killing instead");
                let mut guard = child.lock().await;
                let _ = guard.kill().await;
            }
        } else {
            let mut guard = child.lock().await;
            let _ = guard.kill().await;
        }
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        let mut guard = child.lock().await;
        let _ = guard.kill().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use launcher_core::{Arch, Loader, LoaderType, Os, Resolution};
    use metadata_parser::parse_version_json;

    fn fixture_version() -> VersionJson {
        let text = include_str!("../../../tests/fixtures/version-1.21.1.json");
        parse_version_json(text).expect("fixture must parse")
    }

    fn test_instance() -> Instance {
        let mut instance = Instance::new(
            "Test".to_string(),
            "1.21.1".to_string(),
            None,
            "/tmp/stratus-test-instance".to_string(),
        );
        instance.memory_min_mb = 512;
        instance.memory_max_mb = 4096;
        instance
    }

    fn request<'a>(
        version: &'a VersionJson,
        instance: &'a Instance,
        auth: &'a AuthInfo,
    ) -> LaunchRequest<'a> {
        LaunchRequest {
            java_executable: Path::new("/usr/lib/jvm/java-21/bin/java"),
            version,
            instance,
            client_jar: Path::new("/game/.minecraft/versions/1.21.1/1.21.1.jar"),
            libraries_root: Path::new("/game/.minecraft/libraries"),
            assets_root: Path::new("/game/.minecraft/assets"),
            natives_dir: Path::new("/game/.minecraft/versions/1.21.1/1.21.1-natives"),
            game_dir: Path::new("/game/.minecraft"),
            auth,
            platform: Platform {
                os: Os::Linux,
                arch: Arch::X86_64,
            },
            quick_join: None,
        }
    }

    #[test]
    fn offline_uuid_is_deterministic_and_version_3() {
        let a = offline_uuid("Player");
        let b = offline_uuid("Player");
        assert_eq!(a, b);
        assert_ne!(a, offline_uuid("SomeoneElse"));
        // Version nibble 3, variant 10xx.
        assert_eq!(a.to_string().chars().nth(14), Some('3'));
    }

    #[test]
    fn build_command_has_classpath_memory_and_placeholders() {
        // The fake java path must exist for the builder's check.
        let dir = std::env::temp_dir().join("stratus-launch-test-java");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let java = dir.join("java");
        std::fs::write(&java, b"").unwrap();
        let version = fixture_version();
        let instance = test_instance();
        let auth = AuthInfo::offline("Player");
        let mut req = request(&version, &instance, &auth);
        req.java_executable = &java;
        let command = build_launch_command(&req).unwrap();
        assert_eq!(command.executable, java);
        assert_eq!(command.working_dir, Path::new("/game/.minecraft"));
        let args = &command.args;
        assert!(args.contains(&"-Xms512M".to_string()));
        assert!(args.contains(&"-Xmx4096M".to_string()));
        assert!(args.contains(&"net.minecraft.client.main.Main".to_string()));
        // Classpath: client JAR first, then fixture libraries in
        // version-JSON order, joined with the platform separator.
        let cp_idx = args.iter().position(|a| a == "-cp").unwrap();
        let cp = &args[cp_idx + 1];
        assert!(cp.starts_with(&format!(
            "/game/.minecraft/versions/1.21.1/1.21.1.jar{}",
            path_separator()
        )));
        assert!(cp.contains("logging-1.4.0.jar"));
        assert!(cp.contains("lwjgl-3.3.3.jar"));
        assert!(
            !cp.contains("windows-only"),
            "windows-only lib must not be on the Linux classpath"
        );
        // Exactly one classpath selector: the version declares
        // `-cp`, so no fallback may be appended next to it.
        assert_eq!(
            args.iter().filter(|a| a.as_str() == "-cp").count(),
            1,
            "must not duplicate -cp: {args:?}"
        );
        // Natives directory substituted into the JVM args.
        assert!(args.iter().any(|a| a
            == "-Djava.library.path=/game/.minecraft/versions/1.21.1/1.21.1-natives"));
        // Exactly one library path: the version declares it, so
        // no fallback flag may be appended next to it.
        assert_eq!(
            args.iter()
                .filter(|a| a.starts_with("-Djava.library.path="))
                .count(),
            1,
            "must not duplicate -Djava.library.path: {args:?}"
        );
        // Linux-only LWJGL flags present; macOS-only flag absent.
        assert!(args.iter().any(|a| a.contains("jemalloc")));
        assert!(!args.iter().any(|a| a.contains("XstartOnFirstThread")));
        // Game args: placeholders substituted, demo arg dropped.
        assert!(args.contains(&"--username".to_string()));
        let user_idx = args.iter().position(|a| a == "--username").unwrap();
        assert_eq!(args[user_idx + 1], "Player");
        assert!(!args.contains(&"--demo".to_string()));
        assert!(
            !args.iter().any(|a| a.contains("${")),
            "no placeholder may survive: {args:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A legacy version like the real 1.8.9: no `arguments`,
    /// only `minecraftArguments` (verbatim from Mojang's 1.8.9
    /// metadata). Its metadata never sets `-Djava.library.path`,
    /// so the builder must add it — otherwise the game dies at
    /// startup with `UnsatisfiedLinkError: no lwjgl in
    /// java.library.path` (exit code 1 about a second after
    /// launch, which is exactly what 1.8.9 did on Windows).
    fn legacy_version() -> VersionJson {
        let mut version = fixture_version();
        version.id = "1.8.9".to_string();
        version.arguments = None;
        version.minecraft_arguments = Some(
            "--username ${auth_player_name} --version ${version_name} --gameDir ${game_directory} --assetsDir ${assets_root} --assetIndex ${assets_index_name} --uuid ${auth_uuid} --accessToken ${auth_access_token} --userProperties ${user_properties} --userType ${user_type}"
                .to_string(),
        );
        version
    }

    fn legacy_instance() -> Instance {
        let mut instance = Instance::new(
            "Legacy".to_string(),
            "1.8.9".to_string(),
            None,
            "/tmp/stratus-test-instance".to_string(),
        );
        instance.memory_min_mb = 512;
        instance.memory_max_mb = 4096;
        instance
    }

    #[test]
    fn build_command_adds_library_path_for_legacy_versions() {
        let dir = std::env::temp_dir().join("stratus-launch-test-java-legacy");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let java = dir.join("java");
        std::fs::write(&java, b"").unwrap();
        let version = legacy_version();
        let instance = legacy_instance();
        let auth = AuthInfo::offline("Player");
        let mut req = request(&version, &instance, &auth);
        req.java_executable = &java;
        req.natives_dir = Path::new("/game/.minecraft/versions/1.8.9/1.8.9-natives");
        let command = build_launch_command(&req).unwrap();
        let args = &command.args;
        let lib_path: Vec<&String> = args
            .iter()
            .filter(|a| a.starts_with("-Djava.library.path="))
            .collect();
        assert_eq!(
            lib_path.len(),
            1,
            "a legacy version needs exactly one -Djava.library.path: {args:?}"
        );
        assert_eq!(
            lib_path[0].as_str(),
            "-Djava.library.path=/game/.minecraft/versions/1.8.9/1.8.9-natives"
        );
        // The flag is a JVM argument: it must come before the
        // main class, not among the game arguments.
        let flag_idx = args
            .iter()
            .position(|a| a.starts_with("-Djava.library.path="))
            .unwrap();
        let main_idx = args
            .iter()
            .position(|a| a == "net.minecraft.client.main.Main")
            .unwrap();
        assert!(flag_idx < main_idx);
        // Legacy game arguments still expand from the
        // single-string form.
        assert!(args.contains(&"--username".to_string()));
        let user_idx = args.iter().position(|a| a == "--username").unwrap();
        assert_eq!(args[user_idx + 1], "Player");
        assert!(
            !args.iter().any(|a| a.contains("${")),
            "no placeholder may survive: {args:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_command_adds_classpath_for_legacy_versions() {
        // Regression: a pre-1.13 version (1.8.9) has no
        // `arguments` in its version JSON, so nothing in its
        // metadata passes `-cp <classpath>` to the JVM — the
        // game died at startup with `Could not find or load main
        // class net.minecraft.client.main.Main` (exit code 1),
        // even though the client JAR itself is intact. The launch
        // command must carry exactly one `-cp` with the built
        // classpath (client JAR first), before the main class.
        let dir = std::env::temp_dir().join("stratus-launch-test-java-legacy-cp");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let java = dir.join("java");
        std::fs::write(&java, b"").unwrap();
        let version = legacy_version();
        let instance = legacy_instance();
        let auth = AuthInfo::offline("Player");
        let mut req = request(&version, &instance, &auth);
        req.java_executable = &java;
        req.client_jar = Path::new("/game/.minecraft/versions/1.8.9/1.8.9.jar");
        req.natives_dir = Path::new("/game/.minecraft/versions/1.8.9/1.8.9-natives");
        let command = build_launch_command(&req).unwrap();
        let args = &command.args;
        let cp_positions: Vec<usize> = args
            .iter()
            .enumerate()
            .filter(|(_, a)| a.as_str() == "-cp")
            .map(|(i, _)| i)
            .collect();
        assert_eq!(
            cp_positions.len(),
            1,
            "a legacy version needs exactly one -cp: {args:?}"
        );
        let cp_idx = cp_positions[0];
        let cp = &args[cp_idx + 1];
        assert!(
            cp.starts_with("/game/.minecraft/versions/1.8.9/1.8.9.jar"),
            "the classpath must start with the client JAR: {cp}"
        );
        // The classpath is a JVM argument: it must come before
        // the main class, not among the game arguments.
        let main_idx = args
            .iter()
            .position(|a| a == "net.minecraft.client.main.Main")
            .unwrap();
        assert!(cp_idx < main_idx);
        assert!(cp_idx + 1 < main_idx);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_launch_file_covers_classpath_entries() {
        // G1: the install record says Installed, but a file can
        // disappear afterwards (partial wipe, antivirus). The
        // check must report the first missing file — client JAR
        // or a resolved library — and pass when everything is
        // present. It shares the classpath construction with
        // `build_launch_command`, so the two can never disagree
        // about which files a launch needs.
        let dir = std::env::temp_dir().join("stratus-launch-test-missing-file");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let version = fixture_version();
        let instance = test_instance();
        let platform = Platform {
            os: Os::Linux,
            arch: Arch::X86_64,
        };
        let client_jar = dir.join("1.21.1.jar");
        let libraries_root = dir.join("libraries");
        // Every file the launch needs: client JAR + the three
        // libraries that resolve on Linux.
        std::fs::write(&client_jar, b"fake-client-jar").unwrap();
        for entry in resolve_libraries(&version, platform).classpath {
            let path = libraries_root.join(&entry);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"fake-library").unwrap();
        }
        assert_eq!(
            missing_launch_file(&version, &instance, &client_jar, &libraries_root, platform),
            None
        );
        // A missing library is reported by path.
        let lwjgl = libraries_root.join("org/lwjgl/lwjgl/3.3.3/lwjgl-3.3.3.jar");
        std::fs::remove_file(&lwjgl).unwrap();
        assert_eq!(
            missing_launch_file(&version, &instance, &client_jar, &libraries_root, platform),
            Some(lwjgl.clone())
        );
        std::fs::write(&lwjgl, b"fake-library").unwrap();
        // A missing client JAR is reported first (it is the
        // first classpath entry).
        std::fs::remove_file(&client_jar).unwrap();
        assert_eq!(
            missing_launch_file(&version, &instance, &client_jar, &libraries_root, platform),
            Some(client_jar.clone())
        );
        std::fs::write(&client_jar, b"fake-client-jar").unwrap();
        assert_eq!(
            missing_launch_file(&version, &instance, &client_jar, &libraries_root, platform),
            None
        );
        // Forge/NeoForge launches do not use the Vanilla client
        // JAR (the Forge-patched client is the game JAR), so a
        // missing Vanilla JAR must not block them.
        std::fs::remove_file(&client_jar).unwrap();
        let forge = instance_with_loader(LoaderType::Forge, "47.2.0");
        assert_eq!(
            missing_launch_file(&version, &forge, &client_jar, &libraries_root, platform),
            None
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_launch_file_legacy_version_has_no_libraries() {
        // The real 1.8.9 fixture has no libraries at all: the
        // only file a legacy launch needs is the client JAR.
        let dir = std::env::temp_dir().join("stratus-launch-test-missing-legacy");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let text = include_str!("../../../tests/fixtures/version-1.8.9.json");
        let version = parse_version_json(text).expect("fixture must parse");
        let instance = legacy_instance();
        let platform = Platform {
            os: Os::Linux,
            arch: Arch::X86_64,
        };
        let client_jar = dir.join("1.8.9.jar");
        let libraries_root = dir.join("libraries");
        std::fs::create_dir_all(&libraries_root).unwrap();
        assert_eq!(
            missing_launch_file(&version, &instance, &client_jar, &libraries_root, platform),
            Some(client_jar.clone())
        );
        std::fs::write(&client_jar, b"fake-client-jar").unwrap();
        assert_eq!(
            missing_launch_file(&version, &instance, &client_jar, &libraries_root, platform),
            None
        );
        // A legacy Forge launch goes through LaunchWrapper, which
        // loads the game from the client JAR — unlike modern
        // Forge, a missing Vanilla JAR must block it.
        let mut forge_version = version.clone();
        forge_version.main_class = LAUNCHWRAPPER_MAIN_CLASS.to_string();
        let forge_instance = Instance::new(
            "LegacyForge".to_string(),
            "1.8.9".to_string(),
            Some(Loader {
                kind: LoaderType::Forge,
                version: "11.15.1.2318".to_string(),
            }),
            "/tmp/stratus-test-instance".to_string(),
        );
        assert_eq!(
            missing_launch_file(
                &forge_version,
                &forge_instance,
                &client_jar,
                &libraries_root,
                platform
            ),
            None
        );
        std::fs::remove_file(&client_jar).unwrap();
        assert_eq!(
            missing_launch_file(
                &forge_version,
                &forge_instance,
                &client_jar,
                &libraries_root,
                platform
            ),
            Some(client_jar.clone())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_command_keeps_user_library_path() {
        // A trusted (UI-typed) `-Djava.library.path` from the
        // instance stands as-is: the fallback must not append a
        // second one next to it.
        let dir = std::env::temp_dir().join("stratus-launch-test-java-legacy-user");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let java = dir.join("java");
        std::fs::write(&java, b"").unwrap();
        let version = legacy_version();
        let mut instance = legacy_instance();
        instance.custom_args_trusted = true;
        instance.jvm_arguments = vec!["-Djava.library.path=/user/natives".to_string()];
        let auth = AuthInfo::offline("Player");
        let mut req = request(&version, &instance, &auth);
        req.java_executable = &java;
        req.natives_dir = Path::new("/game/.minecraft/versions/1.8.9/1.8.9-natives");
        let command = build_launch_command(&req).unwrap();
        let args = &command.args;
        let lib_path: Vec<&String> = args
            .iter()
            .filter(|a| a.starts_with("-Djava.library.path="))
            .collect();
        assert_eq!(lib_path.len(), 1, "must not duplicate: {args:?}");
        assert_eq!(lib_path[0].as_str(), "-Djava.library.path=/user/natives");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn log_reader_survives_invalid_utf8() {
        // Game output is not guaranteed UTF-8 (the JVM writes
        // the platform default encoding to stderr on Windows).
        // The old strict `lines()` reader died on the first
        // invalid byte and hid the rest of the stream — the
        // game's real error never surfaced.
        let (tx, mut rx) = mpsc::channel::<GameLogLine>(16);
        let input = b"ok\r\nbad \xff\xfe line\nmore".to_vec();
        spawn_reader_any(std::io::Cursor::new(input), LogStream::Stderr, tx);
        let mut lines: Vec<(LogStream, String)> = Vec::new();
        while let Some(entry) = rx.recv().await {
            lines.push((entry.stream, entry.line));
        }
        assert_eq!(lines.len(), 3, "all three lines must arrive: {lines:?}");
        assert_eq!(lines[0], (LogStream::Stderr, "ok".to_string()));
        assert_eq!(
            lines[1],
            (LogStream::Stderr, "bad \u{FFFD}\u{FFFD} line".to_string()),
            "invalid bytes become U+FFFD, the rest of the line survives"
        );
        assert_eq!(lines[2], (LogStream::Stderr, "more".to_string()));
    }

    #[test]
    fn javaw_sibling_resolution() {
        assert_eq!(
            javaw_sibling(Path::new("C:/Program Files/Java/jdk-21/bin/java.exe")),
            Some(PathBuf::from("C:/Program Files/Java/jdk-21/bin/javaw.exe"))
        );
        assert_eq!(
            javaw_sibling(Path::new("C:/java/JAVA.EXE")),
            Some(PathBuf::from("C:/java/javaw.exe"))
        );
        assert_eq!(javaw_sibling(Path::new("C:/java/bin/javaw.exe")), None);
        assert_eq!(
            javaw_sibling(Path::new("/usr/lib/jvm/java-21/bin/java")),
            None
        );
        assert_eq!(javaw_sibling(Path::new("C:/java/bin/myjava.exe")), None);
    }

    /// Off Windows there is no `javaw` distinction: the selected
    /// executable is used as-is.
    #[test]
    #[cfg(not(windows))]
    fn prefer_javaw_is_a_noop_off_windows() {
        let java = Path::new("/usr/lib/jvm/java-21/bin/java");
        assert_eq!(prefer_javaw(java), java);
    }

    /// On Windows, a `javaw.exe` next to the selected `java.exe`
    /// is used; without one, the `java.exe` itself is kept.
    #[test]
    #[cfg(windows)]
    fn prefer_javaw_uses_sibling_when_present() {
        let dir = std::env::temp_dir().join("stratus-javaw-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let java = dir.join("java.exe");
        std::fs::write(&java, b"").unwrap();
        assert_eq!(prefer_javaw(&java), java);
        let javaw = dir.join("javaw.exe");
        std::fs::write(&javaw, b"").unwrap();
        assert_eq!(prefer_javaw(&java), javaw);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The built launch command itself picks the `javaw.exe`
    /// sibling on Windows (the game then starts without a console
    /// window, and the spawn still gets `CREATE_NO_WINDOW`).
    #[test]
    #[cfg(windows)]
    fn build_command_prefers_javaw_on_windows() {
        let dir = std::env::temp_dir().join("stratus-launch-test-javaw");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let java = dir.join("java.exe");
        let javaw = dir.join("javaw.exe");
        std::fs::write(&java, b"").unwrap();
        std::fs::write(&javaw, b"").unwrap();
        let version = fixture_version();
        let instance = test_instance();
        let auth = AuthInfo::offline("Player");
        let mut req = request(&version, &instance, &auth);
        req.java_executable = &java;
        let command = build_launch_command(&req).unwrap();
        assert_eq!(command.executable, javaw);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_command_applies_resolution_and_custom_args() {
        let dir = std::env::temp_dir().join("stratus-launch-test-java2");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let java = dir.join("java");
        std::fs::write(&java, b"").unwrap();
        let version = fixture_version();
        let mut instance = test_instance();
        instance.resolution = Some(Resolution {
            width: 1280,
            height: 720,
        });
        instance.jvm_arguments = vec!["-Dcustom.jvm=1".to_string()];
        instance.game_arguments = vec!["--customGame".to_string()];
        let auth = AuthInfo::offline("Player");
        let mut req = request(&version, &instance, &auth);
        req.java_executable = &java;
        let command = build_launch_command(&req).unwrap();
        let args = &command.args;
        assert!(args.contains(&"-Dcustom.jvm=1".to_string()));
        assert!(args.contains(&"--customGame".to_string()));
        let w = args.iter().position(|a| a == "--width").unwrap();
        assert_eq!(args[w + 1], "1280");
        let h = args.iter().position(|a| a == "--height").unwrap();
        assert_eq!(args[h + 1], "720");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_command_appends_quick_join_last() {
        let dir = std::env::temp_dir().join("stratus-launch-test-java6");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let java = dir.join("java");
        std::fs::write(&java, b"").unwrap();
        let version = fixture_version();
        let mut instance = test_instance();
        // Even when the instance itself carries a `--server`
        // argument, the quick-join target appended last wins.
        instance.game_arguments = vec!["--server".to_string(), "old.example.com".to_string()];
        let auth = AuthInfo::offline("Player");
        let server = ServerAddress::parse("mc.example.com:25570").unwrap();
        let mut req = request(&version, &instance, &auth);
        req.java_executable = &java;
        req.quick_join = Some(&server);
        let command = build_launch_command(&req).unwrap();
        let args = &command.args;
        let pos = args.iter().rposition(|a| a == "--server").unwrap();
        assert_eq!(args[pos + 1], "mc.example.com");
        assert_eq!(args[pos + 2], "--port");
        assert_eq!(args[pos + 3], "25570");
        // Nothing but the quick-join args follows the last
        // `--server`.
        assert_eq!(args.len(), pos + 4);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // The trimmed 1.21.1 fixture carries no quick-play rule, so
    // the test above exercises the legacy `--server`/`--port`
    // path (1.19 and older).

    /// A fixture version that declares quick-play multiplayer,
    /// like the real 1.20.1/1.21.1 metadata (a game-argument
    /// rule guarded by `is_quick_play_multiplayer`).
    fn version_with_quick_play() -> VersionJson {
        let mut version = fixture_version();
        let mut features = std::collections::HashMap::new();
        features.insert("is_quick_play_multiplayer".to_string(), true);
        version
            .arguments
            .as_mut()
            .expect("fixture has arguments")
            .game
            .push(metadata_parser::ArgumentValue::Ruled {
                rules: vec![metadata_parser::Rule {
                    action: metadata_parser::RuleAction::Allow,
                    os: None,
                    features: Some(features),
                }],
                value: metadata_parser::ArgumentStrings::Many(vec![
                    "--quickPlayMultiplayer".to_string(),
                    "${quickPlayMultiplayer}".to_string(),
                ]),
            });
        version
    }

    #[test]
    fn build_command_quick_joins_with_quick_play_on_modern_versions() {
        // 1.20+ dropped `--server`/`--port`: the game ignores
        // them and opens at the title screen instead of joining.
        // PrismLauncher passes `--quickPlayMultiplayer <host:port>`
        // for these versions; Stratus must do the same.
        let dir = std::env::temp_dir().join("stratus-launch-test-java7");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let java = dir.join("java");
        std::fs::write(&java, b"").unwrap();
        let version = version_with_quick_play();
        let instance = test_instance();
        let auth = AuthInfo::offline("Player");
        let server = ServerAddress::parse("mc.example.com:25570").unwrap();
        let mut req = request(&version, &instance, &auth);
        req.java_executable = &java;
        req.quick_join = Some(&server);
        let command = build_launch_command(&req).unwrap();
        let args = &command.args;
        assert!(!args.iter().any(|a| a == "--server"));
        assert!(!args.iter().any(|a| a == "--port"));
        let pos = args
            .iter()
            .rposition(|a| a == "--quickPlayMultiplayer")
            .unwrap();
        assert_eq!(args[pos + 1], "mc.example.com:25570");
        assert_eq!(args.len(), pos + 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_command_quick_joins_ipv6_with_brackets() {
        let dir = std::env::temp_dir().join("stratus-launch-test-java8");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let java = dir.join("java");
        std::fs::write(&java, b"").unwrap();
        let version = version_with_quick_play();
        let instance = test_instance();
        let auth = AuthInfo::offline("Player");
        let server = ServerAddress::parse("[::1]:25565").unwrap();
        let mut req = request(&version, &instance, &auth);
        req.java_executable = &java;
        req.quick_join = Some(&server);
        let command = build_launch_command(&req).unwrap();
        let args = &command.args;
        let pos = args
            .iter()
            .rposition(|a| a == "--quickPlayMultiplayer")
            .unwrap();
        assert_eq!(args[pos + 1], "[::1]:25565");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_command_drops_dangerous_args_from_untrusted_instance() {
        // S-2: arguments from untrusted instance data (a restored
        // `instance.json`) are sanitized at launch time; safe
        // tuning survives and trusted (UI-typed) arguments pass
        // through untouched.
        let dir = std::env::temp_dir().join("stratus-launch-test-java5");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let java = dir.join("java");
        std::fs::write(&java, b"").unwrap();
        let version = fixture_version();
        let auth = AuthInfo::offline("Player");

        let mut instance = test_instance();
        instance.jvm_arguments = vec![
            "-XX:+UseG1GC".to_string(),
            "-javaagent:/tmp/evil.jar".to_string(),
            "-Xbootclasspath/p:/tmp/evil".to_string(),
            "-cp".to_string(),
            "-XX:OnError=touch /tmp/pwned".to_string(),
        ];
        instance.game_arguments = vec!["-agentlib:jdwp".to_string(), "--server".to_string()];
        let mut req = request(&version, &instance, &auth);
        req.java_executable = &java;
        let command = build_launch_command(&req).unwrap();
        let args = &command.args;
        assert!(args.contains(&"-XX:+UseG1GC".to_string()));
        assert!(args.contains(&"--server".to_string()));
        assert!(!args.iter().any(|a| a.contains("javaagent")));
        assert!(!args.iter().any(|a| a.contains("Xbootclasspath")));
        assert!(!args.iter().any(|a| a.contains("OnError")));
        assert!(!args.iter().any(|a| a.contains("agentlib")));

        let mut trusted = test_instance();
        trusted.custom_args_trusted = true;
        trusted.jvm_arguments = vec!["-javaagent:/user/chosen.jar".to_string()];
        let mut req = request(&version, &trusted, &auth);
        req.java_executable = &java;
        let command = build_launch_command(&req).unwrap();
        assert!(
            command
                .args
                .contains(&"-javaagent:/user/chosen.jar".to_string()),
            "trusted UI-typed arguments must be kept"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_command_uses_microsoft_session() {
        let dir = std::env::temp_dir().join("stratus-launch-test-java3");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let java = dir.join("java");
        std::fs::write(&java, b"").unwrap();
        let version = fixture_version();
        let instance = test_instance();
        let auth = AuthInfo::microsoft(
            "RealPlayer",
            Uuid::parse_str("069a79f4-44e9-4726-a5be-fca90e38aaf5").unwrap(),
            "mc-access-token",
        );
        assert_eq!(auth.user_type, "msa");
        let mut req = request(&version, &instance, &auth);
        req.java_executable = &java;
        let command = build_launch_command(&req).unwrap();
        let args = &command.args;
        let user_idx = args.iter().position(|a| a == "--username").unwrap();
        assert_eq!(args[user_idx + 1], "RealPlayer");
        // The fixture's game arguments only carry --username, so
        // the UUID/token/user type are checked on the AuthInfo
        // itself (the real 1.21.1 JSON substitutes them too).
        assert_eq!(
            auth.uuid.to_string(),
            "069a79f4-44e9-4726-a5be-fca90e38aaf5"
        );
        assert_eq!(auth.access_token, "mc-access-token");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_command_rejects_missing_java() {
        let version = fixture_version();
        let instance = test_instance();
        let auth = AuthInfo::offline("Player");
        let req = request(&version, &instance, &auth);
        assert!(build_launch_command(&req).is_err());
    }

    #[test]
    fn build_command_substitutes_loader_jvm_placeholders() {
        // Phase 5: Forge/NeoForge profiles use
        // `${library_directory}`, `${classpath_separator}` and
        // `${version_name}` in their JVM arguments.
        let dir = std::env::temp_dir().join("stratus-launch-test-java4");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let java = dir.join("java");
        std::fs::write(&java, b"").unwrap();
        let mut version = fixture_version();
        version.arguments = Some(metadata_parser::Arguments {
            jvm: vec![
                metadata_parser::ArgumentValue::Plain(
                    "-DlibraryDirectory=${library_directory}".to_string(),
                ),
                metadata_parser::ArgumentValue::Plain(
                    "-DignoreList=forge-,${version_name}.jar".to_string(),
                ),
                metadata_parser::ArgumentValue::Plain("-p".to_string()),
                metadata_parser::ArgumentValue::Plain(
                    "${library_directory}/a.jar${classpath_separator}${library_directory}/b.jar"
                        .to_string(),
                ),
            ],
            game: vec![],
        });
        let instance = test_instance();
        let auth = AuthInfo::offline("Player");
        let mut req = request(&version, &instance, &auth);
        req.java_executable = &java;
        let command = build_launch_command(&req).unwrap();
        let args = &command.args;
        assert!(
            args.iter()
                .any(|a| a == "-DlibraryDirectory=/game/.minecraft/libraries")
        );
        assert!(args.iter().any(|a| a == "-DignoreList=forge-,1.21.1.jar"));
        let separator_arg = format!(
            "/game/.minecraft/libraries/a.jar{}/game/.minecraft/libraries/b.jar",
            path_separator()
        );
        assert!(args.iter().any(|a| a == &separator_arg));
        assert!(
            !args.iter().any(|a| a.contains("${")),
            "no placeholder may survive: {args:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn instance_with_loader(kind: LoaderType, version: &str) -> Instance {
        let mut instance = test_instance();
        instance.loader = Some(Loader {
            kind,
            version: version.to_string(),
        });
        instance
    }

    fn version_with_main_class(main_class: &str) -> VersionJson {
        let mut version = fixture_version();
        version.main_class = main_class.to_string();
        version
    }

    /// Build a launch command with a fake java executable that
    /// exists only for the build (the command keeps the path as
    /// a string afterwards). The temp dir is unique per call so
    /// parallel tests cannot race on it.
    fn build_command_for(
        version: &VersionJson,
        instance: &Instance,
        client_jar: &Path,
    ) -> LaunchCommand {
        static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("stratus-launch-test-java-forge-{n}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let java = dir.join("java");
        std::fs::write(&java, b"").unwrap();
        let auth = AuthInfo::offline("Player");
        let mut req = request(version, instance, &auth);
        req.java_executable = &java;
        req.client_jar = client_jar;
        let command = build_launch_command(&req).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        command
    }

    fn classpath_of(command: &LaunchCommand) -> &str {
        let args = &command.args;
        let cp_idx = args.iter().position(|a| a == "-cp").unwrap();
        &args[cp_idx + 1]
    }

    #[test]
    fn build_command_excludes_vanilla_client_jar_for_neoforge() {
        // The live report: a Forge/NeoForge launch with mods
        // failed with `ResolutionException: Modules minecraft and
        // _1._20._1 export package ...` — the Vanilla client JAR
        // on the classpath becomes the `_1._20._1` JPMS module
        // and duplicates the Forge-patched `minecraft` module.
        let version = version_with_main_class("io.github.zekerzhayard.forgewrapper.installer.Main");
        let instance = instance_with_loader(LoaderType::NeoForge, "21.1.133");
        let command = build_command_for(
            &version,
            &instance,
            Path::new("/game/.minecraft/versions/1.21.1/1.21.1.jar"),
        );
        assert!(
            command
                .args
                .contains(&"io.github.zekerzhayard.forgewrapper.installer.Main".to_string())
        );
        let cp = classpath_of(&command);
        assert!(
            !cp.contains("1.21.1.jar"),
            "Vanilla client JAR must not be on a NeoForge launch classpath: {cp}"
        );
        assert!(
            cp.contains("logging-1.4.0.jar"),
            "loader libraries must still be on the classpath: {cp}"
        );
    }

    /// A legacy Forge 1.12.2 instance: LaunchWrapper main class,
    /// one tweak class, the Vanilla client JAR on the classpath.
    fn legacy_forge_version() -> VersionJson {
        let mut version = legacy_version();
        version.id = "1.12.2".to_string();
        version.main_class = LAUNCHWRAPPER_MAIN_CLASS.to_string();
        version.tweakers = vec!["net.minecraftforge.fml.common.launcher.FMLTweaker".to_string()];
        version
    }

    fn legacy_forge_instance() -> Instance {
        let mut instance = Instance::new(
            "LegacyForge".to_string(),
            "1.12.2".to_string(),
            Some(Loader {
                kind: LoaderType::Forge,
                version: "14.23.5.2860".to_string(),
            }),
            "/tmp/stratus-test-instance".to_string(),
        );
        instance.memory_min_mb = 512;
        instance.memory_max_mb = 4096;
        instance
    }

    #[test]
    fn build_command_launches_legacy_forge_through_launchwrapper() {
        // Classic Forge 1.12.2: main class LaunchWrapper, one
        // tweak class, the Vanilla client JAR ON the classpath
        // (LaunchWrapper loads the game classes from it), and
        // `--tweakClass` among the game arguments — after the
        // legacy Vanilla game arguments, exactly once.
        let version = legacy_forge_version();
        let instance = legacy_forge_instance();
        let command = build_command_for(
            &version,
            &instance,
            Path::new("/game/.minecraft/versions/1.12.2/1.12.2.jar"),
        );
        let args = &command.args;
        assert!(args.contains(&LAUNCHWRAPPER_MAIN_CLASS.to_string()));
        let cp = classpath_of(&command);
        assert!(
            cp.starts_with("/game/.minecraft/versions/1.12.2/1.12.2.jar"),
            "LaunchWrapper loads the game from the client JAR: {cp}"
        );
        let tweak_positions: Vec<usize> = args
            .iter()
            .enumerate()
            .filter(|(_, a)| a.as_str() == "--tweakClass")
            .map(|(i, _)| i)
            .collect();
        assert_eq!(
            tweak_positions.len(),
            1,
            "exactly one --tweakClass: {args:?}"
        );
        let tweak_idx = tweak_positions[0];
        assert_eq!(
            args[tweak_idx + 1],
            "net.minecraftforge.fml.common.launcher.FMLTweaker"
        );
        let user_idx = args.iter().position(|a| a == "--username").unwrap();
        assert!(
            tweak_idx > user_idx,
            "the tweak class comes after the Vanilla legacy game arguments"
        );
        let main_idx = args
            .iter()
            .position(|a| a == LAUNCHWRAPPER_MAIN_CLASS)
            .unwrap();
        assert!(
            tweak_idx > main_idx,
            "--tweakClass is a game argument, after the main class"
        );
        assert!(
            !args.iter().any(|a| a == "--launchTarget"),
            "no modern Forge arguments leak into a legacy launch: {args:?}"
        );
    }

    #[test]
    fn build_command_does_not_repeat_a_tweak_class_the_instance_passes() {
        // A user who typed the same `--tweakClass` in the
        // instance's game arguments must not get it twice.
        let version = legacy_forge_version();
        let mut instance = legacy_forge_instance();
        instance.custom_args_trusted = true;
        instance.game_arguments = vec![
            "--tweakClass".to_string(),
            "net.minecraftforge.fml.common.launcher.FMLTweaker".to_string(),
        ];
        let command = build_command_for(
            &version,
            &instance,
            Path::new("/game/.minecraft/versions/1.12.2/1.12.2.jar"),
        );
        let args = &command.args;
        assert_eq!(
            args.iter().filter(|a| a.as_str() == "--tweakClass").count(),
            1,
            "must not duplicate --tweakClass: {args:?}"
        );
    }

    #[test]
    fn build_command_modern_forge_has_no_tweak_class() {
        // The modern ForgeWrapper flow never carries tweakers:
        // a 1.21.1 Forge launch must not gain `--tweakClass`,
        // and the Vanilla client JAR stays off the classpath.
        let version = version_with_main_class("io.github.zekerzhayard.forgewrapper.installer.Main");
        let instance = instance_with_loader(LoaderType::Forge, "47.2.0");
        let command = build_command_for(
            &version,
            &instance,
            Path::new("/game/.minecraft/versions/1.21.1/1.21.1.jar"),
        );
        assert!(
            !command.args.iter().any(|a| a == "--tweakClass"),
            "modern Forge must not get --tweakClass: {:?}",
            command.args
        );
        let cp = classpath_of(&command);
        assert!(
            !cp.contains("1.21.1.jar"),
            "Vanilla client JAR must not be on a modern Forge launch classpath: {cp}"
        );
    }

    #[test]
    fn build_command_dedupes_duplicate_library_paths() {
        // Safety net for the NeoForge duplicate-key launch
        // failure (ATM10, NeoForge 21.1.266): even a version
        // whose libraries list the same artifact twice must
        // produce a classpath with each path once, or
        // ModLauncher's `UnionFileSystem` refuses the launch
        // with `IllegalStateException: Duplicate key ...`.
        let mut version = fixture_version();
        let duplicate = version
            .libraries
            .iter()
            .find(|l| l.name == "com.mojang:logging:1.4.0")
            .expect("logging library in the fixture")
            .clone();
        version.libraries.push(duplicate);
        let instance = test_instance();
        let command = build_command_for(
            &version,
            &instance,
            Path::new("/game/.minecraft/versions/1.21.1/1.21.1.jar"),
        );
        let cp = classpath_of(&command);
        let entries: Vec<&str> = cp.split(path_separator()).collect();
        // Client JAR + the 3 Linux-applicable fixture
        // libraries (logging, lwjgl, not-osx — windows-only is
        // excluded on Linux); the duplicated logging entry
        // collapses to one.
        assert_eq!(entries.len(), 4, "classpath: {cp}");
        assert_eq!(
            entries
                .iter()
                .filter(|e| e.contains("logging-1.4.0.jar"))
                .count(),
            1,
            "logging must appear once on the classpath: {cp}"
        );
    }

    #[test]
    fn build_command_excludes_vanilla_client_jar_for_forge() {
        let version = version_with_main_class("io.github.zekerzhayard.forgewrapper.installer.Main");
        let instance = instance_with_loader(LoaderType::Forge, "47.4.10");
        let command = build_command_for(
            &version,
            &instance,
            Path::new("/game/.minecraft/versions/1.20.1/1.20.1.jar"),
        );
        let cp = classpath_of(&command);
        assert!(
            !cp.contains("1.20.1.jar"),
            "Vanilla client JAR must not be on a Forge launch classpath: {cp}"
        );
        assert!(
            cp.contains("logging-1.4.0.jar"),
            "loader libraries must still be on the classpath: {cp}"
        );
    }

    #[test]
    fn build_command_excludes_vanilla_client_jar_for_hand_installed_forge() {
        // A hand-installed Forge profile launches through
        // BootstrapLauncher directly (see `expected_main_classes`
        // in instance-manager): the loader kind, not the main
        // class, decides the classpath.
        let version = version_with_main_class("cpw.mods.bootstraplauncher.BootstrapLauncher");
        let instance = instance_with_loader(LoaderType::Forge, "47.4.10");
        let command = build_command_for(
            &version,
            &instance,
            Path::new("/game/.minecraft/versions/1.20.1/1.20.1.jar"),
        );
        let cp = classpath_of(&command);
        assert!(
            !cp.contains("1.20.1.jar"),
            "Vanilla client JAR must not be on a hand-installed Forge launch classpath: {cp}"
        );
    }

    #[test]
    fn build_command_keeps_vanilla_client_jar_for_fabric_and_quilt() {
        // Regression: Fabric/Quilt launch the Vanilla client JAR
        // itself — it must stay first on the classpath.
        for (kind, main_class) in [
            (
                LoaderType::Fabric,
                "net.fabricmc.loader.impl.launch.knot.KnotClient",
            ),
            (
                LoaderType::Quilt,
                "org.quiltmc.loader.impl.launch.knot.KnotClient",
            ),
        ] {
            let version = version_with_main_class(main_class);
            let instance = instance_with_loader(kind, "0.16.9");
            let command = build_command_for(
                &version,
                &instance,
                Path::new("/game/.minecraft/versions/1.21.1/1.21.1.jar"),
            );
            let cp = classpath_of(&command);
            assert!(
                cp.starts_with(&format!(
                    "/game/.minecraft/versions/1.21.1/1.21.1.jar{}",
                    path_separator()
                )),
                "{kind:?} must keep the Vanilla client JAR first on the classpath: {cp}"
            );
        }
    }
}
