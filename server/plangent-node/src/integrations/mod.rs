//! JavaScript exports of the integrations module.
//!
//! One `Integrations` class serves every consumer of the process. It owns the
//! native SQLite connection, the configured secret vault and the assembled
//! `plangent-integrations` facade. Synchronous CRUD calls return JSON in a
//! [`NativeCallResult`]; HTTP calls are asynchronous and cancellable through
//! the operation registry below.
//!
//! The `projects` usage check lives here, at the composition level: the
//! integrations domain does not know about the projects table of another
//! domain (see `ConnectionUsageChecker`).

pub mod vault;

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use napi::Env;
use plangent_integrations::repositories::ConnectionUsageChecker;
use plangent_integrations::{
    AuthStrategy, CancellationToken, HttpReply, IntegrationConnection, IntegrationError,
    Integrations, IntegrationsResult, RequestOptions, ResponseRule,
};
use plangent_platform::db::sqlite::SqliteDatabase;
use plangent_platform::secrets::{InMemoryVault, SecretVault};
use serde_json::Value;

use crate::bridge::NativeCallResult;
use crate::integrations::vault::{
    build_vault, NativeExternalVaultCallbacks, NativeVaultConfig, SyncJsVault,
};

/// Checks `projects.connection_id` through the shared native SQLite
/// connection.
///
/// The query is read-only and runs in `plangent-node`, the only level allowed
/// to know both domains. A later `plangent-projects` crate replaces this
/// implementation without touching `plangent-integrations`.
pub struct ProjectsUsageChecker {
    db: SqliteDatabase,
}

impl ProjectsUsageChecker {
    /// Wraps the shared database connection.
    pub fn new(db: SqliteDatabase) -> Self {
        Self { db }
    }
}

impl ConnectionUsageChecker for ProjectsUsageChecker {
    fn is_connection_in_use(&self, connection_id: &str) -> IntegrationsResult<bool> {
        self.db
            .with_connection(|connection| {
                let mut statement = connection
                    .prepare("SELECT 1 FROM projects WHERE connection_id = ?1 LIMIT 1")?;
                let mut rows = statement.query([connection_id])?;
                Ok(rows.next()?.is_some())
            })
            .map_err(|error| IntegrationError::Internal {
                message: error.to_string(),
            })
    }
}

/// Cancellation tokens of the in-flight HTTP operations.
///
/// `beginOperation` creates a token, `cancelOperation` flips it and
/// `finishOperation` releases it on every outcome, including cancellation.
#[derive(Default)]
pub struct CancellationRegistry {
    tokens: Mutex<HashMap<String, CancellationToken>>,
    next: AtomicU64,
}

impl CancellationRegistry {
    /// Registers a fresh token and returns its operation identifier.
    pub fn begin(&self) -> String {
        let id = format!("integrations-{}", self.next.fetch_add(1, Ordering::Relaxed));
        self.lock().insert(id.clone(), CancellationToken::new());
        id
    }

    /// Token of an operation, when it is still registered.
    pub fn token(&self, id: &str) -> Option<CancellationToken> {
        self.lock().get(id).cloned()
    }

    /// Requests cancellation; unknown identifiers are ignored.
    pub fn cancel(&self, id: &str) {
        if let Some(token) = self.lock().get(id) {
            token.cancel();
        }
    }

    /// Releases the token; calling it twice is a no-op.
    pub fn finish(&self, id: &str) {
        self.lock().remove(id);
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, CancellationToken>> {
        self.tokens.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// State shared by the methods of the section.
struct State {
    db: Option<SqliteDatabase>,
    vault: Arc<dyn SecretVault>,
    external: bool,
    facade: Option<Arc<Integrations>>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            db: None,
            // Placeholder until `configureVault` runs; the adapter always
            // configures the active vault before the first operation.
            vault: Arc::new(InMemoryVault::new()),
            external: false,
            facade: None,
        }
    }
}

impl State {
    fn rebuild(&mut self) -> IntegrationsResult<()> {
        self.facade = match &self.db {
            Some(db) => {
                let usage_checker = Arc::new(ProjectsUsageChecker::new(db.clone()));
                Some(Arc::new(Integrations::with_sqlite(
                    db.clone(),
                    self.vault.clone(),
                    usage_checker,
                )?))
            }
            None => None,
        };
        Ok(())
    }
}

/// The integrations section of the addon.
#[napi(js_name = "Integrations")]
#[derive(Default)]
pub struct IntegrationsModule {
    state: Mutex<State>,
    operations: CancellationRegistry,
}

#[napi]
impl IntegrationsModule {
    #[napi(constructor)]
    pub fn new() -> Self {
        Self::default()
    }

    /// Opens the already migrated `plangent.db` and assembles the domain.
    #[napi]
    pub fn open(&self, db_path: String) -> NativeCallResult {
        let db = match SqliteDatabase::open(&db_path) {
            Ok(db) => db,
            Err(error) => return NativeCallResult::failure("internal", error.to_string(), 500),
        };
        let mut state = self.lock();
        state.db = Some(db);
        match state.rebuild() {
            Ok(()) => NativeCallResult::integration_json(&Value::Null),
            Err(error) => NativeCallResult::integration_error(error),
        }
    }

    /// Releases the SQLite file handle so the database directory can be
    /// removed on Windows.
    #[napi]
    pub fn close(&self) {
        let mut state = self.lock();
        state.facade = None;
        if let Some(db) = state.db.take() {
            db.close();
        }
    }

    /// Applies the active secret vault configuration and rebuilds the facade.
    #[napi]
    pub fn configure_vault(&self, config: NativeVaultConfig) -> NativeCallResult {
        let (vault, external) = match build_vault(config) {
            Ok(vault) => vault,
            Err(message) => return NativeCallResult::failure("validation", message, 400),
        };
        let mut state = self.lock();
        state.vault = vault;
        state.external = external;
        match state.rebuild() {
            Ok(()) => NativeCallResult::integration_json(&Value::Null),
            Err(error) => NativeCallResult::integration_error(error),
        }
    }

    /// Availability and kind of the active vault.
    ///
    /// A synchronous call cannot wait for a `ThreadsafeFunction` without
    /// deadlocking the JS thread, so an external vault passes its callbacks
    /// directly through `syncCallbacks`.
    #[napi]
    pub fn storage_status(
        &self,
        env: Env,
        sync_callbacks: Option<NativeExternalVaultCallbacks>,
    ) -> NativeCallResult {
        let facade = match self.facade() {
            Ok(facade) => facade,
            Err(result) => return result,
        };
        match sync_callbacks {
            Some(callbacks) => match SyncJsVault::new(callbacks, env) {
                Ok(vault) => {
                    NativeCallResult::integration_json(&facade.storage_status_with(&vault))
                }
                Err(message) => NativeCallResult::failure("validation", message, 400),
            },
            None if self.is_external() => NativeCallResult::failure(
                "vault_unavailable",
                "External secret vault callbacks are required",
                503,
            ),
            None => NativeCallResult::integration_json(&facade.storage_status()),
        }
    }

    // Organizations ---------------------------------------------------------

    #[napi]
    pub fn list_organizations(&self) -> NativeCallResult {
        self.call(|facade| facade.list_organizations())
    }

    #[napi]
    pub fn get_organization(&self, id: String) -> NativeCallResult {
        self.call(|facade| facade.get_organization(&id))
    }

    #[napi]
    pub fn save_organization(&self, input_json: String, id: Option<String>) -> NativeCallResult {
        match decode_value(&input_json) {
            Ok(input) => self.call(move |facade| facade.save_organization(input, id.as_deref())),
            Err(error) => NativeCallResult::integration_error(error),
        }
    }

    #[napi]
    pub fn delete_organization(&self, id: String) -> NativeCallResult {
        self.call(|facade| facade.delete_organization(&id))
    }

    // Credentials -----------------------------------------------------------

    #[napi]
    pub fn list_credentials(&self) -> NativeCallResult {
        self.call(|facade| facade.list_credentials())
    }

    #[napi]
    pub fn get_credential(&self, id: String) -> NativeCallResult {
        self.call(|facade| facade.get_credential(&id))
    }

    #[napi]
    pub fn save_credential(&self, input_json: String, id: Option<String>) -> NativeCallResult {
        match decode_value(&input_json) {
            Ok(input) => self.call(move |facade| facade.save_credential(input, id.as_deref())),
            Err(error) => NativeCallResult::integration_error(error),
        }
    }

    /// Replaces the stored secret. An external vault passes its synchronous
    /// callbacks here because encryption runs inside this N-API call.
    #[napi]
    pub fn set_password(
        &self,
        env: Env,
        id: String,
        password: String,
        sync_callbacks: Option<NativeExternalVaultCallbacks>,
    ) -> NativeCallResult {
        let facade = match self.facade() {
            Ok(facade) => facade,
            Err(result) => return result,
        };
        match sync_callbacks {
            Some(callbacks) => match SyncJsVault::new(callbacks, env) {
                Ok(vault) => {
                    NativeCallResult::integration(facade.set_password_with(&id, &password, &vault))
                }
                Err(message) => NativeCallResult::failure("validation", message, 400),
            },
            None if self.is_external() => NativeCallResult::failure(
                "vault_unavailable",
                "External secret vault callbacks are required",
                503,
            ),
            None => NativeCallResult::integration(facade.set_password(&id, &password)),
        }
    }

    #[napi]
    pub fn delete_credential(&self, id: String) -> NativeCallResult {
        self.call(|facade| facade.delete_credential(&id))
    }

    // Connections -----------------------------------------------------------

    #[napi]
    pub fn list_connections(&self) -> NativeCallResult {
        self.call(|facade| facade.list_connections())
    }

    #[napi]
    pub fn get_connection(&self, id: String) -> NativeCallResult {
        self.call(|facade| facade.get_connection(&id))
    }

    #[napi]
    pub fn require_connection(&self, id: String) -> NativeCallResult {
        self.call(|facade| facade.require_connection(&id))
    }

    #[napi]
    pub fn effective_credential(&self, connection_json: String) -> NativeCallResult {
        match decode::<IntegrationConnection>(&connection_json) {
            Ok(connection) => self.call(move |facade| facade.effective_credential(&connection)),
            Err(error) => NativeCallResult::integration_error(error),
        }
    }

    #[napi]
    pub fn save_connection(&self, input_json: String, id: Option<String>) -> NativeCallResult {
        match decode_value(&input_json) {
            Ok(input) => self.call(move |facade| facade.save_connection(input, id.as_deref())),
            Err(error) => NativeCallResult::integration_error(error),
        }
    }

    #[napi]
    pub fn delete_connection(&self, id: String) -> NativeCallResult {
        self.call(|facade| facade.delete_connection(&id))
    }

    // HTTP requests and cancellation ----------------------------------------

    /// Registers a cancellation token for one HTTP operation.
    #[napi]
    pub fn begin_operation(&self) -> String {
        self.operations.begin()
    }

    /// Cancels the operation; a finished or unknown identifier is ignored.
    #[napi]
    pub fn cancel_operation(&self, operation_id: String) {
        self.operations.cancel(&operation_id);
    }

    /// Releases the operation token after success, failure or cancellation.
    #[napi]
    pub fn finish_operation(&self, operation_id: String) {
        self.operations.finish(&operation_id);
    }

    #[napi]
    pub async fn authenticated_request(
        &self,
        operation_id: String,
        connection_id: String,
        path: String,
        options_json: Option<String>,
    ) -> NativeCallResult {
        let facade = match self.facade() {
            Ok(facade) => facade,
            Err(result) => return result,
        };
        let options = match decode_request_options(
            options_json.as_deref(),
            self.operations.token(&operation_id),
        ) {
            Ok(options) => options,
            Err(error) => return NativeCallResult::integration_error(error),
        };
        NativeCallResult::integration(
            facade
                .authenticated_request(&connection_id, &path, options)
                .await,
        )
    }

    #[napi]
    pub async fn check_connection(
        &self,
        operation_id: String,
        connection_id: String,
    ) -> NativeCallResult {
        let _ = operation_id;
        let facade = match self.facade() {
            Ok(facade) => facade,
            Err(result) => return result,
        };
        NativeCallResult::integration(facade.check_connection(&connection_id).await)
    }

    // Presets and helpers ---------------------------------------------------

    #[napi]
    pub fn list_presets(&self) -> NativeCallResult {
        NativeCallResult::integration_json(&Integrations::list_presets())
    }

    #[napi]
    pub fn normalize_base_url(&self, value_json: String) -> NativeCallResult {
        match decode_value(&value_json) {
            Ok(value) => NativeCallResult::integration(Integrations::normalize_base_url(&value)),
            Err(error) => NativeCallResult::integration_error(error),
        }
    }

    #[napi]
    pub fn relative_path(&self, value_json: String) -> NativeCallResult {
        match decode_value(&value_json) {
            Ok(value) => NativeCallResult::integration(Integrations::relative_path(&value)),
            Err(error) => NativeCallResult::integration_error(error),
        }
    }

    #[napi]
    pub fn request_url(&self, base: String, path: String) -> NativeCallResult {
        NativeCallResult::integration(Integrations::request_url(&base, &path))
    }

    #[napi]
    pub fn validate_auth_config(&self, strategy: String, value_json: String) -> NativeCallResult {
        let strategy: AuthStrategy = match serde_json::from_value(Value::String(strategy)) {
            Ok(strategy) => strategy,
            Err(error) => {
                return NativeCallResult::integration_error(IntegrationError::Validation {
                    message: error.to_string(),
                })
            }
        };
        match decode_value(&value_json) {
            Ok(value) => {
                NativeCallResult::integration(Integrations::validate_auth_config(strategy, &value))
            }
            Err(error) => NativeCallResult::integration_error(error),
        }
    }

    #[napi]
    pub fn matches(&self, reply_json: String, rule_json: Option<String>) -> NativeCallResult {
        let reply: HttpReply = match decode(&reply_json) {
            Ok(reply) => reply,
            Err(error) => return NativeCallResult::integration_error(error),
        };
        let rule: Option<ResponseRule> = match rule_json.as_deref() {
            Some(text) if !text.is_empty() => match decode(text) {
                Ok(rule) => Some(rule),
                Err(error) => return NativeCallResult::integration_error(error),
            },
            _ => None,
        };
        NativeCallResult::integration(Integrations::matches(&reply, rule.as_ref()))
    }

    #[napi]
    pub fn redact(&self, value_json: String, secret_headers_json: String) -> NativeCallResult {
        let value = match decode_value(&value_json) {
            Ok(value) => value,
            Err(error) => return NativeCallResult::integration_error(error),
        };
        let headers: Vec<String> = match decode(&secret_headers_json) {
            Ok(headers) => headers,
            Err(error) => return NativeCallResult::integration_error(error),
        };
        NativeCallResult::value(Integrations::redact(&value, &headers))
    }
}

impl IntegrationsModule {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[allow(clippy::result_large_err)]
    fn facade(&self) -> Result<Arc<Integrations>, NativeCallResult> {
        self.lock().facade.clone().ok_or_else(|| {
            NativeCallResult::failure("internal", "The integrations database is not open", 500)
        })
    }

    fn is_external(&self) -> bool {
        self.lock().external
    }

    /// Runs a synchronous facade call and encodes its JSON result.
    fn call<T, F>(&self, work: F) -> NativeCallResult
    where
        T: serde::Serialize,
        F: FnOnce(&Integrations) -> IntegrationsResult<T>,
    {
        match self.facade() {
            Ok(facade) => NativeCallResult::integration(work(&facade)),
            Err(result) => result,
        }
    }
}

/// JSON body of `authenticatedRequest`; the `AbortSignal` is handled by the
/// adapter through `beginOperation`/`cancelOperation`.
#[derive(serde::Deserialize)]
struct NativeRequestOptions {
    method: Option<String>,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    body: Option<String>,
}

fn decode_request_options(
    json: Option<&str>,
    cancel: Option<CancellationToken>,
) -> IntegrationsResult<RequestOptions> {
    let options: NativeRequestOptions = match json {
        Some(text) if !text.is_empty() => decode(text)?,
        _ => NativeRequestOptions {
            method: None,
            headers: BTreeMap::new(),
            body: None,
        },
    };
    Ok(RequestOptions {
        method: options.method,
        headers: options.headers,
        body: options.body,
        cancel,
    })
}

fn decode_value(json: &str) -> IntegrationsResult<Value> {
    serde_json::from_str(json).map_err(invalid_json)
}

fn decode<T: serde::de::DeserializeOwned>(json: &str) -> IntegrationsResult<T> {
    serde_json::from_str(json).map_err(invalid_json)
}

fn invalid_json(error: serde_json::Error) -> IntegrationError {
    IntegrationError::Validation {
        message: error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn projects_db(connection_ids: &[&str]) -> SqliteDatabase {
        let db = SqliteDatabase::open_in_memory().expect("database");
        db.with_connection(|connection| {
            connection.execute_batch(
                "CREATE TABLE projects (id TEXT PRIMARY KEY, connection_id TEXT);",
            )?;
            for (index, connection_id) in connection_ids.iter().enumerate() {
                connection.execute(
                    "INSERT INTO projects (id, connection_id) VALUES (?1, ?2)",
                    [format!("project-{index}"), (*connection_id).to_owned()],
                )?;
            }
            Ok(())
        })
        .expect("projects table");
        db
    }

    #[test]
    fn projects_usage_checker_reports_used_and_free_connections() {
        let checker = ProjectsUsageChecker::new(projects_db(&["connection-1"]));
        assert!(checker.is_connection_in_use("connection-1").expect("check"));
        assert!(!checker.is_connection_in_use("connection-2").expect("check"));
    }

    #[test]
    fn projects_usage_checker_maps_a_missing_table_to_internal() {
        let db = SqliteDatabase::open_in_memory().expect("database");
        let checker = ProjectsUsageChecker::new(db);
        let error = checker
            .is_connection_in_use("connection-1")
            .expect_err("missing projects table");
        assert!(matches!(error, IntegrationError::Internal { .. }));
    }

    #[test]
    fn cancellation_registry_tracks_independent_tokens() {
        let registry = CancellationRegistry::default();
        let first = registry.begin();
        let second = registry.begin();
        assert_ne!(first, second);

        let first_token = registry.token(&first).expect("first token");
        let second_token = registry.token(&second).expect("second token");
        assert!(!first_token.is_cancelled());
        assert!(!second_token.is_cancelled());

        registry.cancel(&first);
        assert!(first_token.is_cancelled());
        assert!(!second_token.is_cancelled());

        registry.finish(&first);
        assert!(registry.token(&first).is_none());
        assert!(registry.token(&second).is_some());
        // Finishing and cancelling an unknown operation are no-ops.
        registry.finish(&first);
        registry.cancel("unknown");
    }

    #[test]
    fn request_options_decode_camel_case_headers_and_body() {
        let options = decode_request_options(
            Some(r#"{"method":"POST","headers":{"X-Token":"value"},"body":"payload"}"#),
            None,
        )
        .expect("options");
        assert_eq!(options.method.as_deref(), Some("POST"));
        assert_eq!(
            options.headers.get("X-Token").map(String::as_str),
            Some("value")
        );
        assert_eq!(options.body.as_deref(), Some("payload"));
        assert!(options.cancel.is_none());
    }

    #[test]
    fn request_options_default_to_an_empty_get() {
        let options = decode_request_options(None, None).expect("options");
        assert!(options.method.is_none());
        assert!(options.headers.is_empty());
        assert!(options.body.is_none());
    }

    #[test]
    fn malformed_request_options_are_validation_errors() {
        let error = decode_request_options(Some("{not json"), None).expect_err("invalid JSON");
        assert!(matches!(error, IntegrationError::Validation { .. }));
    }
}
