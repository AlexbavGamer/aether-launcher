//! Shared loader types: version listings and normalized profiles.

use std::collections::HashSet;

use launcher_core::LoaderType;
use metadata_parser::{Arguments, Library, VersionJson};
use serde::{Deserialize, Serialize};

use crate::maven::parse_coordinates;

/// One loader version available for a Minecraft version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoaderVersion {
    /// Loader version as published, e.g. `0.16.9` (Fabric),
    /// `47.2.0` (Forge) or `21.1.133` (NeoForge).
    pub version: String,
    /// `true` when the upstream marks the version stable.
    pub stable: bool,
    /// `true` for the upstream's recommended build, when the
    /// upstream publishes one (Forge promotions).
    pub recommended: bool,
    /// Minimum Java major the loader itself requires, when the
    /// upstream publishes it (Fabric's `launcherMeta`). The
    /// Minecraft version's own requirement usually dominates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_java_version: Option<u32>,
}

/// The profile id a loader installs for a Minecraft version — the
/// directory name under `.minecraft/versions/` and the `id` of the
/// profile JSON. This is the id the loader's own metadata uses:
/// Fabric/Quilt put the loader first
/// (`fabric-loader-0.16.9-1.21.1`), Forge puts the game version
/// first (`1.20.1-forge-47.2.0`) and NeoForge uses only the loader
/// version (`neoforge-21.1.133`).
pub fn profile_id(kind: LoaderType, mc_version: &str, loader_version: &str) -> String {
    match kind {
        LoaderType::Fabric => format!("fabric-loader-{loader_version}-{mc_version}"),
        LoaderType::Quilt => format!("quilt-loader-{loader_version}-{mc_version}"),
        LoaderType::Forge => format!("{mc_version}-forge-{loader_version}"),
        LoaderType::NeoForge => format!("neoforge-{loader_version}"),
    }
}

/// A loader profile, normalized from the loader's own format into
/// the shapes the rest of Stratus already understands.
///
/// The raw formats differ per loader (Fabric's meta profile carries
/// `sha1`/`size` next to each library, Quilt's only `name` + maven
/// base URL, the Prism Meta publishes a full version JSON for
/// Forge/NeoForge), so parsing lives in the per-loader adapters and
/// produces this single normalized form. Every library ends up
/// with a `downloads.artifact` (path + URL + SHA-1/size when the
/// upstream provides them; empty SHA-1 / size 0 means "unknown —
/// verify with the maven `.sha1` sidecar or accept unverified").
#[derive(Debug, Clone, PartialEq)]
pub struct LoaderProfile {
    /// Profile id, e.g. `fabric-loader-0.16.9-1.21.1`.
    pub id: String,
    /// Minecraft version this profile extends, e.g. `1.21.1`.
    pub inherits_from: String,
    /// Main class that replaces the Vanilla one at launch.
    pub main_class: String,
    /// Libraries the loader adds (appended after the Vanilla
    /// libraries at launch, in this order).
    pub libraries: Vec<Library>,
    /// Installer files (Forge/NeoForge only): the installer jar
    /// plus the installer tooling from the Prism Meta's
    /// `mavenFiles`, downloaded to the libraries directory with
    /// the same hash/size validation as `libraries` — but **not**
    /// part of the launch classpath. The ForgeWrapper loads them
    /// from the libraries directory at launch (see
    /// `forgewrapper`); they are persisted in the profile JSON
    /// as well as recorded in SQLite, so `verify_loader_install`
    /// can check them (above all the `@zip` processor inputs)
    /// from the profile on disk. Empty for Fabric/Quilt.
    pub maven_files: Vec<Library>,
    /// Extra JVM / game arguments (appended after the Vanilla
    /// arguments at launch).
    pub arguments: Arguments,
    /// LaunchWrapper tweak classes (`+tweakers`, Forge
    /// pre-1.13): passed as `--tweakClass <class>` game
    /// arguments at launch. Empty for Fabric/Quilt and for
    /// modern Forge/NeoForge, which never carry tweakers.
    pub tweakers: Vec<String>,
}

impl LoaderProfile {
    /// The profile as a version-JSON-shaped document, for
    /// persistence under `.minecraft/versions/<id>/<id>.json` and
    /// for reuse by `library-resolver` (natives) and
    /// `merge_into_version`. It is *not* a full Vanilla version
    /// JSON: it has no client download, no asset index and no
    /// `javaVersion` — those come from the inherited Vanilla
    /// version.
    pub fn to_version_json(&self) -> VersionJson {
        VersionJson {
            id: self.id.clone(),
            version_type: "release".to_string(),
            time: None,
            release_time: None,
            main_class: self.main_class.clone(),
            inherits_from: Some(self.inherits_from.clone()),
            assets: None,
            asset_index: None,
            downloads: None,
            libraries: self.libraries.clone(),
            // Persisted with the profile (not launch classpath):
            // `verify_loader_install` re-reads the profile from
            // disk and checks the installer files from here, so
            // an install left behind by the old code — whose
            // profile has no `mavenFiles` — fails verification
            // instead of crashing at launch.
            maven_files: self.maven_files.clone(),
            java_version: None,
            arguments: Some(self.arguments.clone()),
            minecraft_arguments: None,
            tweakers: self.tweakers.clone(),
            minimum_launcher_version: None,
        }
    }
}

/// The merge key of a library: its Maven `group:artifact`,
/// plus the classifier and extension when present (they change
/// the artifact file). The version is deliberately NOT part of
/// the key: when the loader lists the same artifact at another
/// version, the loader's entry wins — the loader was tested
/// against it — the same rule the official launcher applies
/// when a child version overrides a parent library. A name
/// that does not parse as Maven coordinates keys on the whole
/// string, so two identical unparseable names still collapse
/// and an unparseable name never collides with a parsed one.
fn library_merge_key(name: &str) -> String {
    match parse_coordinates(name) {
        Some((group, artifact, _, classifier, extension)) => {
            let mut key = format!("{group}:{artifact}");
            if let Some(classifier) = classifier {
                key.push(':');
                key.push_str(&classifier);
            }
            if let Some(extension) = extension {
                key.push('@');
                key.push_str(&extension);
            }
            key
        }
        None => name.to_string(),
    }
}

/// Merge a loader profile into a Vanilla version JSON for launch:
/// the loader's main class wins, its libraries are appended after
/// the Vanilla libraries (in profile order) and its arguments are
/// appended after the Vanilla arguments. Everything else (client
/// JAR, asset index, Java requirement, `id`) stays Vanilla — in
/// particular the merged `id` is the Vanilla version id, so the
/// launch paths built from it keep working.
///
/// Libraries are deduplicated by Maven artifact (the
/// `library_merge_key` helper above): a loader library whose
/// artifact the Vanilla version already lists *replaces* the
/// Vanilla entry instead of duplicating it. Without this, a
/// NeoForge profile whose libraries repeat Vanilla's — e.g.
/// NeoForge 21.1.266 lists the same
/// `com.google.code.gson:gson:2.10.1` (and seven others) as
/// Vanilla 1.21.1 — put the same JAR twice on the launch
/// classpath, and ModLauncher's `UnionFileSystem` refused the
/// launch with `IllegalStateException: Duplicate key ...`. The
/// loader's entry is the one kept (and the loader's version
/// wins on a version conflict): it is the version the loader
/// was tested against. A profile that lists the same artifact
/// twice collapses to its first entry. Vanilla/Fabric/Quilt
/// merges are unaffected in practice — their profiles share no
/// artifact with the Vanilla libraries — but the rule applies
/// to every loader the same way.
pub fn merge_into_version(base: &VersionJson, profile: &LoaderProfile) -> VersionJson {
    let mut merged = base.clone();
    merged.main_class = profile.main_class.clone();
    merged.tweakers = profile.tweakers.clone();
    let profile_keys: HashSet<String> = profile
        .libraries
        .iter()
        .map(|lib| library_merge_key(&lib.name))
        .collect();
    merged
        .libraries
        .retain(|lib| !profile_keys.contains(&library_merge_key(&lib.name)));
    let mut seen: HashSet<String> = HashSet::new();
    for lib in &profile.libraries {
        if seen.insert(library_merge_key(&lib.name)) {
            merged.libraries.push(lib.clone());
        }
    }
    match merged.arguments.as_mut() {
        Some(arguments) => {
            arguments.jvm.extend(profile.arguments.jvm.iter().cloned());
            arguments
                .game
                .extend(profile.arguments.game.iter().cloned());
        }
        None => {
            // Legacy base (pre-1.13): no `arguments`, only the
            // single-string `minecraftArguments`. Keep it — the
            // launch reads game arguments from that string when
            // `arguments` is absent — and append the profile's
            // plain game arguments to it, so the Vanilla legacy
            // arguments (--username, --gameDir, ...) survive the
            // merge instead of being dropped with the string.
            // Ruled game arguments cannot be carried this way
            // (rules need the `arguments` machinery to evaluate)
            // and are skipped; real legacy Forge profiles carry
            // no game arguments at all (their tweakers travel in
            // `tweakers`, above), and no JVM arguments either —
            // a profile with JVM arguments for a legacy base
            // would lose them, and there is no channel for them
            // in the legacy launch.
            match merged.minecraft_arguments.as_mut() {
                Some(raw) => {
                    for arg in &profile.arguments.game {
                        if let metadata_parser::ArgumentValue::Plain(text) = arg {
                            if !raw.is_empty() {
                                raw.push(' ');
                            }
                            raw.push_str(text);
                        }
                    }
                }
                // Neither `arguments` nor `minecraftArguments`:
                // no real version JSON looks like this, but take
                // the profile's arguments rather than launching
                // with none at all.
                None => {
                    merged.arguments = Some(profile.arguments.clone());
                }
            }
        }
    }
    merged
}
