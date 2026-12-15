//! JavaScript exports of the files module.
//!
//! One `Files` class serves every consumer of the process. Requests and
//! results cross the boundary as JSON; file bytes cross as `Buffer`. Watch
//! events arrive through the single weak `ThreadsafeFunction` registered in
//! the constructor, so idle watchers do not keep the Node.js event loop alive.
//! Module errors keep their server codes through [`crate::bridge::NativeError`].

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use napi::bindgen_prelude::{Buffer, Unknown};
use napi::threadsafe_function::{ThreadsafeFunction, ThreadsafeFunctionCallMode};
use napi::Status;
use plangent_files::{
    ContentSearch, ContentSearchQuery, ContentSearchStream, DirectoryListing, DirectoryQuery,
    Files, FilesContext, FilesError, ListFilesQuery, PathSearch, PathSearchQuery, Reader,
    WatchEvent, WatchId, WatchOptions, Watcher,
};
use plangent_utils::paths::to_host_path;

use crate::bridge::{NativeCallResult, NativeFilesSearchItem};

/// Filesystem watch event as it crosses the Node-API boundary.
///
/// `kind` is `"invalidated"` or `"changed"`; `root` is the canonical working
/// tree root in host path format.
#[napi(object)]
pub struct NativeWatchEvent {
    pub kind: String,
    pub root: String,
}

impl From<WatchEvent> for NativeWatchEvent {
    fn from(event: WatchEvent) -> Self {
        match event {
            WatchEvent::Invalidated { root } => Self {
                kind: "invalidated".to_owned(),
                root: to_host_path(&root).to_string_lossy().into_owned(),
            },
            WatchEvent::Changed { root } => Self {
                kind: "changed".to_owned(),
                root: to_host_path(&root).to_string_lossy().into_owned(),
            },
        }
    }
}

/// Receiver of the filesystem watch events of every registration.
///
/// The weak mode (`true`) unrefs the callback, so idle subscriptions do not
/// keep the Node.js event loop alive; a queued event still runs it.
pub type FilesWatchEventFunction =
    ThreadsafeFunction<NativeWatchEvent, Unknown<'static>, NativeWatchEvent, Status, false, true>;

struct StreamEntry {
    operation: String,
    stream: Arc<tokio::sync::Mutex<Option<ContentSearchStream>>>,
}

/// The files section of the addon.
#[napi(js_name = "Files")]
pub struct FilesModule {
    files: Files,
    contexts: Mutex<HashMap<String, FilesContext>>,
    streams: Mutex<HashMap<String, StreamEntry>>,
    next_id: AtomicU64,
}

impl FilesModule {
    fn with_files(files: Files) -> Self {
        Self {
            files,
            contexts: Mutex::new(HashMap::new()),
            streams: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(0),
        }
    }

    fn next_id(&self, prefix: &str) -> String {
        format!("{prefix}-{}", self.next_id.fetch_add(1, Ordering::Relaxed))
    }

    fn begin_files_operation(&self) -> String {
        let id = self.next_id("op");
        self.contexts
            .lock()
            .expect("files operations")
            .insert(id.clone(), FilesContext::new());
        id
    }

    fn cancel_files_operation(&self, operation: &str) {
        if let Some(context) = self
            .contexts
            .lock()
            .expect("files operations")
            .get(operation)
        {
            context.cancel();
        }
    }

    fn end_files_operation(&self, operation: &str) {
        self.contexts
            .lock()
            .expect("files operations")
            .remove(operation);
        self.streams
            .lock()
            .expect("files streams")
            .retain(|_, entry| entry.operation != operation);
    }

    async fn start_search(
        &self,
        operation: &str,
        root: String,
        query: serde_json::Value,
    ) -> NativeCallResult {
        let context = self
            .contexts
            .lock()
            .expect("files operations")
            .get(operation)
            .cloned();
        let Some(context) = context else {
            return NativeCallResult::failure("bridge", "Unknown files operation", 500);
        };
        let query = match decode::<ContentSearchQuery>(query) {
            Ok(query) => query,
            Err(error) => return NativeCallResult::files_error(error),
        };
        let search = self.files.content_search();
        match search.search(context, Path::new(&root), query).await {
            Ok(stream) => {
                let id = self.next_id("search");
                self.streams.lock().expect("files streams").insert(
                    id.clone(),
                    StreamEntry {
                        operation: operation.to_owned(),
                        stream: Arc::new(tokio::sync::Mutex::new(Some(stream))),
                    },
                );
                NativeCallResult::value(serde_json::json!({ "stream": id }))
            }
            Err(error) => NativeCallResult::files_error(error),
        }
    }

    async fn next_search(&self, stream: &str) -> NativeFilesSearchItem {
        let entry = self
            .streams
            .lock()
            .expect("files streams")
            .get(stream)
            .map(|entry| Arc::clone(&entry.stream));
        let Some(entry) = entry else {
            return NativeFilesSearchItem::done();
        };
        let mut guard = entry.lock().await;
        let item = match guard.as_mut() {
            None => NativeFilesSearchItem::done(),
            Some(search) => match search.next().await {
                None => NativeFilesSearchItem::done(),
                Some(Ok(event)) => NativeFilesSearchItem::from_event(&event),
                Some(Err(error)) => NativeFilesSearchItem::failed(error),
            },
        };
        if item.done {
            *guard = None;
        }
        item
    }
}

#[napi]
impl FilesModule {
    /// Creates the module and registers the filesystem watch event receiver.
    #[napi(constructor)]
    pub fn new(on_event: FilesWatchEventFunction) -> Self {
        let files = Files::new(Arc::new(move |event: WatchEvent| {
            let _ = on_event.call(event.into(), ThreadsafeFunctionCallMode::NonBlocking);
        }));
        Self::with_files(files)
    }

    // Paths and pure checks (synchronous) ----------------------------------

    /// Contains the target inside the project root (`plangent-utils::paths`).
    #[napi]
    pub fn resolve_project_path(&self, root: String, target: String) -> NativeCallResult {
        NativeCallResult::files_path(plangent_utils::paths::resolve_contained_path(
            Path::new(&root),
            &target,
        ))
    }

    /// Resolves a code path inside the root, forbidding `.git` and optionally
    /// the root itself.
    #[napi]
    pub fn resolve_code_path(
        &self,
        root: String,
        target: String,
        allow_root: bool,
    ) -> NativeCallResult {
        NativeCallResult::files_path(plangent_utils::paths::resolve_code_path(
            Path::new(&root),
            &target,
            allow_root,
        ))
    }

    /// Whether the bytes look binary (NUL byte or invalid UTF-8).
    #[napi]
    pub fn is_binary(&self, bytes: Buffer) -> bool {
        self.files.reader().is_binary(bytes.as_ref())
    }

    /// Validates a content search query, regex and masks.
    #[napi]
    pub fn validate_search_query(&self, query: serde_json::Value) -> NativeCallResult {
        let query = match decode::<ContentSearchQuery>(query) {
            Ok(query) => query,
            Err(error) => return NativeCallResult::files_error(error),
        };
        NativeCallResult::files(self.files.content_search().validate_query(&query))
    }

    /// Pure check whether a relative path is a relevant change.
    #[napi]
    pub fn relevant_change(&self, relative_path: String) -> bool {
        self.files.watcher().is_relevant_change(&relative_path)
    }

    /// Drops the cached path index of a root.
    #[napi]
    pub fn invalidate_path_cache(&self, root: String) {
        self.files.path_search().invalidate(Path::new(&root));
    }

    // Reads, listings and path search (asynchronous) -----------------------

    /// Bounded file read; bytes cross as `Buffer` or `{ tooLarge: true }`.
    #[napi]
    pub async fn read_bytes(
        &self,
        root: String,
        target: String,
        max_bytes: Option<u32>,
    ) -> NativeCallResult {
        let limit = max_bytes.map_or(Files::MAX_FILE_SIZE, u64::from);
        let reader = self.files.reader();
        NativeCallResult::files_read_bytes(
            reader.read_bytes(Path::new(&root), &target, limit).await,
        )
    }

    /// Classified file content for code viewing.
    #[napi]
    pub async fn read_file(&self, root: String, target: String) -> NativeCallResult {
        let reader = self.files.reader();
        NativeCallResult::files(reader.read_file(Path::new(&root), &target).await)
    }

    /// One directory level of the working tree.
    #[napi]
    pub async fn list_directory(&self, root: String, query: serde_json::Value) -> NativeCallResult {
        let query = match decode::<DirectoryQuery>(query) {
            Ok(query) => query,
            Err(error) => return NativeCallResult::files_error(error),
        };
        let listing = self.files.listing();
        NativeCallResult::files(listing.list_directory(Path::new(&root), query).await)
    }

    /// Flat POSIX file list of the working tree.
    #[napi]
    pub async fn list_files(&self, root: String, query: serde_json::Value) -> NativeCallResult {
        let query = match decode::<ListFilesQuery>(query) {
            Ok(query) => query,
            Err(error) => return NativeCallResult::files_error(error),
        };
        let listing = self.files.listing();
        NativeCallResult::files(listing.list_files(Path::new(&root), query).await)
    }

    /// Cached fuzzy search of files and directories by name and path.
    #[napi]
    pub async fn find_paths(&self, root: String, query: serde_json::Value) -> NativeCallResult {
        let query = match decode::<PathSearchQuery>(query) {
            Ok(query) => query,
            Err(error) => return NativeCallResult::files_error(error),
        };
        let search = self.files.path_search();
        NativeCallResult::files(search.find_paths(Path::new(&root), query).await)
    }

    // Streaming content search with cancellation ---------------------------

    /// Creates the cancellation context of one operation.
    #[napi]
    pub fn begin_operation(&self) -> String {
        self.begin_files_operation()
    }

    /// Requests cancellation of the operation and its running searches.
    #[napi]
    pub fn cancel_operation(&self, operation: String) {
        self.cancel_files_operation(&operation);
    }

    /// Releases the operation context and closes its streams.
    #[napi]
    pub fn end_operation(&self, operation: String) {
        self.end_files_operation(&operation);
    }

    /// Starts a search and returns `{ "stream": "<id>" }`.
    #[napi]
    pub async fn search_start(
        &self,
        operation: String,
        root: String,
        query: serde_json::Value,
    ) -> NativeCallResult {
        self.start_search(&operation, root, query).await
    }

    /// Reads the next event in order; the terminal item ends the stream.
    #[napi]
    pub async fn search_next(&self, stream: String) -> NativeFilesSearchItem {
        self.next_search(&stream).await
    }

    /// Stops the search and releases its bounded channel.
    #[napi]
    pub fn search_close(&self, stream: String) {
        self.streams.lock().expect("files streams").remove(&stream);
    }

    // Filesystem watching --------------------------------------------------

    /// Starts watching a working tree root; returns the watch registration.
    #[napi]
    pub fn watch(&self, root: String, options: Option<serde_json::Value>) -> NativeCallResult {
        let options = match options {
            Some(value) => match decode::<WatchOptions>(value) {
                Ok(options) => options,
                Err(error) => return NativeCallResult::files_error(error),
            },
            None => WatchOptions::default(),
        };
        let watcher = self.files.watcher();
        NativeCallResult::files(watcher.watch(Path::new(&root), options))
    }

    /// Idempotently removes a watch registration by identifier.
    #[napi]
    pub fn unwatch(&self, id: String) {
        let watcher = self.files.watcher();
        watcher.unwatch(&WatchId(id));
    }

    /// Closes every active watcher of the process.
    #[napi]
    pub fn shutdown(&self) {
        let watcher = self.files.watcher();
        watcher.shutdown();
    }
}

fn decode<T: serde::de::DeserializeOwned>(value: serde_json::Value) -> Result<T, FilesError> {
    serde_json::from_value(value).map_err(|error| FilesError::InvalidInput {
        message: error.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use plangent_files::ContentSearchEvent;
    use std::path::PathBuf;

    #[test]
    fn converts_watch_events_to_the_node_shape() {
        let invalidated = NativeWatchEvent::from(WatchEvent::Invalidated {
            root: PathBuf::from("/work/tree"),
        });
        assert_eq!(invalidated.kind, "invalidated");
        assert_eq!(invalidated.root, "/work/tree");

        let changed = NativeWatchEvent::from(WatchEvent::Changed {
            root: PathBuf::from("/work/tree"),
        });
        assert_eq!(changed.kind, "changed");
        assert_eq!(changed.root, "/work/tree");
    }

    #[test]
    fn end_operation_releases_contexts_and_streams() {
        let directory = tempfile::tempdir().expect("temp directory");
        let module = FilesModule::with_files(Files::new(Arc::new(|_| {})));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        runtime.block_on(async {
            let operation = module.begin_operation();
            assert!(module
                .contexts
                .lock()
                .expect("contexts")
                .contains_key(&operation));

            let started = module
                .start_search(
                    &operation,
                    directory.path().to_string_lossy().into_owned(),
                    serde_json::json!({ "query": "needle" }),
                )
                .await;
            assert!(started.ok, "search must start");
            let result: serde_json::Value =
                serde_json::from_str(started.json.as_deref().expect("stream response JSON"))
                    .expect("valid JSON");
            let stream = result["stream"].as_str().expect("stream id").to_owned();
            assert_eq!(module.streams.lock().expect("streams").len(), 1);

            module.end_operation(operation.clone());
            assert!(!module
                .contexts
                .lock()
                .expect("contexts")
                .contains_key(&operation));
            assert!(module.streams.lock().expect("streams").is_empty());

            let next = module.next_search(&stream).await;
            assert!(next.done);
            assert!(next.event.is_none());
            assert!(next.error.is_none());
        });
    }

    #[test]
    fn cancel_operation_cancels_the_stream_context() {
        let directory = tempfile::tempdir().expect("temp directory");
        let module = FilesModule::with_files(Files::new(Arc::new(|_| {})));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        runtime.block_on(async {
            let operation = module.begin_operation();
            let started = module
                .start_search(
                    &operation,
                    directory.path().to_string_lossy().into_owned(),
                    serde_json::json!({ "query": "needle" }),
                )
                .await;
            assert!(started.ok, "search must start");
            let result: serde_json::Value =
                serde_json::from_str(started.json.as_deref().expect("stream response JSON"))
                    .expect("valid JSON");
            let stream = result["stream"].as_str().expect("stream id").to_owned();

            module.cancel_operation(operation.clone());
            let next = module.next_search(&stream).await;
            assert!(next.done);
            let error = next.error.expect("cancelled error");
            assert_eq!(error.code, "cancelled");
            assert_eq!(error.status, 499);

            module.end_operation(operation);
            assert!(module.streams.lock().expect("streams").is_empty());
        });
    }

    #[test]
    fn search_next_forwards_events_and_closes_terminal_item() {
        let directory = tempfile::tempdir().expect("temp directory");
        std::fs::write(directory.path().join("a.txt"), "needle\n").expect("write fixture");
        let module = FilesModule::with_files(Files::new(Arc::new(|_| {})));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        runtime.block_on(async {
            let operation = module.begin_operation();
            let started = module
                .start_search(
                    &operation,
                    directory.path().to_string_lossy().into_owned(),
                    serde_json::json!({ "query": "needle" }),
                )
                .await;
            assert!(started.ok, "search must start");
            let result: serde_json::Value =
                serde_json::from_str(started.json.as_deref().expect("stream response JSON"))
                    .expect("valid JSON");
            let stream = result["stream"].as_str().expect("stream id").to_owned();

            let first = module.next_search(&stream).await;
            assert!(!first.done);
            let event: ContentSearchEvent =
                serde_json::from_str(first.event.as_deref().expect("match event JSON"))
                    .expect("valid event");
            assert!(matches!(
                event,
                ContentSearchEvent::Match { ref path, line: 1, .. } if path == "a.txt"
            ));

            let second = module.next_search(&stream).await;
            assert!(second.done);
            let done: ContentSearchEvent =
                serde_json::from_str(second.event.as_deref().expect("done event JSON"))
                    .expect("valid event");
            assert!(matches!(
                done,
                ContentSearchEvent::Done {
                    matches: 1,
                    files: 1,
                    truncated: false
                }
            ));

            let after = module.next_search(&stream).await;
            assert!(after.done);
            assert!(after.event.is_none());
            module.end_operation(operation);
        });
    }
}
