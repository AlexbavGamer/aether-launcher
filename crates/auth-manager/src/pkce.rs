//! PKCE (RFC 7636) and the Microsoft authorization URL.
//!
//! The verifier is 32 random bytes, base64url-encoded without
//! padding (43 characters); the challenge is the SHA-256 of the
//! verifier, also base64url without padding (`S256`).

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use rand::Rng;
use sha2::{Digest, Sha256};
use url::Url;

use crate::config::AuthConfig;
use crate::error::{AuthError, Result};

/// A fresh PKCE verifier (43 URL-safe characters).
pub fn generate_verifier() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// `S256` challenge for a verifier.
pub fn code_challenge(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(digest)
}

/// A fresh random `state` value (32 random bytes, base64url).
pub fn generate_state() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// The Microsoft authorization URL the user opens in the system
/// browser. The redirect URI is the loopback address of the
/// temporary local server for this login attempt
/// (`http://localhost:<porta>`, see
/// [`loopback_redirect_uri`](crate::config::loopback_redirect_uri)):
/// after signing in, Microsoft sends the browser to that address
/// with `?code=...&state=...` and the local server receives the
/// code — no manual copy step. The exact same redirect URI must
/// be sent again when the code is exchanged, or Microsoft
/// refuses the exchange.
pub fn build_authorize_url(
    config: &AuthConfig,
    verifier: &str,
    state: &str,
    redirect_uri: &str,
) -> Result<String> {
    let mut url = Url::parse(&config.authorize_url)
        .map_err(|e| AuthError::InvalidResponse(format!("URL de autorização inválida: {e}")))?;
    url.query_pairs_mut()
        .append_pair("client_id", &config.client_id)
        .append_pair("response_type", "code")
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("scope", &config.scope)
        .append_pair("code_challenge", &code_challenge(verifier))
        .append_pair("code_challenge_method", "S256")
        .append_pair("state", state);
    Ok(url.to_string())
}

/// The authorization code and the `state` of a redirect URL.
/// Only a full redirect URL is accepted
/// (`http://localhost:<porta>?code=...&state=...`), or a bare
/// query string with both parameters: a lone code has no `state`
/// to check against the pending login, so accepting it would skip
/// the CSRF check (AU-3). The returned `state` is always `Some`
/// — callers must still compare it with the pending login's
/// `state`. Used by the loopback server to parse the callback it
/// receives (and kept as the single query parser for this flow).
pub fn extract_code_and_state(input: &str) -> Result<(String, Option<String>)> {
    let input = input.trim();
    if input.is_empty() {
        return Err(AuthError::InvalidCode(
            "nenhum código de autorização foi recebido".to_string(),
        ));
    }
    if input.contains("code=") || input.contains("error=") || input.starts_with("http") {
        // Treat it as a URL (or a query string) and read the
        // parameters properly instead of splitting on '&'.
        let url_text = if input.contains("://") {
            input.to_string()
        } else {
            format!("https://localhost/?{input}")
        };
        let url = Url::parse(&url_text).map_err(|e| {
            AuthError::InvalidCode(format!("não foi possível ler a URL de retorno: {e}"))
        })?;
        let mut code: Option<String> = None;
        let mut state: Option<String> = None;
        for (key, value) in url.query_pairs() {
            match key.as_ref() {
                "code" => code = Some(value.into_owned()),
                "state" => state = Some(value.into_owned()),
                "error" => {
                    let description = url
                        .query_pairs()
                        .find(|(k, _)| k == "error_description")
                        .map(|(_, v)| v.into_owned())
                        .unwrap_or_default();
                    return Err(AuthError::InvalidCode(format!(
                        "a Microsoft retornou um erro: {value} {description}"
                    )));
                }
                _ => {}
            }
        }
        let code = match code {
            Some(code) if !code.trim().is_empty() => code,
            _ => {
                return Err(AuthError::InvalidCode(
                    "a URL de retorno não trouxe um código de autorização".to_string(),
                ));
            }
        };
        return match state {
            Some(state) if !state.trim().is_empty() => Ok((code, Some(state))),
            _ => Err(AuthError::InvalidCode(
                "a URL de retorno não tem o parâmetro state; é preciso a URL de retorno completa (com código e state)"
                    .to_string(),
            )),
        };
    }
    // A bare code (or anything else without `code=`/`state=`)
    // cannot prove it belongs to the login in progress.
    Err(AuthError::InvalidCode(
        "é preciso a URL de retorno completa (ela traz código e state); um código avulso não é aceito"
            .to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 7636 Appendix B test vector.
    #[test]
    fn challenge_matches_rfc_7636_vector() {
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(
            code_challenge(verifier),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn verifier_is_43_url_safe_chars() {
        let verifier = generate_verifier();
        assert_eq!(verifier.len(), 43);
        assert!(
            verifier
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
            "verifier must be URL-safe: {verifier}"
        );
    }

    #[test]
    fn authorize_url_has_pkce_and_loopback_redirect() {
        let config = AuthConfig::default();
        let redirect = crate::config::loopback_redirect_uri(54321);
        let url = build_authorize_url(&config, "verifier", "state-1", &redirect).unwrap();
        assert!(
            url.starts_with("https://login.microsoftonline.com/consumers/oauth2/v2.0/authorize?")
        );
        assert!(url.contains("client_id=3f7878b8-0689-4b1e-89b4-44e468963294"));
        assert!(url.contains("response_type=code"));
        assert!(url.contains("code_challenge_method=S256"));
        assert!(url.contains("scope=XboxLive.signin+offline_access"));
        // The redirect URI is sent URL-encoded, and must be the
        // loopback address of this login attempt, character for
        // character — the same value the code exchange will send.
        assert!(url.contains("redirect_uri=http%3A%2F%2Flocalhost%3A54321"));
        assert!(!url.contains("nativeclient"), "{url}");
    }

    #[test]
    fn authorize_url_redirect_must_match_exchange_redirect() {
        // Two logins on different ports must produce different
        // redirect URIs: the port is part of the value Microsoft
        // checks, so it can never be shared between attempts.
        let config = AuthConfig::default();
        let first = build_authorize_url(
            &config,
            "v",
            "s",
            &crate::config::loopback_redirect_uri(11111),
        )
        .unwrap();
        let second = build_authorize_url(
            &config,
            "v",
            "s",
            &crate::config::loopback_redirect_uri(22222),
        )
        .unwrap();
        assert_ne!(first, second);
        assert!(first.contains("redirect_uri=http%3A%2F%2Flocalhost%3A11111"));
        assert!(second.contains("redirect_uri=http%3A%2F%2Flocalhost%3A22222"));
    }

    #[test]
    fn extract_code_from_full_redirect_url() {
        let (code, state) =
            extract_code_and_state("http://localhost:54321?code=AUTH-CODE-123&state=STATE-9")
                .unwrap();
        assert_eq!(code, "AUTH-CODE-123");
        assert_eq!(state.as_deref(), Some("STATE-9"));
    }

    #[test]
    fn extract_code_bare_is_rejected() {
        // A bare code carries no `state`, so it cannot be tied to
        // the pending login (AU-3).
        let err = extract_code_and_state("AUTH-CODE-123").unwrap_err();
        assert!(err.to_string().contains("URL de retorno completa"));
    }

    #[test]
    fn extract_code_url_without_state_is_rejected() {
        let err = extract_code_and_state("http://localhost:54321?code=AUTH-CODE-123").unwrap_err();
        assert!(err.to_string().contains("não tem o parâmetro state"));
    }

    #[test]
    fn extract_code_query_string_with_state_is_accepted() {
        let (code, state) = extract_code_and_state("code=AUTH-CODE-123&state=STATE-9").unwrap();
        assert_eq!(code, "AUTH-CODE-123");
        assert_eq!(state.as_deref(), Some("STATE-9"));
    }

    #[test]
    fn extract_code_rejects_error_redirect() {
        let err = extract_code_and_state(
            "http://localhost:54321?error=access_denied&error_description=user+cancelled",
        )
        .unwrap_err();
        assert!(err.to_string().contains("access_denied"));
    }

    #[test]
    fn extract_code_rejects_empty() {
        assert!(extract_code_and_state("   ").is_err());
    }
}
