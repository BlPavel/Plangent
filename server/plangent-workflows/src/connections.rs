//! Transactional connection deletion across integrations and projects.

use std::sync::Arc;

use plangent_integrations::Integrations;
use plangent_platform::db::sqlite::SqliteDatabase;
use plangent_platform::db::DbError;
use plangent_projects::Projects;

use crate::error::{WorkflowError, WorkflowResult};

/// Connection deletion coordinated with project references.
pub struct ConnectionWorkflows {
    db: SqliteDatabase,
    integrations: Arc<Integrations>,
    projects: Arc<Projects>,
}

impl ConnectionWorkflows {
    /// Builds the workflow over the shared database and L1 facades.
    pub fn new(
        db: SqliteDatabase,
        integrations: Arc<Integrations>,
        projects: Arc<Projects>,
    ) -> Self {
        Self {
            db,
            integrations,
            projects,
        }
    }

    /// In one `BEGIN IMMEDIATE` transaction checks that no project references
    /// the connection and deletes it. Returns `Conflict` (409) while used.
    pub fn delete_connection(&self, connection_id: &str) -> WorkflowResult<()> {
        let integrations = self.integrations.clone();
        let projects = self.projects.clone();
        let mut work_error: Option<WorkflowError> = None;
        let result = self.db.in_transaction(|tx| {
            let outcome = (|| -> WorkflowResult<()> {
                let in_use = projects.is_connection_in_use_in_tx(tx, connection_id)?;
                if in_use {
                    return Err(WorkflowError::conflict("Connection is used by a source"));
                }
                plangent_integrations::unchecked::delete_connection_in_tx(
                    &integrations,
                    tx,
                    connection_id,
                )?;
                Ok(())
            })();
            match outcome {
                Ok(()) => Ok(()),
                Err(error) => {
                    let message = error.to_string();
                    work_error = Some(error);
                    Err(DbError::Query { message })
                }
            }
        });
        match result {
            Ok(()) => Ok(()),
            Err(database_error) => Err(work_error.unwrap_or_else(|| database_error.into())),
        }
    }
}
