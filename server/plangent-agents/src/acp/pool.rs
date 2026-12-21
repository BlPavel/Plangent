//! Multi-session ACP adapter process pool.
//!
//! Compatible pinned `codex-acp` (2.x from 2.1.1) and `claude-agent-acp`
//! (0.x from 0.85.1) launches advertise `session/close` and share one
//! initialized process when the command, arguments, client version and complete
//! effective environment match. Arbitrary launchers remain isolated.
//!
//! Session creation/loading is serialized per process and early
//! `session/update` notifications received before the `session/new` response
//! are buffered and delivered only to the returned session. Notifications,
//! permission requests and filesystem callbacks are routed by ACP session id.
//! Releasing a chat closes only its ACP session; the last owner stops the whole
//! process tree through [`ProcessTreeTerminator`].

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::process::Child;
use tokio::sync::{watch, OnceCell};
use tokio::time::timeout;

use crate::models::{AgentsError, AgentsResult};
use crate::repositories::ProcessTreeTerminator;

use super::client::{connect_streams, AdapterConnection, CallbackFuture, ConnectionCallbacks};
use super::process::{build_command, spawn_stderr_collector, stderr_snapshot, terminate_process};

const INITIALIZE_TIMEOUT: Duration = Duration::from_secs(90);
const OPEN_TIMEOUT: Duration = Duration::from_secs(90);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(10);

/// Launch description of one adapter process.
#[derive(Debug, Clone)]
pub struct Launch {
    /// Command to launch (resolved against `env` like normal spawn).
    pub command: String,
    /// Arguments passed to the command.
    pub args: Vec<String>,
    /// Complete effective environment of the child.
    pub env: BTreeMap<String, String>,
    /// Client version reported in `initialize`.
    pub version: String,
    /// Whether the pool may share this process between chats.
    pub shared: bool,
}

/// Callbacks registered by one pool lease (one chat).
#[derive(Clone)]
pub struct AdapterCallbacks {
    /// Receives `session/update` notification params for this chat's sessions.
    pub update: Arc<dyn Fn(Value) + Send + Sync>,
    /// Handles `session/request_permission` for this chat's sessions.
    pub permission: Arc<dyn Fn(Value) -> CallbackFuture<Value> + Send + Sync>,
    /// Optional `fs/read_text_file` handler for this chat's sessions.
    pub read_text_file: Option<Arc<dyn Fn(Value) -> CallbackFuture<Value> + Send + Sync>>,
    /// Optional `fs/write_text_file` handler for this chat's sessions.
    pub write_text_file: Option<Arc<dyn Fn(Value) -> CallbackFuture<Value> + Send + Sync>>,
    /// Invoked once when the shared process/transport fails while this chat is
    /// still bound.
    pub failed: Arc<dyn Fn(String) + Send + Sync>,
}

fn basename(command: &str) -> &str {
    command.rsplit(['/', '\\']).next().unwrap_or(command)
}

/// Whether a configured launch belongs to one of the known multi-session
/// adapter families (pinned `npx` Codex ACP 2.x from 2.1.1 or Claude ACP 0.x
/// from 0.85.1). Other launchers stay isolated.
pub fn supports_shared_process(command: &str, args: &[String]) -> bool {
    let name = basename(command);
    let name = if name.len() >= 4 && name[name.len() - 4..].eq_ignore_ascii_case(".cmd") {
        &name[..name.len() - 4]
    } else {
        name
    };
    if !name.eq_ignore_ascii_case("npx") {
        return false;
    }
    if !matches!(args.first().map(String::as_str), Some("--yes") | Some("-y")) {
        return false;
    }
    let Some(spec) = args.get(1) else {
        return false;
    };
    let Some(rest) = spec.strip_prefix("@agentclientprotocol/") else {
        return false;
    };
    let Some((package, version)) = rest.split_once('@') else {
        return false;
    };
    let family = match package {
        "codex-acp" => "codex",
        "claude-agent-acp" => "claude",
        _ => return false,
    };
    let parts: Vec<&str> = version.split('.').collect();
    if parts.len() != 3
        || parts
            .iter()
            .any(|part| part.is_empty() || !part.chars().all(|c| c.is_ascii_digit()))
    {
        return false;
    }
    let (Ok(major), Ok(minor), Ok(patch)) = (
        parts[0].parse::<u64>(),
        parts[1].parse::<u64>(),
        parts[2].parse::<u64>(),
    ) else {
        return false;
    };
    match family {
        "codex" => major == 2 && (minor > 1 || (minor == 1 && patch >= 1)),
        "claude" => major == 0 && (minor > 85 || (minor == 85 && patch >= 1)),
        _ => false,
    }
}

fn fnv1a(bytes: &[u8], seed: u64) -> u64 {
    let mut hash = seed;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Computes the in-memory compatibility key of a launch. The entire effective
/// environment (including credentials) is hashed; secret values never appear
/// in the key or diagnostics.
pub fn launch_key(launch: &Launch) -> String {
    let env: Vec<(String, String)> = launch
        .env
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    let canonical =
        serde_json::to_string(&json!([launch.command, launch.args, launch.version, env,]))
            .unwrap_or_default();
    let bytes = canonical.as_bytes();
    let first = fnv1a(bytes, 0xcbf2_9ce4_8422_2325);
    let second = fnv1a(bytes, 0x8422_2325_cbf2_9ce4);
    format!("{first:016x}{second:016x}")
}

struct Owner {
    callbacks: AdapterCallbacks,
    session_id: Option<String>,
    released: bool,
}

struct EntryState {
    owners: BTreeMap<u64, Owner>,
    routes: HashMap<String, u64>,
    early: Vec<Value>,
    opening: bool,
    reusable: bool,
    failed: Option<String>,
    stopped: bool,
}

type PoolEntries = Arc<Mutex<HashMap<String, Arc<Entry>>>>;

struct Entry {
    key: String,
    fs: bool,
    pid: u32,
    state: Mutex<EntryState>,
    connection: Mutex<Option<Arc<AdapterConnection>>>,
    child: tokio::sync::Mutex<Option<Child>>,
    stderr: Arc<Mutex<String>>,
    ready_tx: watch::Sender<Option<Result<Value, AgentsError>>>,
    ready: watch::Receiver<Option<Result<Value, AgentsError>>>,
    initialized: Mutex<Option<Value>>,
    open_lock: tokio::sync::Mutex<()>,
    stop_result: OnceCell<Result<(), AgentsError>>,
    terminator: Arc<dyn ProcessTreeTerminator>,
    pool: Weak<Mutex<HashMap<String, Arc<Entry>>>>,
}

impl Entry {
    fn connection(&self) -> AgentsResult<Arc<AdapterConnection>> {
        self.connection
            .lock()
            .expect("connection mutex")
            .clone()
            .ok_or_else(|| AgentsError::acp("ACP connection closed"))
    }

    fn stderr_snapshot(&self) -> String {
        stderr_snapshot(&self.stderr)
    }

    async fn wait_ready(&self) -> AgentsResult<Value> {
        let mut receiver = self.ready.clone();
        loop {
            let current = receiver.borrow_and_update().clone();
            if let Some(result) = current {
                return result;
            }
            if receiver.changed().await.is_err() {
                return Err(AgentsError::acp("ACP adapter failed"));
            }
        }
    }
}

fn forget(entry: &Arc<Entry>) {
    {
        let mut state = entry.state.lock().expect("entry state mutex");
        state.reusable = false;
    }
    if let Some(pool) = entry.pool.upgrade() {
        let mut entries = pool.lock().expect("pool entries mutex");
        if let Some(existing) = entries.get(&entry.key) {
            if Arc::ptr_eq(existing, entry) {
                entries.remove(&entry.key);
            }
        }
    }
}

async fn stop_entry(entry: &Arc<Entry>) -> AgentsResult<()> {
    forget(entry);
    let result = entry
        .stop_result
        .get_or_init(|| {
            let entry = Arc::clone(entry);
            async move { stop_inner(&entry).await }
        })
        .await;
    result.clone()
}

async fn stop_inner(entry: &Arc<Entry>) -> AgentsResult<()> {
    {
        let mut state = entry.state.lock().expect("entry state mutex");
        state.stopped = true;
    }
    let connection = entry.connection.lock().expect("connection mutex").clone();
    if let Some(connection) = connection {
        connection.close();
    }
    let mut guard = entry.child.lock().await;
    if let Some(mut child) = guard.take() {
        terminate_process(entry.pid, &mut child, &entry.terminator).await
    } else {
        entry.terminator.kill_process_tree(entry.pid).await
    }
}

async fn fail_entry(entry: Arc<Entry>, reason: String) {
    let callbacks = {
        let mut state = entry.state.lock().expect("entry state mutex");
        if state.stopped || state.failed.is_some() {
            return;
        }
        state.failed = Some(reason.clone());
        state.reusable = false;
        state
            .owners
            .values()
            .filter(|owner| !owner.released)
            .map(|owner| Arc::clone(&owner.callbacks.failed))
            .collect::<Vec<_>>()
    };
    forget(&entry);
    for callback in callbacks {
        callback(reason.clone());
    }
    let _ = stop_entry(&entry).await;
}

fn bind_session(entry: &Entry, owner_id: u64, session_id: &str) -> AgentsResult<()> {
    let mut state = entry.state.lock().expect("entry state mutex");
    if let Some(existing) = state.routes.get(session_id) {
        if *existing != owner_id {
            return Err(AgentsError::acp(
                "ACP session is already owned by another chat",
            ));
        }
    }
    let Some(owner) = state.owners.get_mut(&owner_id) else {
        return Err(AgentsError::acp("ACP session closed"));
    };
    if owner.released {
        return Err(AgentsError::acp("ACP session closed"));
    }
    owner.session_id = Some(session_id.to_string());
    state.routes.insert(session_id.to_string(), owner_id);
    Ok(())
}

struct OpeningGuard<'a> {
    entry: &'a Entry,
}

impl<'a> OpeningGuard<'a> {
    fn new(entry: &'a Entry) -> Self {
        {
            let mut state = entry.state.lock().expect("entry state mutex");
            state.opening = true;
        }
        Self { entry }
    }
}

impl Drop for OpeningGuard<'_> {
    fn drop(&mut self) {
        let mut state = self.entry.state.lock().expect("entry state mutex");
        state.opening = false;
        state.early.clear();
    }
}

fn owner_id_for_session(entry: &Entry, session_id: Option<&str>) -> Option<u64> {
    let session_id = session_id?;
    let state = entry.state.lock().expect("entry state mutex");
    let owner_id = state.routes.get(session_id).copied()?;
    let owner = state.owners.get(&owner_id)?;
    (!owner.released).then_some(owner_id)
}

fn on_update(entry: &Entry, params: Value) {
    let session_id = params
        .get("sessionId")
        .and_then(Value::as_str)
        .map(str::to_string);
    let mut state = entry.state.lock().expect("entry state mutex");
    if let Some(session_id) = session_id.as_deref() {
        if let Some(owner_id) = state.routes.get(session_id).copied() {
            if let Some(owner) = state.owners.get(&owner_id) {
                if !owner.released {
                    let callback = Arc::clone(&owner.callbacks.update);
                    drop(state);
                    callback(params);
                    return;
                }
            }
        }
    }
    if state.opening && state.early.len() < 1000 {
        state.early.push(params);
    }
}

async fn route_permission(entry: &Arc<Entry>, params: Value) -> AgentsResult<Value> {
    let owner_id = owner_id_for_session(entry, params.get("sessionId").and_then(Value::as_str));
    let callback = owner_id.and_then(|owner_id| {
        let state = entry.state.lock().expect("entry state mutex");
        state
            .owners
            .get(&owner_id)
            .map(|owner| Arc::clone(&owner.callbacks.permission))
    });
    match callback {
        Some(callback) => callback(params).await,
        None => Ok(json!({"outcome": {"outcome": "cancelled"}})),
    }
}

async fn route_fs(entry: &Arc<Entry>, params: Value, read: bool) -> AgentsResult<Value> {
    let owner_id = owner_id_for_session(entry, params.get("sessionId").and_then(Value::as_str));
    let callback = owner_id.and_then(|owner_id| {
        let state = entry.state.lock().expect("entry state mutex");
        let owner = state.owners.get(&owner_id)?;
        if read {
            owner.callbacks.read_text_file.clone()
        } else {
            owner.callbacks.write_text_file.clone()
        }
    });
    match callback {
        Some(callback) => callback(params).await,
        None => Err(AgentsError::acp("ACP filesystem access denied")),
    }
}

/// Pool of ACP adapter processes shared by independent chat sessions.
pub struct AdapterPool {
    terminator: Arc<dyn ProcessTreeTerminator>,
    entries: PoolEntries,
    all_entries: Arc<Mutex<Vec<Weak<Entry>>>>,
    acquire_lock: tokio::sync::Mutex<()>,
    owner_ids: AtomicU64,
}

impl AdapterPool {
    /// Creates an empty pool whose process trees are stopped through
    /// `terminator`.
    pub fn new(terminator: Arc<dyn ProcessTreeTerminator>) -> Self {
        Self {
            terminator,
            entries: Arc::new(Mutex::new(HashMap::new())),
            all_entries: Arc::new(Mutex::new(Vec::new())),
            acquire_lock: tokio::sync::Mutex::new(()),
            owner_ids: AtomicU64::new(1),
        }
    }

    fn create_entry(&self, launch: &Launch, key: String, fs: bool) -> AgentsResult<Arc<Entry>> {
        let mut command = build_command(
            &launch.command,
            &launch.args,
            &launch.env,
            Some(&std::env::temp_dir()),
        );
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().map_err(|error| {
            AgentsError::acp(format!(
                "Failed to start ACP adapter «{}»: {error}",
                launch.command
            ))
        })?;
        let pid = child
            .id()
            .ok_or_else(|| AgentsError::acp("ACP adapter does not have a process id"))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| AgentsError::acp("ACP adapter stdin is not piped"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| AgentsError::acp("ACP adapter stdout is not piped"))?;
        let stderr_stream = child
            .stderr
            .take()
            .ok_or_else(|| AgentsError::acp("ACP adapter stderr is not piped"))?;
        let (stderr, _stderr_task) = spawn_stderr_collector(stderr_stream, 8000);
        let (ready_tx, ready_rx) = watch::channel::<Option<Result<Value, AgentsError>>>(None);
        let entry = Arc::new(Entry {
            key,
            fs,
            pid,
            state: Mutex::new(EntryState {
                owners: BTreeMap::new(),
                routes: HashMap::new(),
                early: Vec::new(),
                opening: false,
                reusable: launch.shared,
                failed: None,
                stopped: false,
            }),
            connection: Mutex::new(None),
            child: tokio::sync::Mutex::new(Some(child)),
            stderr,
            ready_tx,
            ready: ready_rx,
            initialized: Mutex::new(None),
            open_lock: tokio::sync::Mutex::new(()),
            stop_result: OnceCell::new(),
            terminator: Arc::clone(&self.terminator),
            pool: Arc::downgrade(&self.entries),
        });
        let update_entry = Arc::downgrade(&entry);
        let permission_entry = Arc::downgrade(&entry);
        let read_entry = Arc::downgrade(&entry);
        let write_entry = Arc::downgrade(&entry);
        let update: Arc<dyn Fn(Value) + Send + Sync> = Arc::new(move |params| {
            if let Some(entry) = update_entry.upgrade() {
                on_update(&entry, params);
            }
        });
        let permission: Arc<dyn Fn(Value) -> CallbackFuture<Value> + Send + Sync> =
            Arc::new(move |params| {
                let entry = permission_entry.upgrade();
                Box::pin(async move {
                    match entry {
                        Some(entry) => route_permission(&entry, params).await,
                        None => Ok(json!({"outcome": {"outcome": "cancelled"}})),
                    }
                })
            });
        let read_text_file = if fs {
            let callback: Arc<dyn Fn(Value) -> CallbackFuture<Value> + Send + Sync> =
                Arc::new(move |params| {
                    let entry = read_entry.upgrade();
                    Box::pin(async move {
                        match entry {
                            Some(entry) => route_fs(&entry, params, true).await,
                            None => Err(AgentsError::acp("ACP filesystem access denied")),
                        }
                    })
                });
            Some(callback)
        } else {
            None
        };
        let write_text_file = if fs {
            let callback: Arc<dyn Fn(Value) -> CallbackFuture<Value> + Send + Sync> =
                Arc::new(move |params| {
                    let entry = write_entry.upgrade();
                    Box::pin(async move {
                        match entry {
                            Some(entry) => route_fs(&entry, params, false).await,
                            None => Err(AgentsError::acp("ACP filesystem access denied")),
                        }
                    })
                });
            Some(callback)
        } else {
            None
        };
        let (connection, closed_rx) = connect_streams(
            stdout,
            stdin,
            ConnectionCallbacks {
                update,
                permission,
                read_text_file,
                write_text_file,
            },
        );
        *entry.connection.lock().expect("connection mutex") = Some(Arc::clone(&connection));

        let watcher_entry = Arc::clone(&entry);
        tokio::spawn(async move {
            if let Ok(reason) = closed_rx.await {
                let detail = watcher_entry.stderr_snapshot();
                let detail = detail.trim();
                let message = if detail.is_empty() {
                    reason
                } else {
                    format!("{reason}. {detail}")
                };
                fail_entry(watcher_entry, message).await;
            }
        });

        let init_entry = Arc::clone(&entry);
        let init_connection = connection;
        let version = launch.version.clone();
        tokio::spawn(async move {
            let result =
                match timeout(INITIALIZE_TIMEOUT, init_connection.initialize(&version)).await {
                    Ok(result) => result,
                    Err(_) => Err(AgentsError::acp("ACP request timed out")),
                };
            match result {
                Ok(initialized) => {
                    let closes = initialized
                        .pointer("/agentCapabilities/sessionCapabilities/close")
                        .is_some_and(|value| !value.is_null() && *value != Value::Bool(false));
                    if !closes {
                        forget(&init_entry);
                    }
                    *init_entry.initialized.lock().expect("initialized mutex") =
                        Some(initialized.clone());
                    init_entry.ready_tx.send_replace(Some(Ok(initialized)));
                }
                Err(error) => {
                    let message = error.to_string();
                    fail_entry(Arc::clone(&init_entry), message.clone()).await;
                    init_entry
                        .ready_tx
                        .send_replace(Some(Err(AgentsError::acp(message))));
                }
            }
        });
        Ok(entry)
    }

    /// Acquires a lease for one chat on a shared or isolated adapter process.
    pub async fn acquire(
        &self,
        launch: Launch,
        callbacks: AdapterCallbacks,
    ) -> AgentsResult<AdapterLease> {
        let mut launch = launch;
        loop {
            let key = launch_key(&launch);
            let fs = callbacks.read_text_file.is_some() || callbacks.write_text_file.is_some();
            let owner_id = self.owner_ids.fetch_add(1, Ordering::SeqCst);
            let entry = {
                let _selection = self.acquire_lock.lock().await;
                let existing = if launch.shared {
                    let entries = self.entries.lock().expect("pool entries mutex");
                    entries.get(&key).cloned()
                } else {
                    None
                };
                let existing = existing.filter(|entry| {
                    let state = entry.state.lock().expect("entry state mutex");
                    state.reusable && (!fs || entry.fs)
                });
                let entry = match existing {
                    Some(entry) => entry,
                    None => {
                        let entry = self.create_entry(&launch, key.clone(), fs)?;
                        if launch.shared {
                            let reusable = entry.state.lock().expect("entry state mutex").reusable;
                            if reusable {
                                self.entries
                                    .lock()
                                    .expect("pool entries mutex")
                                    .insert(key.clone(), Arc::clone(&entry));
                            }
                        }
                        self.all_entries
                            .lock()
                            .expect("all entries mutex")
                            .push(Arc::downgrade(&entry));
                        entry
                    }
                };
                {
                    let mut state = entry.state.lock().expect("entry state mutex");
                    state.owners.insert(
                        owner_id,
                        Owner {
                            callbacks: callbacks.clone(),
                            session_id: None,
                            released: false,
                        },
                    );
                }
                entry
            };
            let ready = entry.wait_ready().await;
            if let Err(error) = ready {
                entry
                    .state
                    .lock()
                    .expect("entry state mutex")
                    .owners
                    .remove(&owner_id);
                return Err(error);
            }
            let (failed, reusable, is_first) = {
                let state = entry.state.lock().expect("entry state mutex");
                (
                    state.failed.clone(),
                    state.reusable,
                    state.owners.keys().next().copied() == Some(owner_id),
                )
            };
            if let Some(reason) = failed {
                entry
                    .state
                    .lock()
                    .expect("entry state mutex")
                    .owners
                    .remove(&owner_id);
                return Err(AgentsError::acp(reason));
            }
            if !reusable && !is_first {
                entry
                    .state
                    .lock()
                    .expect("entry state mutex")
                    .owners
                    .remove(&owner_id);
                launch.shared = false;
                continue;
            }
            return Ok(AdapterLease::new(entry, owner_id));
        }
    }

    /// Stops every adapter process ever created by the pool.
    pub async fn shutdown(&self) {
        let entries: Vec<Arc<Entry>> = {
            let mut tracked = self.all_entries.lock().expect("all entries mutex");
            tracked
                .drain(..)
                .filter_map(|weak| weak.upgrade())
                .collect()
        };
        for entry in entries {
            let _ = stop_entry(&entry).await;
        }
    }
}

async fn release_inner(entry: Arc<Entry>, owner_id: u64) -> AgentsResult<()> {
    let (session_id, should_stop, stopped) = {
        let mut state = entry.state.lock().expect("entry state mutex");
        let mut session_id = None;
        if let Some(owner) = state.owners.get_mut(&owner_id) {
            owner.released = true;
            session_id = owner.session_id.take();
            if let Some(id) = &session_id {
                if state.routes.get(id) == Some(&owner_id) {
                    state.routes.remove(id);
                }
            }
        }
        state.owners.remove(&owner_id);
        let should_stop = state.owners.is_empty();
        let stopped = state.stopped;
        (session_id, should_stop, stopped)
    };
    if stopped || should_stop {
        return stop_entry(&entry).await;
    }
    if let Some(session_id) = session_id {
        let Ok(connection) = entry.connection() else {
            return Ok(());
        };
        match timeout(CLOSE_TIMEOUT, connection.close_session(&session_id)).await {
            Ok(Ok(_)) => {}
            Ok(Err(_)) | Err(_) => {
                // Never kill other chats to clean up one failed close. Drain
                // this process without admitting new chats into it.
                forget(&entry);
            }
        }
    }
    Ok(())
}

/// Lease of one chat on a pooled adapter process.
pub struct AdapterLease {
    entry: Arc<Entry>,
    owner_id: u64,
    release_result: OnceCell<Result<(), AgentsError>>,
}

impl AdapterLease {
    fn new(entry: Arc<Entry>, owner_id: u64) -> Self {
        Self {
            entry,
            owner_id,
            release_result: OnceCell::new(),
        }
    }

    fn connection(&self) -> AgentsResult<Arc<AdapterConnection>> {
        self.entry.connection()
    }

    /// OS process id of the adapter.
    pub fn pid(&self) -> u32 {
        self.entry.pid
    }

    /// Latest collected adapter stderr.
    pub fn stderr(&self) -> String {
        self.entry.stderr_snapshot()
    }

    /// Cached `initialize` response.
    pub fn initialize(&self) -> AgentsResult<Value> {
        self.entry
            .initialized
            .lock()
            .expect("initialized mutex")
            .clone()
            .ok_or_else(|| AgentsError::acp("ACP adapter is not initialized"))
    }

    async fn open_session<F>(&self, session_id: Option<String>, action: F) -> AgentsResult<Value>
    where
        F: Future<Output = AgentsResult<Value>>,
    {
        let entry = Arc::clone(&self.entry);
        let owner_id = self.owner_id;
        let outcome = timeout(OPEN_TIMEOUT, async {
            let _open_guard = entry.open_lock.lock().await;
            {
                let state = entry.state.lock().expect("entry state mutex");
                if state.stopped {
                    return Err(AgentsError::acp("ACP connection closed"));
                }
                if let Some(failed) = &state.failed {
                    return Err(AgentsError::acp(failed.clone()));
                }
                let Some(owner) = state.owners.get(&owner_id) else {
                    return Err(AgentsError::acp("ACP session closed"));
                };
                if owner.released {
                    return Err(AgentsError::acp("ACP session closed"));
                }
            }
            if let Some(session_id) = session_id.as_deref() {
                bind_session(&entry, owner_id, session_id)?;
            }
            let _opening = OpeningGuard::new(&entry);
            match action.await {
                Ok(value) => {
                    let id = if let Some(session_id) = session_id.clone() {
                        Some(session_id)
                    } else {
                        value
                            .get("sessionId")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                    };
                    let Some(id) = id else {
                        return Err(AgentsError::acp(
                            "ACP session/new response did not include sessionId",
                        ));
                    };
                    let (released, stopped) = {
                        let state = entry.state.lock().expect("entry state mutex");
                        (
                            state
                                .owners
                                .get(&owner_id)
                                .map(|owner| owner.released)
                                .unwrap_or(true),
                            state.stopped,
                        )
                    };
                    if released {
                        if !stopped {
                            if let Ok(connection) = entry.connection() {
                                let _ = timeout(CLOSE_TIMEOUT, connection.close_session(&id)).await;
                            }
                        }
                        return Err(AgentsError::acp("ACP session closed"));
                    }
                    bind_session(&entry, owner_id, &id)?;
                    let (events, callback) = {
                        let state = entry.state.lock().expect("entry state mutex");
                        let events = state
                            .early
                            .iter()
                            .filter(|event| {
                                event.get("sessionId").and_then(Value::as_str) == Some(id.as_str())
                            })
                            .cloned()
                            .collect::<Vec<_>>();
                        let callback = state
                            .owners
                            .get(&owner_id)
                            .map(|owner| Arc::clone(&owner.callbacks.update));
                        (events, callback)
                    };
                    if let Some(callback) = callback {
                        for event in events {
                            callback(event);
                        }
                    }
                    Ok(value)
                }
                Err(error) => {
                    let mut state = entry.state.lock().expect("entry state mutex");
                    let session_id = state
                        .owners
                        .get(&owner_id)
                        .and_then(|owner| owner.session_id.clone());
                    if let Some(session_id) = session_id {
                        if state.routes.get(&session_id) == Some(&owner_id) {
                            state.routes.remove(&session_id);
                        }
                    }
                    if let Some(owner) = state.owners.get_mut(&owner_id) {
                        owner.session_id = None;
                    }
                    Err(error)
                }
            }
        })
        .await;
        match outcome {
            Ok(result) => result,
            Err(_) => {
                forget(&entry);
                Err(AgentsError::acp("ACP request timed out"))
            }
        }
    }

    /// Opens a new ACP session, serializing `session/new` per process and
    /// replaying buffered early updates for the returned session id.
    pub async fn new_session(&self, params: Value) -> AgentsResult<Value> {
        let connection = self.connection()?;
        self.open_session(None, async move { connection.new_session(params).await })
            .await
    }

    /// Loads an existing ACP session, serializing `session/load` per process.
    pub async fn load_session(&self, params: Value) -> AgentsResult<Value> {
        let Some(session_id) = params
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_string)
        else {
            return Err(AgentsError::validation("session/load requires sessionId"));
        };
        let connection = self.connection()?;
        self.open_session(Some(session_id), async move {
            connection.load_session(params).await
        })
        .await
    }

    async fn with_deadline(
        &self,
        future: impl Future<Output = AgentsResult<Value>>,
    ) -> AgentsResult<Value> {
        match timeout(OPEN_TIMEOUT, future).await {
            Ok(result) => result,
            Err(_) => {
                forget(&self.entry);
                Err(AgentsError::acp("ACP request timed out"))
            }
        }
    }

    /// Sets a session config option with the pool request deadline.
    pub async fn set_config(&self, params: Value) -> AgentsResult<Value> {
        let connection = self.connection()?;
        self.with_deadline(connection.set_config(params)).await
    }

    /// Sets a session mode with the pool request deadline.
    pub async fn set_mode(&self, params: Value) -> AgentsResult<Value> {
        let connection = self.connection()?;
        self.with_deadline(connection.set_mode(params)).await
    }

    /// Sets a session model with the pool request deadline.
    pub async fn set_model(&self, params: Value) -> AgentsResult<Value> {
        let connection = self.connection()?;
        self.with_deadline(connection.set_model(params)).await
    }

    /// Sends an ACP prompt directly (different chats remain concurrent).
    pub async fn prompt(&self, params: Value) -> AgentsResult<Value> {
        self.connection()?.prompt(params).await
    }

    /// Sends the `session/cancel` notification.
    pub async fn cancel(&self, params: Value) -> AgentsResult<()> {
        self.connection()?.cancel(params).await
    }

    /// Closes one ACP session directly.
    pub async fn close_session(&self, params: Value) -> AgentsResult<Value> {
        self.connection()?.request("session/close", params).await
    }

    /// Sends an arbitrary JSON-RPC request to the adapter.
    pub async fn request(&self, method: &str, params: Value) -> AgentsResult<Value> {
        self.connection()?.request(method, params).await
    }

    /// Lists Codex harness hooks.
    pub async fn list_codex_hooks(&self, cwd: &str) -> AgentsResult<Value> {
        self.connection()?.list_codex_hooks(cwd).await
    }

    /// Marks Codex harness hooks trusted.
    pub async fn trust_codex_hooks(&self, cwd: &str, hooks: Vec<Value>) -> AgentsResult<Value> {
        self.connection()?.trust_codex_hooks(cwd, hooks).await
    }

    /// Releases this chat's ownership of the process. Idempotent.
    ///
    /// Closes only this chat's ACP session when siblings remain; the last
    /// owner stops the whole process tree through `ProcessTreeTerminator`.
    pub async fn release(&self) -> AgentsResult<()> {
        let entry = Arc::clone(&self.entry);
        let owner_id = self.owner_id;
        self.release_result
            .get_or_init(|| async move { release_inner(entry, owner_id).await })
            .await
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launch() -> Launch {
        Launch {
            command: "npx".to_string(),
            args: vec![
                "--yes".to_string(),
                "@agentclientprotocol/codex-acp@2.7.0".to_string(),
            ],
            env: BTreeMap::from([
                ("PATH".to_string(), "/bin".to_string()),
                ("SECRET_TOKEN".to_string(), "super-secret".to_string()),
            ]),
            version: "1.0.0".to_string(),
            shared: true,
        }
    }

    #[test]
    fn only_pinned_known_adapter_families_are_eligible_for_sharing() {
        for (command, args) in [
            ("npx", vec!["--yes", "@agentclientprotocol/codex-acp@2.1.1"]),
            (
                "C:\\tools\\npx.cmd",
                vec!["-y", "@agentclientprotocol/codex-acp@2.7.0"],
            ),
            (
                "npx",
                vec!["--yes", "@agentclientprotocol/claude-agent-acp@0.85.1"],
            ),
            (
                "npx",
                vec!["--yes", "@agentclientprotocol/claude-agent-acp@0.108.0"],
            ),
        ] {
            let args: Vec<String> = args.into_iter().map(str::to_string).collect();
            assert!(
                supports_shared_process(command, &args),
                "{command} {args:?}"
            );
        }
        for (command, args) in [
            ("npx", vec!["--yes", "@agentclientprotocol/codex-acp@2.0.0"]),
            ("npx", vec!["--yes", "@agentclientprotocol/codex-acp@3.0.0"]),
            (
                "npx",
                vec!["--yes", "@agentclientprotocol/codex-acp@latest"],
            ),
            ("npx", vec!["--yes", "@agentclientprotocol/unknown@2.7.0"]),
            (
                "npx",
                vec!["--yes", "@agentclientprotocol/claude-agent-acp@0.85.0"],
            ),
            (
                "npx",
                vec!["--yes", "@agentclientprotocol/claude-agent-acp@1.0.0"],
            ),
            (
                "custom",
                vec!["--yes", "@agentclientprotocol/codex-acp@2.7.0"],
            ),
            ("npx", vec!["--no", "@agentclientprotocol/codex-acp@2.7.0"]),
        ] {
            let args: Vec<String> = args.into_iter().map(str::to_string).collect();
            assert!(
                !supports_shared_process(command, &args),
                "{command} {args:?}"
            );
        }
    }

    #[test]
    fn launch_key_hashes_command_arguments_version_and_full_env() {
        let base = launch();
        let base_key = launch_key(&base);
        assert_eq!(base_key.len(), 32);
        assert!(!base_key.contains("super-secret"));
        assert_eq!(base_key, launch_key(&base));

        let mut different_command = base.clone();
        different_command.command = "node".to_string();
        assert_ne!(base_key, launch_key(&different_command));

        let mut different_args = base.clone();
        different_args.args.push("--extra".to_string());
        assert_ne!(base_key, launch_key(&different_args));

        let mut different_version = base.clone();
        different_version.version = "2.0.0".to_string();
        assert_ne!(base_key, launch_key(&different_version));

        let mut different_env = base.clone();
        different_env
            .env
            .insert("SECRET_TOKEN".to_string(), "other".to_string());
        assert_ne!(base_key, launch_key(&different_env));

        let mut added_env = base.clone();
        added_env
            .env
            .insert("MOCK_ACCOUNT".to_string(), "different".to_string());
        assert_ne!(base_key, launch_key(&added_env));
    }
}
