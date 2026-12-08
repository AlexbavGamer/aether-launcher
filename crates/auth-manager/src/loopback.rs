//! Temporary loopback HTTP server that receives the Microsoft
//! OAuth redirect for one login attempt.
//!
//! The login flow is: [`AccountManager::begin_login`](crate::accounts::AccountManager::begin_login)
//! binds this server on `127.0.0.1` with an ephemeral port, builds
//! the Microsoft authorization URL with
//! `redirect_uri=http://localhost:<porta>` and opens it in the
//! system browser. Microsoft redirects the browser back to that
//! address with `?code=...&state=...`; the server validates the
//! callback, answers a plain HTML page (no tokens in it) and hands
//! the code to the login that is waiting for it. The server lives
//! only for that one attempt: it shuts down after the first valid
//! callback, on timeout, on cancel, or when the login is
//! superseded by a new one.
//!
//! Security properties (see the spec, §8):
//!
//! * The listener binds `127.0.0.1` only — nothing on the LAN or
//!   the internet can reach it. A connection from a non-loopback
//!   peer address is refused, and a request whose `Host` header
//!   is not `localhost`/`127.0.0.1` is refused too.
//! * The `state` of every callback is compared with the `state`
//!   of the login that started the server. A callback with a
//!   wrong or missing `state` is answered with an error page and
//!   ignored — the server keeps waiting for the real one.
//! * Only the first valid callback is accepted. After it, the
//!   listener is closed, so a duplicate (or replayed) callback
//!   cannot be delivered — and the one-shot channel can only
//!   carry one outcome anyway.
//! * The server runs in a `spawn_blocking` thread with a
//!   non-blocking listener, so it never blocks the async runtime
//!   and it exits promptly on timeout or cancel (bounded by the
//!   login TTL).
//! * Authorization codes and tokens are never logged and never
//!   appear in the HTML pages (the pages only say the login
//!   finished, or which OAuth error code Microsoft returned).

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tokio::sync::oneshot;
use tracing::warn;

use crate::error::{AuthError, Result};
use crate::pkce::extract_code_and_state;

/// How long the server waits for one request body (headers only
/// are read; the callback is a GET with no body).
const REQUEST_READ_TIMEOUT: Duration = Duration::from_secs(5);

/// Largest request (headers) the server reads. The callback URL
/// is short; anything larger is not a callback.
const MAX_REQUEST_BYTES: usize = 8 * 1024;

/// How often the accept loop wakes up to notice a timeout or a
/// cancel while no connection is arriving.
const ACCEPT_POLL_INTERVAL: Duration = Duration::from_millis(25);

/// What the loopback server received for the login attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallbackOutcome {
    /// A valid authorization code, bound to this login by `state`.
    Code(String),
    /// Microsoft refused the authorization (e.g. the user denied
    /// access), with the `state` of this login attempt.
    OAuthError { error: String, description: String },
}

/// The temporary loopback server of one login attempt.
///
/// Dropping the handle cancels the server: the accept loop exits
/// on its next poll (≤ [`ACCEPT_POLL_INTERVAL`]) and the listener
/// is closed. Starting a new login therefore shuts the previous
/// attempt's server down — a second login can never reuse the
/// first login's port or `state`.
#[derive(Debug)]
pub struct LoopbackLogin {
    redirect_uri: String,
    port: u16,
    receiver: Option<oneshot::Receiver<CallbackOutcome>>,
    cancel_flag: Arc<AtomicBool>,
    deadline: Instant,
}

impl Drop for LoopbackLogin {
    fn drop(&mut self) {
        self.cancel_flag.store(true, Ordering::SeqCst);
    }
}

impl LoopbackLogin {
    /// Bind a loopback server for one login attempt and start
    /// waiting for its callback in the background. `expected_state`
    /// is the `state` the authorization URL carries; only a
    /// callback with that `state` is accepted. `timeout` bounds
    /// how long the server lives (the login TTL).
    pub fn start(expected_state: &str, timeout: Duration) -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| {
            AuthError::Http(format!(
                "não foi possível iniciar o servidor local de login: {e}"
            ))
        })?;
        let port = listener
            .local_addr()
            .map_err(|e| {
                AuthError::Http(format!(
                    "não foi possível ler o endereço do servidor local de login: {e}"
                ))
            })?
            .port();
        let redirect_uri = crate::config::loopback_redirect_uri(port);
        let (sender, receiver) = oneshot::channel();
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let deadline = Instant::now() + timeout;
        let expected_state = expected_state.to_string();
        let cancel = Arc::clone(&cancel_flag);
        tokio::task::spawn_blocking(move || {
            serve(listener, expected_state, cancel, deadline, sender);
        });
        Ok(Self {
            redirect_uri,
            port,
            receiver: Some(receiver),
            cancel_flag,
            deadline,
        })
    }

    /// The redirect URI of this login attempt
    /// (`http://localhost:<porta>`): the exact value the
    /// authorization URL and the code exchange must both send.
    pub fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }

    /// The ephemeral port the server is listening on.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Ask the server to stop waiting. [`wait`](Self::wait)
    /// then fails with [`AuthError::LoginCancelled`].
    pub fn cancel(&self) {
        self.cancel_flag.store(true, Ordering::SeqCst);
    }

    /// The shared cancel flag of this server, so the owner can
    /// cancel the wait even after the handle moved into the login
    /// that is waiting for the callback.
    pub fn cancel_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancel_flag)
    }

    /// Wait for the callback of this login attempt: the
    /// authorization code (or the OAuth error Microsoft
    /// returned), a timeout, or a cancel. Consumes the handle —
    /// one handle waits for one callback.
    pub async fn wait(mut self) -> Result<CallbackOutcome> {
        let receiver = self.receiver.take().ok_or_else(|| {
            AuthError::Http("o servidor local de login já foi aguardado".to_string())
        })?;
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        match tokio::time::timeout(remaining, receiver).await {
            Ok(Ok(outcome)) => Ok(outcome),
            Ok(Err(_)) => {
                // The server task ended without sending a
                // callback. It may have hit the same deadline the
                // wait was bounded by (the channel closes a hair
                // before the timeout fires), or it was cancelled,
                // or it failed.
                if Instant::now() >= self.deadline {
                    Err(AuthError::LoginTimedOut)
                } else if self.cancel_flag.load(Ordering::SeqCst) {
                    Err(AuthError::LoginCancelled)
                } else {
                    Err(AuthError::Http(
                        "o servidor local de login parou antes de o navegador responder"
                            .to_string(),
                    ))
                }
            }
            Err(_) => {
                // The wait timed out first: stop the server
                // promptly instead of leaving it until its own
                // deadline check.
                self.cancel_flag.store(true, Ordering::SeqCst);
                Err(AuthError::LoginTimedOut)
            }
        }
    }
}

/// The blocking accept loop. Runs on a `spawn_blocking` thread
/// until the first valid callback, the deadline, a cancel, or a
/// listener error. The outcome is sent through `sender` (once);
/// dropping the sender without sending means "no callback".
fn serve(
    listener: TcpListener,
    expected_state: String,
    cancel_flag: Arc<AtomicBool>,
    deadline: Instant,
    sender: oneshot::Sender<CallbackOutcome>,
) {
    if let Err(err) = listener.set_nonblocking(true) {
        warn!("local login server could not go non-blocking ({err}); stopping it");
        return;
    }
    loop {
        if cancel_flag.load(Ordering::SeqCst) || Instant::now() >= deadline {
            return;
        }
        match listener.accept() {
            Ok((stream, peer)) => {
                if let Some(outcome) = handle_connection(stream, peer.ip(), &expected_state) {
                    // The response page was already written;
                    // hand the outcome over and shut down. A
                    // failed send just means the login was
                    // cancelled or superseded meanwhile.
                    let _ = sender.send(outcome);
                    return;
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(ACCEPT_POLL_INTERVAL);
            }
            Err(err) => {
                warn!("local login server accept failed ({err}); stopping it");
                return;
            }
        }
    }
}

/// Handle one connection. Returns `Some(outcome)` only for the
/// first valid callback (the caller then shuts the server down);
/// anything else is answered with an error page and ignored.
fn handle_connection(
    mut stream: TcpStream,
    peer_ip: std::net::IpAddr,
    expected_state: &str,
) -> Option<CallbackOutcome> {
    // Only the local machine may talk to the loopback server.
    if !peer_ip.is_loopback() {
        respond(&mut stream, 403, "Forbidden", ERROR_PAGE_NOT_LOCAL);
        return None;
    }
    let request = read_request(&mut stream)?;
    let mut lines = request.lines();
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    if method != "GET" {
        respond(&mut stream, 405, "Method Not Allowed", ERROR_PAGE_GENERIC);
        return None;
    }
    // The browser must be asking for this machine's loopback
    // address: refuse a request aimed at any other host.
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((key, value)) = line.split_once(':') {
            if key.trim().eq_ignore_ascii_case("host") {
                // The host part is before the first ':' (the
                // port follows it): `localhost:54321`.
                let host = value
                    .trim()
                    .split(':')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .trim_matches(|c| c == '[' || c == ']');
                if !host.eq_ignore_ascii_case("localhost")
                    && !host.eq_ignore_ascii_case("127.0.0.1")
                {
                    respond(&mut stream, 403, "Forbidden", ERROR_PAGE_NOT_LOCAL);
                    return None;
                }
            }
        }
    }
    let query = target.split_once('?').map(|(_, q)| q).unwrap_or("");
    if query.is_empty() {
        // Not a callback (a stray probe, a favicon request, …):
        // ignore it and keep waiting.
        respond(&mut stream, 404, "Not Found", ERROR_PAGE_NOT_CALLBACK);
        return None;
    }
    match extract_code_and_state(query) {
        Ok((code, Some(state))) => {
            if state != expected_state {
                // A code for a different login attempt (stale or
                // forged): ignore it and keep waiting for ours.
                respond(&mut stream, 400, "Bad Request", ERROR_PAGE_WRONG_STATE);
                return None;
            }
            respond(&mut stream, 200, "OK", SUCCESS_PAGE);
            Some(CallbackOutcome::Code(code))
        }
        Ok((_, None)) => {
            // `extract_code_and_state` never returns `None`
            // state on success; unreachable in practice.
            respond(&mut stream, 400, "Bad Request", ERROR_PAGE_WRONG_STATE);
            None
        }
        // An OAuth error redirect (`?error=...`): only accept
        // it when it carries this login's `state`. Matched on
        // the query itself (not on the error text), so the
        // wording of the message can change without breaking
        // this branch.
        Err(AuthError::InvalidCode(_))
            if url::form_urlencoded::parse(query.as_bytes()).any(|(k, _)| k == "error") =>
        {
            let error_state = url::form_urlencoded::parse(query.as_bytes())
                .find(|(k, _)| k == "state")
                .map(|(_, v)| v.into_owned());
            if error_state.as_deref() != Some(expected_state) {
                respond(&mut stream, 400, "Bad Request", ERROR_PAGE_WRONG_STATE);
                return None;
            }
            let (error, description) = parse_oauth_error(query);
            respond(&mut stream, 200, "OK", &error_page(&error));
            Some(CallbackOutcome::OAuthError { error, description })
        }
        Err(_) => {
            // No code and no OAuth error (or a malformed
            // query): ignore it and keep waiting.
            respond(&mut stream, 400, "Bad Request", ERROR_PAGE_NOT_CALLBACK);
            None
        }
    }
}

/// Read one request (headers only) from the stream, up to
/// [`MAX_REQUEST_BYTES`]. `None` when nothing readable arrives.
fn read_request(stream: &mut TcpStream) -> Option<String> {
    let _ = stream.set_read_timeout(Some(REQUEST_READ_TIMEOUT));
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => return None,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() >= MAX_REQUEST_BYTES {
                    break;
                }
            }
            Err(_) => return None,
        }
    }
    String::from_utf8(buf).ok()
}

/// The `error` / `error_description` of an OAuth error redirect.
fn parse_oauth_error(query: &str) -> (String, String) {
    let mut error = String::new();
    let mut description = String::new();
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        match key.as_ref() {
            "error" => error = value.into_owned(),
            "error_description" => description = value.into_owned(),
            _ => {}
        }
    }
    (error, description)
}

fn respond(stream: &mut TcpStream, status: u16, reason: &str, body: &str) {
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

fn html_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

const SUCCESS_PAGE: &str = "<!DOCTYPE html><html lang=\"pt-BR\"><head><meta charset=\"utf-8\"><title>Login concluído — Stratus Launcher</title></head><body style=\"font-family: sans-serif; max-width: 560px; margin: 4em auto; padding: 0 1em; color: #222;\"><h1>Login concluído</h1><p>A sua conta Microsoft foi autorizada. Você já pode voltar ao Stratus Launcher — a conta aparece na tela de Contas.</p><p>Pode fechar esta aba.</p></body></html>";

const ERROR_PAGE_GENERIC: &str = "<!DOCTYPE html><html lang=\"pt-BR\"><head><meta charset=\"utf-8\"><title>Login não concluído — Stratus Launcher</title></head><body style=\"font-family: sans-serif; max-width: 560px; margin: 4em auto; padding: 0 1em; color: #222;\"><h1>Não foi possível concluir o login</h1><p>Volte ao Stratus Launcher e tente de novo.</p></body></html>";

const ERROR_PAGE_NOT_CALLBACK: &str = "<!DOCTYPE html><html lang=\"pt-BR\"><head><meta charset=\"utf-8\"><title>Login não concluído — Stratus Launcher</title></head><body style=\"font-family: sans-serif; max-width: 560px; margin: 4em auto; padding: 0 1em; color: #222;\"><h1>Não foi possível concluir o login</h1><p>Este endereço não trouxe o retorno esperado do login. Volte ao Stratus Launcher e tente de novo.</p></body></html>";

const ERROR_PAGE_WRONG_STATE: &str = "<!DOCTYPE html><html lang=\"pt-BR\"><head><meta charset=\"utf-8\"><title>Login não concluído — Stratus Launcher</title></head><body style=\"font-family: sans-serif; max-width: 560px; margin: 4em auto; padding: 0 1em; color: #222;\"><h1>Não foi possível concluir o login</h1><p>Este retorno não pertence ao login em andamento. Volte ao Stratus Launcher e tente de novo.</p></body></html>";

const ERROR_PAGE_NOT_LOCAL: &str = "<!DOCTYPE html><html lang=\"pt-BR\"><head><meta charset=\"utf-8\"><title>Login não concluído — Stratus Launcher</title></head><body style=\"font-family: sans-serif; max-width: 560px; margin: 4em auto; padding: 0 1em; color: #222;\"><h1>Não foi possível concluir o login</h1><p>Este login só aceita retornos do próprio computador.</p></body></html>";

/// Error page for an OAuth error redirect. Shows only the error
/// code Microsoft returned — never a token or a code.
fn error_page(error: &str) -> String {
    format!(
        "<!DOCTYPE html><html lang=\"pt-BR\"><head><meta charset=\"utf-8\"><title>Login não concluído — Stratus Launcher</title></head><body style=\"font-family: sans-serif; max-width: 560px; margin: 4em auto; padding: 0 1em; color: #222;\"><h1>Não foi possível concluir o login</h1><p>A Microsoft recusou a autorização ({}). Volte ao Stratus Launcher e tente de novo.</p></body></html>",
        html_escape(error)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn get(url: &str) -> (u16, String) {
        let client = reqwest::Client::new();
        let response = client.get(url).send().await.unwrap();
        let status = response.status().as_u16();
        let body = response.text().await.unwrap();
        (status, body)
    }

    fn callback_url(login: &LoopbackLogin, state: &str) -> String {
        format!(
            "http://127.0.0.1:{}/?code=CODE-123&state={}",
            login.port(),
            state
        )
    }

    #[test]
    fn loopback_redirect_uri_is_localhost_with_port() {
        assert_eq!(
            crate::config::loopback_redirect_uri(54321),
            "http://localhost:54321"
        );
        assert_eq!(
            crate::config::loopback_redirect_uri(1),
            "http://localhost:1"
        );
    }

    #[tokio::test]
    async fn valid_callback_is_accepted_and_server_closes() {
        let login = LoopbackLogin::start("STATE-1", Duration::from_secs(30)).unwrap();
        let port = login.port();
        assert!(login.redirect_uri().ends_with(&format!(":{port}")));
        assert!(login.redirect_uri().starts_with("http://localhost:"));
        let (status, body) = get(&callback_url(&login, "STATE-1")).await;
        assert_eq!(status, 200, "{body}");
        assert!(body.contains("Login concluído"), "{body}");
        assert!(
            !body.contains("CODE-123"),
            "the page must not echo the code: {body}"
        );
        let outcome = login.wait().await.unwrap();
        assert_eq!(outcome, CallbackOutcome::Code("CODE-123".to_string()));
        // The listener is closed after the first valid callback:
        // a duplicate cannot even connect, let alone be delivered.
        assert!(
            TcpStream::connect(format!("127.0.0.1:{port}")).is_err(),
            "duplicate callback must not be accepted"
        );
    }

    #[tokio::test]
    async fn wrong_state_callback_is_ignored_then_valid_succeeds() {
        let login = LoopbackLogin::start("STATE-1", Duration::from_secs(30)).unwrap();
        let (status, body) = get(&callback_url(&login, "someone-elses-state")).await;
        assert_eq!(status, 400, "{body}");
        assert!(body.contains("não pertence ao login"), "{body}");
        // The server is still waiting: the real callback works.
        let (status, _) = get(&callback_url(&login, "STATE-1")).await;
        assert_eq!(status, 200);
        assert_eq!(
            login.wait().await.unwrap(),
            CallbackOutcome::Code("CODE-123".to_string())
        );
    }

    #[tokio::test]
    async fn callback_without_code_is_ignored_then_valid_succeeds() {
        let login = LoopbackLogin::start("STATE-1", Duration::from_secs(30)).unwrap();
        let (status, _) = get(&format!("http://127.0.0.1:{}/?state=STATE-1", login.port())).await;
        assert_eq!(status, 400);
        let (status, _) = get(&callback_url(&login, "STATE-1")).await;
        assert_eq!(status, 200);
        assert_eq!(
            login.wait().await.unwrap(),
            CallbackOutcome::Code("CODE-123".to_string())
        );
    }

    #[tokio::test]
    async fn oauth_error_callback_is_reported() {
        let login = LoopbackLogin::start("STATE-1", Duration::from_secs(30)).unwrap();
        let (status, body) = get(&format!(
            "http://127.0.0.1:{}/?error=access_denied&error_description=user+cancelled&state=STATE-1",
            login.port()
        ))
        .await;
        assert_eq!(status, 200, "{body}");
        assert!(body.contains("access_denied"), "{body}");
        assert!(!body.contains("CODE"), "{body}");
        assert_eq!(
            login.wait().await.unwrap(),
            CallbackOutcome::OAuthError {
                error: "access_denied".to_string(),
                description: "user cancelled".to_string(),
            }
        );
    }

    #[tokio::test]
    async fn oauth_error_with_wrong_state_is_ignored() {
        let login = LoopbackLogin::start("STATE-1", Duration::from_secs(30)).unwrap();
        let (status, _) = get(&format!(
            "http://127.0.0.1:{}/?error=access_denied&state=someone-elses-state",
            login.port()
        ))
        .await;
        assert_eq!(status, 400);
        let (status, _) = get(&callback_url(&login, "STATE-1")).await;
        assert_eq!(status, 200);
        assert_eq!(
            login.wait().await.unwrap(),
            CallbackOutcome::Code("CODE-123".to_string())
        );
    }

    #[tokio::test]
    async fn foreign_host_header_is_rejected() {
        let login = LoopbackLogin::start("STATE-1", Duration::from_secs(30)).unwrap();
        let port = login.port();
        let mut stream = TcpStream::connect(format!("127.0.0.1:{port}")).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        stream
            .write_all(
                b"GET /?code=CODE-123&state=STATE-1 HTTP/1.1\r\nHost: evil.example\r\nConnection: close\r\n\r\n",
            )
            .unwrap();
        let mut buf = Vec::new();
        let _ = stream.read_to_end(&mut buf);
        let text = String::from_utf8_lossy(&buf);
        assert!(text.starts_with("HTTP/1.1 403"), "{text}");
        // The server is still waiting: the real callback works.
        let (status, _) = get(&callback_url(&login, "STATE-1")).await;
        assert_eq!(status, 200);
        assert_eq!(
            login.wait().await.unwrap(),
            CallbackOutcome::Code("CODE-123".to_string())
        );
    }

    #[tokio::test]
    async fn wait_times_out() {
        let login = LoopbackLogin::start("STATE-1", Duration::from_millis(150)).unwrap();
        let err = login.wait().await.unwrap_err();
        assert!(matches!(err, AuthError::LoginTimedOut), "{err}");
    }

    #[tokio::test]
    async fn wait_is_cancelled() {
        let login = LoopbackLogin::start("STATE-1", Duration::from_secs(30)).unwrap();
        login.cancel();
        let err = login.wait().await.unwrap_err();
        assert!(matches!(err, AuthError::LoginCancelled), "{err}");
    }

    #[tokio::test]
    async fn dropping_the_handle_stops_the_server() {
        let login = LoopbackLogin::start("STATE-1", Duration::from_secs(30)).unwrap();
        let port = login.port();
        drop(login);
        // Give the accept loop one poll interval to notice.
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(
            TcpStream::connect(format!("127.0.0.1:{port}")).is_err(),
            "the listener must be closed after the handle is dropped"
        );
    }
}
