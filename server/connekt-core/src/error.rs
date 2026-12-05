use serde::{Deserialize, Serialize};
use std::time::Duration;
use thiserror::Error;

/// Standard protocol error codes defined in `docs/protocol.md`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    PeerOffline,
    Timeout,
    NoHandler,
    HandlerError,
    InvalidRequest,
    InternalError,
    StreamRejected,
    StreamCancelled,
}

impl ErrorCode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::PeerOffline => "PEER_OFFLINE",
            Self::Timeout => "TIMEOUT",
            Self::NoHandler => "NO_HANDLER",
            Self::HandlerError => "HANDLER_ERROR",
            Self::InvalidRequest => "INVALID_REQUEST",
            Self::InternalError => "INTERNAL_ERROR",
            Self::StreamRejected => "STREAM_REJECTED",
            Self::StreamCancelled => "STREAM_CANCELLED",
        }
    }
}

/// Core error type for `connekt-core`.
#[derive(Debug, Error)]
pub enum ConnektError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("Protocol error: {0}")]
    Protocol(String),

    #[error("ADB server error: {0}")]
    Adb(String),

    #[error("Peer '{0}' is offline")]
    PeerOffline(String),

    #[error("Request timed out after {0:?}")]
    Timeout(Duration),

    #[error("Remote error ({code:?}): {message}")]
    Remote { code: ErrorCode, message: String },

    #[error("Invalid argument: {0}")]
    InvalidArgument(String),

    #[error("Connection or hub closed")]
    Closed,
}

pub type Result<T> = std::result::Result<T, ConnektError>;
