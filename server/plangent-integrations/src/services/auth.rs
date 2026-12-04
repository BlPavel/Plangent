//! Authentication lifecycle: `AuthContext`, cached sessions, `SingleFlight`
//! logins and the `basic`/`form`/`token`/`auto` strategies.
//!
//! Ported one-to-one from `server/core/integrations/sessions.ts` and
//! `server/infrastructure/http-client/strategies.ts`. Every `SecretVault` and
//! `HttpTransport` call happens outside repository locks and transactions;
//! the repository is only touched through short synchronous calls.
//!
//! Concurrent callers for the same authentication settings share one login.
//! Each caller can stop waiting independently, and the exchange is dropped
//! when the last caller leaves.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
use std::time::Duration;

use futures_util::future::{BoxFuture, FutureExt, Shared};
use plangent_platform::secrets::SecretVault;
use serde_json::{json, Value};
use url::Url;
use uuid::Uuid;

use crate::http::transport::{send_with_redirects, HttpTransport, RedirectRules};
use crate::http::{cookies, response_rules};
use crate::models::{
    AuthConfig, AuthSession, AuthStrategy, CancellationToken, Cookie, CredentialStatus, HttpReply,
    IntegrationConnection, IntegrationCredential, IntegrationError, IntegrationsResult,
    RequestOptions, SessionStrategy,
};
use crate::repositories::{IntegrationsRepository, SessionRecord};
use crate::services::connections::ConnectionsService;
use crate::services::validation::request_url;

/// How often a `basic`/`form`/`token` login may retry.
const UNSUPPORTED_STRATEGY_MESSAGE: &str = "Этот способ входа пока не поддерживается";
const NO_STRATEGY_MESSAGE: &str = "Ни один настроенный способ входа не подходит";
const DEFAULT_TIMEOUT_MS: u64 = 15_000;

/// Everything a request needs to authenticate with one connection.
///
/// The `signature` captures the connection settings and the credential
/// revision; when it changes, an in-flight request must stop instead of
/// saving results for stale settings.
#[derive(Clone)]
pub struct AuthContext {
    /// Connection the context belongs to.
    pub connection: IntegrationConnection,
    /// Account that produced the context.
    pub credential_id: String,
    /// Credential revision the password was read at.
    pub revision: i64,
    /// Login username.
    pub username: String,
    /// Decrypted password/token.
    pub password: String,
    /// Stable fingerprint of the connection settings and credential revision.
    pub signature: String,
    /// URL of the last HTTP request attempted with this context.
    ///
    /// Shared between clones, so the request service can report the login URL
    /// of a rejected password exactly like `ctx.last_url` in the TypeScript
    /// implementation. Empty until the first request is sent.
    last_url: Arc<Mutex<String>>,
}

impl AuthContext {
    /// URL of the last attempted request, when one was already sent.
    pub fn last_url(&self) -> Option<String> {
        let url = self.last_url.lock().unwrap_or_else(PoisonError::into_inner);
        (!url.is_empty()).then(|| url.clone())
    }

    /// Records the URL a request is about to use or has just finished.
    fn record_url(&self, url: &str) {
        *self.last_url.lock().unwrap_or_else(PoisonError::into_inner) = url.to_string();
    }
}

impl std::fmt::Debug for AuthContext {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AuthContext")
            .field("connection", &self.connection)
            .field("credential_id", &self.credential_id)
            .field("revision", &self.revision)
            .field("username", &self.username)
            .field("password", &"[REDACTED]")
            .field("signature", &self.signature)
            .finish()
    }
}

type FlightResult = IntegrationsResult<AuthSession>;
type LoginExchange = Shared<BoxFuture<'static, (FlightResult, Option<String>)>>;

struct LoginFlight {
    exchange: LoginExchange,
    result: OnceLock<FlightResult>,
}

/// Authentication service on top of storage, secrets and the HTTP layer.
pub struct AuthService {
    repo: Arc<dyn IntegrationsRepository>,
    vault: Arc<dyn SecretVault>,
    transport: Arc<dyn HttpTransport>,
    connections: Arc<ConnectionsService>,
    flights: Mutex<HashMap<String, Weak<LoginFlight>>>,
}

impl AuthService {
    /// Wraps the shared repository, vault, transport and connection lookups.
    pub fn new(
        repo: Arc<dyn IntegrationsRepository>,
        vault: Arc<dyn SecretVault>,
        transport: Arc<dyn HttpTransport>,
        connections: Arc<ConnectionsService>,
    ) -> Self {
        Self {
            repo,
            vault,
            transport,
            connections,
            flights: Mutex::new(HashMap::new()),
        }
    }

    /// Builds the current authentication context (connection settings and the
    /// decrypted secret) or explains why the account cannot be used.
    pub fn auth_context(&self, connection_id: &str) -> IntegrationsResult<AuthContext> {
        let connection = self.connections.require(connection_id)?;
        let credential = self.connections.effective_credential(&connection)?;
        let Some(credential) = credential else {
            return Err(needs_update_error(&connection));
        };
        if !credential.has_secret || credential.status == CredentialStatus::NeedsUpdate {
            return Err(needs_update_error(&connection));
        }
        let Some(record) = self.repo.get_credential_record(&credential.id)? else {
            return Err(needs_update_error(&connection));
        };
        let credential = record.credential;
        if credential.status == CredentialStatus::NeedsUpdate {
            return Err(needs_update_error(&connection));
        }
        let Some(secret_blob) = record.secret_blob else {
            return Err(needs_update_error(&connection));
        };
        let password = match self.vault.decrypt(&secret_blob) {
            Ok(password) => password,
            Err(_) => {
                if !self.repo.reject_credential_if_current(
                    &connection,
                    &credential.id,
                    credential.revision,
                )? {
                    return Err(configuration_changed());
                }
                return Err(IntegrationError::NeedsUpdate {
                    message: "Секрет недоступен: обновите пароль".into(),
                });
            }
        };
        let signature = signature_of(&connection, &credential)?;
        Ok(AuthContext {
            connection,
            credential_id: credential.id,
            revision: credential.revision,
            username: credential.username,
            password,
            signature,
            last_url: Arc::new(Mutex::new(String::new())),
        })
    }

    /// Whether the settings used by `ctx` are still the current ones.
    pub fn is_current(&self, ctx: &AuthContext) -> bool {
        self.repo
            .auth_is_current(&ctx.connection, &ctx.credential_id, ctx.revision)
            .unwrap_or(false)
    }

    /// Applies a definite rejection only to the configuration that produced it.
    pub(crate) fn reject_password(&self, ctx: &AuthContext) -> IntegrationError {
        match self.repo.reject_credential_if_current(
            &ctx.connection,
            &ctx.credential_id,
            ctx.revision,
        ) {
            Ok(true) => invalid_password_error(ctx),
            Ok(false) => configuration_changed(),
            Err(error) => error,
        }
    }

    /// Returns a cached session or joins a shared exchange. The registry holds
    /// only weak references, so dropping the last waiter also drops the exchange.
    pub async fn get_session(
        self: &Arc<Self>,
        ctx: &AuthContext,
        cancel: Option<&CancellationToken>,
    ) -> IntegrationsResult<AuthSession> {
        ensure_active(cancel)?;
        let key = format!("{}:{}", ctx.connection.id, ctx.signature);
        let flight = {
            // Look up the cache first, then repeat under the registry lock if
            // needed by reusing any flight created while the cache was read.
            if let Some(session) = self.load(ctx)? {
                return Ok(session);
            }
            let mut flights = self.flights.lock().expect("flights");
            if let Some(flight) = flights.get(&key).and_then(Weak::upgrade) {
                flight
            } else {
                flights.retain(|_, flight| flight.strong_count() != 0);
                let auth = Arc::clone(self);
                let mut login_ctx = ctx.clone();
                login_ctx.last_url = Arc::default();
                // A flight may have finished between the cache read and taking
                // the registry lock, so check the cache again before logging in.
                let exchange = async move {
                    let result = match auth.load(&login_ctx) {
                        Ok(Some(session)) => Ok(session),
                        Ok(None) => auth.login(&login_ctx).await,
                        Err(error) => Err(error),
                    };
                    (result, login_ctx.last_url())
                }
                .boxed()
                .shared();
                let flight = Arc::new(LoginFlight {
                    exchange,
                    result: OnceLock::new(),
                });
                flights.insert(key, Arc::downgrade(&flight));
                flight
            }
        };
        let (result, url) = match cancel {
            Some(token) => tokio::select! {
                biased;
                _ = token.cancelled() => return Err(IntegrationError::Cancelled),
                result = flight.exchange.clone() => result,
            },
            None => flight.exchange.clone().await,
        };
        ensure_active(cancel)?;
        if let Some(url) = url.as_deref() {
            ctx.record_url(url);
        }
        flight
            .result
            .get_or_init(|| match result {
                Ok(session) => {
                    if url.is_some() {
                        self.save_session(ctx, &session)?;
                    }
                    Ok(session)
                }
                Err(error) if error.code() == "invalid_credentials" => {
                    Err(self.reject_password(ctx))
                }
                Err(error) => Err(error),
            })
            .clone()
    }

    /// Performs one login according to the connection strategy.
    pub async fn login(&self, ctx: &AuthContext) -> IntegrationsResult<AuthSession> {
        let names = strategy_names(&ctx.connection);
        for name in names {
            let outcome = match name.as_str() {
                "basic" => self.basic_login(ctx).await,
                "form" => self.form_login(ctx).await,
                "token" => self.token_login(ctx).await,
                _ => {
                    return Err(IntegrationError::UnsupportedAuth {
                        message: UNSUPPORTED_STRATEGY_MESSAGE.into(),
                    });
                }
            };
            match outcome {
                Ok(session) => return Ok(session),
                Err(error) if error.code() == "unsupported_auth" => continue,
                Err(error) => return Err(error),
            }
        }
        Err(IntegrationError::UnsupportedAuth {
            message: NO_STRATEGY_MESSAGE.into(),
        })
    }

    /// Sends one authenticated request for a session, following same-origin
    /// redirects and collecting cookies into the session.
    pub async fn send(
        &self,
        ctx: &AuthContext,
        session: &mut AuthSession,
        path: &str,
        options: &RequestOptions,
    ) -> IntegrationsResult<HttpReply> {
        if !self.is_current(ctx) {
            return Err(IntegrationError::ConfigurationChanged {
                message: "Настройки или пароль изменились".into(),
            });
        }
        let config = &ctx.connection.auth_config;
        let url = request_url(&ctx.connection.base_url, path)?;
        let method = options.method.clone().unwrap_or_else(|| "GET".to_string());
        let timeout =
            Duration::from_millis(config.timeout_ms.map_or(DEFAULT_TIMEOUT_MS, u64::from));
        let rules = RedirectRules {
            base_url: &ctx.connection.base_url,
            timeout,
            invalid_password: config.invalid_password.as_ref(),
            invalid_session: config.invalid_session.as_ref(),
        };
        let strategy = session.strategy;
        let config_headers = config.headers.as_ref();
        let option_headers = &options.headers;
        ctx.record_url(&url);
        let reply = send_with_redirects(
            self.transport.as_ref(),
            &rules,
            &method,
            &url,
            options.body.as_deref(),
            options.cancel.as_ref(),
            Some(&mut session.cookies),
            move |target, cookies| {
                let mut headers: Vec<(String, String)> = Vec::new();
                if let Some(config_headers) = config_headers {
                    for (name, value) in config_headers {
                        if let Some(value) = value.as_str() {
                            merge_header(&mut headers, name, value);
                        }
                    }
                }
                for (name, value) in option_headers {
                    merge_header(&mut headers, name, value);
                }
                for (name, value) in strategy_headers(ctx, strategy, cookies, target)? {
                    merge_header(&mut headers, &name, &value);
                }
                Ok(headers)
            },
        )
        .await?;
        ctx.record_url(&reply.url);
        Ok(reply)
    }

    /// Stores the encrypted session if its configuration is still current.
    pub fn save_session(&self, ctx: &AuthContext, session: &AuthSession) -> IntegrationsResult<()> {
        let encoded =
            serde_json::to_string(session).map_err(|error| IntegrationError::Internal {
                message: error.to_string(),
            })?;
        let blob = self.vault.encrypt(&encoded)?;
        if !self.repo.save_session_if_current(
            &ctx.connection,
            &ctx.credential_id,
            ctx.revision,
            &blob,
        )? {
            return Err(IntegrationError::ConfigurationChanged {
                message: "Настройки или пароль изменились во время входа. Повторите запрос".into(),
            });
        }
        Ok(())
    }

    /// Clears the stored session when it is still the one that failed.
    pub fn clear_session(
        &self,
        ctx: &AuthContext,
        session: &AuthSession,
    ) -> IntegrationsResult<()> {
        while let Some((current, record)) = self.load_record(ctx)? {
            if current.id != session.id || self.repo.clear_session_if_matches(&record)? {
                break;
            }
        }
        Ok(())
    }

    fn load(&self, ctx: &AuthContext) -> IntegrationsResult<Option<AuthSession>> {
        Ok(self.load_record(ctx)?.map(|(session, _)| session))
    }

    fn load_record(
        &self,
        ctx: &AuthContext,
    ) -> IntegrationsResult<Option<(AuthSession, SessionRecord)>> {
        let Some(record) = self.repo.load_session(&ctx.connection.id)? else {
            return Ok(None);
        };
        if record.credential_id != ctx.credential_id || record.credential_revision != ctx.revision {
            return Ok(None);
        }
        if record
            .expires_at
            .as_deref()
            .and_then(parse_timestamp_ms)
            .is_some_and(|expires| expires <= cookies::now_ms())
        {
            return Ok(None);
        }
        let session = self
            .vault
            .decrypt(&record.secret_blob)
            .ok()
            .and_then(|encoded| serde_json::from_str::<AuthSession>(&encoded).ok());
        let Some(session) = session else {
            if !self.repo.clear_session_if_matches(&record)? {
                return Ok(None);
            }
            if !self.repo.reject_credential_if_current(
                &ctx.connection,
                &ctx.credential_id,
                ctx.revision,
            )? {
                return Err(configuration_changed());
            }
            return Err(IntegrationError::NeedsUpdate {
                message: "Сессия недоступна: обновите пароль".into(),
            });
        };
        Ok(Some((session, record)))
    }

    async fn basic_login(&self, ctx: &AuthContext) -> IntegrationsResult<AuthSession> {
        let mut session = AuthSession {
            id: Uuid::new_v4().to_string(),
            strategy: SessionStrategy::Basic,
            cookies: Vec::new(),
        };
        let path = ctx.connection.auth_config.check_path.clone();
        let reply = self
            .send(ctx, &mut session, &path, &RequestOptions::default())
            .await?;
        let allow_basic_fallback = ctx.connection.auth_strategy == AuthStrategy::Auto
            && strategies_include_form(&ctx.connection.auth_config);
        self.verify(&reply, ctx, allow_basic_fallback)?;
        Ok(session)
    }

    async fn form_login(&self, ctx: &AuthContext) -> IntegrationsResult<AuthSession> {
        let config = &ctx.connection.auth_config;
        let mut session = AuthSession {
            id: Uuid::new_v4().to_string(),
            strategy: SessionStrategy::Form,
            cookies: Vec::new(),
        };
        let mut pairs: Vec<(String, String)> = config
            .fields
            .as_ref()
            .map(|fields| {
                fields
                    .iter()
                    .filter_map(|(name, value)| {
                        value
                            .as_str()
                            .map(|value| (name.clone(), value.to_string()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let username_field = config
            .username_field
            .as_ref()
            .and_then(Value::as_str)
            .unwrap_or_default();
        let password_field = config
            .password_field
            .as_ref()
            .and_then(Value::as_str)
            .unwrap_or_default();
        set_form_pair(&mut pairs, username_field, &ctx.username);
        set_form_pair(&mut pairs, password_field, &ctx.password);
        let mut headers = std::collections::BTreeMap::new();
        headers.insert(
            "Content-Type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        );
        let options = RequestOptions {
            method: Some("POST".to_string()),
            headers,
            body: Some(encode_form(&pairs)),
            cancel: None,
        };
        let login_path = config.login_path.clone().unwrap_or_default();
        let reply = self.send(ctx, &mut session, &login_path, &options).await?;
        if reply.status == 401 || response_rules::matches(&reply, config.invalid_password.as_ref())?
        {
            return Err(invalid_password_error(ctx));
        }
        if reply.status == 403 {
            return Err(IntegrationError::Forbidden {
                message: "Нет прав доступа".into(),
            });
        }
        if !(200..300).contains(&reply.status) || session.cookies.is_empty() {
            return Err(IntegrationError::UnsupportedAuth {
                message: "Способ входа не подходит".into(),
            });
        }
        let check_path = config.check_path.clone();
        let reply = self
            .send(ctx, &mut session, &check_path, &RequestOptions::default())
            .await?;
        self.verify(&reply, ctx, false)?;
        Ok(session)
    }

    async fn token_login(&self, ctx: &AuthContext) -> IntegrationsResult<AuthSession> {
        let mut session = AuthSession {
            id: Uuid::new_v4().to_string(),
            strategy: SessionStrategy::Token,
            cookies: Vec::new(),
        };
        let path = ctx.connection.auth_config.check_path.clone();
        let reply = self
            .send(ctx, &mut session, &path, &RequestOptions::default())
            .await?;
        self.verify(&reply, ctx, false)?;
        Ok(session)
    }

    fn verify(
        &self,
        reply: &HttpReply,
        ctx: &AuthContext,
        allow_basic_fallback: bool,
    ) -> IntegrationsResult<()> {
        let config = &ctx.connection.auth_config;
        if response_rules::matches(reply, config.invalid_password.as_ref())?
            || (reply.status == 401 && !allow_basic_fallback)
        {
            return Err(invalid_password_error(ctx));
        }
        if reply.status == 403 {
            return Err(IntegrationError::Forbidden {
                message: "Нет прав доступа".into(),
            });
        }
        if response_rules::is_auth_error(reply, config)? || !(200..300).contains(&reply.status) {
            return Err(IntegrationError::UnsupportedAuth {
                message: "Способ входа не подходит".into(),
            });
        }
        Ok(())
    }
}

pub(crate) fn ensure_active(cancel: Option<&CancellationToken>) -> IntegrationsResult<()> {
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err(IntegrationError::Cancelled);
    }
    Ok(())
}

pub(crate) fn configuration_changed() -> IntegrationError {
    IntegrationError::ConfigurationChanged {
        message: "Настройки или пароль изменились. Повторите запрос".into(),
    }
}

fn invalid_password_error(ctx: &AuthContext) -> IntegrationError {
    let message = if ctx.connection.auth_strategy == AuthStrategy::Token {
        "Токен недействителен. Обновите токен"
    } else {
        "Неверные данные учётки. Обновите пароль"
    };
    IntegrationError::InvalidCredentials {
        message: message.into(),
    }
}

fn needs_update_error(connection: &IntegrationConnection) -> IntegrationError {
    let message = if connection.auth_strategy == AuthStrategy::Token {
        "Обновите токен"
    } else {
        "Обновите пароль учётки"
    };
    IntegrationError::NeedsUpdate {
        message: message.into(),
    }
}

fn signature_of(
    connection: &IntegrationConnection,
    credential: &IntegrationCredential,
) -> IntegrationsResult<String> {
    serde_json::to_string(&json!([
        &connection.base_url,
        &connection.auth_strategy,
        &connection.auth_config,
        &connection.credential_mode,
        &connection.organization_id,
        &credential.id,
        credential.revision,
    ]))
    .map_err(|error| IntegrationError::Internal {
        message: error.to_string(),
    })
}

fn strategy_names(connection: &IntegrationConnection) -> Vec<String> {
    match connection.auth_strategy {
        AuthStrategy::Auto => connection
            .auth_config
            .strategies
            .as_ref()
            .and_then(Value::as_array)
            .map(|entries| {
                entries
                    .iter()
                    .filter_map(|entry| entry.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default(),
        AuthStrategy::Basic => vec!["basic".to_string()],
        AuthStrategy::Form => vec!["form".to_string()],
        AuthStrategy::Token => vec!["token".to_string()],
        AuthStrategy::Browser => vec!["browser".to_string()],
        AuthStrategy::ApiLogin => vec!["api-login".to_string()],
    }
}

fn strategies_include_form(config: &AuthConfig) -> bool {
    config
        .strategies
        .as_ref()
        .and_then(Value::as_array)
        .is_some_and(|entries| entries.iter().any(|entry| entry == "form"))
}

fn merge_header(headers: &mut Vec<(String, String)>, name: &str, value: &str) {
    if let Some(existing) = headers.iter_mut().find(|(header, _)| header == name) {
        existing.1 = value.to_string();
    } else {
        headers.push((name.to_string(), value.to_string()));
    }
}

fn strategy_headers(
    ctx: &AuthContext,
    strategy: SessionStrategy,
    cookies: &[Cookie],
    url: &Url,
) -> IntegrationsResult<Vec<(String, String)>> {
    match strategy {
        SessionStrategy::Basic => {
            let pair = format!("{}:{}", ctx.username, ctx.password);
            Ok(vec![(
                "Authorization".to_string(),
                format!("Basic {}", base64(pair.as_bytes())),
            )])
        }
        SessionStrategy::Form => {
            let now = cookies::now_ms();
            Ok(cookies::cookie_header(cookies, url, now)
                .map(|value| vec![("Cookie".to_string(), value)])
                .unwrap_or_default())
        }
        SessionStrategy::Token => {
            if url.origin().ascii_serialization() != ctx.connection.base_url {
                return Err(IntegrationError::UnsupportedAuth {
                    message: "Token must stay on the service origin".into(),
                });
            }
            let config = &ctx.connection.auth_config;
            let Some(header) = config
                .token_header
                .as_deref()
                .filter(|header| !header.is_empty())
            else {
                return Err(IntegrationError::InvalidCredentials {
                    message: "Invalid token".into(),
                });
            };
            if ctx.password.contains(['\r', '\n', '\0']) {
                return Err(IntegrationError::InvalidCredentials {
                    message: "Invalid token".into(),
                });
            }
            let prefix = config.token_prefix.clone().unwrap_or_default();
            Ok(vec![(
                header.to_string(),
                format!("{prefix}{}", ctx.password),
            )])
        }
    }
}

fn set_form_pair(pairs: &mut Vec<(String, String)>, name: &str, value: &str) {
    if let Some(existing) = pairs.iter_mut().find(|(field, _)| field == name) {
        existing.1 = value.to_string();
    } else {
        pairs.push((name.to_string(), value.to_string()));
    }
}

/// `application/x-www-form-urlencoded` serialization of `URLSearchParams`.
fn encode_form(pairs: &[(String, String)]) -> String {
    pairs
        .iter()
        .map(|(name, value)| format!("{}={}", form_encode(name), form_encode(value)))
        .collect::<Vec<String>>()
        .join("&")
}

fn form_encode(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => {
                encoded.push(char::from(*byte));
            }
            b' ' => encoded.push('+'),
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

/// Standard base64 encoding with padding.
fn base64(input: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut encoded = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let first = chunk[0];
        let second = chunk.get(1).copied().unwrap_or(0);
        let third = chunk.get(2).copied().unwrap_or(0);
        encoded.push(char::from(ALPHABET[usize::from(first >> 2)]));
        encoded.push(char::from(
            ALPHABET[usize::from((first & 0b11) << 4 | second >> 4)],
        ));
        if chunk.len() > 1 {
            encoded.push(char::from(
                ALPHABET[usize::from((second & 0b1111) << 2 | third >> 6)],
            ));
        } else {
            encoded.push('=');
        }
        if chunk.len() > 2 {
            encoded.push(char::from(ALPHABET[usize::from(third & 0b11_1111)]));
        } else {
            encoded.push('=');
        }
    }
    encoded
}

/// Parses an ISO-8601/SQLite timestamp into epoch milliseconds. An
/// unparseable value yields `None`, which callers treat as "not expired"
/// (matching `Date.parse(...) <= Date.now()` being false for `NaN`).
fn parse_timestamp_ms(value: &str) -> Option<f64> {
    let value = value.trim();
    let separator = value.find(['T', ' '])?;
    let (date, time_with_zone) = value.split_at(separator);
    let mut date_fields = date.split('-');
    let year: i64 = date_fields.next()?.parse().ok()?;
    let month: i64 = date_fields.next()?.parse().ok()?;
    let day: i64 = date_fields.next()?.parse().ok()?;
    if date_fields.next().is_some() {
        return None;
    }
    let (clock, offset_seconds) = split_zone(&time_with_zone[1..])?;
    let (hour, minute, second, millis) = parse_clock(clock)?;
    if !(1..=31).contains(&day)
        || !(1..=12).contains(&month)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    let days = days_from_civil(year, month, day);
    let seconds = days * 86_400 + hour * 3_600 + minute * 60 + second - offset_seconds;
    Some(seconds as f64 * 1000.0 + millis as f64)
}

fn split_zone(value: &str) -> Option<(&str, i64)> {
    if let Some(clock) = value.strip_suffix('Z') {
        return Some((clock, 0));
    }
    if let Some((index, _)) = value
        .char_indices()
        .rev()
        .find(|(_, character)| *character == '+' || *character == '-')
    {
        let (clock, zone) = value.split_at(index);
        let sign = if zone.starts_with('-') { -1 } else { 1 };
        let mut fields = zone[1..].split(':');
        let hours: i64 = fields.next()?.parse().ok()?;
        let minutes: i64 = fields.next().unwrap_or("0").parse().ok()?;
        return Some((clock, sign * (hours * 3_600 + minutes * 60)));
    }
    Some((value, 0))
}

fn parse_clock(value: &str) -> Option<(i64, i64, i64, i64)> {
    let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
    let mut fields = whole.split(':');
    let hour: i64 = fields.next()?.parse().ok()?;
    let minute: i64 = fields.next()?.parse().ok()?;
    let second: i64 = fields.next()?.parse().ok()?;
    if fields.next().is_some() {
        return None;
    }
    let millis = if fraction.is_empty() {
        0
    } else {
        let mut digits: String = fraction.chars().take(3).collect();
        while digits.len() < 3 {
            digits.push('0');
        }
        digits.parse().ok()?
    };
    Some((hour, minute, second, millis))
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let day_of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::ReqwestTransport;
    use crate::models::{ConnectionCheckStatus, CredentialStatus};
    use crate::repositories::sqlite::SqliteIntegrationsRepository;
    use crate::repositories::NoopUsageChecker;
    use crate::test_support::{Fixture, Response, TestServer};
    use plangent_platform::secrets::{InMemoryVault, SecretResult, VaultKind};
    use serde_json::json;

    const BASIC_USER: &str = "Basic YWxpY2U6c2VjcmV0";

    fn save_credential(fixture: &Fixture) -> String {
        let credential = fixture
            .integrations
            .save_credential(json!({ "name": "Account", "username": "alice" }), None)
            .expect("credential");
        fixture
            .integrations
            .set_password(&credential.id, "secret")
            .expect("password");
        credential.id
    }

    fn save_connection(
        fixture: &Fixture,
        base_url: &str,
        credential_id: &str,
        strategy: &str,
        config: Value,
    ) -> String {
        fixture
            .integrations
            .save_connection(
                json!({
                    "name": "Service",
                    "base_url": base_url,
                    "credential_mode": "credential",
                    "credential_id": credential_id,
                    "auth_strategy": strategy,
                    "auth_config": config,
                }),
                None,
            )
            .expect("connection")
            .id
    }

    fn assert_error(error: &IntegrationError, code: &str, status: u16) {
        assert_eq!(error.code(), code, "unexpected error: {error}");
        assert_eq!(error.status(), status, "unexpected error: {error}");
    }

    struct ObservedVault {
        inner: InMemoryVault,
        after_encrypt: Mutex<Option<Box<dyn FnOnce() + Send>>>,
        after_decrypt: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    }

    impl SecretVault for ObservedVault {
        fn kind(&self) -> VaultKind {
            self.inner.kind()
        }

        fn is_available(&self) -> bool {
            self.inner.is_available()
        }

        fn encrypt(&self, plain: &str) -> SecretResult<Vec<u8>> {
            let result = self.inner.encrypt(plain)?;
            let callback = self.after_encrypt.lock().expect("vault callback").take();
            if let Some(callback) = callback {
                callback();
            }
            Ok(result)
        }

        fn decrypt(&self, blob: &[u8]) -> SecretResult<String> {
            let plain = self.inner.decrypt(blob)?;
            let callback = self.after_decrypt.lock().expect("vault callback").take();
            if let Some(callback) = callback {
                callback();
            }
            Ok(plain)
        }
    }

    #[tokio::test]
    async fn updating_the_origin_during_encryption_cannot_restore_old_form_cookies() {
        let server = TestServer::start(|request| match request.path.as_str() {
            "/login" => Response::new(200).header("Set-Cookie", "sid=old; Path=/"),
            _ => Response::new(200),
        })
        .await;
        let vault = Arc::new(ObservedVault {
            inner: InMemoryVault::new(),
            after_encrypt: Mutex::new(None),
            after_decrypt: Mutex::new(None),
        });
        let fixture = Fixture::with_vault(vault.clone());
        let credential = save_credential(&fixture);
        let connection = save_connection(
            &fixture,
            &server.base_url,
            &credential,
            "form",
            json!({
                "check_path": "/user", "login_path": "/login",
                "username_field": "username", "password_field": "password"
            }),
        );
        let target = TestServer::start(|_| Response::new(200)).await;
        *vault.after_encrypt.lock().expect("vault callback") = Some(Box::new({
            let integrations = Arc::clone(&fixture.integrations);
            let connection = connection.clone();
            let origin = target.base_url.clone();
            move || {
                integrations
                    .save_connection(json!({ "base_url": origin }), Some(&connection))
                    .expect("change origin during session encryption");
            }
        }));
        let error = fixture
            .integrations
            .authenticated_request(&connection, "/data", RequestOptions::default())
            .await
            .expect_err("stale login");
        assert_error(&error, "configuration_changed", 409);
        let repo = SqliteIntegrationsRepository::new(fixture.db);
        assert!(repo
            .load_session(&connection)
            .expect("session row")
            .is_none());
    }

    #[tokio::test]
    async fn clearing_a_reencrypted_session_forces_a_new_login() {
        let server = TestServer::start(|request| match request.path.as_str() {
            "/login" => Response::new(200).header("Set-Cookie", "sid=abc; Path=/"),
            _ => Response::new(200),
        })
        .await;
        let vault = Arc::new(ObservedVault {
            inner: InMemoryVault::new(),
            after_encrypt: Mutex::new(None),
            after_decrypt: Mutex::new(None),
        });
        let fixture = Fixture::with_vault(vault.clone());
        let credential = save_credential(&fixture);
        let connection = save_connection(
            &fixture,
            &server.base_url,
            &credential,
            "form",
            json!({
                "check_path": "/user", "login_path": "/login",
                "username_field": "username", "password_field": "password"
            }),
        );
        let repo = Arc::new(SqliteIntegrationsRepository::new(fixture.db));
        let auth = Arc::new(AuthService::new(
            repo.clone(),
            vault.clone(),
            Arc::new(ReqwestTransport::new().expect("transport")),
            Arc::new(ConnectionsService::new(
                repo.clone(),
                Arc::new(NoopUsageChecker),
            )),
        ));
        let ctx = auth.auth_context(&connection).expect("auth context");
        let rejected = auth.get_session(&ctx, None).await.expect("initial login");
        let reencrypted = vault
            .encrypt(&serde_json::to_string(&rejected).expect("encoded session"))
            .expect("reencrypted session");
        let record = repo.load_session(&connection).unwrap().unwrap();
        assert_ne!(record.secret_blob, reencrypted);

        // Model a successful request saving the same session after the read.
        *vault.after_decrypt.lock().expect("vault callback") = Some(Box::new(move || {
            repo.save_session(
                &record.connection_id,
                &record.credential_id,
                record.credential_revision,
                &reencrypted,
            )
            .expect("concurrent session write");
        }));
        auth.clear_session(&ctx, &rejected).expect("clear session");
        let fresh = auth.get_session(&ctx, None).await.expect("fresh login");

        assert_ne!(rejected.id, fresh.id);
        assert_eq!(server.count("POST", "/login"), 2);
    }

    #[tokio::test]
    async fn basic_authentication_uses_the_authorization_header_and_caches_the_session() {
        let server = TestServer::start(|request| {
            if request.header("authorization") == Some(BASIC_USER) {
                Response::json(200, &json!({ "ok": true }))
            } else {
                Response::new(401)
            }
        })
        .await;
        let fixture = Fixture::new();
        let credential = save_credential(&fixture);
        let connection = save_connection(
            &fixture,
            &server.base_url,
            &credential,
            "basic",
            json!({ "check_path": "/user" }),
        );

        let first = fixture
            .integrations
            .authenticated_request(&connection, "/user", RequestOptions::default())
            .await
            .expect("first request");
        let second = fixture
            .integrations
            .authenticated_request(&connection, "/user", RequestOptions::default())
            .await
            .expect("second request");

        assert_eq!(first.status, 200);
        assert_eq!(second.status, 200);
        // The first request logs in (check_path) and fetches the target; the
        // second reuses the cached session and only fetches the target.
        assert_eq!(server.count("GET", "/user"), 3);
        // The second request reused the cached session without a new login.
        assert!(server
            .requests
            .lock()
            .expect("requests")
            .iter()
            .all(|request| request.header("authorization") == Some(BASIC_USER)));
    }

    #[tokio::test]
    async fn form_login_posts_fields_then_uses_cookies() {
        let server =
            TestServer::start(
                |request| match (request.method.as_str(), request.path.as_str()) {
                    ("POST", "/login") => {
                        assert_eq!(
                            request.body, "login=Sign+in&user=alice&pass=secret",
                            "form body must match URLSearchParams"
                        );
                        Response::new(302)
                            .header("Set-Cookie", "sid=abc; Path=/")
                            .header("Location", "/user")
                    }
                    ("GET", "/user") if request.header("cookie") == Some("sid=abc") => {
                        Response::json(200, &json!({ "ok": true }))
                    }
                    _ => Response::new(401),
                },
            )
            .await;
        let fixture = Fixture::new();
        let credential = save_credential(&fixture);
        let connection = save_connection(
            &fixture,
            &server.base_url,
            &credential,
            "form",
            json!({
                "check_path": "/user",
                "login_path": "/login",
                "username_field": "user",
                "password_field": "pass",
                "fields": { "login": "Sign in" }
            }),
        );

        let reply = fixture
            .integrations
            .authenticated_request(&connection, "/user", RequestOptions::default())
            .await
            .expect("request");
        assert_eq!(reply.status, 200);
        assert_eq!(server.count("POST", "/login"), 1);
        // The login redirect, the login's own check and the target request.
        assert_eq!(server.count("GET", "/user"), 3);
    }

    #[tokio::test]
    async fn token_strategy_supports_custom_headers_and_bearer_prefixes() {
        for (header, prefix, expected) in [
            ("X-Access-Key", "", "secret"),
            ("Authorization", "Bearer ", "Bearer secret"),
        ] {
            let server = TestServer::start(move |request| {
                if request.header(header) == Some(expected) {
                    Response::json(200, &json!({ "ok": true }))
                } else {
                    Response::new(401)
                }
            })
            .await;
            let fixture = Fixture::new();
            let credential = save_credential(&fixture);
            let connection = save_connection(
                &fixture,
                &server.base_url,
                &credential,
                "token",
                json!({
                    "check_path": "/user",
                    "token_header": header,
                    "token_prefix": prefix
                }),
            );

            let reply = fixture
                .integrations
                .authenticated_request(&connection, "/user", RequestOptions::default())
                .await
                .expect("token request");
            assert_eq!(reply.status, 200, "header {header}");
            // Token login checks the path, then the request fetches it again.
            assert_eq!(server.requests.lock().expect("requests").len(), 2);
        }
    }

    #[tokio::test]
    async fn auto_stops_at_a_definite_password_rejection() {
        let server =
            TestServer::start(
                |request| match (request.method.as_str(), request.path.as_str()) {
                    ("GET", "/user") => Response::new(401),
                    ("POST", "/login") => Response::new(200),
                    _ => Response::new(404),
                },
            )
            .await;
        let fixture = Fixture::new();
        let credential = save_credential(&fixture);
        let connection = save_connection(
            &fixture,
            &server.base_url,
            &credential,
            "auto",
            json!({
                "check_path": "/user",
                "strategies": ["basic", "form"],
                "login_path": "/login",
                "username_field": "user",
                "password_field": "pass",
                "invalid_password": { "statuses": [401] }
            }),
        );

        let error = fixture
            .integrations
            .authenticated_request(&connection, "/user", RequestOptions::default())
            .await
            .expect_err("rejected password");
        assert_error(&error, "invalid_credentials", 401);
        assert_eq!(error.to_string(), "Неверные данные учётки. Обновите пароль");
        // A definite rejection stops the fallback chain.
        assert_eq!(server.count("POST", "/login"), 0);
        let stored = fixture
            .integrations
            .get_credential(&credential)
            .expect("credential")
            .expect("credential exists");
        assert_eq!(stored.status, CredentialStatus::NeedsUpdate);
    }

    #[tokio::test]
    async fn auto_falls_back_from_basic_to_form() {
        let server =
            TestServer::start(
                |request| match (request.method.as_str(), request.path.as_str()) {
                    ("GET", "/user") if request.header("authorization").is_some() => {
                        Response::new(401)
                    }
                    ("GET", "/user") if request.header("cookie") == Some("sid=abc") => {
                        Response::json(200, &json!({ "ok": true }))
                    }
                    ("POST", "/login") => Response::new(302)
                        .header("Set-Cookie", "sid=abc; Path=/")
                        .header("Location", "/user"),
                    _ => Response::new(401),
                },
            )
            .await;
        let fixture = Fixture::new();
        let credential = save_credential(&fixture);
        let connection = save_connection(
            &fixture,
            &server.base_url,
            &credential,
            "auto",
            json!({
                "check_path": "/user",
                "strategies": ["basic", "form"],
                "login_path": "/login",
                "username_field": "user",
                "password_field": "pass"
            }),
        );

        let reply = fixture
            .integrations
            .authenticated_request(&connection, "/user", RequestOptions::default())
            .await
            .expect("fallback login");
        assert_eq!(reply.status, 200);
        assert_eq!(server.count("POST", "/login"), 1);
        // The first basic check was rejected; the form login then checked.
        let basic_checks = server
            .requests
            .lock()
            .expect("requests")
            .iter()
            .filter(|request| request.header("authorization").is_some())
            .count();
        assert_eq!(basic_checks, 1);
        // Basic check, login redirect, login's own check and the target.
        assert_eq!(server.count("GET", "/user"), 4);
    }

    #[tokio::test]
    async fn interactive_strategies_are_not_supported() {
        for strategy in ["browser", "api-login"] {
            let server = TestServer::start(|_| Response::json(200, &json!({}))).await;
            let fixture = Fixture::new();
            let credential = save_credential(&fixture);
            let connection = save_connection(
                &fixture,
                &server.base_url,
                &credential,
                strategy,
                json!({ "check_path": "/user" }),
            );
            let error = fixture
                .integrations
                .authenticated_request(&connection, "/user", RequestOptions::default())
                .await
                .expect_err("unsupported strategy");
            assert_error(&error, "unsupported_auth", 422);
            assert_eq!(
                error.to_string(),
                "Этот способ входа пока не поддерживается"
            );
            assert!(server.requests.lock().expect("requests").is_empty());
        }
    }

    #[tokio::test]
    async fn missing_or_unreadable_credentials_require_an_update() {
        let server = TestServer::start(|_| Response::json(200, &json!({}))).await;
        let fixture = Fixture::new();

        // Inherit without an organization default: no account at all.
        let inherit = fixture
            .integrations
            .save_connection(
                json!({
                    "name": "Inherit",
                    "base_url": server.base_url,
                    "auth_strategy": "basic",
                    "auth_config": { "check_path": "/user" }
                }),
                None,
            )
            .expect("connection");
        let error = fixture
            .integrations
            .authenticated_request(&inherit.id, "/user", RequestOptions::default())
            .await
            .expect_err("missing credential");
        assert_error(&error, "needs_update", 409);
        assert_eq!(error.to_string(), "Обновите пароль учётки");

        // Token wording differs. `inherit` has no account either.
        let token = fixture
            .integrations
            .save_connection(
                json!({
                    "name": "Token",
                    "base_url": server.base_url,
                    "auth_strategy": "token",
                    "auth_config": { "check_path": "/user", "token_header": "X-Token" }
                }),
                None,
            )
            .expect("token connection")
            .id;
        let error = fixture
            .integrations
            .authenticated_request(&token, "/user", RequestOptions::default())
            .await
            .expect_err("missing token credential");
        assert_eq!(error.to_string(), "Обновите токен");

        // A credential without a secret is unusable even in `credential` mode.
        let empty = fixture
            .integrations
            .save_credential(json!({ "name": "Empty", "username": "alice" }), None)
            .expect("credential");
        let connection = save_connection(
            &fixture,
            &server.base_url,
            &empty.id,
            "basic",
            json!({ "check_path": "/user" }),
        );
        let error = fixture
            .integrations
            .authenticated_request(&connection, "/user", RequestOptions::default())
            .await
            .expect_err("credential without secret");
        assert_error(&error, "needs_update", 409);
        assert!(server.requests.lock().expect("requests").is_empty());
    }

    #[tokio::test]
    async fn a_foreign_ciphertext_marks_the_credential_for_update() {
        let server = TestServer::start(|_| Response::json(200, &json!({}))).await;
        let fixture = Fixture::new();
        let credential = fixture
            .integrations
            .save_credential(json!({ "name": "Account", "username": "alice" }), None)
            .expect("credential");
        let other_vault = std::sync::Arc::new(InMemoryVault::new());
        fixture
            .integrations
            .set_password_with(&credential.id, "secret", other_vault.as_ref())
            .expect("foreign password");
        let connection = save_connection(
            &fixture,
            &server.base_url,
            &credential.id,
            "basic",
            json!({ "check_path": "/user" }),
        );

        let error = fixture
            .integrations
            .authenticated_request(&connection, "/user", RequestOptions::default())
            .await
            .expect_err("undecryptable secret");
        assert_error(&error, "needs_update", 409);
        assert_eq!(error.to_string(), "Секрет недоступен: обновите пароль");
        let stored = fixture
            .integrations
            .get_credential(&credential.id)
            .expect("credential")
            .expect("credential exists");
        assert_eq!(stored.status, CredentialStatus::NeedsUpdate);
        let connection_row = fixture
            .integrations
            .get_connection(&connection)
            .expect("connection")
            .expect("connection exists");
        // `mark_needs_update` also flags every dependent connection.
        assert_eq!(
            connection_row.last_check_status,
            ConnectionCheckStatus::NeedsUpdate
        );
    }

    #[test]
    fn form_encoding_matches_url_search_params() {
        assert_eq!(form_encode("Sign in"), "Sign+in");
        assert_eq!(form_encode("a&b=c"), "a%26b%3Dc");
        assert_eq!(form_encode("*-._~"), "*-._%7E");
        assert_eq!(
            form_encode("привет"),
            "%D0%BF%D1%80%D0%B8%D0%B2%D0%B5%D1%82"
        );
    }

    #[test]
    fn base64_pads_to_a_multiple_of_four() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"a"), "YQ==");
        assert_eq!(base64(b"ab"), "YWI=");
        assert_eq!(base64(b"abc"), "YWJj");
        assert_eq!(base64(b"alice:secret"), "YWxpY2U6c2VjcmV0");
    }

    #[test]
    fn timestamps_parse_sqlite_iso_and_offsets() {
        assert_eq!(parse_timestamp_ms("1970-01-01T00:00:00Z"), Some(0.0));
        assert_eq!(parse_timestamp_ms("1970-01-01 00:00:01"), Some(1_000.0));
        assert_eq!(parse_timestamp_ms("1970-01-01T01:00:00+01:00"), Some(0.0));
        assert_eq!(parse_timestamp_ms("1970-01-01T00:00:00.250Z"), Some(250.0));
        assert_eq!(parse_timestamp_ms("not a date"), None);
        assert_eq!(parse_timestamp_ms("1970-13-01T00:00:00Z"), None);
    }
}
