use super::FileIssue;
use std::io::{self, ErrorKind};

/// File operation outcome with an optional diagnostic code.
pub type FileResult<T> = Result<T, FileError>;

/// Only the category is safe to persist. The message is for this tool call only.
#[derive(Debug)]
pub struct FileError {
    /// Stable category suitable for a timeline.
    pub issue: Option<FileIssue>,
    /// Transient diagnostic for this operation.
    pub message: String,
}

impl FileError {
    /// Attach a safe category to a detailed message.
    pub fn new(issue: FileIssue, message: impl Into<String>) -> Self {
        Self {
            issue: Some(issue),
            message: message.into(),
        }
    }
}

impl From<String> for FileError {
    fn from(message: String) -> Self {
        Self {
            issue: None,
            message,
        }
    }
}

impl From<&str> for FileError {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

impl From<io::Error> for FileError {
    fn from(error: io::Error) -> Self {
        let issue = match error.kind() {
            ErrorKind::AlreadyExists => FileIssue::AlreadyExists,
            ErrorKind::NotFound => FileIssue::NotFound,
            ErrorKind::PermissionDenied => FileIssue::PermissionDenied,
            ErrorKind::InvalidInput => FileIssue::InvalidPath,
            _ => return error.to_string().into(),
        };
        Self::new(issue, error.to_string())
    }
}
