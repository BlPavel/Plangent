//! HTTP transport and the manual same-origin redirect loop.
//!
//! Ported from `createSend` in
//! `server/infrastructure/http-client/integration-client.ts`. [`HttpTransport`]
//! performs one request without automatic redirects; [`send_with_redirects`]
//! owns the bounded redirect loop, method transitions and response-rule checks.
//! The module never touches the database, sessions or `SecretVault`.

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::redirect::Policy;
use tokio::time::Instant;
use url::Url;

use crate::models::{
    CancellationToken, Cookie, HttpReply, IntegrationError, IntegrationsResult, ResponseRule,
};

use super::{cookies, response_rules};

/// Maximum number of requests in one redirect chain (matching the Node limit).
pub const MAX_REDIRECTS: usize = 10;

const NETWORK_MESSAGE: &str = "Нет связи с сервисом. VPN подключён?";
const TOO_MANY_REDIRECTS_MESSAGE: &str = "Слишком много перенаправлений";
const CROSS_ORIGIN_REDIRECT_MESSAGE: &str =
    "Перенаправление на другой сервис: способ входа не подходит";

/// One low-level request without automatic redirects.
#[derive(Debug, Clone)]
pub struct RawHttpRequest {
    /// HTTP method.
    pub method: String,
    /// Absolute request URL.
    pub url: String,
    /// Request headers as (name, value) pairs.
    pub headers: Vec<(String, String)>,
    /// Request body, if any.
    pub body: Option<String>,
    /// Per-request timeout.
    pub timeout: Duration,
}

/// One low-level response.
#[derive(Debug, Clone)]
pub struct RawHttpResponse {
    /// HTTP status.
    pub status: u16,
    /// Response headers as (name, value) pairs.
    pub headers: Vec<(String, String)>,
    /// Response body text.
    pub body: String,
}

/// Sends one request without following redirects.
pub trait HttpTransport: Send + Sync {
    /// Performs the request; cooperative cancellation aborts it with
    /// [`IntegrationError::Cancelled`].
    fn send<'a>(
        &'a self,
        request: RawHttpRequest,
        cancel: Option<&'a CancellationToken>,
    ) -> Pin<Box<dyn Future<Output = IntegrationsResult<RawHttpResponse>> + Send + 'a>>;
}

/// `reqwest`-based transport with native root certificates and no automatic
/// redirects (redirects are handled by [`send_with_redirects`]).
pub struct ReqwestTransport {
    client: reqwest::Client,
}

impl ReqwestTransport {
    /// Builds a client that never follows redirects automatically.
    pub fn new() -> IntegrationsResult<Self> {
        let client = reqwest::Client::builder()
            .redirect(Policy::none())
            .user_agent("Plangent")
            .build()
            .map_err(|_| network_error())?;
        Ok(Self { client })
    }
}

impl HttpTransport for ReqwestTransport {
    fn send<'a>(
        &'a self,
        request: RawHttpRequest,
        cancel: Option<&'a CancellationToken>,
    ) -> Pin<Box<dyn Future<Output = IntegrationsResult<RawHttpResponse>> + Send + 'a>> {
        Box::pin(async move {
            if cancel.is_some_and(CancellationToken::is_cancelled) {
                return Err(IntegrationError::Cancelled);
            }
            let RawHttpRequest {
                method,
                url,
                headers,
                body,
                timeout,
            } = request;
            let method =
                reqwest::Method::from_bytes(method.as_bytes()).map_err(|_| network_error())?;
            let mut header_map = HeaderMap::new();
            for (name, value) in headers {
                let name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| network_error())?;
                let value = HeaderValue::from_str(&value).map_err(|_| network_error())?;
                header_map.append(name, value);
            }
            let mut builder = self
                .client
                .request(method, &url)
                .timeout(timeout)
                .headers(header_map);
            if let Some(body) = body {
                builder = builder.body(body);
            }

            let response = match cancel {
                Some(token) => tokio::select! {
                    biased;
                    _ = token.cancelled() => return Err(IntegrationError::Cancelled),
                    result = builder.send() => result,
                },
                None => builder.send().await,
            }
            .map_err(|_| network_error())?;

            let status = response.status().as_u16();
            let headers = response
                .headers()
                .iter()
                .map(|(name, value)| {
                    (
                        name.as_str().to_string(),
                        value.as_bytes().iter().copied().map(char::from).collect(),
                    )
                })
                .collect();
            let bytes = response.bytes().await.map_err(|_| network_error())?;
            let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
            let body = String::from_utf8_lossy(bytes).into_owned();
            Ok(RawHttpResponse {
                status,
                headers,
                body,
            })
        })
    }
}

/// Configuration of one redirect chain.
pub struct RedirectRules<'a> {
    /// Normalized service origin; every redirect target must stay on it.
    pub base_url: &'a str,
    /// Budget for the entire redirect chain, including response bodies.
    pub timeout: Duration,
    /// Rule that ends the chain early with a definite password rejection.
    pub invalid_password: Option<&'a ResponseRule>,
    /// Rule that ends the chain early with an expired session.
    pub invalid_session: Option<&'a ResponseRule>,
}

/// Sends a request and manually follows up to [`MAX_REDIRECTS`] same-origin
/// redirects.
///
/// `headers_for` builds the headers of every hop from the target URL and the
/// current cookies; it is called again for each redirect so authentication
/// headers can be recalculated. When `cookie_jar` is provided, every
/// `Set-Cookie` of every hop is merged into it before the next hop.
///
/// Redirect rules and method transitions match the Node implementation:
/// `303` turns any method into `GET` without a body, `301`/`302` do the same
/// for `POST`, and `307`/`308` preserve the method and body.
#[allow(clippy::too_many_arguments)]
pub async fn send_with_redirects<F>(
    transport: &dyn HttpTransport,
    rules: &RedirectRules<'_>,
    method: &str,
    url: &str,
    body: Option<&str>,
    cancel: Option<&CancellationToken>,
    cookie_jar: Option<&mut Vec<Cookie>>,
    mut headers_for: F,
) -> IntegrationsResult<HttpReply>
where
    F: FnMut(&Url, &[Cookie]) -> IntegrationsResult<Vec<(String, String)>>,
{
    let base = Url::parse(rules.base_url).map_err(|_| IntegrationError::Validation {
        message: "Invalid service URL".into(),
    })?;
    let base_origin = base.origin().ascii_serialization();
    let now = cookies::now_ms();
    let mut current = Url::parse(url).map_err(|_| IntegrationError::Validation {
        message: "Invalid service URL".into(),
    })?;
    let mut method = method.to_string();
    let mut body = body.map(str::to_string);
    let mut redirects: Vec<String> = Vec::new();
    let mut cookie_jar = cookie_jar;
    let deadline = Instant::now() + rules.timeout;

    for _ in 0..MAX_REDIRECTS {
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            return Err(IntegrationError::Cancelled);
        }
        let jar: &[Cookie] = match cookie_jar.as_deref() {
            Some(jar) => jar.as_slice(),
            None => &[],
        };
        let request = RawHttpRequest {
            method: method.clone(),
            url: current.to_string(),
            headers: headers_for(&current, jar)?,
            body: body.clone(),
            timeout: deadline.saturating_duration_since(Instant::now()),
        };
        let response = dispatch(transport, request, cancel, deadline).await?;

        if let Some(jar) = cookie_jar.as_deref_mut() {
            cookies::receive_cookies(jar, &response.headers, &current, now);
        }
        let location = header_value(&response.headers, "location").map(str::to_string);
        let redirecting = matches!(response.status, 301 | 302 | 303 | 307 | 308);
        let Some(location) = location.filter(|_| redirecting) else {
            return Ok(reply_of(response, &current, redirects));
        };

        let target = current
            .join(&location)
            .map_err(|_| cross_origin_redirect(&current))?;
        if target.origin().ascii_serialization() != base_origin
            || !target.username().is_empty()
            || target
                .password()
                .is_some_and(|password| !password.is_empty())
        {
            return Err(cross_origin_redirect(&current));
        }

        redirects.push(target.to_string());
        let interim = reply_of(response, &current, redirects.clone());
        if response_rules::matches(&interim, rules.invalid_password)?
            || response_rules::matches(&interim, rules.invalid_session)?
        {
            return Ok(interim);
        }

        if interim.status == 303 || (matches!(interim.status, 301 | 302) && method == "POST") {
            method = "GET".to_string();
            body = None;
        }
        current = target;
    }
    Err(unsupported_redirect(&current, TOO_MANY_REDIRECTS_MESSAGE))
}

async fn dispatch(
    transport: &dyn HttpTransport,
    request: RawHttpRequest,
    cancel: Option<&CancellationToken>,
    deadline: Instant,
) -> IntegrationsResult<RawHttpResponse> {
    let request_url = request.url.clone();
    let send = async {
        if request.timeout.is_zero() {
            return Err(network_error());
        }
        tokio::time::timeout_at(deadline, transport.send(request, cancel))
            .await
            .map_err(|_| network_error())?
    };
    let result = match cancel {
        Some(token) if token.is_cancelled() => return Err(IntegrationError::Cancelled),
        Some(token) => {
            tokio::select! {
                biased;
                _ = token.cancelled() => return Err(IntegrationError::Cancelled),
                result = send => result,
            }
        }
        None => send.await,
    };
    match result {
        Ok(response) => Ok(response),
        Err(error @ IntegrationError::Cancelled) => Err(error),
        Err(error @ IntegrationError::Http { .. }) => Err(error),
        Err(error) => Err(IntegrationError::Http {
            source: Box::new(error),
            url: request_url,
            remote_status: None,
            headers: None,
        }),
    }
}

fn reply_of(response: RawHttpResponse, url: &Url, redirects: Vec<String>) -> HttpReply {
    HttpReply {
        status: response.status,
        headers: response.headers,
        body: response.body,
        url: url.to_string(),
        redirects,
    }
}

fn header_value<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(header, _)| header.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

fn network_error() -> IntegrationError {
    IntegrationError::Network {
        message: NETWORK_MESSAGE.to_string(),
    }
}

fn unsupported_redirect(url: &Url, message: &str) -> IntegrationError {
    IntegrationError::Http {
        source: Box::new(IntegrationError::UnsupportedAuth {
            message: message.to_string(),
        }),
        url: url.to_string(),
        remote_status: None,
        headers: None,
    }
}

fn cross_origin_redirect(url: &Url) -> IntegrationError {
    unsupported_redirect(url, CROSS_ORIGIN_REDIRECT_MESSAGE)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::task::JoinHandle;

    use super::*;

    const SHORT_TIMEOUT: Duration = Duration::from_millis(150);

    #[derive(Clone, Debug)]
    struct RecordedRequest {
        method: String,
        path: String,
        headers: Vec<(String, String)>,
        body: String,
    }

    impl RecordedRequest {
        fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .find(|(header, _)| header.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.as_str())
        }
    }

    #[derive(Clone)]
    struct TestResponse {
        status: u16,
        headers: Vec<(String, String)>,
        body: String,
    }

    impl TestResponse {
        fn new(status: u16) -> Self {
            Self {
                status,
                headers: Vec::new(),
                body: String::new(),
            }
        }

        fn header(mut self, name: &str, value: &str) -> Self {
            self.headers.push((name.to_string(), value.to_string()));
            self
        }

        fn body(mut self, body: &str) -> Self {
            self.body = body.to_string();
            self
        }
    }

    struct TestServer {
        base_url: String,
        requests: Arc<Mutex<Vec<RecordedRequest>>>,
        task: JoinHandle<()>,
    }

    impl Drop for TestServer {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack
            .windows(needle.len())
            .position(|window| window == needle)
    }

    async fn read_request(stream: &mut TcpStream) -> Option<RecordedRequest> {
        let mut buffer = Vec::new();
        let mut chunk = [0_u8; 4096];
        loop {
            let read = stream.read(&mut chunk).await.ok()?;
            if read == 0 {
                return None;
            }
            buffer.extend_from_slice(&chunk[..read]);
            let Some(position) = find(&buffer, b"\r\n\r\n") else {
                continue;
            };
            let head = String::from_utf8_lossy(&buffer[..position]).to_string();
            let mut lines = head.lines();
            let mut request_line = lines.next()?.split_whitespace();
            let method = request_line.next()?.to_string();
            let path = request_line.next()?.to_string();
            let mut headers = Vec::new();
            for line in lines {
                if let Some((name, value)) = line.split_once(':') {
                    headers.push((name.trim().to_string(), value.trim().to_string()));
                }
            }
            let length = headers
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                .and_then(|(_, value)| value.parse::<usize>().ok())
                .unwrap_or(0);
            while buffer.len() < position + 4 + length {
                let read = stream.read(&mut chunk).await.ok()?;
                if read == 0 {
                    break;
                }
                buffer.extend_from_slice(&chunk[..read]);
            }
            let body = String::from_utf8_lossy(&buffer[position + 4..]).to_string();
            return Some(RecordedRequest {
                method,
                path,
                headers,
                body,
            });
        }
    }

    async fn start_server<F>(handler: F) -> TestServer
    where
        F: Fn(&RecordedRequest) -> TestResponse + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind server");
        let base_url = format!("http://{}", listener.local_addr().expect("local addr"));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&requests);
        let handler = Arc::new(handler);
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let handler = Arc::clone(&handler);
                let recorded = Arc::clone(&recorded);
                tokio::spawn(async move {
                    let Some(request) = read_request(&mut stream).await else {
                        return;
                    };
                    recorded.lock().expect("requests").push(request.clone());
                    let response = handler(&request);
                    let head = format!(
                        "HTTP/1.1 {} Test\r\nContent-Length: {}\r\nConnection: close\r\n",
                        response.status,
                        response.body.len()
                    );
                    let mut head = head;
                    for (name, value) in &response.headers {
                        head.push_str(&format!("{name}: {value}\r\n"));
                    }
                    head.push_str("\r\n");
                    let _ = stream.write_all(head.as_bytes()).await;
                    let _ = stream.write_all(response.body.as_bytes()).await;
                    let _ = stream.flush().await;
                });
            }
        });
        TestServer {
            base_url,
            requests,
            task,
        }
    }

    async fn start_silent_server() -> (String, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind server");
        let base_url = format!("http://{}", listener.local_addr().expect("local addr"));
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let _stream = stream;
                    tokio::time::sleep(Duration::from_secs(30)).await;
                });
            }
        });
        (base_url, task)
    }

    fn rules(base_url: &str) -> RedirectRules<'_> {
        RedirectRules {
            base_url,
            timeout: Duration::from_secs(5),
            invalid_password: None,
            invalid_session: None,
        }
    }

    fn url_of(base_url: &str, path: &str) -> String {
        crate::services::validation::request_url(base_url, path).expect("request url")
    }

    #[allow(clippy::too_many_arguments)]
    async fn send(
        transport: &ReqwestTransport,
        rules: &RedirectRules<'_>,
        base_url: &str,
        path: &str,
        method: &str,
        body: Option<&str>,
        cancel: Option<&CancellationToken>,
        cookie_jar: Option<&mut Vec<Cookie>>,
    ) -> IntegrationsResult<HttpReply> {
        let url = url_of(base_url, path);
        send_with_redirects(
            transport,
            rules,
            method,
            &url,
            body,
            cancel,
            cookie_jar,
            |_, _| Ok(Vec::new()),
        )
        .await
    }

    fn assert_error(error: IntegrationError, code: &str, status: u16) {
        assert_eq!(error.code(), code, "unexpected error: {error}");
        assert_eq!(error.status(), status, "unexpected error: {error}");
    }

    // ---- single request -----------------------------------------------------

    #[tokio::test]
    async fn reqwest_transport_sends_one_request_with_headers_and_body() {
        let server = start_server(|request| {
            assert_eq!(request.path, "/api?x=1");
            TestResponse::new(201)
                .header("X-Reply", "yes")
                .header("Content-Type", "application/json")
                .body("\u{feff}{\"ok\":true}")
        })
        .await;
        let transport = ReqwestTransport::new().expect("transport");
        let response = transport
            .send(
                RawHttpRequest {
                    method: "POST".into(),
                    url: format!("{}/api?x=1", server.base_url),
                    headers: vec![("X-Request".into(), "1".into())],
                    body: Some("payload".into()),
                    timeout: Duration::from_secs(5),
                },
                None,
            )
            .await
            .expect("response");

        assert_eq!(response.status, 201);
        assert!(response
            .headers
            .iter()
            .any(|(name, value)| name.eq_ignore_ascii_case("x-reply") && value == "yes"));
        assert_eq!(response.body, r#"{"ok":true}"#);
        let requests = server.requests.lock().expect("requests");
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].method, "POST");
        assert_eq!(requests[0].header("x-request"), Some("1"));
        assert_eq!(requests[0].header("user-agent"), Some("Plangent"));
        assert_eq!(requests[0].body, "payload");
    }

    #[tokio::test]
    async fn reqwest_transport_accepts_a_custom_user_agent() {
        let server = start_server(|_| TestResponse::new(200)).await;
        ReqwestTransport::new()
            .expect("transport")
            .send(
                RawHttpRequest {
                    method: "GET".into(),
                    url: server.base_url.clone(),
                    headers: vec![("User-Agent".into(), "CustomClient".into())],
                    body: None,
                    timeout: Duration::from_secs(5),
                },
                None,
            )
            .await
            .expect("response");

        let requests = server.requests.lock().expect("requests");
        let user_agents: Vec<_> = requests[0]
            .headers
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("user-agent"))
            .map(|(_, value)| value.as_str())
            .collect();
        assert_eq!(user_agents, ["CustomClient"]);
    }

    // ---- redirects ----------------------------------------------------------

    #[tokio::test]
    async fn follows_a_same_origin_redirect_and_reports_the_chain() {
        let server = start_server(|request| match request.path.as_str() {
            "/start" => TestResponse::new(302).header("Location", "/next"),
            "/next" => TestResponse::new(200).body("done"),
            other => TestResponse::new(404).body(other),
        })
        .await;
        let transport = ReqwestTransport::new().expect("transport");
        let reply = send(
            &transport,
            &rules(&server.base_url),
            &server.base_url,
            "/start",
            "GET",
            None,
            None,
            None,
        )
        .await
        .expect("reply");

        assert_eq!(reply.status, 200);
        assert_eq!(reply.body, "done");
        assert_eq!(reply.url, url_of(&server.base_url, "/next"));
        assert_eq!(reply.redirects, vec![url_of(&server.base_url, "/next")]);
        assert_eq!(server.requests.lock().expect("requests").len(), 2);
    }

    #[tokio::test]
    async fn resolves_a_relative_location_against_the_current_path() {
        let server = start_server(|request| match request.path.as_str() {
            "/dir/start" => TestResponse::new(302).header("Location", "next"),
            "/dir/next" => TestResponse::new(200).body("done"),
            other => TestResponse::new(404).body(other),
        })
        .await;
        let transport = ReqwestTransport::new().expect("transport");
        let reply = send(
            &transport,
            &rules(&server.base_url),
            &server.base_url,
            "/dir/start",
            "GET",
            None,
            None,
            None,
        )
        .await
        .expect("reply");
        assert_eq!(reply.url, url_of(&server.base_url, "/dir/next"));
    }

    #[tokio::test]
    async fn stops_at_the_ten_request_redirect_limit() {
        let server = start_server(|_| TestResponse::new(302).header("Location", "/loop")).await;
        let transport = ReqwestTransport::new().expect("transport");
        let error = send(
            &transport,
            &rules(&server.base_url),
            &server.base_url,
            "/loop",
            "GET",
            None,
            None,
            None,
        )
        .await
        .expect_err("redirect limit");

        assert_error(error, "unsupported_auth", 422);
        assert_eq!(
            server.requests.lock().expect("requests").len(),
            MAX_REDIRECTS
        );
    }

    #[tokio::test]
    async fn rejects_a_cross_origin_redirect() {
        let server =
            start_server(|_| TestResponse::new(302).header("Location", "http://example.com/x"))
                .await;
        let transport = ReqwestTransport::new().expect("transport");
        let error = send(
            &transport,
            &rules(&server.base_url),
            &server.base_url,
            "/start",
            "GET",
            None,
            None,
            None,
        )
        .await
        .expect_err("cross origin");

        assert_error(error, "unsupported_auth", 422);
        assert_eq!(server.requests.lock().expect("requests").len(), 1);
    }

    #[tokio::test]
    async fn rejects_credentials_in_a_redirect_location() {
        let server = start_server(|request| {
            let host = request.header("host").expect("host header");
            TestResponse::new(302).header("Location", &format!("http://user:pass@{host}/x"))
        })
        .await;
        let transport = ReqwestTransport::new().expect("transport");
        let error = send(
            &transport,
            &rules(&server.base_url),
            &server.base_url,
            "/start",
            "GET",
            None,
            None,
            None,
        )
        .await
        .expect_err("userinfo");

        assert_error(error, "unsupported_auth", 422);
        assert_eq!(server.requests.lock().expect("requests").len(), 1);
    }

    // ---- method transitions -------------------------------------------------

    async fn method_after_redirect(status: u16, method: &str) -> (String, String) {
        let server = start_server(move |request| match request.path.as_str() {
            "/one" => TestResponse::new(status).header("Location", "/two"),
            "/two" => TestResponse::new(200).body(&format!("{}:{}", request.method, request.body)),
            other => TestResponse::new(404).body(other),
        })
        .await;
        let transport = ReqwestTransport::new().expect("transport");
        let reply = send(
            &transport,
            &rules(&server.base_url),
            &server.base_url,
            "/one",
            method,
            Some("payload"),
            None,
            None,
        )
        .await
        .expect("reply");
        let (final_method, final_body) = reply.body.split_once(':').expect("method:body");
        (final_method.to_string(), final_body.to_string())
    }

    #[tokio::test]
    async fn a_303_turns_any_method_into_get_without_a_body() {
        assert_eq!(
            method_after_redirect(303, "PUT").await,
            ("GET".into(), String::new())
        );
        assert_eq!(
            method_after_redirect(303, "POST").await,
            ("GET".into(), String::new())
        );
    }

    #[tokio::test]
    async fn a_301_or_302_turns_post_into_get_without_a_body() {
        assert_eq!(
            method_after_redirect(301, "POST").await,
            ("GET".into(), String::new())
        );
        assert_eq!(
            method_after_redirect(302, "POST").await,
            ("GET".into(), String::new())
        );
    }

    #[tokio::test]
    async fn a_301_or_302_keeps_other_methods_and_their_body() {
        assert_eq!(
            method_after_redirect(301, "PUT").await,
            ("PUT".into(), "payload".into())
        );
        assert_eq!(
            method_after_redirect(302, "PUT").await,
            ("PUT".into(), "payload".into())
        );
    }

    #[tokio::test]
    async fn a_307_or_308_preserves_the_method_and_body() {
        for status in [307, 308] {
            assert_eq!(
                method_after_redirect(status, "POST").await,
                ("POST".into(), "payload".into())
            );
            assert_eq!(
                method_after_redirect(status, "PUT").await,
                ("PUT".into(), "payload".into())
            );
        }
    }

    // ---- response rules -----------------------------------------------------

    #[tokio::test]
    async fn returns_an_interim_redirect_when_it_matches_a_session_rule() {
        let server = start_server(|request| match request.path.as_str() {
            "/start" => TestResponse::new(302).header("Location", "/sign-in/login"),
            "/sign-in/login" => TestResponse::new(200).body("should not be visited"),
            other => TestResponse::new(404).body(other),
        })
        .await;
        let invalid_session = ResponseRule {
            redirect_path: Some("/sign-in/*".into()),
            statuses: None,
            header: None,
            html_instead_of_json: None,
        };
        let mut rules = rules(&server.base_url);
        rules.invalid_session = Some(&invalid_session);
        let transport = ReqwestTransport::new().expect("transport");
        let reply = send(
            &transport,
            &rules,
            &server.base_url,
            "/start",
            "GET",
            None,
            None,
            None,
        )
        .await
        .expect("interim reply");

        assert_eq!(reply.status, 302);
        assert_eq!(reply.url, url_of(&server.base_url, "/start"));
        assert_eq!(
            reply.redirects,
            vec![url_of(&server.base_url, "/sign-in/login")]
        );
        assert_eq!(server.requests.lock().expect("requests").len(), 1);
    }

    #[tokio::test]
    async fn does_not_apply_rules_to_a_final_non_redirect_response() {
        let server = start_server(|_| TestResponse::new(401).body("denied")).await;
        let invalid_password = ResponseRule {
            statuses: Some(vec![401]),
            redirect_path: None,
            header: None,
            html_instead_of_json: None,
        };
        let mut rules = rules(&server.base_url);
        rules.invalid_password = Some(&invalid_password);
        let transport = ReqwestTransport::new().expect("transport");
        let reply = send(
            &transport,
            &rules,
            &server.base_url,
            "/start",
            "GET",
            None,
            None,
            None,
        )
        .await
        .expect("reply");
        assert_eq!(reply.status, 401);
    }

    // ---- cookies ------------------------------------------------------------

    #[tokio::test]
    async fn applies_cookies_received_on_an_earlier_redirect_hop() {
        let server = start_server(|request| match request.path.as_str() {
            "/start" => TestResponse::new(302)
                .header("Set-Cookie", "sid=abc; Path=/")
                .header("Location", "/next"),
            "/next" => {
                if request.header("cookie") == Some("sid=abc") {
                    TestResponse::new(200).body("ok")
                } else {
                    TestResponse::new(401).body("missing cookie")
                }
            }
            other => TestResponse::new(404).body(other),
        })
        .await;
        let transport = ReqwestTransport::new().expect("transport");
        let mut jar = Vec::new();
        let base_url = server.base_url.clone();
        let url = url_of(&base_url, "/start");
        let reply = send_with_redirects(
            &transport,
            &rules(&base_url),
            "GET",
            &url,
            None,
            None,
            Some(&mut jar),
            |url, cookies| {
                Ok(cookies::cookie_header(cookies, url, cookies::now_ms())
                    .map(|value| vec![("Cookie".to_string(), value)])
                    .unwrap_or_default())
            },
        )
        .await
        .expect("reply");

        assert_eq!(reply.status, 200);
        assert_eq!(reply.body, "ok");
        assert_eq!(jar.len(), 1);
        assert_eq!(jar[0].name, "sid");
        assert_eq!(jar[0].value, "abc");
    }

    // ---- timeout and cancellation -------------------------------------------

    #[tokio::test]
    async fn a_timeout_becomes_a_network_error() {
        let (base_url, task) = start_silent_server().await;
        let transport = ReqwestTransport::new().expect("transport");
        let started = std::time::Instant::now();
        let error = send(
            &transport,
            &RedirectRules {
                base_url: &base_url,
                timeout: SHORT_TIMEOUT,
                invalid_password: None,
                invalid_session: None,
            },
            &base_url,
            "/slow",
            "GET",
            None,
            None,
            None,
        )
        .await
        .expect_err("timeout");
        task.abort();

        assert_error(error, "network", 502);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[tokio::test]
    async fn a_cancellation_token_aborts_the_request() {
        let (base_url, task) = start_silent_server().await;
        let transport = ReqwestTransport::new().expect("transport");
        let token = CancellationToken::new();
        let cancel = token.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            cancel.cancel();
        });
        let started = std::time::Instant::now();
        let error = send(
            &transport,
            &RedirectRules {
                base_url: &base_url,
                timeout: Duration::from_secs(20),
                invalid_password: None,
                invalid_session: None,
            },
            &base_url,
            "/slow",
            "GET",
            None,
            Some(&token),
            None,
        )
        .await
        .expect_err("cancelled");
        task.abort();

        assert!(matches!(error, IntegrationError::Cancelled));
        assert_eq!(error.code(), "cancelled");
        assert_eq!(error.status(), 499);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[tokio::test]
    async fn an_already_cancelled_token_prevents_the_request() {
        let server = start_server(|_| TestResponse::new(200)).await;
        let transport = ReqwestTransport::new().expect("transport");
        let token = CancellationToken::new();
        token.cancel();
        let error = send(
            &transport,
            &rules(&server.base_url),
            &server.base_url,
            "/start",
            "GET",
            None,
            Some(&token),
            None,
        )
        .await
        .expect_err("cancelled");
        assert!(matches!(error, IntegrationError::Cancelled));
        assert!(server.requests.lock().expect("requests").is_empty());
    }
}
