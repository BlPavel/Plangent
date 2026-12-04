//! Data models of the integrations domain.
//!
//! These are plain structures and enums with no business logic. Their serde
//! representation matches `contracts/integrations.d.ts` and
//! `server/models/http-client.ts` field-for-field (including the camelCase
//! `hasSecret` flag and the snake_case wire names of every enum) so the
//! `plangent-node` bridge can pass them across the boundary unchanged.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use plangent_platform::secrets::VaultKind;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use tokio::sync::Notify;

/// Login method configured on a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AuthStrategy {
    /// HTTP Basic authentication.
    Basic,
    /// HTML form login with cookies.
    Form,
    /// Try the configured `strategies` in order.
    Auto,
    /// Static token sent through a configured header.
    Token,
    /// Interactive browser login (not supported by the native client).
    Browser,
    /// Provider-specific API login (not supported by the native client).
    #[serde(rename = "api-login")]
    ApiLogin,
}

/// How a connection resolves its account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CredentialMode {
    /// Use the organization's default account.
    Inherit,
    /// Use an explicit shared account.
    Credential,
    /// Use a private account owned by the connection.
    Own,
}

/// Whether an account has a usable secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialStatus {
    /// Secret present and valid.
    Ready,
    /// Secret rejected; the user must replace it.
    NeedsUpdate,
}

/// Result of the last connection check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionCheckStatus {
    /// Never checked.
    Unchecked,
    /// Last check succeeded.
    Ok,
    /// Last check failed.
    Error,
    /// Last check found invalid credentials.
    NeedsUpdate,
}

/// Strategy actually used by a cached session (a subset of [`AuthStrategy`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionStrategy {
    /// Basic session.
    Basic,
    /// Form/cookie session.
    Form,
    /// Token session.
    Token,
}

/// Diagnostic value extracted by a `check_details` entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckResultKey {
    /// Service version string.
    Version,
    /// Token expiration timestamp.
    TokenExpiresAt,
}

/// An organization groups connections and may own a default account.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IntegrationOrganization {
    /// Unique identifier.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Default account inherited by `inherit` connections, if any.
    pub credential_id: Option<String>,
    /// Creation timestamp (ISO string).
    pub created_at: String,
    /// Last update timestamp (ISO string).
    pub updated_at: String,
}

/// A shared account. The secret itself never appears in this public model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IntegrationCredential {
    /// Unique identifier.
    pub id: String,
    /// Owning organization, if any.
    pub organization_id: Option<String>,
    /// Display name.
    pub name: String,
    /// Login username.
    pub username: String,
    /// Whether an encrypted secret is stored (camelCase on the wire).
    #[serde(rename = "hasSecret")]
    pub has_secret: bool,
    /// Secret readiness.
    pub status: CredentialStatus,
    /// Optimistic-concurrency revision, bumped on every secret/username change.
    pub revision: i64,
    /// Creation timestamp (ISO string).
    pub created_at: String,
    /// Last update timestamp (ISO string).
    pub updated_at: String,
}

/// A configured service endpoint with its authentication settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IntegrationConnection {
    /// Unique identifier.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Normalized HTTP(S) service origin.
    pub base_url: String,
    /// Owning organization, if any.
    pub organization_id: Option<String>,
    /// Code-host adapter kind (`gitlab`/`github`), if any.
    pub code_host: Option<String>,
    /// Account resolution mode.
    pub credential_mode: CredentialMode,
    /// Resolved account identifier (own/explicit), if any.
    pub credential_id: Option<String>,
    /// Configured login method.
    pub auth_strategy: AuthStrategy,
    /// Validated authentication settings.
    pub auth_config: AuthConfig,
    /// Status of the last check.
    pub last_check_status: ConnectionCheckStatus,
    /// Timestamp of the last check, if any.
    pub last_check_at: Option<String>,
    /// Message of the last check.
    pub last_check_message: String,
    /// Creation timestamp (ISO string).
    pub created_at: String,
    /// Last update timestamp (ISO string).
    pub updated_at: String,
}

/// Header name/value pair used by a [`ResponseRule`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HeaderRule {
    /// Header name to look for.
    pub name: String,
    /// Exact header value that triggers the rule.
    pub value: String,
}

/// A rule matching an HTTP response to detect invalid passwords/sessions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResponseRule {
    /// Matching HTTP statuses.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub statuses: Option<Vec<u16>>,
    /// Redirect path pattern (supports `*` wildcards).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub redirect_path: Option<String>,
    /// Header name/value that signals the rule.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub header: Option<HeaderRule>,
    /// Treat an HTML response where JSON was expected as a match.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub html_instead_of_json: Option<bool>,
}

/// One optional diagnostic fetched after a successful connection check.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckDetail {
    /// Relative request path.
    pub path: String,
    /// Dot-separated JSON path to the value.
    pub value_path: String,
    /// Which result field the value populates.
    pub result_key: CheckResultKey,
    /// Human-readable label appended to the check message.
    pub label: String,
}

/// Validated authentication settings of a connection.
///
/// Most fields are strictly typed because validation guarantees their shape.
/// `strategies`, `username_field` and `password_field` are only validated for
/// the strategies that use them (`auto`/`form`); for other strategies the raw
/// JSON value is preserved verbatim, exactly like the TypeScript validator
/// returns the input object unchanged. A present `null` is kept as `null`
/// (distinct from an absent field) through [`some_value`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuthConfig {
    /// Relative path used to verify the session (required).
    pub check_path: String,
    /// Dot-separated JSON path to the current user's name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_path: Option<String>,
    /// Whether the check response must be JSON.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expect_json: Option<bool>,
    /// Per-request timeout in milliseconds (100..=120000).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u32>,
    /// Relative login path for form authentication.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub login_path: Option<String>,
    /// Form field carrying the username (raw JSON; validated for form/auto).
    #[serde(
        default,
        deserialize_with = "some_value",
        skip_serializing_if = "Option::is_none"
    )]
    pub username_field: Option<Value>,
    /// Form field carrying the password (raw JSON; validated for form/auto).
    #[serde(
        default,
        deserialize_with = "some_value",
        skip_serializing_if = "Option::is_none"
    )]
    pub password_field: Option<Value>,
    /// Extra form fields (values are strings after validation).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fields: Option<Map<String, Value>>,
    /// Extra request headers (values are strings after validation).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub headers: Option<Map<String, Value>>,
    /// Ordered strategies for `auto` (raw JSON; validated for auto).
    #[serde(
        default,
        deserialize_with = "some_value",
        skip_serializing_if = "Option::is_none"
    )]
    pub strategies: Option<Value>,
    /// Rule detecting a definite password rejection.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub invalid_password: Option<ResponseRule>,
    /// Rule detecting an expired/invalid session.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub invalid_session: Option<ResponseRule>,
    /// Header carrying the token (token strategy).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_header: Option<String>,
    /// Prefix prepended to the token (token strategy).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_prefix: Option<String>,
    /// Optional diagnostics fetched after a successful check.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check_details: Option<Vec<CheckDetail>>,
}

/// Deserializes any present JSON value (including `null`) into `Some`, so an
/// explicit `null` stays distinguishable from an absent field.
fn some_value<'de, D>(deserializer: D) -> Result<Option<Value>, D::Error>
where
    D: Deserializer<'de>,
{
    Value::deserialize(deserializer).map(Some)
}

/// A session cookie captured during form login.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Cookie {
    /// Cookie name.
    pub name: String,
    /// Cookie value.
    pub value: String,
    /// Path scope the cookie applies to.
    pub path: String,
    /// Whether the cookie requires HTTPS.
    pub secure: bool,
    /// Expiration in epoch milliseconds, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires: Option<f64>,
}

/// An authenticated session cached for a connection (stored encrypted).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuthSession {
    /// Unique session identifier.
    pub id: String,
    /// Strategy that produced the session.
    pub strategy: SessionStrategy,
    /// Cookies captured during login.
    pub cookies: Vec<Cookie>,
}

/// Options of an authenticated request.
#[derive(Debug, Clone, Default)]
pub struct RequestOptions {
    /// HTTP method (defaults to `GET`).
    pub method: Option<String>,
    /// Extra request headers.
    pub headers: BTreeMap<String, String>,
    /// Request body, if any.
    pub body: Option<String>,
    /// Cooperative cancellation token, if any.
    pub cancel: Option<CancellationToken>,
}

/// An HTTP reply returned to consumers.
///
/// Headers are kept as ordered (name, value) pairs so the Node adapter can
/// rebuild a case-insensitive `Headers` object without losing duplicates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HttpReply {
    /// Final HTTP status.
    pub status: u16,
    /// Response headers as (name, value) pairs.
    pub headers: Vec<(String, String)>,
    /// Response body text.
    pub body: String,
    /// Final request URL after redirects.
    pub url: String,
    /// URLs visited through redirects, in order.
    pub redirects: Vec<String>,
}

/// Result of a connection check returned to the caller.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConnectionCheck {
    /// Whether the check succeeded.
    pub ok: bool,
    /// Status code (`ok` or an error code).
    pub status: String,
    /// Human-readable message.
    pub message: String,
    /// URL the check relates to.
    pub url: String,
    /// Current user name, when resolved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// Service version, when a `version` detail was fetched.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Token expiration, when a `token_expires_at` detail was fetched.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_expires_at: Option<String>,
}

/// A built-in connection template copied into settings on save.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IntegrationPreset {
    /// Unique preset identifier.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Description shown in the UI.
    pub description: String,
    /// Login method the preset configures.
    pub auth_strategy: AuthStrategy,
    /// Authentication settings the preset copies.
    pub auth_config: AuthConfig,
    /// Code-host adapter kind, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code_host: Option<String>,
}

/// Outcome of normalizing a service URL.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NormalizedBaseUrl {
    /// Normalized HTTP(S) origin.
    pub base_url: String,
    /// Whether the input differed from the normalized origin.
    pub normalized: bool,
}

/// Availability and kind of the active secret storage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretStorageStatus {
    /// Vault kind tag.
    pub kind: VaultKind,
    /// Whether the vault can encrypt/decrypt right now.
    pub available: bool,
    /// Whether the vault is the insecure local development key file.
    pub insecure_dev_storage: bool,
}

/// Cooperative cancellation token shared across an operation.
///
/// Clones observe the same cancellation state. `cancel` is idempotent and
/// wakes any waiter registered on the internal notification (used by the
/// HTTP transport in a later step).
#[derive(Clone)]
pub struct CancellationToken {
    flag: Arc<AtomicBool>,
    notify: Arc<Notify>,
}

impl Default for CancellationToken {
    fn default() -> Self {
        Self {
            flag: Arc::new(AtomicBool::new(false)),
            notify: Arc::new(Notify::new()),
        }
    }
}

impl CancellationToken {
    /// Creates a fresh, non-cancelled token.
    pub fn new() -> Self {
        Self::default()
    }

    /// Marks the token cancelled and wakes waiters.
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    /// Whether cancellation has been requested.
    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    /// Completes as soon as cancellation is requested, including when the
    /// token was already cancelled.
    pub async fn cancelled(&self) {
        // Register the waiter before the flag check so a concurrent `cancel`
        // cannot be missed between the check and the first poll.
        let mut notified = std::pin::pin!(self.notify.notified());
        notified.as_mut().enable();
        if self.is_cancelled() {
            return;
        }
        notified.await;
    }
}

impl std::fmt::Debug for CancellationToken {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CancellationToken")
            .field("cancelled", &self.is_cancelled())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn auth_strategy_wire_names_match_contract() {
        for (strategy, name) in [
            (AuthStrategy::Basic, "basic"),
            (AuthStrategy::Form, "form"),
            (AuthStrategy::Auto, "auto"),
            (AuthStrategy::Token, "token"),
            (AuthStrategy::Browser, "browser"),
            (AuthStrategy::ApiLogin, "api-login"),
        ] {
            assert_eq!(serde_json::to_value(strategy).unwrap(), json!(name));
            let parsed: AuthStrategy = serde_json::from_value(json!(name)).unwrap();
            assert_eq!(parsed, strategy);
        }
    }

    #[test]
    fn credential_mode_and_status_wire_names_match_contract() {
        assert_eq!(
            serde_json::to_value(CredentialMode::Inherit).unwrap(),
            json!("inherit")
        );
        assert_eq!(
            serde_json::to_value(CredentialMode::Credential).unwrap(),
            json!("credential")
        );
        assert_eq!(
            serde_json::to_value(CredentialMode::Own).unwrap(),
            json!("own")
        );
        assert_eq!(
            serde_json::to_value(CredentialStatus::Ready).unwrap(),
            json!("ready")
        );
        assert_eq!(
            serde_json::to_value(CredentialStatus::NeedsUpdate).unwrap(),
            json!("needs_update")
        );
        assert_eq!(
            serde_json::to_value(ConnectionCheckStatus::Unchecked).unwrap(),
            json!("unchecked")
        );
        assert_eq!(
            serde_json::to_value(ConnectionCheckStatus::Ok).unwrap(),
            json!("ok")
        );
        assert_eq!(
            serde_json::to_value(ConnectionCheckStatus::Error).unwrap(),
            json!("error")
        );
        assert_eq!(
            serde_json::to_value(ConnectionCheckStatus::NeedsUpdate).unwrap(),
            json!("needs_update")
        );
        assert_eq!(
            serde_json::to_value(CheckResultKey::Version).unwrap(),
            json!("version")
        );
        assert_eq!(
            serde_json::to_value(CheckResultKey::TokenExpiresAt).unwrap(),
            json!("token_expires_at")
        );
        assert_eq!(
            serde_json::to_value(SessionStrategy::Form).unwrap(),
            json!("form")
        );
    }

    #[test]
    fn organization_json_matches_contract() {
        let organization = IntegrationOrganization {
            id: "org-1".into(),
            name: "Org".into(),
            credential_id: None,
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-02T00:00:00Z".into(),
        };
        assert_eq!(
            serde_json::to_value(&organization).unwrap(),
            json!({
                "id": "org-1",
                "name": "Org",
                "credential_id": null,
                "created_at": "2026-01-01T00:00:00Z",
                "updated_at": "2026-01-02T00:00:00Z"
            })
        );
        let round_trip: IntegrationOrganization =
            serde_json::from_value(serde_json::to_value(&organization).unwrap()).unwrap();
        assert_eq!(round_trip, organization);
    }

    #[test]
    fn credential_json_uses_camel_case_has_secret() {
        let credential = IntegrationCredential {
            id: "cred-1".into(),
            organization_id: Some("org-1".into()),
            name: "Account".into(),
            username: "alice".into(),
            has_secret: true,
            status: CredentialStatus::Ready,
            revision: 3,
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-02T00:00:00Z".into(),
        };
        let value = serde_json::to_value(&credential).unwrap();
        assert_eq!(value["hasSecret"], json!(true));
        assert!(value.get("has_secret").is_none());
        assert_eq!(value["status"], json!("ready"));
        assert_eq!(value["revision"], json!(3));
        assert_eq!(value["organization_id"], json!("org-1"));
        let round_trip: IntegrationCredential = serde_json::from_value(value).unwrap();
        assert_eq!(round_trip, credential);
    }

    #[test]
    fn connection_json_matches_contract() {
        let connection = IntegrationConnection {
            id: "conn-1".into(),
            name: "Service".into(),
            base_url: "http://service".into(),
            organization_id: None,
            code_host: None,
            credential_mode: CredentialMode::Own,
            credential_id: Some("cred-1".into()),
            auth_strategy: AuthStrategy::Token,
            auth_config: AuthConfig {
                check_path: "/user".into(),
                token_header: Some("Authorization".into()),
                token_prefix: Some("Bearer ".into()),
                ..minimal_auth_config()
            },
            last_check_status: ConnectionCheckStatus::Unchecked,
            last_check_at: None,
            last_check_message: String::new(),
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-02T00:00:00Z".into(),
        };
        let value = serde_json::to_value(&connection).unwrap();
        assert_eq!(value["code_host"], json!(null));
        assert_eq!(value["organization_id"], json!(null));
        assert_eq!(value["credential_mode"], json!("own"));
        assert_eq!(value["auth_strategy"], json!("token"));
        assert_eq!(value["last_check_status"], json!("unchecked"));
        assert_eq!(value["last_check_at"], json!(null));
        assert_eq!(value["auth_config"]["check_path"], json!("/user"));
        let round_trip: IntegrationConnection = serde_json::from_value(value).unwrap();
        assert_eq!(round_trip, connection);
    }

    #[test]
    fn connection_check_skips_absent_optional_fields() {
        let check = ConnectionCheck {
            ok: true,
            status: "ok".into(),
            message: "Подключение работает".into(),
            url: "http://service/user".into(),
            user: None,
            version: None,
            token_expires_at: None,
        };
        let value = serde_json::to_value(&check).unwrap();
        assert_eq!(
            value,
            json!({
                "ok": true,
                "status": "ok",
                "message": "Подключение работает",
                "url": "http://service/user"
            })
        );
        let with_details = ConnectionCheck {
            user: Some("Alice".into()),
            version: Some("1.2.3".into()),
            token_expires_at: Some("2027-01-01".into()),
            ..check
        };
        let value = serde_json::to_value(&with_details).unwrap();
        assert_eq!(value["user"], json!("Alice"));
        assert_eq!(value["version"], json!("1.2.3"));
        assert_eq!(value["token_expires_at"], json!("2027-01-01"));
    }

    #[test]
    fn preset_skips_absent_code_host() {
        let preset = IntegrationPreset {
            id: "p".into(),
            name: "P".into(),
            description: "D".into(),
            auth_strategy: AuthStrategy::Basic,
            auth_config: minimal_auth_config(),
            code_host: None,
        };
        let value = serde_json::to_value(&preset).unwrap();
        assert!(value.get("code_host").is_none());
        let with_host = IntegrationPreset {
            code_host: Some("gitlab".into()),
            ..preset
        };
        assert_eq!(
            serde_json::to_value(&with_host).unwrap()["code_host"],
            json!("gitlab")
        );
    }

    #[test]
    fn normalized_base_url_json_matches_contract() {
        let normalized = NormalizedBaseUrl {
            base_url: "http://service".into(),
            normalized: true,
        };
        assert_eq!(
            serde_json::to_value(&normalized).unwrap(),
            json!({ "base_url": "http://service", "normalized": true })
        );
    }

    #[test]
    fn secret_storage_status_json_matches_contract() {
        let status = SecretStorageStatus {
            kind: VaultKind::DevFile,
            available: true,
            insecure_dev_storage: true,
        };
        assert_eq!(
            serde_json::to_value(status).unwrap(),
            json!({ "kind": "dev-file", "available": true, "insecure_dev_storage": true })
        );
        let in_memory = SecretStorageStatus {
            kind: VaultKind::InMemory,
            available: true,
            insecure_dev_storage: false,
        };
        assert_eq!(
            serde_json::to_value(in_memory).unwrap()["kind"],
            json!("in-memory")
        );
    }

    #[test]
    fn http_reply_headers_serialize_as_pairs() {
        let reply = HttpReply {
            status: 200,
            headers: vec![
                ("Content-Type".into(), "application/json".into()),
                ("Set-Cookie".into(), "a=1".into()),
                ("Set-Cookie".into(), "b=2".into()),
            ],
            body: "{}".into(),
            url: "http://service/user".into(),
            redirects: vec!["http://service/login".into()],
        };
        let value = serde_json::to_value(&reply).unwrap();
        assert_eq!(value["status"], json!(200));
        assert_eq!(
            value["headers"],
            json!([
                ["Content-Type", "application/json"],
                ["Set-Cookie", "a=1"],
                ["Set-Cookie", "b=2"]
            ])
        );
        assert_eq!(value["redirects"], json!(["http://service/login"]));
        let round_trip: HttpReply = serde_json::from_value(value).unwrap();
        assert_eq!(round_trip, reply);
    }

    #[test]
    fn cookie_and_session_round_trip() {
        let session = AuthSession {
            id: "sess-1".into(),
            strategy: SessionStrategy::Form,
            cookies: vec![
                Cookie {
                    name: "opaque".into(),
                    value: "secret-cookie".into(),
                    path: "/".into(),
                    secure: false,
                    expires: None,
                },
                Cookie {
                    name: "sid".into(),
                    value: "x".into(),
                    path: "/app".into(),
                    secure: true,
                    expires: Some(1_800_000_000_000.0),
                },
            ],
        };
        let value = serde_json::to_value(&session).unwrap();
        assert_eq!(value["strategy"], json!("form"));
        assert!(value["cookies"][0].get("expires").is_none());
        assert_eq!(value["cookies"][1]["expires"], json!(1_800_000_000_000.0));
        let round_trip: AuthSession = serde_json::from_value(value).unwrap();
        assert_eq!(round_trip, session);
    }

    #[test]
    fn auth_config_preserves_present_null_and_skips_absent() {
        // `strategies` is only validated for `auto`; for other strategies the
        // raw value (here an explicit null) must survive the round trip.
        let config: AuthConfig = serde_json::from_value(json!({
            "check_path": "/user",
            "strategies": null,
            "username_field": null
        }))
        .unwrap();
        assert_eq!(config.strategies, Some(Value::Null));
        assert_eq!(config.username_field, Some(Value::Null));
        assert_eq!(config.password_field, None);
        let value = serde_json::to_value(&config).unwrap();
        assert_eq!(
            value,
            json!({ "check_path": "/user", "strategies": null, "username_field": null })
        );
    }

    #[test]
    fn auth_config_round_trips_a_full_config() {
        let config = AuthConfig {
            check_path: "/whoami".into(),
            user_path: Some("person.name".into()),
            expect_json: Some(true),
            timeout_ms: Some(15000),
            login_path: Some("/login".into()),
            username_field: Some(json!("person")),
            password_field: Some(json!("passcode")),
            fields: Some(Map::from_iter([("login".to_string(), json!("Log in"))])),
            headers: Some(Map::from_iter([(
                "X-Atlassian-Token".to_string(),
                json!("no-check"),
            )])),
            strategies: Some(json!(["basic", "form"])),
            invalid_password: Some(ResponseRule {
                header: Some(HeaderRule {
                    name: "X-Credential".into(),
                    value: "bad".into(),
                }),
                ..empty_rule()
            }),
            invalid_session: Some(ResponseRule {
                statuses: Some(vec![401]),
                redirect_path: Some("/sign-in/*".into()),
                html_instead_of_json: Some(true),
                ..empty_rule()
            }),
            token_header: None,
            token_prefix: None,
            check_details: Some(vec![CheckDetail {
                path: "/version".into(),
                value_path: "version".into(),
                result_key: CheckResultKey::Version,
                label: "Version".into(),
            }]),
        };
        let value = serde_json::to_value(&config).unwrap();
        let round_trip: AuthConfig = serde_json::from_value(value).unwrap();
        assert_eq!(round_trip, config);
    }

    #[test]
    fn cancellation_token_is_shared_between_clones() {
        let token = CancellationToken::new();
        assert!(!token.is_cancelled());
        let clone = token.clone();
        token.cancel();
        assert!(token.is_cancelled());
        assert!(clone.is_cancelled());
        // Cancelling twice is idempotent.
        clone.cancel();
        assert!(token.is_cancelled());
        let fresh = CancellationToken::new();
        assert!(!fresh.is_cancelled());
    }

    #[test]
    fn request_options_default_is_empty_get() {
        let options = RequestOptions::default();
        assert!(options.method.is_none());
        assert!(options.headers.is_empty());
        assert!(options.body.is_none());
        assert!(options.cancel.is_none());
    }

    fn minimal_auth_config() -> AuthConfig {
        AuthConfig {
            check_path: "/user".into(),
            user_path: None,
            expect_json: None,
            timeout_ms: None,
            login_path: None,
            username_field: None,
            password_field: None,
            fields: None,
            headers: None,
            strategies: None,
            invalid_password: None,
            invalid_session: None,
            token_header: None,
            token_prefix: None,
            check_details: None,
        }
    }

    fn empty_rule() -> ResponseRule {
        ResponseRule {
            statuses: None,
            redirect_path: None,
            header: None,
            html_instead_of_json: None,
        }
    }
}
