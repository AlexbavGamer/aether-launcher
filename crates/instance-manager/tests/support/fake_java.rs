//! Fake `java` executable for tests, compiled with `rustc` at
//! test time.
//!
//! The fixture used to be a `#!/bin/sh` script, which cannot run
//! on Windows: the install would "succeed" but probing the
//! runtime (`java -version`) failed, so the two
//! `install_java_runtime` tests were skipped on Windows and the
//! launch tests were `#[cfg(unix)]`. A `.bat` shim is no fix
//! either — the launcher executes `bin/java.exe`, and Windows
//! will not run a batch file under an `.exe` name. Compiling a
//! tiny Rust program is the portable fixture: it is a real
//! executable on every platform, built from source that lives
//! in this file, with the reported version baked in at compile
//! time (`FAKE_JAVA_VERSION`).
//!
//! Behaviour mirrors the old shell script: `-version` prints
//! the Temurin version lines to stderr;
//! `-XshowSettings:properties` adds `os.arch = amd64`; any
//! invocation whose arguments contain the game's main class
//! appends them to `launched.log` next to the executable, so a
//! test can prove the game actually ran with this Java; the
//! exit code is always 0.
//!
//! The binary is cached under the temp directory, keyed by
//! version and by a hash of the source, so a run compiles at
//! most one binary per version (and reuses it across test
//! binaries). It is compiled to a unique temporary name and
//! then renamed into place, so concurrent test processes can
//! never observe a half-written executable.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::process::Command;
use std::sync::Mutex;

/// The fake Java's source. `FAKE_JAVA_VERSION` is supplied as a
/// compile-time environment variable (see `compile_fake_java`).
const FAKE_JAVA_MAIN: &str = r#"use std::io::Write;

fn main() {
    let version = env!("FAKE_JAVA_VERSION");
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut stderr = std::io::stderr();
    if args.first().map(String::as_str) == Some("-XshowSettings:properties") {
        let _ = writeln!(stderr, "os.arch = amd64");
    }
    let _ = writeln!(stderr, "openjdk version \"{version}\"");
    let _ = writeln!(stderr, "OpenJDK Runtime Environment Temurin-{version}+8");
    if args.iter().any(|a| a.contains("net.minecraft")) {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                if let Ok(mut log) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(dir.join("launched.log"))
                {
                    let _ = writeln!(log, "{}", args.join(" "));
                }
            }
        }
    }
}
"#;

/// In-process cache: `(version, path of the compiled binary)`.
static COMPILED: Mutex<Vec<(String, PathBuf)>> = Mutex::new(Vec::new());

/// Bytes of a fake `java` executable reporting `version` (e.g.
/// `"17.0.2"` or `"1.8.0_422"`).
pub fn fake_java_bytes(version: &str) -> Vec<u8> {
    let exe = fake_java_exe(version);
    std::fs::read(&exe)
        .unwrap_or_else(|err| panic!("fake Java unreadable at {}: {err}", exe.display()))
}

fn fake_java_exe(version: &str) -> PathBuf {
    let mut cached = COMPILED.lock().unwrap();
    if let Some((_, path)) = cached.iter().find(|(v, _)| v == version) {
        return path.clone();
    }
    let path = compile_fake_java(version);
    cached.push((version.to_string(), path.clone()));
    path
}

fn compile_fake_java(version: &str) -> PathBuf {
    let dir = std::env::temp_dir().join("stratus-fake-java");
    std::fs::create_dir_all(&dir).unwrap();
    let mut hasher = DefaultHasher::new();
    FAKE_JAVA_MAIN.hash(&mut hasher);
    let source_hash = hasher.finish();
    let safe_version: String = version
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let exe_name = if cfg!(windows) {
        format!("fake-java-{safe_version}-{source_hash:016x}.exe")
    } else {
        format!("fake-java-{safe_version}-{source_hash:016x}")
    };
    let exe_path = dir.join(&exe_name);
    if exe_path.is_file() {
        return exe_path;
    }
    let src_path = dir.join(format!("fake-java-main-{source_hash:016x}.rs"));
    if !src_path.is_file() {
        std::fs::write(&src_path, FAKE_JAVA_MAIN).unwrap();
    }
    let tmp_path = dir.join(format!(
        ".fake-java-{safe_version}-{source_hash:016x}.tmp-{}",
        std::process::id()
    ));
    // `RUSTC` when Cargo provides it, plain `rustc` otherwise
    // (both are on PATH in CI: dtolnay/rust-toolchain).
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let output = Command::new(&rustc)
        .args(["--edition", "2021", "-O", "-o"])
        .arg(&tmp_path)
        .arg(&src_path)
        .env("FAKE_JAVA_VERSION", version)
        .output()
        .unwrap_or_else(|err| {
            panic!("could not run `{rustc}` to build the fake Java (is Rust on PATH?): {err}")
        });
    if !output.status.success() {
        panic!(
            "compiling the fake Java failed ({}):\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
    }
    std::fs::rename(&tmp_path, &exe_path).unwrap();
    exe_path
}
