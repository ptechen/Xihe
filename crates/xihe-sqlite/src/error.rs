//! Errors shared by all SQLite repositories.
use std::fmt;

/// Storage errors, without exposing driver types or bound values.
#[derive(Debug)]
pub enum Error {
    /// The configured storage limit would be exceeded.
    Capacity,
    /// The lookup had no matching record.
    NotFound,
    /// Another writer holds the lock or the request queue is full.
    Busy,
    /// A database constraint failed.
    Conflict,
    /// Write requested on a read-only database.
    ReadOnly,
    /// Invalid input or invalid transaction state.
    InvalidQuery,
    /// Unsupported schema or migration checksum mismatch.
    Schema,
    /// Damaged database or failed consistency check.
    Corrupt,
    /// Operating system error opening or accessing a file.
    Io(String),
    /// Invalid encoded value.
    Decode(String),
    /// The connection or worker shut down.
    Closed,
    /// Driver diagnostic for other statement failures.
    Database(String),
}

/// Result of a storage operation.
pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Capacity => "storage capacity exceeded",
            Self::NotFound => "record not found",
            Self::Busy => "database is locked or busy",
            Self::Conflict => "database constraint failed",
            Self::ReadOnly => "read-only database",
            Self::InvalidQuery => "invalid storage request",
            Self::Schema => "incompatible SQLite schema",
            Self::Corrupt => "corrupt SQLite database",
            Self::Closed => "database worker stopped",
            Self::Decode(msg) | Self::Io(msg) | Self::Database(msg) => msg,
        })
    }
}

impl std::error::Error for Error {}

impl From<sqlx::Error> for Error {
    fn from(error: sqlx::Error) -> Self {
        use sqlx::Error as Driver;
        match error {
            Driver::RowNotFound => Self::NotFound,
            Driver::Io(e) => Self::Io(e.to_string()),
            // RAISE(ABORT/FAIL) supplies a domain-specific diagnostic.
            Driver::Database(e) if e.code().as_deref() == Some("1811") => {
                Self::Database(e.message().to_owned())
            }
            Driver::Database(e) => match e
                .code()
                .and_then(|s| s.parse::<u32>().ok())
                .map(|c| c & 255)
            {
                Some(5 | 6) => Self::Busy,
                Some(8) => Self::ReadOnly,
                Some(10 | 14) => Self::Io(e.to_string()),
                Some(11 | 26) => Self::Corrupt,
                Some(19) => Self::Conflict,
                _ => Self::Database(e.to_string()),
            },
            Driver::Decode(_) | Driver::ColumnDecode { .. } => Self::Decode(error.to_string()),
            _ => Self::Database(error.to_string()),
        }
    }
}

/// Turn a missing row into an optional result, preserving all other errors.
pub trait OptionalExtension<T> {
    /// Return `None` only when no row matched.
    fn optional(self) -> Result<Option<T>>;
}

impl<T> OptionalExtension<T> for Result<T> {
    fn optional(self) -> Result<Option<T>> {
        match self {
            Err(Error::NotFound) => Ok(None),
            other => other.map(Some),
        }
    }
}

impl From<Error> for String {
    fn from(error: Error) -> Self {
        error.to_string()
    }
}
