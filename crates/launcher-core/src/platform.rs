//! Operating system / architecture vocabulary shared by the
//! metadata, library and asset crates.
//!
//! Mojang's version metadata names operating systems `windows`,
//! `osx` and `linux`, and architectures `x86`, `x64` and `arm64`.
//! Those spellings are kept here so rule evaluation and classifier
//! selection speak the same language as the metadata.

use serde::{Deserialize, Serialize};

/// Operating system, in Mojang's naming.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Os {
    Windows,
    MacOs,
    Linux,
}

impl Os {
    /// Mojang's name for this OS (`windows` / `osx` / `linux`).
    pub fn mojang_name(&self) -> &'static str {
        match self {
            Self::Windows => "windows",
            Self::MacOs => "osx",
            Self::Linux => "linux",
        }
    }

    /// Parse a Mojang OS name. Returns `None` for unknown names so a
    /// rule for an OS this build does not know is never treated as a
    /// match by accident.
    pub fn from_mojang_name(name: &str) -> Option<Self> {
        match name {
            "windows" => Some(Self::Windows),
            "osx" | "macos" | "mac" => Some(Self::MacOs),
            "linux" => Some(Self::Linux),
            _ => None,
        }
    }
}

/// CPU architecture, in Mojang's naming.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Arch {
    X86,
    X86_64,
    Aarch64,
}

impl Arch {
    /// Mojang's name for this architecture (`x86` / `x64` / `arm64`).
    pub fn mojang_name(&self) -> &'static str {
        match self {
            Self::X86 => "x86",
            Self::X86_64 => "x64",
            Self::Aarch64 => "arm64",
        }
    }

    pub fn from_mojang_name(name: &str) -> Option<Self> {
        match name {
            "x86" => Some(Self::X86),
            "x64" | "x86_64" | "amd64" => Some(Self::X86_64),
            "arm64" | "aarch64" => Some(Self::Aarch64),
            _ => None,
        }
    }
}

/// A concrete target platform (OS + architecture).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Platform {
    pub os: Os,
    pub arch: Arch,
}

impl Platform {
    /// The platform this binary is running on.
    pub fn current() -> Self {
        let os = match std::env::consts::OS {
            "windows" => Os::Windows,
            "macos" => Os::MacOs,
            _ => Os::Linux,
        };
        let arch = match std::env::consts::ARCH {
            "x86" => Arch::X86,
            "aarch64" => Arch::Aarch64,
            _ => Arch::X86_64,
        };
        Self { os, arch }
    }

    /// Mojang's classifier key for natives on this platform, e.g.
    /// `natives-linux`.
    pub fn natives_key(&self) -> String {
        format!("natives-{}", self.os.mojang_name())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mojang_names_round_trip() {
        assert_eq!(Os::from_mojang_name("osx"), Some(Os::MacOs));
        assert_eq!(Os::Linux.mojang_name(), "linux");
        assert_eq!(Arch::from_mojang_name("x64"), Some(Arch::X86_64));
        assert_eq!(Arch::Aarch64.mojang_name(), "arm64");
        assert_eq!(Os::from_mojang_name("solaris"), None);
    }

    #[test]
    fn current_platform_is_known() {
        let p = Platform::current();
        assert!(p.natives_key().starts_with("natives-"));
    }
}
