//! Typed errors of the files module.

use plangent_utils::paths::PathError;
use thiserror::Error;

pub type FilesResult<T> = Result<T, FilesError>;

/// Errors returned by filesystem operations inside a working tree.
#[derive(Debug, Error)]
pub enum FilesError {
    /// Path validation failed (HTTP 400).
    #[error("{message}")]
    InvalidPath { message: String },

    /// Invalid request, regex, mask or call parameters (HTTP 400).
    #[error("{message}")]
    InvalidInput { message: String },

    /// A regular file was expected, but the path is a directory or a special file (HTTP 400).
    #[error("Not a regular file")]
    NotAFile,

    /// Reading a directory or file is not allowed (HTTP 403).
    #[error("{message}")]
    PermissionDenied { message: String },

    /// A file or directory was not found (HTTP 404).
    #[error("{message}")]
    NotFound { message: String },

    /// The file exceeds the allowed size limit (HTTP 413).
    #[error("File too large")]
    TooLarge { size: u64 },

    /// The operation was cancelled through [`crate::contract::FilesContext`] (HTTP 499).
    #[error("Operation cancelled")]
    Cancelled,

    /// Other input/output or operating system failure (HTTP 500).
    #[error("{message}")]
    Io { message: String },
}

impl From<PathError> for FilesError {
    fn from(error: PathError) -> Self {
        match error {
            PathError::InvalidPath { message } => Self::InvalidPath { message },
            PathError::NotFound { message } => Self::NotFound { message },
            PathError::PermissionDenied { message } => Self::PermissionDenied { message },
            PathError::Io { message } => Self::Io { message },
        }
    }
}

impl FilesError {
    /// Whether an input/output error means access to the file or directory was denied.
    pub(crate) fn is_access_denied(error: &std::io::Error) -> bool {
        if error.kind() == std::io::ErrorKind::PermissionDenied {
            return true;
        }
        #[cfg(windows)]
        {
            // ERROR_SHARING_VIOLATION: another process holds the file without sharing.
            if error.raw_os_error() == Some(32) {
                return true;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_path_errors_to_files_errors() {
        let invalid = FilesError::from(PathError::InvalidPath {
            message: "Path outside project".to_owned(),
        });
        assert!(
            matches!(invalid, FilesError::InvalidPath { ref message } if message == "Path outside project")
        );

        let not_found = FilesError::from(PathError::NotFound {
            message: "Project root not found".to_owned(),
        });
        assert!(
            matches!(not_found, FilesError::NotFound { ref message } if message == "Project root not found")
        );

        let io = FilesError::from(PathError::Io {
            message: "disk error".to_owned(),
        });
        assert!(matches!(io, FilesError::Io { ref message } if message == "disk error"));

        let denied = FilesError::from(PathError::PermissionDenied {
            message: "access denied".to_owned(),
        });
        assert!(
            matches!(denied, FilesError::PermissionDenied { ref message } if message == "access denied")
        );
    }

    #[test]
    fn displays_errors_with_contract_messages() {
        assert_eq!(
            FilesError::InvalidPath {
                message: "Invalid code path".to_owned(),
            }
            .to_string(),
            "Invalid code path"
        );
        assert_eq!(
            FilesError::InvalidInput {
                message: "Invalid regular expression".to_owned(),
            }
            .to_string(),
            "Invalid regular expression"
        );
        assert_eq!(FilesError::NotAFile.to_string(), "Not a regular file");
        assert_eq!(
            FilesError::PermissionDenied {
                message: "access denied".to_owned(),
            }
            .to_string(),
            "access denied"
        );
        assert_eq!(
            FilesError::NotFound {
                message: "File not found".to_owned(),
            }
            .to_string(),
            "File not found"
        );
        assert_eq!(
            FilesError::TooLarge { size: 2048 }.to_string(),
            "File too large"
        );
        assert_eq!(FilesError::Cancelled.to_string(), "Operation cancelled");
        assert_eq!(
            FilesError::Io {
                message: "input/output error".to_owned(),
            }
            .to_string(),
            "input/output error"
        );
    }
}
