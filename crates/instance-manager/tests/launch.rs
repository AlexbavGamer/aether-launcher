//! End-to-end launch against a fake `java` executable (a shell
//! script) and a hand-built installed instance tree — no real Java,
//! no game download, no Mojang.
//!
//! Unix-only: the fake java is a shell script.

#![cfg(unix)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use instance_manager::{CreateInstanceInput, InstanceManager, job_manager::NoopSink};
use launcher_config::AppConfig;
use launcher_core::{InstallStatus, Instance, JobState};
use uuid::Uuid;

/// Fake `java`: answers `-version` / `-XshowSettings:properties`
/// like a Temurin 21 JVM, and otherwise behaves as the game —
/// echoes its arguments to stdout, prints a line to stderr, and
/// honours `--fake-exit=N` / `--fake-sleep=N` arguments.
fn fake_java(dir: &Path, major: u32) -> PathBuf {
    let exe = dir.join("java");
    let script = format!(
        "#!/bin/sh\n\
         if [ \"$1\" = \"-version\" ]; then\n\
         echo 'openjdk version \"{major}.0.2\"' >&2\n\
         echo 'OpenJDK Runtime Environment Temurin-{major}.0.2+13' >&2\n\
         exit 0\n\
         fi\n\
         if [ \"$1\" = \"-XshowSettings:properties\" ]; then\n\
         echo 'os.arch = amd64' >&2\n\
         echo 'openjdk version \"{major}.0.2\"' >&2\n\
         exit 0\n\
         fi\n\
         echo \"fake-game stdout: $@\"\n\
         echo \"fake-game stderr\" >&2\n\
         for a in \"$@\"; do\n\
           case \"$a\" in\n\
             --fake-sleep=*) exec sleep \"${{a#--fake-sleep=}}\" ;;\n\
             --fake-exit=*) exit \"${{a#--fake-exit=}}\" ;;\n\
           esac\n\
         done\n\
         exit 0\n"
    );
    let mut file = std::fs::File::create(&exe).unwrap();
    file.write_all(script.as_bytes()).unwrap();
    drop(file);
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    exe
}

fn setup(name: &str) -> (PathBuf, InstanceManager) {
    let root = std::env::temp_dir().join(format!("stratus-launch-it-{name}"));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let config = AppConfig {
        data_root: Some(root.clone()),
        ..AppConfig::default()
    };
    let jobs = instance_manager::JobManager::with_noop_sink(config.database_path()).unwrap();
    let manager = InstanceManager::new(config, jobs, Arc::new(NoopSink));
    (root, manager)
}

/// Install the fake Java as a managed runtime under
/// `<root>/java/<component>/<version>/` (marker + probeable
/// `bin/java`), the way a real Mojang download would. Launches
/// only ever use managed runtimes, so the fake game Java has to
/// live here — a `fake-java/` directory next to the data root
/// is ignored at launch time. Returns the executable path.
fn install_managed_fake_java(root: &Path, major: u32) -> PathBuf {
    let component = match major {
        8 => "jre-legacy",
        21 => "java-runtime-delta",
        _ => "java-runtime-gamma",
    };
    let bin = root
        .join("java")
        .join(component)
        .join(format!("{major}.0.2-test"))
        .join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let exe = fake_java(&bin, major);
    std::fs::write(
        bin.join("..").join(".stratus-runtime.json"),
        format!(
            r#"{{"component":"{component}","version":"{major}.0.2-test","released":"2024-01-01T00:00:00+00:00","manifest_sha1":"a9993e364706816aba3e25717850c26c9cd0d89d"}}"#
        ),
    )
    .unwrap();
    exe
}

async fn create_vanilla(manager: &InstanceManager) -> Instance {
    manager
        .create_instance(CreateInstanceInput {
            name: "Vanilla Test".to_string(),
            game_version: "1.21.1".to_string(),
            loader: None,
            memory_min_mb: None,
            memory_max_mb: None,
            resolution: None,
            java_executable: None,
        })
        .await
        .unwrap()
}

async fn create_legacy(manager: &InstanceManager) -> Instance {
    manager
        .create_instance(CreateInstanceInput {
            name: "Legacy Test".to_string(),
            game_version: "1.8.9".to_string(),
            loader: None,
            memory_min_mb: None,
            memory_max_mb: None,
            resolution: None,
            java_executable: None,
        })
        .await
        .unwrap()
}

/// Write the installed tree for an instance (version JSON +
/// client JAR) and mark it `Installed`, the way the installer
/// would after a successful promotion: version JSON + client JAR
/// under the shared `meta/` root, empty shared `libraries/` and
/// `assets/` roots, and the instance's `minecraft/` game
/// directory. `mutate` can tweak the instance record (e.g. extra
/// game arguments) before persisting.
fn mark_installed(instance: &mut Instance, mutate: impl FnOnce(&mut Instance)) {
    mark_installed_version(
        instance,
        mutate,
        "1.21.1",
        include_str!("../../../tests/fixtures/version-1.21.1.json"),
    );
}

/// Legacy twin of [`mark_installed`] for a pre-1.13 version:
/// the version JSON has no `arguments`, only
/// `minecraftArguments` (see `tests/fixtures/version-1.8.9.json`).
fn mark_installed_legacy(instance: &mut Instance, mutate: impl FnOnce(&mut Instance)) {
    mark_installed_version(
        instance,
        mutate,
        "1.8.9",
        include_str!("../../../tests/fixtures/version-1.8.9.json"),
    );
}

fn mark_installed_version(
    instance: &mut Instance,
    mutate: impl FnOnce(&mut Instance),
    version_id: &str,
    fixture: &str,
) {
    mutate(instance);
    instance.install_status = InstallStatus::Installed;
    instance.installed_at = Some(chrono::Utc::now());
    instance.touch();
    // game_directory is `<data-root>/instances/<slug>`.
    let instance_dir = Path::new(&instance.game_directory);
    let data_root = instance_dir
        .parent()
        .and_then(|p| p.parent())
        .unwrap()
        .to_path_buf();
    let version_dir = data_root.join("meta").join("versions").join(version_id);
    std::fs::create_dir_all(&version_dir).unwrap();
    std::fs::write(version_dir.join(format!("{version_id}.json")), fixture).unwrap();
    std::fs::write(
        version_dir.join(format!("{version_id}.jar")),
        b"fake-client-jar",
    )
    .unwrap();
    std::fs::create_dir_all(data_root.join("libraries")).unwrap();
    // The launch now verifies the installed files exist (G1):
    // create the fixture's library artifacts too, so a launch
    // of a properly "installed" instance passes the check. The
    // files only need to exist — the check is existence-only.
    let fixture_value: serde_json::Value = serde_json::from_str(fixture).unwrap();
    if let Some(libraries) = fixture_value.get("libraries").and_then(|l| l.as_array()) {
        for library in libraries {
            if let Some(path) = library
                .get("downloads")
                .and_then(|d| d.get("artifact"))
                .and_then(|a| a.get("path"))
                .and_then(|p| p.as_str())
            {
                let lib_path = data_root.join("libraries").join(path);
                std::fs::create_dir_all(lib_path.parent().unwrap()).unwrap();
                std::fs::write(&lib_path, b"fake-library").unwrap();
            }
        }
    }
    std::fs::create_dir_all(data_root.join("assets")).unwrap();
    std::fs::create_dir_all(instance_dir.join("minecraft")).unwrap();
    // Persist both records, mirroring what the installer does.
    let config_path = Path::new(&instance.game_directory).join("instance.json");
    std::fs::write(
        &config_path,
        serde_json::to_string_pretty(instance).unwrap(),
    )
    .unwrap();
}

async fn wait_for_job(manager: &InstanceManager, job_id: Uuid) -> launcher_core::Job {
    for _ in 0..200 {
        let job = manager.jobs().get(job_id).await.unwrap();
        if job.state.is_terminal() {
            return job;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("job {job_id} did not finish in time");
}

#[tokio::test]
async fn launch_fake_game_completes_and_captures_logs() {
    let (root, manager) = setup("ok");
    let java = install_managed_fake_java(&root, 21);

    let mut instance = create_vanilla(&manager).await;
    mark_installed(&mut instance, |_| {});
    // Persist the installed state in SQLite too.
    let conn = launcher_storage::open(&manager.config().database_path()).unwrap();
    launcher_storage::instances::update(&conn, &instance).unwrap();
    manager
        .set_instance_java(instance.id, Some(java.to_string_lossy().to_string()))
        .await
        .unwrap();

    let job = manager.launch_instance(instance.id).await.unwrap();
    assert_eq!(job.kind, launcher_core::JobType::Launch);
    let job = wait_for_job(&manager, job.id).await;
    assert_eq!(job.state, JobState::Completed, "job error: {:?}", job.error);

    let status = manager.launch_status(instance.id).await.unwrap();
    assert!(!status.running);
    assert_eq!(status.exit_code, Some(0));
    assert_eq!(status.required_java_major, Some(21));

    let logs = manager.game_logs(instance.id).await;
    assert_eq!(logs.len(), 2, "logs: {logs:?}");
    assert!(logs[0].line.contains("fake-game stdout:"));
    assert!(logs[0].line.contains("net.minecraft.client.main.Main"));
    assert!(logs[0].line.contains("--username"));
    assert_eq!(logs[1].line, "fake-game stderr");
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn launch_legacy_version_gets_library_path() {
    // Regression: a pre-1.13 version (1.8.9) has no `arguments`
    // in its version JSON, so nothing in its metadata sets
    // `-Djava.library.path` — the game died at startup with
    // `UnsatisfiedLinkError: no lwjgl in java.library.path`
    // (exit code 1 about a second after launch). The launch
    // command must carry the flag for the shared natives
    // directory, exactly once. The fake java echoes every
    // argument to stdout, so the captured log line is the
    // evidence.
    let (root, manager) = setup("legacy-natives");
    let java = install_managed_fake_java(&root, 8);

    let mut instance = create_legacy(&manager).await;
    mark_installed_legacy(&mut instance, |_| {});
    let conn = launcher_storage::open(&manager.config().database_path()).unwrap();
    launcher_storage::instances::update(&conn, &instance).unwrap();
    manager
        .set_instance_java(instance.id, Some(java.to_string_lossy().to_string()))
        .await
        .unwrap();

    let job = manager.launch_instance(instance.id).await.unwrap();
    let job = wait_for_job(&manager, job.id).await;
    assert_eq!(job.state, JobState::Completed, "job error: {:?}", job.error);

    let status = manager.launch_status(instance.id).await.unwrap();
    assert!(!status.running);
    assert_eq!(status.exit_code, Some(0));
    assert_eq!(status.required_java_major, Some(8));

    let logs = manager.game_logs(instance.id).await;
    assert_eq!(logs.len(), 2, "logs: {logs:?}");
    let echoed = &logs[0].line;
    assert!(
        echoed.contains("net.minecraft.client.main.Main"),
        "echoed args: {echoed}"
    );
    assert_eq!(
        echoed.matches("-Djava.library.path=").count(),
        1,
        "exactly one library path in the launch command: {echoed}"
    );
    assert!(
        echoed.contains("1.8.9-natives"),
        "natives dir must be the 1.8.9 shared one: {echoed}"
    );
    // Same legacy gap for the classpath: the 1.8.9 metadata has
    // no `-cp`, so without the fallback the JVM starts with no
    // classpath at all and dies with `Could not find or load main
    // class net.minecraft.client.main.Main` — even though the
    // client JAR on disk is intact. The echoed command must
    // carry exactly one `-cp` with the 1.8.9 client JAR, before
    // the main class.
    assert_eq!(
        echoed.matches(" -cp ").count(),
        1,
        "exactly one -cp in the launch command: {echoed}"
    );
    assert!(
        echoed.contains("1.8.9.jar"),
        "the classpath must carry the 1.8.9 client JAR: {echoed}"
    );
    assert!(
        echoed.find(" -cp ").unwrap() < echoed.find("net.minecraft.client.main.Main").unwrap(),
        "-cp must come before the main class: {echoed}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn launch_rejects_not_installed_instance() {
    let (root, manager) = setup("not-installed");
    let instance = create_vanilla(&manager).await;
    let err = manager.launch_instance(instance.id).await.unwrap_err();
    assert!(err.to_string().contains("not installed"));
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn launch_rejects_missing_client_jar() {
    // G1: the install record says Installed, but the client JAR
    // was deleted afterwards (partial wipe, antivirus). The
    // launch must fail with a clear message naming the missing
    // file and asking for a reinstall — not spawn the game, and
    // not fail later with a confusing JVM error. The check runs
    // before Java resolution, so no Java is needed here.
    let (root, manager) = setup("missing-jar");
    let mut instance = create_legacy(&manager).await;
    mark_installed_legacy(&mut instance, |_| {});
    let conn = launcher_storage::open(&manager.config().database_path()).unwrap();
    launcher_storage::instances::update(&conn, &instance).unwrap();
    let jar = root
        .join("meta")
        .join("versions")
        .join("1.8.9")
        .join("1.8.9.jar");
    assert!(jar.is_file());
    std::fs::remove_file(&jar).unwrap();
    let err = manager.launch_instance(instance.id).await.unwrap_err();
    let message = err.to_string();
    assert!(
        message.contains("1.8.9.jar"),
        "the error must name the missing file: {message}"
    );
    assert!(
        message.contains("reinstale"),
        "the error must ask for a reinstall: {message}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn launch_rejects_too_old_java() {
    let (root, manager) = setup("old-java");
    // Java 8 for a version that requires 21.
    let java = install_managed_fake_java(&root, 8);

    let mut instance = create_vanilla(&manager).await;
    mark_installed(&mut instance, |_| {});
    let conn = launcher_storage::open(&manager.config().database_path()).unwrap();
    launcher_storage::instances::update(&conn, &instance).unwrap();
    manager
        .set_instance_java(instance.id, Some(java.to_string_lossy().to_string()))
        .await
        .unwrap();

    let err = manager.launch_instance(instance.id).await.unwrap_err();
    assert!(
        err.to_string().contains("Java 21") || err.to_string().contains("does not meet"),
        "unexpected error: {err}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn stop_cancels_a_running_fake_game() {
    let (root, manager) = setup("stop");
    let java = install_managed_fake_java(&root, 21);

    let mut instance = create_vanilla(&manager).await;
    mark_installed(&mut instance, |i| {
        i.game_arguments = vec!["--fake-sleep=60".to_string()];
    });
    let conn = launcher_storage::open(&manager.config().database_path()).unwrap();
    launcher_storage::instances::update(&conn, &instance).unwrap();
    manager
        .set_instance_java(instance.id, Some(java.to_string_lossy().to_string()))
        .await
        .unwrap();

    let job = manager.launch_instance(instance.id).await.unwrap();
    // Wait until the game is actually running.
    for _ in 0..100 {
        let status = manager.launch_status(instance.id).await.unwrap();
        if status.running {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(manager.launch_status(instance.id).await.unwrap().running);
    manager.stop_instance(instance.id).await.unwrap();
    let job = wait_for_job(&manager, job.id).await;
    assert_eq!(job.state, JobState::Cancelled, "job: {:?}", job);
    assert!(!manager.launch_status(instance.id).await.unwrap().running);
    // Stopping again is an honest error, not a silent no-op.
    assert!(manager.stop_instance(instance.id).await.is_err());
    let _ = std::fs::remove_dir_all(&root);
}
