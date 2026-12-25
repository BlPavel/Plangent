//! Single-domain write primitives for Level 3 workflows.
//!
//! Callers are responsible for external domain invariants (for example that no
//! project references the connection) inside the supplied transaction before
//! invoking these operations.

use plangent_platform::db::sqlite::SqliteTransaction;

use crate::api::Integrations;
use crate::models::{CredentialMode, IntegrationError, IntegrationsResult};

/// Deletes a connection and its own account inside `tx`.
pub fn delete_connection_in_tx(
    integrations: &Integrations,
    tx: &mut SqliteTransaction<'_>,
    id: &str,
) -> IntegrationsResult<()> {
    let connection =
        integrations
            .get_connection_in_tx(tx, id)?
            .ok_or(IntegrationError::NotFound {
                message: "Not found".to_string(),
            })?;
    let own_credential_id = match connection.credential_mode {
        CredentialMode::Own => connection.credential_id.as_deref(),
        _ => None,
    };
    integrations.delete_connection_in_tx(tx, id, own_credential_id)
}
