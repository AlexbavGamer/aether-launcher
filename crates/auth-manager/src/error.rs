//! Errors for the auth flow. No variant ever carries a token,
//! an authorization code or a PKCE verifier — messages are safe
//! to show in the UI and to log.

use thiserror::Error;
use uuid::Uuid;

use crate::config::MINECRAFT_API_APPROVAL_URL;

/// Errors from Microsoft / Xbox / Minecraft authentication.
#[derive(Debug, Error)]
pub enum AuthError {
    #[error("HTTP error talking to the auth service: {0}")]
    Http(String),

    #[error("the auth service answered in an unexpected format: {0}")]
    InvalidResponse(String),

    #[error("Microsoft refused the token request: {0}")]
    TokenExchange(String),

    #[error("Xbox Live refused the sign-in: {0}")]
    Xbox(String),

    #[error(
        "minecraft_not_approved: o app Stratus Launcher ainda não foi aprovado pela Microsoft/Mojang para a API do Minecraft, então api.minecraftservices.com respondeu 403. Isso não é um erro do launcher: solicite a aprovação em {MINECRAFT_API_APPROVAL_URL} e tente de novo depois que ela for concedida."
    )]
    MinecraftNotApproved,

    #[error(
        "this Microsoft account does not own Minecraft: Java Edition (the Minecraft profile endpoint answered 404)"
    )]
    NoMinecraftGame,

    #[error("no login is in progress; start the login first")]
    NoPendingLogin,

    #[error(
        "the login expired (the authorization code is only valid for a few minutes); start the login again"
    )]
    LoginExpired,

    #[error(
        "o login expirou: o navegador não retornou em 10 minutos; clique em “Adicionar conta Microsoft” de novo"
    )]
    LoginTimedOut,

    #[error("o login foi cancelado")]
    LoginCancelled,

    #[error(
        "o código expirou antes de ser autorizado no microsoft.com/link; clique em “Entrar com código” de novo"
    )]
    DeviceCodeExpired,

    #[error(
        "a autorização foi negada no microsoft.com/link; clique em “Entrar com código” de novo se foi engano"
    )]
    DeviceCodeDenied,

    #[error("the authorization code or redirect URL is invalid: {0}")]
    InvalidCode(String),

    #[error("secure storage (OS keyring) is unavailable: {0}")]
    SecureStorage(String),

    #[error("could not read or write the accounts file: {0}")]
    Storage(String),

    #[error("account not found: {0}")]
    AccountNotFound(Uuid),

    #[error("the saved sign-in for this account is gone or invalid; sign in again")]
    RefreshTokenMissing,

    #[error(
        "the renewed sign-in belongs to a different Minecraft account ({0}); refusing to replace the saved account — sign in again with the right account"
    )]
    AccountMismatch(Uuid),

    #[error("the Microsoft sign-in could not be renewed: {0}")]
    RefreshFailed(String),

    #[error("could not open the browser: {0}")]
    OpenBrowser(String),
}

pub type Result<T> = std::result::Result<T, AuthError>;

impl From<reqwest::Error> for AuthError {
    fn from(err: reqwest::Error) -> Self {
        Self::Http(err.to_string())
    }
}

impl From<serde_json::Error> for AuthError {
    fn from(err: serde_json::Error) -> Self {
        Self::InvalidResponse(err.to_string())
    }
}

impl From<std::io::Error> for AuthError {
    fn from(err: std::io::Error) -> Self {
        Self::Storage(err.to_string())
    }
}
