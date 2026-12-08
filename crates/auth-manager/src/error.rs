//! Errors for the auth flow. No variant ever carries a token,
//! an authorization code or a PKCE verifier — messages are safe
//! to show in the UI and to log.
//!
//! The messages are in pt-BR: the Accounts screen shows them to
//! the user verbatim (`invokeErrorMessage`). Technical detail
//! quoted from a server answer (e.g. Microsoft's
//! `error_description`) stays in the server's own language.

use thiserror::Error;
use uuid::Uuid;

use crate::config::MINECRAFT_API_APPROVAL_URL;

/// Errors from Microsoft / Xbox / Minecraft authentication.
#[derive(Debug, Error)]
pub enum AuthError {
    #[error("erro de HTTP ao falar com o serviço de autenticação: {0}")]
    Http(String),

    #[error("o serviço de autenticação respondeu num formato inesperado: {0}")]
    InvalidResponse(String),

    #[error("a Microsoft recusou a solicitação de token: {0}")]
    TokenExchange(String),

    #[error("o Xbox Live recusou o login: {0}")]
    Xbox(String),

    #[error(
        "minecraft_not_approved: o app Stratus Launcher ainda não foi aprovado pela Microsoft/Mojang para a API do Minecraft, então api.minecraftservices.com respondeu 403. Isso não é um erro do launcher: solicite a aprovação em {MINECRAFT_API_APPROVAL_URL} e tente de novo depois que ela for concedida."
    )]
    MinecraftNotApproved,

    #[error(
        "esta conta Microsoft não possui Minecraft: Java Edition (o endpoint de perfil do Minecraft respondeu 404)"
    )]
    NoMinecraftGame,

    #[error("nenhum login em andamento; comece o login primeiro")]
    NoPendingLogin,

    #[error(
        "o login expirou (o código de autorização só vale por alguns minutos); comece o login de novo"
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

    #[error("o código de autorização ou a URL de retorno é inválido: {0}")]
    InvalidCode(String),

    #[error("o armazenamento seguro do sistema (keyring) está indisponível: {0}")]
    SecureStorage(String),

    #[error("não foi possível ler ou escrever o arquivo de contas: {0}")]
    Storage(String),

    #[error("conta não encontrada: {0}")]
    AccountNotFound(Uuid),

    #[error("o login salvo desta conta sumiu ou é inválido; entre de novo")]
    RefreshTokenMissing,

    #[error(
        "o login renovado pertence a outra conta do Minecraft ({0}); recusando substituir a conta salva — entre de novo com a conta certa"
    )]
    AccountMismatch(Uuid),

    #[error("não foi possível renovar o login da Microsoft: {0}")]
    RefreshFailed(String),

    #[error("nome de jogador offline inválido: {0}")]
    InvalidOfflineName(String),

    #[error("já existe uma conta offline com o nome {0}")]
    OfflineNameTaken(String),

    #[error("não foi possível abrir o navegador: {0}")]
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
