//! What can stop a sync operation. Each variant carries the sentence a person reads.

use crate::model::keychain::KeychainError;
use crate::sync::crypto::CryptoError;
use crate::sync::secrets::SecretError;
use crate::sync::state::StateError;

#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    /// Google no longer lets cdeck in (revoked, password change, six months unused).
    #[error(
        "Google no longer accepts cdeck's sign-in ({0}). Run `cdeck sync on` to sign in again."
    )]
    SignedOut(String),
    /// The vault was made again under another key and this machine still holds the old one.
    #[error(
        "The vault in Drive was made again, and this machine's key does not open it. Run `cdeck sync off`, then `cdeck sync on` to join the new one."
    )]
    WrongVaultKey,
    #[error(
        "This machine was removed on another one, so it no longer syncs and no other machine talks to it. `cdeck sync on` asks to join again."
    )]
    Removed,
    /// No answer came: this machine is offline or just awake, or the service (named) is down.
    #[error("{0} cannot be reached; sync tries again by itself")]
    Unreachable(&'static str),
    #[error("{0}")]
    Drive(String),
    #[error("{0}")]
    Local(String),
    #[error("Cancelled.")]
    Cancelled,
    #[error("Sync is off on this machine.")]
    Off,
    #[error("another sync is running; try again in a moment")]
    Busy,
    #[error("{}", .0.message)]
    Api(#[from] crate::model::api::ApiError),
    #[error(transparent)]
    Crypto(#[from] CryptoError),
    #[error(transparent)]
    Secret(#[from] SecretError),
    #[error(transparent)]
    Keychain(#[from] KeychainError),
    #[error(transparent)]
    State(#[from] StateError),
}

impl SyncError {
    #[must_use]
    pub fn local(message: impl Into<String>) -> Self {
        Self::Local(message.into())
    }

    #[must_use]
    pub const fn is_signed_out(&self) -> bool {
        matches!(self, Self::SignedOut(_))
    }

    /// Whether it usually passes by itself, so once is not worth telling anyone.
    #[must_use]
    pub const fn is_passing(&self) -> bool {
        matches!(self, Self::Unreachable(_) | Self::Busy)
    }

    /// A request that got no answer; why goes to the log, without the address it was sent to.
    pub fn unanswered(service: &'static str, error: reqwest::Error) -> Self {
        tracing::info!(service, error = ?error.without_url(), "no answer");
        Self::Unreachable(service)
    }
}

pub type Result<T> = std::result::Result<T, SyncError>;
