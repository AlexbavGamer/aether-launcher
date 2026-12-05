//! Account management: the pending PKCE login, the stored
//! accounts (metadata only — no tokens) and the in-memory
//! Minecraft session cache used by the launcher.
//!
//! Account metadata lives in `<data-root>/accounts/accounts.json`
//! (atomic writes, `schema_version = 1`, unknown fields preserved):
//!
//! ```json
//! {
//!   "schema_version": 1,
//!   "default_account_id": "<uuid>",
//!   "accounts": [
//!     {
//!       "id": "<uuid>", "minecraft_uuid": "<uuid>",
//!       "minecraft_name": "Steve", "account_type": "microsoft",
//!       "skin_url": "https://...", "status": "active"
//!     }
//!   ]
//! }
//! ```
//!
//! A corrupt accounts file is backed up next to the original
//! (`accounts.json.corrupt-<timestamp>.bak`) instead of being
//! silently overwritten, and a file with a newer schema is
//! rejected the same way rather than stripped of fields it does
//! not understand (same pattern as `AppConfig`).
//!
//! There is no Microsoft revocation endpoint for this public
//! client flow, so "logout" (`remove_account`) deletes the
//! refresh token from the OS keyring and the account record
//! locally. The Microsoft sign-in itself stays valid in
//! Microsoft's systems until it expires or the user revokes the
//! app at account.microsoft.com — the Accounts screen says so.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use launch_engine::AuthInfo;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tracing::{info, warn};
use uuid::Uuid;

use crate::config::AuthConfig;
use crate::error::{AuthError, Result};
use crate::flow::{AuthFlow, FullLogin};
use crate::models::{Account, AccountStatus};
use crate::pkce::{build_authorize_url, extract_code_and_state, generate_state, generate_verifier};
use crate::store::TokenStore;

/// How long a pending login (PKCE verifier + state) stays valid.
const PENDING_LOGIN_TTL: Duration = Duration::minutes(10);

/// Refresh the Minecraft session when it has less than this much
/// life left.
const SESSION_REFRESH_MARGIN: Duration = Duration::seconds(60);

/// Current schema of `accounts.json` (see `AppConfig` for the
/// same pattern: unknown fields preserved, newer rejected).
const ACCOUNTS_SCHEMA_VERSION: u32 = 1;

/// What `begin_login` returns: the URL to open in the system
/// browser. The code comes back pasted by the user (see the crate
/// docs — the fixed native redirect cannot be received by a
/// loopback listener).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginStart {
    pub auth_url: String,
    pub state: String,
}

#[derive(Debug)]
struct PendingLogin {
    state: String,
    verifier: String,
    created_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
struct CachedSession {
    access_token: String,
    expires_at: DateTime<Utc>,
}

impl CachedSession {
    fn is_valid(&self) -> bool {
        self.expires_at > Utc::now() + SESSION_REFRESH_MARGIN
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct AccountsFile {
    schema_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    default_account_id: Option<Uuid>,
    #[serde(default)]
    accounts: Vec<Account>,
    /// Fields from a newer schema, kept verbatim on round-trip
    /// (same pattern as `AppConfig::extra`).
    #[serde(default, flatten)]
    extra: BTreeMap<String, serde_json::Value>,
}

impl AccountsFile {
    /// Validate a loaded file: reject a newer schema instead of
    /// silently dropping fields, and stamp the current version.
    fn migrate(mut self) -> Result<Self> {
        if self.schema_version > ACCOUNTS_SCHEMA_VERSION {
            return Err(AuthError::Storage(format!(
                "accounts schema_version {} is newer than supported {}",
                self.schema_version, ACCOUNTS_SCHEMA_VERSION
            )));
        }
        self.schema_version = ACCOUNTS_SCHEMA_VERSION;
        Ok(self)
    }
}

/// Owns the accounts of one data root.
pub struct AccountManager {
    config: AuthConfig,
    flow: AuthFlow,
    store: Arc<dyn TokenStore>,
    file_path: PathBuf,
    state: Mutex<ManagerState>,
}

#[derive(Debug)]
struct ManagerState {
    accounts: Vec<Account>,
    default_account_id: Option<Uuid>,
    pending: Option<PendingLogin>,
    sessions: HashMap<Uuid, CachedSession>,
    /// Unknown fields from the accounts file, preserved on
    /// round-trip (see `AccountsFile::extra`).
    extra: BTreeMap<String, serde_json::Value>,
}

impl AccountManager {
    /// Load the accounts of `data_root` (creating the directory
    /// if needed). A corrupt (or newer-schema) accounts file is
    /// backed up next to the original and ignored — the accounts
    /// are re-created by signing in again — rather than
    /// preventing the launcher from starting.
    pub fn new(data_root: &Path, store: Arc<dyn TokenStore>) -> Self {
        Self::with_config(data_root, store, AuthConfig::default())
    }

    pub fn with_config(data_root: &Path, store: Arc<dyn TokenStore>, config: AuthConfig) -> Self {
        let file_path = data_root.join("accounts").join("accounts.json");
        let flow = AuthFlow::new(config.clone()).unwrap_or_else(|err| {
            // The client builder only fails on an invalid config;
            // the default config is valid, so this is unreachable
            // in practice — but never panic on startup (A-6).
            warn!("could not build the auth HTTP client ({err}); using a default client");
            AuthFlow::new_with_plain_client(AuthConfig::default())
        });
        let mut state = ManagerState {
            accounts: Vec::new(),
            default_account_id: None,
            pending: None,
            sessions: HashMap::new(),
            extra: BTreeMap::new(),
        };
        if let Ok(text) = std::fs::read_to_string(&file_path) {
            let parsed = serde_json::from_str::<AccountsFile>(&text)
                .map_err(|err| AuthError::Storage(format!("accounts file is unreadable: {err}")))
                .and_then(|file| file.migrate());
            match parsed {
                Ok(file) => {
                    state.accounts = file.accounts;
                    state.default_account_id = file.default_account_id;
                    state.extra = file.extra;
                }
                Err(err) => {
                    warn!(
                        file = %file_path.display(),
                        "accounts file is unusable ({err}); backing it up and starting with no accounts"
                    );
                    backup_corrupt_accounts_file(&file_path);
                }
            }
        }
        Self {
            config,
            flow,
            store,
            file_path,
            state: Mutex::new(state),
        }
    }

    pub fn config(&self) -> &AuthConfig {
        &self.config
    }

    pub fn accounts_file_path(&self) -> &Path {
        &self.file_path
    }

    // -- login ----------------------------------------------------

    /// Start a login: generate PKCE + state, keep them in memory,
    /// and return the authorization URL for the system browser.
    /// Also tries to open the URL in the system browser; if that
    /// fails the URL is still returned so the user can open it
    /// manually.
    pub async fn begin_login(&self) -> Result<LoginStart> {
        let verifier = generate_verifier();
        let state = generate_state();
        let auth_url = build_authorize_url(&self.config, &verifier, &state)?;
        {
            let mut guard = self.state.lock().await;
            guard.pending = Some(PendingLogin {
                state: state.clone(),
                verifier,
                created_at: Utc::now(),
            });
        }
        match open_url_in_browser(&auth_url) {
            Ok(()) => info!("authorization URL opened in the system browser"),
            Err(err) => warn!("could not open the browser ({err}); the URL is returned instead"),
        }
        Ok(LoginStart { auth_url, state })
    }

    /// Finish a login with the full redirect URL the user pasted
    /// after signing in in the browser. The URL must carry the
    /// `state` of the pending login (AU-3): a bare code — or a URL
    /// without `state` — is rejected, so the CSRF check cannot be
    /// skipped by pasting only the code. Runs the full chain
    /// (Microsoft -> Xbox Live -> XSTS -> Minecraft -> profile),
    /// stores the refresh token in the OS keyring, and saves the
    /// account (making it the default if it is the first). The
    /// pending login is consumed either way.
    pub async fn complete_login(&self, pasted: &str) -> Result<Account> {
        let (code, pasted_state) = extract_code_and_state(pasted)?;
        let pending = {
            let mut guard = self.state.lock().await;
            guard.pending.take().ok_or(AuthError::NoPendingLogin)?
        };
        if pending.created_at + PENDING_LOGIN_TTL < Utc::now() {
            return Err(AuthError::LoginExpired);
        }
        // `extract_code_and_state` already requires a `state`, so
        // this is belt-and-braces — but the comparison itself is
        // the CSRF check, and it must never be skippable.
        let pasted_state = pasted_state.ok_or_else(|| {
            AuthError::InvalidCode(
                "the pasted URL has no state parameter; paste the full redirect URL".to_string(),
            )
        })?;
        if pasted_state != pending.state {
            return Err(AuthError::InvalidCode(
                "the pasted URL belongs to a different login attempt; start the login again"
                    .to_string(),
            ));
        }
        let login = self.flow.full_login(&code, &pending.verifier).await?;
        self.store_login(login).await
    }

    async fn store_login(&self, login: FullLogin) -> Result<Account> {
        let minecraft_uuid = login.profile.uuid()?;
        let skin_url = login.profile.active_skin_url();
        let mut guard = self.state.lock().await;
        // Signing in again with the same Minecraft account updates
        // the existing record instead of duplicating it.
        let account = match guard
            .accounts
            .iter()
            .find(|a| a.minecraft_uuid == minecraft_uuid)
            .cloned()
        {
            Some(mut existing) => {
                existing.minecraft_name = login.profile.name.clone();
                existing.skin_url = skin_url;
                existing.status = AccountStatus::Active;
                existing.updated_at = Utc::now();
                existing.last_refreshed_at = Some(Utc::now());
                existing
            }
            None => Account::new(minecraft_uuid, login.profile.name.clone(), skin_url),
        };
        if let Some(refresh_token) = &login.refresh_token {
            self.store
                .set_refresh_token(&account.id, refresh_token)
                .map_err(|e| {
                    // The account record is not saved without its
                    // refresh token: without it the sign-in would
                    // silently stop working at the first expiry.
                    AuthError::SecureStorage(format!(
                        "could not save the sign-in to secure storage: {e}"
                    ))
                })?;
        } else {
            return Err(AuthError::InvalidResponse(
                "Microsoft did not return a refresh token".to_string(),
            ));
        }
        // Persist the record BEFORE caching the session (AU-6c):
        // a session in memory without a record on disk would
        // vanish on restart while the token stayed in the keyring.
        // The in-memory change is rolled back if the write fails.
        let old_accounts = guard.accounts.clone();
        let old_default = guard.default_account_id;
        if !guard.accounts.iter().any(|a| a.id == account.id) {
            guard.accounts.push(account.clone());
        } else if let Some(stored) = guard.accounts.iter_mut().find(|a| a.id == account.id) {
            *stored = account.clone();
        }
        if guard.default_account_id.is_none() {
            guard.default_account_id = Some(account.id);
        }
        if let Err(err) = Self::write_accounts_file(&self.file_path, &guard) {
            guard.accounts = old_accounts;
            guard.default_account_id = old_default;
            // Best-effort: do not leave an orphaned token for an
            // account that was never recorded.
            let _ = self.store.delete_refresh_token(&account.id);
            return Err(err);
        }
        guard.sessions.insert(
            account.id,
            CachedSession {
                access_token: login.minecraft_access_token,
                expires_at: Utc::now() + Duration::seconds(login.minecraft_expires_in as i64),
            },
        );
        drop(guard);
        info!(player = %account.minecraft_name, "account added");
        Ok(account)
    }

    // -- account list ---------------------------------------------

    pub async fn list_accounts(&self) -> Vec<Account> {
        self.state.lock().await.accounts.clone()
    }

    pub async fn default_account(&self) -> Option<Account> {
        let guard = self.state.lock().await;
        let id = guard.default_account_id?;
        guard.accounts.iter().find(|a| a.id == id).cloned()
    }

    pub async fn set_default_account(&self, id: Uuid) -> Result<Account> {
        let mut guard = self.state.lock().await;
        let account = guard
            .accounts
            .iter()
            .find(|a| a.id == id)
            .cloned()
            .ok_or(AuthError::AccountNotFound(id))?;
        guard.default_account_id = Some(id);
        drop(guard);
        self.persist().await?;
        Ok(account)
    }

    /// Remove an account: delete its refresh token from the OS
    /// keyring and its record locally. There is no revocation
    /// endpoint for this public-client flow — the Microsoft
    /// sign-in itself can be revoked by the user at
    /// account.microsoft.com; the UI says so.
    pub async fn remove_account(&self, id: Uuid) -> Result<()> {
        {
            let guard = self.state.lock().await;
            if !guard.accounts.iter().any(|a| a.id == id) {
                return Err(AuthError::AccountNotFound(id));
            }
        }
        // Delete the refresh token BEFORE touching the record
        // (AU-6b): if the keyring fails, nothing has changed and
        // the removal can be retried. The old order mutated memory
        // first, so a keyring failure left the account in the file
        // and it reappeared on restart.
        self.store.delete_refresh_token(&id)?;
        let mut guard = self.state.lock().await;
        let old_accounts = guard.accounts.clone();
        let old_default = guard.default_account_id;
        let old_session = guard.sessions.remove(&id);
        guard.accounts.retain(|a| a.id != id);
        if guard.default_account_id == Some(id) {
            guard.default_account_id = guard.accounts.first().map(|a| a.id);
        }
        if let Err(err) = Self::write_accounts_file(&self.file_path, &guard) {
            guard.accounts = old_accounts;
            guard.default_account_id = old_default;
            if let Some(session) = old_session {
                guard.sessions.insert(id, session);
            }
            return Err(err);
        }
        drop(guard);
        info!(account_id = %id, "account removed");
        Ok(())
    }

    // -- refresh / sessions ---------------------------------------

    /// Renew one account's sign-in from its stored refresh token
    /// and update its profile. On failure the account is marked
    /// `refresh_failed` (kept, so the user can sign in again).
    pub async fn refresh_account(&self, id: Uuid) -> Result<Account> {
        let refresh_token = {
            let guard = self.state.lock().await;
            if !guard.accounts.iter().any(|a| a.id == id) {
                return Err(AuthError::AccountNotFound(id));
            }
            self.store.get_refresh_token(&id)?
        }
        .ok_or(AuthError::RefreshTokenMissing)?;
        let login = match self.flow.full_refresh(&refresh_token).await {
            Ok(login) => login,
            Err(err) => {
                self.mark_refresh_failed(id).await;
                return Err(AuthError::RefreshFailed(err.to_string()));
            }
        };
        let minecraft_uuid = login.profile.uuid()?;
        // The renewed sign-in must belong to the same Minecraft
        // account (AU-6a): never silently rebind a record to a
        // different player. Check BEFORE storing a rotated token
        // or touching the record.
        let stored_uuid = {
            let guard = self.state.lock().await;
            guard
                .accounts
                .iter()
                .find(|a| a.id == id)
                .map(|a| a.minecraft_uuid)
                .ok_or(AuthError::AccountNotFound(id))?
        };
        if stored_uuid != minecraft_uuid {
            return Err(AuthError::AccountMismatch(minecraft_uuid));
        }
        if let Some(new_refresh) = &login.refresh_token {
            self.store.set_refresh_token(&id, new_refresh)?;
        }
        let mut guard = self.state.lock().await;
        let account = guard
            .accounts
            .iter_mut()
            .find(|a| a.id == id)
            .ok_or(AuthError::AccountNotFound(id))?;
        account.minecraft_name = login.profile.name.clone();
        account.skin_url = login.profile.active_skin_url();
        account.status = AccountStatus::Active;
        account.updated_at = Utc::now();
        account.last_refreshed_at = Some(Utc::now());
        let account = account.clone();
        guard.sessions.insert(
            id,
            CachedSession {
                access_token: login.minecraft_access_token,
                expires_at: Utc::now() + Duration::seconds(login.minecraft_expires_in as i64),
            },
        );
        drop(guard);
        self.persist().await?;
        Ok(account)
    }

    async fn mark_refresh_failed(&self, id: Uuid) {
        let mut guard = self.state.lock().await;
        if let Some(account) = guard.accounts.iter_mut().find(|a| a.id == id) {
            account.status = AccountStatus::RefreshFailed;
            account.updated_at = Utc::now();
        }
        drop(guard);
        if let Err(err) = self.persist().await {
            warn!("could not persist refresh_failed status: {err}");
        }
    }

    /// The launch session for one account: the cached Minecraft
    /// token while it is still valid, otherwise a refresh first.
    pub async fn session_for_account(&self, id: Uuid) -> Result<AuthInfo> {
        {
            let guard = self.state.lock().await;
            let account = guard
                .accounts
                .iter()
                .find(|a| a.id == id)
                .ok_or(AuthError::AccountNotFound(id))?;
            if let Some(session) = guard.sessions.get(&id) {
                if session.is_valid() {
                    return Ok(AuthInfo::microsoft(
                        account.minecraft_name.clone(),
                        account.minecraft_uuid,
                        session.access_token.clone(),
                    ));
                }
            }
        }
        let account = self.refresh_account(id).await?;
        let guard = self.state.lock().await;
        let session = guard.sessions.get(&id).ok_or_else(|| {
            AuthError::InvalidResponse("refresh succeeded but no session was cached".to_string())
        })?;
        Ok(AuthInfo::microsoft(
            account.minecraft_name,
            account.minecraft_uuid,
            session.access_token.clone(),
        ))
    }

    /// The launch session for the default account, or `None`
    /// when no account is selected. Errors when the default
    /// account exists but its sign-in cannot be renewed.
    pub async fn default_session(&self) -> Result<Option<AuthInfo>> {
        match self.default_account().await {
            Some(account) => Ok(Some(self.session_for_account(account.id).await?)),
            None => Ok(None),
        }
    }

    // -- persistence ----------------------------------------------

    async fn persist(&self) -> Result<()> {
        let guard = self.state.lock().await;
        Self::write_accounts_file(&self.file_path, &guard)
    }

    /// Write the accounts file for the state in `guard` (the
    /// caller holds the lock): temp file in the same directory,
    /// then rename. Used by `persist` and directly by
    /// `store_login` / `remove_account`, which write under the
    /// lock so a failed write can roll the memory back.
    fn write_accounts_file(path: &Path, guard: &ManagerState) -> Result<()> {
        let file = AccountsFile {
            schema_version: ACCOUNTS_SCHEMA_VERSION,
            default_account_id: guard.default_account_id,
            accounts: guard.accounts.clone(),
            extra: guard.extra.clone(),
        };
        let text = serde_json::to_string_pretty(&file).map_err(|e| {
            AuthError::Storage(format!("could not serialize the accounts file: {e}"))
        })?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }
}

/// Copy a corrupt (or newer-schema) accounts file next to the
/// original before it is ignored, so no account metadata is ever
/// silently lost (same idea as `AppConfig`'s corrupt-config
/// backup). Best-effort: a failed copy is only logged.
fn backup_corrupt_accounts_file(path: &Path) {
    let stamp = Utc::now().format("%Y%m%dT%H%M%S");
    let backup = path.with_extension(format!("json.corrupt-{stamp}.bak"));
    match std::fs::copy(path, &backup) {
        Ok(_) => warn!(
            file = %path.display(),
            backup = %backup.display(),
            "corrupt accounts file backed up"
        ),
        Err(err) => warn!(
            file = %path.display(),
            "corrupt accounts file could not be backed up ({err})"
        ),
    }
}

/// Open a URL in the system browser (`xdg-open` / `open` /
/// `cmd /C start`), without a shell. The caller still returns the
/// URL when this fails so the user can open it manually.
/// `AETHER_NO_BROWSER=1` skips the open (used by tests).
/// Build the OS command that opens `url` in the default browser,
/// without going through a shell. Exposed for testing so the
/// Windows path can be asserted not to split the URL on `&`.
pub fn browser_open_command(url: &str) -> std::process::Command {
    #[cfg(target_os = "windows")]
    {
        let mut cmd = std::process::Command::new("rundll32");
        cmd.args(["url.dll,FileProtocolHandler", url]);
        cmd
    }
    #[cfg(target_os = "macos")]
    {
        let mut cmd = std::process::Command::new("open");
        cmd.arg(url);
        cmd
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let mut cmd = std::process::Command::new("xdg-open");
        cmd.arg(url);
        cmd
    }
}

pub fn open_url_in_browser(url: &str) -> Result<()> {
    if std::env::var("AETHER_NO_BROWSER").as_deref() == Ok("1") {
        return Ok(());
    }
    let result = browser_open_command(url).spawn();
    match result {
        Ok(mut child) => {
            // The opener detaches immediately; do not wait for it.
            let _ = child.try_wait();
            Ok(())
        }
        Err(err) => Err(AuthError::OpenBrowser(err.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::MemoryTokenStore;

    #[test]
    fn accounts_file_preserves_unknown_fields() {
        let text = r#"{
            "schema_version": 1,
            "accounts": [],
            "future_field": "keep-me",
            "another": {"nested": true}
        }"#;
        let file: AccountsFile = serde_json::from_str(text).unwrap();
        let file = file.migrate().unwrap();
        assert_eq!(file.schema_version, ACCOUNTS_SCHEMA_VERSION);
        assert_eq!(file.extra.get("future_field").unwrap(), "keep-me");
        assert_eq!(
            file.extra.get("another").unwrap(),
            &serde_json::json!({"nested": true})
        );
        let round_tripped: AccountsFile =
            serde_json::from_str(&serde_json::to_string(&file).unwrap()).unwrap();
        assert_eq!(round_tripped.extra.get("future_field").unwrap(), "keep-me");
    }

    #[test]
    fn browser_open_command_keeps_url_intact() {
        let url = "https://login.microsoftonline.com/consumers/oauth2/v2.0/authorize?client_id=3f7878b8-0689-4b1e-89b4-44e468963294&response_type=code&redirect_uri=https://login.microsoftonline.com/common/oauth2/nativeclient&scope=XboxLive.signin+offline_access&code_challenge=abc&state=xyz";
        let cmd = browser_open_command(url);
        let prog = cmd.get_program().to_string_lossy();
        assert!(!prog.eq_ignore_ascii_case("cmd"), "must not use cmd shell");
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().to_string())
            .collect();
        assert!(
            args.iter().any(|a| a == url),
            "URL must be passed intact as one arg"
        );
    }

    #[test]
    fn accounts_file_rejects_newer_schema() {
        let file = AccountsFile {
            schema_version: ACCOUNTS_SCHEMA_VERSION + 1,
            default_account_id: None,
            accounts: Vec::new(),
            extra: BTreeMap::new(),
        };
        assert!(file.migrate().is_err());
    }

    fn write_accounts_file(dir: &Path, contents: &str) -> PathBuf {
        let accounts_dir = dir.join("accounts");
        std::fs::create_dir_all(&accounts_dir).unwrap();
        let path = accounts_dir.join("accounts.json");
        std::fs::write(&path, contents).unwrap();
        path
    }

    fn backup_exists(dir: &Path) -> bool {
        let accounts_dir = dir.join("accounts");
        std::fs::read_dir(&accounts_dir)
            .map(|entries| {
                entries.flatten().any(|entry| {
                    entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with("accounts.json.corrupt-")
                })
            })
            .unwrap_or(false)
    }

    #[test]
    fn corrupt_accounts_file_is_backed_up() {
        let dir = std::env::temp_dir().join(format!("aether-accounts-test-{}", Uuid::new_v4()));
        write_accounts_file(&dir, "{ this is not json");
        let manager = AccountManager::new(
            &dir,
            Arc::new(MemoryTokenStore::new()) as Arc<dyn TokenStore>,
        );
        assert!(backup_exists(&dir), "no .corrupt backup was written");
        // The original is left in place (only a copy is made) and
        // the manager starts empty instead of failing.
        assert!(
            manager.file_path.exists(),
            "corrupt file should be kept, not deleted"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn newer_schema_accounts_file_is_backed_up() {
        let dir = std::env::temp_dir().join(format!("aether-accounts-test-{}", Uuid::new_v4()));
        write_accounts_file(
            &dir,
            r#"{"schema_version": 99, "accounts": [], "future_field": 1}"#,
        );
        let _manager = AccountManager::new(
            &dir,
            Arc::new(MemoryTokenStore::new()) as Arc<dyn TokenStore>,
        );
        assert!(backup_exists(&dir), "no .corrupt backup was written");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
