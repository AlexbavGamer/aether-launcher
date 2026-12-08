//! Tiny HTTP helper shared by the adapters: one reqwest client,
//! HTTPS-only URLs (or `http://` loopback in tests), and uniform
//! error mapping. No `unwrap()` on network data.

use reqwest::redirect::Policy;
use reqwest::{Response, StatusCode};

use crate::error::{LoaderError, Result};

/// Maximum body size for a metadata response (version list or
/// loader profile JSON): 8 MiB. Real responses are orders of
/// magnitude smaller; anything larger is not loader metadata.
pub const MAX_RESPONSE_BYTES: u64 = 8 << 20;

/// Redirect policy: never follow a redirect to a non-HTTPS URL
/// (the reqwest default follows https→http downgrades). With
/// `allow_insecure`, an `http://` loopback redirect is still
/// followed so local fixture servers keep working in tests.
fn redirect_policy(allow_insecure: bool) -> Policy {
    Policy::custom(move |attempt| {
        let url = attempt.url();
        if url.scheme() == "https" {
            return attempt.follow();
        }
        if allow_insecure
            && url.scheme() == "http"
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

/// A thin wrapper over a reqwest client with the URL policy of
/// this crate.
#[derive(Debug, Clone)]
pub struct Http {
    client: reqwest::Client,
    allow_insecure: bool,
}

impl Http {
    pub fn new(allow_insecure: bool) -> Self {
        let client = reqwest::Client::builder()
            .user_agent("StratusLauncher/0.1.0")
            .timeout(std::time::Duration::from_secs(30))
            .redirect(redirect_policy(allow_insecure))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            client,
            allow_insecure,
        }
    }

    pub fn allow_insecure(&self) -> bool {
        self.allow_insecure
    }

    fn check_url(&self, url: &str) -> Result<()> {
        if url.starts_with("https://") {
            return Ok(());
        }
        if self.allow_insecure
            && (url.starts_with("http://127.0.0.1")
                || url.starts_with("http://localhost")
                || url.starts_with("http://[::1]"))
        {
            return Ok(());
        }
        Err(LoaderError::Network {
            url: url.to_string(),
            message: "refusing non-HTTPS url".to_string(),
        })
    }

    /// `GET` a URL. Network failures become `LoaderError::Network`;
    /// HTTP statuses are left for the caller (`check_status`).
    pub async fn get(&self, url: &str) -> Result<Response> {
        self.check_url(url)?;
        self.client
            .get(url)
            .send()
            .await
            .map_err(|e| LoaderError::Network {
                url: url.to_string(),
                message: e.to_string(),
            })
    }

    /// Turn a non-success response into `LoaderError::Http`
    /// (404 is `NotFound` — the caller may handle it first).
    pub fn check_status(&self, response: Response, url: &str) -> Result<Response> {
        let status = response.status();
        if status == StatusCode::NOT_FOUND {
            return Err(LoaderError::NotFound(url.to_string()));
        }
        if !status.is_success() {
            return Err(LoaderError::Http {
                url: url.to_string(),
                status: status.as_u16(),
            });
        }
        Ok(response)
    }

    /// Read a response body as JSON, mapping failures to `Parse`.
    pub async fn json<T: serde::de::DeserializeOwned>(
        &self,
        response: Response,
        url: &str,
    ) -> Result<T> {
        let text = self.text(response, url).await?;
        serde_json::from_str(&text).map_err(|e| LoaderError::Parse(e.to_string()))
    }

    /// Read a response body as text, with a hard size cap: the
    /// body is read in chunks and rejected as soon as it grows
    /// past `MAX_RESPONSE_BYTES`, instead of buffering an
    /// unbounded `response.text()` first.
    pub async fn text(&self, mut response: Response, url: &str) -> Result<String> {
        if let Some(len) = response.content_length() {
            if len > MAX_RESPONSE_BYTES {
                return Err(LoaderError::Parse(format!(
                    "response from {url} is {len} bytes, more than the limit of {MAX_RESPONSE_BYTES}"
                )));
            }
        }
        let mut body: Vec<u8> = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|e| LoaderError::Network {
            url: url.to_string(),
            message: e.to_string(),
        })? {
            if body.len() as u64 + chunk.len() as u64 > MAX_RESPONSE_BYTES {
                return Err(LoaderError::Parse(format!(
                    "response from {url} exceeds the limit of {MAX_RESPONSE_BYTES} bytes"
                )));
            }
            body.extend_from_slice(&chunk);
        }
        String::from_utf8(body).map_err(|e| LoaderError::Network {
            url: url.to_string(),
            message: e.to_string(),
        })
    }
}
