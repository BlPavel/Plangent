//! NDJSON JSON-RPC 2.0 connection over an ACP adapter's stdin/stdout.
//!
//! The connection owns a writer task, a reader task and a map of pending
//! requests. Adapter notifications (`session/update`) are delivered
//! synchronously on the reader task so ordering relative to a `session/new`
//! response is preserved; incoming requests (permission, filesystem) are
//! handled concurrently so waiting for developer approval never blocks other
//! protocol traffic.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::models::{AgentsError, AgentsResult};

use super::protocol::{
    decode_ndjson_line, encode_line, error_response_value, initialize_params, notification_value,
    parse_message, request_value, response_value, IncomingMessage, RpcError,
};

/// Boxed future returned by ACP request callbacks.
pub type CallbackFuture<T> = Pin<Box<dyn Future<Output = AgentsResult<T>> + Send>>;

/// Callbacks invoked by the connection for adapter-originated traffic.
#[derive(Clone)]
pub struct ConnectionCallbacks {
    /// Receives `session/update` notification params.
    pub update: Arc<dyn Fn(Value) + Send + Sync>,
    /// Handles `session/request_permission`.
    pub permission: Arc<dyn Fn(Value) -> CallbackFuture<Value> + Send + Sync>,
    /// Optional `fs/read_text_file` handler.
    pub read_text_file: Option<Arc<dyn Fn(Value) -> CallbackFuture<Value> + Send + Sync>>,
    /// Optional `fs/write_text_file` handler.
    pub write_text_file: Option<Arc<dyn Fn(Value) -> CallbackFuture<Value> + Send + Sync>>,
}

struct Inner {
    pending: Mutex<HashMap<String, oneshot::Sender<AgentsResult<Value>>>>,
    writer: Mutex<Option<mpsc::UnboundedSender<String>>>,
    next_id: AtomicU64,
    closed: AtomicBool,
    tasks: Mutex<Vec<JoinHandle<()>>>,
    closed_tx: Mutex<Option<oneshot::Sender<String>>>,
}

impl Inner {
    fn reject_pending(&self, error: &AgentsError) {
        let pending: Vec<oneshot::Sender<AgentsResult<Value>>> = {
            let mut map = self.pending.lock().expect("pending requests mutex");
            map.drain().map(|(_, sender)| sender).collect()
        };
        for sender in pending {
            let _ = sender.send(Err(error.clone()));
        }
    }

    fn send_value(&self, value: &Value) -> AgentsResult<()> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(AgentsError::acp("ACP connection closed"));
        }
        let line = encode_line(value)?;
        let sender = self
            .writer
            .lock()
            .expect("writer mutex")
            .clone()
            .ok_or_else(|| AgentsError::acp("ACP connection closed"))?;
        sender
            .send(line)
            .map_err(|_| AgentsError::acp("ACP connection closed"))
    }

    /// Signals a transport failure: rejects pending requests and optionally
    /// notifies the connection's closed watcher.
    fn trigger_close(&self, reason: &str, notify_closed: bool) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        self.reject_pending(&AgentsError::acp(reason));
        self.writer.lock().expect("writer mutex").take();
        if notify_closed {
            if let Some(sender) = self.closed_tx.lock().expect("closed signal mutex").take() {
                let _ = sender.send(reason.to_string());
            }
        }
    }

    /// Explicit local shutdown: rejects pending requests, closes pipes and
    /// aborts background tasks without reporting a transport failure.
    fn shutdown(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.reject_pending(&AgentsError::acp("ACP connection closed"));
        self.writer.lock().expect("writer mutex").take();
        self.closed_tx.lock().expect("closed signal mutex").take();
        let tasks: Vec<JoinHandle<()>> = {
            let mut tasks = self.tasks.lock().expect("connection tasks mutex");
            tasks.drain(..).collect()
        };
        for task in tasks {
            task.abort();
        }
    }
}

/// Client side of one ACP adapter transport.
pub struct AdapterConnection {
    inner: Arc<Inner>,
    read_fs: bool,
    write_fs: bool,
}

fn id_key(id: &Value) -> String {
    match id {
        Value::Number(number) => number.to_string(),
        Value::String(text) => text.clone(),
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

fn spawn_request_handler(
    inner: Weak<Inner>,
    callbacks: ConnectionCallbacks,
    id: Value,
    method: String,
    params: Value,
) {
    tokio::spawn(async move {
        let unknown_method = !matches!(
            method.as_str(),
            "session/request_permission" | "fs/read_text_file" | "fs/write_text_file"
        );
        let result: AgentsResult<Value> = match method.as_str() {
            "session/request_permission" => (callbacks.permission)(params).await,
            "fs/read_text_file" => match &callbacks.read_text_file {
                Some(handler) => handler(params).await,
                None => Err(AgentsError::acp("ACP filesystem access denied")),
            },
            "fs/write_text_file" => match &callbacks.write_text_file {
                Some(handler) => handler(params).await,
                None => Err(AgentsError::acp("ACP filesystem access denied")),
            },
            _ => Err(AgentsError::acp(format!("Method not found: {method}"))),
        };
        let Some(inner) = inner.upgrade() else {
            return;
        };
        match result {
            Ok(value) => {
                let _ = inner.send_value(&response_value(id, value));
            }
            Err(error) => {
                let message = error.to_string();
                let code = if unknown_method { -32601 } else { -32000 };
                let _ = inner.send_value(&error_response_value(id, code, &message, None));
            }
        }
    });
}

fn handle_message(weak: Weak<Inner>, callbacks: &ConnectionCallbacks, value: Value) {
    let message = match parse_message(&value) {
        Ok(message) => message,
        Err(_) => return,
    };
    match message {
        IncomingMessage::Notification { method, params } => {
            if method == "session/update" {
                (callbacks.update)(params);
            }
        }
        IncomingMessage::Request { id, method, params } => {
            spawn_request_handler(weak, callbacks.clone(), id, method, params);
        }
        IncomingMessage::Response { id, result } => {
            let sender = weak.upgrade().and_then(|inner| {
                inner
                    .pending
                    .lock()
                    .expect("pending requests mutex")
                    .remove(&id_key(&id))
            });
            if let Some(sender) = sender {
                let _ = sender.send(Ok(result));
            }
        }
        IncomingMessage::Error { id, error } => {
            let sender = weak.upgrade().and_then(|inner| {
                inner
                    .pending
                    .lock()
                    .expect("pending requests mutex")
                    .remove(&id_key(&id))
            });
            if let Some(sender) = sender {
                let mapped: RpcError = error;
                let _ = sender.send(Err(mapped.into_agents_error()));
            }
        }
    }
}

async fn writer_task_rx<W: AsyncWrite + Unpin>(
    mut writer: W,
    mut receiver: mpsc::UnboundedReceiver<String>,
    weak: Weak<Inner>,
) {
    while let Some(line) = receiver.recv().await {
        if let Err(error) = writer.write_all(line.as_bytes()).await {
            if let Some(inner) = weak.upgrade() {
                inner.trigger_close(&format!("ACP write failed: {error}"), true);
            }
            break;
        }
        if let Err(error) = writer.flush().await {
            if let Some(inner) = weak.upgrade() {
                inner.trigger_close(&format!("ACP write failed: {error}"), true);
            }
            break;
        }
    }
    let _ = writer.shutdown().await;
}

async fn reader_task_rx<R: AsyncRead + Unpin>(
    reader: R,
    weak: Weak<Inner>,
    callbacks: ConnectionCallbacks,
) {
    let mut reader = BufReader::new(reader);
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line).await {
            Ok(0) => {
                if let Some(inner) = weak.upgrade() {
                    inner.trigger_close("ACP connection closed", true);
                }
                break;
            }
            Ok(_) => match decode_ndjson_line(&line) {
                Ok(Some(value)) => handle_message(Weak::clone(&weak), &callbacks, value),
                Ok(None) => {}
                Err(error) => {
                    if let Some(inner) = weak.upgrade() {
                        inner.trigger_close(&error.to_string(), true);
                    }
                    break;
                }
            },
            Err(error) => {
                if let Some(inner) = weak.upgrade() {
                    inner.trigger_close(&format!("ACP read failed: {error}"), true);
                }
                break;
            }
        }
    }
}

/// Connects the ACP client to a reader/writer pair.
///
/// Returns the connection and a receiver that resolves with a failure reason
/// when the transport closes unexpectedly (explicit [`AdapterConnection::close`]
/// drops the sender so the receiver resolves with `Err`).
pub fn connect_streams<R, W>(
    reader: R,
    writer: W,
    callbacks: ConnectionCallbacks,
) -> (Arc<AdapterConnection>, oneshot::Receiver<String>)
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let read_fs = callbacks.read_text_file.is_some();
    let write_fs = callbacks.write_text_file.is_some();
    let (writer_tx, writer_rx) = mpsc::unbounded_channel::<String>();
    let (closed_tx, closed_rx) = oneshot::channel::<String>();
    let inner = Arc::new(Inner {
        pending: Mutex::new(HashMap::new()),
        writer: Mutex::new(Some(writer_tx)),
        next_id: AtomicU64::new(1),
        closed: AtomicBool::new(false),
        tasks: Mutex::new(Vec::new()),
        closed_tx: Mutex::new(Some(closed_tx)),
    });
    let weak = Arc::downgrade(&inner);
    let writer_handle = tokio::spawn(writer_task_rx(writer, writer_rx, Weak::clone(&weak)));
    let reader_handle = tokio::spawn(reader_task_rx(reader, Weak::clone(&weak), callbacks));
    {
        let mut tasks = inner.tasks.lock().expect("connection tasks mutex");
        tasks.push(writer_handle);
        tasks.push(reader_handle);
    }
    (
        Arc::new(AdapterConnection {
            inner,
            read_fs,
            write_fs,
        }),
        closed_rx,
    )
}

impl AdapterConnection {
    /// Sends a JSON-RPC request and waits for its matching response.
    pub async fn request(&self, method: &str, params: Value) -> AgentsResult<Value> {
        let numeric_id = self.inner.next_id.fetch_add(1, Ordering::SeqCst);
        let id = Value::from(numeric_id);
        let key = numeric_id.to_string();
        let (sender, receiver) = oneshot::channel();
        {
            let mut pending = self.inner.pending.lock().expect("pending requests mutex");
            if self.inner.closed.load(Ordering::SeqCst) {
                return Err(AgentsError::acp("ACP connection closed"));
            }
            pending.insert(key.clone(), sender);
        }
        let message = request_value(id, method, params);
        if let Err(error) = self.inner.send_value(&message) {
            self.inner
                .pending
                .lock()
                .expect("pending requests mutex")
                .remove(&key);
            return Err(error);
        }
        match receiver.await {
            Ok(result) => result,
            Err(_) => Err(AgentsError::acp("ACP connection closed")),
        }
    }

    /// Sends a JSON-RPC notification (no response expected).
    pub async fn notify(&self, method: &str, params: Value) -> AgentsResult<()> {
        self.inner.send_value(&notification_value(method, params))
    }

    /// Performs the ACP `initialize` handshake.
    pub async fn initialize(&self, version: &str) -> AgentsResult<Value> {
        let params = initialize_params(version, self.read_fs, self.write_fs);
        self.request("initialize", params).await
    }

    /// Lists Codex harness hooks for a working directory.
    pub async fn list_codex_hooks(&self, cwd: &str) -> AgentsResult<Value> {
        self.request("_codex/hooks/list", json!({"cwd": cwd})).await
    }

    /// Marks Codex harness hooks as trusted.
    pub async fn trust_codex_hooks(&self, cwd: &str, hooks: Vec<Value>) -> AgentsResult<Value> {
        self.request("_codex/hooks/trust", json!({"cwd": cwd, "hooks": hooks}))
            .await
    }

    /// Opens a new ACP session.
    pub async fn new_session(&self, params: Value) -> AgentsResult<Value> {
        self.request("session/new", params).await
    }

    /// Loads an existing ACP session.
    pub async fn load_session(&self, params: Value) -> AgentsResult<Value> {
        self.request("session/load", params).await
    }

    /// Closes an ACP session.
    pub async fn close_session(&self, session_id: &str) -> AgentsResult<Value> {
        self.request("session/close", json!({"sessionId": session_id}))
            .await
    }

    /// Sets a session config option.
    pub async fn set_config(&self, params: Value) -> AgentsResult<Value> {
        self.request("session/set_config_option", params).await
    }

    /// Sets a session mode.
    pub async fn set_mode(&self, params: Value) -> AgentsResult<Value> {
        self.request("session/set_mode", params).await
    }

    /// Sets a session model.
    pub async fn set_model(&self, params: Value) -> AgentsResult<Value> {
        self.request("session/set_model", params).await
    }

    /// Sends a prompt to a session.
    pub async fn prompt(&self, params: Value) -> AgentsResult<Value> {
        self.request("session/prompt", params).await
    }

    /// Cancels an active prompt with a notification.
    pub async fn cancel(&self, params: Value) -> AgentsResult<()> {
        self.notify("session/cancel", params).await
    }

    /// Explicitly closes the local transport (used during process shutdown).
    pub fn close(&self) {
        self.inner.shutdown();
    }

    /// Whether filesystem read callbacks were registered.
    pub fn read_fs(&self) -> bool {
        self.read_fs
    }

    /// Whether filesystem write callbacks were registered.
    pub fn write_fs(&self) -> bool {
        self.write_fs
    }
}
