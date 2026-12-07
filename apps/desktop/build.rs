fn main() {
    tauri_build::build();
    set_build_info();
}

/// Exposes the git commit this build came from as the
/// `STRATUS_COMMIT` env var (read in `src/lib.rs` for the startup
/// log line): the short hash, suffixed with `+dirty` when the
/// working tree has uncommitted changes, or `"unknown"` when git
/// is unavailable. Never fails the build — a launcher built from
/// a source archive (no `.git`) just logs `"unknown"`.
fn set_build_info() {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
    let root = std::path::Path::new(&manifest_dir).join("..").join("..");
    let root = std::fs::canonicalize(&root).unwrap_or(root);
    // Re-run when the commit changes so the embedded hash follows
    // `git pull` / new commits. (The dirty flag is best-effort:
    // it is only re-evaluated when the build script re-runs.)
    let head = root.join(".git").join("HEAD");
    if head.exists() {
        println!("cargo:rerun-if-changed={}", head.display());
    }
    let commit =
        run_git(&root, &["rev-parse", "--short", "HEAD"]).unwrap_or_else(|| "unknown".to_string());
    let dirty = run_git(&root, &["status", "--porcelain"])
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    let commit = if commit != "unknown" && dirty {
        format!("{commit}+dirty")
    } else {
        commit
    };
    println!("cargo:rustc-env=STRATUS_COMMIT={commit}");
}

fn run_git(root: &std::path::Path, args: &[&str]) -> Option<String> {
    std::process::Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}
