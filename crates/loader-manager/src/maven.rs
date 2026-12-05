//! Maven helpers: coordinate → artifact path/URL, and the tiny
//! `maven-metadata.xml` parsing the Forge/NeoForge listings need.
//!
//! No XML library is pulled in for this: the metadata documents
//! are small and regular, and a targeted extractor over
//! `<version>…</version>` elements is easier to audit than a
//! full parser. Anything unexpected is rejected, never unwrapped.

use crate::error::{LoaderError, Result};

/// Split `group:artifact:version[:classifier]` into its parts.
pub fn parse_coordinates(name: &str) -> Option<(String, String, String, Option<String>)> {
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
    if let Some(classifier) = classifier {
        if classifier.is_empty() {
            return None;
        }
    }
    Some((
        group.to_string(),
        artifact.to_string(),
        version.to_string(),
        classifier.map(str::to_string),
    ))
}

/// Maven path of an artifact, e.g.
/// `org/ow2/asm/asm/9.7.1/asm-9.7.1.jar` for
/// `org.ow2.asm:asm:9.7.1`. A classifier becomes
/// `artifact-version-classifier.jar`.
pub fn maven_path(name: &str) -> Option<String> {
    let (group, artifact, version, classifier) = parse_coordinates(name)?;
    let file = match classifier {
        Some(classifier) => format!("{artifact}-{version}-{classifier}.jar"),
        None => format!("{artifact}-{version}.jar"),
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
