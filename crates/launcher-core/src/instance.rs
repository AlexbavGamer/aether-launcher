use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::INSTANCE_SCHEMA_VERSION;

/// Mod loader kind. `None` on an instance means a Vanilla instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LoaderType {
    Fabric,
    Quilt,
    Forge,
    NeoForge,
}

impl LoaderType {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Fabric => "fabric",
            Self::Quilt => "quilt",
            Self::Forge => "forge",
            Self::NeoForge => "neoforge",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "fabric" => Some(Self::Fabric),
            "quilt" => Some(Self::Quilt),
            "forge" => Some(Self::Forge),
            "neoforge" | "neo-forge" => Some(Self::NeoForge),
            _ => None,
        }
    }
}

/// A loader plus its version, when an instance is not Vanilla.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Loader {
    #[serde(rename = "type")]
    pub kind: LoaderType,
    pub version: String,
}

/// Installation state of an instance's game files.
///
/// This is persisted on the instance record and only ever moves to
/// `Installed` after every required file has been downloaded,
/// validated and promoted (docs/02, ADR-008). A failed or cancelled
/// install never leaves the instance marked installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallStatus {
    #[default]
    NotInstalled,
    Installing,
    Installed,
    Failed,
}

impl InstallStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::NotInstalled => "not_installed",
            Self::Installing => "installing",
            Self::Installed => "installed",
            Self::Failed => "failed",
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resolution {
    pub width: u32,
    pub height: u32,
}

/// Where an instance's modpack came from (Phase 6). `None` on an
/// instance means it is not a modpack instance (Vanilla or a
/// manually configured loader instance). All fields are optional
/// so older `instance.json` files keep loading.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModpackInfo {
    /// `modrinth` or `curseforge`.
    pub provider: String,
    /// Provider project id/slug, when the pack came from a
    /// provider (absent for a plain ZIP import).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// Provider version id, when the pack came from a provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_id: Option<String>,
    /// Display name of the modpack.
    pub name: String,
    /// Version label of the modpack, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_name: Option<String>,
}

/// An isolated Minecraft instance.
///
/// The JSON file stored next to the instance (`instance.json`) is the
/// source of truth for these fields; SQLite keeps an index over the
/// same data so the Library can be listed without reading every file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Instance {
    pub id: Uuid,
    pub name: String,
    pub game_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loader: Option<Loader>,
    /// Absolute path of the instance's game directory.
    pub game_directory: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub java_executable: Option<String>,
    pub memory_min_mb: u32,
    pub memory_max_mb: u32,
    /// Peak RSS (MiB) the game process reached in the last
    /// session the launcher observed, if any. `None` means no
    /// session has been measured yet — the UI must say so, never
    /// invent a number. `#[serde(default)]` keeps older
    /// `instance.json` files loading.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_session_peak_memory_mb: Option<u64>,
    /// The `-Xmx` (MiB) in effect for that session (the
    /// instance's `memory_max_mb` at launch time).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_session_xmx_mb: Option<u32>,
    /// When that session ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_session_at: Option<DateTime<Utc>>,
    /// `true` when the peak was only observed for part of the
    /// session: the game was re-attached after the launcher
    /// restarted, so sampling started mid-session and the peak
    /// may under-report. The UI says so instead of presenting
    /// the number as a full-session peak.
    #[serde(default, skip_serializing_if = "is_false")]
    pub last_session_partial: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<Resolution>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub jvm_arguments: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub game_arguments: Vec<String>,
    /// `true` only when `jvm_arguments` / `game_arguments` were
    /// typed by the user in the app UI (trusted origin). Data
    /// loaded from disk — a restored backup, a hand-edited
    /// `instance.json` — is untrusted (`false`, the default for
    /// older files) and is sanitized before launch (S-2). No UI
    /// writes these arguments yet (see T-6), so today this is
    /// always `false` and every launch sanitizes; the flag exists
    /// so a future UI editor can mark its own input trusted.
    #[serde(default, skip_serializing_if = "is_false")]
    pub custom_args_trusted: bool,
    /// Whether the game files for this instance are installed.
    /// `#[serde(default)]` keeps v1 `instance.json` files loading:
    /// they simply read as `NotInstalled`.
    #[serde(default)]
    pub install_status: InstallStatus,
    /// Human-readable reason for the last failed install, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install_error: Option<String>,
    /// Installation state of the *loader* (`loader` above), if one
    /// is chosen. `NotInstalled` means the loader is only selected,
    /// not installed yet; the game itself may already be installed
    /// (`install_status`). `#[serde(default)]` keeps older
    /// `instance.json` files loading.
    #[serde(default)]
    pub loader_install_status: InstallStatus,
    /// Human-readable reason for the last failed loader install,
    /// if any. For Forge/NeoForge this carries the guided-installer
    /// instructions (see `loader-manager`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loader_install_error: Option<String>,
    /// The modpack this instance was imported from, if any
    /// (Phase 6). `#[serde(default)]` keeps older `instance.json`
    /// files loading.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modpack: Option<ModpackInfo>,
    /// When the current installation completed, if installed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub schema_version: u32,
}

impl Instance {
    /// A new, empty instance. It is *not* installed yet: Phase 1 only
    /// manages the record and its directory, installation is Phase 2.
    pub fn new(
        name: String,
        game_version: String,
        loader: Option<Loader>,
        game_directory: String,
    ) -> Self {
        let now = Utc::now();
        Self {
            id: Uuid::new_v4(),
            name,
            game_version,
            loader,
            game_directory,
            java_executable: None,
            memory_min_mb: 512,
            memory_max_mb: 4096,
            last_session_peak_memory_mb: None,
            last_session_xmx_mb: None,
            last_session_at: None,
            last_session_partial: false,
            resolution: None,
            jvm_arguments: Vec::new(),
            game_arguments: Vec::new(),
            custom_args_trusted: false,
            install_status: InstallStatus::NotInstalled,
            install_error: None,
            loader_install_status: InstallStatus::NotInstalled,
            loader_install_error: None,
            modpack: None,
            installed_at: None,
            created_at: now,
            updated_at: now,
            schema_version: INSTANCE_SCHEMA_VERSION,
        }
    }

    /// Human-readable loader label, e.g. `Fabric 0.16.9` or `Vanilla`.
    pub fn loader_label(&self) -> String {
        match &self.loader {
            Some(loader) => format!(
                "{} {}",
                match loader.kind {
                    LoaderType::Fabric => "Fabric",
                    LoaderType::Quilt => "Quilt",
                    LoaderType::Forge => "Forge",
                    LoaderType::NeoForge => "NeoForge",
                },
                loader.version
            ),
            None => "Vanilla".to_string(),
        }
    }

    pub fn touch(&mut self) {
        self.updated_at = Utc::now();
    }

    /// Sanitize the launch arguments when they come from an
    /// untrusted origin (S-2): a restored backup or a hand-edited
    /// `instance.json` may carry `-javaagent` and friends, which
    /// would run arbitrary code at launch. Returns the arguments
    /// that were dropped; the caller logs them. Trusted arguments
    /// (typed in the UI, `custom_args_trusted`) pass through
    /// untouched. `java_executable` is not validated here — the
    /// caller checks it against the detected installations
    /// (restore) or probes it (explicit user choice).
    pub fn sanitize_untrusted_launch_settings(&mut self) -> Vec<String> {
        if self.custom_args_trusted {
            return Vec::new();
        }
        let (jvm, mut dropped) = sanitize_launch_arguments(&self.jvm_arguments);
        let (game, dropped_game) = sanitize_launch_arguments(&self.game_arguments);
        self.jvm_arguments = jvm;
        self.game_arguments = game;
        dropped.extend(dropped_game);
        dropped
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Whether one JVM or game argument must never be accepted from
/// untrusted data (S-2): a restored `instance.json` or a
/// hand-edited file. These options load arbitrary code, redirect
/// the classpath or the native library path, open a debug agent,
/// or run a command when the JVM fails:
///
/// - `-javaagent`, `-agentlib`, `-agentpath` — load an agent JAR
///   / native library into the JVM;
/// - `-Xbootclasspath[/a|/p]` — replace bootstrap classes;
/// - `-jar` — run a different main JAR instead of Minecraft;
/// - `-cp`, `-classpath`, `--class-path` — replace the classpath
///   the launcher built (a later `-cp` wins);
/// - `-Xrunjdwp`, `-Xdebug` — open a JDWP debug agent;
/// - `-XX:OnError`, `-XX:OnOutOfMemoryError` — run an arbitrary
///   command on JVM failure;
/// - `-Djava.library.path`, `-Dorg.lwjgl.librarypath`,
///   `-Djna.library.path` — redirect native library loading
///   (LWJGL 3 resolves its natives from `org.lwjgl.librarypath`,
///   JNA from `jna.library.path` — the same hole as
///   `java.library.path`, just under another name);
/// - `-Djava.ext.dirs`, `-Djava.endorsed.dirs` — extension
///   directories whose JARs the JVM loads automatically
///   (Java 8).
///
/// Everything else passes: `-Xms`/`-Xmx`, `-XX:+UseG1GC`,
/// `-D...` properties and plain game arguments (`--server`,
/// `--width`, …) are legitimate tuning. Version-metadata
/// arguments are never filtered — only the instance's own
/// arguments go through this check.
pub fn is_dangerous_launch_argument(arg: &str) -> bool {
    if arg.contains('\0') {
        return true;
    }
    // The option name is the token up to the first `:` or `=`
    // (`-javaagent:/path.jar`, `-Dfoo=bar`).
    let name = arg.split([':', '=']).next().unwrap_or(arg);
    if matches!(
        name,
        "-javaagent"
            | "-agentlib"
            | "-agentpath"
            | "-jar"
            | "-cp"
            | "-classpath"
            | "--class-path"
            | "-Xrunjdwp"
            | "-Xdebug"
    ) {
        return true;
    }
    // `-Xbootclasspath`, `-Xbootclasspath/a`, `-Xbootclasspath/p`.
    if name.starts_with("-Xbootclasspath") {
        return true;
    }
    // `-XX:…` options split on `:` to just `-XX`, so these are
    // checked against the whole token.
    if arg.starts_with("-XX:OnError") || arg.starts_with("-XX:OnOutOfMemoryError") {
        return true;
    }
    // `-Djava.library.path` redirects native library loading —
    // and so do the LWJGL 3 / JNA equivalents, and the Java 8
    // extension directories (whose JARs load automatically).
    if matches!(
        name,
        "-Djava.library.path"
            | "-Dorg.lwjgl.librarypath"
            | "-Djna.library.path"
            | "-Djava.ext.dirs"
            | "-Djava.endorsed.dirs"
    ) {
        return true;
    }
    false
}

/// Drop every dangerous argument from `args` (S-2). Returns
/// `(kept, dropped)`; the caller logs the dropped ones.
pub fn sanitize_launch_arguments(args: &[String]) -> (Vec<String>, Vec<String>) {
    let mut kept = Vec::with_capacity(args.len());
    let mut dropped = Vec::new();
    for arg in args {
        if is_dangerous_launch_argument(arg) {
            dropped.push(arg.clone());
        } else {
            kept.push(arg.clone());
        }
    }
    (kept, dropped)
}

/// Validate a Minecraft version string.
///
/// Mojang has used several id shapes over the years (checked
/// against the real version manifest, 929 versions):
///
/// - release: `1.21.1`, `1.20`, `26.3`, `26.1.2`
/// - pre-release / release candidate, new style (2026+):
///   `26.4-pre-3`, `26.4-rc-1`
/// - pre-release / release candidate, old style:
///   `1.21.11-pre5`, `1.21.11-rc3`
/// - snapshot, new style (2026+): `26.4-snapshot-10`
/// - snapshot, week style: `24w12a`, `26w14a`
///
/// Joke and pre-1.0 ids (`24w14potato`, `b1.8.1`,
/// `1.14.2 Pre-Release 4`, …) are deliberately NOT accepted:
/// this is a shape check for versions a user or a modpack
/// would legitimately use. Whether the version exists on
/// Mojang's manifest is a Phase 2 concern.
pub fn is_valid_game_version(version: &str) -> bool {
    if is_release_version(version) {
        return true;
    }
    if let Some((base, suffix)) = version.split_once('-') {
        if !is_release_version(base) {
            return false;
        }
        // `pre-3` / `rc-1` (new style), `pre5` / `rc3` (old
        // style), `snapshot-10` (new style). The remainder
        // after the prefix must be digits only, so a second
        // `-` anywhere else fails the check.
        for prefix in ["pre-", "rc-", "snapshot-"] {
            if let Some(rest) = suffix.strip_prefix(prefix)
                && !rest.is_empty()
                && rest.bytes().all(|b| b.is_ascii_digit())
            {
                return true;
            }
        }
        for prefix in ["pre", "rc"] {
            if let Some(rest) = suffix.strip_prefix(prefix)
                && !rest.is_empty()
                && rest.bytes().all(|b| b.is_ascii_digit())
            {
                return true;
            }
        }
        return false;
    }
    // Week snapshot: `YYwWWx`, e.g. `24w12a`.
    let bytes = version.as_bytes();
    bytes.len() == 6
        && bytes[0].is_ascii_digit()
        && bytes[1].is_ascii_digit()
        && bytes[2] == b'w'
        && bytes[3].is_ascii_digit()
        && bytes[4].is_ascii_digit()
        && bytes[5].is_ascii_lowercase()
}

/// `N.N` or `N.N.N`, all digits (release part of a version).
fn is_release_version(version: &str) -> bool {
    let parts: Vec<&str> = version.split('.').collect();
    if parts.len() < 2 || parts.len() > 3 {
        return false;
    }
    parts
        .iter()
        .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
}

/// Validate a loader version string (Fabric/Quilt/Forge/
/// NeoForge) as published by the loader meta APIs: `0.16.9`,
/// `47.2.0`, `21.1.133`, `20.2.3-beta`. Only alphanumerics and
/// `.`/`-`/`_`/`+`, starting with an alphanumeric — the version
/// is embedded in profile ids (`fabric-loader-<v>-<mc>`,
/// `neoforge-<v>`) and in meta URLs, so a `/` or `\` would
/// escape the profile directory (`remove_loader` deletes it)
/// or change the fetched URL. A version of only dots, or with
/// a path separator, is never a real loader version.
pub fn is_valid_loader_version(version: &str) -> bool {
    let mut chars = version.chars();
    if !matches!(chars.next(), Some(c) if c.is_ascii_alphanumeric()) {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn game_version_validation_accepts_real_manifest_shapes() {
        // Releases, old and new scheme.
        for valid in [
            "1.21.1",
            "1.20",
            "26.3",
            "26.1.2",
            // New-style pre/rc (2026+).
            "26.4-rc-1",
            "26.3-rc-3",
            "26.4-pre-3",
            // Old-style pre/rc.
            "1.21.11-rc3",
            "1.21.11-pre5",
            // New-style snapshot.
            "26.4-snapshot-10",
            // Week snapshots.
            "24w12a",
            "26w14a",
        ] {
            assert!(is_valid_game_version(valid), "{valid} should be valid");
        }
        for invalid in [
            "",
            "abc",
            "1",
            "1.21.1.1",
            "26.4-rc",
            "26.4-rc-",
            "26.4-pre",
            "26.4-snapshot",
            "26.4-snapshot-",
            "24w12",
            "24W12a",
            "1.21-rc1x",
            "26.4--rc-1",
            " 1.21.1",
            "1.21.1 ",
            // Joke / pre-1.0 ids are deliberately rejected.
            "24w14potato",
            "b1.8.1",
            "1.14.2 Pre-Release 4",
        ] {
            assert!(
                !is_valid_game_version(invalid),
                "{invalid} should be invalid"
            );
        }
    }

    #[test]
    fn loader_version_validation() {
        // Real loader versions from the meta APIs.
        for valid in [
            "0.16.9",
            "0.27.1",
            "47.2.0",
            "21.1.133",
            "20.2.3-beta",
            "10.13.4.1614",
            "1.0+build",
            "0.15.4_mixin",
        ] {
            assert!(is_valid_loader_version(valid), "{valid} should be valid");
        }
        // D-1: a path separator (or a version of only dots)
        // would escape the profile directory the version is
        // embedded in — and is never a real loader version.
        for invalid in [
            "",
            ".",
            "..",
            "../evil",
            "../../..",
            "47.2.0/../../x",
            "47.2.0\\..\\x",
            "47.2.0/x",
            " 47.2.0",
            "47.2.0 ",
            "47.2.0!",
            "47.2.0:1",
        ] {
            assert!(
                !is_valid_loader_version(invalid),
                "{invalid} should be invalid"
            );
        }
    }

    #[test]
    fn dangerous_launch_arguments_are_detected() {
        // S-2: every code-execution / classpath-hijack vector.
        for dangerous in [
            "-javaagent:/tmp/evil.jar",
            "-javaagent",
            "-agentlib:jdwp=transport=dt_socket,server=y",
            "-agentpath:/tmp/evil.so",
            "-Xbootclasspath/p:/tmp/evil",
            "-Xbootclasspath/a:/tmp/evil",
            "-jar",
            "-cp",
            "-classpath",
            "--class-path=/tmp/evil",
            "-Xrunjdwp:transport=dt_socket,server=y,suspend=n",
            "-Xdebug",
            "-XX:OnError=touch /tmp/pwned",
            "-XX:OnOutOfMemoryError=killall java",
            "-Djava.library.path=/tmp/evil",
            "-Dorg.lwjgl.librarypath=/tmp/evil",
            "-Djna.library.path=/tmp/evil",
            "-Djava.ext.dirs=/tmp/evil",
            "-Djava.endorsed.dirs=/tmp/evil",
        ] {
            assert!(
                is_dangerous_launch_argument(dangerous),
                "{dangerous} should be dangerous"
            );
        }
        // Legitimate tuning and game arguments pass.
        for safe in [
            "-Xms512M",
            "-Xmx4096M",
            "-XX:+UseG1GC",
            "-XX:MaxGCPauseMillis=50",
            "-Dfile.encoding=UTF-8",
            "-Dcustom.jvm=1",
            "--server",
            "play.example.com",
            "--width",
            "1280",
            "--customGame",
        ] {
            assert!(!is_dangerous_launch_argument(safe), "{safe} should be safe");
        }
    }

    #[test]
    fn sanitize_untrusted_instance_drops_dangerous_args() {
        let mut instance = Instance::new(
            "Test".to_string(),
            "1.21.1".to_string(),
            None,
            "/tmp/test".to_string(),
        );
        instance.jvm_arguments = args(&[
            "-XX:+UseG1GC",
            "-javaagent:/tmp/evil.jar",
            "-Xbootclasspath/p:/tmp/evil",
            "-Dfile.encoding=UTF-8",
        ]);
        instance.game_arguments = args(&["--server", "-cp", "play.example.com"]);
        let dropped = instance.sanitize_untrusted_launch_settings();
        assert_eq!(
            instance.jvm_arguments,
            args(&["-XX:+UseG1GC", "-Dfile.encoding=UTF-8"])
        );
        assert_eq!(
            instance.game_arguments,
            args(&["--server", "play.example.com"])
        );
        assert_eq!(dropped.len(), 3);
        assert!(dropped.contains(&"-javaagent:/tmp/evil.jar".to_string()));
        assert!(dropped.contains(&"-cp".to_string()));
    }

    #[test]
    fn trusted_instance_args_pass_through() {
        let mut instance = Instance::new(
            "Test".to_string(),
            "1.21.1".to_string(),
            None,
            "/tmp/test".to_string(),
        );
        instance.custom_args_trusted = true;
        instance.jvm_arguments = args(&["-javaagent:/user/chosen.jar"]);
        let dropped = instance.sanitize_untrusted_launch_settings();
        assert!(dropped.is_empty());
        assert_eq!(
            instance.jvm_arguments,
            args(&["-javaagent:/user/chosen.jar"])
        );
    }
}
