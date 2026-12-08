//! Account and profile models. None of these types holds a
//! token: tokens live in the OS keyring (refresh token) or in the
//! in-memory session cache (Minecraft access token) only.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Health of a stored account, as the UI shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountStatus {
    /// Signed in; the last refresh worked.
    Active,
    /// The last automatic refresh failed (expired/revoked
    /// sign-in, or the keyring was unavailable). The account is
    /// kept so the user can sign in again instead of losing it.
    RefreshFailed,
}

impl AccountStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::RefreshFailed => "refresh_failed",
        }
    }
}

/// A signed-in Microsoft account. This is the only thing written
/// to the accounts file — it contains no tokens.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Account {
    /// Local id of this account record.
    pub id: Uuid,
    /// Minecraft UUID (from the profile endpoint).
    pub minecraft_uuid: Uuid,
    /// Minecraft player name.
    pub minecraft_name: String,
    /// Always `"microsoft"` for now (Phase 4 only supports
    /// Microsoft accounts).
    pub account_type: String,
    /// Active skin URL from the profile, if the account has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skin_url: Option<String>,
    pub status: AccountStatus,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_refreshed_at: Option<DateTime<Utc>>,
}

impl Account {
    pub fn new(minecraft_uuid: Uuid, minecraft_name: String, skin_url: Option<String>) -> Self {
        let now = Utc::now();
        Self {
            id: Uuid::new_v4(),
            minecraft_uuid,
            minecraft_name,
            account_type: "microsoft".to_string(),
            skin_url,
            status: AccountStatus::Active,
            created_at: now,
            updated_at: now,
            last_refreshed_at: Some(now),
        }
    }
}

/// Minecraft profile from `GET /minecraft/profile`: id, name,
/// skins and capes. The `id` is the 32-hex-character UUID without
/// dashes; [`MinecraftProfile::uuid`] parses it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MinecraftProfile {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub skins: Vec<MinecraftSkin>,
    #[serde(default)]
    pub capes: Vec<MinecraftCape>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MinecraftSkin {
    pub id: String,
    pub state: String,
    pub url: String,
    #[serde(default)]
    pub variant: Option<String>,
    #[serde(default)]
    pub alias: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MinecraftCape {
    pub id: String,
    pub state: String,
    pub url: String,
    #[serde(default)]
    pub alias: Option<String>,
}

impl MinecraftProfile {
    /// Parse the 32-hex `id` into a UUID.
    pub fn uuid(&self) -> Result<Uuid, crate::error::AuthError> {
        let hex = self.id.trim();
        if hex.len() != 32 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(crate::error::AuthError::InvalidResponse(format!(
                "o perfil do Minecraft devolveu um id inválido: {hex}"
            )));
        }
        let dashed = format!(
            "{}-{}-{}-{}-{}",
            &hex[0..8],
            &hex[8..12],
            &hex[12..16],
            &hex[16..20],
            &hex[20..32]
        );
        Uuid::parse_str(&dashed).map_err(|e| {
            crate::error::AuthError::InvalidResponse(format!(
                "o perfil do Minecraft devolveu um id inválido: {e}"
            ))
        })
    }

    /// URL of the active skin, if any.
    ///
    /// Mojang's profile API returns the texture URL as plain
    /// `http://textures.minecraft.net/...`, and the app's CSP only
    /// allows `https:` images — an `http:` URL would be blocked
    /// at render time and the avatar would fall back to Crafatar
    /// (which may serve a stale default face). Normalize the
    /// Mojang texture host to `https:` here, the single place
    /// both login and refresh store the skin from (the same file
    /// is served over `https:`). Only that host is rewritten;
    /// any other URL is returned unchanged. Accounts saved
    /// before this fix keep an `http:` URL in `accounts.json`;
    /// the frontend normalizes again at render time, so no
    /// relogin is needed for those either.
    pub fn active_skin_url(&self) -> Option<String> {
        self.skins
            .iter()
            .find(|s| s.state == "ACTIVE")
            .or_else(|| self.skins.first())
            .map(|s| normalize_mojang_texture_url(&s.url))
    }
}

/// Rewrite `http://textures.minecraft.net/...` to `https://...`.
/// Only the Mojang texture host is rewritten; any other URL is
/// returned unchanged.
fn normalize_mojang_texture_url(url: &str) -> String {
    const HTTP_PREFIX: &str = "http://textures.minecraft.net/";
    if let Some(rest) = url.strip_prefix(HTTP_PREFIX) {
        format!("https://textures.minecraft.net/{rest}")
    } else {
        url.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skin(id: &str, state: &str, url: &str) -> MinecraftSkin {
        MinecraftSkin {
            id: id.to_string(),
            state: state.to_string(),
            url: url.to_string(),
            variant: None,
            alias: None,
        }
    }

    fn profile(skins: Vec<MinecraftSkin>) -> MinecraftProfile {
        MinecraftProfile {
            id: "069a79f444e94726a5befca90e38aaf5".to_string(),
            name: "Notch".to_string(),
            skins,
            capes: Vec::new(),
        }
    }

    #[test]
    fn active_skin_url_prefers_the_active_skin() {
        let p = profile(vec![
            skin(
                "1",
                "INACTIVE",
                "https://textures.minecraft.net/texture/old",
            ),
            skin(
                "2",
                "ACTIVE",
                "https://textures.minecraft.net/texture/active",
            ),
        ]);
        assert_eq!(
            p.active_skin_url().as_deref(),
            Some("https://textures.minecraft.net/texture/active")
        );
    }

    #[test]
    fn active_skin_url_falls_back_to_the_first_skin() {
        let p = profile(vec![skin(
            "1",
            "INACTIVE",
            "https://textures.minecraft.net/texture/only",
        )]);
        assert_eq!(
            p.active_skin_url().as_deref(),
            Some("https://textures.minecraft.net/texture/only")
        );
    }

    #[test]
    fn active_skin_url_is_none_without_skins() {
        assert_eq!(profile(vec![]).active_skin_url(), None);
    }

    #[test]
    fn active_skin_url_normalizes_http_texture_url_to_https() {
        // The profile API returns the skin as plain http; the
        // app CSP blocks http images, so the URL is stored https.
        let p = profile(vec![skin(
            "1",
            "ACTIVE",
            "http://textures.minecraft.net/texture/abc123",
        )]);
        assert_eq!(
            p.active_skin_url().as_deref(),
            Some("https://textures.minecraft.net/texture/abc123")
        );
    }

    #[test]
    fn skin_url_normalization_leaves_other_urls_alone() {
        assert_eq!(
            normalize_mojang_texture_url("https://textures.minecraft.net/texture/abc"),
            "https://textures.minecraft.net/texture/abc"
        );
        assert_eq!(
            normalize_mojang_texture_url("http://example.com/skin.png"),
            "http://example.com/skin.png"
        );
        // A lookalike host is not the Mojang texture host.
        assert_eq!(
            normalize_mojang_texture_url("http://textures.minecraft.net.evil.com/x"),
            "http://textures.minecraft.net.evil.com/x"
        );
    }
}
