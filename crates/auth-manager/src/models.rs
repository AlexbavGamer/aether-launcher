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

/// Account kinds stored in [`Account::account_type`].
pub const ACCOUNT_TYPE_MICROSOFT: &str = "microsoft";
pub const ACCOUNT_TYPE_OFFLINE: &str = "offline";

/// A Minecraft player name is 3–16 characters of ASCII letters,
/// digits and `_` — the same rule the game enforces for names.
///
/// Returns the trimmed name, or a pt-BR error explaining the rule.
pub fn validate_offline_name(name: &str) -> Result<String, crate::error::AuthError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(crate::error::AuthError::InvalidOfflineName(
            "o nome está vazio".to_string(),
        ));
    }
    if name.chars().count() < 3 || name.chars().count() > 16 {
        return Err(crate::error::AuthError::InvalidOfflineName(
            "o nome precisa ter de 3 a 16 caracteres".to_string(),
        ));
    }
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err(crate::error::AuthError::InvalidOfflineName(
            "o nome só pode ter letras, números e _".to_string(),
        ));
    }
    Ok(name.to_string())
}

/// A signed-in Microsoft account, or a local offline account.
/// This is the only thing written to the accounts file — it
/// contains no tokens.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Account {
    /// Local id of this account record.
    pub id: Uuid,
    /// Minecraft UUID: from the profile endpoint for Microsoft
    /// accounts, the standard offline UUID for offline accounts.
    pub minecraft_uuid: Uuid,
    /// Minecraft player name.
    pub minecraft_name: String,
    /// `"microsoft"` or `"offline"` (see
    /// [`ACCOUNT_TYPE_MICROSOFT`] / [`ACCOUNT_TYPE_OFFLINE`]).
    pub account_type: String,
    /// Active skin URL from the profile, if the account has one.
    /// Always `None` for offline accounts.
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
            account_type: ACCOUNT_TYPE_MICROSOFT.to_string(),
            skin_url,
            status: AccountStatus::Active,
            created_at: now,
            updated_at: now,
            last_refreshed_at: Some(now),
        }
    }

    /// An offline account: just a player name, no password, no
    /// token and no keyring entry. The UUID is the standard
    /// offline UUID for the name (`OfflinePlayer:<nome>`, UUID
    /// v3), so it is stable across restarts and matches what
    /// offline-mode servers expect. Never refreshes.
    pub fn new_offline(minecraft_name: String) -> Self {
        let now = Utc::now();
        Self {
            id: Uuid::new_v4(),
            minecraft_uuid: launch_engine::offline_uuid(&minecraft_name),
            minecraft_name,
            account_type: ACCOUNT_TYPE_OFFLINE.to_string(),
            skin_url: None,
            status: AccountStatus::Active,
            created_at: now,
            updated_at: now,
            last_refreshed_at: None,
        }
    }

    /// Whether this account is a local offline account (`true`)
    /// or a Microsoft account (`false`).
    pub fn is_offline(&self) -> bool {
        self.account_type == ACCOUNT_TYPE_OFFLINE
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
