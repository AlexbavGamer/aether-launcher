//! Maven helpers: coordinate → artifact path/URL, and the tiny
//! `maven-metadata.xml` parsing the Forge/NeoForge listings need.
//!
//! No XML library is pulled in for this: the metadata documents
//! are small and regular, and a targeted extractor over
//! `<version>…</version>` elements is easier to audit than a
//! full parser. Anything unexpected is rejected, never unwrapped.

use crate::error::{LoaderError, Result};

/// A parsed Maven coordinate: `(group, artifact, version,
/// classifier, extension)`.
pub type MavenCoordinates = (String, String, String, Option<String>, Option<String>);

/// Split `group:artifact:version[:classifier][@extension]` into
/// its parts. The extension notation comes from the Prism Meta,
/// which publishes processor inputs such as
/// `net.neoforged:neoform:1.21.1-20240808.144430@zip` and
/// `de.oceanlabs.mcp:mcp_config:1.20.1-20230612.114412@zip`:
/// the `@` suffix names the artifact's file extension instead
/// of the default `.jar`, and the version (and the directory
/// built from it) never carries the suffix. Only the last
/// colon-separated part may carry `@extension`; an empty part,
/// an empty extension, a non-alphanumeric extension, or a
/// second `@` all reject the coordinate (return `None`).
pub fn parse_coordinates(name: &str) -> Option<MavenCoordinates> {
    let mut parts = name.split(':');
    let group = parts.next()?;
    let artifact = parts.next()?;
    let version = parts.next()?;
    let classifier = parts.next();
    if parts.next().is_some() {
        return None;
    }
    if group.is_empty() || artifact.is_empty() || version.is_empty() {
        return None;
    }
    // D-1: every part becomes one segment of the Maven path
    // built from the coordinate — a `/` or `\` would add
    // segments, and `.` / `..` would escape the libraries root
    // the path is joined onto. Real Maven coordinates never
    // contain them.
    if !part_is_safe(group)
        || !part_is_safe(artifact)
        || !part_is_safe(version)
        || classifier.is_some_and(|c| !part_is_safe(c))
    {
        return None;
    }
    if group.contains('@') || artifact.contains('@') {
        return None;
    }
    // The `@extension` suffix may only appear on the last
    // colon-separated part: `g:a:v@ext`, or `g:a:v:c@ext`
    // (extension after the classifier). A `@` anywhere else —
    // `g:a:v@ext:c` — is not a coordinate, it is a typo.
    let (version, version_extension) = match classifier {
        Some(_) => {
            if version.contains('@') {
                return None;
            }
            (version, None)
        }
        None => split_extension(version)?,
    };
    let (classifier, classifier_extension) = match classifier {
        Some(classifier) => {
            let (classifier, extension) = split_extension(classifier)?;
            (Some(classifier), extension)
        }
        None => (None, None),
    };
    let extension = version_extension.or(classifier_extension);
    if let Some(classifier) = &classifier {
        if classifier.is_empty() {
            return None;
        }
    }
    Some((
        group.to_string(),
        artifact.to_string(),
        version.to_string(),
        classifier.map(str::to_string),
        extension,
    ))
}

/// `true` when a Maven coordinate part cannot smuggle a path
/// segment: no separator, no NUL, not `.` / `..`.
fn part_is_safe(part: &str) -> bool {
    !part.is_empty() && part != "." && part != ".." && !part.contains(['/', '\\', '\0'])
}

/// Split one colon-separated coordinate part on `@extension`.
/// Returns the head and the extension (`None` when there is no
/// `@`). An extension must be non-empty ASCII alphanumeric —
/// `zip`, `jar`, … — so `v@`, `v@zi/p` and `v@a@b` are rejected.
fn split_extension(part: &str) -> Option<(&str, Option<String>)> {
    match part.split_once('@') {
        Some((head, ext)) => {
            if head.is_empty() || ext.is_empty() || !ext.chars().all(|c| c.is_ascii_alphanumeric())
            {
                return None;
            }
            Some((head, Some(ext.to_string())))
        }
        None => Some((part, None)),
    }
}

/// Maven path of an artifact, e.g.
/// `org/ow2/asm/asm/9.7.1/asm-9.7.1.jar` for
/// `org.ow2.asm:asm:9.7.1`. A classifier becomes
/// `artifact-version-classifier.jar`, and an `@extension`
/// suffix replaces the `.jar` — e.g.
/// `net/neoforged/neoform/1.21.1-20240808.144430/neoform-1.21.1-20240808.144430.zip`
/// for `net.neoforged:neoform:1.21.1-20240808.144430@zip`.
/// The directory always uses the version *without* the suffix.
pub fn maven_path(name: &str) -> Option<String> {
    let (group, artifact, version, classifier, extension) = parse_coordinates(name)?;
    let ext = extension.as_deref().unwrap_or("jar");
    let file = match classifier {
        Some(classifier) => format!("{artifact}-{version}-{classifier}.{ext}"),
        None => format!("{artifact}-{version}.{ext}"),
    };
    Some(format!(
        "{}/{artifact}/{version}/{file}",
        group.replace('.', "/")
    ))
}

/// Full download URL of an artifact from a Maven base URL
/// (`https://maven.fabricmc.net/`). The base must end in `/`;
/// a missing slash is added.
pub fn maven_url(maven_base: &str, name: &str) -> Option<String> {
    let path = maven_path(name)?;
    let base = maven_base.strip_suffix('/').unwrap_or(maven_base);
    Some(format!("{base}/{path}"))
}

/// Extract every `<version>…</version>` value from a
/// `maven-metadata.xml` document, in document order. A document
/// with no versions is an error — it means the upstream changed
/// shape, not that the loader has no versions.
pub fn parse_maven_metadata(text: &str) -> Result<Vec<String>> {
    let mut versions = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("<version>") {
        let after_open = &rest[start + "<version>".len()..];
        let Some(end) = after_open.find("</version>") else {
            return Err(LoaderError::Parse(
                "maven-metadata.xml has an unterminated <version> element".to_string(),
            ));
        };
        let version = after_open[..end].trim();
        if version.is_empty() {
            return Err(LoaderError::Parse(
                "maven-metadata.xml has an empty <version> element".to_string(),
            ));
        }
        versions.push(version.to_string());
        rest = &after_open[end + "</version>".len()..];
    }
    if versions.is_empty() {
        return Err(LoaderError::Parse(
            "maven-metadata.xml has no <version> entries".to_string(),
        ));
    }
    Ok(versions)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maven_path_from_coordinates() {
        assert_eq!(
            maven_path("org.ow2.asm:asm:9.7.1"),
            Some("org/ow2/asm/asm/9.7.1/asm-9.7.1.jar".to_string())
        );
        assert_eq!(
            maven_path("net.fabricmc:sponge-mixin:0.15.4+mixin.0.8.7"),
            Some(
                "net/fabricmc/sponge-mixin/0.15.4+mixin.0.8.7/sponge-mixin-0.15.4+mixin.0.8.7.jar"
                    .to_string()
            )
        );
        assert_eq!(
            maven_path("net.minecraftforge:forge:1.20.1-47.2.0:universal"),
            Some(
                "net/minecraftforge/forge/1.20.1-47.2.0/forge-1.20.1-47.2.0-universal.jar"
                    .to_string()
            )
        );
        assert_eq!(maven_path("bad-name"), None);
        assert_eq!(maven_path("a::1"), None);
        assert_eq!(maven_path("a:b:c:d:e"), None);
        // D-1: a coordinate part is one path segment — a `/`,
        // `\` or `..` in it would escape the libraries root
        // the Maven path is joined onto.
        assert_eq!(maven_path("..:x:1"), None);
        assert_eq!(maven_path("a/b:c:1"), None);
        assert_eq!(maven_path("a:b:1/../2"), None);
        assert_eq!(maven_path("a:b:1\\2"), None);
        assert_eq!(maven_path("a:b:1:.."), None);
        assert_eq!(maven_path("a:b:1:api/../../x"), None);
    }

    #[test]
    fn maven_path_understands_at_extension() {
        // The Prism Meta publishes processor inputs with an
        // `@zip` suffix (the real NeoForge 21.1.133 / Forge
        // 47.2.0 entries): the directory uses the version
        // without the suffix and the file uses `.zip`, never
        // `.jar` — the old code produced
        // `.../1.21.1-20240808.144430@zip/neoform-1.21.1-20240808.144430@zip.jar`,
        // a path the installer never looks at.
        assert_eq!(
            maven_path("net.neoforged:neoform:1.21.1-20240808.144430@zip"),
            Some(
                "net/neoforged/neoform/1.21.1-20240808.144430/neoform-1.21.1-20240808.144430.zip"
                    .to_string()
            )
        );
        assert_eq!(
            maven_path("de.oceanlabs.mcp:mcp_config:1.20.1-20230612.114412@zip"),
            Some(
                "de/oceanlabs/mcp/mcp_config/1.20.1-20230612.114412/mcp_config-1.20.1-20230612.114412.zip"
                    .to_string()
            )
        );
        // Classifier + extension: the classifier stays in the
        // file name, the extension replaces `.jar`.
        assert_eq!(
            maven_path("net.example:tool:1.0:all@zip"),
            Some("net/example/tool/1.0/tool-1.0-all.zip".to_string())
        );
        // Plain classifier behaviour is unchanged.
        assert_eq!(
            maven_path("net.neoforged:mergetool:2.0.3:api"),
            Some("net/neoforged/mergetool/2.0.3/mergetool-2.0.3-api.jar".to_string())
        );
        // Malformed `@` suffixes are rejected, never guessed.
        assert_eq!(maven_path("a:b:1.0@"), None);
        assert_eq!(maven_path("a:b:1.0@zi/p"), None);
        assert_eq!(maven_path("a:b:1.0@a@b"), None);
        assert_eq!(maven_path("a:b:1.0@zip:c"), None);
        assert_eq!(maven_path("a@x:b:1.0"), None);
        assert_eq!(maven_path("a:b:1.0:c@d@e"), None);
    }

    #[test]
    fn parse_coordinates_returns_the_extension() {
        assert_eq!(
            parse_coordinates("net.neoforged:neoform:1.21.1-20240808.144430@zip"),
            Some((
                "net.neoforged".to_string(),
                "neoform".to_string(),
                "1.21.1-20240808.144430".to_string(),
                None,
                Some("zip".to_string())
            ))
        );
        assert_eq!(
            parse_coordinates("g:a:1.0:api"),
            Some((
                "g".to_string(),
                "a".to_string(),
                "1.0".to_string(),
                Some("api".to_string()),
                None
            ))
        );
        assert_eq!(
            parse_coordinates("org.ow2.asm:asm:9.7.1"),
            Some((
                "org.ow2.asm".to_string(),
                "asm".to_string(),
                "9.7.1".to_string(),
                None,
                None
            ))
        );
    }

    #[test]
    fn maven_url_joins_base_and_path() {
        assert_eq!(
            maven_url("https://maven.fabricmc.net/", "org.ow2.asm:asm:9.7.1"),
            Some("https://maven.fabricmc.net/org/ow2/asm/asm/9.7.1/asm-9.7.1.jar".to_string())
        );
        assert_eq!(
            maven_url("https://maven.fabricmc.net", "org.ow2.asm:asm:9.7.1"),
            Some("https://maven.fabricmc.net/org/ow2/asm/asm/9.7.1/asm-9.7.1.jar".to_string())
        );
    }

    #[test]
    fn maven_metadata_fixture_parses() {
        let text = include_str!("../../../tests/fixtures/loaders/forge-maven-metadata.xml");
        let versions = parse_maven_metadata(text).unwrap();
        assert_eq!(versions.len(), 5);
        assert_eq!(versions[0], "1.20.1-47.2.0");
        assert_eq!(versions[4], "1.21.1-52.1.21");

        let text = include_str!("../../../tests/fixtures/loaders/neoforge-maven-metadata.xml");
        let versions = parse_maven_metadata(text).unwrap();
        assert_eq!(versions.len(), 5);
        assert_eq!(versions[0], "20.2.3-beta");
    }

    #[test]
    fn maven_metadata_without_versions_is_rejected() {
        assert!(parse_maven_metadata("<metadata></metadata>").is_err());
        assert!(parse_maven_metadata("<version>unterminated").is_err());
    }
}
