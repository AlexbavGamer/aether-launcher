//! Microsoft account authentication for Aether Launcher (Phase 4).
//!
//! The flow follows the public specs, implemented from scratch
//! (no PrismLauncher code): Authorization Code with PKCE against
//! Microsoft Entra (personal accounts only), then Xbox Live, then
//! XSTS, then Minecraft Services, then the Minecraft profile.
//!
//! ```text
//! Microsoft (consumers) --code+PKCE--> access + refresh token
//!   --access token--> Xbox Live (user.authenticate)
//!   --XBL token--> XSTS (xsts/authorize)
//!   --XSTS token + uhs--> api.minecraftservices.com/login_with_xbox
//!   --Minecraft token--> api.minecraftservices.com/minecraft/profile
//! ```
//!
//! **Tokens never touch the SQLite database, the account metadata
//! file, logs or diagnostics.** The Microsoft refresh token lives
//! only in the OS secure storage (Windows Credential Manager /
//! macOS Keychain / Linux Secret Service, via the `keyring` crate);
//! the Minecraft access token lives only in memory, in a cache
//! that expires with it. The account metadata file
//! (`<data-root>/accounts/accounts.json`) holds only public
//! profile data: name, UUID, skin URL and status.
//!
//! **Redirect URI.** The app is registered with the fixed native
//! redirect `https://login.microsoftonline.com/common/oauth2/nativeclient`
//! (see `AUTH_MICROSOFT.md` in the project root). That URI is not a
//! loopback address, so no local HTTP listener can receive the
//! code: the authorization URL is opened in the **system browser**,
//! Microsoft redirects the browser to the native-client page whose
//! URL carries `?code=...&state=...`, and the user pastes that
//! full URL back into the launcher ([`AccountManager::complete_login`]).
//! A bare code is not accepted: without the `state` there is
//! nothing to check against the pending login, so the CSRF check
//! would be skipped. The PKCE verifier and the `state` are kept in
//! memory only for the pending login and are verified when the URL
//! is pasted. This is the documented approach for this fixed
//! redirect; a loopback redirect would require re-registering the
//! app with a different redirect URI.
//!
//! **Approval.** New apps need Microsoft/Mojang approval for the
//! Minecraft API (`https://aka.ms/mce-reviewappid`). Until it is
//! granted, `api.minecraftservices.com` answers **403** — that is
//! surfaced as [`AuthError::MinecraftNotApproved`], not as a
//! launcher bug, and the Accounts screen shows the honest
//! "aguardando aprovação" state.

pub mod accounts;
pub mod config;
pub mod error;
pub mod flow;
pub mod models;
pub mod pkce;
pub mod store;

pub use accounts::{AccountManager, LoginStart};
pub use config::{AuthConfig, DEFAULT_MICROSOFT_CLIENT_ID, REDIRECT_URI};
pub use error::AuthError;
pub use models::{Account, AccountStatus, MinecraftProfile};
pub use store::{KeyringTokenStore, MemoryTokenStore, TokenStore};
