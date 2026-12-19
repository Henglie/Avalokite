use thiserror::Error;

#[derive(Debug, Error)]
pub enum AvkError {
    #[error("not found: {0}")]
    NotFound(String),
    #[error("invalid argument: {0}")]
    InvalidArg(String),
    #[error("permission denied: {0}")]
    PermissionDenied(String),
    #[error("security guard blocked: {0}")]
    SecurityBlocked(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("unsupported on kernel/platform: {0}")]
    Unsupported(String),
    #[error("crypto error: {0}")]
    Crypto(String),
    #[error("archive error: {0}")]
    Archive(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("runtime error: {0}")]
    Runtime(String),
}

pub type Result<T> = std::result::Result<T, AvkError>;
