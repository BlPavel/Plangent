//! Integration tests of the loopback agent proxy gateway and upstream tunnels.

use std::future::Future;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use plangent_agents::models::UpstreamProxyConfig;
use plangent_agents::proxy::tls::parse_pem_certificates;
use plangent_agents::proxy::{check_agent_proxy, connect_through_proxy, ProxyGateway};
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::ServerConfig;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;

const TEST_CERT: &str = include_str!("../../tests/support/proxy-test-cert.pem");
const TEST_SERVER_CERT: &str = include_str!("support/proxy-server-cert.pem");
const TEST_SERVER_KEY: &str = include_str!("support/proxy-server-key.pem");

fn spawn_server<F, Fut>(listener: TcpListener, handler: F) -> JoinHandle<()>
where
    F: Fn(TcpStream) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let handler = Arc::new(handler);
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let handler = Arc::clone(&handler);
            tokio::spawn(async move {
                handler(stream).await;
            });
        }
    })
}

async fn bind_local() -> (TcpListener, u16) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind local");
    let port = listener.local_addr().expect("local addr").port();
    (listener, port)
}

async fn read_head_raw<S: AsyncRead + Unpin>(stream: &mut S) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut byte = [0_u8; 1];
    loop {
        let read = stream.read(&mut byte).await?;
        if read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "connection closed before header end",
            ));
        }
        bytes.push(byte[0]);
        if bytes.len() > 65_536 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "header too large",
            ));
        }
        if bytes.ends_with(b"\r\n\r\n") {
            return Ok(bytes);
        }
    }
}

async fn read_exact_vec<S: AsyncRead + Unpin>(stream: &mut S, len: usize) -> io::Result<Vec<u8>> {
    let mut bytes = vec![0_u8; len];
    stream.read_exact(&mut bytes).await?;
    Ok(bytes)
}

fn first_line(head: &[u8]) -> String {
    String::from_utf8_lossy(head)
        .lines()
        .next()
        .unwrap_or("")
        .to_string()
}

fn status_code(head: &[u8]) -> u16 {
    first_line(head)
        .split_whitespace()
        .nth(1)
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(0)
}

fn header_value_from_head(head: &[u8], name: &str) -> Option<String> {
    let text = String::from_utf8_lossy(head);
    let mut lines = text.lines();
    lines.next()?;
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((header, value)) = line.split_once(':') {
            if header.trim().eq_ignore_ascii_case(name) {
                return Some(value.trim().to_string());
            }
        }
    }
    None
}

fn basic_header(username: &str, password: &str) -> String {
    format!(
        "Basic {}",
        STANDARD.encode(format!("{username}:{password}"))
    )
}

fn parse_local_proxy(url: &str) -> (String, u16, String) {
    let parsed = url::Url::parse(url).expect("local proxy url");
    let host = parsed.host_str().expect("host").to_string();
    let port = parsed.port().expect("port");
    let username = parsed.username().to_string();
    let password = parsed.password().expect("password").to_string();
    (host, port, basic_header(&username, &password))
}

async fn open_gateway(url: &str) -> TcpStream {
    let (host, port, _) = parse_local_proxy(url);
    TcpStream::connect((host.as_str(), port))
        .await
        .expect("connect gateway")
}

async fn read_http_response<S: AsyncRead + Unpin>(
    stream: &mut S,
) -> (u16, Vec<(String, String)>, Vec<u8>) {
    let head = read_head_raw(stream).await.expect("response head");
    let status = status_code(&head);
    let length = header_value_from_head(&head, "content-length")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(0);
    let mut headers = Vec::new();
    let text = String::from_utf8_lossy(&head);
    for line in text.lines().skip(1) {
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_string(), value.trim().to_string()));
        }
    }
    let body = if length > 0 {
        read_exact_vec(stream, length).await.expect("response body")
    } else {
        Vec::new()
    };
    (status, headers, body)
}

async fn gateway_http_request(
    url: &str,
    method: &str,
    target: &str,
    body: Option<&str>,
    authorized: bool,
) -> (u16, String) {
    let (_, _, auth) = parse_local_proxy(url);
    let mut stream = open_gateway(url).await;
    let auth_line = if authorized {
        format!("Proxy-Authorization: {auth}\r\n")
    } else {
        String::new()
    };
    let body_bytes = body.unwrap_or("").as_bytes();
    let content_line = if body.is_some() {
        format!("Content-Length: {}\r\n", body_bytes.len())
    } else {
        String::new()
    };
    let request = format!(
        "{method} {target} HTTP/1.1\r\nHost: test\r\n{auth_line}{content_line}Connection: close\r\n\r\n"
    );
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write request");
    if !body_bytes.is_empty() {
        stream.write_all(body_bytes).await.expect("write body");
    }
    let (status, _, response_body) = read_http_response(&mut stream).await;
    (status, String::from_utf8_lossy(&response_body).into_owned())
}

async fn gateway_connect(url: &str, host: &str, port: u16) -> (u16, TcpStream) {
    let (_, _, auth) = parse_local_proxy(url);
    let mut stream = open_gateway(url).await;
    let request = format!(
        "CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}:{port}\r\nProxy-Authorization: {auth}\r\n\r\n"
    );
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write CONNECT");
    let head = read_head_raw(&mut stream).await.expect("CONNECT response");
    (status_code(&head), stream)
}

#[derive(Clone)]
struct RecordedHttpRequest {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl RecordedHttpRequest {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header, _)| header.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

fn parse_recorded_request(head: &[u8], body: Vec<u8>) -> RecordedHttpRequest {
    let text = String::from_utf8_lossy(head);
    let mut lines = text.lines();
    let mut start = lines.next().unwrap_or("").split_whitespace();
    let method = start.next().unwrap_or("").to_string();
    let target = start.next().unwrap_or("").to_string();
    let mut headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_string(), value.trim().to_string()));
        }
    }
    RecordedHttpRequest {
        method,
        target,
        headers,
        body,
    }
}

async fn spawn_http_origin(
    listener: TcpListener,
    requests: Arc<Mutex<Vec<RecordedHttpRequest>>>,
) -> JoinHandle<()> {
    spawn_server(listener, move |mut stream| {
        let requests = Arc::clone(&requests);
        async move {
            let Ok(head) = read_head_raw(&mut stream).await else {
                return;
            };
            let length = header_value_from_head(&head, "content-length")
                .and_then(|value| value.parse::<usize>().ok())
                .unwrap_or(0);
            let body = if length > 0 {
                match read_exact_vec(&mut stream, length).await {
                    Ok(body) => body,
                    Err(_) => return,
                }
            } else {
                Vec::new()
            };
            let recorded = parse_recorded_request(&head, body);
            let method = recorded.method.clone();
            let request_body = recorded.body.clone();
            requests.lock().expect("origin requests").push(recorded);
            let response_body = if method == "POST" {
                format!("echo:{}", String::from_utf8_lossy(&request_body))
            } else {
                "model endpoint".to_string()
            };
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response_body}",
                response_body.len()
            );
            let _ = stream.write_all(response.as_bytes()).await;
            let _ = stream.flush().await;
            let _ = stream.shutdown().await;
        }
    })
}

#[derive(Default)]
struct HttpProxyState {
    connects: AtomicUsize,
    authorities: Mutex<Vec<String>>,
}

async fn spawn_http_connect_proxy(
    expected: Option<(String, String)>,
    state: Arc<HttpProxyState>,
) -> (u16, JoinHandle<()>) {
    let (listener, port) = bind_local().await;
    let task = spawn_server(listener, move |mut stream| {
        let expected = expected.clone();
        let state = Arc::clone(&state);
        async move {
            let Ok(head) = read_head_raw(&mut stream).await else {
                return;
            };
            let line = first_line(&head);
            if !line.starts_with("CONNECT ") {
                return;
            }
            let authorized = match &expected {
                Some((username, password)) => {
                    let expected_header = basic_header(username, password);
                    header_value_from_head(&head, "proxy-authorization").as_deref()
                        == Some(expected_header.as_str())
                }
                None => true,
            };
            if !authorized {
                let _ = stream
                    .write_all(
                        b"HTTP/1.1 407 Proxy Authentication Required\r\nConnection: close\r\n\r\n",
                    )
                    .await;
                let _ = stream.shutdown().await;
                return;
            }
            let authority = line.split_whitespace().nth(1).unwrap_or("").to_string();
            state
                .authorities
                .lock()
                .expect("proxy authorities")
                .push(authority.clone());
            let Some(port) = authority
                .rsplit_once(':')
                .and_then(|(_, raw)| raw.parse::<u16>().ok())
            else {
                return;
            };
            let Ok(mut target) = TcpStream::connect(("127.0.0.1", port)).await else {
                let _ = stream
                    .write_all(b"HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\n\r\n")
                    .await;
                return;
            };
            state.connects.fetch_add(1, Ordering::SeqCst);
            if stream
                .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                .await
                .is_err()
            {
                return;
            }
            let _ = stream.flush().await;
            let _ = tokio::io::copy_bidirectional(&mut stream, &mut target).await;
        }
    });
    (port, task)
}

fn config(
    url: String,
    username: &str,
    password: &str,
    ca_cert_pem: Option<String>,
) -> UpstreamProxyConfig {
    UpstreamProxyConfig {
        url,
        username: username.to_string(),
        password: password.to_string(),
        ca_cert_pem,
    }
}

fn private_key_der(pem: &str) -> PrivateKeyDer<'static> {
    let mut encoded = String::new();
    let mut collecting = false;
    for line in pem.lines() {
        let line = line.trim();
        if line == "-----BEGIN PRIVATE KEY-----" {
            collecting = true;
            continue;
        }
        if line == "-----END PRIVATE KEY-----" {
            break;
        }
        if collecting {
            encoded.push_str(line);
        }
    }
    let der = STANDARD.decode(encoded).expect("private key base64");
    PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(der))
}

async fn spawn_echo_server(listener: TcpListener) -> JoinHandle<()> {
    spawn_server(listener, move |mut stream| async move {
        let mut buffer = [0_u8; 1024];
        loop {
            match stream.read(&mut buffer).await {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    if stream.write_all(&buffer[..read]).await.is_err() {
                        break;
                    }
                    let _ = stream.flush().await;
                }
            }
        }
    })
}

#[tokio::test]
async fn http_proxy_authenticates_forwards_requests_and_never_falls_back() {
    let (origin_listener, origin_port) = bind_local().await;
    let origin_requests = Arc::new(Mutex::new(Vec::new()));
    let _origin_task = spawn_http_origin(origin_listener, Arc::clone(&origin_requests)).await;

    let proxy_state = Arc::new(HttpProxyState::default());
    let (proxy_port, _proxy_task) = spawn_http_connect_proxy(
        Some(("employee".to_string(), "private-password".to_string())),
        Arc::clone(&proxy_state),
    )
    .await;

    let gateway = ProxyGateway::new();
    gateway.configure(Some(config(
        format!("http://127.0.0.1:{proxy_port}"),
        "employee",
        "private-password",
        None,
    )));
    let local = gateway.url().await.expect("local gateway url");
    assert!(local.starts_with("http://plangent:"));
    assert!(!local.contains("private-password"));
    let stable_url = local.clone();

    let (status, body) = gateway_http_request(
        &local,
        "GET",
        &format!("http://model.provider.invalid:{origin_port}/v1"),
        None,
        true,
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(body, "model endpoint");
    assert_eq!(proxy_state.connects.load(Ordering::SeqCst), 1);
    {
        let requests = origin_requests.lock().expect("origin requests").clone();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].method, "GET");
        assert_eq!(requests[0].target, "/v1");
        assert_eq!(
            requests[0].header("host"),
            Some(format!("model.provider.invalid:{origin_port}").as_str())
        );
        assert_eq!(requests[0].header("proxy-authorization"), None);
    }

    let (status, body) = gateway_http_request(
        &local,
        "POST",
        &format!("http://model.provider.invalid:{origin_port}/v1?q=1"),
        Some("payload"),
        true,
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(body, "echo:payload");
    assert_eq!(proxy_state.connects.load(Ordering::SeqCst), 2);
    {
        let requests = origin_requests.lock().expect("origin requests").clone();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1].method, "POST");
        assert_eq!(requests[1].target, "/v1?q=1");
        assert_eq!(requests[1].body, b"payload");
    }

    let (status, body) = gateway_http_request(
        &local,
        "GET",
        &format!("http://model.provider.invalid:{origin_port}/v1"),
        None,
        false,
    )
    .await;
    assert_eq!(status, 407);
    assert!(body.is_empty());
    assert_eq!(proxy_state.connects.load(Ordering::SeqCst), 2);
    assert_eq!(origin_requests.lock().expect("origin requests").len(), 2);

    gateway.configure(Some(config(
        format!("http://127.0.0.1:{proxy_port}"),
        "employee",
        "wrong-password",
        None,
    )));
    let (status, body) = gateway_http_request(
        &local,
        "GET",
        &format!("http://model.provider.invalid:{origin_port}/v1"),
        None,
        true,
    )
    .await;
    assert_eq!(status, 502);
    assert!(body.contains("Прямое подключение отключено"));
    assert!(!body.contains("wrong-password"));
    assert_eq!(proxy_state.connects.load(Ordering::SeqCst), 2);
    assert_eq!(origin_requests.lock().expect("origin requests").len(), 2);

    let (refused_listener, refused_port) = bind_local().await;
    drop(refused_listener);
    gateway.configure(Some(config(
        format!("http://127.0.0.1:{refused_port}"),
        "",
        "",
        None,
    )));
    let (status, _) = gateway_http_request(
        &local,
        "GET",
        &format!("http://model.provider.invalid:{origin_port}/v1"),
        None,
        true,
    )
    .await;
    assert_eq!(status, 502);
    assert_eq!(origin_requests.lock().expect("origin requests").len(), 2);

    gateway.configure(None);
    let (status, _) = gateway_http_request(
        &local,
        "GET",
        &format!("http://model.provider.invalid:{origin_port}/v1"),
        None,
        true,
    )
    .await;
    assert_eq!(status, 502);
    assert_eq!(origin_requests.lock().expect("origin requests").len(), 2);

    assert_eq!(gateway.url().await.expect("stable url"), stable_url);
}

#[tokio::test]
async fn http_forward_streams_chunked_response_before_completion() {
    let (origin_listener, origin_port) = bind_local().await;
    let continue_signal = Arc::new(Notify::new());
    let _origin_task = spawn_server(origin_listener, {
        let continue_signal = Arc::clone(&continue_signal);
        move |mut stream| {
            let continue_signal = Arc::clone(&continue_signal);
            async move {
                if read_head_raw(&mut stream).await.is_err() {
                    return;
                }
                let _ = stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
                    )
                    .await;
                let _ = stream.write_all(b"5\r\nfirst\r\n").await;
                let _ = stream.flush().await;
                continue_signal.notified().await;
                let _ = stream.write_all(b"6\r\nsecond\r\n0\r\n\r\n").await;
                let _ = stream.flush().await;
                let _ = stream.shutdown().await;
            }
        }
    });

    let proxy_state = Arc::new(HttpProxyState::default());
    let (proxy_port, _proxy_task) = spawn_http_connect_proxy(None, proxy_state).await;
    let gateway = ProxyGateway::new();
    gateway.configure(Some(config(
        format!("http://127.0.0.1:{proxy_port}"),
        "",
        "",
        None,
    )));
    let local = gateway.url().await.expect("local gateway url");
    let (_, _, auth) = parse_local_proxy(&local);
    let mut stream = open_gateway(&local).await;
    let request = format!(
        "GET http://stream.provider.invalid:{origin_port}/ HTTP/1.1\r\nHost: stream.provider.invalid:{origin_port}\r\nProxy-Authorization: {auth}\r\nConnection: close\r\n\r\n"
    );
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write request");
    let head = read_head_raw(&mut stream).await.expect("response head");
    assert_eq!(status_code(&head), 200);

    let mut received = Vec::new();
    let first_arrived = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if received.windows(5).any(|window| window == b"first") {
                return true;
            }
            let mut buffer = [0_u8; 1024];
            let Ok(read) = stream.read(&mut buffer).await else {
                return false;
            };
            if read == 0 {
                return false;
            }
            received.extend_from_slice(&buffer[..read]);
        }
    })
    .await;
    assert_eq!(first_arrived, Ok(true));
    assert!(!received.windows(6).any(|window| window == b"second"));

    continue_signal.notify_one();
    let mut rest = Vec::new();
    tokio::time::timeout(Duration::from_secs(3), stream.read_to_end(&mut rest))
        .await
        .expect("response completion timeout")
        .expect("read response rest");
    received.extend_from_slice(&rest);
    let text = String::from_utf8_lossy(&received);
    assert!(text.contains("first"));
    assert!(text.contains("second"));
    assert!(text.contains("0\r\n\r\n"));
}

#[tokio::test]
async fn connect_tunnel_preserves_large_final_response_when_upstream_closes_normally() {
    let payload = Arc::new(vec![b'x'; 1024 * 1024]);
    let (proxy_listener, proxy_port) = bind_local().await;
    let _proxy_task = spawn_server(proxy_listener, {
        let payload = Arc::clone(&payload);
        move |mut stream| {
            let payload = Arc::clone(&payload);
            async move {
                if read_head_raw(&mut stream).await.is_err() {
                    return;
                }
                let _ = stream
                    .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                    .await;
                let _ = stream.write_all(&payload).await;
                let _ = stream.flush().await;
            }
        }
    });
    let gateway = ProxyGateway::new();
    gateway.configure(Some(config(
        format!("http://127.0.0.1:{proxy_port}"),
        "",
        "",
        None,
    )));
    let local = gateway.url().await.expect("local gateway url");
    let (status, mut tunnel) = gateway_connect(&local, "provider.invalid", 443).await;
    assert_eq!(status, 200);
    let mut collected = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), tunnel.read_to_end(&mut collected))
        .await
        .expect("tunnel end timeout")
        .expect("read tunnel");
    assert_eq!(collected.len(), payload.len());
    assert_eq!(collected, *payload);
}

#[tokio::test]
async fn https_proxy_validates_tls_accepts_custom_ca_and_rejects_untrusted_or_invalid_ca() {
    let (origin_listener, origin_port) = bind_local().await;
    let origin_requests = Arc::new(Mutex::new(Vec::new()));
    let _origin_task = spawn_http_origin(origin_listener, Arc::clone(&origin_requests)).await;

    let certificates = parse_pem_certificates(TEST_SERVER_CERT).expect("test server cert");
    let key = private_key_der(TEST_SERVER_KEY);
    let server_config = ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(certificates, key)
        .expect("tls server config");
    let acceptor = Arc::new(TlsAcceptor::from(Arc::new(server_config)));
    let (tls_listener, tls_port) = bind_local().await;
    let connects = Arc::new(AtomicUsize::new(0));
    let _tls_task = spawn_server(tls_listener, {
        let acceptor = Arc::clone(&acceptor);
        let connects = Arc::clone(&connects);
        move |stream| {
            let acceptor = Arc::clone(&acceptor);
            let connects = Arc::clone(&connects);
            async move {
                let Ok(mut tls) = acceptor.accept(stream).await else {
                    return;
                };
                let Ok(head) = read_head_raw(&mut tls).await else {
                    return;
                };
                let line = first_line(&head);
                let authority = line.split_whitespace().nth(1).unwrap_or("");
                let Some(port) = authority
                    .rsplit_once(':')
                    .and_then(|(_, raw)| raw.parse::<u16>().ok())
                else {
                    return;
                };
                connects.fetch_add(1, Ordering::SeqCst);
                let Ok(mut target) = TcpStream::connect(("127.0.0.1", port)).await else {
                    let _ = tls
                        .write_all(b"HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\n\r\n")
                        .await;
                    return;
                };
                if tls
                    .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                    .await
                    .is_err()
                {
                    return;
                }
                let _ = tls.flush().await;
                let _ = tokio::io::copy_bidirectional(&mut tls, &mut target).await;
            }
        }
    });

    let gateway = ProxyGateway::new();
    gateway.configure(Some(config(
        format!("https://127.0.0.1:{tls_port}"),
        "",
        "",
        None,
    )));
    let local = gateway.url().await.expect("local gateway url");
    let (status, _) = gateway_http_request(
        &local,
        "GET",
        &format!("http://model.provider.invalid:{origin_port}/"),
        None,
        true,
    )
    .await;
    assert_eq!(status, 502);
    assert_eq!(connects.load(Ordering::SeqCst), 0);
    assert!(origin_requests.lock().expect("origin requests").is_empty());

    gateway.configure(Some(config(
        format!("https://127.0.0.1:{tls_port}"),
        "",
        "",
        Some(TEST_CERT.to_string()),
    )));
    let (status, body) = gateway_http_request(
        &local,
        "GET",
        &format!("http://model.provider.invalid:{origin_port}/"),
        None,
        true,
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(body, "model endpoint");
    assert_eq!(connects.load(Ordering::SeqCst), 1);
    assert_eq!(origin_requests.lock().expect("origin requests").len(), 1);

    gateway.configure(Some(config(
        format!("https://127.0.0.1:{tls_port}"),
        "",
        "",
        Some("not a certificate".to_string()),
    )));
    let (status, _) = gateway_http_request(
        &local,
        "GET",
        &format!("http://model.provider.invalid:{origin_port}/"),
        None,
        true,
    )
    .await;
    assert_eq!(status, 502);
    assert_eq!(connects.load(Ordering::SeqCst), 1);
    assert_eq!(origin_requests.lock().expect("origin requests").len(), 1);
}

#[derive(Clone)]
enum Socks5Mode {
    Early(Vec<u8>),
    Tunnel,
}

#[derive(Default)]
struct Socks5Records {
    methods: Mutex<Vec<u8>>,
    usernames: Mutex<Vec<String>>,
    passwords: Mutex<Vec<String>>,
    targets: Mutex<Vec<(String, u16)>>,
    accepted_auth: AtomicUsize,
    rejected_auth: AtomicUsize,
}

async fn spawn_socks5_proxy(
    authenticated: bool,
    expected_user: &str,
    expected_password: &str,
    mode: Socks5Mode,
    records: Arc<Socks5Records>,
) -> (u16, JoinHandle<()>) {
    let (listener, port) = bind_local().await;
    let expected_user = expected_user.to_string();
    let expected_password = expected_password.to_string();
    let task = spawn_server(listener, move |mut stream| {
        let expected_user = expected_user.clone();
        let expected_password = expected_password.clone();
        let mode = mode.clone();
        let records = Arc::clone(&records);
        async move {
            let Ok(greeting) = read_exact_vec(&mut stream, 2).await else {
                return;
            };
            if greeting[0] != 5 {
                return;
            }
            let Ok(methods) = read_exact_vec(&mut stream, greeting[1] as usize).await else {
                return;
            };
            records
                .methods
                .lock()
                .expect("socks methods")
                .extend(methods.iter().copied());
            let selected = if authenticated {
                if methods.contains(&2) {
                    2
                } else {
                    255
                }
            } else if methods.contains(&0) {
                0
            } else {
                255
            };
            let _ = stream.write_all(&[5]).await;
            let _ = stream.flush().await;
            tokio::task::yield_now().await;
            let _ = stream.write_all(&[selected]).await;
            let _ = stream.flush().await;
            if selected == 255 {
                return;
            }
            if authenticated {
                let Ok(header) = read_exact_vec(&mut stream, 2).await else {
                    return;
                };
                if header[0] != 1 {
                    return;
                }
                let Ok(user) = read_exact_vec(&mut stream, header[1] as usize).await else {
                    return;
                };
                let Ok(length) = read_exact_vec(&mut stream, 1).await else {
                    return;
                };
                let Ok(password) = read_exact_vec(&mut stream, length[0] as usize).await else {
                    return;
                };
                let user = String::from_utf8_lossy(&user).into_owned();
                let password = String::from_utf8_lossy(&password).into_owned();
                records
                    .usernames
                    .lock()
                    .expect("socks usernames")
                    .push(user.clone());
                records
                    .passwords
                    .lock()
                    .expect("socks passwords")
                    .push(password.clone());
                if user != expected_user || password != expected_password {
                    records.rejected_auth.fetch_add(1, Ordering::SeqCst);
                    let _ = stream.write_all(&[1, 1]).await;
                    let _ = stream.flush().await;
                    return;
                }
                records.accepted_auth.fetch_add(1, Ordering::SeqCst);
                let _ = stream.write_all(&[1, 0]).await;
                let _ = stream.flush().await;
            }
            let Ok(prefix) = read_exact_vec(&mut stream, 3).await else {
                return;
            };
            if prefix != [5, 1, 0] {
                return;
            }
            let Ok(atyp) = read_exact_vec(&mut stream, 1).await else {
                return;
            };
            let host = match atyp[0] {
                1 => {
                    let Ok(octets) = read_exact_vec(&mut stream, 4).await else {
                        return;
                    };
                    let bytes: [u8; 4] = [octets[0], octets[1], octets[2], octets[3]];
                    Ipv4Addr::from(bytes).to_string()
                }
                3 => {
                    let Ok(length) = read_exact_vec(&mut stream, 1).await else {
                        return;
                    };
                    let Ok(domain) = read_exact_vec(&mut stream, length[0] as usize).await else {
                        return;
                    };
                    String::from_utf8_lossy(&domain).into_owned()
                }
                4 => {
                    let Ok(octets) = read_exact_vec(&mut stream, 16).await else {
                        return;
                    };
                    let mut bytes = [0_u8; 16];
                    bytes.copy_from_slice(&octets);
                    Ipv6Addr::from(bytes).to_string()
                }
                _ => return,
            };
            let Ok(port_bytes) = read_exact_vec(&mut stream, 2).await else {
                return;
            };
            let target_port = u16::from_be_bytes([port_bytes[0], port_bytes[1]]);
            records
                .targets
                .lock()
                .expect("socks targets")
                .push((host, target_port));
            match mode {
                Socks5Mode::Early(payload) => {
                    let _ = stream.write_all(&[5, 0]).await;
                    let _ = stream.flush().await;
                    tokio::task::yield_now().await;
                    let _ = stream.write_all(&[0, 1, 127, 0, 0, 1, 0, 0]).await;
                    if !payload.is_empty() {
                        let _ = stream.write_all(&payload).await;
                    }
                    let _ = stream.flush().await;
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                Socks5Mode::Tunnel => {
                    let Ok(mut target) = TcpStream::connect(("127.0.0.1", target_port)).await
                    else {
                        let _ = stream.write_all(&[5, 1, 0, 1, 127, 0, 0, 1, 0, 0]).await;
                        return;
                    };
                    let _ = stream.write_all(&[5, 0]).await;
                    let _ = stream.flush().await;
                    tokio::task::yield_now().await;
                    let _ = stream.write_all(&[0, 1, 127, 0, 0, 1, 0, 0]).await;
                    let _ = stream.flush().await;
                    let _ = tokio::io::copy_bidirectional(&mut stream, &mut target).await;
                }
            }
        }
    });
    (port, task)
}

#[tokio::test]
async fn socks5_schemes_resolve_remote_dns_preserve_early_bytes_and_isolate_credentials() {
    for (scheme, authenticated) in [
        ("socks5", false),
        ("socks5", true),
        ("socks5h", false),
        ("socks5h", true),
    ] {
        let records = Arc::new(Socks5Records::default());
        let (port, _task) = spawn_socks5_proxy(
            authenticated,
            "employee",
            "secret-password",
            Socks5Mode::Early(b"ready".to_vec()),
            Arc::clone(&records),
        )
        .await;
        let config = if authenticated {
            config(
                format!("{scheme}://127.0.0.1:{port}"),
                "employee",
                "secret-password",
                None,
            )
        } else {
            config(format!("{scheme}://127.0.0.1:{port}"), "", "", None)
        };
        let mut tunnel = connect_through_proxy(&config, "provider.invalid", 443)
            .await
            .expect("socks tunnel");
        let early = read_exact_vec(&mut tunnel, 5).await.expect("early bytes");
        assert_eq!(early, b"ready");
        assert_eq!(
            records.targets.lock().expect("socks targets").as_slice(),
            &[("provider.invalid".to_string(), 443)]
        );
        if authenticated {
            assert_eq!(
                records
                    .usernames
                    .lock()
                    .expect("socks usernames")
                    .as_slice(),
                &["employee".to_string()]
            );
            assert_eq!(
                records
                    .passwords
                    .lock()
                    .expect("socks passwords")
                    .as_slice(),
                &["secret-password".to_string()]
            );
            assert_eq!(records.accepted_auth.load(Ordering::SeqCst), 1);
        }
    }

    // Rejected authentication is terminal, does not fall back and never leaks
    // the supplied password into the error text.
    let records = Arc::new(Socks5Records::default());
    let (port, _task) = spawn_socks5_proxy(
        true,
        "employee",
        "secret-password",
        Socks5Mode::Early(Vec::new()),
        Arc::clone(&records),
    )
    .await;
    let error = connect_through_proxy(
        &config(
            format!("socks5://127.0.0.1:{port}"),
            "employee",
            "wrong-secret",
            None,
        ),
        "provider.invalid",
        443,
    )
    .await
    .err()
    .expect("auth rejection");
    assert_eq!(error.code(), "proxy");
    assert!(!error.to_string().contains("wrong-secret"));
    assert_eq!(records.rejected_auth.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn socks5_gateway_tunnels_authenticated_requests_and_blocks_wrong_credentials() {
    let (origin_listener, origin_port) = bind_local().await;
    let origin_requests = Arc::new(Mutex::new(Vec::new()));
    let _origin_task = spawn_http_origin(origin_listener, Arc::clone(&origin_requests)).await;

    for scheme in ["socks5", "socks5h"] {
        let records = Arc::new(Socks5Records::default());
        let (port, _task) = spawn_socks5_proxy(
            true,
            "employee",
            "secret-password",
            Socks5Mode::Tunnel,
            Arc::clone(&records),
        )
        .await;
        let gateway = ProxyGateway::new();
        gateway.configure(Some(config(
            format!("{scheme}://127.0.0.1:{port}"),
            "employee",
            "secret-password",
            None,
        )));
        let local = gateway.url().await.expect("local gateway url");
        assert!(!local.contains("secret-password"));
        let (status, body) = gateway_http_request(
            &local,
            "GET",
            &format!("http://provider.invalid:{origin_port}/v1"),
            None,
            true,
        )
        .await;
        assert_eq!(status, 200, "scheme {scheme}");
        assert_eq!(body, "model endpoint");
        assert_eq!(
            records.targets.lock().expect("socks targets").as_slice(),
            &[("provider.invalid".to_string(), origin_port)]
        );
        assert_eq!(
            records
                .usernames
                .lock()
                .expect("socks usernames")
                .as_slice(),
            &["employee".to_string()]
        );
        let requests = origin_requests.lock().expect("origin requests").clone();
        let last = requests.last().expect("origin request");
        assert_eq!(last.header("proxy-authorization"), None);
        assert!(!body.contains("secret-password"));
    }

    let before = origin_requests.lock().expect("origin requests").len();
    let records = Arc::new(Socks5Records::default());
    let (port, _task) = spawn_socks5_proxy(
        true,
        "employee",
        "secret-password",
        Socks5Mode::Tunnel,
        Arc::clone(&records),
    )
    .await;
    let gateway = ProxyGateway::new();
    gateway.configure(Some(config(
        format!("socks5://127.0.0.1:{port}"),
        "employee",
        "wrong-secret",
        None,
    )));
    let local = gateway.url().await.expect("local gateway url");
    let (status, body) = gateway_http_request(
        &local,
        "GET",
        &format!("http://provider.invalid:{origin_port}/v1"),
        None,
        true,
    )
    .await;
    assert_eq!(status, 502);
    assert!(!body.contains("wrong-secret"));
    assert_eq!(records.rejected_auth.load(Ordering::SeqCst), 1);
    assert_eq!(
        origin_requests.lock().expect("origin requests").len(),
        before
    );
}

#[tokio::test]
async fn reconfigure_proxy_closes_active_tunnels_and_keeps_url_stable() {
    let (echo_listener, echo_port) = bind_local().await;
    let _echo_task = spawn_echo_server(echo_listener).await;
    let proxy_state = Arc::new(HttpProxyState::default());
    let (proxy_port, _proxy_task) = spawn_http_connect_proxy(
        Some(("employee".to_string(), "secret".to_string())),
        Arc::clone(&proxy_state),
    )
    .await;
    let gateway = ProxyGateway::new();
    gateway.configure(Some(config(
        format!("http://127.0.0.1:{proxy_port}"),
        "employee",
        "secret",
        None,
    )));
    let local = gateway.url().await.expect("local gateway url");
    let (status, mut tunnel) = gateway_connect(&local, "echo.provider.invalid", echo_port).await;
    assert_eq!(status, 200);
    tunnel.write_all(b"ping").await.expect("write ping");
    assert_eq!(
        read_exact_vec(&mut tunnel, 4).await.expect("read ping"),
        b"ping"
    );

    gateway.configure(Some(config(
        format!("http://127.0.0.1:{proxy_port}"),
        "employee",
        "wrong-secret",
        None,
    )));
    let closed = tokio::time::timeout(Duration::from_secs(2), async {
        let mut buffer = [0_u8; 16];
        match tunnel.read(&mut buffer).await {
            Ok(0) => true,
            Ok(_) => false,
            Err(_) => true,
        }
    })
    .await;
    assert_eq!(closed, Ok(true));
    assert_eq!(gateway.url().await.expect("stable url"), local);

    let (status, _) = gateway_connect(&local, "echo.provider.invalid", echo_port).await;
    assert_eq!(status, 502);

    gateway.configure(Some(config(
        format!("http://127.0.0.1:{proxy_port}"),
        "employee",
        "secret",
        None,
    )));
    let (status, mut tunnel) = gateway_connect(&local, "echo.provider.invalid", echo_port).await;
    assert_eq!(status, 200);
    tunnel.write_all(b"pong").await.expect("write pong");
    assert_eq!(
        read_exact_vec(&mut tunnel, 4).await.expect("read pong"),
        b"pong"
    );
    assert_eq!(gateway.url().await.expect("stable url"), local);
}

#[tokio::test]
async fn ensure_configured_installs_only_a_missing_upstream() {
    let (echo_listener, echo_port) = bind_local().await;
    let _echo_task = spawn_echo_server(echo_listener).await;
    let proxy_state = Arc::new(HttpProxyState::default());
    let (proxy_port, _proxy_task) = spawn_http_connect_proxy(
        Some(("employee".to_string(), "secret".to_string())),
        Arc::clone(&proxy_state),
    )
    .await;
    let gateway = ProxyGateway::new();
    let same = config(
        format!("http://127.0.0.1:{proxy_port}"),
        "employee",
        "secret",
        None,
    );
    gateway.ensure_configured(same.clone());
    let local = gateway.url().await.expect("local gateway url");
    let (status, mut tunnel) = gateway_connect(&local, "echo.provider.invalid", echo_port).await;
    assert_eq!(status, 200);
    tunnel.write_all(b"ping").await.expect("write ping");
    assert_eq!(
        read_exact_vec(&mut tunnel, 4).await.expect("read ping"),
        b"ping"
    );

    gateway.ensure_configured(same);
    gateway.ensure_configured(config(
        format!("http://127.0.0.1:{proxy_port}"),
        "employee",
        "other-secret",
        None,
    ));
    tunnel.write_all(b"pong").await.expect("write pong");
    assert_eq!(
        read_exact_vec(&mut tunnel, 4).await.expect("read pong"),
        b"pong"
    );
    let mut buffer = [0_u8; 1];
    let unexpected =
        tokio::time::timeout(Duration::from_millis(100), tunnel.read(&mut buffer)).await;
    assert!(unexpected.is_err(), "existing tunnel must stay open");
}

struct ActiveGuard {
    state: Arc<DiagnosticProxyState>,
}

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.state.active.fetch_sub(1, Ordering::SeqCst);
    }
}

#[derive(Default)]
struct DiagnosticProxyState {
    authorities: Mutex<Vec<String>>,
    active: AtomicUsize,
}

async fn spawn_diagnostic_proxy(
    expected_password: &str,
    state: Arc<DiagnosticProxyState>,
) -> (u16, JoinHandle<()>) {
    let (listener, port) = bind_local().await;
    let expected_password = expected_password.to_string();
    let task = spawn_server(listener, move |mut stream| {
        let expected_password = expected_password.clone();
        let state = Arc::clone(&state);
        async move {
            let Ok(head) = read_head_raw(&mut stream).await else {
                return;
            };
            let line = first_line(&head);
            let expected = basic_header("employee", &expected_password);
            if header_value_from_head(&head, "proxy-authorization").as_deref()
                != Some(expected.as_str())
            {
                let _ = stream
                    .write_all(
                        b"HTTP/1.1 407 Proxy Authentication Required\r\nConnection: close\r\n\r\n",
                    )
                    .await;
                let _ = stream.shutdown().await;
                return;
            }
            let authority = line.split_whitespace().nth(1).unwrap_or("").to_string();
            state
                .authorities
                .lock()
                .expect("diagnostic authorities")
                .push(authority.clone());
            state.active.fetch_add(1, Ordering::SeqCst);
            let _guard = ActiveGuard {
                state: Arc::clone(&state),
            };
            let host = authority
                .rsplit_once(':')
                .map(|(host, _)| host)
                .unwrap_or(authority.as_str());
            if host == "api.openai.com" || host == "api.anthropic.com" {
                if stream
                    .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                    .await
                    .is_err()
                {
                    return;
                }
                let _ = stream.flush().await;
                let mut buffer = [0_u8; 1024];
                loop {
                    match stream.read(&mut buffer).await {
                        Ok(0) | Err(_) => break,
                        Ok(_) => continue,
                    }
                }
                return;
            }
            let Some(target_port) = authority
                .rsplit_once(':')
                .and_then(|(_, raw)| raw.parse::<u16>().ok())
            else {
                return;
            };
            let Ok(mut target) = TcpStream::connect(("127.0.0.1", target_port)).await else {
                return;
            };
            if stream
                .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                .await
                .is_err()
            {
                return;
            }
            let _ = stream.flush().await;
            let _ = tokio::io::copy_bidirectional(&mut stream, &mut target).await;
        }
    });
    (port, task)
}

#[tokio::test]
async fn check_agent_proxy_preserves_existing_tunnels_and_closes_only_diagnostic_connections() {
    let (echo_listener, echo_port) = bind_local().await;
    let _echo_task = spawn_echo_server(echo_listener).await;
    let state = Arc::new(DiagnosticProxyState::default());
    let (proxy_port, _proxy_task) =
        spawn_diagnostic_proxy("secret-password", Arc::clone(&state)).await;
    let connection = config(
        format!("http://127.0.0.1:{proxy_port}"),
        "employee",
        "secret-password",
        None,
    );
    let gateway = ProxyGateway::new();
    gateway.configure(Some(connection.clone()));
    let local = gateway.url().await.expect("local gateway url");
    let (status, mut tunnel) = gateway_connect(&local, "tunnel.provider.invalid", echo_port).await;
    assert_eq!(status, 200);
    tunnel.write_all(b"ping").await.expect("write ping");
    assert_eq!(
        read_exact_vec(&mut tunnel, 4).await.expect("read ping"),
        b"ping"
    );
    assert_eq!(state.active.load(Ordering::SeqCst), 1);

    let check = check_agent_proxy(
        &connection,
        &[("api.openai.com", 443), ("api.anthropic.com", 443)],
    )
    .await;
    assert!(check.ok);
    assert_eq!(check.results.len(), 2);
    assert_eq!(check.results[0].host, "api.openai.com");
    assert_eq!(check.results[1].host, "api.anthropic.com");
    assert!(check
        .results
        .iter()
        .all(|result| result.ok && result.error.is_none()));

    let settled = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if state.active.load(Ordering::SeqCst) == 1 {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert_eq!(settled, Ok(true));

    tunnel.write_all(b"pong").await.expect("write pong");
    assert_eq!(
        read_exact_vec(&mut tunnel, 4).await.expect("read pong"),
        b"pong"
    );
    let authorities = state
        .authorities
        .lock()
        .expect("diagnostic authorities")
        .clone();
    assert!(authorities.contains(&"api.openai.com:443".to_string()));
    assert!(authorities.contains(&"api.anthropic.com:443".to_string()));

    let bad_connection = config(
        format!("http://127.0.0.1:{proxy_port}"),
        "employee",
        "wrong-secret-password",
        None,
    );
    let failed = check_agent_proxy(&bad_connection, &[("api.openai.com", 443)]).await;
    assert!(!failed.ok);
    assert_eq!(failed.results.len(), 1);
    assert!(!failed.results[0].ok);
    let error = failed.results[0].error.as_deref().unwrap_or("");
    assert!(!error.is_empty());
    assert!(!error.contains("wrong-secret-password"));
    tunnel.write_all(b"again").await.expect("write again");
    assert_eq!(
        read_exact_vec(&mut tunnel, 5).await.expect("read again"),
        b"again"
    );
    assert_eq!(state.active.load(Ordering::SeqCst), 1);
}
