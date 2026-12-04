//! Shared test fixtures: a tiny HTTP server, an isolated SQLite repository and
//! a ready-to-use [`Integrations`] facade.
//!
//! The server is intentionally minimal: it reads one request per connection,
//! records it and answers with a handler-provided response. Tests that need
//! concurrency spawn as many connections as they make requests.

use std::future::{ready, Future};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

use plangent_platform::db::sqlite::SqliteDatabase;
use plangent_platform::secrets::{InMemoryVault, SecretVault};
use serde_json::Value;

use crate::api::Integrations;
use crate::http::transport::ReqwestTransport;
use crate::repositories::sqlite::{init_sqlite_schema, SqliteIntegrationsRepository};
use crate::repositories::NoopUsageChecker;

/// One recorded request.
#[derive(Clone, Debug)]
pub struct Request {
    /// HTTP method.
    pub method: String,
    /// Request path (including the query string).
    pub path: String,
    /// Request headers as (name, value) pairs.
    pub headers: Vec<(String, String)>,
    /// Request body as text.
    pub body: String,
}

impl Request {
    /// Case-insensitive header lookup.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header, _)| header.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// Response built by a test handler.
#[derive(Clone, Debug)]
pub struct Response {
    /// HTTP status.
    pub status: u16,
    /// Response headers as (name, value) pairs.
    pub headers: Vec<(String, String)>,
    /// Response body bytes.
    pub body: Vec<u8>,
    body_delay: Option<Duration>,
}

impl Response {
    /// Empty response with the given status.
    pub fn new(status: u16) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: Vec::new(),
            body_delay: None,
        }
    }

    /// Adds a header.
    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }

    /// Sets the body.
    pub fn body(self, body: &str) -> Self {
        self.bytes(body.as_bytes())
    }

    /// Sets the raw body, for example a compressed payload.
    pub fn bytes(mut self, body: &[u8]) -> Self {
        self.body = body.to_vec();
        self
    }

    /// Sends response headers immediately and delays the body.
    pub fn delay_body(mut self, delay: Duration) -> Self {
        self.body_delay = Some(delay);
        self
    }

    /// Sets a JSON body and its content type.
    pub fn json(status: u16, value: &Value) -> Self {
        Self::new(status)
            .header("Content-Type", "application/json")
            .body(&value.to_string())
    }
}

/// A local HTTP server for integration tests.
pub struct TestServer {
    /// Origin (`http://127.0.0.1:<port>`).
    pub base_url: String,
    /// Every request the server received, in arrival order.
    pub requests: Arc<Mutex<Vec<Request>>>,
    task: JoinHandle<()>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl TestServer {
    /// Starts a server answering every request with the handler's response.
    pub async fn start<F>(handler: F) -> Self
    where
        F: Fn(&Request) -> Response + Send + Sync + 'static,
    {
        Self::start_async(move |request| ready(handler(&request))).await
    }

    /// Starts a server whose responses can wait for another test operation.
    pub async fn start_async<F, Fut>(handler: F) -> Self
    where
        F: Fn(Request) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Response> + Send + 'static,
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
                    let response = handler(request).await;
                    let mut head = format!(
                        "HTTP/1.1 {} Test\r\nContent-Length: {}\r\nConnection: close\r\n",
                        response.status,
                        response.body.len()
                    )
                    .into_bytes();
                    for (name, value) in &response.headers {
                        head.extend_from_slice(name.as_bytes());
                        head.extend_from_slice(b": ");
                        head.extend(
                            value
                                .chars()
                                .map(|character| u8::try_from(character).expect("header byte")),
                        );
                        head.extend_from_slice(b"\r\n");
                    }
                    head.extend_from_slice(b"\r\n");
                    let _ = stream.write_all(&head).await;
                    if let Some(delay) = response.body_delay {
                        tokio::time::sleep(delay).await;
                    }
                    let _ = stream.write_all(&response.body).await;
                    let _ = stream.flush().await;
                });
            }
        });
        Self {
            base_url,
            requests,
            task,
        }
    }

    /// Number of recorded requests matching a method and an exact path.
    pub fn count(&self, method: &str, path: &str) -> usize {
        self.requests
            .lock()
            .expect("requests")
            .iter()
            .filter(|request| request.method == method && request.path == path)
            .count()
    }
}

/// A fresh in-memory database and facade.
pub struct Fixture {
    /// Open database (for direct state assertions).
    pub db: SqliteDatabase,
    /// Public facade under test.
    pub integrations: Arc<Integrations>,
}

impl Fixture {
    /// Builds an isolated fixture on `:memory:` SQLite and `InMemoryVault`.
    pub fn new() -> Self {
        Self::with_vault(Arc::new(InMemoryVault::new()))
    }

    /// Builds an isolated fixture using a caller-provided vault.
    pub fn with_vault(vault: Arc<dyn SecretVault>) -> Self {
        let db = SqliteDatabase::open_in_memory().expect("open database");
        init_sqlite_schema(&db).expect("schema");
        let repo = Arc::new(SqliteIntegrationsRepository::new(db.clone()));
        let integrations = Arc::new(Integrations::new(
            repo,
            vault,
            Arc::new(NoopUsageChecker),
            Arc::new(ReqwestTransport::new().expect("transport")),
        ));
        Self { db, integrations }
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

async fn read_request(stream: &mut TcpStream) -> Option<Request> {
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
        return Some(Request {
            method,
            path,
            headers,
            body,
        });
    }
}
