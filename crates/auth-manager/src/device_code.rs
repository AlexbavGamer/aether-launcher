//! Microsoft device-code login — the alternative to the
//! loopback flow (`loopback.rs`).
//!
//! The user clicks "Entrar com código", the launcher asks
//! Microsoft for a device code and shows the short `user_code`
//! (with a link to `microsoft.com/link`), and the launcher polls
//! the token endpoint until the user types the code in another
//! device — or the code expires, is denied, or the login is
//! cancelled. No redirect URI and no PKCE: that is the point of
//! this flow (it works where a local HTTP server cannot listen,
//! e.g. a locked-down machine or a browser that blocks
//! `http://localhost`).
//!
//! After Microsoft returns tokens, the SAME chain as the
//! loopback flow runs (`AuthFlow::full_login_from_ms_token`:
//! Xbox Live -> XSTS -> Minecraft Services -> profile ->
//! persist). Nothing here duplicates that chain.
//!
//! The `device_code` itself is a credential for the token
//! endpoint: it lives only in `DeviceCodeLogin` (never in a
//! DTO, never in a log — `DeviceCodeStart` carries only the
//! public part of the answer).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::error::{AuthError, Result};
use crate::flow::{AuthFlow, DeviceCodePoll, FullLogin};

/// The public part of a device-code answer: what the UI shows
/// the user. The private `device_code` is kept out of this
/// struct on purpose (see the module docs).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceCodeStart {
    /// Short code the user types at microsoft.com/link
    /// (e.g. `ABCD-EFGH`).
    pub user_code: String,
    /// Base verification URL (`https://www.microsoft.com/link`).
    pub verification_uri: String,
    /// Verification URL with the code pre-filled
    /// (`https://www.microsoft.com/link?otc=<user_code>`).
    pub verification_uri_complete: String,
    /// Lifetime of the code, in seconds (usually 900).
    pub expires_in: u64,
    /// How often the launcher polls the token endpoint, in
    /// seconds (usually 5).
    pub interval: u64,
}

/// The full answer of the device-code endpoint: the public part
/// shown to the user plus the private `device_code` the launcher
/// polls with. `pub(crate)` — the `device_code` never leaves
/// this crate.
pub(crate) struct DeviceCodeIssued {
    pub start: DeviceCodeStart,
    pub device_code: String,
}

/// Wire shape of the device-code endpoint answer. All fields
/// are optional; `DeviceCodeStart::from_wire` validates them.
/// The error fields are present on failure bodies.
#[derive(Debug, Deserialize)]
pub(crate) struct DeviceCodeWireResponse {
    #[serde(default)]
    device_code: Option<String>,
    #[serde(default)]
    user_code: Option<String>,
    #[serde(default)]
    verification_uri: Option<String>,
    #[serde(default)]
    verification_uri_complete: Option<String>,
    #[serde(default)]
    expires_in: Option<u64>,
    #[serde(default)]
    interval: Option<u64>,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    error_description: Option<String>,
}

impl DeviceCodeStart {
    /// Build the public answer from the endpoint response, and
    /// return the private `device_code` alongside it (the caller
    /// keeps it in `DeviceCodeLogin`; it never reaches the UI).
    /// Missing `device_code`, `user_code` or `verification_uri`
    /// is an error (the code cannot be shown or polled without
    /// them); `verification_uri_complete` falls back to
    /// `verification_uri`, and `expires_in`/`interval` fall back
    /// to the Microsoft defaults (900 s / 5 s). A polling
    /// interval of 0 would spin the token endpoint, so it is
    /// clamped to at least 1 s.
    pub(crate) fn from_wire(response: DeviceCodeWireResponse) -> Result<(Self, String)> {
        if let Some(error) = response.error {
            let detail = response.error_description.unwrap_or_else(|| error.clone());
            return Err(AuthError::TokenExchange(format!(
                "o endpoint de device code da Microsoft recusou a solicitação ({error}): {detail}"
            )));
        }
        let device_code = response
            .device_code
            .filter(|c| !c.trim().is_empty())
            .ok_or_else(|| {
                AuthError::InvalidResponse(
                    "o endpoint de device code da Microsoft não devolveu um device code"
                        .to_string(),
                )
            })?;
        let user_code = response
            .user_code
            .filter(|c| !c.trim().is_empty())
            .ok_or_else(|| {
                AuthError::InvalidResponse(
                    "o endpoint de device code da Microsoft não devolveu um código de usuário"
                        .to_string(),
                )
            })?;
        let verification_uri = response
            .verification_uri
            .filter(|u| !u.trim().is_empty())
            .ok_or_else(|| {
                AuthError::InvalidResponse(
                    "o endpoint de device code da Microsoft não devolveu uma URL de verificação"
                        .to_string(),
                )
            })?;
        let _ = response.message;
        Ok((
            Self {
                user_code,
                verification_uri_complete: response
                    .verification_uri_complete
                    .filter(|u| !u.trim().is_empty())
                    .unwrap_or_else(|| verification_uri.clone()),
                verification_uri,
                expires_in: response.expires_in.unwrap_or(900),
                interval: response.interval.unwrap_or(5).max(1),
            },
            device_code,
        ))
    }
}

/// One device-code login in progress: polls the token endpoint
/// until the user authorizes the code, then runs the shared
/// login chain. Dropping it cancels the poll (the manager drops
/// the pending login when a new login starts — so a new login
/// cancels the previous one, exactly like the loopback flow).
#[derive(Debug)]
pub struct DeviceCodeLogin {
    flow: AuthFlow,
    device_code: String,
    interval: Duration,
    deadline: Instant,
    cancel_flag: Arc<AtomicBool>,
}

impl Drop for DeviceCodeLogin {
    fn drop(&mut self) {
        self.cancel_flag.store(true, Ordering::SeqCst);
    }
}

impl DeviceCodeLogin {
    /// Ask Microsoft for a device code and return the login
    /// handle plus the public answer the UI shows.
    pub async fn start(flow: &AuthFlow) -> Result<(Self, DeviceCodeStart)> {
        let issued = flow.request_device_code().await?;
        let start = issued.start;
        let login = Self {
            flow: flow.clone(),
            device_code: issued.device_code,
            interval: Duration::from_secs(start.interval),
            deadline: Instant::now() + Duration::from_secs(start.expires_in),
            cancel_flag: Arc::new(AtomicBool::new(false)),
        };
        Ok((login, start))
    }

    /// The shared cancellation flag: the manager keeps a clone
    /// so `cancel_login` can stop this poll from outside.
    pub fn cancel_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancel_flag)
    }

    /// Stop the poll. The in-flight `wait` returns
    /// [`AuthError::LoginCancelled`] promptly (within ~250 ms).
    pub fn cancel(&self) {
        self.cancel_flag.store(true, Ordering::SeqCst);
    }

    /// Whether the code's lifetime is already over (checked by
    /// the manager before waiting, and by the poll loop itself).
    pub fn is_expired(&self) -> bool {
        Instant::now() >= self.deadline
    }

    /// Poll until the user authorizes the code, then run the
    /// shared login chain and return the completed sign-in.
    /// `authorization_pending` keeps polling; `slow_down`
    /// stretches the interval by 5 s (per the Microsoft spec);
    /// `expired_token` / `access_denied` become
    /// [`AuthError::DeviceCodeExpired`] /
    /// [`AuthError::DeviceCodeDenied`] (mapped in
    /// `AuthFlow::poll_device_code`).
    pub async fn wait(self) -> Result<FullLogin> {
        let mut interval = self.interval;
        loop {
            if self.cancel_flag.load(Ordering::SeqCst) {
                return Err(AuthError::LoginCancelled);
            }
            if self.is_expired() {
                return Err(AuthError::DeviceCodeExpired);
            }
            match self.flow.poll_device_code(&self.device_code).await? {
                DeviceCodePoll::Authorized(ms_token) => {
                    return self.flow.full_login_from_ms_token(ms_token).await;
                }
                DeviceCodePoll::Pending => {}
                DeviceCodePoll::SlowDown => {
                    interval += Duration::from_secs(5);
                }
            }
            // Sleep `interval`, waking promptly on cancel: the
            // poll endpoint would otherwise keep the user waiting
            // up to a full interval after they hit Cancel.
            let until = Instant::now() + interval;
            while Instant::now() < until {
                if self.cancel_flag.load(Ordering::SeqCst) {
                    return Err(AuthError::LoginCancelled);
                }
                let remaining = until.saturating_duration_since(Instant::now());
                tokio::time::sleep(remaining.min(Duration::from_millis(250))).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wire() -> DeviceCodeWireResponse {
        DeviceCodeWireResponse {
            device_code: Some("DC-SECRET".to_string()),
            user_code: Some("ABCD-EFGH".to_string()),
            verification_uri: Some("https://www.microsoft.com/link".to_string()),
            verification_uri_complete: Some(
                "https://www.microsoft.com/link?otc=ABCD-EFGH".to_string(),
            ),
            expires_in: Some(900),
            interval: Some(5),
            message: Some("To sign in, use a web browser to open ...".to_string()),
            error: None,
            error_description: None,
        }
    }

    #[test]
    fn from_wire_parses_full_answer() {
        let (start, device_code) = DeviceCodeStart::from_wire(wire()).unwrap();
        assert_eq!(device_code, "DC-SECRET");
        assert_eq!(start.user_code, "ABCD-EFGH");
        assert_eq!(start.verification_uri, "https://www.microsoft.com/link");
        assert_eq!(
            start.verification_uri_complete,
            "https://www.microsoft.com/link?otc=ABCD-EFGH"
        );
        assert_eq!(start.expires_in, 900);
        assert_eq!(start.interval, 5);
    }

    #[test]
    fn from_wire_falls_back_to_defaults() {
        let mut response = wire();
        response.verification_uri_complete = None;
        response.expires_in = None;
        response.interval = None;
        let (start, _) = DeviceCodeStart::from_wire(response).unwrap();
        assert_eq!(
            start.verification_uri_complete,
            "https://www.microsoft.com/link"
        );
        assert_eq!(start.expires_in, 900);
        assert_eq!(start.interval, 5);
    }

    #[test]
    fn from_wire_clamps_zero_interval() {
        let mut response = wire();
        response.interval = Some(0);
        let (start, _) = DeviceCodeStart::from_wire(response).unwrap();
        assert_eq!(start.interval, 1);
    }

    #[test]
    fn from_wire_rejects_missing_fields() {
        let mut response = wire();
        response.device_code = None;
        assert!(DeviceCodeStart::from_wire(response).is_err());

        let mut response = wire();
        response.user_code = None;
        assert!(DeviceCodeStart::from_wire(response).is_err());

        let mut response = wire();
        response.verification_uri = None;
        assert!(DeviceCodeStart::from_wire(response).is_err());

        let mut response = wire();
        response.device_code = Some("   ".to_string());
        assert!(DeviceCodeStart::from_wire(response).is_err());
    }

    #[test]
    fn from_wire_maps_endpoint_error() {
        let mut response = wire();
        response.error = Some("invalid_client".to_string());
        response.error_description = Some("the client is unknown".to_string());
        let err = DeviceCodeStart::from_wire(response).unwrap_err();
        assert!(matches!(err, AuthError::TokenExchange(_)));
        assert!(err.to_string().contains("invalid_client"));
    }

    #[test]
    fn start_serializes_without_device_code() {
        // The DTO sent to the frontend must never carry the
        // private `device_code`.
        let (start, _) = DeviceCodeStart::from_wire(wire()).unwrap();
        let json = serde_json::to_string(&start).unwrap();
        assert!(!json.contains("DC-SECRET"), "{json}");
        assert!(json.contains("ABCD-EFGH"), "{json}");
    }
}
