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
use std::sync::atomic::Ordering;

use chrono::{DateTime, Duration, Utc};
use launch_engine::AuthInfo;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tracing::{info, warn};
use uuid::Uuid;

use crate::config::AuthConfig;
use crate::device_code::{DeviceCodeLogin, DeviceCodeStart};
use crate::error::{AuthError, Result};
use crate::flow::{AuthFlow, FullLogin};
use crate::loopback::{CallbackOutcome, LoopbackLogin};
use crate::models::{Account, AccountStatus, validate_offline_name};
use crate::pkce::{build_authorize_url, generate_state, generate_verifier};
use crate::store::TokenStore;

/// How long a pending login (PKCE verifier + state) stays valid.
const PENDING_LOGIN_TTL: Duration = Duration::minutes(10);

/// The same TTL as a `std` duration, for the loopback server
/// bound in `begin_login`. Keep in sync with
/// [`PENDING_LOGIN_TTL`]: the server must not outlive the login
/// it belongs to.
const PENDING_LOGIN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// Refresh the Minecraft session when it has less than this much
/// life left.
const SESSION_REFRESH_MARGIN: Duration = Duration::seconds(60);

/// Current schema of `accounts.json` (see `AppConfig` for the
/// same pattern: unknown fields preserved, newer rejected).
const ACCOUNTS_SCHEMA_VERSION: u32 = 1;

/// What `begin_login` returns: the URL opened in the system
/// browser, the loopback redirect URI of this attempt (for
/// diagnostics and tests) and the `state` (kept here so tests can
/// simulate the browser callback; the frontend never sees it —
/// the loopback server validates the callback's `state`
/// internally).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginStart {
    pub auth_url: String,
    pub redirect_uri: String,
    pub state: String,
}

#[derive(Debug)]
struct PendingLogin {
    verifier: String,
    redirect_uri: String,
    created_at: DateTime<Utc>,
    /// The loopback server of this attempt. It was started with
    /// this attempt's `state`, so any code it delivers already
    /// passed the CSRF check — the check lives in the server, not
    /// in a second comparison here.
    loopback: LoopbackLogin,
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
                "o schema_version {} do arquivo de contas é mais novo que o suportado {}",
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
    /// Pending device-code login, if one was started (see
    /// `begin_device_code_login`). Dropping it stops its poll.
    pending_device_code: Option<DeviceCodeLogin>,
    sessions: HashMap<Uuid, CachedSession>,
    /// Cancel flag of the login attempt currently in flight
    /// (pending or already taken by `finish_login` while it
    /// waits for the callback). Shared with the attempt's
    /// `LoopbackLogin`, so `cancel_login` and a new `begin_login`
    /// can stop it even after `finish_login` took the pending
    /// out of this struct. Cleared when the attempt ends.
    login_cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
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
            pending_device_code: None,
            sessions: HashMap::new(),
            login_cancel: None,
            extra: BTreeMap::new(),
        };
        if let Ok(text) = std::fs::read_to_string(&file_path) {
            let parsed = serde_json::from_str::<AccountsFile>(&text)
                .map_err(|err| {
                    AuthError::Storage(format!("o arquivo de contas está ilegível: {err}"))
                })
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

    /// Start a login: bind the temporary loopback server, generate
    /// PKCE + state, keep them in memory, and return the
    /// authorization URL for the system browser. The browser is
    /// opened here; if that fails the URL is still returned so the
    /// UI can offer it as a link. The login finishes with
    /// [`finish_login`](Self::finish_login), which waits for the
    /// loopback callback — the user never copies anything.
    /// Starting a new login cancels a previous pending one: its
    /// loopback server is shut down (dropping the handle cancels
    /// it), so the new attempt gets a fresh port and `state` and
    /// the old attempt's callback can never be reused.
    pub async fn begin_login(&self) -> Result<LoginStart> {
        let verifier = generate_verifier();
        let state = generate_state();
        let loopback = LoopbackLogin::start(&state, PENDING_LOGIN_TIMEOUT)?;
        let redirect_uri = loopback.redirect_uri().to_string();
        let auth_url = build_authorize_url(&self.config, &verifier, &state, &redirect_uri)?;
        {
            let mut guard = self.state.lock().await;
            // A new login supersedes a previous attempt (either
            // flow): stop it even if `finish_*` already took
            // that attempt's pending out of this struct (the flag
            // is shared with the attempt). Replacing the pending
            // also drops the previous attempt when it is still
            // here, whose `Drop` cancels it.
            supersede_pending(&mut guard);
            guard.login_cancel = Some(loopback.cancel_flag());
            guard.pending = Some(PendingLogin {
                verifier,
                redirect_uri: redirect_uri.clone(),
                created_at: Utc::now(),
                loopback,
            });
        }
        match open_url_in_browser(&auth_url) {
            Ok(()) => info!("authorization URL opened in the system browser"),
            Err(err) => warn!("could not open the browser ({err}); the URL is returned instead"),
        }
        Ok(LoginStart {
            auth_url,
            redirect_uri,
            state,
        })
    }

    /// Finish the login started by [`begin_login`](Self::begin_login):
    /// wait for the loopback callback (authorization code or
    /// Microsoft's error), then run the full chain (Microsoft ->
    /// Xbox Live -> XSTS -> Minecraft -> profile), store the
    /// refresh token in the OS keyring, and save the account
    /// (making it the default if it is the first). The pending
    /// login is consumed either way, so a second call needs a new
    /// `begin_login`. A callback whose `state` does not match the
    /// pending login never reaches this point — the loopback
    /// server rejects it (AU-3).
    pub async fn finish_login(&self) -> Result<Account> {
        let pending = {
            let mut guard = self.state.lock().await;
            guard.pending.take().ok_or(AuthError::NoPendingLogin)?
        };
        if pending.created_at + PENDING_LOGIN_TTL < Utc::now() {
            self.clear_login_cancel(&pending.loopback.cancel_flag())
                .await;
            return Err(AuthError::LoginExpired);
        }
        let flag = pending.loopback.cancel_flag();
        let outcome = pending.loopback.wait().await;
        self.clear_login_cancel(&flag).await;
        let code = match outcome? {
            CallbackOutcome::Code(code) => code,
            CallbackOutcome::OAuthError { error, description } => {
                return Err(AuthError::InvalidCode(format!(
                    "a Microsoft retornou um erro: {error} {description}"
                )));
            }
        };
        // The `state` check already happened inside the loopback
        // server: it only delivers a code for a callback carrying
        // the `state` this attempt was started with (AU-3), and
        // the pending login was consumed above, so no second
        // attempt can reuse this verifier.
        let login = self
            .flow
            .full_login(&code, &pending.verifier, &pending.redirect_uri)
            .await?;
        self.store_login(login).await
    }

    /// Cancel the login started by [`begin_login`](Self::begin_login):
    /// the loopback server stops listening and a
    /// [`finish_login`](Self::finish_login) waiting for the
    /// callback fails with [`AuthError::LoginCancelled`]. Always
    /// succeeds — cancelling when no login is in progress is a
    /// no-op, so the UI can call it unconditionally. Works even
    /// when `finish_login` already took the pending login: the
    /// cancel flag is shared with the attempt's loopback server
    /// (see `ManagerState::login_cancel`).
    pub async fn cancel_login(&self) {
        let guard = self.state.lock().await;
        if let Some(flag) = &guard.login_cancel {
            flag.store(true, Ordering::SeqCst);
        }
    }

    /// Start a device-code login (the alternative to the loopback
    /// flow): ask Microsoft for a device code and return the
    /// public answer the UI shows — `user_code`, verification
    /// link, lifetime and poll interval. The private
    /// `device_code` stays in the pending login (it never reaches
    /// the frontend). The login finishes with
    /// [`finish_device_code_login`](Self::finish_device_code_login),
    /// which polls the token endpoint until the user authorizes
    /// the code at microsoft.com/link. Starting a new login
    /// (either flow) cancels a previous pending one.
    pub async fn begin_device_code_login(&self) -> Result<DeviceCodeStart> {
        let (login, start) = DeviceCodeLogin::start(&self.flow).await?;
        {
            let mut guard = self.state.lock().await;
            supersede_pending(&mut guard);
            guard.login_cancel = Some(login.cancel_flag());
            guard.pending_device_code = Some(login);
        }
        info!(user_code = %start.user_code, "device-code login started");
        Ok(start)
    }

    /// Finish the device-code login started by
    /// [`begin_device_code_login`](Self::begin_device_code_login):
    /// poll the token endpoint until the user authorizes the code
    /// (or it expires, is denied, or the login is cancelled),
    /// then run the full chain (Microsoft -> Xbox Live -> XSTS
    /// -> Minecraft -> profile — the same chain as the loopback
    /// flow), store the refresh token in the OS keyring, and
    /// save the account (making it the default if it is the
    /// first). The pending login is consumed either way, so a
    /// second call needs a new `begin_device_code_login`.
    pub async fn finish_device_code_login(&self) -> Result<Account> {
        let login = {
            let mut guard = self.state.lock().await;
            guard
                .pending_device_code
                .take()
                .ok_or(AuthError::NoPendingLogin)?
        };
        if login.is_expired() {
            self.clear_login_cancel(&login.cancel_flag()).await;
            return Err(AuthError::DeviceCodeExpired);
        }
        let flag = login.cancel_flag();
        let full = login.wait().await;
        self.clear_login_cancel(&flag).await;
        self.store_login(full?).await
    }

    /// Cancel the device-code login started by
    /// [`begin_device_code_login`](Self::begin_device_code_login):
    /// the poll stops and a
    /// [`finish_device_code_login`](Self::finish_device_code_login)
    /// waiting for the authorization fails with
    /// [`AuthError::LoginCancelled`]. Cancelling when no login is
    /// in progress is a no-op. Delegates to
    /// [`cancel_login`](Self::cancel_login): the cancel flag is
    /// shared by both flows, so one cancel stops whichever login
    /// is in flight.
    pub async fn cancel_device_code_login(&self) {
        self.cancel_login().await;
    }

    /// Forget the stored cancel flag of the login attempt that
    /// just ended — but only when it is still this attempt's
    /// flag (a newer login may already have stored its own).
    async fn clear_login_cancel(&self, flag: &Arc<std::sync::atomic::AtomicBool>) {
        let mut guard = self.state.lock().await;
        if let Some(stored) = &guard.login_cancel {
            if Arc::ptr_eq(stored, flag) {
                guard.login_cancel = None;
            }
        }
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
                        "não foi possível salvar o login no armazenamento seguro: {e}"
                    ))
                })?;
        } else {
            return Err(AuthError::InvalidResponse(
                "a Microsoft não devolveu um refresh token".to_string(),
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

    /// Create an offline account: just a player name, validated
    /// as a Minecraft name. The UUID is the standard offline UUID
    /// for the name; no password, no token and no keyring entry
    /// are involved. A duplicate name (same offline UUID, or the
    /// same name ignoring case) is rejected. The account becomes
    /// the default when it is the first account.
    pub async fn add_offline_account(&self, name: &str) -> Result<Account> {
        let name = validate_offline_name(name)?;
        let uuid = launch_engine::offline_uuid(&name);
        let mut guard = self.state.lock().await;
        if guard.accounts.iter().any(|a| {
            a.minecraft_uuid == uuid
                || (a.is_offline() && a.minecraft_name.eq_ignore_ascii_case(&name))
        }) {
            return Err(AuthError::OfflineNameTaken(name));
        }
        let account = Account::new_offline(name);
        // Persist BEFORE returning, with the same rollback as
        // `store_login`: a failed write leaves the memory
        // untouched instead of an account that vanishes on
        // restart.
        let old_accounts = guard.accounts.clone();
        let old_default = guard.default_account_id;
        guard.accounts.push(account.clone());
        if guard.default_account_id.is_none() {
            guard.default_account_id = Some(account.id);
        }
        if let Err(err) = Self::write_accounts_file(&self.file_path, &guard) {
            guard.accounts = old_accounts;
            guard.default_account_id = old_default;
            return Err(err);
        }
        drop(guard);
        info!(player = %account.minecraft_name, "offline account added");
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
    ///
    /// The record is removed and persisted FIRST, and only then
    /// is the token deleted. The old order deleted the token
    /// first (AU-6b): a failed file write then left the account
    /// listed but tokenless — the sign-in could not be renewed
    /// (`RefreshTokenMissing`) and the only repair was signing
    /// in again. A failure now leaves everything untouched and
    /// retryable; a failure deleting the token afterwards only
    /// orphans it (it cannot be used without its record, and a
    /// later sign-in for the same player stores a fresh token
    /// under the new record's id), so it is logged, not fatal.
    pub async fn remove_account(&self, id: Uuid) -> Result<()> {
        {
            let guard = self.state.lock().await;
            if !guard.accounts.iter().any(|a| a.id == id) {
                return Err(AuthError::AccountNotFound(id));
            }
        }
        let mut guard = self.state.lock().await;
        let old_accounts = guard.accounts.clone();
        let old_default = guard.default_account_id;
        let old_session = guard.sessions.remove(&id);
        let was_offline = guard
            .accounts
            .iter()
            .find(|a| a.id == id)
            .map(|a| a.is_offline())
            .unwrap_or(false);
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
        // Offline accounts never had a keyring entry: nothing to
        // delete.
        if !was_offline {
            if let Err(err) = self.store.delete_refresh_token(&id) {
                warn!(
                    account_id = %id,
                    "account removed but its refresh token could not be deleted from secure storage ({err}); the orphaned token is unusable without the account record"
                );
            }
        }
        info!(account_id = %id, "account removed");
        Ok(())
    }

    // -- refresh / sessions ---------------------------------------

    /// Renew one account's sign-in from its stored refresh token
    /// and update its profile. On failure the account is marked
    /// `refresh_failed` (kept, so the user can sign in again).
    /// Offline accounts have nothing to renew: the record is
    /// returned unchanged instead of failing for a missing
    /// refresh token, and is never marked `refresh_failed`.
    pub async fn refresh_account(&self, id: Uuid) -> Result<Account> {
        {
            let guard = self.state.lock().await;
            if let Some(account) = guard.accounts.iter().find(|a| a.id == id) {
                if account.is_offline() {
                    return Ok(account.clone());
                }
            }
        }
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
    /// Offline accounts have no token: the session is the name +
    /// standard offline UUID + token `"0"`.
    pub async fn session_for_account(&self, id: Uuid) -> Result<AuthInfo> {
        {
            let guard = self.state.lock().await;
            let account = guard
                .accounts
                .iter()
                .find(|a| a.id == id)
                .ok_or(AuthError::AccountNotFound(id))?;
            if account.is_offline() {
                return Ok(AuthInfo::offline(account.minecraft_name.clone()));
            }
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
            AuthError::InvalidResponse(
                "a renovação funcionou, mas nenhuma sessão foi guardada".to_string(),
            )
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
            AuthError::Storage(format!(
                "não foi possível serializar o arquivo de contas: {e}"
            ))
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

/// Cancel whatever login is currently in progress (loopback or
/// device code): set its shared cancel flag and drop both
/// pendings. Dropping a `LoopbackLogin` shuts its server down;
/// dropping a `DeviceCodeLogin` stops its poll — so a new login
/// cancels the previous one, whichever flow it used. Callers
/// store the new attempt's flag and pending right after.
fn supersede_pending(guard: &mut ManagerState) {
    if let Some(previous) = guard.login_cancel.take() {
        previous.store(true, Ordering::SeqCst);
    }
    guard.pending.take();
    guard.pending_device_code.take();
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

/// Build the OS command that opens `url` in the default browser,
/// without going through a shell. Exposed for testing so the
/// Windows path can be asserted not to split the URL on `&`.
/// (On Windows the old `cmd /C start "" <url>` treated every `&`
/// in the authorize URL as a command separator, so the browser
/// only received `.../authorize?client_id=...` and Microsoft
/// answered AADSTS900144 — the loopback flow still opens the
/// authorize URL in the browser, so this matters for it too.)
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

/// Open a URL in the system browser (`xdg-open` / `open` /
/// `rundll32 url.dll,FileProtocolHandler`), without a shell. The
/// caller still returns the URL when this fails so the user can
/// open it manually. `STRATUS_NO_BROWSER=1` skips the open (used
/// by tests).
pub fn open_url_in_browser(url: &str) -> Result<()> {
    if std::env::var("STRATUS_NO_BROWSER").as_deref() == Ok("1") {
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
        let dir = std::env::temp_dir().join(format!("stratus-accounts-test-{}", Uuid::new_v4()));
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
    fn browser_open_command_keeps_url_intact() {
        // The loopback authorize URL is full of `&` parameters:
        // it must reach the browser as one argument, or
        // Microsoft only sees `client_id` (AADSTS900144).
        let url = "https://login.microsoftonline.com/consumers/oauth2/v2.0/authorize?client_id=3f7878b8-0689-4b1e-89b4-44e468963294&response_type=code&redirect_uri=http://localhost:54321&scope=XboxLive.signin+offline_access&code_challenge=abc&state=xyz";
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
    fn newer_schema_accounts_file_is_backed_up() {
        let dir = std::env::temp_dir().join(format!("stratus-accounts-test-{}", Uuid::new_v4()));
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

    /// One saved account, as the file on disk carries it.
    fn one_account_file(id: Uuid) -> String {
        format!(
            r#"{{
                "schema_version": 1,
                "default_account_id": "{id}",
                "accounts": [{{
                    "id": "{id}",
                    "minecraft_uuid": "500cd198-a45b-4ae3-be18-7ced5112d6d0",
                    "minecraft_name": "AlexbavGamer",
                    "account_type": "microsoft",
                    "status": "active",
                    "created_at": "2026-12-06T15:46:17.990085100Z",
                    "updated_at": "2026-12-06T15:46:17.990085100Z"
                }}]
            }}"#
        )
    }

    #[tokio::test]
    async fn remove_account_deletes_token_and_record() {
        let dir = std::env::temp_dir().join(format!("stratus-accounts-test-{}", Uuid::new_v4()));
        let id = Uuid::parse_str("11111111-1111-4111-8111-111111111111").unwrap();
        write_accounts_file(&dir, &one_account_file(id));
        let store = Arc::new(MemoryTokenStore::new());
        store.set_refresh_token(&id, "refresh-token").unwrap();
        let manager = AccountManager::new(&dir, store.clone() as Arc<dyn TokenStore>);
        manager.remove_account(id).await.unwrap();
        assert!(manager.list_accounts().await.is_empty());
        assert!(manager.default_account().await.is_none());
        assert_eq!(store.get_refresh_token(&id).unwrap(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Regression: the old `remove_account` deleted the keyring
    /// token BEFORE writing the file, so a failed write left the
    /// account listed but tokenless — renew then failed with
    /// `RefreshTokenMissing` and only a fresh sign-in repaired
    /// it. The record must now be persisted first: a failed
    /// write leaves the token (and the account) untouched.
    #[tokio::test]
    async fn remove_account_keeps_token_when_file_write_fails() {
        let dir = std::env::temp_dir().join(format!("stratus-accounts-test-{}", Uuid::new_v4()));
        let id = Uuid::parse_str("22222222-2222-4222-8222-222222222222").unwrap();
        write_accounts_file(&dir, &one_account_file(id));
        let store = Arc::new(MemoryTokenStore::new());
        store.set_refresh_token(&id, "refresh-token").unwrap();
        let manager = AccountManager::new(&dir, store.clone() as Arc<dyn TokenStore>);
        // Block the temp-file write: `write_accounts_file`
        // writes `accounts.json.tmp` then renames it, so a
        // directory at that path fails the write on every
        // platform (even as root, where read-only dirs do not).
        std::fs::create_dir(dir.join("accounts").join("accounts.json.tmp")).unwrap();
        let result = manager.remove_account(id).await;
        assert!(result.is_err(), "removal should fail: {result:?}");
        assert_eq!(
            store.get_refresh_token(&id).unwrap().as_deref(),
            Some("refresh-token"),
            "the token must survive a failed removal"
        );
        assert_eq!(manager.list_accounts().await.len(), 1);
        assert_eq!(manager.default_account().await.map(|a| a.id), Some(id));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn offline_name_validation() {
        // Valid: 3–16 chars, ASCII letters, digits, `_`.
        assert_eq!(validate_offline_name("Steve").unwrap(), "Steve");
        assert_eq!(validate_offline_name("  Alex_99  ").unwrap(), "Alex_99");
        assert_eq!(validate_offline_name("a_b").unwrap(), "a_b");
        assert_eq!(
            validate_offline_name("1234567890123456").unwrap(),
            "1234567890123456"
        );
        // Invalid: empty, too short, too long, space, dash,
        // non-ASCII.
        for bad in [
            "",
            "  ",
            "ab",
            "12345678901234567",
            "a b",
            "a-b",
            "João",
            "a.b",
        ] {
            assert!(
                validate_offline_name(bad).is_err(),
                "name {bad:?} must be rejected"
            );
        }
    }

    /// The standard offline UUID, pinned: MD5 of
    /// `OfflinePlayer:Steve` with the version (3) and variant
    /// bits set — the same construction the vanilla server uses.
    #[test]
    fn offline_uuid_matches_the_standard() {
        let account = Account::new_offline("Steve".to_string());
        assert_eq!(
            account.minecraft_uuid,
            Uuid::parse_str("5627dd98-e6be-3c21-b8a8-e92344183641").unwrap()
        );
        assert_eq!(account.minecraft_uuid, launch_engine::offline_uuid("Steve"));
        assert_ne!(
            account.minecraft_uuid,
            launch_engine::offline_uuid("SomeoneElse")
        );
    }

    fn fresh_manager(dir: &Path) -> AccountManager {
        AccountManager::new(
            dir,
            Arc::new(MemoryTokenStore::new()) as Arc<dyn TokenStore>,
        )
    }

    fn temp_dir() -> PathBuf {
        std::env::temp_dir().join(format!("stratus-offline-test-{}", Uuid::new_v4()))
    }

    #[tokio::test]
    async fn add_offline_account_creates_record_without_token() {
        let dir = temp_dir();
        let store = Arc::new(MemoryTokenStore::new());
        let manager = AccountManager::new(&dir, store.clone() as Arc<dyn TokenStore>);
        let account = manager.add_offline_account("Steve_99").await.unwrap();
        assert_eq!(account.account_type, "offline");
        assert!(account.is_offline());
        assert_eq!(account.minecraft_name, "Steve_99");
        assert_eq!(
            account.minecraft_uuid,
            launch_engine::offline_uuid("Steve_99")
        );
        assert_eq!(account.skin_url, None);
        assert_eq!(account.status, AccountStatus::Active);
        assert_eq!(account.last_refreshed_at, None);
        // First account becomes the default.
        assert_eq!(
            manager.default_account().await.map(|a| a.id),
            Some(account.id)
        );
        // No token was stored anywhere.
        assert_eq!(store.get_refresh_token(&account.id).unwrap(), None);
        // The file on disk carries the offline record.
        let text = std::fs::read_to_string(manager.accounts_file_path()).unwrap();
        assert!(text.contains("\"offline\""), "file: {text}");
        assert!(text.contains("Steve_99"), "file: {text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn add_offline_account_rejects_duplicate_names() {
        let dir = temp_dir();
        let manager = fresh_manager(&dir);
        manager.add_offline_account("Steve").await.unwrap();
        // Same name again, and the same name in another case,
        // both map to the same offline player.
        assert!(manager.add_offline_account("Steve").await.is_err());
        assert!(manager.add_offline_account("steve").await.is_err());
        assert!(manager.add_offline_account("STEVE").await.is_err());
        // A different name is fine.
        assert!(manager.add_offline_account("Alex").await.is_ok());
        assert_eq!(manager.list_accounts().await.len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn offline_account_persists_and_reloads() {
        let dir = temp_dir();
        let created = fresh_manager(&dir)
            .add_offline_account("Steve")
            .await
            .unwrap();
        // A new manager on the same directory reloads the record.
        let reloaded = fresh_manager(&dir);
        let accounts = reloaded.list_accounts().await;
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0], created);
        assert_eq!(
            reloaded.default_account().await.map(|a| a.id),
            Some(created.id)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn offline_session_uses_name_uuid_and_token_zero() {
        let dir = temp_dir();
        let manager = fresh_manager(&dir);
        let account = manager.add_offline_account("Steve").await.unwrap();
        let session = manager.default_session().await.unwrap().unwrap();
        assert_eq!(session.player_name, "Steve");
        assert_eq!(
            session.uuid,
            Uuid::parse_str("5627dd98-e6be-3c21-b8a8-e92344183641").unwrap()
        );
        assert_eq!(session.access_token, "0");
        assert_eq!(session.user_type, "legacy");
        // Same through the per-account path.
        let direct = manager.session_for_account(account.id).await.unwrap();
        assert_eq!(direct, session);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn refresh_account_ignores_offline() {
        let dir = temp_dir();
        let manager = fresh_manager(&dir);
        let account = manager.add_offline_account("Steve").await.unwrap();
        // No token exists for the account, yet the refresh
        // succeeds and leaves the record untouched (never
        // `refresh_failed`).
        let refreshed = manager.refresh_account(account.id).await.unwrap();
        assert_eq!(refreshed, account);
        assert_eq!(refreshed.status, AccountStatus::Active);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn remove_offline_account_works() {
        let dir = temp_dir();
        let manager = fresh_manager(&dir);
        let offline = manager.add_offline_account("Steve").await.unwrap();
        let other = manager.add_offline_account("Alex").await.unwrap();
        manager.remove_account(offline.id).await.unwrap();
        assert_eq!(manager.list_accounts().await.len(), 1);
        // The default moved to the remaining account.
        assert_eq!(
            manager.default_account().await.map(|a| a.id),
            Some(other.id)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
