//! Authenticated requests and connection checks.
//!
//! Ported one-to-one from `server/core/integrations/http-client.ts`. The
//! service composes [`AuthService`] (context, sessions, logins) with
//! [`ConnectionsService`] (connection lookups) and records check results in
//! the repository. It never builds SQL and never talks to the vault directly.

use std::sync::Arc;

use serde_json::Value;

use crate::http::response_rules;
use crate::models::{
    AuthConfig, CheckResultKey, ConnectionCheck, ConnectionCheckStatus, HttpReply,
    IntegrationError, IntegrationsResult, RequestOptions, SessionStrategy,
};
use crate::repositories::IntegrationsRepository;
use crate::services::auth::{configuration_changed, ensure_active, AuthContext, AuthService};
use crate::services::connections::ConnectionsService;
use crate::services::validation::request_url;

/// Requests and checks on top of authentication.
pub struct RequestsService {
    repo: Arc<dyn IntegrationsRepository>,
    auth: Arc<AuthService>,
    connections: Arc<ConnectionsService>,
}

impl RequestsService {
    /// Wraps the repository, authentication and connection lookups.
    pub fn new(
        repo: Arc<dyn IntegrationsRepository>,
        auth: Arc<AuthService>,
        connections: Arc<ConnectionsService>,
    ) -> Self {
        Self {
            repo,
            auth,
            connections,
        }
    }

    /// Sends an authenticated request, relogging once when the session is
    /// rejected, and classifies the response.
    ///
    /// Cancellation is propagated unchanged so the Node adapter can restore
    /// the caller's `AbortError`; it never invalidates the account.
    pub async fn authenticated_request(
        &self,
        connection_id: &str,
        path: &str,
        options: RequestOptions,
    ) -> IntegrationsResult<HttpReply> {
        ensure_active(options.cancel.as_ref())?;
        let connection = self.connections.require(connection_id)?;
        let target = request_url(&connection.base_url, path)?;
        let mut context: Option<AuthContext> = None;
        let mut last_url = target.clone();

        let outcome = self
            .request(connection_id, path, &options, &mut context, &mut last_url)
            .await;
        match outcome {
            Ok(reply) => Ok(reply),
            Err(error) => {
                // Login errors carry no URL of their own; report the last URL
                // attempted (the login page for a rejected password), exactly
                // like `ctx.last_url` in the TypeScript implementation.
                let url = context
                    .as_ref()
                    .and_then(|ctx| ctx.last_url())
                    .unwrap_or_else(|| last_url.clone());
                Err(wrap_http(error, &url))
            }
        }
    }

    /// Checks a connection: verifies the account, extracts the user name and
    /// optional diagnostics, and records the result.
    pub async fn check_connection(
        &self,
        connection_id: &str,
    ) -> IntegrationsResult<ConnectionCheck> {
        let connection = self.connections.require(connection_id)?;
        let credential = self.connections.effective_credential(&connection)?;
        let config = connection.auth_config.clone();

        let mut result = match self.check_credentials(connection_id, &config).await {
            Ok(result) => result,
            Err(IntegrationError::Http { source, url, .. }) => ConnectionCheck {
                ok: false,
                status: source.code().to_string(),
                message: source.to_string(),
                url,
                user: None,
                version: None,
                token_expires_at: None,
            },
            Err(error) => return Err(error),
        };

        if result.ok {
            for detail in config.check_details.iter().flatten() {
                let reply = match self
                    .authenticated_request(connection_id, &detail.path, RequestOptions::default())
                    .await
                {
                    Ok(reply) => reply,
                    Err(error) => {
                        if ignored_detail_error(&error) {
                            continue;
                        }
                        return Err(error);
                    }
                };
                let Ok(value) = serde_json::from_str::<Value>(&reply.body) else {
                    continue;
                };
                if let Some(value) = navigate(&value, &detail.value_path).and_then(Value::as_str) {
                    match detail.result_key {
                        CheckResultKey::Version => {
                            result.version = Some(value.to_string());
                        }
                        CheckResultKey::TokenExpiresAt => {
                            result.token_expires_at = Some(value.to_string());
                        }
                    }
                    result.message.push_str(" · ");
                    result.message.push_str(&detail.label);
                    result.message.push(' ');
                    result.message.push_str(value);
                }
            }
        }

        if result.status != "configuration_changed" {
            let status = if result.ok {
                ConnectionCheckStatus::Ok
            } else if matches!(
                result.status.as_str(),
                "needs_update" | "invalid_credentials"
            ) {
                ConnectionCheckStatus::NeedsUpdate
            } else {
                ConnectionCheckStatus::Error
            };
            if let Some(credential) = credential {
                if !self.repo.record_connection_check_if_current(
                    &connection,
                    &credential.id,
                    credential.revision,
                    status,
                    &result.message,
                )? {
                    let error = configuration_changed();
                    result = ConnectionCheck {
                        ok: false,
                        status: error.code().to_string(),
                        message: error.to_string(),
                        url: result.url,
                        user: None,
                        version: None,
                        token_expires_at: None,
                    };
                }
            } else {
                self.repo
                    .record_connection_check(connection_id, status, &result.message)?;
            }
        }
        Ok(result)
    }

    async fn request(
        &self,
        connection_id: &str,
        path: &str,
        options: &RequestOptions,
        context: &mut Option<AuthContext>,
        last_url: &mut String,
    ) -> IntegrationsResult<HttpReply> {
        let ctx = self.auth.auth_context(connection_id)?;
        let config = ctx.connection.auth_config.clone();
        *last_url = request_url(&ctx.connection.base_url, path)?;
        *context = Some(ctx.clone());

        let mut session = self.auth.get_session(&ctx, options.cancel.as_ref()).await?;
        let mut reply = self.auth.send(&ctx, &mut session, path, options).await?;
        ensure_active(options.cancel.as_ref())?;
        if response_rules::matches(&reply, config.invalid_password.as_ref())?
            || (session.strategy == SessionStrategy::Token && reply.status == 401)
        {
            return Err(self.auth.reject_password(&ctx));
        }
        if response_rules::is_auth_error(&reply, &config)? {
            self.auth.clear_session(&ctx, &session)?;
            session = self.auth.get_session(&ctx, options.cancel.as_ref()).await?;
            reply = self.auth.send(&ctx, &mut session, path, options).await?;
            ensure_active(options.cancel.as_ref())?;
            if response_rules::matches(&reply, config.invalid_password.as_ref())?
                || response_rules::is_auth_error(&reply, &config)?
            {
                return Err(self.auth.reject_password(&ctx));
            }
        }

        *last_url = reply.url.clone();
        if !self.auth.is_current(&ctx) {
            return Err(IntegrationError::ConfigurationChanged {
                message: "Настройки изменились во время запроса".into(),
            });
        }
        if reply.status == 403 {
            return Err(http_error(
                IntegrationError::Forbidden {
                    message: "Нет прав доступа".into(),
                },
                &reply.url,
                None,
                None,
            ));
        }
        if !(200..300).contains(&reply.status) {
            return Err(http_error(
                IntegrationError::RemoteError {
                    message: "Сервис вернул ошибку".into(),
                },
                &reply.url,
                Some(reply.status),
                Some(reply.headers.clone()),
            ));
        }
        self.auth.save_session(&ctx, &session)?;
        Ok(reply)
    }

    async fn check_credentials(
        &self,
        connection_id: &str,
        config: &AuthConfig,
    ) -> IntegrationsResult<ConnectionCheck> {
        let reply = self
            .authenticated_request(connection_id, &config.check_path, RequestOptions::default())
            .await?;
        let mut user = None;
        if let Some(user_path) = &config.user_path {
            let value: Value = serde_json::from_str(&reply.body).map_err(|_| {
                http_error(
                    IntegrationError::UnsupportedAuth {
                        message: "Ожидался JSON с именем пользователя".into(),
                    },
                    &reply.url,
                    None,
                    None,
                )
            })?;
            match navigate(&value, user_path).and_then(Value::as_str) {
                Some(name) if !name.trim().is_empty() => user = Some(name.to_string()),
                _ => {
                    return Err(http_error(
                        IntegrationError::UnsupportedAuth {
                            message: "Имя пользователя не найдено в ответе".into(),
                        },
                        &reply.url,
                        None,
                        None,
                    ));
                }
            }
        }
        let message = match &user {
            Some(name) => format!("Вошли как {name}"),
            None => "Подключение работает".to_string(),
        };
        Ok(ConnectionCheck {
            ok: true,
            status: "ok".to_string(),
            message,
            url: reply.url,
            user,
            version: None,
            token_expires_at: None,
        })
    }
}

fn wrap_http(error: IntegrationError, url: &str) -> IntegrationError {
    match error {
        IntegrationError::Http { .. } | IntegrationError::Cancelled => error,
        source => http_error(source, url, None, None),
    }
}

fn http_error(
    source: IntegrationError,
    url: &str,
    remote_status: Option<u16>,
    headers: Option<Vec<(String, String)>>,
) -> IntegrationError {
    IntegrationError::Http {
        source: Box::new(source),
        url: url.to_string(),
        remote_status,
        headers,
    }
}

fn ignored_detail_error(error: &IntegrationError) -> bool {
    match error {
        IntegrationError::Http {
            source,
            remote_status,
            ..
        } => {
            let status = remote_status.unwrap_or_else(|| source.status());
            matches!(status, 403..=405)
        }
        _ => false,
    }
}

fn navigate<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    let mut current = value;
    for key in path.split('.') {
        current = match current {
            Value::Array(items) => {
                let index = key.parse::<usize>().ok()?;
                if index.to_string() != key {
                    return None;
                }
                items.get(index)?
            }
            _ => current.get(key)?,
        };
    }
    Some(current)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use super::*;
    use crate::models::CredentialStatus;
    use crate::test_support::{Fixture, Request, Response, TestServer};
    use serde_json::json;
    use tokio::sync::Notify;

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

    fn form_config() -> Value {
        json!({
            "check_path": "/user",
            "login_path": "/login",
            "username_field": "user",
            "password_field": "pass"
        })
    }

    fn recorded_check(fixture: &Fixture, connection_id: &str) -> (String, String) {
        fixture
            .db
            .with_connection(|conn| {
                Ok(conn.query_row(
                    "SELECT last_check_status, last_check_message \
                     FROM integration_connections WHERE id=?1",
                    rusqlite::params![connection_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )?)
            })
            .expect("recorded check")
    }

    fn credential_status(fixture: &Fixture, credential_id: &str) -> CredentialStatus {
        fixture
            .integrations
            .get_credential(credential_id)
            .expect("credential")
            .expect("credential exists")
            .status
    }

    fn assert_error(error: &IntegrationError, code: &str, status: u16) {
        assert_eq!(error.code(), code, "unexpected error: {error}");
        assert_eq!(error.status(), status, "unexpected error: {error}");
    }

    /// Server for `auth`/`form` sessions: `/login` issues a cookie and flips
    /// `logged_in`; `/data` requires it.
    fn session_server(logged_in: Arc<AtomicBool>) -> impl Fn(&Request) -> Response + Send + Sync {
        move |request| match (request.method.as_str(), request.path.as_str()) {
            ("POST", "/login") => {
                logged_in.store(true, Ordering::SeqCst);
                Response::new(302)
                    .header("Set-Cookie", "sid=abc; Path=/")
                    .header("Location", "/user")
            }
            ("GET", "/user") | ("GET", "/data") if request.header("cookie") == Some("sid=abc") => {
                Response::json(200, &json!({ "ok": true }))
            }
            _ => Response::new(401),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ten_parallel_requests_share_one_login() {
        let logged_in = Arc::new(AtomicBool::new(false));
        let server = TestServer::start(session_server(logged_in)).await;
        let fixture = Fixture::new();
        let credential = save_credential(&fixture);
        let connection = save_connection(
            &fixture,
            &server.base_url,
            &credential,
            "form",
            form_config(),
        );

        let mut tasks = tokio::task::JoinSet::new();
        for _ in 0..10 {
            let integrations = Arc::clone(&fixture.integrations);
            let connection = connection.clone();
            tasks.spawn(async move {
                integrations
                    .authenticated_request(&connection, "/data", RequestOptions::default())
                    .await
            });
        }
        while let Some(joined) = tasks.join_next().await {
            assert_eq!(joined.expect("task").expect("request").status, 200);
        }
        assert_eq!(server.count("POST", "/login"), 1);
        assert_eq!(server.count("GET", "/data"), 10);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn parallel_expired_sessions_trigger_one_relogin() {
        let expired = Arc::new(AtomicBool::new(false));
        let server = TestServer::start({
            let expired = Arc::clone(&expired);
            move |request| match (request.method.as_str(), request.path.as_str()) {
                ("POST", "/login") => {
                    expired.store(false, Ordering::SeqCst);
                    Response::new(302)
                        .header("Set-Cookie", "sid=abc; Path=/")
                        .header("Location", "/user")
                }
                ("GET", "/user") if request.header("cookie") == Some("sid=abc") => {
                    Response::json(200, &json!({ "ok": true }))
                }
                ("GET", "/data") if request.header("cookie") == Some("sid=abc") => {
                    if expired.load(Ordering::SeqCst) {
                        Response::new(401)
                    } else {
                        Response::json(200, &json!({ "ok": true }))
                    }
                }
                _ => Response::new(401),
            }
        })
        .await;
        let fixture = Fixture::new();
        let credential = save_credential(&fixture);
        let connection = save_connection(
            &fixture,
            &server.base_url,
            &credential,
            "form",
            form_config(),
        );

        // Prime the cached session.
        fixture
            .integrations
            .authenticated_request(&connection, "/data", RequestOptions::default())
            .await
            .expect("prime");
        assert_eq!(server.count("POST", "/login"), 1);
        expired.store(true, Ordering::SeqCst);

        let mut tasks = tokio::task::JoinSet::new();
        for _ in 0..10 {
            let integrations = Arc::clone(&fixture.integrations);
            let connection = connection.clone();
            tasks.spawn(async move {
                integrations
                    .authenticated_request(&connection, "/data", RequestOptions::default())
                    .await
            });
        }
        while let Some(joined) = tasks.join_next().await {
            assert_eq!(
                joined.expect("task").expect("request after relogin").status,
                200
            );
        }
        assert_eq!(server.count("POST", "/login"), 2);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn invalid_session_header_redirect_and_html_trigger_a_relogin() {
        for mode in ["header", "redirect", "html"] {
            let expired = Arc::new(AtomicBool::new(false));
            let server = TestServer::start({
                let expired = Arc::clone(&expired);
                move |request| match (request.method.as_str(), request.path.as_str()) {
                    ("POST", "/login") => {
                        expired.store(false, Ordering::SeqCst);
                        Response::new(302)
                            .header("Set-Cookie", "sid=abc; Path=/")
                            .header("Location", "/user")
                    }
                    ("GET", "/user") if request.header("cookie") == Some("sid=abc") => {
                        Response::json(200, &json!({ "ok": true }))
                    }
                    ("GET", "/data") if request.header("cookie") == Some("sid=abc") => {
                        if expired.load(Ordering::SeqCst) {
                            match mode {
                                "header" => Response::json(200, &json!({ "expired": true }))
                                    .header("X-Session", "expired"),
                                "redirect" => {
                                    Response::new(302).header("Location", "/sign-in/login")
                                }
                                _ => Response::new(200)
                                    .header("Content-Type", "text/html")
                                    .body("<html>login</html>"),
                            }
                        } else {
                            Response::json(200, &json!({ "ok": true }))
                        }
                    }
                    _ => Response::new(401),
                }
            })
            .await;
            let fixture = Fixture::new();
            let credential = save_credential(&fixture);
            let mut config = form_config();
            match mode {
                "header" => {
                    config["invalid_session"] =
                        json!({ "header": { "name": "X-Session", "value": "expired" } });
                }
                "redirect" => {
                    config["invalid_session"] = json!({ "redirect_path": "/sign-in/*" });
                }
                _ => config["expect_json"] = json!(true),
            }
            let connection =
                save_connection(&fixture, &server.base_url, &credential, "form", config);

            // Prime the cached session, then make the server reject it.
            fixture
                .integrations
                .authenticated_request(&connection, "/data", RequestOptions::default())
                .await
                .expect("prime");
            assert_eq!(server.count("POST", "/login"), 1, "mode {mode}");
            expired.store(true, Ordering::SeqCst);

            let reply = fixture
                .integrations
                .authenticated_request(&connection, "/data", RequestOptions::default())
                .await
                .expect("relogin");
            assert_eq!(reply.status, 200, "mode {mode}");
            assert_eq!(server.count("POST", "/login"), 2, "mode {mode}");
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn password_change_during_a_request_returns_configuration_changed() {
        let started = Arc::new(AtomicBool::new(false));
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let server = TestServer::start({
            let started = Arc::clone(&started);
            let release_rx = Arc::clone(&release_rx);
            move |request| {
                if request.path == "/user" {
                    started.store(true, Ordering::SeqCst);
                    let _ = release_rx
                        .lock()
                        .expect("release")
                        .recv_timeout(Duration::from_secs(5));
                    Response::json(200, &json!({ "ok": true }))
                } else {
                    Response::new(404)
                }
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

        let integrations = Arc::clone(&fixture.integrations);
        let connection_task = connection.clone();
        let request_task = tokio::spawn(async move {
            integrations
                .authenticated_request(&connection_task, "/user", RequestOptions::default())
                .await
        });

        let deadline = Instant::now() + Duration::from_secs(5);
        while !started.load(Ordering::SeqCst) {
            assert!(Instant::now() < deadline, "request did not start");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        fixture
            .integrations
            .set_password(&credential, "new-secret")
            .expect("password change");
        release_tx.send(()).expect("release request");

        let error = request_task
            .await
            .expect("task")
            .expect_err("configuration changed");
        assert_error(&error, "configuration_changed", 409);
        assert_eq!(
            error.to_string(),
            "Настройки или пароль изменились во время входа. Повторите запрос"
        );
        let stored = fixture
            .integrations
            .get_credential(&credential)
            .expect("credential")
            .expect("credential exists");
        assert_eq!(stored.revision, 3);
        assert_eq!(stored.status, CredentialStatus::Ready);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn forbidden_and_network_errors_do_not_invalidate_the_account() {
        let forbidden = TestServer::start(|_| Response::new(403)).await;
        let fixture = Fixture::new();
        let credential = save_credential(&fixture);
        let connection = save_connection(
            &fixture,
            &forbidden.base_url,
            &credential,
            "basic",
            json!({ "check_path": "/user" }),
        );
        let error = fixture
            .integrations
            .authenticated_request(&connection, "/user", RequestOptions::default())
            .await
            .expect_err("forbidden");
        assert_error(&error, "forbidden", 403);
        assert_eq!(error.to_string(), "Нет прав доступа");
        assert_eq!(
            credential_status(&fixture, &credential),
            CredentialStatus::Ready
        );

        // A dropped listener produces a network error.
        let server = TestServer::start(|_| Response::new(200)).await;
        let base_url = server.base_url.clone();
        drop(server);
        let network_connection = save_connection(
            &fixture,
            &base_url,
            &credential,
            "basic",
            json!({ "check_path": "/user" }),
        );
        let error = fixture
            .integrations
            .authenticated_request(&network_connection, "/user", RequestOptions::default())
            .await
            .expect_err("network");
        assert_error(&error, "network", 502);
        assert_eq!(error.to_string(), "Нет связи с сервисом. VPN подключён?");
        assert_eq!(
            credential_status(&fixture, &credential),
            CredentialStatus::Ready
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn token_401_marks_the_credential_for_update() {
        let server = TestServer::start(|_| Response::new(401)).await;
        let fixture = Fixture::new();
        let credential = save_credential(&fixture);
        let connection = save_connection(
            &fixture,
            &server.base_url,
            &credential,
            "token",
            json!({ "check_path": "/user", "token_header": "X-Access-Key" }),
        );
        let error = fixture
            .integrations
            .authenticated_request(&connection, "/user", RequestOptions::default())
            .await
            .expect_err("bad token");
        assert_error(&error, "invalid_credentials", 401);
        assert_eq!(error.to_string(), "Токен недействителен. Обновите токен");
        assert_eq!(
            credential_status(&fixture, &credential),
            CredentialStatus::NeedsUpdate
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn cancellation_does_not_invalidate_the_account() {
        let slow_started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let server = TestServer::start_async({
            let slow_started = Arc::clone(&slow_started);
            let release = Arc::clone(&release);
            move |request| {
                let slow_started = Arc::clone(&slow_started);
                let release = Arc::clone(&release);
                async move {
                    match request.path.as_str() {
                        "/user" => Response::json(200, &json!({ "ok": true })),
                        "/slow" => {
                            slow_started.notify_one();
                            let _ =
                                tokio::time::timeout(Duration::from_secs(15), release.notified())
                                    .await;
                            Response::json(200, &json!({ "ok": true }))
                        }
                        _ => Response::new(404),
                    }
                }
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
        let token = crate::models::CancellationToken::new();
        let cancel = token.clone();
        let wait_slow = Arc::clone(&slow_started);
        tokio::spawn(async move {
            wait_slow.notified().await;
            cancel.cancel();
        });
        let started = Instant::now();
        let error = fixture
            .integrations
            .authenticated_request(
                &connection,
                "/slow",
                RequestOptions {
                    cancel: Some(token),
                    ..RequestOptions::default()
                },
            )
            .await
            .expect_err("cancelled");
        release.notify_one();
        assert!(matches!(error, IntegrationError::Cancelled), "got {error}");
        assert_eq!(error.code(), "cancelled");
        assert!(started.elapsed() < Duration::from_secs(10));
        assert_eq!(
            credential_status(&fixture, &credential),
            CredentialStatus::Ready
        );
    }

    #[tokio::test]
    async fn cancelling_the_only_waiter_during_login_or_relogin_does_not_reject_the_password() {
        for relogin in [false, true] {
            let login_started = Arc::new(Notify::new());
            let release = Arc::new(Notify::new());
            let expired = Arc::new(AtomicBool::new(!relogin));
            let server = TestServer::start_async({
                let login_started = Arc::clone(&login_started);
                let release = Arc::clone(&release);
                let expired = Arc::clone(&expired);
                move |request| {
                    let login_started = Arc::clone(&login_started);
                    let release = Arc::clone(&release);
                    let expired = expired.load(Ordering::SeqCst);
                    async move {
                        match (request.path.as_str(), expired) {
                            ("/login", true) => {
                                login_started.notify_one();
                                release.notified().await;
                                Response::new(401)
                            }
                            ("/login", false) => {
                                Response::new(200).header("Set-Cookie", "sid=abc; Path=/")
                            }
                            ("/data", true) => Response::new(401),
                            _ => Response::new(200),
                        }
                    }
                }
            })
            .await;
            let fixture = Fixture::new();
            let credential = save_credential(&fixture);
            let connection = save_connection(
                &fixture,
                &server.base_url,
                &credential,
                "form",
                form_config(),
            );
            if relogin {
                fixture
                    .integrations
                    .authenticated_request(&connection, "/data", RequestOptions::default())
                    .await
                    .expect("cached session");
                expired.store(true, Ordering::SeqCst);
            }
            let cancel = crate::models::CancellationToken::new();
            let request = fixture.integrations.authenticated_request(
                &connection,
                "/data",
                RequestOptions {
                    cancel: Some(cancel.clone()),
                    ..RequestOptions::default()
                },
            );
            tokio::pin!(request);
            tokio::select! {
                _ = login_started.notified() => {}
                result = &mut request => panic!("request ended before login was released: {result:?}"),
                _ = tokio::time::sleep(Duration::from_secs(5)) => panic!("login did not start"),
            }
            cancel.cancel();
            let error = tokio::time::timeout(Duration::from_secs(2), &mut request)
                .await
                .expect("prompt cancellation")
                .expect_err("cancelled");
            release.notify_one();
            assert!(matches!(error, IntegrationError::Cancelled));
            assert_eq!(
                credential_status(&fixture, &credential),
                CredentialStatus::Ready
            );
        }
    }

    #[tokio::test]
    async fn cancelling_the_first_waiter_keeps_the_login_for_another_request() {
        let login_started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let server = TestServer::start_async({
            let login_started = Arc::clone(&login_started);
            let release = Arc::clone(&release);
            move |request| {
                let login_started = Arc::clone(&login_started);
                let release = Arc::clone(&release);
                async move {
                    if request.path == "/login" {
                        login_started.notify_one();
                        release.notified().await;
                        return Response::new(200).header("Set-Cookie", "sid=abc; Path=/");
                    }
                    assert_eq!(request.header("cookie"), Some("sid=abc"));
                    Response::new(200)
                }
            }
        })
        .await;
        let fixture = Fixture::new();
        let credential = save_credential(&fixture);
        let connection = save_connection(
            &fixture,
            &server.base_url,
            &credential,
            "form",
            form_config(),
        );
        let cancel = crate::models::CancellationToken::new();
        let first = fixture.integrations.authenticated_request(
            &connection,
            "/data",
            RequestOptions {
                cancel: Some(cancel.clone()),
                ..RequestOptions::default()
            },
        );
        tokio::pin!(first);
        tokio::select! {
            _ = login_started.notified() => {}
            result = &mut first => panic!("login ended before release: {result:?}"),
            _ = tokio::time::sleep(Duration::from_secs(5)) => panic!("login did not start"),
        }
        let second = fixture.integrations.authenticated_request(
            &connection,
            "/data",
            RequestOptions::default(),
        );
        tokio::pin!(second);
        std::future::poll_fn(|cx| {
            assert!(std::future::Future::poll(second.as_mut(), cx).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
        cancel.cancel();
        assert!(matches!(first.await, Err(IntegrationError::Cancelled)));
        release.notify_one();
        assert_eq!(second.await.expect("second request").status, 200);
        assert_eq!(server.count("POST", "/login"), 1);
    }

    #[tokio::test]
    async fn late_unauthorized_response_cannot_overwrite_a_password_change() {
        let started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let server = TestServer::start_async({
            let started = Arc::clone(&started);
            let release = Arc::clone(&release);
            move |_| {
                let started = Arc::clone(&started);
                let release = Arc::clone(&release);
                async move {
                    started.notify_one();
                    release.notified().await;
                    Response::new(401)
                }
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
        let request = fixture.integrations.check_connection(&connection);
        tokio::pin!(request);
        tokio::select! {
            _ = started.notified() => {}
            result = &mut request => panic!("check ended before the password changed: {result:?}"),
            _ = tokio::time::sleep(Duration::from_secs(5)) => panic!("check did not start"),
        }
        fixture
            .integrations
            .set_password(&credential, "replacement")
            .expect("new password");
        release.notify_one();
        let result = request.await.expect("check result");
        assert_eq!(result.status, "configuration_changed");
        assert_eq!(
            credential_status(&fixture, &credential),
            CredentialStatus::Ready
        );
        assert_eq!(
            recorded_check(&fixture, &connection),
            ("unchecked".into(), String::new())
        );
    }

    #[tokio::test]
    async fn response_headers_preserve_each_byte_even_on_remote_errors() {
        let server = TestServer::start(|request| match request.path.as_str() {
            "/user" => Response::new(200).header("X-Raw", "é"),
            _ => Response::new(418).header("X-Raw", "é"),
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
        let expected = ("x-raw".to_string(), "é".to_string());
        let reply = fixture
            .integrations
            .authenticated_request(&connection, "/user", RequestOptions::default())
            .await
            .expect("successful reply");
        assert!(reply.headers.contains(&expected));
        let error = fixture
            .integrations
            .authenticated_request(&connection, "/error", RequestOptions::default())
            .await
            .expect_err("remote error");
        let IntegrationError::Http {
            remote_status: Some(418),
            headers: Some(headers),
            ..
        } = error
        else {
            panic!("expected remote HTTP 418, got {error:?}");
        };
        assert!(headers.contains(&expected));
    }

    #[tokio::test]
    async fn redirect_chain_and_final_body_share_the_timeout() {
        let server = TestServer::start_async(|request| async move {
            match request.path.as_str() {
                "/start" => {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    Response::new(302).header("Location", "/finish")
                }
                "/finish" => Response::new(200)
                    .body("too late")
                    .delay_body(Duration::from_millis(250)),
                _ => Response::new(200),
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
            json!({ "check_path": "/user", "timeout_ms": 400 }),
        );
        let error = fixture
            .integrations
            .authenticated_request(&connection, "/start", RequestOptions::default())
            .await
            .expect_err("total chain exceeds timeout");
        assert_error(&error, "network", 502);
        assert_eq!(server.count("GET", "/finish"), 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn check_connection_extracts_the_user_and_optional_details() {
        let server = TestServer::start(|request| match request.path.as_str() {
            "/user" => Response::json(200, &json!({ "users": [{ "name": "Alice" }] })),
            "/version" => {
                assert_eq!(request.header("accept-encoding"), Some("gzip"));
                // gzip({"releases":[{"version":"1.2.3"}]})
                Response::new(200)
                    .header("Content-Type", "application/json")
                    .header("Content-Encoding", "gzip")
                    .bytes(&[
                        31, 139, 8, 0, 0, 0, 0, 0, 0, 10, 171, 86, 42, 74, 205, 73, 77, 44, 78, 45,
                        86, 178, 138, 174, 86, 42, 75, 45, 42, 206, 204, 207, 83, 178, 82, 50, 212,
                        51, 210, 51, 86, 170, 141, 173, 5, 0, 40, 43, 47, 145, 34, 0, 0, 0,
                    ])
            }
            "/token" => Response::json(200, &json!({ "token": { "expires_at": "2027-01-01" } })),
            _ => Response::new(404),
        })
        .await;
        let fixture = Fixture::new();
        let credential = save_credential(&fixture);
        let connection = save_connection(
            &fixture,
            &server.base_url,
            &credential,
            "basic",
            json!({
                "check_path": "/user",
                "user_path": "users.0.name",
                "headers": { "Accept-Encoding": "gzip" },
                "check_details": [
                    { "path": "/version", "value_path": "releases.0.version", "result_key": "version", "label": "Версия" },
                    { "path": "/token", "value_path": "token.expires_at", "result_key": "token_expires_at", "label": "Токен" }
                ]
            }),
        );

        let result = fixture
            .integrations
            .check_connection(&connection)
            .await
            .expect("check");
        assert!(result.ok);
        assert_eq!(result.status, "ok");
        assert_eq!(result.user.as_deref(), Some("Alice"));
        assert_eq!(result.version.as_deref(), Some("1.2.3"));
        assert_eq!(result.token_expires_at.as_deref(), Some("2027-01-01"));
        assert_eq!(
            result.message,
            "Вошли как Alice · Версия 1.2.3 · Токен 2027-01-01"
        );
        assert_eq!(
            recorded_check(&fixture, &connection),
            ("ok".to_string(), result.message)
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn check_connection_ignores_unavailable_diagnostics() {
        let server = TestServer::start(|request| match request.path.as_str() {
            "/user" => Response::json(200, &json!({ "name": "Alice" })),
            "/forbidden" => Response::new(403),
            "/missing" => Response::new(404),
            "/method" => Response::new(405),
            "/broken" => Response::new(200).body("not json"),
            _ => Response::new(500),
        })
        .await;
        let fixture = Fixture::new();
        let credential = save_credential(&fixture);
        let connection = save_connection(
            &fixture,
            &server.base_url,
            &credential,
            "basic",
            json!({
                "check_path": "/user",
                "check_details": [
                    { "path": "/forbidden", "value_path": "v", "result_key": "version", "label": "A" },
                    { "path": "/missing", "value_path": "v", "result_key": "version", "label": "B" },
                    { "path": "/method", "value_path": "v", "result_key": "version", "label": "C" },
                    { "path": "/broken", "value_path": "v", "result_key": "version", "label": "D" }
                ]
            }),
        );
        let result = fixture
            .integrations
            .check_connection(&connection)
            .await
            .expect("check");
        assert!(result.ok);
        assert_eq!(result.message, "Подключение работает");
        assert_eq!(result.version, None);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn check_connection_failures_are_recorded() {
        // 401: the account needs an update.
        let unauthorized = TestServer::start(|_| Response::new(401)).await;
        let fixture = Fixture::new();
        let credential = save_credential(&fixture);
        let connection = save_connection(
            &fixture,
            &unauthorized.base_url,
            &credential,
            "basic",
            json!({ "check_path": "/user" }),
        );
        let result = fixture
            .integrations
            .check_connection(&connection)
            .await
            .expect("check result");
        assert!(!result.ok);
        assert_eq!(result.status, "invalid_credentials");
        assert_eq!(recorded_check(&fixture, &connection).0, "needs_update");

        // 403: an access error (fresh account: the previous one is now stale).
        let forbidden = TestServer::start(|_| Response::new(403)).await;
        let forbidden_credential = save_credential(&fixture);
        let forbidden_connection = save_connection(
            &fixture,
            &forbidden.base_url,
            &forbidden_credential,
            "basic",
            json!({ "check_path": "/user" }),
        );
        let result = fixture
            .integrations
            .check_connection(&forbidden_connection)
            .await
            .expect("check result");
        assert!(!result.ok);
        assert_eq!(result.status, "forbidden");
        assert_eq!(recorded_check(&fixture, &forbidden_connection).0, "error");

        // A non-JSON body where a user name is expected.
        let html = TestServer::start(|_| Response::new(200).body("<html></html>")).await;
        let html_credential = save_credential(&fixture);
        let html_connection = save_connection(
            &fixture,
            &html.base_url,
            &html_credential,
            "basic",
            json!({ "check_path": "/user", "user_path": "name" }),
        );
        let result = fixture
            .integrations
            .check_connection(&html_connection)
            .await
            .expect("check result");
        assert!(!result.ok);
        assert_eq!(result.status, "unsupported_auth");
        assert_eq!(result.message, "Ожидался JSON с именем пользователя");
        assert_eq!(recorded_check(&fixture, &html_connection).0, "error");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_non_ignorable_diagnostic_error_propagates() {
        let server = TestServer::start(|request| match request.path.as_str() {
            "/user" => Response::json(200, &json!({ "ok": true })),
            _ => Response::new(500),
        })
        .await;
        let fixture = Fixture::new();
        let credential = save_credential(&fixture);
        let connection = save_connection(
            &fixture,
            &server.base_url,
            &credential,
            "basic",
            json!({
                "check_path": "/user",
                "check_details": [
                    { "path": "/diagnostics", "value_path": "v", "result_key": "version", "label": "A" }
                ]
            }),
        );
        let error = fixture
            .integrations
            .check_connection(&connection)
            .await
            .expect_err("diagnostic failure");
        assert_error(&error, "remote_error", 502);
        // Nothing is recorded when a diagnostic aborts the check.
        let (status, _) = recorded_check(&fixture, &connection);
        assert_eq!(status, "unchecked");
    }
}
