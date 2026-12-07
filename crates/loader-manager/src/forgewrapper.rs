//! ForgeWrapper launch protocol (Forge/NeoForge via the Prism
//! Meta).
//!
//! The Prism Meta version JSON is **not** a game profile: its
//! `mainClass` is ForgeWrapper's
//! (`io.github.zekerzhayard.forgewrapper.installer.Main`), its
//! `libraries` are the *install* classpath (ForgeWrapper itself
//! plus ModLauncher, ASM, …) and its `mavenFiles` are the
//! installer jar plus the installer tooling (installertools and
//! the processor libraries). The game is launched **through**
//! the ForgeWrapper, exactly like Prism Launcher does —
//! Stratus never runs the official standalone installer
//! (`SimpleInstaller --install-client`), and never reimplements
//! the installer's processor pipeline (DOWNLOAD_MOJMAPS,
//! MCP_DATA, MERGE_MAPPING, BUNDLER_EXTRACT, …): the wrapper
//! runs the Forge installer's own code, loaded from the
//! installer jar, at first launch.
//!
//! At launch the wrapper (verified against the real
//! `ForgeWrapper-prism-2026-08-01.jar` shipped by the Meta) does,
//! in order:
//!
//! 1. read the Forge/NeoForge version from the game arguments
//!    (`--fml.neoForgeVersion` / `--fml.forgeVersion` plus
//!    `--fml.mcVersion`, and `--fml.forgeGroup` for Forge);
//! 2. locate the installer jar under the libraries directory at
//!    its Maven path (`<group>/<artifact>/<version>/<artifact>-<version>-installer.jar`);
//! 3. locate the Vanilla client jar at the Maven path
//!    `com/mojang/minecraft/<mc>/minecraft-<mc>-client.jar`
//!    (the MultiMC/Prism layout — **not** the Vanilla
//!    `versions/<mc>/<mc>.jar` path Stratus installs to, which
//!    the wrapper never looks at);
//! 4. read `install_profile.json` from the installer jar and
//!    run the install (processors, mappings, libraries) when
//!    its output files are missing;
//! 5. add the generated profile's libraries to the classpath
//!    and invoke `BootstrapLauncher`.
//!
//! Steps 2 and 3 are what failed before this module existed:
//! Stratus never downloaded `mavenFiles` and never placed the
//! client jar at the Maven path, so the wrapper threw
//! `RuntimeException: Unable to detect the forge installer!`
//! at launch — after the install had "succeeded". The install
//! now downloads the `mavenFiles` and copies the Vanilla client
//! jar to the Maven path, and [`check_wrapper_prerequisites`]
//! verifies the detection inputs (main class, `--fml.*`
//! arguments, installer jar and client jar on disk, and every
//! recorded installer file — above all the `@zip` processor
//! inputs, `neoform` / `mcp_config`, at the Maven paths the
//! installer expects) before anything is promoted — and again
//! in `verify_loader_install` against the real instance
//! directory, so an install left behind by the old code fails
//! verification honestly instead of crashing at launch.
//!
//! Running the installer jar's code inside the wrapper at
//! launch executes third-party Java (Forge/NeoForge's own
//! installer) in the game process. That is exactly what Prism
//! Launcher does and the only way the Meta was designed to
//! work; the alternative is no automatic Forge/NeoForge
//! install at all. The official standalone installer is still
//! never invoked. Forge asks users who automate its
//! installation to support the project:
//! <https://www.patreon.com/LexManos/>.

use launcher_core::LoaderType;
use metadata_parser::ArgumentValue;

use crate::error::{LoaderError, Result};
use crate::maven::maven_path;
use crate::model::LoaderProfile;

/// The ForgeWrapper launch main class — the main class of every
/// Forge/NeoForge profile installed from the Prism Meta.
pub const FORGEWRAPPER_MAIN_CLASS: &str = "io.github.zekerzhayard.forgewrapper.installer.Main";

/// The classic LaunchWrapper main class — the main class of
/// every Forge profile for Minecraft pre-1.13. Those versions
/// launch straight through LaunchWrapper with `--tweakClass`
/// (no installer jar, no ForgeWrapper); see `meta.rs`.
pub const LAUNCHWRAPPER_MAIN_CLASS: &str = "net.minecraft.launchwrapper.Launch";

/// Maven coordinates of the installer jar for a loader version,
/// e.g. `net.neoforged:neoforge:21.1.133:installer` or
/// `net.minecraftforge:forge:1.20.1-47.2.0:installer`. Fabric/
/// Quilt have no installer: `None`.
pub fn installer_coordinate(
    kind: LoaderType,
    mc_version: &str,
    loader_version: &str,
) -> Option<String> {
    match kind {
        LoaderType::Forge => Some(format!(
            "net.minecraftforge:forge:{mc_version}-{loader_version}:installer"
        )),
        LoaderType::NeoForge => Some(format!("net.neoforged:neoforge:{loader_version}:installer")),
        _ => None,
    }
}

/// Maven path of the installer jar under a libraries directory,
/// e.g. `net/neoforged/neoforge/21.1.133/neoforge-21.1.133-installer.jar`.
/// This is the path the ForgeWrapper detector builds from the
/// `--fml.*` arguments.
pub fn installer_maven_path(
    kind: LoaderType,
    mc_version: &str,
    loader_version: &str,
) -> Option<String> {
    installer_coordinate(kind, mc_version, loader_version)
        .and_then(|coordinate| maven_path(&coordinate))
}

/// Maven path of the Vanilla client jar as the ForgeWrapper
/// detector expects it:
/// `com/mojang/minecraft/<mc>/minecraft-<mc>-client.jar`.
/// Stratus's Vanilla install puts the client at
/// `versions/<mc>/<mc>.jar` instead, so the loader install
/// copies it to this path (see `install_steps` in
/// `instance-manager`).
pub fn minecraft_client_maven_path(mc_version: &str) -> String {
    format!("com/mojang/minecraft/{mc_version}/minecraft-{mc_version}-client.jar")
}

/// The installer entry of a parsed profile's `maven_files`
/// (classifier `installer`), if the profile carries any.
pub fn installer_library(profile: &LoaderProfile) -> Option<&metadata_parser::Library> {
    profile.maven_files.iter().find(|library| {
        crate::maven::parse_coordinates(&library.name)
            .map(|(_, _, _, classifier, _)| classifier.as_deref() == Some("installer"))
            .unwrap_or(false)
    })
}

/// Value of a `--flag <value>` game argument, from the profile's
/// plain game arguments (`ArgumentValue::Plain` only — the Meta
/// publishes plain tokens).
fn arg_value<'a>(args: &'a [ArgumentValue], flag: &str) -> Option<&'a str> {
    let plain: Vec<&str> = args
        .iter()
        .filter_map(|a| match a {
            ArgumentValue::Plain(s) => Some(s.as_str()),
            _ => None,
        })
        .collect();
    plain
        .iter()
        .position(|token| *token == flag)
        .and_then(|i| plain.get(i + 1).copied())
}

/// Check the `--fml.*` game arguments the ForgeWrapper needs to
/// locate the installer jar: `--fml.mcVersion` must equal the
/// game version, and the loader version flag must equal the
/// loader version (`--fml.neoForgeVersion` for NeoForge,
/// `--fml.forgeVersion` plus `--fml.forgeGroup` for Forge).
fn check_forgewrapper_args(
    kind: LoaderType,
    profile: &LoaderProfile,
    mc_version: &str,
    loader_version: &str,
) -> Result<()> {
    let args = &profile.arguments.game;
    let mc = arg_value(args, "--fml.mcVersion");
    if mc != Some(mc_version) {
        return Err(LoaderError::Validation(format!(
            "the {} profile has no --fml.mcVersion {mc_version} game argument, \
             so the ForgeWrapper cannot locate the installer jar at launch",
            kind.as_str()
        )));
    }
    match kind {
        LoaderType::NeoForge => {
            if arg_value(args, "--fml.neoForgeVersion") != Some(loader_version) {
                return Err(LoaderError::Validation(format!(
                    "the NeoForge profile has no --fml.neoForgeVersion {loader_version} \
                     game argument, so the ForgeWrapper cannot locate the installer jar at launch"
                )));
            }
        }
        LoaderType::Forge => {
            if arg_value(args, "--fml.forgeVersion") != Some(loader_version) {
                return Err(LoaderError::Validation(format!(
                    "the Forge profile has no --fml.forgeVersion {loader_version} \
                     game argument, so the ForgeWrapper cannot locate the installer jar at launch"
                )));
            }
            if arg_value(args, "--fml.forgeGroup") != Some("net.minecraftforge") {
                return Err(LoaderError::Validation(
                    "the Forge profile has no --fml.forgeGroup net.minecraftforge game \
                     argument, so the ForgeWrapper cannot locate the installer jar at launch"
                        .to_string(),
                ));
            }
        }
        _ => {}
    }
    Ok(())
}

/// Verify everything the ForgeWrapper needs to launch, against
/// a libraries directory (staging during install, the shared
/// libraries root in `verify_loader_install`):
///
/// - the profile's main class is the ForgeWrapper (the Meta
///   profile is a *launch-through-the-wrapper* profile, never a
///   `BootstrapLauncher` profile);
/// - the `--fml.*` arguments are present (see
///   [`check_forgewrapper_args`]);
/// - the installer jar is present at its Maven path under
///   `libraries_root`;
/// - the Vanilla client jar is present at its Maven path under
///   `libraries_root`;
/// - the profile records installer files (`maven_files`), and
///   every one of them — in particular the `@zip` processor
///   inputs (`neoform` for NeoForge, `mcp_config` for Forge)
///   — is present at its Maven path under `libraries_root`. A
///   missing processor input fails here instead of crashing the
///   launch with the installer's "Input does not exist".
///
/// Fabric/Quilt have no wrapper: always `Ok` for them. Any
/// failure is a `Validation` error naming the missing piece and
/// telling the user to reinstall the loader — the install must
/// never be marked complete when the launch would fail with
/// "Unable to detect the forge installer!". A wrapper profile
/// with no recorded installer files at all is the shape an
/// install left behind by the old code has (its profile JSON
/// was written before `mavenFiles` were persisted): it fails
/// here with that diagnosis instead of crashing at launch.
pub fn check_wrapper_prerequisites(
    kind: LoaderType,
    profile: &LoaderProfile,
    libraries_root: &std::path::Path,
    mc_version: &str,
    loader_version: &str,
) -> Result<()> {
    if !matches!(kind, LoaderType::Forge | LoaderType::NeoForge) {
        return Ok(());
    }
    if profile.main_class == LAUNCHWRAPPER_MAIN_CLASS {
        // Classic pre-1.13 Forge: no installer jar, no `--fml.*`
        // arguments, no Maven-path client copy — the game launches
        // straight through LaunchWrapper with `--tweakClass`.
        // The only launch prerequisite is the tweak class list;
        // the libraries themselves are checked by the staging
        // verification (install) and `validate_installed_profile`
        // (verify), like every other library.
        if profile.tweakers.is_empty() {
            return Err(LoaderError::Validation(format!(
                "the {} profile has main class {LAUNCHWRAPPER_MAIN_CLASS} but no tweak classes (+tweakers) — the LaunchWrapper has nothing to launch; install the loader again",
                kind.as_str()
            )));
        }
        return Ok(());
    }
    if profile.main_class != FORGEWRAPPER_MAIN_CLASS {
        return Err(LoaderError::Validation(format!(
            "the {} profile has main class {}, expected the ForgeWrapper launch class {}; \
             the Prism Meta profile launches through the ForgeWrapper, it is not a game profile",
            kind.as_str(),
            profile.main_class,
            FORGEWRAPPER_MAIN_CLASS
        )));
    }
    check_forgewrapper_args(kind, profile, mc_version, loader_version)?;
    // No recorded installer files: the install predates the
    // `mavenFiles` persistence (or the profile was placed by
    // hand) — the wrapper has nothing to detect, and the
    // installer jar / processor inputs cannot be checked below.
    if profile.maven_files.is_empty() {
        return Err(LoaderError::Validation(format!(
            "the {} profile records no installer files (mavenFiles) — \
             the ForgeWrapper needs the installer jar and its tooling to launch; \
             install the loader again",
            kind.as_str()
        )));
    }
    let Some(installer_path) = installer_maven_path(kind, mc_version, loader_version) else {
        return Err(LoaderError::Validation(format!(
            "cannot build the installer path for {} {loader_version}",
            kind.as_str()
        )));
    };
    let installer_jar = libraries_root.join(&installer_path);
    if !installer_jar.is_file() {
        return Err(LoaderError::Validation(format!(
            "the {} installer jar is missing at libraries/{installer_path} — \
             the ForgeWrapper cannot launch without it; install the loader again",
            kind.as_str()
        )));
    }
    let client_path = minecraft_client_maven_path(mc_version);
    let client_jar = libraries_root.join(&client_path);
    if !client_jar.is_file() {
        return Err(LoaderError::Validation(format!(
            "the Minecraft client jar is missing at libraries/{client_path} — \
             the ForgeWrapper cannot locate the Minecraft jar at launch; install the loader again"
        )));
    }
    // Every recorded installer file must be on disk at its
    // Maven path — the installer runs its processors at first
    // launch, and a missing input (the `@zip` processor inputs
    // above all) fails the launch with "Input does not exist"
    // after the install has already been marked complete.
    for file in &profile.maven_files {
        let Some(artifact) = file.downloads.as_ref().and_then(|d| d.artifact.as_ref()) else {
            continue;
        };
        let path = libraries_root.join(&artifact.path);
        if !path.is_file() {
            return Err(LoaderError::Validation(format!(
                "the {} installer file {} is missing at libraries/{} — \
                 the ForgeWrapper cannot launch without it; install the loader again",
                kind.as_str(),
                file.name,
                artifact.path
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use metadata_parser::{Arguments, Artifact, Library, LibraryDownloads};

    fn profile_with_args(main_class: &str, game_args: &[&str]) -> LoaderProfile {
        LoaderProfile {
            id: "x".to_string(),
            inherits_from: "1.21.1".to_string(),
            main_class: main_class.to_string(),
            libraries: vec![],
            maven_files: vec![],
            arguments: Arguments {
                jvm: vec![],
                game: game_args
                    .iter()
                    .map(|a| ArgumentValue::Plain(a.to_string()))
                    .collect(),
            },
            tweakers: vec![],
        }
    }

    fn maven_file(name: &str, path: &str) -> Library {
        Library {
            name: name.to_string(),
            downloads: Some(LibraryDownloads {
                artifact: Some(Artifact {
                    path: path.to_string(),
                    sha1: String::new(),
                    size: 0,
                    url: "https://example.invalid/x".to_string(),
                    unverified: false,
                }),
                classifiers: None,
            }),
            rules: None,
            natives: None,
            extract: None,
        }
    }

    /// A NeoForge wrapper profile with the installer files the
    /// real Meta 21.1.133 profile records: the installer jar plus
    /// the `@zip` processor input (neoform) at its Maven path.
    fn wrapper_profile() -> LoaderProfile {
        let mut profile = profile_with_args(
            FORGEWRAPPER_MAIN_CLASS,
            &[
                "--fml.neoForgeVersion",
                "21.1.133",
                "--fml.mcVersion",
                "1.21.1",
            ],
        );
        profile.maven_files = vec![
            maven_file(
                "net.neoforged:neoforge:21.1.133:installer",
                "net/neoforged/neoforge/21.1.133/neoforge-21.1.133-installer.jar",
            ),
            maven_file(
                "net.neoforged:neoform:1.21.1-20240808.144430@zip",
                "net/neoforged/neoform/1.21.1-20240808.144430/neoform-1.21.1-20240808.144430.zip",
            ),
        ];
        profile
    }

    fn write_file(path: &std::path::Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"x").unwrap();
    }

    #[test]
    fn installer_coordinates_and_paths() {
        assert_eq!(
            installer_coordinate(LoaderType::NeoForge, "1.21.1", "21.1.133").as_deref(),
            Some("net.neoforged:neoforge:21.1.133:installer")
        );
        assert_eq!(
            installer_maven_path(LoaderType::NeoForge, "1.21.1", "21.1.133").as_deref(),
            Some("net/neoforged/neoforge/21.1.133/neoforge-21.1.133-installer.jar")
        );
        assert_eq!(
            installer_coordinate(LoaderType::Forge, "1.20.1", "47.2.0").as_deref(),
            Some("net.minecraftforge:forge:1.20.1-47.2.0:installer")
        );
        assert_eq!(
            installer_maven_path(LoaderType::Forge, "1.20.1", "47.2.0").as_deref(),
            Some("net/minecraftforge/forge/1.20.1-47.2.0/forge-1.20.1-47.2.0-installer.jar")
        );
        assert_eq!(
            installer_coordinate(LoaderType::Fabric, "1.21.1", "0.16.9"),
            None
        );
        assert_eq!(
            installer_maven_path(LoaderType::Quilt, "1.21.1", "0.27.1"),
            None
        );
    }

    #[test]
    fn minecraft_client_maven_path_matches_multimc_layout() {
        assert_eq!(
            minecraft_client_maven_path("1.21.1"),
            "com/mojang/minecraft/1.21.1/minecraft-1.21.1-client.jar"
        );
        assert_eq!(
            minecraft_client_maven_path("1.20.1"),
            "com/mojang/minecraft/1.20.1/minecraft-1.20.1-client.jar"
        );
    }

    #[test]
    fn forgewrapper_args_accept_the_real_meta_arguments() {
        let neoforge = profile_with_args(
            FORGEWRAPPER_MAIN_CLASS,
            &[
                "--fml.neoForgeVersion",
                "21.1.133",
                "--fml.fmlVersion",
                "4.0.38",
                "--fml.mcVersion",
                "1.21.1",
                "--launchTarget",
                "forgeclient",
            ],
        );
        assert!(
            check_forgewrapper_args(LoaderType::NeoForge, &neoforge, "1.21.1", "21.1.133").is_ok()
        );

        let forge = profile_with_args(
            FORGEWRAPPER_MAIN_CLASS,
            &[
                "--launchTarget",
                "forgeclient",
                "--fml.forgeVersion",
                "47.2.0",
                "--fml.mcVersion",
                "1.20.1",
                "--fml.forgeGroup",
                "net.minecraftforge",
            ],
        );
        assert!(check_forgewrapper_args(LoaderType::Forge, &forge, "1.20.1", "47.2.0").is_ok());
    }

    #[test]
    fn forgewrapper_args_reject_missing_or_wrong_flags() {
        let no_mc = profile_with_args(
            FORGEWRAPPER_MAIN_CLASS,
            &[
                "--fml.neoForgeVersion",
                "21.1.133",
                "--launchTarget",
                "forgeclient",
            ],
        );
        assert!(
            check_forgewrapper_args(LoaderType::NeoForge, &no_mc, "1.21.1", "21.1.133").is_err()
        );

        let wrong_version = profile_with_args(
            FORGEWRAPPER_MAIN_CLASS,
            &[
                "--fml.neoForgeVersion",
                "21.1.130",
                "--fml.mcVersion",
                "1.21.1",
            ],
        );
        assert!(
            check_forgewrapper_args(LoaderType::NeoForge, &wrong_version, "1.21.1", "21.1.133")
                .is_err()
        );

        let no_group = profile_with_args(
            FORGEWRAPPER_MAIN_CLASS,
            &["--fml.forgeVersion", "47.2.0", "--fml.mcVersion", "1.20.1"],
        );
        assert!(check_forgewrapper_args(LoaderType::Forge, &no_group, "1.20.1", "47.2.0").is_err());
    }

    #[test]
    fn prerequisites_accept_a_complete_wrapper_setup() {
        let dir = std::env::temp_dir().join("stratus-forgewrapper-ok");
        let _ = std::fs::remove_dir_all(&dir);
        write_file(
            &dir.join("libraries/net/neoforged/neoforge/21.1.133/neoforge-21.1.133-installer.jar"),
        );
        write_file(&dir.join("libraries/com/mojang/minecraft/1.21.1/minecraft-1.21.1-client.jar"));
        write_file(&dir.join(
            "libraries/net/neoforged/neoform/1.21.1-20240808.144430/neoform-1.21.1-20240808.144430.zip",
        ));
        let profile = wrapper_profile();
        assert!(
            check_wrapper_prerequisites(
                LoaderType::NeoForge,
                &profile,
                &dir.join("libraries"),
                "1.21.1",
                "21.1.133"
            )
            .is_ok()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prerequisites_reject_a_bootstrap_launcher_profile() {
        // The generated profile (BootstrapLauncher) is what the
        // installer writes — it is NOT what the Meta install
        // persists. Accepting it here would reintroduce the
        // original bug in the other direction.
        let dir = std::env::temp_dir().join("stratus-forgewrapper-bad-main");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let profile = profile_with_args(
            "cpw.mods.bootstraplauncher.BootstrapLauncher",
            &[
                "--fml.neoForgeVersion",
                "21.1.133",
                "--fml.mcVersion",
                "1.21.1",
            ],
        );
        let err = check_wrapper_prerequisites(
            LoaderType::NeoForge,
            &profile,
            &dir.join("libraries"),
            "1.21.1",
            "21.1.133",
        )
        .unwrap_err();
        assert!(err.to_string().contains("ForgeWrapper"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prerequisites_reject_a_missing_installer_jar() {
        let dir = std::env::temp_dir().join("stratus-forgewrapper-no-installer");
        let _ = std::fs::remove_dir_all(&dir);
        // Client jar and processor input present, installer jar
        // missing: the exact state the old install left behind.
        write_file(&dir.join("libraries/com/mojang/minecraft/1.21.1/minecraft-1.21.1-client.jar"));
        write_file(&dir.join(
            "libraries/net/neoforged/neoform/1.21.1-20240808.144430/neoform-1.21.1-20240808.144430.zip",
        ));
        let profile = wrapper_profile();
        let err = check_wrapper_prerequisites(
            LoaderType::NeoForge,
            &profile,
            &dir.join("libraries"),
            "1.21.1",
            "21.1.133",
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("installer jar is missing"),
            "{err}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prerequisites_reject_a_missing_client_jar() {
        let dir = std::env::temp_dir().join("stratus-forgewrapper-no-client");
        let _ = std::fs::remove_dir_all(&dir);
        write_file(
            &dir.join("libraries/net/neoforged/neoforge/21.1.133/neoforge-21.1.133-installer.jar"),
        );
        write_file(&dir.join(
            "libraries/net/neoforged/neoform/1.21.1-20240808.144430/neoform-1.21.1-20240808.144430.zip",
        ));
        let profile = wrapper_profile();
        let err = check_wrapper_prerequisites(
            LoaderType::NeoForge,
            &profile,
            &dir.join("libraries"),
            "1.21.1",
            "21.1.133",
        )
        .unwrap_err();
        assert!(err.to_string().contains("client jar is missing"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prerequisites_reject_a_missing_neoform_zip() {
        // The regression from the live report: installer jar and
        // client jar present, but the `@zip` processor input
        // (neoform) missing — the installer failed at launch
        // with "Input does not exist" after the install had
        // "succeeded". The prerequisite check must catch it.
        let dir = std::env::temp_dir().join("stratus-forgewrapper-no-neoform");
        let _ = std::fs::remove_dir_all(&dir);
        write_file(
            &dir.join("libraries/net/neoforged/neoforge/21.1.133/neoforge-21.1.133-installer.jar"),
        );
        write_file(&dir.join("libraries/com/mojang/minecraft/1.21.1/minecraft-1.21.1-client.jar"));
        let profile = wrapper_profile();
        let err = check_wrapper_prerequisites(
            LoaderType::NeoForge,
            &profile,
            &dir.join("libraries"),
            "1.21.1",
            "21.1.133",
        )
        .unwrap_err();
        let message = err.to_string();
        assert!(message.contains("neoform"), "{message}");
        assert!(
            message.contains(
                "net/neoforged/neoform/1.21.1-20240808.144430/neoform-1.21.1-20240808.144430.zip"
            ),
            "{message}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prerequisites_reject_a_wrapper_profile_without_recorded_installer_files() {
        // The shape an install left behind by the old code has:
        // a ForgeWrapper profile whose JSON was written before
        // `mavenFiles` were persisted — installer jar and client
        // jar may even be on disk, but nothing records the
        // installer files, so the wrapper cannot be trusted to
        // launch. Fail here instead of crashing at launch.
        let dir = std::env::temp_dir().join("stratus-forgewrapper-no-maven-files");
        let _ = std::fs::remove_dir_all(&dir);
        write_file(
            &dir.join("libraries/net/neoforged/neoforge/21.1.133/neoforge-21.1.133-installer.jar"),
        );
        write_file(&dir.join("libraries/com/mojang/minecraft/1.21.1/minecraft-1.21.1-client.jar"));
        let profile = profile_with_args(
            FORGEWRAPPER_MAIN_CLASS,
            &[
                "--fml.neoForgeVersion",
                "21.1.133",
                "--fml.mcVersion",
                "1.21.1",
            ],
        );
        assert!(
            profile.maven_files.is_empty(),
            "test setup: profile must record no installer files"
        );
        let err = check_wrapper_prerequisites(
            LoaderType::NeoForge,
            &profile,
            &dir.join("libraries"),
            "1.21.1",
            "21.1.133",
        )
        .unwrap_err();
        assert!(err.to_string().contains("no installer files"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prerequisites_are_a_noop_for_fabric_and_quilt() {
        let profile = profile_with_args("net.fabricmc.loader.impl.launch.knot.KnotClient", &[]);
        assert!(
            check_wrapper_prerequisites(
                LoaderType::Fabric,
                &profile,
                std::path::Path::new("/nonexistent"),
                "1.21.1",
                "0.16.9"
            )
            .is_ok()
        );
    }

    #[test]
    fn prerequisites_accept_a_legacy_launchwrapper_profile() {
        // Classic Forge 1.12.2: no installer jar, no `--fml.*`
        // args, no mavenFiles — the only requirement is the
        // tweak class list. No files need to exist on disk: the
        // libraries are checked by the staging verification.
        let mut profile = profile_with_args(LAUNCHWRAPPER_MAIN_CLASS, &[]);
        profile.tweakers = vec!["net.minecraftforge.fml.common.launcher.FMLTweaker".to_string()];
        assert!(
            check_wrapper_prerequisites(
                LoaderType::Forge,
                &profile,
                std::path::Path::new("/nonexistent"),
                "1.12.2",
                "14.23.5.2860"
            )
            .is_ok()
        );
    }

    #[test]
    fn prerequisites_reject_a_legacy_launchwrapper_profile_without_tweakers() {
        let profile = profile_with_args(LAUNCHWRAPPER_MAIN_CLASS, &[]);
        let err = check_wrapper_prerequisites(
            LoaderType::Forge,
            &profile,
            std::path::Path::new("/nonexistent"),
            "1.12.2",
            "14.23.5.2860",
        )
        .unwrap_err();
        assert!(err.to_string().contains("no tweak classes"), "{err}");
    }
}
