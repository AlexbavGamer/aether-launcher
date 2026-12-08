//! The HTTP half of the auth flow: Microsoft token exchange,
//! Xbox Live, XSTS, Minecraft Services login and profile.
//!
//! Every response body is treated as untrusted input: JSON is
//! parsed with `serde` and every field access goes through
//! `Option`/`Result` — no `unwrap()` on external data anywhere in
//! this module. Error bodies are parsed for their structured
//! fields (`XErr`, `error`, `error_description`) so the UI can
//! explain what happened instead of showing a bare status code.
//!
//! What only a real sign-in can prove (AU-1, live validation
//! still pending): whether Microsoft/Xbox accept the requests
//! exactly as built here (including the `x-xbl-contract-version`
//! header), which `XErr` codes real accounts hit, whether a
//! refresh answer ever omits the rotated refresh token, and
//! whether the app is approved for the Minecraft API (403 until
//! then). Everything below is verified against local fixtures
//! only — a passing test suite is not proof the live flow works.

use reqwest::{Client, StatusCode, redirect::Policy};
use serde::Deserialize;
use tracing::{debug, info};

use crate::config::AuthConfig;
use crate::device_code::{DeviceCodeIssued, DeviceCodeStart, DeviceCodeWireResponse};
use crate::error::{AuthError, Result};
use crate::models::MinecraftProfile;

// ----------------------------------------------------------------
// Response shapes (all fields optional where the service might
// omit them; validated after parsing).
// ----------------------------------------------------------------

/// Microsoft token endpoint response. Tokens are redacted by
/// the manual `Debug` impl below (AU-4): never log them.
#[derive(Deserialize)]
pub(crate) struct MicrosoftTokenResponse {
    #[serde(default)]
    access_token: Option<String>,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    error_description: Option<String>,
}

impl std::fmt::Debug for MicrosoftTokenResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MicrosoftTokenResponse")
            .field(
                "access_token",
                &self.access_token.as_ref().map(|_| "<redacted>"),
            )
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "<redacted>"),
            )
            .field("error", &self.error)
            .field("error_description", &self.error_description)
            .finish()
    }
}

#[derive(Debug, Deserialize)]
struct XboxTokenResponse {
    #[serde(rename = "Token", default)]
    token: Option<String>,
    #[serde(rename = "DisplayClaims", default)]
    display_claims: Option<XboxDisplayClaims>,
    /// XSTS error body: `{"XErr": "2148916233", ...}`.
    #[serde(rename = "XErr", default)]
    x_err: Option<String>,
    #[serde(rename = "Message", default)]
    message: Option<String>,
    #[serde(rename = "Redirect", default)]
    redirect: Option<String>,
}

#[derive(Debug, Deserialize)]
struct XboxDisplayClaims {
    #[serde(default)]
    xui: Vec<XboxUserInfo>,
}

#[derive(Debug, Deserialize)]
struct XboxUserInfo {
    #[serde(default)]
    uhs: Option<String>,
}

#[derive(Debug, Deserialize)]
struct MinecraftLoginResponse {
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    access_token: Option<String>,
    #[serde(default)]
    expires_in: Option<u64>,
}

/// Result of a complete sign-in (code exchange or refresh): the
/// tokens and profile the `AccountManager` needs. The Microsoft
/// access token is deliberately *not* returned — it is only used
/// inside this flow to call Xbox Live.
///
/// Tokens are redacted by the manual `Debug` impl below (AU-4):
/// never log them.
pub struct FullLogin {
    /// New Microsoft refresh token, if the service returned one
    /// (it does on code exchange and on refresh when rotated).
    pub refresh_token: Option<String>,
    /// Minecraft access token (kept in memory only).
    pub minecraft_access_token: String,
    /// Lifetime of the Minecraft token, in seconds.
    pub minecraft_expires_in: u64,
    pub profile: MinecraftProfile,
}

impl std::fmt::Debug for FullLogin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FullLogin")
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "<redacted>"),
            )
            .field("minecraft_access_token", &"<redacted>")
            .field("minecraft_expires_in", &self.minecraft_expires_in)
            .field("profile", &self.profile)
            .finish()
    }
}

/// One answer of a device-code poll: the user has authorized
/// the code (with the Microsoft tokens), the code is still
/// waiting, or Microsoft asked the launcher to slow down.
#[derive(Debug)]
pub(crate) enum DeviceCodePoll {
    Authorized(MicrosoftTokenResponse),
    Pending,
    SlowDown,
}

/// Known XSTS error codes and what they mean for the user.
/// Source: the public Xbox Live / Minecraft auth documentation
/// (wording cross-checked against PrismLauncher's
/// `XboxAuthorizationStep`, which cites prismarine-auth).
/// The messages are in pt-BR: the Accounts screen shows them
/// to the user verbatim.
pub fn xsts_error_message(code: &str) -> String {
    match code {
        "2148916227" => "esta conta Microsoft foi banida pelo Xbox por violar os Padrões da Comunidade e não pode ser usada para entrar".to_string(),
        "2148916229" => "esta conta Microsoft está restrita no momento e o responsável ainda não deu permissão para jogar online; o responsável precisa mudar as permissões em account.microsoft.com/family".to_string(),
        "2148916233" => "esta conta Microsoft ainda não tem uma conta do Xbox Live; entre uma vez em xbox.com e crie uma gamertag, depois tente de novo".to_string(),
        "2148916234" => "esta conta Microsoft ainda não aceitou os Termos de Serviço do Xbox; entre e aceite-os, depois tente de novo".to_string(),
        "2148916235" => "o Xbox Live não está disponível na região desta conta".to_string(),
        "2148916236" => "esta conta Microsoft precisa de comprovação de idade para jogar; entre em login.live.com e informe a comprovação de idade".to_string(),
        "2148916237" => "esta conta Microsoft atingiu o limite de tempo de jogo e está impedida de entrar por enquanto".to_string(),
        "2148916238" => "esta é uma conta infantil e ainda não pode jogar online; um dos pais ou o responsável precisa mudar as configurações".to_string(),
        other => format!("o Xbox Live recusou o login (XErr {other})"),
    }
}

/// Whether an XSTS `Redirect` URL is safe to show to the user
/// as an action: only `https:` URLs without whitespace or
/// markup, so a forged error body cannot smuggle a
/// `javascript:`/`file:` link (or HTML) into the UI.
fn is_safe_redirect_url(url: &str) -> bool {
    url.starts_with("https://")
        && url.len() <= 2048
        && !url
            .chars()
            .any(|c| c.is_whitespace() || c == '<' || c == '>' || c == '"' || c == '\'')
}

/// Parse an XSTS/Xbox error body for its `XErr` code, if any.
pub fn parse_x_err(body: &str) -> Option<String> {
    serde_json::from_str::<XboxTokenResponse>(body)
        .ok()
        .and_then(|r| r.x_err)
}

/// Encode key/value pairs as `application/x-www-form-urlencoded`
/// (used for the Microsoft token endpoint; `reqwest`'s `.form()`
/// needs a feature this workspace does not enable).
fn urlencoded(pairs: &[(&str, &str)]) -> String {
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    for (key, value) in pairs {
        serializer.append_pair(key, value);
    }
    serializer.finish()
}

/// The HTTP client for the auth flow. Endpoints come from
/// `AuthConfig` so tests can point them at a local fixture server.
#[derive(Debug, Clone)]
pub struct AuthFlow {
    client: Client,
    config: AuthConfig,
}

/// Redirect policy for the auth HTTP client (D-2): never follow
/// a redirect to a non-HTTPS URL. The default reqwest policy
/// follows up to 10 redirects, including https→http downgrades.
/// An `http://` loopback redirect is still followed so local
/// fixture servers keep working in tests. Mirrors the policy in
/// `download-manager` (and `provider-technic`).
fn redirect_policy() -> Policy {
    Policy::custom(|attempt| {
        let url = attempt.url();
        if url.scheme() == "https" {
            return attempt.follow();
        }
        if url.scheme() == "http"
            && matches!(
                url.host_str(),
                Some("127.0.0.1") | Some("localhost") | Some("[::1]")
            )
        {
            return attempt.follow();
        }
        attempt.stop()
    })
}

impl AuthFlow {
    pub fn new(config: AuthConfig) -> Result<Self> {
        let client = Client::builder()
            .user_agent("Stratus-Launcher/0.1.0")
            .redirect(redirect_policy())
            .build()
            .map_err(|e| AuthError::Http(format!("não foi possível montar o cliente HTTP: {e}")))?;
        Ok(Self { client, config })
    }

    /// Build with a plain default client. Infallible:
    /// `Client::new` cannot fail, so this is the last-resort
    /// fallback when even the configured client builder fails
    /// (A-6: no `expect` on the startup path). The fallback
    /// still tries the redirect policy first.
    pub fn new_with_plain_client(config: AuthConfig) -> Self {
        let client = Client::builder()
            .user_agent("Stratus-Launcher/0.1.0")
            .redirect(redirect_policy())
            .build()
            .unwrap_or_else(|_| Client::new());
        Self { client, config }
    }

    pub fn config(&self) -> &AuthConfig {
        &self.config
    }

    // -- Microsoft ------------------------------------------------

    /// Exchange an authorization code for Microsoft tokens
    /// (Authorization Code + PKCE, public client, no secret).
    /// `redirect_uri` must be the exact loopback redirect this
    /// login attempt authorized with
    /// (`http://localhost:<porta>`): Microsoft refuses the
    /// exchange when it differs from the authorize request.
    pub(crate) async fn exchange_code(
        &self,
        code: &str,
        verifier: &str,
        redirect_uri: &str,
    ) -> Result<MicrosoftTokenResponse> {
        let body = urlencoded(&[
            ("client_id", self.config.client_id.as_str()),
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", redirect_uri),
            ("code_verifier", verifier),
            ("scope", self.config.scope.as_str()),
        ]);
        let response = self
            .client
            .post(&self.config.token_url)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await?;
        // The code exchange must return a refresh token (that is
        // the whole point of `offline_access`); a refresh may
        // legitimately omit it when the token is not rotated
        // (AU-2) — the caller keeps the old one then.
        self.parse_microsoft_token(response, true).await
    }

    /// Renew the Microsoft tokens with a refresh token.
    pub(crate) async fn refresh_microsoft(
        &self,
        refresh_token: &str,
    ) -> Result<MicrosoftTokenResponse> {
        let body = urlencoded(&[
            ("client_id", self.config.client_id.as_str()),
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
            ("scope", self.config.scope.as_str()),
        ]);
        let response = self
            .client
            .post(&self.config.token_url)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await?;
        // A refresh answer without a rotated `refresh_token` is
        // valid (AU-2): the old token stays in use.
        self.parse_microsoft_token(response, false).await
    }

    /// Parse the Microsoft token endpoint answer. The access
    /// token is always required. The refresh token is required
    /// only for the authorization-code grant (`require_refresh`):
    /// on a refresh grant Microsoft normally rotates it, but a
    /// refresh answer without one is valid — the caller keeps the
    /// previous refresh token (AU-2).
    async fn parse_microsoft_token(
        &self,
        response: reqwest::Response,
        require_refresh: bool,
    ) -> Result<MicrosoftTokenResponse> {
        let status = response.status();
        let body = response.text().await?;
        let parsed: MicrosoftTokenResponse = serde_json::from_str(&body).map_err(|e| {
            AuthError::InvalidResponse(format!(
                "o endpoint de token da Microsoft respondeu {status} com um corpo ilegível: {e}"
            ))
        })?;
        if !status.is_success() {
            let detail = parsed
                .error_description
                .clone()
                .or(parsed.error.clone())
                .unwrap_or_else(|| format!("HTTP {status}"));
            return Err(AuthError::TokenExchange(detail));
        }
        if parsed.access_token.is_none() {
            return Err(AuthError::InvalidResponse(
                "o endpoint de token da Microsoft não devolveu um access token".to_string(),
            ));
        }
        if require_refresh && parsed.refresh_token.is_none() {
            return Err(AuthError::InvalidResponse(
                "o endpoint de token da Microsoft não devolveu um refresh token".to_string(),
            ));
        }
        Ok(parsed)
    }

    // -- Device code ---------------------------------------------

    /// Start the device-code flow: ask Microsoft for a device
    /// code (no redirect URI, no PKCE). Returns the public
    /// answer the UI shows plus the private `device_code` the
    /// launcher polls with.
    pub(crate) async fn request_device_code(&self) -> Result<DeviceCodeIssued> {
        let body = urlencoded(&[
            ("client_id", self.config.client_id.as_str()),
            ("scope", self.config.scope.as_str()),
        ]);
        let response = self
            .client
            .post(&self.config.devicecode_url)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await?;
        let status = response.status();
        let text = response.text().await?;
        let parsed: DeviceCodeWireResponse = serde_json::from_str(&text).map_err(|e| {
            AuthError::InvalidResponse(format!(
                "o endpoint de device code da Microsoft respondeu {status} com um corpo ilegível: {e}"
            ))
        })?;
        let (start, device_code) = DeviceCodeStart::from_wire(parsed)?;
        Ok(DeviceCodeIssued { start, device_code })
    }

    /// One device-code poll: ask the token endpoint whether the
    /// user has authorized the code yet. `authorization_pending`
    /// means "keep polling"; `slow_down` means "poll less
    /// often"; `expired_token` / `access_denied` are terminal
    /// errors (mapped to [`AuthError::DeviceCodeExpired`] /
    /// [`AuthError::DeviceCodeDenied`]). A successful answer
    /// must carry a refresh token (the whole point of
    /// `offline_access`).
    pub(crate) async fn poll_device_code(&self, device_code: &str) -> Result<DeviceCodePoll> {
        let body = urlencoded(&[
            ("client_id", self.config.client_id.as_str()),
            ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ("device_code", device_code),
        ]);
        let response = self
            .client
            .post(&self.config.token_url)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await?;
        let status = response.status();
        let text = response.text().await?;
        let parsed: MicrosoftTokenResponse = serde_json::from_str(&text).map_err(|e| {
            AuthError::InvalidResponse(format!(
                "o endpoint de token da Microsoft respondeu {status} com um corpo ilegível: {e}"
            ))
        })?;
        if status.is_success() {
            return self.parse_microsoft_token_success(parsed, true);
        }
        match parsed.error.as_deref() {
            Some("authorization_pending") => Ok(DeviceCodePoll::Pending),
            Some("slow_down") => Ok(DeviceCodePoll::SlowDown),
            Some("expired_token") => Err(AuthError::DeviceCodeExpired),
            Some("access_denied") => Err(AuthError::DeviceCodeDenied),
            _ => {
                let detail = parsed
                    .error_description
                    .or(parsed.error)
                    .unwrap_or_else(|| format!("HTTP {status}"));
                Err(AuthError::TokenExchange(detail))
            }
        }
    }

    /// Validate a successful token-endpoint answer (shared by
    /// the device-code poll; the code/refresh grants use
    /// `parse_microsoft_token` instead because they also need
    /// the error-body mapping).
    fn parse_microsoft_token_success(
        &self,
        parsed: MicrosoftTokenResponse,
        require_refresh: bool,
    ) -> Result<DeviceCodePoll> {
        if parsed.access_token.is_none() {
            return Err(AuthError::InvalidResponse(
                "o endpoint de token da Microsoft não devolveu um access token".to_string(),
            ));
        }
        if require_refresh && parsed.refresh_token.is_none() {
            return Err(AuthError::InvalidResponse(
                "o endpoint de token da Microsoft não devolveu um refresh token".to_string(),
            ));
        }
        Ok(DeviceCodePoll::Authorized(parsed))
    }

    // -- Xbox Live / XSTS ----------------------------------------

    /// Authenticate to Xbox Live with the Microsoft access token.
    /// Returns `(xbl_token, uhs)`.
    ///
    /// Depends on Microsoft's Xbox Live service: the
    /// `x-xbl-contract-version: 1` header is part of the
    /// documented request (Microsoft Learn, "Xbox services
    /// sign-in for title websites", step 3 — it is also what
    /// PrismLauncher sends). It was missing here (AU-5a) and is
    /// now sent on both Xbox calls; only a real sign-in (AU-1)
    /// confirms end to end whether the service accepts the flow
    /// with or without it.
    pub async fn xbox_live(&self, ms_access_token: &str) -> Result<(String, String)> {
        let body = serde_json::json!({
            "Properties": {
                "AuthMethod": "RPS",
                "SiteName": "user.auth.xboxlive.com",
                "RpsTicket": format!("d={ms_access_token}"),
            },
            "RelyingParty": "http://auth.xboxlive.com",
            "TokenType": "JWT",
        });
        let response = self
            .client
            .post(&self.config.xbox_live_url)
            .header("x-xbl-contract-version", "1")
            .json(&body)
            .send()
            .await?;
        let (token, uhs) = self.parse_xbox_token(response, "Xbox Live").await?;
        debug!("Xbox Live sign-in succeeded");
        Ok((token, uhs))
    }

    /// Authorize with XSTS using the Xbox Live token. Returns
    /// `(xsts_token, uhs)`. A 401 with an `XErr` body is mapped to
    /// a human-readable [`AuthError::Xbox`] message.
    ///
    /// Same `x-xbl-contract-version: 1` header as [`xbox_live`](Self::xbox_live)
    /// (Microsoft Learn documents it on this endpoint too — step
    /// 4 of the same page; AU-5a).
    pub async fn xsts(&self, xbl_token: &str) -> Result<(String, String)> {
        let body = serde_json::json!({
            "Properties": {
                "SandboxId": "RETAIL",
                "UserTokens": [xbl_token],
            },
            "RelyingParty": "rp://api.minecraftservices.com/",
            "TokenType": "JWT",
        });
        let response = self
            .client
            .post(&self.config.xsts_url)
            .header("x-xbl-contract-version", "1")
            .json(&body)
            .send()
            .await?;
        let (token, uhs) = self.parse_xbox_token(response, "XSTS").await?;
        debug!("XSTS authorization succeeded");
        Ok((token, uhs))
    }

    async fn parse_xbox_token(
        &self,
        response: reqwest::Response,
        service: &str,
    ) -> Result<(String, String)> {
        let status = response.status();
        let body = response.text().await?;
        let parsed: XboxTokenResponse = serde_json::from_str(&body).map_err(|e| {
            AuthError::InvalidResponse(format!(
                "{service} respondeu {status} com um corpo ilegível: {e}"
            ))
        })?;
        if !status.is_success() {
            if let Some(code) = parsed.x_err.clone() {
                let mut message = xsts_error_message(&code);
                if let Some(detail) = parsed.message {
                    message = format!("{message} ({detail})");
                }
                // AU-5d: XSTS sometimes points at the page that
                // fixes the problem (e.g. `signup.live.com`
                // for 6233, "no Xbox Live account yet"). Show
                // it as an action instead of dropping it — but
                // only a safe `https:` URL (see
                // `is_safe_redirect_url`), so a forged error
                // body cannot smuggle a link into the UI.
                if let Some(redirect) = parsed.redirect.filter(|u| is_safe_redirect_url(u)) {
                    message = format!("{message} (abra {redirect} para resolver)");
                }
                return Err(AuthError::Xbox(message));
            }
            return Err(AuthError::Xbox(format!(
                "{service} respondeu {status} sem um código XErr"
            )));
        }
        let token = parsed.token.ok_or_else(|| {
            AuthError::InvalidResponse(format!("{service} não devolveu um token"))
        })?;
        let uhs = parsed
            .display_claims
            .and_then(|claims| claims.xui.into_iter().next())
            .and_then(|user| user.uhs)
            .ok_or_else(|| {
                AuthError::InvalidResponse(format!(
                    "{service} não devolveu o hash do usuário (uhs)"
                ))
            })?;
        Ok((token, uhs))
    }

    // -- Minecraft Services --------------------------------------

    /// Log in to Minecraft Services with the XSTS token + uhs.
    /// A **403** here means the app has not been approved for the
    /// Minecraft API yet — see [`AuthError::MinecraftNotApproved`].
    pub async fn minecraft_login(&self, xsts_token: &str, uhs: &str) -> Result<(String, u64)> {
        let body = serde_json::json!({
            "identityToken": format!("XBL3.0 x={uhs};{xsts_token}"),
        });
        let response = self
            .client
            .post(&self.config.minecraft_login_url)
            .json(&body)
            .send()
            .await?;
        let status = response.status();
        let text = response.text().await?;
        if status == StatusCode::FORBIDDEN {
            return Err(AuthError::MinecraftNotApproved);
        }
        let parsed: MinecraftLoginResponse = serde_json::from_str(&text).map_err(|e| {
            AuthError::InvalidResponse(format!(
                "o Minecraft Services respondeu {status} com um corpo ilegível: {e}"
            ))
        })?;
        if !status.is_success() {
            return Err(AuthError::Http(format!(
                "o login no Minecraft Services falhou com HTTP {status}"
            )));
        }
        let token = parsed.access_token.ok_or_else(|| {
            AuthError::InvalidResponse(
                "o Minecraft Services não devolveu um access token".to_string(),
            )
        })?;
        let _ = parsed.username;
        Ok((token, parsed.expires_in.unwrap_or(86_400)))
    }

    /// Fetch the Minecraft profile. A **404** means the account
    /// does not own Minecraft: Java Edition.
    pub async fn minecraft_profile(&self, mc_access_token: &str) -> Result<MinecraftProfile> {
        let response = self
            .client
            .get(&self.config.minecraft_profile_url)
            .bearer_auth(mc_access_token)
            .send()
            .await?;
        let status = response.status();
        if status == StatusCode::NOT_FOUND {
            return Err(AuthError::NoMinecraftGame);
        }
        let text = response.text().await?;
        if !status.is_success() {
            return Err(AuthError::Http(format!(
                "a consulta ao perfil do Minecraft falhou com HTTP {status}"
            )));
        }
        let profile: MinecraftProfile = serde_json::from_str(&text).map_err(|e| {
            AuthError::InvalidResponse(format!("o perfil do Minecraft veio ilegível: {e}"))
        })?;
        if profile.name.trim().is_empty() || profile.id.trim().is_empty() {
            return Err(AuthError::InvalidResponse(
                "o perfil do Minecraft veio sem nome ou sem id".to_string(),
            ));
        }
        Ok(profile)
    }

    // -- Full chains ---------------------------------------------

    /// The whole chain after the code exchange:
    /// Microsoft token -> Xbox Live -> XSTS -> Minecraft login ->
    /// profile.
    pub(crate) async fn full_login_from_ms_token(
        &self,
        ms_token: MicrosoftTokenResponse,
    ) -> Result<FullLogin> {
        let ms_access = ms_token.access_token.ok_or_else(|| {
            AuthError::InvalidResponse("a Microsoft não devolveu um access token".to_string())
        })?;
        let (xbl_token, xbl_uhs) = self.xbox_live(&ms_access).await?;
        let (xsts_token, uhs) = self.xsts(&xbl_token).await?;
        // The user hash must be the same account on both steps
        // (AU-5b): a mismatch means the XSTS token is not for the
        // user who just signed in to Xbox Live.
        if xbl_uhs != uhs {
            return Err(AuthError::InvalidResponse(
                "o Xbox Live e o XSTS devolveram hashes de usuário diferentes neste login; recusando continuar"
                    .to_string(),
            ));
        }
        let (mc_token, mc_expires) = self.minecraft_login(&xsts_token, &uhs).await?;
        let profile = self.minecraft_profile(&mc_token).await?;
        info!(player = %profile.name, "Minecraft sign-in completed");
        Ok(FullLogin {
            refresh_token: ms_token.refresh_token,
            minecraft_access_token: mc_token,
            minecraft_expires_in: mc_expires,
            profile,
        })
    }

    /// Complete sign-in from an authorization code + PKCE
    /// verifier, using the loopback redirect URI the code was
    /// authorized with (it must match the authorize request
    /// exactly).
    pub async fn full_login(
        &self,
        code: &str,
        verifier: &str,
        redirect_uri: &str,
    ) -> Result<FullLogin> {
        let ms_token = self.exchange_code(code, verifier, redirect_uri).await?;
        self.full_login_from_ms_token(ms_token).await
    }

    /// Complete sign-in from a stored refresh token.
    pub async fn full_refresh(&self, refresh_token: &str) -> Result<FullLogin> {
        let ms_token = self.refresh_microsoft(refresh_token).await?;
        self.full_login_from_ms_token(ms_token).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x_err_known_codes_have_messages() {
        assert!(xsts_error_message("2148916227").contains("banida"));
        assert!(xsts_error_message("2148916229").contains("responsável"));
        assert!(xsts_error_message("2148916233").contains("não tem uma conta do Xbox Live"));
        assert!(xsts_error_message("2148916234").contains("Termos de Serviço"));
        assert!(xsts_error_message("2148916235").contains("região"));
        assert!(xsts_error_message("2148916236").contains("comprovação de idade"));
        // 6236 (proof of age) and 6237 (playtime limit) must not
        // share one message (AU-5c).
        assert!(xsts_error_message("2148916237").contains("tempo de jogo"));
        assert_ne!(
            xsts_error_message("2148916236"),
            xsts_error_message("2148916237")
        );
        assert!(xsts_error_message("2148916238").contains("infantil"));
        assert!(xsts_error_message("9999999999").contains("XErr"));
    }

    #[test]
    fn redirect_url_must_be_safe_https_to_show() {
        // AU-5d: only a plain https URL may be shown to the user
        // as an action; anything else is dropped.
        assert!(is_safe_redirect_url("https://signup.live.com/signup"));
        assert!(!is_safe_redirect_url("http://signup.live.com/signup"));
        assert!(!is_safe_redirect_url("javascript:alert(1)"));
        assert!(!is_safe_redirect_url("https://example.com/a b"));
        assert!(!is_safe_redirect_url(
            "https://example.com/\"><script>alert(1)</script>"
        ));
        assert!(!is_safe_redirect_url(""));
    }

    /// D-2: the auth client never follows a redirect to a
    /// non-HTTPS URL, but still follows `http://` loopback
    /// redirects (local fixture servers). The "external" target
    /// is an unresolvable `.invalid` host: if the client
    /// followed it, `send()` would fail with a DNS error
    /// instead of returning the 302.
    #[tokio::test]
    async fn redirect_policy_stops_http_downgrade_but_follows_loopback() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let Ok(n) = socket.read(&mut buf).await else {
                        return;
                    };
                    let request = String::from_utf8_lossy(&buf[..n]).to_string();
                    let path = request.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let response = match path.as_str() {
                        "/to-external" => "HTTP/1.1 302 Found\r\nLocation: http://nonexistent.invalid/x\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_string(),
                        "/to-loopback" => format!(
                            "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{port}/final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        ),
                        "/final" => {
                            "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                                .to_string()
                        }
                        _ => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_string(),
                    };
                    let _ = socket.write_all(response.as_bytes()).await;
                });
            }
        });

        let client = Client::builder()
            .redirect(redirect_policy())
            .build()
            .unwrap();
        // Not followed: the client sees the 302 itself.
        let stopped = client
            .get(format!("http://127.0.0.1:{port}/to-external"))
            .send()
            .await
            .unwrap();
        assert_eq!(stopped.status(), StatusCode::FOUND);
        // Followed: loopback redirect lands on /final.
        let followed = client
            .get(format!("http://127.0.0.1:{port}/to-loopback"))
            .send()
            .await
            .unwrap();
        assert_eq!(followed.status(), StatusCode::OK);
        assert_eq!(followed.text().await.unwrap(), "ok");
    }

    #[test]
    fn debug_impls_redact_tokens() {
        let response = MicrosoftTokenResponse {
            access_token: Some("MS-ACCESS-SECRET".to_string()),
            refresh_token: Some("MS-REFRESH-SECRET".to_string()),
            error: None,
            error_description: None,
        };
        let text = format!("{response:?}");
        assert!(!text.contains("MS-ACCESS-SECRET"), "{text}");
        assert!(!text.contains("MS-REFRESH-SECRET"), "{text}");
        assert!(text.contains("<redacted>"), "{text}");

        let login = FullLogin {
            refresh_token: Some("MS-REFRESH-SECRET".to_string()),
            minecraft_access_token: "MC-ACCESS-SECRET".to_string(),
            minecraft_expires_in: 86_400,
            profile: MinecraftProfile {
                id: "069a79f444e94726a5befca90e38aaf5".to_string(),
                name: "Notch".to_string(),
                skins: vec![],
                capes: vec![],
            },
        };
        let text = format!("{login:?}");
        assert!(!text.contains("MS-REFRESH-SECRET"), "{text}");
        assert!(!text.contains("MC-ACCESS-SECRET"), "{text}");
        assert!(text.contains("Notch"), "{text}");
    }

    #[test]
    fn parse_x_err_reads_code() {
        let body = r#"{"XErr":"2148916233","Message":"The account does not have an Xbox account.","Redirect":"https://signup.live.com/signup"}"#;
        assert_eq!(parse_x_err(body).as_deref(), Some("2148916233"));
        assert_eq!(parse_x_err("{}"), None);
        assert_eq!(parse_x_err("not json"), None);
    }

    #[test]
    fn profile_uuid_parses_32_hex() {
        let profile = MinecraftProfile {
            id: "069a79f444e94726a5befca90e38aaf5".to_string(),
            name: "Notch".to_string(),
            skins: vec![],
            capes: vec![],
        };
        assert_eq!(
            profile.uuid().unwrap().to_string(),
            "069a79f4-44e9-4726-a5be-fca90e38aaf5"
        );
    }

    #[test]
    fn profile_uuid_rejects_bad_id() {
        let profile = MinecraftProfile {
            id: "not-a-uuid".to_string(),
            name: "Notch".to_string(),
            skins: vec![],
            capes: vec![],
        };
        assert!(profile.uuid().is_err());
    }

    #[test]
    fn minecraft_not_approved_message_is_actionable() {
        let err = AuthError::MinecraftNotApproved;
        let text = err.to_string();
        assert!(text.contains("minecraft_not_approved"));
        assert!(text.contains("aka.ms/mce-reviewappid"));
        assert!(text.contains("não é um erro do launcher"));
    }
}
