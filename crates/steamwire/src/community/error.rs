use crate::EResult;

/// Errors of the web side.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// A call over the Steam client connection failed.
    #[error(transparent)]
    Client(#[from] crate::Error),
    /// The HTTP request failed.
    #[error("HTTP: {0}")]
    Http(#[from] reqwest::Error),
    /// Steam answered with an HTTP error status.
    #[error("HTTP status {0}")]
    HttpStatus(u16),
    /// Steam redirected somewhere the session doesn't follow: another
    /// method than GET, a host other than Steam's websites, or too many
    /// hops. `location` is the target without its query.
    #[error("HTTP status {status}: redirected to {location}")]
    Redirected {
        /// The redirect's status.
        status: u16,
        /// Where it pointed: scheme, host and path.
        location: String,
    },
    /// Steam redirected to its login page or rejected the session's cookies:
    /// the access token was revoked or has expired.
    #[error("the web session is no longer logged in")]
    SessionExpired,
    /// Steam reported a failure, with its message when it gave one.
    #[error("Steam: {result:?}{}", message.as_deref().map(|m| format!(": {m}")).unwrap_or_default())]
    Steam {
        /// The result (`Fail` when Steam gave only a message).
        result: EResult,
        /// Steam's message, if any.
        message: Option<String>,
    },
    /// The answer was not what Steam sends.
    #[error("unexpected response: {0}")]
    InvalidResponse(String),
    /// An argument can't be used, such as a malformed trade link.
    #[error("invalid input: {0}")]
    InvalidInput(String),
    /// The activation code sent by SMS or email was wrong.
    #[error("the activation code is incorrect")]
    ActivationCodeMismatch,
    /// Steam kept rejecting the authenticator codes while finalizing: the
    /// clock is probably wrong.
    #[error("Steam did not accept the authenticator's codes")]
    CodesRejected,
    /// The revocation code was wrong.
    #[error("incorrect revocation code ({attempts_remaining} attempts remaining)")]
    IncorrectRevocationCode {
        /// Wrong codes Steam still accepts before it locks the account.
        attempts_remaining: u32,
    },
    /// A purchase was stopped before anything was charged; the reason says
    /// why.
    #[error("purchase refused: {0}")]
    PurchaseRefused(String),
    /// The purchase was sent, but how it ended could not be read.
    /// [`Store::purchase_status`](super::Store::purchase_status) with the
    /// quote's transaction ID, or the account's purchase history, tells
    /// before trying again.
    #[error("the purchase was sent but its outcome is unknown: {0}")]
    PurchaseUnconfirmed(String),
    /// A trade offer was sent or accepted, but no answer came back (the
    /// connection dropped or timed out after sending, Steam answered with an
    /// error page, or the answer couldn't be read), so it may have gone
    /// through. Before trying again, look: a sent offer with
    /// [`TradeOffers::find_sent`](super::TradeOffers::find_sent), an
    /// accepted one with [`TradeOffers::get`](super::TradeOffers::get).
    #[error("the trade offer was sent but its outcome is unknown: {0}")]
    OfferUnconfirmed(String),
    /// Steam is limiting the account's or the address's requests (HTTP 429
    /// or `RateLimitExceeded`): wait before sending more, `retry_after` if
    /// Steam said how long.
    #[error("rate limited by Steam{}", retry_after.map(|d| format!(" (retry after {} s)", d.as_secs())).unwrap_or_default())]
    RateLimited {
        /// Steam's `Retry-After`, if it sent one.
        retry_after: Option<std::time::Duration>,
    },
    /// The mobile confirmation that was waited for didn't show up: no
    /// confirmation of the trade offer `offer_id` among the pending ones.
    /// The offer may need none (an offer between friends, or one already
    /// confirmed), or the authenticator's `identity_secret` belongs to
    /// another account.
    #[error("no mobile confirmation for trade offer {offer_id}")]
    ConfirmationMissing {
        /// The offer.
        offer_id: u64,
    },
    /// Reading or writing a file failed.
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl Error {
    /// The `EResult` behind the error, if there is one.
    pub fn result(&self) -> Option<EResult> {
        match self {
            Self::Client(e) => e.result(),
            Self::Steam { result, .. } => Some(*result),
            Self::RateLimited { .. } => Some(EResult::RateLimitExceeded),
            _ => None,
        }
    }

    pub(crate) fn steam(result: EResult) -> Self {
        Self::steam_message(result, None)
    }

    /// A failure Steam reported; rate limiting becomes [`Self::RateLimited`].
    pub(crate) fn steam_message(result: EResult, message: Option<String>) -> Self {
        if result == EResult::RateLimitExceeded {
            Self::RateLimited { retry_after: None }
        } else {
            Self::Steam { result, message }
        }
    }

    pub(crate) fn invalid(what: impl std::fmt::Display) -> Self {
        Self::InvalidResponse(what.to_string())
    }
}

/// The result type of this crate.
pub type Result<T, E = Error> = std::result::Result<T, E>;
