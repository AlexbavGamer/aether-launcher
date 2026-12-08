//! Where refresh tokens live.
//!
//! The only production implementation is [`KeyringTokenStore`]:
//! the OS secure storage (Windows Credential Manager, macOS
//! Keychain, Linux Secret Service via the `keyring` crate).
//! Refresh tokens are never written to the accounts file, the
//! SQLite database, logs or diagnostics. [`MemoryTokenStore`] is
//! for tests only — it keeps tokens in memory and forgets them
//! when the process ends.

use std::collections::HashMap;
use std::sync::Mutex;

use uuid::Uuid;

use crate::config::KEYRING_SERVICE;
use crate::error::{AuthError, Result};

/// Storage for Microsoft refresh tokens, keyed by account id.
pub trait TokenStore: Send + Sync {
    fn get_refresh_token(&self, account_id: &Uuid) -> Result<Option<String>>;
    fn set_refresh_token(&self, account_id: &Uuid, refresh_token: &str) -> Result<()>;
    fn delete_refresh_token(&self, account_id: &Uuid) -> Result<()>;
}

fn keyring_entry(account_id: &Uuid) -> Result<keyring::Entry> {
    keyring::Entry::new(
        KEYRING_SERVICE,
        &format!("microsoft-refresh-token:{account_id}"),
    )
    .map_err(|e| {
        AuthError::SecureStorage(format!("não foi possível abrir o keyring do sistema: {e}"))
    })
}

/// OS secure storage (production). On Linux this needs a Secret
/// Service (e.g. GNOME Keyring / KWallet) on the session D-Bus;
/// without one every call fails with [`AuthError::SecureStorage`]
/// and the login reports that honestly instead of falling back
/// to a plaintext file.
#[derive(Debug, Default)]
pub struct KeyringTokenStore;

impl TokenStore for KeyringTokenStore {
    fn get_refresh_token(&self, account_id: &Uuid) -> Result<Option<String>> {
        let entry = keyring_entry(account_id)?;
        match entry.get_password() {
            Ok(password) => Ok(Some(password)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(err) => Err(AuthError::SecureStorage(format!(
                "não foi possível ler o refresh token do keyring do sistema: {err}"
            ))),
        }
    }

    fn set_refresh_token(&self, account_id: &Uuid, refresh_token: &str) -> Result<()> {
        let entry = keyring_entry(account_id)?;
        entry.set_password(refresh_token).map_err(|e| {
            AuthError::SecureStorage(format!(
                "não foi possível salvar o refresh token no keyring do sistema: {e}"
            ))
        })
    }

    fn delete_refresh_token(&self, account_id: &Uuid) -> Result<()> {
        let entry = keyring_entry(account_id)?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(err) => Err(AuthError::SecureStorage(format!(
                "não foi possível remover o refresh token do keyring do sistema: {err}"
            ))),
        }
    }
}

/// In-memory token storage. Tests only: nothing is persisted.
#[derive(Debug, Default)]
pub struct MemoryTokenStore {
    tokens: Mutex<HashMap<Uuid, String>>,
}

impl MemoryTokenStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl TokenStore for MemoryTokenStore {
    fn get_refresh_token(&self, account_id: &Uuid) -> Result<Option<String>> {
        Ok(self
            .tokens
            .lock()
            .map_err(|e| {
                AuthError::Storage(format!("o bloqueio do token store está envenenado: {e}"))
            })?
            .get(account_id)
            .cloned())
    }

    fn set_refresh_token(&self, account_id: &Uuid, refresh_token: &str) -> Result<()> {
        self.tokens
            .lock()
            .map_err(|e| {
                AuthError::Storage(format!("o bloqueio do token store está envenenado: {e}"))
            })?
            .insert(*account_id, refresh_token.to_string());
        Ok(())
    }

    fn delete_refresh_token(&self, account_id: &Uuid) -> Result<()> {
        self.tokens
            .lock()
            .map_err(|e| {
                AuthError::Storage(format!("o bloqueio do token store está envenenado: {e}"))
            })?
            .remove(account_id);
        Ok(())
    }
}
