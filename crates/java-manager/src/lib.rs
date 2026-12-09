//! Discovery, probing and validation of Java runtimes.
//!
//! The official Minecraft launcher ships its own Java runtimes,
//! published through Mojang's public runtime index, and Stratus
//! downloads them on demand — see the `java-runtime` crate
//! ([`JavaRuntimeManager`](java_runtime::JavaRuntimeManager)),
//! which owns the download and the `<data-root>/java/` layout.
//! What this crate does:
//!
//! - Detect installed Javas: `PATH`, `JAVA_HOME`, the usual
//!   per-OS install directories, **and** runtimes managed by
//!   Stratus itself (see [`managed_java_installations`], source
//!   [`JavaSource::Managed`]). The system-wide detectors stay
//!   available as a library API (and for tests), but launches
//!   never use them: a launch only runs runtimes from
//!   [`managed_java_installations`], and a configured Java
//!   outside `<data-root>/java/` is ignored (see
//!   [`is_managed_java_path`]).
//! - Probe each candidate by running `<java> -version` (a
//!   controlled command, never a shell string) and parsing the
//!   version, vendor and architecture from its output.
//! - Validate a runtime against what a Minecraft version needs
//!   (`javaVersion.majorVersion` in the version JSON) and let the
//!   user pick one per instance from the managed runtimes; the
//!   choice is persisted on the instance (`instance.json` /
//!   SQLite) and is never replaced silently.
//!
//! The directory managed runtimes live in
//! (`<data-root>/java/<component>/<version>`) is exposed by
//! [`runtimes_dir`], which delegates to `java-runtime` so both
//! crates agree on the layout.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use launcher_core::{Arch, Platform, hide_console_window};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tracing::{debug, warn};

/// Errors from Java discovery, probing and validation.
#[derive(Debug, Error)]
pub enum JavaError {
    #[error("no Java installation found: {0}")]
    NotFound(String),

    #[error("Java at {path} is not usable: {reason}")]
    Unusable { path: String, reason: String },

    #[error("Java {found} does not meet the requirement: {requirement}")]
    Incompatible { found: String, requirement: String },
}

pub type Result<T> = std::result::Result<T, JavaError>;

/// Where a Java installation was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JavaSource {
    /// Found on `PATH`.
    Path,
    /// Found under `JAVA_HOME`.
    JavaHome,
    /// Found in a well-known install directory of the OS.
    CommonDirectory,
    /// Chosen manually by the user (an explicit path).
    Manual,
    /// Downloaded and managed by Stratus itself
    /// (`<data-root>/java/<component>/<version>`).
    Managed,
}

/// The vendor/distribution of a Java runtime, inferred from the
/// `-version` output. `Unknown` keeps the raw identification line
/// instead of dropping it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum JavaVendor {
    OpenJdk,
    Temurin,
    Zulu,
    Oracle,
    GraalVm,
    Microsoft,
    Corretto,
    Unknown(String),
}

impl JavaVendor {
    /// Human-readable label for the UI.
    pub fn label(&self) -> String {
        match self {
            Self::OpenJdk => "OpenJDK".to_string(),
            Self::Temurin => "Eclipse Temurin".to_string(),
            Self::Zulu => "Azul Zulu".to_string(),
            Self::Oracle => "Oracle".to_string(),
            Self::GraalVm => "GraalVM".to_string(),
            Self::Microsoft => "Microsoft".to_string(),
            Self::Corretto => "Amazon Corretto".to_string(),
            Self::Unknown(raw) => raw.clone(),
        }
    }

    /// Infer the vendor from `java -version` output (stderr).
    pub fn from_version_output(output: &str) -> Self {
        let lower = output.to_ascii_lowercase();
        if lower.contains("temurin") {
            Self::Temurin
        } else if lower.contains("zulu") {
            Self::Zulu
        } else if lower.contains("graalvm") {
            Self::GraalVm
        } else if lower.contains("microsoft") {
            Self::Microsoft
        } else if lower.contains("corretto") {
            Self::Corretto
        } else if lower.contains("oracle") || lower.contains("java(tm) se") {
            Self::Oracle
        } else if lower.contains("openjdk") {
            Self::OpenJdk
        } else {
            // Keep the first line so the UI can still show something
            // meaningful instead of a blank vendor.
            let first = output
                .lines()
                .next()
                .unwrap_or("")
                .trim()
                .trim_matches('"')
                .to_string();
            Self::Unknown(if first.is_empty() {
                "Java".to_string()
            } else {
                first
            })
        }
    }
}

/// A detected Java installation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JavaInstallation {
    /// Absolute path of the `java` executable.
    pub executable: PathBuf,
    /// Major version, e.g. `21` for `21.0.2`.
    pub version_major: u32,
    /// Full version string as reported, e.g. `21.0.2`.
    pub version: String,
    pub vendor: JavaVendor,
    pub arch: Arch,
    pub source: JavaSource,
}

impl JavaInstallation {
    /// Short label for the UI, e.g. `Eclipse Temurin 21 (x64)`.
    pub fn label(&self) -> String {
        format!(
            "{} {} ({})",
            self.vendor.label(),
            self.version_major,
            self.arch.mojang_name()
        )
    }
}

/// What a search looks at. `detect_java_installations` builds this
/// from the environment and the OS defaults; tests build it from
/// temporary directories with fake `java` executables.
#[derive(Debug, Clone, Default)]
pub struct SearchConfig {
    /// Directories to look for a `java` executable in (PATH).
    pub path_dirs: Vec<PathBuf>,
    /// `JAVA_HOME`, if set.
    pub java_home: Option<PathBuf>,
    /// Directories that contain one install per subdirectory
    /// (e.g. `/usr/lib/jvm`), plus directories that are themselves
    /// a Java home.
    pub common_dirs: Vec<PathBuf>,
}

impl SearchConfig {
    /// Build from the current environment and OS defaults.
    pub fn from_environment() -> Self {
        let path_dirs = std::env::var_os("PATH")
            .map(|paths| std::env::split_paths(&paths).collect())
            .unwrap_or_default();
        let java_home = std::env::var_os("JAVA_HOME").map(PathBuf::from);
        Self {
            path_dirs,
            java_home,
            common_dirs: default_common_dirs(),
        }
    }
}

/// Well-known Java install locations for the current OS.
pub fn default_common_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if cfg!(target_os = "windows") {
        if let Some(pf) = std::env::var_os("ProgramFiles") {
            dirs.push(PathBuf::from(pf).join("Java"));
        }
        if let Some(pf) = std::env::var_os("ProgramFiles(x86)") {
            dirs.push(PathBuf::from(pf).join("Java"));
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            dirs.push(PathBuf::from(local).join("Programs").join("Java"));
        }
    } else if cfg!(target_os = "macos") {
        dirs.push(PathBuf::from("/Library/Java/JavaVirtualMachines"));
        if let Some(home) = std::env::var_os("HOME") {
            dirs.push(
                PathBuf::from(home)
                    .join("Library")
                    .join("Java")
                    .join("JavaVirtualMachines"),
            );
        }
    } else {
        dirs.push(PathBuf::from("/usr/lib/jvm"));
        dirs.push(PathBuf::from("/usr/java"));
        dirs.push(PathBuf::from("/opt/java"));
        dirs.push(PathBuf::from("/opt/jdk"));
        dirs.push(PathBuf::from("/usr/local/lib/jvm"));
        if let Some(home) = std::env::var_os("HOME") {
            dirs.push(
                PathBuf::from(home)
                    .join(".sdkman")
                    .join("candidates")
                    .join("java"),
            );
        }
    }
    dirs
}

/// Directory runtimes managed by Stratus live in:
/// `<data-root>/java/<component>/<version>/` (owned by the
/// `java-runtime` crate; this delegates so both crates agree on
/// the layout).
pub fn runtimes_dir(data_root: &Path) -> PathBuf {
    java_runtime::runtimes_dir(data_root)
}

/// Is `path` a Java executable inside the runtimes the launcher
/// itself manages (`<data-root>/java/...`)? Launches only ever
/// use managed runtimes: a configured Java (per instance or the
/// Settings default) that points anywhere else — the user's own
/// JDK, `PATH`, `JAVA_HOME` — is ignored at launch time instead
/// of executed. The comparison is component-wise on canonical
/// paths, so `<data-root>/java-evil/...` and `..` escapes do not
/// count as managed, and a path that does not exist (or a
/// missing `java/` directory) is never managed.
pub fn is_managed_java_path(data_root: &Path, path: &Path) -> bool {
    let Ok(managed_dir) = runtimes_dir(data_root).canonicalize() else {
        return false;
    };
    let Ok(candidate) = path.canonicalize() else {
        return false;
    };
    candidate.starts_with(managed_dir)
}

fn exe_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "java.exe"
    } else {
        "java"
    }
}

/// Probe one `java` executable: run `<exe> -version` and parse the
/// version/vendor from stderr, then `<exe> -XshowSettings:properties
/// -version` for `os.arch`. Any failure makes the candidate
/// unusable; the caller decides whether to skip it or report it.
pub fn probe_java(executable: &Path) -> Result<JavaInstallation> {
    probe_java_with_source(executable, JavaSource::Manual)
}

fn probe_java_with_source(executable: &Path, source: JavaSource) -> Result<JavaInstallation> {
    let path_string = executable.to_string_lossy().to_string();
    if !executable.is_file() {
        return Err(JavaError::Unusable {
            path: path_string,
            reason: "the file does not exist".to_string(),
        });
    }
    let mut cmd = Command::new(executable);
    // No `cmd` window flashing on the desktop for every probe
    // (Windows): the version output still comes back through the
    // pipe.
    hide_console_window(&mut cmd);
    let output = cmd
        .arg("-version")
        .output()
        .map_err(|e| JavaError::Unusable {
            path: path_string.clone(),
            reason: format!("could not run it: {e}"),
        })?;
    if !output.status.success() {
        return Err(JavaError::Unusable {
            path: path_string,
            reason: format!("`java -version` exited with status {}", output.status),
        });
    }
    // `java -version` writes to stderr.
    let text = String::from_utf8_lossy(&output.stderr).to_string();
    let (major, version) = parse_version_output(&text).ok_or_else(|| JavaError::Unusable {
        path: path_string.clone(),
        reason: "could not parse the version from `java -version` output".to_string(),
    })?;
    let vendor = JavaVendor::from_version_output(&text);
    let arch = probe_arch(executable).unwrap_or(Arch::X86_64);
    Ok(JavaInstallation {
        executable: executable.to_path_buf(),
        version_major: major,
        version,
        vendor,
        arch,
        source,
    })
}

/// Architecture from `-XshowSettings:properties -version` output
/// (`os.arch = amd64` / `aarch64` / `x86`). `None` when the probe
/// fails or the property is missing/unknown.
fn probe_arch(executable: &Path) -> Option<Arch> {
    let mut cmd = Command::new(executable);
    hide_console_window(&mut cmd);
    let output = cmd
        .args(["-XshowSettings:properties", "-version"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stderr);
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(value) = trimmed.strip_prefix("os.arch =") {
            return Arch::from_mojang_name(value.trim());
        }
    }
    None
}

/// Parse `java -version` output. Accepts the usual forms:
///
/// ```text
/// openjdk version "21.0.2" 2024-01-16
/// java version "1.8.0_392"
/// openjdk version "17.0.9" 2023-10-17
/// ```
///
/// Returns `(major, full_version)`; `1.8.x` maps to major `8`.
/// Returns `None` when no `version "..."` token is present.
pub fn parse_version_output(output: &str) -> Option<(u32, String)> {
    for line in output.lines() {
        let line = line.trim();
        if !line.contains("version") {
            continue;
        }
        let first_quote = line.find('"')?;
        let rest = &line[first_quote + 1..];
        let end_quote = rest.find('"')?;
        let version = &rest[..end_quote];
        if version.is_empty() {
            continue;
        }
        let parts: Vec<&str> = version.split(['.', '_']).collect();
        let major = if parts.first() == Some(&"1") && parts.len() > 1 {
            // Legacy `1.8.0_392` numbering: the major is the second
            // component.
            parts[1].parse::<u32>().ok()?
        } else {
            parts.first()?.parse::<u32>().ok()?
        };
        return Some((major, version.to_string()));
    }
    None
}

/// Candidate executables from a search config, de-duplicated by
/// canonical path, in discovery order (PATH, JAVA_HOME, common
/// dirs). Candidates are *not* probed here.
pub fn candidate_executables(search: &SearchConfig) -> Vec<(PathBuf, JavaSource)> {
    let mut out: Vec<(PathBuf, JavaSource)> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let push = |path: PathBuf,
                source: JavaSource,
                out: &mut Vec<(PathBuf, JavaSource)>,
                seen: &mut HashSet<PathBuf>| {
        let key = path.canonicalize().unwrap_or_else(|_| path.clone());
        if seen.insert(key) && path.is_file() {
            out.push((path, source));
        }
    };
    for dir in &search.path_dirs {
        push(dir.join(exe_name()), JavaSource::Path, &mut out, &mut seen);
    }
    if let Some(home) = &search.java_home {
        push(
            home.join("bin").join(exe_name()),
            JavaSource::JavaHome,
            &mut out,
            &mut seen,
        );
        // Some JAVA_HOMEs point at the `bin` directory itself, or
        // at a JDK whose `java` sits directly under it.
        push(
            home.join(exe_name()),
            JavaSource::JavaHome,
            &mut out,
            &mut seen,
        );
    }
    for dir in &search.common_dirs {
        // The directory itself may be a Java home (`.../bin/java`).
        push(
            dir.join("bin").join(exe_name()),
            JavaSource::CommonDirectory,
            &mut out,
            &mut seen,
        );
        // Or it contains one install per subdirectory.
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    // macOS bundles: `.../Contents/Home/bin/java`.
                    push(
                        path.join("Contents")
                            .join("Home")
                            .join("bin")
                            .join(exe_name()),
                        JavaSource::CommonDirectory,
                        &mut out,
                        &mut seen,
                    );
                    push(
                        path.join("bin").join(exe_name()),
                        JavaSource::CommonDirectory,
                        &mut out,
                        &mut seen,
                    );
                }
            }
        }
    }
    out
}

/// Detect installed Javas on this machine, probing each candidate.
/// Candidates that fail to run or whose version cannot be parsed
/// are skipped (with a warning log), not fatal: one broken Java
/// must not hide the working ones.
pub fn detect_java_installations() -> Vec<JavaInstallation> {
    detect_with_search(&SearchConfig::from_environment())
}

/// Detect with an explicit search config (tests, and callers that
/// want to restrict the search).
pub fn detect_with_search(search: &SearchConfig) -> Vec<JavaInstallation> {
    let mut found = Vec::new();
    for (exe, source) in candidate_executables(search) {
        match probe_java_with_source(&exe, source) {
            Ok(installation) => {
                debug!(
                    exe = %exe.display(),
                    major = installation.version_major,
                    "detected Java"
                );
                found.push(installation);
            }
            Err(err) => {
                warn!(exe = %exe.display(), "skipping unusable Java candidate: {err}");
            }
        }
    }
    // Most useful first: newest major, then PATH/JAVA_HOME before
    // common directories.
    found.sort_by(|a, b| {
        b.version_major
            .cmp(&a.version_major)
            .then(a.executable.cmp(&b.executable))
    });
    found
}

/// Detect the runtimes Stratus itself downloaded into
/// `<data-root>/java/<component>/<version>/`, probing each one.
/// A runtime whose `java` does not run or whose version cannot be
/// parsed is skipped (with a warning log), not fatal. Never fails:
/// no managed runtime is an empty list.
pub fn managed_java_installations(data_root: &Path) -> Vec<JavaInstallation> {
    let manager = java_runtime::JavaRuntimeManager::new(data_root);
    let mut found = Vec::new();
    for runtime in manager.list_runtimes() {
        match probe_java_with_source(&runtime.java_executable, JavaSource::Managed) {
            Ok(installation) => {
                debug!(
                    exe = %runtime.java_executable.display(),
                    component = %runtime.component,
                    version = %runtime.version,
                    "detected managed Java runtime"
                );
                found.push(installation);
            }
            Err(err) => {
                warn!(
                    exe = %runtime.java_executable.display(),
                    "skipping unusable managed Java runtime: {err}"
                );
            }
        }
    }
    found
}

/// Detect installed Javas on this machine, including the runtimes
/// Stratus downloaded itself. Managed runtimes are probed like any
/// other installation; the list is de-duplicated by canonical
/// executable path and sorted newest-major first, like
/// [`detect_java_installations`].
pub fn detect_java_installations_including_managed(data_root: &Path) -> Vec<JavaInstallation> {
    let mut found = detect_java_installations();
    let mut seen: HashSet<PathBuf> = found
        .iter()
        .map(|i| {
            i.executable
                .canonicalize()
                .unwrap_or_else(|_| i.executable.clone())
        })
        .collect();
    for installation in managed_java_installations(data_root) {
        let key = installation
            .executable
            .canonicalize()
            .unwrap_or_else(|_| installation.executable.clone());
        if seen.insert(key) {
            found.push(installation);
        }
    }
    found.sort_by(|a, b| {
        b.version_major
            .cmp(&a.version_major)
            .then(a.executable.cmp(&b.executable))
    });
    found
}

/// Validate one installation against a Minecraft version's
/// requirement: the major version must satisfy `required_major`,
/// and the architecture must match the current platform.
///
/// Java 8 is exact, not a minimum: versions that ask for 8
/// (Minecraft 1.8–1.16.5, and versions without a `javaVersion`,
/// which Mojang ships with `jre-legacy`) cannot run on a newer
/// Java — their LWJGL 2 breaks there, so a Java 17 or 21 must
/// not "satisfy" an 8 requirement (Mojang ships jre-legacy for
/// those versions, and Prism caps them at Java 8). For required
/// 16 and above, any newer major still satisfies, exact first.
pub fn validate_java(
    installation: &JavaInstallation,
    required_major: u32,
    platform: Platform,
) -> Result<()> {
    if required_major == 8 {
        if installation.version_major != 8 {
            return Err(JavaError::Incompatible {
                found: format!(
                    "Java {} ({} {})",
                    installation.version_major,
                    installation.vendor.label(),
                    installation.arch.mojang_name()
                ),
                requirement: format!("Java 8 ({})", platform.arch.mojang_name()),
            });
        }
    } else if installation.version_major < required_major {
        return Err(JavaError::Incompatible {
            found: format!(
                "Java {} ({} {})",
                installation.version_major,
                installation.vendor.label(),
                installation.arch.mojang_name()
            ),
            requirement: format!(
                "Java {required_major} or newer ({})",
                platform.arch.mojang_name()
            ),
        });
    }
    if installation.arch != platform.arch {
        return Err(JavaError::Incompatible {
            found: format!(
                "Java {} ({})",
                installation.version_major,
                installation.arch.mojang_name()
            ),
            requirement: format!("a Java runtime for {}", platform.arch.mojang_name()),
        });
    }
    Ok(())
}

/// Pick the best installation for a required major version: an
/// exact major match first, otherwise the lowest major that still
/// satisfies the requirement, on the current platform.
pub fn select_best_java(
    installations: &[JavaInstallation],
    required_major: u32,
    platform: Platform,
) -> Option<&JavaInstallation> {
    let mut candidates: Vec<&JavaInstallation> = installations
        .iter()
        .filter(|i| validate_java(i, required_major, platform).is_ok())
        .collect();
    candidates.sort_by_key(|i| {
        // Exact match (distance 0) wins; then the smallest major
        // above the requirement, so a Java 21 is preferred over a
        // Java 25 for a version that asks for 21.
        i.version_major.saturating_sub(required_major)
    });
    candidates.into_iter().next()
}

impl JavaInstallation {
    /// Validate this installation against a requirement (see
    /// `validate_java`).
    pub fn validate(&self, required_major: u32, platform: Platform) -> Result<()> {
        validate_java(self, required_major, platform)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::io::Write;

    #[test]
    fn version_output_parsing() {
        assert_eq!(
            parse_version_output("openjdk version \"21.0.2\" 2024-01-16"),
            Some((21, "21.0.2".to_string()))
        );
        assert_eq!(
            parse_version_output("java version \"1.8.0_392\""),
            Some((8, "1.8.0_392".to_string()))
        );
        assert_eq!(
            parse_version_output(
                "openjdk version \"17.0.9\" 2023-10-17\nOpenJDK Runtime Environment Temurin-17.0.9+9"
            ),
            Some((17, "17.0.9".to_string()))
        );
        assert_eq!(parse_version_output("garbage without quotes"), None);
        assert_eq!(parse_version_output(""), None);
    }

    #[test]
    fn vendor_detection() {
        assert_eq!(
            JavaVendor::from_version_output("OpenJDK Runtime Environment Temurin-21.0.2+13"),
            JavaVendor::Temurin
        );
        assert_eq!(
            JavaVendor::from_version_output("OpenJDK Runtime Environment (Zulu 21.30.15)"),
            JavaVendor::Zulu
        );
        assert_eq!(
            JavaVendor::from_version_output(
                "java version \"17.0.9\"\nJava(TM) SE Runtime Environment (build 17.0.9+11-LTS)"
            ),
            JavaVendor::Oracle
        );
        assert_eq!(
            JavaVendor::from_version_output("openjdk version \"21\""),
            JavaVendor::OpenJdk
        );
    }

    #[test]
    fn validation_requires_major_and_arch() {
        let platform = Platform {
            os: launcher_core::Os::Linux,
            arch: Arch::X86_64,
        };
        let java21 = JavaInstallation {
            executable: PathBuf::from("/usr/lib/jvm/java-21/bin/java"),
            version_major: 21,
            version: "21.0.2".to_string(),
            vendor: JavaVendor::Temurin,
            arch: Arch::X86_64,
            source: JavaSource::CommonDirectory,
        };
        assert!(java21.validate(21, platform).is_ok());
        assert!(java21.validate(17, platform).is_ok());
        assert!(java21.validate(22, platform).is_err());
        // Java 8 is exact, not a minimum: a newer Java does not
        // satisfy an 8 requirement, and Java 8 does not satisfy
        // a newer requirement.
        let java8 = JavaInstallation {
            version_major: 8,
            version: "1.8.0_422".to_string(),
            ..java21.clone()
        };
        assert!(java8.validate(8, platform).is_ok());
        assert!(java21.validate(8, platform).is_err());
        assert!(java8.validate(17, platform).is_err());
        let arm = JavaInstallation {
            arch: Arch::Aarch64,
            ..java21.clone()
        };
        assert!(arm.validate(21, platform).is_err());
    }

    #[test]
    fn select_best_prefers_exact_major() {
        let platform = Platform {
            os: launcher_core::Os::Linux,
            arch: Arch::X86_64,
        };
        let make = |major: u32| JavaInstallation {
            executable: PathBuf::from(format!("/opt/java-{major}/bin/java")),
            version_major: major,
            version: format!("{major}.0.0"),
            vendor: JavaVendor::OpenJdk,
            arch: Arch::X86_64,
            source: JavaSource::CommonDirectory,
        };
        let installs = vec![make(25), make(17), make(21)];
        assert_eq!(
            select_best_java(&installs, 21, platform)
                .unwrap()
                .version_major,
            21
        );
        assert_eq!(
            select_best_java(&installs, 17, platform)
                .unwrap()
                .version_major,
            17
        );
        // No Java 22 installed: the lowest above the requirement wins.
        assert_eq!(
            select_best_java(&installs, 22, platform)
                .unwrap()
                .version_major,
            25
        );
        assert!(select_best_java(&installs, 26, platform).is_none());
        // Java 8 is exact: with only 17/21/25 installed, nothing
        // satisfies an 8 requirement — that is what triggers the
        // jre-legacy download at launch instead of launching an
        // old version on a newer Java.
        assert!(select_best_java(&installs, 8, platform).is_none());
        let with_eight = vec![make(25), make(17), make(8)];
        assert_eq!(
            select_best_java(&with_eight, 8, platform)
                .unwrap()
                .version_major,
            8
        );
    }

    #[test]
    #[cfg(unix)]
    fn managed_runtime_is_detected() {
        let dir =
            std::env::temp_dir().join(format!("stratus-java-test-managed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bin = dir
            .join("java")
            .join("java-runtime-gamma")
            .join("17.0.2")
            .join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        fake_java(
            &bin,
            "17.0.2",
            "OpenJDK Runtime Environment Temurin-17.0.2+8",
            "amd64",
        );
        // A marker makes the directory a valid managed runtime;
        // without one it is ignored.
        std::fs::write(
            bin.join("..").join(".stratus-runtime.json"),
            r#"{"component":"java-runtime-gamma","version":"17.0.2","released":"2024-01-01T00:00:00+00:00","manifest_sha1":"a9993e364706816aba3e25717850c26c9cd0d89d"}"#,
        )
        .unwrap();
        let found = managed_java_installations(&dir);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].version_major, 17);
        assert_eq!(found[0].vendor, JavaVendor::Temurin);
        assert_eq!(found[0].source, JavaSource::Managed);
        let all = detect_java_installations_including_managed(&dir);
        assert!(all.iter().any(|i| i.source == JavaSource::Managed));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A fake `java` executable: a shell script that answers
    /// `-version` and `-XshowSettings:properties -version` the way
    /// a real JVM does (version on stderr).
    #[cfg(unix)]
    fn fake_java(dir: &Path, version: &str, vendor_line: &str, arch: &str) -> PathBuf {
        let exe = dir.join("java");
        let script = format!(
            "#!/bin/sh\n\
             if [ \"$1\" = \"-XshowSettings:properties\" ]; then\n\
             echo \"os.arch = {arch}\" >&2\n\
             fi\n\
             echo \"openjdk version \\\"{version}\\\"\" >&2\n\
             echo \"{vendor_line}\" >&2\n\
             exit 0\n"
        );
        let mut file = std::fs::File::create(&exe).unwrap();
        file.write_all(script.as_bytes()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        exe
    }

    #[test]
    #[cfg(unix)]
    fn detect_with_fake_java_home() {
        let dir =
            std::env::temp_dir().join(format!("stratus-java-test-home-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        fake_java(
            &bin,
            "21.0.2",
            "OpenJDK Runtime Environment Temurin-21.0.2+13",
            "amd64",
        );
        let search = SearchConfig {
            path_dirs: vec![],
            java_home: Some(dir.clone()),
            common_dirs: vec![],
        };
        let found = detect_with_search(&search);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].version_major, 21);
        assert_eq!(found[0].vendor, JavaVendor::Temurin);
        assert_eq!(found[0].arch, Arch::X86_64);
        assert_eq!(found[0].source, JavaSource::JavaHome);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // The fixture is a shell script; `java.exe` on Windows cannot be
    // a script, so probing it would test nothing useful there.
    #[test]
    #[cfg(unix)]
    fn detect_skips_broken_candidates() {
        let dir =
            std::env::temp_dir().join(format!("stratus-java-test-broken-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        // A `java` that prints nothing useful.
        let exe = bin.join("java");
        let mut file = std::fs::File::create(&exe).unwrap();
        file.write_all(b"#!/bin/sh\necho nope >&2\nexit 0\n")
            .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let search = SearchConfig {
            path_dirs: vec![],
            java_home: Some(dir.clone()),
            common_dirs: vec![],
        };
        assert!(detect_with_search(&search).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn is_managed_java_path_only_inside_runtimes_dir() {
        let dir = std::env::temp_dir().join(format!(
            "stratus-java-test-managed-path-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let managed_java = dir
            .join("java")
            .join("java-runtime-gamma")
            .join("17.0.2")
            .join("bin")
            .join("java");
        std::fs::create_dir_all(managed_java.parent().unwrap()).unwrap();
        std::fs::write(&managed_java, b"fake").unwrap();
        // A sibling that only shares a string prefix with `java/`
        // is NOT managed.
        let evil_java = dir.join("java-evil").join("bin").join("java");
        std::fs::create_dir_all(evil_java.parent().unwrap()).unwrap();
        std::fs::write(&evil_java, b"fake").unwrap();
        // A `..` escape out of the runtimes directory is NOT
        // managed, even when the target exists.
        let outside_java = dir.join("bin").join("java");
        std::fs::create_dir_all(outside_java.parent().unwrap()).unwrap();
        std::fs::write(&outside_java, b"fake").unwrap();
        let escape = dir
            .join("java")
            .join("java-runtime-gamma")
            .join("..")
            .join("..")
            .join("bin")
            .join("java");
        assert!(is_managed_java_path(&dir, &managed_java));
        assert!(!is_managed_java_path(&dir, &evil_java));
        assert!(!is_managed_java_path(&dir, &escape));
        // A path that does not exist is never managed.
        assert!(!is_managed_java_path(
            &dir,
            &dir.join("java").join("missing").join("bin").join("java")
        ));
        // No `java/` directory at all: nothing is managed.
        assert!(!is_managed_java_path(
            &dir.join("empty-root"),
            &managed_java
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A Java found through a system search (JAVA_HOME here) is
    /// invisible to the managed-only detection the launcher uses
    /// for launches: the managed list only ever looks under
    /// `<data-root>/java/`.
    #[test]
    #[cfg(unix)]
    fn managed_detection_ignores_system_java() {
        let dir = std::env::temp_dir().join(format!(
            "stratus-java-test-managed-only-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let system_home = dir.join("system-jdk");
        let system_bin = system_home.join("bin");
        std::fs::create_dir_all(&system_bin).unwrap();
        fake_java(
            &system_bin,
            "21.0.2",
            "OpenJDK Runtime Environment Temurin-21.0.2+13",
            "amd64",
        );
        // The system search finds it...
        let search = SearchConfig {
            path_dirs: vec![],
            java_home: Some(system_home.clone()),
            common_dirs: vec![],
        };
        let system = detect_with_search(&search);
        assert_eq!(system.len(), 1);
        assert_eq!(system[0].version_major, 21);
        // ...but the managed-only detection does not: no runtime
        // has been downloaded into `<data-root>/java/` yet.
        assert!(managed_java_installations(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
