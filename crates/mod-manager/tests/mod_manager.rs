//! End-to-end Fase 7 proof for `mod-manager`: build a fake
//! instance directory (no game download, no real mods — the
//! `.jar` files are minimal ZIPs with a `fabric.mod.json`),
//! exercise mods / resource packs / shaders / worlds, back the
//! instance up and restore it into a fresh directory, and check
//! the diagnostics report contains no secrets.

use std::io::Write;
use std::path::{Path, PathBuf};

use launcher_core::Instance;
use mod_manager::{
    BackupSelection, DiagnosticsInput, InstanceSummary, add_mod, add_resource_pack, add_shader,
    add_world, build_diagnostics, export_backup, extract_backup, inspect_backup, list_mods,
    list_resource_packs, list_shaders, list_worlds, remove_mod, set_mod_enabled,
    set_resource_pack_enabled, set_shader_enabled,
};

fn temp_root(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("aether-mm-it-{name}-{}", uuid::Uuid::new_v4()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn fake_jar(path: &Path, json: &str) {
    let file = std::fs::File::create(path).unwrap();
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file("fabric.mod.json", options).unwrap();
    zip.write_all(json.as_bytes()).unwrap();
    zip.finish().unwrap();
}

fn fake_zip(path: &Path, entries: &[(&str, &[u8])]) {
    let file = std::fs::File::create(path).unwrap();
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default();
    for (name, data) in entries {
        zip.start_file(*name, options).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap();
}

#[test]
fn full_content_lifecycle() {
    let root = temp_root("lifecycle");
    let mc = root.join(".minecraft");
    std::fs::create_dir_all(mc.join("mods")).unwrap();

    // Mods: add a fake Fabric mod, disable it, re-enable it,
    // remove it.
    let source = root.join("sodium.jar");
    fake_jar(
        &source,
        r#"{"id":"sodium","version":"0.6.0","name":"Sodium","authors":["jellysquid"]}"#,
    );
    let added = add_mod(&mc, &source).unwrap();
    assert_eq!(added.name, "Sodium");
    assert_eq!(added.version.as_deref(), Some("0.6.0"));
    assert!(added.enabled);
    assert_eq!(list_mods(&mc).unwrap().len(), 1);
    let disabled = set_mod_enabled(&mc, "sodium.jar", false).unwrap();
    assert!(!disabled.enabled);
    assert!(mc.join("mods").join("sodium.jar.disabled").exists());
    set_mod_enabled(&mc, "sodium.jar.disabled", true).unwrap();
    remove_mod(&mc, "sodium.jar").unwrap();
    assert!(list_mods(&mc).unwrap().is_empty());

    // Resource packs and shaders: add, enable, list.
    let pack = root.join("faithful.zip");
    fake_zip(
        &pack,
        &[(
            "pack.mcmeta",
            br#"{"pack": {"pack_format": 15, "description": "Faithful 32x"}}"#,
        )],
    );
    let pack = add_resource_pack(&mc, &pack).unwrap();
    assert_eq!(pack.description.as_deref(), Some("Faithful 32x"));
    set_resource_pack_enabled(&mc, "faithful.zip", true).unwrap();
    assert!(list_resource_packs(&mc).unwrap()[0].enabled);

    let shader = root.join("bsl.zip");
    fake_zip(&shader, &[("shaders/composite.fsh", b"void main() {}")]);
    add_shader(&mc, &shader).unwrap();
    set_shader_enabled(&mc, "bsl.zip", true).unwrap();
    assert!(list_shaders(&mc).unwrap()[0].enabled);
    let options = std::fs::read_to_string(mc.join("options.txt")).unwrap();
    assert!(options.contains("shaderPack:bsl.zip"));
    assert!(options.contains("file/faithful.zip"));

    // Worlds: add from a ZIP, list, remove via a second add.
    let world_zip = root.join("world.zip");
    fake_zip(
        &world_zip,
        &[
            ("Survival/level.dat", b"level"),
            ("Survival/region/r.0.0.mca", b"region"),
        ],
    );
    let world = add_world(&mc, &world_zip).unwrap();
    assert_eq!(world.name, "Survival");
    assert_eq!(list_worlds(&mc).unwrap().len(), 1);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn backup_and_restore_round_trip() {
    let root = temp_root("backup");
    let dir = root.join("instances").join("my-pack");
    let mc = dir.join(".minecraft");
    std::fs::create_dir_all(mc.join("mods")).unwrap();
    std::fs::create_dir_all(mc.join("saves").join("World")).unwrap();
    let source = root.join("mod.jar");
    fake_jar(&source, r#"{"id":"m","version":"1.0"}"#);
    add_mod(&mc, &source).unwrap();
    std::fs::write(mc.join("saves").join("World").join("level.dat"), b"level").unwrap();
    std::fs::write(mc.join("options.txt"), "version:1\n").unwrap();

    let mut instance = Instance::new(
        "My Pack".to_string(),
        "1.21.1".to_string(),
        None,
        dir.to_string_lossy().to_string(),
    );
    instance.touch();
    std::fs::write(
        dir.join("instance.json"),
        serde_json::to_string_pretty(&instance).unwrap(),
    )
    .unwrap();

    let out = root.join("my-pack.zip");
    let (_path, manifest) =
        export_backup(&instance, &dir, &BackupSelection::default(), &out).unwrap();
    assert!(manifest.entries.iter().any(|e| e.contains("mods/mod.jar")));
    assert!(
        manifest
            .entries
            .iter()
            .any(|e| e.contains("saves/World/level.dat"))
    );

    let bytes = std::fs::read(&out).unwrap();
    let inspected = inspect_backup(&bytes).unwrap();
    assert_eq!(inspected.instance.name, "My Pack");
    assert_eq!(inspected.manifest.game_version, "1.21.1");

    let dest = root.join("restored");
    std::fs::create_dir_all(dest.join(".minecraft")).unwrap();
    extract_backup(&bytes, &dest).unwrap();
    assert!(
        dest.join(".minecraft")
            .join("mods")
            .join("mod.jar")
            .exists()
    );
    assert!(
        dest.join(".minecraft")
            .join("saves")
            .join("World")
            .join("level.dat")
            .exists()
    );
    assert_eq!(list_mods(&dest.join(".minecraft")).unwrap().len(), 1);
    assert_eq!(list_worlds(&dest.join(".minecraft")).unwrap().len(), 1);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn diagnostics_report_has_no_secrets() {
    let input = DiagnosticsInput {
        launcher_version: "0.1.0".to_string(),
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        generated_at: "2026-12-05T06:00:00Z".to_string(),
        java_installations: vec![],
        instances: vec![InstanceSummary {
            name: "My Pack".to_string(),
            game_version: "1.21.1".to_string(),
            loader_label: "Vanilla".to_string(),
            install_status: "installed".to_string(),
            loader_install_status: "not_installed".to_string(),
            install_error: None,
            created_at: "2026-12-05T00:00:00Z".to_string(),
        }],
        recent_jobs: vec![],
        config_summary: serde_json::json!({
            "data_root": "/home/alex/.local/share/aether-launcher",
            "providers": { "curseforge_api_key": "do-not-leak-this-key" },
        }),
    };
    let home = Path::new("/home/alex");
    let text = build_diagnostics(&input, Some(home)).unwrap();
    assert!(!text.contains("alex"));
    assert!(!text.contains("do-not-leak-this-key"));
    assert!(text.contains("[redacted]"));
    assert!(text.contains("My Pack"));
    assert!(text.contains("1.21.1"));
}
