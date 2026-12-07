//! Integration tests for the Microsoft device-code login
//! against a local fixture server — no real Microsoft / Xbox /
//! Minecraft service is ever contacted. The fixtures mimic the
//! shape of the real responses (including `authorization_pending`,
//! `slow_down`, `expired_token` and `access_denied`).

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use auth_manager::{AccountManager, AuthConfig, AuthError, MemoryTokenStore, TokenStore};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scenario {
    /// Two `authorization_pending` answers, then success.
    Success,
    /// One `slow_down`, one `authorization_pending`, then success.
    SlowDown,
    /// The token endpoint answers `expired_token`.
    Expired,
    /// The token endpoint answers `access_denied`.
    Denied,
    /// Device code succeeds, but Minecraft Services answers 403.
    NotApproved,
    /// Polls stay pending forever (long interval) — for cancel tests.
    PendingForever,
}

const TOKEN_DEVICE_CODE: &str = r#"{"token_type":"Bearer","expires_in":3600,"scope":"XboxLive.signin offline_access","access_token":"MS-ACCESS-DC","refresh_token":"MS-REFRESH-DC","user_id":"user-1"}"#;
const TOKEN_PENDING: &str = r#"{"error":"authorization_pending","error_description":"The user has not yet completed the authorization."}"#;
const TOKEN_SLOW_DOWN: &str =
    r#"{"error":"slow_down","error_description":"The app is polling too frequently."}"#;
const TOKEN_EXPIRED: &str =
    r#"{"error":"expired_token","error_description":"The device code has expired."}"#;
const TOKEN_DENIED: &str =
    r#"{"error":"access_denied","error_description":"The user denied the authorization request."}"#;
const XBOX_OK: &str = r#"{"Token":"XBL-TOKEN-1","DisplayClaims":{"xui":[{"uhs":"123456789"}]},"IssueInstant":"2026-12-05T00:00:00Z","NotAfter":"2026-12-05T01:00:00Z"}"#;
const XSTS_OK: &str = r#"{"Token":"XSTS-TOKEN-1","DisplayClaims":{"xui":[{"uhs":"123456789"}]},"IssueInstant":"2026-12-05T00:00:00Z","NotAfter":"2026-12-05T01:00:00Z"}"#;
const MC_LOGIN_OK: &str = r#"{"username":"069a79f444e94726a5befca90e38aaf5","access_token":"MC-ACCESS-1","expires_in":86400,"token_type":"Bearer"}"#;
const PROFILE_OK: &str = r#"{"id":"069a79f444e94726a5befca90e38aaf5","name":"TestPlayer","skins":[{"id":"skin-1","state":"ACTIVE","url":"https://example.invalid/skin.png","variant":"CLASSIC"}],"capes":[]}"#;

/// The device-code answer. The poll interval is 1 s so the
/// success tests run fast — except `PendingForever`, whose 30 s
/// interval keeps the poll loop asleep while the test cancels it.
fn devicecode_response(scenario: Scenario) -> String {
    let interval = match scenario {
        Scenario::PendingForever => 30,
        _ => 1,
    };
    format!(
        r#"{{"device_code":"DC-1","user_code":"ABCD-EFGH","verification_uri":"https://www.microsoft.com/link","verification_uri_complete":"https://www.microsoft.com/link?otc=ABCD-EFGH","expires_in":900,"interval":{interval},"message":"To sign in, use a web browser to open the page https://www.microsoft.com/link and enter the code ABCD-EFGH to authenticate."}}"#
    )
}

fn respond_for(
    scenario: Scenario,
    path: &str,
    body: &str,
    poll_hits: &AtomicUsize,
) -> (u16, String) {
    match path {
        "/devicecode" => (200, devicecode_response(scenario)),
        "/token" => {
            if !body.contains("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Adevice_code") {
                return (400, r#"{"error":"unsupported_grant_type"}"#.to_string());
            }
            let poll = poll_hits.fetch_add(1, Ordering::SeqCst);
            match scenario {
                Scenario::Success | Scenario::NotApproved => {
                    if poll < 2 {
                        (400, TOKEN_PENDING.to_string())
                    } else {
                        (200, TOKEN_DEVICE_CODE.to_string())
                    }
                }
                Scenario::SlowDown => {
                    if poll == 0 {
                        (400, TOKEN_SLOW_DOWN.to_string())
                    } else if poll == 1 {
                        (400, TOKEN_PENDING.to_string())
                    } else {
                        (200, TOKEN_DEVICE_CODE.to_string())
                    }
                }
                Scenario::Expired => (400, TOKEN_EXPIRED.to_string()),
                Scenario::Denied => (400, TOKEN_DENIED.to_string()),
                Scenario::PendingForever => (400, TOKEN_PENDING.to_string()),
            }
        }
        "/xbox" => (200, XBOX_OK.to_string()),
        "/xsts" => (200, XSTS_OK.to_string()),
        "/mc-login" => match scenario {
            Scenario::NotApproved => (403, r#"{"error":"Forbidden"}"#.to_string()),
            _ => (200, MC_LOGIN_OK.to_string()),
        },
        "/mc-profile" => (200, PROFILE_OK.to_string()),
        _ => (404, r#"{"error":"not found"}"#.to_string()),
    }
}

/// A minimal HTTP/1.1 fixture server on a loopback port.
/// Returns the base URL and the bodies of every request the
/// device-code and token endpoints received (so tests can assert
/// the start request sent no redirect URI / PKCE and the polls
/// sent the device-code grant).
async fn spawn_server(
    scenario: Scenario,
) -> (String, Arc<Mutex<Vec<String>>>, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let poll_hits = Arc::new(AtomicUsize::new(0));
    let devicecode_bodies = Arc::new(Mutex::new(Vec::new()));
    let token_bodies = Arc::new(Mutex::new(Vec::new()));
    let devicecode_bodies_out = Arc::clone(&devicecode_bodies);
    let token_bodies_out = Arc::clone(&token_bodies);
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let poll_hits = Arc::clone(&poll_hits);
            let devicecode_bodies = Arc::clone(&devicecode_bodies);
            let token_bodies = Arc::clone(&token_bodies);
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
                if path == "/devicecode" {
                    devicecode_bodies.lock().unwrap().push(body.clone());
                }
                if path == "/token" {
                    token_bodies.lock().unwrap().push(body.clone());
                }
                let (status, payload) = respond_for(scenario, &path, &body, &poll_hits);
                let reason = if status == 200 {
                    "OK"
                } else if status == 400 {
                    "Bad Request"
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
        devicecode_bodies_out,
        token_bodies_out,
    )
}

fn manager_for(base: &str) -> (Arc<AccountManager>, Arc<MemoryTokenStore>) {
    let dir = std::env::temp_dir().join(format!("stratus-auth-test-{}", uuid::Uuid::new_v4()));
    let store = Arc::new(MemoryTokenStore::new());
    let manager = Arc::new(AccountManager::with_config(
        &dir,
        Arc::clone(&store) as Arc<dyn TokenStore>,
        AuthConfig::for_test_base(base),
    ));
    (manager, store)
}

#[tokio::test]
async fn device_code_start_returns_code_and_link() {
    let (base, devicecode_bodies, _token_bodies) = spawn_server(Scenario::Success).await;
    let (manager, _store) = manager_for(&base);
    let start = manager.begin_device_code_login().await.unwrap();
    assert_eq!(start.user_code, "ABCD-EFGH");
    assert_eq!(start.verification_uri, "https://www.microsoft.com/link");
    assert_eq!(
        start.verification_uri_complete,
        "https://www.microsoft.com/link?otc=ABCD-EFGH"
    );
    assert_eq!(start.expires_in, 900);
    assert_eq!(start.interval, 1);
    // The start request sent the client id and the scope — and
    // no redirect URI and no PKCE (that is the point of this
    // flow).
    let request = {
        let bodies = devicecode_bodies.lock().unwrap();
        bodies.first().expect("the device-code request").clone()
    };
    assert!(request.contains("client_id=test-client-id"), "{request}");
    assert!(
        request.contains("scope=XboxLive.signin+offline_access"),
        "{request}"
    );
    assert!(!request.contains("redirect_uri"), "{request}");
    assert!(!request.contains("code_challenge"), "{request}");
    assert!(!request.contains("code_verifier"), "{request}");
    assert!(!request.contains("grant_type"), "{request}");
}

#[tokio::test]
async fn device_code_login_stores_account_and_tokens() {
    let (base, _devicecode_bodies, token_bodies) = spawn_server(Scenario::Success).await;
    let (manager, store) = manager_for(&base);
    let _start = manager.begin_device_code_login().await.unwrap();
    let account = manager.finish_device_code_login().await.unwrap();
    assert_eq!(account.minecraft_name, "TestPlayer");
    assert_eq!(
        account.minecraft_uuid.to_string(),
        "069a79f4-44e9-4726-a5be-fca90e38aaf5"
    );
    // The polls sent the device-code grant with the issued
    // device code — and no redirect URI / PKCE.
    let polls = {
        let bodies = token_bodies.lock().unwrap();
        assert_eq!(bodies.len(), 3, "two pendings, then success: {bodies:?}");
        bodies.clone()
    };
    for poll in &polls {
        assert!(
            poll.contains("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Adevice_code"),
            "{poll}"
        );
        assert!(poll.contains("device_code=DC-1"), "{poll}");
        assert!(poll.contains("client_id=test-client-id"), "{poll}");
        assert!(!poll.contains("redirect_uri"), "{poll}");
        assert!(!poll.contains("code_verifier"), "{poll}");
    }
    // The refresh token is in the (test) token store...
    let stored = store.get_refresh_token(&account.id).unwrap();
    assert_eq!(stored.as_deref(), Some("MS-REFRESH-DC"));
    // ...and nowhere in the accounts file.
    let file = std::fs::read_to_string(manager.accounts_file_path()).unwrap();
    assert!(file.contains("TestPlayer"));
    assert!(!file.contains("MS-REFRESH"), "refresh token leaked");
    assert!(!file.contains("MS-ACCESS"), "Microsoft token leaked");
    assert!(!file.contains("MC-ACCESS"), "Minecraft token leaked");
    assert!(!file.contains("DC-1"), "device code leaked");

    // The default account is set, and its launch session uses
    // the real Minecraft token with user type `msa`.
    let default = manager.default_account().await.unwrap();
    assert_eq!(default.id, account.id);
    let session = manager.default_session().await.unwrap().unwrap();
    assert_eq!(session.player_name, "TestPlayer");
    assert_eq!(session.access_token, "MC-ACCESS-1");
    assert_eq!(session.user_type, "msa");
}

#[tokio::test]
async fn device_code_slow_down_then_success() {
    let (base, _devicecode_bodies, token_bodies) = spawn_server(Scenario::SlowDown).await;
    let (manager, _store) = manager_for(&base);
    let _start = manager.begin_device_code_login().await.unwrap();
    // slow_down stretches the interval by 5 s, so this takes
    // ~12 s (1 s + 6 s + 6 s of polling waits).
    let account = manager.finish_device_code_login().await.unwrap();
    assert_eq!(account.minecraft_name, "TestPlayer");
    let polls = token_bodies.lock().unwrap();
    assert_eq!(polls.len(), 3, "slow_down, pending, then success");
}

#[tokio::test]
async fn device_code_expired_token_errors() {
    let (base, _devicecode_bodies, _token_bodies) = spawn_server(Scenario::Expired).await;
    let (manager, _store) = manager_for(&base);
    let _start = manager.begin_device_code_login().await.unwrap();
    let err = manager.finish_device_code_login().await.unwrap_err();
    assert!(
        matches!(err, AuthError::DeviceCodeExpired),
        "unexpected error: {err}"
    );
    assert!(manager.list_accounts().await.is_empty());
}

#[tokio::test]
async fn device_code_access_denied_errors() {
    let (base, _devicecode_bodies, _token_bodies) = spawn_server(Scenario::Denied).await;
    let (manager, _store) = manager_for(&base);
    let _start = manager.begin_device_code_login().await.unwrap();
    let err = manager.finish_device_code_login().await.unwrap_err();
    assert!(
        matches!(err, AuthError::DeviceCodeDenied),
        "unexpected error: {err}"
    );
    assert!(manager.list_accounts().await.is_empty());
}

#[tokio::test]
async fn device_code_minecraft_403_is_not_approved() {
    let (base, _devicecode_bodies, _token_bodies) = spawn_server(Scenario::NotApproved).await;
    let (manager, _store) = manager_for(&base);
    let _start = manager.begin_device_code_login().await.unwrap();
    let err = manager.finish_device_code_login().await.unwrap_err();
    assert!(
        matches!(err, AuthError::MinecraftNotApproved),
        "unexpected error: {err}"
    );
    assert!(manager.list_accounts().await.is_empty());
}

#[tokio::test]
async fn device_code_finish_without_begin_fails() {
    let (base, _devicecode_bodies, _token_bodies) = spawn_server(Scenario::Success).await;
    let (manager, _store) = manager_for(&base);
    let err = manager.finish_device_code_login().await.unwrap_err();
    assert!(matches!(err, AuthError::NoPendingLogin));
}

#[tokio::test]
async fn device_code_cancel_while_polling() {
    let (base, _devicecode_bodies, _token_bodies) = spawn_server(Scenario::PendingForever).await;
    let (manager, _store) = manager_for(&base);
    let _start = manager.begin_device_code_login().await.unwrap();
    let for_task = Arc::clone(&manager);
    let finish = tokio::spawn(async move { for_task.finish_device_code_login().await });
    // Let the first poll land (pending) and the 30 s sleep
    // start; the cancel must wake it up promptly.
    tokio::time::sleep(Duration::from_millis(300)).await;
    manager.cancel_device_code_login().await;
    let err = finish.await.unwrap().unwrap_err();
    assert!(matches!(err, AuthError::LoginCancelled), "{err}");
    assert!(manager.list_accounts().await.is_empty());
}

#[tokio::test]
async fn device_code_second_begin_cancels_first() {
    let (base, _devicecode_bodies, _token_bodies) = spawn_server(Scenario::Success).await;
    let (manager, _store) = manager_for(&base);
    let _first = manager.begin_device_code_login().await.unwrap();
    let for_task = Arc::clone(&manager);
    let finish_first = tokio::spawn(async move { for_task.finish_device_code_login().await });
    // Let the first attempt's poll land (pending) and its 1 s
    // sleep start, then start a second login: the first
    // attempt must be cancelled.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let _second = manager.begin_device_code_login().await.unwrap();
    let err = finish_first.await.unwrap().unwrap_err();
    assert!(matches!(err, AuthError::LoginCancelled), "{err}");
    // The second attempt polls on: pending, then success.
    let account = manager.finish_device_code_login().await.unwrap();
    assert_eq!(account.minecraft_name, "TestPlayer");
}
