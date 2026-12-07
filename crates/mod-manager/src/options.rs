//! Minimal `options.txt` reader/writer.
//!
//! Minecraft stores its settings in `.minecraft/options.txt` as
//! `key:value` lines. This module preserves the file's lines
//! (comments and unknown keys included) and only rewrites the keys
//! it is asked to change, so enabling a resource pack never
//! destroys a setting the launcher does not understand.

use std::path::Path;

use crate::error::Result;

/// The parsed file: the original lines plus the values this crate
/// reads. Kept in memory only for the duration of one update.
#[derive(Debug, Clone, Default)]
pub struct OptionsFile {
    lines: Vec<String>,
}

impl OptionsFile {
    /// Read `options.txt` from an instance's `.minecraft`
    /// directory. A missing file is an empty one.
    pub fn load(mc_dir: &Path) -> Result<Self> {
        let path = mc_dir.join("options.txt");
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(err) => return Err(err.into()),
        };
        Ok(Self {
            lines: text.lines().map(str::to_string).collect(),
        })
    }

    /// Save back to `options.txt` (atomic-ish: write to a temp
    /// file, then rename).
    pub fn save(&self, mc_dir: &Path) -> Result<()> {
        let path = mc_dir.join("options.txt");
        let tmp = mc_dir.join("options.txt.stratus-tmp");
        let mut text = self.lines.join("\n");
        if !text.is_empty() {
            text.push('\n');
        }
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }

    /// Value of a `key:value` line, if present.
    pub fn get(&self, key: &str) -> Option<String> {
        self.lines.iter().find_map(|line| {
            line.split_once(':')
                .filter(|(k, _)| *k == key)
                .map(|(_, v)| v.to_string())
        })
    }

    /// Set (or add) a `key:value` line, preserving order.
    pub fn set(&mut self, key: &str, value: &str) {
        let wanted = format!("{key}:{value}");
        for line in self.lines.iter_mut() {
            if line.split_once(':').is_some_and(|(k, _)| k == key) {
                *line = wanted;
                return;
            }
        }
        self.lines.push(wanted);
    }

    /// The `resourcePacks` list: JSON-ish `["vanilla",
    /// "file/name.zip"]` as Minecraft writes it. Malformed values
    /// are treated as an empty list (the game rewrites the file
    /// on next launch anyway).
    pub fn resource_packs(&self) -> Vec<String> {
        let Some(raw) = self.get("resourcePacks") else {
            return Vec::new();
        };
        serde_json::from_str::<Vec<String>>(&raw).unwrap_or_default()
    }

    /// Write the `resourcePacks` list back, always keeping
    /// `"vanilla"` first when the list is non-empty (the game
    /// expects the vanilla pack in the list).
    pub fn set_resource_packs(&mut self, mut packs: Vec<String>) {
        if !packs.is_empty() && !packs.iter().any(|p| p == "vanilla") {
            packs.insert(0, "vanilla".to_string());
        }
        let json = serde_json::to_string(&packs).unwrap_or_else(|_| "[]".to_string());
        self.set("resourcePacks", &json);
    }

    /// The selected shader pack (`shaderPack` key, OptiFine
    /// convention): the pack name, or `None` when the key is
    /// absent or `OFF`.
    pub fn shader_pack(&self) -> Option<String> {
        match self.get("shaderPack") {
            Some(value) if !value.is_empty() && value != "OFF" => Some(value),
            _ => None,
        }
    }

    /// Select a shader pack (`None` writes `OFF`).
    pub fn set_shader_pack(&mut self, pack: Option<&str>) {
        self.set("shaderPack", pack.unwrap_or("OFF"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_options() {
        let dir = std::env::temp_dir().join(format!("stratus-opts-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("options.txt"),
            "version:1234\nresourcePacks:[\"vanilla\"]\n# a comment\n",
        )
        .unwrap();
        let mut opts = OptionsFile::load(&dir).unwrap();
        assert_eq!(opts.resource_packs(), vec!["vanilla"]);
        opts.set_resource_packs(vec!["file/faithful.zip".to_string()]);
        opts.set_shader_pack(Some("BSL"));
        assert_eq!(opts.shader_pack().as_deref(), Some("BSL"));
        opts.save(&dir).unwrap();
        let text = std::fs::read_to_string(dir.join("options.txt")).unwrap();
        assert!(text.contains("version:1234"));
        assert!(text.contains("# a comment"));
        assert!(text.contains("resourcePacks:[\"vanilla\",\"file/faithful.zip\"]"));
        assert!(text.contains("shaderPack:BSL"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_file_is_empty() {
        let dir = std::env::temp_dir().join(format!("stratus-opts-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let opts = OptionsFile::load(&dir).unwrap();
        assert!(opts.resource_packs().is_empty());
        assert_eq!(opts.shader_pack(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
