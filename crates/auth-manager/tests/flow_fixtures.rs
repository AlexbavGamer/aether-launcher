//! Integration tests for the full auth chain against a local
//! fixture server — no real Microsoft / Xbox / Minecraft service
//! is ever contacted. The fixtures mimic the shape of the real
//! responses (including the XErr error body, the 403
//! "not approved" answer and the 404 "no game" answer).

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use auth_manager::{
    AccountManager, AuthConfig, AuthError, LoginStart, MemoryTokenStore, TokenStore,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scenario {
    Success,
    XErr,
    NotApproved,
    NoGame,
    Refresh,
    RefreshNoRotation,
    UhsMismatch,
    RefreshDifferentAccount,
}

const TOKEN_CODE: &str = r#"{"token_type":"Bearer","expires_in":3600,"scope":"XboxLive.signin offline_access","access_token":"MS-ACCESS-1","refresh_token":"MS-REFRESH-1","user_id":"user-1"}"#;
const TOKEN_REFRESH: &str = r#"{"token_type":"Bearer","expires_in":3600,"scope":"XboxLive.signin offline_access","access_token":"MS-ACCESS-2","refresh_token":"MS-REFRESH-2","user_id":"user-1"}"#;
/// Refresh answer without a rotated `refresh_token` (AU-2): the
/// old token must stay in use.
const TOKEN_REFRESH_NO_ROTATION: &str = r#"{"token_type":"Bearer","expires_in":3600,"scope":"XboxLive.signin offline_access","access_token":"MS-ACCESS-2","user_id":"user-1"}"#;
const XBOX_OK: &str = r#"{"Token":"XBL-TOKEN-1","DisplayClaims":{"xui":[{"uhs":"123456789"}]},"IssueInstant":"2026-12-05T00:00:00Z","NotAfter":"2026-12-05T01:00:00Z"}"#;
/// Xbox user token for a *different* user hash than XSTS returns
/// (AU-5b).
const XBOX_UHS_OTHER: &str = r#"{"Token":"XBL-TOKEN-1","DisplayClaims":{"xui":[{"uhs":"987654321"}]},"IssueInstant":"2026-12-05T00:00:00Z","NotAfter":"2026-12-05T01:00:00Z"}"#;
const XSTS_OK: &str = r#"{"Token":"XSTS-TOKEN-1","DisplayClaims":{"xui":[{"uhs":"123456789"}]},"IssueInstant":"2026-12-05T00:00:00Z","NotAfter":"2026-12-05T01:00:00Z"}"#;
const XSTS_XERR: &str = r#"{"XErr":"2148916233","Message":"The account does not have an Xbox account. Please sign up for Xbox Live.","Redirect":"https://signup.live.com/signup"}"#;
const MC_LOGIN_OK: &str = r#"{"username":"069a79f444e94726a5befca90e38aaf5","access_token":"MC-ACCESS-1","expires_in":86400,"token_type":"Bearer"}"#;
const MC_LOGIN_OK_2: &str = r#"{"username":"069a79f444e94726a5befca90e38aaf5","access_token":"MC-ACCESS-2","expires_in":86400,"token_type":"Bearer"}"#;
const PROFILE_OK: &str = r#"{"id":"069a79f444e94726a5befca90e38aaf5","name":"TestPlayer","skins":[{"id":"skin-1","state":"ACTIVE","url":"https://example.invalid/skin.png","variant":"CLASSIC"}],"capes":[]}"#;
/// A different Minecraft account, returned by the profile
/// endpoint only on the refresh chain (AU-6a).
const PROFILE_OTHER: &str =
    r#"{"id":"12345678123456781234567812345678","name":"OtherPlayer","skins":[],"capes":[]}"#;

fn respond_for(
    scenario: Scenario,
    path: &str,
    body: &str,
    profile_hits: &AtomicUsize,
) -> (u16, &'static str) {
    match path {
        "/token" => {
            if body.contains("grant_type=refresh_token") {
                match scenario {
                    Scenario::RefreshNoRotation => (200, TOKEN_REFRESH_NO_ROTATION),
                    _ => (200, TOKEN_REFRESH),
                }
            } else {
                (200, TOKEN_CODE)
            }
        }
        "/xbox" => {
            if scenario == Scenario::UhsMismatch {
                (200, XBOX_UHS_OTHER)
            } else {
                (200, XBOX_OK)
            }
        }
        "/xsts" => {
            if scenario == Scenario::XErr {
                (401, XSTS_XERR)
            } else {
                (200, XSTS_OK)
            }
        }
        "/mc-login" => match scenario {
            Scenario::NotApproved => (403, r#"{"error":"Forbidden"}"#),
            Scenario::Refresh | Scenario::RefreshNoRotation | Scenario::RefreshDifferentAccount => {
                (200, MC_LOGIN_OK_2)
            }
            _ => (200, MC_LOGIN_OK),
        },
        "/mc-profile" => {
            if scenario == Scenario::NoGame {
                (
                    404,
                    r#"{"error":"NOT_FOUND","errorMessage":"The server has not found anything matching the request URI"}"#,
                )
            } else if scenario == Scenario::RefreshDifferentAccount
                && profile_hits.fetch_add(1, Ordering::SeqCst) > 0
            {
                // The refresh chain (second profile call) comes
                // back as a different Minecraft account.
                (200, PROFILE_OTHER)
            } else {
                (200, PROFILE_OK)
            }
        }
        _ => (404, r#"{"error":"not found"}"#),
    }
}

/// A minimal HTTP/1.1 fixture server on a loopback port.
/// Returns the base URL, the bodies of every request the
/// fixture token endpoint received (so tests can assert the code
/// exchange sent the loopback redirect URI) and the headers of
/// every request, as `(path, headers)` pairs (so tests can
/// assert the Xbox calls sent `x-xbl-contract-version: 1`).
async fn spawn_server(
    scenario: Scenario,
) -> (
    String,
    Arc<Mutex<Vec<String>>>,
    Arc<Mutex<Vec<(String, String)>>>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    // Counts profile calls so a scenario can answer differently
    // on the refresh chain (second call) than on the login chain.
    let profile_hits = Arc::new(AtomicUsize::new(0));
    let token_bodies = Arc::new(Mutex::new(Vec::new()));
    let token_bodies_out = Arc::clone(&token_bodies);
    let request_headers = Arc::new(Mutex::new(Vec::new()));
    let request_headers_out = Arc::clone(&request_headers);
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let profile_hits = Arc::clone(&profile_hits);
            let token_bodies = Arc::clone(&token_bodies);
            let request_headers = Arc::clone(&request_headers);
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                // Read headers, then the body per Content-Length.
                loop {
                    let Ok(n) = socket.read(&mut chunk).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let text = String::from_utf8_lossy(&buf).to_string();
                let mut lines = text.lines();
                let request_line = lines.next().unwrap_or("");
                let path = request_line
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/")
                    .to_string();
                let content_length = text
                    .lines()
                    .find_map(|line| {
                        let (key, value) = line.split_once(':')?;
                        if key.trim().eq_ignore_ascii_case("content-length") {
                            value.trim().parse::<usize>().ok()
                        } else {
                            None
                        }
                    })
                    .unwrap_or(0);
                let header_end = text.find("\r\n\r\n").map(|i| i + 4).unwrap_or(text.len());
                let headers = text[..header_end].to_string();
                let mut body = text[header_end..].to_string();
                while body.len() < content_length {
                    let Ok(n) = socket.read(&mut chunk).await else {
                        return;
                    };
                    if n == 0 {
                        break;
                    }
                    body.push_str(&String::from_utf8_lossy(&chunk[..n]));
                }
                if path == "/token" {
                    token_bodies.lock().unwrap().push(body.clone());
                }
                request_headers
                    .lock()
                    .unwrap()
                    .push((path.clone(), headers));
                let (status, payload) = respond_for(scenario, &path, &body, &profile_hits);
                let reason = if status == 200 {
                    "OK"
                } else if status == 401 {
                    "Unauthorized"
                } else if status == 403 {
                    "Forbidden"
                } else {
                    "Not Found"
                };
                let response = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                    payload.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
            });
        }
    });
    (
        format!("http://127.0.0.1:{}", addr.port()),
        token_bodies_out,
        request_headers_out,
    )
}

fn manager_for(base: &str) -> (Arc<AccountManager>, Arc<MemoryTokenStore>) {
    // Tests never open a real browser.
    unsafe { std::env::set_var("STRATUS_NO_BROWSER", "1") };
    let dir = std::env::temp_dir().join(format!("stratus-auth-test-{}", uuid::Uuid::new_v4()));
    let store = Arc::new(MemoryTokenStore::new());
    let manager = Arc::new(AccountManager::with_config(
        &dir,
        Arc::clone(&store) as Arc<dyn TokenStore>,
        AuthConfig::for_test_base(base),
    ));
    (manager, store)
}

/// Simulate the browser callback of one login attempt: GET the
/// loopback redirect with the code and state of `start`, like
/// Microsoft would after the sign-in. Returns the callback's
/// HTTP status and body.
///
/// The GET is retried on transient transport errors: on Windows
/// the loopback connection is occasionally aborted by the host
/// (WSAECONNABORTED) before the server answers, and a real
/// browser would simply be retried by the user — a single
/// aborted callback must not fail the test.
async fn callback_get(url: &str) -> (u16, String) {
    let client = reqwest::Client::new();
    let mut attempts = 0;
    loop {
        match client.get(url).send().await {
            Ok(response) => {
                let status = response.status().as_u16();
                let body = response.text().await.unwrap();
                return (status, body);
            }
            Err(err) => {
                attempts += 1;
                if attempts >= 3 {
                    panic!("callback GET {url} failed after {attempts} attempts: {err}");
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        }
    }
}

async fn begin_and_callback(manager: &AccountManager) -> LoginStart {
    let start = manager.begin_login().await.unwrap();
    // The URL must use the test client id and the loopback
    // redirect of this attempt (only the endpoints are swapped
    // for fixtures).
    assert!(start.auth_url.contains("client_id=test-client-id"));
    assert!(
        start
            .auth_url
            .contains("redirect_uri=http%3A%2F%2Flocalhost%3A"),
        "authorize URL must carry the loopback redirect: {}",
        start.auth_url
    );
    assert_eq!(
        start.redirect_uri,
        format!(
            "http://localhost:{}",
            start
                .redirect_uri
                .strip_prefix("http://localhost:")
                .expect("loopback redirect")
        )
    );
    let (status, body) = callback_get(&format!(
        "{}?code=CODE-123&state={}",
        start.redirect_uri, start.state
    ))
    .await;
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("Login concluído"), "{body}");
    assert!(
        !body.contains("CODE-123"),
        "the page must not echo the code"
    );
    start
}

#[tokio::test]
async fn full_login_flow_stores_account_and_tokens() {
    let (base, token_bodies, request_headers) = spawn_server(Scenario::Success).await;
    let (manager, store) = manager_for(&base);
    let start = begin_and_callback(&manager).await;
    let account = manager.finish_login().await.unwrap();
    assert_eq!(account.minecraft_name, "TestPlayer");
    // The code exchange sent the loopback redirect of this
    // attempt — the exact value the authorize URL carried — and
    // never the legacy native-client redirect. (The lock is
    // scoped: the guard must not be held across the awaits
    // below.)
    let exchange = {
        let bodies = token_bodies.lock().unwrap();
        bodies
            .iter()
            .find(|body| body.contains("grant_type=authorization_code"))
            .expect("the code exchange must have happened")
            .clone()
    };
    let expected_redirect: String =
        url::form_urlencoded::byte_serialize(start.redirect_uri.as_bytes()).collect();
    assert!(
        exchange.contains(&format!("redirect_uri={expected_redirect}")),
        "the exchange must use the loopback redirect: {exchange}"
    );
    assert!(
        !exchange.contains("nativeclient"),
        "the exchange must not use the legacy redirect: {exchange}"
    );
    // Both Xbox calls sent the documented contract-version
    // header (AU-5a): Microsoft Learn documents
    // `x-xbl-contract-version: 1` on `user/authenticate` and
    // `xsts/authorize`.
    for endpoint in ["/xbox", "/xsts"] {
        let headers = {
            let seen = request_headers.lock().unwrap();
            seen.iter()
                .find(|(path, _)| path == endpoint)
                .map(|(_, headers)| headers.clone())
                .unwrap_or_default()
        };
        assert!(
            headers
                .to_ascii_lowercase()
                .contains("x-xbl-contract-version: 1"),
            "{endpoint} must send x-xbl-contract-version: 1: {headers}"
        );
    }
    assert_eq!(
        account.minecraft_uuid.to_string(),
        "069a79f4-44e9-4726-a5be-fca90e38aaf5"
    );
    assert_eq!(
        account.skin_url.as_deref(),
        Some("https://example.invalid/skin.png")
    );

    // The refresh token is in the (test) token store...
    let stored = store.get_refresh_token(&account.id).unwrap();
    assert_eq!(stored.as_deref(), Some("MS-REFRESH-1"));
    // ...and nowhere in the accounts file.
    let file = std::fs::read_to_string(manager.accounts_file_path()).unwrap();
    assert!(file.contains("TestPlayer"));
    assert!(
        !file.contains("MS-REFRESH"),
        "refresh token leaked into the accounts file"
    );
    assert!(
        !file.contains("MC-ACCESS"),
        "access token leaked into the accounts file"
    );
    assert!(
        !file.contains("MS-ACCESS"),
        "Microsoft token leaked into the accounts file"
    );

    // The default account is set, and its launch session uses the
    // real Minecraft token with user type `msa`.
    let default = manager.default_account().await.unwrap();
    assert_eq!(default.id, account.id);
    let session = manager.default_session().await.unwrap().unwrap();
    assert_eq!(session.player_name, "TestPlayer");
    assert_eq!(session.access_token, "MC-ACCESS-1");
    assert_eq!(session.user_type, "msa");

    // Listing and removing work; removing drops the token too.
    assert_eq!(manager.list_accounts().await.len(), 1);
    manager.remove_account(account.id).await.unwrap();
    assert!(manager.list_accounts().await.is_empty());
    assert_eq!(store.get_refresh_token(&account.id).unwrap(), None);
    assert!(manager.default_account().await.is_none());
}

#[tokio::test]
async fn xsts_xerr_is_explained() {
    let (base, _token_bodies, _request_headers) = spawn_server(Scenario::XErr).await;
    let (manager, _store) = manager_for(&base);
    let _start = begin_and_callback(&manager).await;
    let err = manager.finish_login().await.unwrap_err();
    assert!(
        err.to_string().contains("não tem uma conta do Xbox Live"),
        "unexpected error: {err}"
    );
    // AU-5d: the XErr body also carries a `Redirect` to the page
    // that fixes the problem (signup.live.com for 6233) — it
    // must reach the user as an action, not be dropped.
    assert!(
        err.to_string().contains("https://signup.live.com/signup"),
        "the XSTS redirect must be shown to the user: {err}"
    );
    assert!(manager.list_accounts().await.is_empty());
}

#[tokio::test]
async fn minecraft_403_is_not_approved_not_a_bug() {
    let (base, _token_bodies, _request_headers) = spawn_server(Scenario::NotApproved).await;
    let (manager, _store) = manager_for(&base);
    let _start = begin_and_callback(&manager).await;
    let err = manager.finish_login().await.unwrap_err();
    assert!(
        matches!(err, AuthError::MinecraftNotApproved),
        "unexpected error: {err}"
    );
    assert!(err.to_string().contains("minecraft_not_approved"));
    assert!(manager.list_accounts().await.is_empty());
}

#[tokio::test]
async fn profile_404_means_no_game() {
    let (base, _token_bodies, _request_headers) = spawn_server(Scenario::NoGame).await;
    let (manager, _store) = manager_for(&base);
    let _start = begin_and_callback(&manager).await;
    let err = manager.finish_login().await.unwrap_err();
    assert!(
        matches!(err, AuthError::NoMinecraftGame),
        "unexpected error: {err}"
    );
}

#[tokio::test]
async fn refresh_rotates_tokens_and_updates_session() {
    let (base, _token_bodies, _request_headers) = spawn_server(Scenario::Refresh).await;
    let (manager, store) = manager_for(&base);
    let _start = begin_and_callback(&manager).await;
    let account = manager.finish_login().await.unwrap();
    // The code exchange stored MS-REFRESH-1; the fixture's
    // refresh grant returns MS-REFRESH-2.
    assert_eq!(
        store.get_refresh_token(&account.id).unwrap().as_deref(),
        Some("MS-REFRESH-1")
    );
    let refreshed = manager.refresh_account(account.id).await.unwrap();
    assert_eq!(refreshed.minecraft_name, "TestPlayer");
    assert_eq!(
        store.get_refresh_token(&account.id).unwrap().as_deref(),
        Some("MS-REFRESH-2")
    );
    let session = manager.session_for_account(account.id).await.unwrap();
    assert_eq!(session.access_token, "MC-ACCESS-2");
}

#[tokio::test]
async fn refresh_without_rotated_token_keeps_old_token() {
    let (base, _token_bodies, _request_headers) = spawn_server(Scenario::RefreshNoRotation).await;
    let (manager, store) = manager_for(&base);
    let _start = begin_and_callback(&manager).await;
    let account = manager.finish_login().await.unwrap();
    assert_eq!(
        store.get_refresh_token(&account.id).unwrap().as_deref(),
        Some("MS-REFRESH-1")
    );
    // The refresh answer carries no `refresh_token`: the refresh
    // must still succeed and keep the old token (AU-2).
    let refreshed = manager.refresh_account(account.id).await.unwrap();
    assert_eq!(refreshed.minecraft_name, "TestPlayer");
    assert_eq!(
        store.get_refresh_token(&account.id).unwrap().as_deref(),
        Some("MS-REFRESH-1"),
        "refresh without a rotated token must keep the old one"
    );
    let session = manager.session_for_account(account.id).await.unwrap();
    assert_eq!(session.access_token, "MC-ACCESS-2");
}

#[tokio::test]
async fn xsts_uhs_mismatch_is_rejected() {
    let (base, _token_bodies, _request_headers) = spawn_server(Scenario::UhsMismatch).await;
    let (manager, _store) = manager_for(&base);
    let _start = begin_and_callback(&manager).await;
    let err = manager.finish_login().await.unwrap_err();
    assert!(
        err.to_string().contains("hashes de usuário diferentes"),
        "unexpected error: {err}"
    );
    assert!(manager.list_accounts().await.is_empty());
}

#[tokio::test]
async fn refresh_to_a_different_account_is_rejected() {
    let (base, _token_bodies, _request_headers) =
        spawn_server(Scenario::RefreshDifferentAccount).await;
    let (manager, store) = manager_for(&base);
    let _start = begin_and_callback(&manager).await;
    let account = manager.finish_login().await.unwrap();
    assert_eq!(account.minecraft_name, "TestPlayer");
    // The refresh chain comes back as a different Minecraft
    // account: the record must not be rebound (AU-6a), and the
    // rotated token for that other account must not be stored
    // under this account id.
    let err = manager.refresh_account(account.id).await.unwrap_err();
    assert!(
        matches!(err, AuthError::AccountMismatch(_)),
        "unexpected error: {err}"
    );
    let kept = manager
        .list_accounts()
        .await
        .into_iter()
        .find(|a| a.id == account.id)
        .unwrap();
    assert_eq!(kept.minecraft_name, "TestPlayer");
    assert_eq!(
        kept.minecraft_uuid.to_string(),
        "069a79f4-44e9-4726-a5be-fca90e38aaf5"
    );
    assert_eq!(
        store.get_refresh_token(&account.id).unwrap().as_deref(),
        Some("MS-REFRESH-1")
    );
}

#[tokio::test]
async fn finish_without_begin_fails() {
    let (base, _token_bodies, _request_headers) = spawn_server(Scenario::Success).await;
    let (manager, _store) = manager_for(&base);
    let err = manager.finish_login().await.unwrap_err();
    assert!(matches!(err, AuthError::NoPendingLogin));
}

#[tokio::test]
async fn callback_without_state_is_ignored_then_cancel() {
    let (base, _token_bodies, _request_headers) = spawn_server(Scenario::Success).await;
    let (manager, _store) = manager_for(&base);
    let start = manager.begin_login().await.unwrap();
    let for_task = Arc::clone(&manager);
    let finish = tokio::spawn(async move { for_task.finish_login().await });
    // A callback without `state` is ignored: the server keeps
    // waiting instead of accepting a code it cannot bind to the
    // login attempt (AU-3).
    let (status, _) = callback_get(&format!("{}?code=X", start.redirect_uri)).await;
    assert_eq!(status, 400);
    manager.cancel_login().await;
    let err = finish.await.unwrap().unwrap_err();
    assert!(matches!(err, AuthError::LoginCancelled), "{err}");
    assert!(manager.list_accounts().await.is_empty());
}

#[tokio::test]
async fn callback_with_wrong_state_is_ignored_then_cancel() {
    let (base, _token_bodies, _request_headers) = spawn_server(Scenario::Success).await;
    let (manager, _store) = manager_for(&base);
    let start = manager.begin_login().await.unwrap();
    let for_task = Arc::clone(&manager);
    let finish = tokio::spawn(async move { for_task.finish_login().await });
    // A callback with someone else's `state` is ignored: the
    // server keeps waiting for the real callback (AU-3).
    let (status, body) = callback_get(&format!(
        "{}?code=X&state=someone-elses-state",
        start.redirect_uri
    ))
    .await;
    assert_eq!(status, 400, "{body}");
    manager.cancel_login().await;
    let err = finish.await.unwrap().unwrap_err();
    assert!(matches!(err, AuthError::LoginCancelled), "{err}");
    assert!(manager.list_accounts().await.is_empty());
}

#[tokio::test]
async fn second_begin_cancels_first_login() {
    let (base, _token_bodies, _request_headers) = spawn_server(Scenario::Success).await;
    let (manager, _store) = manager_for(&base);
    let first = manager.begin_login().await.unwrap();
    // A second login gets a fresh port and `state` — and the
    // first attempt's server stops listening, so its callback
    // can never be reused.
    let second = manager.begin_login().await.unwrap();
    assert_ne!(first.redirect_uri, second.redirect_uri);
    assert_ne!(first.state, second.state);
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let first_port: u16 = first
        .redirect_uri
        .strip_prefix("http://localhost:")
        .unwrap()
        .parse()
        .unwrap();
    assert!(
        std::net::TcpStream::connect(format!("127.0.0.1:{first_port}")).is_err(),
        "the first login's server must be closed"
    );
    let (status, _) = callback_get(&format!(
        "{}?code=CODE-123&state={}",
        second.redirect_uri, second.state
    ))
    .await;
    assert_eq!(status, 200);
    let account = manager.finish_login().await.unwrap();
    assert_eq!(account.minecraft_name, "TestPlayer");
}
