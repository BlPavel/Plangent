//! Domain-independent database primitives shared by the Rust domain modules.
//!
//! The module defines the common error contract (`DbError`, `DbResult`) and
//! hosts one submodule per concrete driver. `db::sqlite` is the only driver
//! today; a future `db::postgres` can be added next to it without changing the
//! error contract or the domain crates. No domain SQL or migrations live here.

pub mod sqlite;

/// Errors produced by the platform database layer.
#[derive(Debug, thiserror::Error)]
pub enum DbError {
    /// Failed to open the database or apply its base settings.
    #[error("failed to open database {target}: {message}")]
    Open {
        /// Path (or `:memory:`) the caller tried to open.
        target: String,
        /// Driver-level failure description.
        message: String,
    },
    /// A query or transaction failed on an open connection.
    #[error("database query failed: {message}")]
    Query {
        /// Driver-level failure description.
        message: String,
    },
    /// The connection was already closed by `close()`.
    #[error("database connection is closed")]
    Closed,
}

/// Result alias used by every platform database operation.
pub type DbResult<T> = Result<T, DbError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_error_display_contains_target_and_message() {
        let error = DbError::Open {
            target: "/tmp/plangent.db".to_string(),
            message: "unable to open database file".to_string(),
        };
        let text = error.to_string();
        assert!(text.contains("/tmp/plangent.db"), "text: {text}");
        assert!(
            text.contains("unable to open database file"),
            "text: {text}"
        );
    }

    #[test]
    fn query_error_display_contains_message() {
        let error = DbError::Query {
            message: "no such table: items".to_string(),
        };
        assert!(error.to_string().contains("no such table: items"));
    }

    #[test]
    fn closed_error_display_mentions_closed_connection() {
        assert!(DbError::Closed.to_string().contains("closed"));
    }

    #[test]
    fn db_result_alias_carries_db_error() {
        let value: DbResult<u8> = Err(DbError::Closed);
        assert!(matches!(value, Err(DbError::Closed)));
        let value: DbResult<u8> = Ok(7);
        assert!(matches!(value, Ok(7)));
    }
}
