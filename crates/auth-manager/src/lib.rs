//! Microsoft account authentication for Stratus Launcher (Phase 4).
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
//! **Redirect URI (OAuth loopback).** The app is registered with
//! the loopback redirect `http://localhost` (Mobile and desktop
//! applications platform; Entra accepts any ephemeral port for a
//! loopback redirect — see `AUTH_MICROSOFT.md` in the project
//! root). Each login attempt binds a temporary HTTP server on
//! `127.0.0.1` with a free port ([`loopback::LoopbackLogin`]),
//! opens the authorization URL (with
//! `redirect_uri=http://localhost:<porta>`) in the **system
//! browser**, and the server receives the `?code=...&state=...`
//! callback directly — no copy/paste step. The exact same
//! redirect URI is sent again when the code is exchanged, or
//! Microsoft refuses the exchange. The PKCE verifier and the
//! `state` are kept in memory only for the pending login and are
//! verified when the callback arrives; a callback with a wrong
//! `state` is ignored. The old native-client redirect
//! (`https://login.microsoftonline.com/common/oauth2/nativeclient`)
//! stays registered in Entra for older launcher versions, but
//! this codebase no longer sends it.
//!
//! **Device-code alternative.** [`device_code::DeviceCodeLogin`]
//! is the second way in: the launcher asks Microsoft for a
//! device code, shows the short `user_code` (with a link to
//! `microsoft.com/link`), and polls the token endpoint until the
//! user types the code in another device. No redirect URI, no
//! PKCE — it works where a local HTTP server cannot listen.
//! After Microsoft returns tokens, the SAME chain runs
//! (Xbox Live -> XSTS -> Minecraft Services -> profile).
//! The loopback flow stays the primary login; the device code
//! is the fallback for when loopback fails.
//!
//! **Approval.** New apps need Microsoft/Mojang approval for the
//! Minecraft API (`https://aka.ms/mce-reviewappid`). Until it is
//! granted, `api.minecraftservices.com` answers **403** — that is
//! surfaced as [`AuthError::MinecraftNotApproved`], not as a
//! launcher bug, and the Accounts screen shows the honest
//! "aguardando aprovação" state.

pub mod accounts;
pub mod config;
pub mod device_code;
pub mod error;
pub mod flow;
pub mod loopback;
pub mod models;
pub mod pkce;
pub mod store;

pub use accounts::{AccountManager, LoginStart, open_url_in_browser};
pub use config::{AuthConfig, DEFAULT_MICROSOFT_CLIENT_ID, LOOPBACK_REDIRECT_BASE, REDIRECT_URI};
pub use device_code::DeviceCodeStart;
pub use error::AuthError;
pub use models::{Account, AccountStatus, MinecraftProfile};
pub use store::{KeyringTokenStore, MemoryTokenStore, TokenStore};
