//! A modpack's profile artwork (`profileImage/`).
//!
//! Some CurseForge exports carry a `profileImage/` folder at
//! the archive root with the pack's artwork (a single image).
//! The importer preserves it at the instance root (see
//! `extract_profile_image_file` in modpack-manager); this
//! module resolves it back for the Library, so the card can
//! show the artwork instead of the loader icon.
//!
//! The image is served to the frontend as a `data:` URL
//! (base64), not through Tauri's `asset://` protocol: the
//! protocol's scope is empty by default (vendored
//! tauri-utils 2.11, `FsScope::default()` is
//! `AllowedPaths(vec![])`, and `Scope::new` adds no implicit
//! paths), and a static scope in `tauri.conf.json` could not
//! cover a data root the user moved with an environment
//! variable. A `data:` URL needs no scope at all — it is built
//! only from a file the backend validated (image extension,
//! at most 5 MiB, no symlinks) — and the CSP allows `data:`
//! for images only.

use std::path::{Path, PathBuf};

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use launcher_core::Instance;
use modpack_manager::{MAX_PROFILE_IMAGE_BYTES, PROFILE_IMAGE_DIR, PROFILE_IMAGE_EXTENSIONS};

/// Directories (relative to the instance root) checked for a
/// profile image, in order. The legacy `.minecraft` location
/// covers instances imported before the shared-layout
/// migration moved the game directory to `minecraft/` — the
/// migration moves a `profileImage/` there along with the
/// rest of the game content, so it still resolves.
fn candidate_dirs(instance_dir: &Path) -> [PathBuf; 3] {
    [
        instance_dir.join(PROFILE_IMAGE_DIR),
        instance_dir.join("minecraft").join(PROFILE_IMAGE_DIR),
        instance_dir.join(".minecraft").join(PROFILE_IMAGE_DIR),
    ]
}

fn mime_type(extension: &str) -> Option<&'static str> {
    match extension.to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        _ => None,
    }
}

/// Whether a path has an accepted profile-image extension
/// (case-insensitive).
pub fn is_profile_image_file(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| PROFILE_IMAGE_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
}

/// Find the instance's profile image: the first valid image
/// file (by name) in the first candidate directory that has
/// one. Symlinks are skipped — the file must really live under
/// the instance directory.
pub fn find_profile_image(instance_dir: &Path) -> Option<PathBuf> {
    for dir in candidate_dirs(instance_dir) {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        let mut images: Vec<PathBuf> = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_symlink() || !path.is_file() {
                continue;
            }
            if is_profile_image_file(&path) {
                images.push(path);
            }
        }
        images.sort();
        if let Some(first) = images.into_iter().next() {
            return Some(first);
        }
    }
    None
}

/// Read the instance's profile image as a `data:` URL for the
/// frontend (`data:<mime>;base64,...`), or `None` when the
/// instance has no valid profile image. Oversized images are
/// skipped (the import already caps at 5 MiB; a hand-placed
/// file can still be too large).
pub fn profile_image_data_url(instance: &Instance) -> Option<String> {
    let path = find_profile_image(Path::new(&instance.game_directory))?;
    let bytes = std::fs::read(&path).ok()?;
    if bytes.len() as u64 > MAX_PROFILE_IMAGE_BYTES {
        return None;
    }
    let mime = mime_type(path.extension()?.to_str()?)?;
    Some(format!("data:{mime};base64,{}", BASE64.encode(bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("stratus-profile-image-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(dir: &Path, rel: &str, bytes: &[u8]) -> PathBuf {
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn prefers_instance_root_over_game_dirs() {
        let dir = test_dir("order");
        write(&dir, "profileImage/root.png", b"root");
        write(&dir, "minecraft/profileImage/game.png", b"game");
        write(&dir, ".minecraft/profileImage/legacy.png", b"legacy");
        assert_eq!(
            find_profile_image(&dir).unwrap(),
            dir.join("profileImage/root.png")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn falls_back_through_game_dirs() {
        let dir = test_dir("fallback");
        write(&dir, "minecraft/profileImage/game.png", b"game");
        write(&dir, ".minecraft/profileImage/legacy.png", b"legacy");
        assert_eq!(
            find_profile_image(&dir).unwrap(),
            dir.join("minecraft/profileImage/game.png")
        );
        let _ = std::fs::remove_dir_all(dir.join("minecraft"));
        assert_eq!(
            find_profile_image(&dir).unwrap(),
            dir.join(".minecraft/profileImage/legacy.png")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ignores_non_images_and_picks_first_by_name() {
        let dir = test_dir("names");
        write(&dir, "profileImage/readme.txt", b"not an image");
        write(&dir, "profileImage/b.png", b"b");
        write(&dir, "profileImage/a.JPG", b"a");
        assert_eq!(
            find_profile_image(&dir).unwrap(),
            dir.join("profileImage/a.JPG")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn skips_symlinks() {
        let dir = test_dir("symlink");
        let target = write(&dir, "outside.png", b"outside");
        std::fs::create_dir_all(dir.join("profileImage")).unwrap();
        // Symlink creation is platform-specific; on Windows it
        // also needs the privilege (Developer Mode / admin), so
        // a machine without it skips the test instead of failing
        // it — the point under test is that *when* a link exists,
        // it is ignored.
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, dir.join("profileImage/link.png")).unwrap();
        #[cfg(windows)]
        {
            if std::os::windows::fs::symlink_file(&target, dir.join("profileImage/link.png"))
                .is_err()
            {
                eprintln!("skipping skips_symlinks: cannot create symlinks on this machine");
                let _ = std::fs::remove_dir_all(&dir);
                return;
            }
        }
        assert_eq!(find_profile_image(&dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
