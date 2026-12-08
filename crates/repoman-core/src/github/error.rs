//! GitHub client errors.

use chrono::{DateTime, Utc};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GitHubError {
    #[error("unauthorized: token missing, invalid or expired")]
    Unauthorized,
    #[error("not found")]
    NotFound,
    #[error("rate limited until {reset_at}")]
    RateLimited { reset_at: DateTime<Utc> },
    #[error("diff too large")]
    DiffTooLarge,
    #[error("GitHub returned {status}: {message}")]
    Http { status: u16, message: String },
    #[error("transport error: {0}")]
    Transport(String),
    #[error("could not decode response: {0}")]
    Decode(String),
}
