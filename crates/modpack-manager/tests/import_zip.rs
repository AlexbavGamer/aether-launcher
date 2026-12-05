//! Modpack ZIP import flow at the `modpack-manager` level: a
//! real `.mrpack` archive built in the test is inspected,
//! its overrides are extracted, and its manifest files are
//! resolved — no network to a real provider, no game download.
//! The full end-to-end import (game + loader + files into a new
//! instance) is covered in `instance-manager/tests/import_modpack.rs`.

use std::io::{Cursor, Write};

use modpack_manager::{extract_overrides, inspect_archive, resolve_files};

fn build_mrpack(mod_jar_url: &str) -> Vec<u8> {
    let manifest = format!(
        r#"{{
        "formatVersion": 1, "game": "minecraft", "versionId": "1.0.0",
        "name": "Integration Pack",
        "files": [
            {{"path": "mods/jei.jar",
              "hashes": {{"sha1": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}},
              "downloads": ["{mod_jar_url}"], "fileSize": 9}}
        ],
        "dependencies": {{"minecraft": "1.21.1", "fabric-loader": "0.16.9"}},
        "overrides": "overrides"
    }}"#
    );
    let mut buf = Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut buf);
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("manifest.json", options).unwrap();
        zip.write_all(manifest.as_bytes()).unwrap();
        zip.start_file("overrides/config/pack.cfg", options)
            .unwrap();
        zip.write_all(b"pack=true").unwrap();
        zip.start_file("overrides/options.txt", options).unwrap();
        zip.write_all(b"lang:en_us").unwrap();
        zip.finish().unwrap();
    }
    buf.into_inner()
}

#[tokio::test]
async fn inspect_extract_and_resolve_a_mrpack() {
    let bytes = build_mrpack("https://cdn.example.com/data/jei.jar");
    let inspected = inspect_archive(&bytes).expect("valid .mrpack");
    assert_eq!(inspected.manifest.name, "Integration Pack");
    assert_eq!(inspected.manifest.game_version, "1.21.1");
    assert_eq!(inspected.manifest.files.len(), 1);

    let dir = std::env::temp_dir().join("aether-modpack-integration-test");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let extracted =
        extract_overrides(&bytes, &inspected.manifest.overrides_dir, &dir).expect("extract");
    assert_eq!(extracted.len(), 2);
    assert_eq!(
        std::fs::read_to_string(dir.join("config/pack.cfg")).unwrap(),
        "pack=true"
    );
    let _ = std::fs::remove_dir_all(&dir);

    let resolution = resolve_files(&inspected.manifest.files, None)
        .await
        .expect("resolve");
    assert_eq!(resolution.resolved.len(), 1);
    assert_eq!(
        resolution.resolved[0].url,
        "https://cdn.example.com/data/jei.jar"
    );
    assert!(resolution.unavailable.is_empty());
}

#[test]
fn traversal_archive_is_rejected_before_extraction() {
    let mut buf = Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut buf);
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("manifest.json", options).unwrap();
        zip.write_all(
            br#"{"formatVersion": 1, "game": "minecraft", "versionId": "1.0",
                "name": "Evil", "files": [],
                "dependencies": {"minecraft": "1.21.1"}, "overrides": "overrides"}"#,
        )
        .unwrap();
        zip.start_file("../../evil.txt", options).unwrap();
        zip.write_all(b"evil").unwrap();
        zip.finish().unwrap();
    }
    assert!(inspect_archive(&buf.into_inner()).is_err());
}

#[test]
fn archive_with_directory_entries_inspects_fine() {
    // A-1: real `.mrpack` files (Modrinth app, Prism, packwiz)
    // commonly carry explicit directory entries. `overrides/`
    // must not fail inspection.
    let mut buf = Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut buf);
        let options = zip::write::SimpleFileOptions::default();
        zip.add_directory("overrides/", options).unwrap();
        zip.add_directory("overrides/config/", options).unwrap();
        zip.start_file("manifest.json", options).unwrap();
        zip.write_all(
            br#"{"formatVersion": 1, "game": "minecraft", "versionId": "1.0",
                "name": "Dir Pack", "files": [],
                "dependencies": {"minecraft": "1.21.1"}, "overrides": "overrides"}"#,
        )
        .unwrap();
        zip.start_file("overrides/config/pack.cfg", options)
            .unwrap();
        zip.write_all(b"pack=true").unwrap();
        zip.finish().unwrap();
    }
    let inspected = inspect_archive(&buf.into_inner()).expect("archive with directory entries");
    assert_eq!(inspected.manifest.name, "Dir Pack");
    assert!(inspected.entries.contains(&"overrides".to_string()));
    assert!(inspected.entries.contains(&"overrides/config".to_string()));
    assert!(inspected.entries.contains(&"manifest.json".to_string()));
}

#[test]
fn traversal_directory_entry_is_still_rejected() {
    let mut buf = Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut buf);
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("manifest.json", options).unwrap();
        zip.write_all(
            br#"{"formatVersion": 1, "game": "minecraft", "versionId": "1.0",
                "name": "Evil", "files": [],
                "dependencies": {"minecraft": "1.21.1"}, "overrides": "overrides"}"#,
        )
        .unwrap();
        zip.add_directory("../evil/", options).unwrap();
        zip.finish().unwrap();
    }
    assert!(inspect_archive(&buf.into_inner()).is_err());
}
