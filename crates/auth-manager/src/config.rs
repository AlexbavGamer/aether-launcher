//! Fixed values for the Microsoft / Xbox / Minecraft auth flow.
//!
//! These are the exact values from `AUTH_MICROSOFT.md` in the
//! project root. The client ID is a public identifier of the
//! registered app (personal Microsoft accounts only); there is no
//! client secret — the app is a public desktop client. Do not
//! change the redirect URI without re-registering the app: the
//! value sent in every request must be identical to the registered
//! one.

/// Application (client) ID of the Aether Launcher app registered
/// in Microsoft Entra (personal accounts only). Public identifier,
/// not a secret. Configurable per-installation through
/// `AppConfig.auth.microsoft_client_id` if the app is ever
/// re-registered; the default is this value.
pub const DEFAULT_MICROSOFT_CLIENT_ID: &str = "3f7878b8-0689-4b1e-89b4-44e468963294";

/// Redirect URI registered for the app (Mobile and desktop
/// applications platform, suggested native-client value).
pub const REDIRECT_URI: &str = "https://login.microsoftonline.com/common/oauth2/nativeclient";

/// Authorization endpoint (`consumers` tenant: the
/// `XboxLive.signin` scope only works with personal accounts).
pub const AUTHORIZE_URL: &str = "https://login.microsoftonline.com/consumers/oauth2/v2.0/authorize";

/// Token endpoint (`consumers` tenant).
pub const TOKEN_URL: &str = "https://login.microsoftonline.com/consumers/oauth2/v2.0/token";

/// Xbox Live authentication endpoint.
pub const XBOX_LIVE_URL: &str = "https://user.auth.xboxlive.com/user/authenticate";

/// XSTS authorization endpoint.
pub const XSTS_URL: &str = "https://xsts.auth.xboxlive.com/xsts/authorize";

/// Minecraft Services login endpoint.
pub const MINECRAFT_LOGIN_URL: &str =
    "https://api.minecraftservices.com/authentication/login_with_xbox";

/// Minecraft Services profile endpoint.
pub const MINECRAFT_PROFILE_URL: &str = "https://api.minecraftservices.com/minecraft/profile";

/// Scope requested at authorization time.
pub const SCOPE: &str = "XboxLive.signin offline_access";

/// Where to request approval for the Minecraft API (new apps are
/// not approved automatically; without it the login endpoint
/// answers 403 — see `AuthError::MinecraftNotApproved`).
pub const MINECRAFT_API_APPROVAL_URL: &str = "https://aka.ms/mce-reviewappid";

/// Service name used for the OS secure storage entries.
pub const KEYRING_SERVICE: &str = "aether-launcher";

/// Endpoints + client identity for one auth flow. Everything has a
/// fixed default; tests point the URLs at a local fixture server.
#[derive(Debug, Clone)]
pub struct AuthConfig {
    pub client_id: String,
    pub redirect_uri: String,
    pub authorize_url: String,
    pub token_url: String,
    pub xbox_live_url: String,
    pub xsts_url: String,
    pub minecraft_login_url: String,
    pub minecraft_profile_url: String,
    pub scope: String,
}

impl Default for AuthConfig {
    fn default() -> Self {
        Self {
            client_id: DEFAULT_MICROSOFT_CLIENT_ID.to_string(),
            redirect_uri: REDIRECT_URI.to_string(),
            authorize_url: AUTHORIZE_URL.to_string(),
            token_url: TOKEN_URL.to_string(),
            xbox_live_url: XBOX_LIVE_URL.to_string(),
            xsts_url: XSTS_URL.to_string(),
            minecraft_login_url: MINECRAFT_LOGIN_URL.to_string(),
            minecraft_profile_url: MINECRAFT_PROFILE_URL.to_string(),
            scope: SCOPE.to_string(),
        }
    }
}

impl AuthConfig {
    /// Config for tests: every endpoint is served by one local
    /// fixture server at `base` (`{base}/token`, `{base}/xbox`,
    /// `{base}/xsts`, `{base}/mc-login`, `{base}/mc-profile`).
    /// The authorize URL is never fetched in tests.
    pub fn for_test_base(base: &str) -> Self {
        let base = base.trim_end_matches('/');
        Self {
            client_id: "test-client-id".to_string(),
            token_url: format!("{base}/token"),
            xbox_live_url: format!("{base}/xbox"),
            xsts_url: format!("{base}/xsts"),
            minecraft_login_url: format!("{base}/mc-login"),
            minecraft_profile_url: format!("{base}/mc-profile"),
            ..Self::default()
        }
    }
}
