//! Authenticated loopback HTTP/CONNECT gateway.
//!
//! Corporate credentials never reach agent processes: adapters receive only
//! the temporary loopback URL with generated local credentials, while the
//! gateway dials the configured upstream proxy for HTTP forwarding and CONNECT
//! tunnels. Changing the proxy configuration synchronously aborts active
//! connections so established tunnels cannot keep an old route alive.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex as AsyncMutex;
use tokio::task::JoinHandle;

use crate::models::{AgentsError, AgentsResult, UpstreamProxyConfig};

use super::auth::LocalCredentials;
use super::http::{
    build_origin_request, format_response_head, header_value, parse_connect_authority,
    parse_forward_target, parse_request_head, parse_response_head, request_framing,
    response_framing, BodyFraming, RequestHead, ResponseHead, MAX_HEADER_BYTES,
};
use super::stream::{Buffered, TunnelStream};
use super::tunnel::connect_through_proxy;

struct SharedState {
    upstream: Mutex<Option<UpstreamProxyConfig>>,
    generation: AtomicU64,
    credentials: LocalCredentials,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

struct ListenerState {
    url: String,
    task: JoinHandle<()>,
}

impl SharedState {
    fn snapshot_upstream(&self) -> (Option<UpstreamProxyConfig>, u64) {
        let guard = self.upstream.lock().expect("upstream proxy mutex");
        (guard.clone(), self.generation.load(Ordering::SeqCst))
    }
}

/// Handle to the lazily started loopback agent proxy gateway.
#[derive(Clone)]
pub struct ProxyGateway {
    shared: Arc<SharedState>,
    listener: Arc<AsyncMutex<Option<ListenerState>>>,
}

impl Default for ProxyGateway {
    fn default() -> Self {
        Self::new()
    }
}

impl ProxyGateway {
    /// Creates a stopped gateway without an upstream configuration.
    pub fn new() -> Self {
        Self {
            shared: Arc::new(SharedState {
                upstream: Mutex::new(None),
                generation: AtomicU64::new(0),
                credentials: LocalCredentials::generate(),
                tasks: Mutex::new(Vec::new()),
            }),
            listener: Arc::new(AsyncMutex::new(None)),
        }
    }

    /// Replaces the upstream configuration and synchronously aborts every
    /// active client connection and tunnel. A removed proxy blocks launches.
    pub fn configure(&self, connection: Option<UpstreamProxyConfig>) {
        {
            let mut upstream = self.shared.upstream.lock().expect("upstream proxy mutex");
            *upstream = connection;
            self.shared.generation.fetch_add(1, Ordering::SeqCst);
        }
        self.abort_tasks();
    }

    /// Installs the saved upstream when the gateway has none yet (for example
    /// before the first proxied launch after an application restart). An
    /// existing route and its active tunnels stay untouched; settings changes
    /// go through [`Self::configure`].
    pub fn ensure_configured(&self, connection: UpstreamProxyConfig) {
        {
            let mut upstream = self.shared.upstream.lock().expect("upstream proxy mutex");
            if upstream.is_some() {
                return;
            }
            *upstream = Some(connection);
            self.shared.generation.fetch_add(1, Ordering::SeqCst);
        }
        self.abort_tasks();
    }

    fn abort_tasks(&self) {
        let mut tasks = self.shared.tasks.lock().expect("gateway tasks mutex");
        for task in tasks.drain(..) {
            task.abort();
        }
    }

    /// Returns the stable loopback URL, starting the listener on first use.
    pub async fn url(&self) -> AgentsResult<String> {
        let mut listener = self.listener.lock().await;
        if let Some(state) = listener.as_ref() {
            return Ok(state.url.clone());
        }
        let bound = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|_| AgentsError::proxy("Не удалось запустить локальный прокси"))?;
        let port = bound
            .local_addr()
            .map_err(|_| AgentsError::proxy("Не удалось запустить локальный прокси"))?
            .port();
        let url = self.shared.credentials.local_url(port);
        let shared = Arc::clone(&self.shared);
        let task = tokio::spawn(async move {
            accept_loop(shared, bound).await;
        });
        *listener = Some(ListenerState {
            url: url.clone(),
            task,
        });
        Ok(url)
    }

    /// Alias matching the public facade method name.
    pub async fn local_proxy_url(&self) -> AgentsResult<String> {
        self.url().await
    }

    /// Stops accepting connections, aborts tunnels and releases the listener.
    pub async fn shutdown(&self) {
        self.configure(None);
        let mut listener = self.listener.lock().await;
        if let Some(state) = listener.take() {
            state.task.abort();
        }
    }
}

async fn accept_loop(shared: Arc<SharedState>, listener: TcpListener) {
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                let task_shared = Arc::clone(&shared);
                let handle = tokio::spawn(async move {
                    handle_client(task_shared, stream).await;
                });
                let mut tasks = shared.tasks.lock().expect("gateway tasks mutex");
                tasks.retain(|task| !task.is_finished());
                tasks.push(handle);
            }
            Err(_) => {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
    }
}

fn invalid_data(message: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, message)
}

async fn send_bytes<T: AsyncWrite + Unpin>(
    stream: &mut Buffered<T>,
    bytes: &[u8],
) -> std::io::Result<()> {
    stream.write_and_flush(bytes).await
}

async fn send_unauthorized<T: AsyncWrite + Unpin>(client: &mut Buffered<T>, connect: bool) {
    let response: &[u8] = if connect {
        b"HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=\"Plangent\"\r\nConnection: close\r\n\r\n"
    } else {
        b"HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=\"Plangent\"\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
    };
    let _ = send_bytes(client, response).await;
}

async fn send_connect_error<T: AsyncWrite + Unpin>(client: &mut Buffered<T>) {
    let _ = send_bytes(
        client,
        b"HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
    )
    .await;
}

async fn send_forward_error<T: AsyncWrite + Unpin>(client: &mut Buffered<T>) {
    let body = "Прокси недоступен. Прямое подключение отключено.";
    let response = format!(
        "HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let _ = send_bytes(client, response.as_bytes()).await;
}

async fn handle_client(shared: Arc<SharedState>, stream: TcpStream) {
    let _ = stream.set_nodelay(true);
    let mut client = Buffered::new(stream);
    let head_bytes = match client.read_head(MAX_HEADER_BYTES).await {
        Ok(bytes) => bytes,
        Err(_) => {
            let _ = send_bytes(
                &mut client,
                b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
            )
            .await;
            return;
        }
    };
    let head = match parse_request_head(&head_bytes) {
        Ok(head) => head,
        Err(_) => {
            let _ = send_bytes(
                &mut client,
                b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
            )
            .await;
            return;
        }
    };
    let connect = head.method.eq_ignore_ascii_case("CONNECT");
    let authorized = shared
        .credentials
        .authorized(header_value(&head.headers, "proxy-authorization"));
    if !authorized {
        send_unauthorized(&mut client, connect).await;
        return;
    }
    if connect {
        handle_connect(shared, client, head).await;
    } else {
        handle_forward(shared, client, head).await;
    }
}

async fn handle_connect(
    shared: Arc<SharedState>,
    mut client: Buffered<TcpStream>,
    head: RequestHead,
) {
    let (config, generation) = shared.snapshot_upstream();
    let Some(config) = config else {
        send_connect_error(&mut client).await;
        return;
    };
    let Ok((host, port)) = parse_connect_authority(&head.target) else {
        send_connect_error(&mut client).await;
        return;
    };
    let Ok(mut upstream) = connect_through_proxy(&config, &host, port).await else {
        send_connect_error(&mut client).await;
        return;
    };
    if shared.generation.load(Ordering::SeqCst) != generation {
        let _ = upstream.shutdown().await;
        send_connect_error(&mut client).await;
        return;
    }
    if client
        .write_and_flush(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        .await
        .is_err()
    {
        let _ = upstream.shutdown().await;
        return;
    }
    let head_bytes = client.take_buffered();
    if !head_bytes.is_empty() {
        if upstream.write_all(&head_bytes).await.is_err() {
            return;
        }
        let _ = upstream.flush().await;
    }
    let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
}

async fn handle_forward(
    shared: Arc<SharedState>,
    mut client: Buffered<TcpStream>,
    head: RequestHead,
) {
    let (config, generation) = shared.snapshot_upstream();
    let Some(config) = config else {
        send_forward_error(&mut client).await;
        return;
    };
    let Ok(target) = parse_forward_target(&head.target) else {
        send_forward_error(&mut client).await;
        return;
    };
    let Ok(framing) = request_framing(&head) else {
        send_forward_error(&mut client).await;
        return;
    };
    let Ok(mut tunnel) = connect_through_proxy(&config, &target.host, target.port).await else {
        send_forward_error(&mut client).await;
        return;
    };
    if shared.generation.load(Ordering::SeqCst) != generation {
        let _ = tunnel.shutdown().await;
        send_forward_error(&mut client).await;
        return;
    }
    let mut upstream = Buffered::new(tunnel);
    let request_head = build_origin_request(&head, &target);
    if upstream.write_and_flush(&request_head).await.is_err() {
        send_forward_error(&mut client).await;
        return;
    }
    let body_forwarded = match framing {
        BodyFraming::Empty => Ok(()),
        BodyFraming::ContentLength(length) => copy_exact(&mut client, &mut upstream, length).await,
        BodyFraming::Chunked => forward_chunked(&mut client, &mut upstream).await,
        BodyFraming::CloseDelimited => Err(invalid_data("unsupported request framing")),
    };
    if body_forwarded.is_err() {
        return;
    }

    let response_head = loop {
        let bytes = match upstream.read_head(MAX_HEADER_BYTES).await {
            Ok(bytes) => bytes,
            Err(_) => {
                send_forward_error(&mut client).await;
                return;
            }
        };
        let response = match parse_response_head(&bytes) {
            Ok(response) => response,
            Err(_) => {
                send_forward_error(&mut client).await;
                return;
            }
        };
        if (100..200).contains(&response.status) && response.status != 101 {
            continue;
        }
        break response;
    };
    let framing = match response_framing(&head.method, &response_head) {
        Ok(framing) => framing,
        Err(_) => {
            send_forward_error(&mut client).await;
            return;
        }
    };
    write_streaming_response(&mut client, &mut upstream, &response_head, framing).await;
}

async fn write_streaming_response(
    client: &mut Buffered<TcpStream>,
    upstream: &mut Buffered<TunnelStream>,
    head: &ResponseHead,
    framing: BodyFraming,
) {
    let response_head = format_response_head(head);
    if client.write_and_flush(&response_head).await.is_err() {
        return;
    }
    let result = match framing {
        BodyFraming::Empty => Ok(()),
        BodyFraming::ContentLength(length) => copy_exact(upstream, client, length).await,
        BodyFraming::Chunked => forward_chunked(upstream, client).await,
        BodyFraming::CloseDelimited => copy_until_eof(upstream, client).await,
    };
    if result.is_ok() {
        let _ = client.shutdown().await;
    }
}

async fn copy_exact<R, W>(reader: &mut R, writer: &mut W, mut remaining: u64) -> std::io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut buffer = [0_u8; 8192];
    while remaining > 0 {
        let want = usize::try_from(remaining.min(buffer.len() as u64))
            .map_err(|_| invalid_data("body length overflow"))?;
        let read = reader.read(&mut buffer[..want]).await?;
        if read == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "connection closed during HTTP body",
            ));
        }
        writer.write_all(&buffer[..read]).await?;
        writer.flush().await?;
        remaining -= read as u64;
    }
    Ok(())
}

async fn copy_until_eof<R, W>(reader: &mut R, writer: &mut W) -> std::io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut buffer = [0_u8; 8192];
    loop {
        let read = reader.read(&mut buffer).await?;
        if read == 0 {
            return Ok(());
        }
        writer.write_all(&buffer[..read]).await?;
        writer.flush().await?;
    }
}

async fn forward_chunked<RS, W>(reader: &mut Buffered<RS>, writer: &mut W) -> std::io::Result<()>
where
    RS: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    loop {
        let line = reader.read_line_crlf(1024).await?;
        writer.write_all(&line).await?;
        writer.flush().await?;
        let line_text = std::str::from_utf8(&line[..line.len() - 2])
            .map_err(|_| invalid_data("invalid chunk size line"))?;
        let size_text = line_text.split(';').next().unwrap_or("").trim();
        if size_text.is_empty() {
            return Err(invalid_data("missing chunk size"));
        }
        let size =
            usize::from_str_radix(size_text, 16).map_err(|_| invalid_data("invalid chunk size"))?;
        if size == 0 {
            loop {
                let trailer = reader.read_line_crlf(8192).await?;
                let done = trailer == b"\r\n";
                writer.write_all(&trailer).await?;
                writer.flush().await?;
                if done {
                    return Ok(());
                }
            }
        }
        copy_exact(reader, writer, size as u64).await?;
        let terminator = reader.read_exact_bytes(2).await?;
        if terminator != b"\r\n" {
            return Err(invalid_data("invalid chunk terminator"));
        }
        writer.write_all(&terminator).await?;
        writer.flush().await?;
    }
}
