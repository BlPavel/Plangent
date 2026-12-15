//! Inputs, results, events, errors and public traits of the files module.
//!
//! The types cross the Node-API boundary as JSON, so every struct and enum
//! keeps the `camelCase` names the server and client contracts use.

mod error;

pub use error::{FilesError, FilesResult};

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// Context of a cancellable operation.
///
/// Cloning a context keeps the same cancellation token, so operations started
/// from one consumer can be cancelled together.
#[derive(Clone, Default)]
pub struct FilesContext {
    cancellation: CancellationToken,
}

impl FilesContext {
    pub fn new() -> Self {
        Self::default()
    }

    /// Requests cancellation of every operation sharing this context.
    pub fn cancel(&self) {
        self.cancellation.cancel();
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancellation.is_cancelled()
    }

    pub(crate) fn cancellation_token(&self) -> CancellationToken {
        self.cancellation.clone()
    }
}

/// Result of a bounded file read.
#[derive(Clone, Debug)]
pub enum ReadBytesOutcome {
    Bytes {
        path: String,
        size: u64,
        bytes: Vec<u8>,
    },
    TooLarge {
        path: String,
        size: u64,
    },
}

/// Classified content of a file for code viewing.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum CodeFileContent {
    Text { content: String },
    Image { mime: String },
    Binary,
    TooLarge,
}

/// File content returned for code viewing.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeFile {
    pub path: String,
    pub size: u64,
    #[serde(flatten)]
    pub content: CodeFileContent,
}

/// One entry of a working tree directory (without Git statuses).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectoryEntry {
    pub name: String,
    pub path: String,
    pub directory: bool,
    pub ignored: bool,
}

/// Query of one directory level.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectoryQuery {
    /// Relative directory inside the root (an empty string means the root).
    #[serde(default)]
    pub directory: String,
    #[serde(default)]
    pub include_ignored: bool,
}

/// Query of the flat file list.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListFilesQuery {
    #[serde(default)]
    pub include_ignored: bool,
}

/// Query of the content search.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentSearchQuery {
    /// Non-empty single-line string (at most 4096 characters, no `\r`, `\n`, `\0`).
    pub query: String,
    #[serde(default)]
    pub case_sensitive: bool,
    #[serde(default)]
    pub whole_word: bool,
    #[serde(default)]
    pub regex: bool,
    /// Comma-separated glob masks (at most 1024 characters, no `\0`).
    #[serde(default)]
    pub mask: Option<String>,
    #[serde(default)]
    pub max_matches: Option<usize>,
    #[serde(default)]
    pub max_files: Option<usize>,
    #[serde(default)]
    pub max_file_size: Option<u64>,
}

/// Event of a content search stream.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ContentSearchEvent {
    Match {
        path: String,
        line: u32,
        text: String,
    },
    Done {
        matches: usize,
        files: usize,
        truncated: bool,
    },
}

/// Stream of content search results with a bounded buffer.
///
/// Dropping the stream cancels the background scan.
#[derive(Debug)]
pub struct ContentSearchStream {
    receiver: mpsc::Receiver<FilesResult<ContentSearchEvent>>,
    cancel: CancellationToken,
    external_cancel: Option<CancellationToken>,
    finished: bool,
}

impl ContentSearchStream {
    pub(crate) fn new(
        receiver: mpsc::Receiver<FilesResult<ContentSearchEvent>>,
        cancel: CancellationToken,
        external_cancel: Option<CancellationToken>,
    ) -> Self {
        Self {
            receiver,
            cancel,
            external_cancel,
            finished: false,
        }
    }

    pub async fn next(&mut self) -> Option<FilesResult<ContentSearchEvent>> {
        if self.finished {
            return None;
        }
        let item = if let Some(external) = self.external_cancel.clone() {
            if external.is_cancelled() {
                return Some(self.cancelled());
            }
            tokio::select! {
                biased;
                _ = external.cancelled() => return Some(self.cancelled()),
                item = self.receiver.recv() => item,
            }
        } else {
            self.receiver.recv().await
        };
        self.finish_if_terminal(item)
    }

    fn cancelled(&mut self) -> FilesResult<ContentSearchEvent> {
        self.cancel.cancel();
        self.finished = true;
        Err(FilesError::Cancelled)
    }

    fn finish_if_terminal(
        &mut self,
        item: Option<FilesResult<ContentSearchEvent>>,
    ) -> Option<FilesResult<ContentSearchEvent>> {
        match &item {
            None | Some(Err(_)) => self.finished = true,
            Some(Ok(ContentSearchEvent::Done { .. })) => self.finished = true,
            Some(Ok(ContentSearchEvent::Match { .. })) => {}
        }
        item
    }
}

impl Drop for ContentSearchStream {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// Query of the fuzzy path search.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PathSearchQuery {
    #[serde(default)]
    pub query: String,
    /// Maximum number of results (50 by default).
    pub limit: Option<usize>,
}

/// Entry found by the path search.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PathMatch {
    /// POSIX path; directories end with `/`.
    pub path: String,
    pub dir: bool,
}

/// Identifier of a watch registration.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WatchId(pub String);

/// Options of a filesystem watch.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchOptions {
    /// Debounce delay for [`WatchEvent::Changed`] (500 ms by default).
    #[serde(default)]
    pub debounce_ms: Option<u64>,
    /// Automatically watch the local `.git` or the `gitdir:` linked worktree (`true` by default).
    #[serde(default)]
    pub watch_git_metadata: Option<bool>,
    /// Additional directories watched non-recursively.
    #[serde(default)]
    pub extra_paths: Vec<PathBuf>,
}

/// Result of starting a filesystem watch.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchRegistration {
    pub id: WatchId,
    pub root: PathBuf,
    /// `true` when recursive observation of the whole working tree is active.
    pub recursive: bool,
}

/// Event published by the filesystem watcher.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum WatchEvent {
    /// Immediate signal about any filesystem activity or watcher error (resets caches).
    Invalidated { root: PathBuf },
    /// Filtered and debounced notification about a relevant change.
    Changed { root: PathBuf },
}

/// Receiver of filesystem watcher events.
pub type WatchEventSink = Arc<dyn Fn(WatchEvent) + Send + Sync>;

/// Safe bounded file reads and their classification.
pub trait Reader {
    fn read_bytes(
        &self,
        root: &Path,
        target: &str,
        max_bytes: u64,
    ) -> impl Future<Output = FilesResult<ReadBytesOutcome>> + Send;

    fn read_file(
        &self,
        root: &Path,
        target: &str,
    ) -> impl Future<Output = FilesResult<CodeFile>> + Send;

    fn is_binary(&self, bytes: &[u8]) -> bool;

    fn image_mime(&self, path: &str) -> Option<&'static str>;
}

/// Directory content reads and working tree traversal respecting ignore files.
pub trait DirectoryListing {
    /// Returns one directory level: directories first, then sorted by name.
    fn list_directory(
        &self,
        root: &Path,
        query: DirectoryQuery,
    ) -> impl Future<Output = FilesResult<Vec<DirectoryEntry>>> + Send;

    /// Returns POSIX paths of files in the working tree.
    fn list_files(
        &self,
        root: &Path,
        query: ListFilesQuery,
    ) -> impl Future<Output = FilesResult<Vec<String>>> + Send;
}

/// Streaming full-text search over the working tree.
pub trait ContentSearch {
    fn validate_query(&self, query: &ContentSearchQuery) -> FilesResult<()>;

    fn search(
        &self,
        context: FilesContext,
        root: &Path,
        query: ContentSearchQuery,
    ) -> impl Future<Output = FilesResult<ContentSearchStream>> + Send;
}

/// Cached fuzzy search of files and directories by name and path.
pub trait PathSearch {
    fn find_paths(
        &self,
        root: &Path,
        query: PathSearchQuery,
    ) -> impl Future<Output = FilesResult<Vec<PathMatch>>> + Send;

    fn invalidate(&self, root: &Path);
}

/// Registry of working tree watchers.
pub trait Watcher {
    fn watch(&self, root: &Path, options: WatchOptions) -> FilesResult<WatchRegistration>;
    /// Idempotently removes the registration; the last one closes the OS watcher.
    fn unwatch(&self, id: &WatchId);
    /// Closes all active watchers when the process shuts down.
    fn shutdown(&self);
    /// Pure check whether a relative path is a relevant change.
    fn is_relevant_change(&self, relative_path: &str) -> bool;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_clone_shares_cancellation() {
        let context = FilesContext::new();
        let clone = context.clone();
        assert!(!context.is_cancelled());
        clone.cancel();
        assert!(context.is_cancelled());
    }

    #[test]
    fn deserializes_directory_and_file_queries_with_defaults() {
        let directory: DirectoryQuery =
            serde_json::from_value(serde_json::json!({})).expect("decode");
        assert!(directory.directory.is_empty());
        assert!(!directory.include_ignored);

        let directory: DirectoryQuery = serde_json::from_value(
            serde_json::json!({ "directory": "src", "includeIgnored": true }),
        )
        .expect("decode");
        assert_eq!(directory.directory, "src");
        assert!(directory.include_ignored);

        let files: ListFilesQuery = serde_json::from_value(serde_json::json!({})).expect("decode");
        assert!(!files.include_ignored);
        let files: ListFilesQuery =
            serde_json::from_value(serde_json::json!({ "includeIgnored": true })).expect("decode");
        assert!(files.include_ignored);
    }

    #[test]
    fn serializes_code_files_with_flattened_kind() {
        let text = CodeFile {
            path: "src/a.ts".to_owned(),
            size: 5,
            content: CodeFileContent::Text {
                content: "line\n".to_owned(),
            },
        };
        assert_eq!(
            serde_json::to_value(&text).expect("encode"),
            serde_json::json!({
                "path": "src/a.ts",
                "size": 5,
                "kind": "text",
                "content": "line\n",
            })
        );

        let image = CodeFile {
            path: "image.svg".to_owned(),
            size: 10,
            content: CodeFileContent::Image {
                mime: "image/svg+xml".to_owned(),
            },
        };
        assert_eq!(
            serde_json::to_value(&image).expect("encode"),
            serde_json::json!({
                "path": "image.svg",
                "size": 10,
                "kind": "image",
                "mime": "image/svg+xml",
            })
        );

        let binary = CodeFile {
            path: "binary.bin".to_owned(),
            size: 3,
            content: CodeFileContent::Binary,
        };
        assert_eq!(
            serde_json::to_value(&binary).expect("encode"),
            serde_json::json!({ "path": "binary.bin", "size": 3, "kind": "binary" })
        );

        let too_large = CodeFile {
            path: "large.txt".to_owned(),
            size: 2048,
            content: CodeFileContent::TooLarge,
        };
        assert_eq!(
            serde_json::to_value(&too_large).expect("encode"),
            serde_json::json!({ "path": "large.txt", "size": 2048, "kind": "too-large" })
        );
    }

    #[test]
    fn serializes_search_and_watch_events() {
        let matched = ContentSearchEvent::Match {
            path: "a.ts".to_owned(),
            line: 2,
            text: "needle".to_owned(),
        };
        assert_eq!(
            serde_json::to_value(&matched).expect("encode"),
            serde_json::json!({
                "type": "match",
                "path": "a.ts",
                "line": 2,
                "text": "needle",
            })
        );

        let done = ContentSearchEvent::Done {
            matches: 1,
            files: 1,
            truncated: false,
        };
        assert_eq!(
            serde_json::to_value(&done).expect("encode"),
            serde_json::json!({
                "type": "done",
                "matches": 1,
                "files": 1,
                "truncated": false,
            })
        );

        let invalidated = WatchEvent::Invalidated {
            root: PathBuf::from("/work/tree"),
        };
        assert_eq!(
            serde_json::to_value(&invalidated).expect("encode"),
            serde_json::json!({ "kind": "invalidated", "root": "/work/tree" })
        );
        let changed = WatchEvent::Changed {
            root: PathBuf::from("/work/tree"),
        };
        assert_eq!(
            serde_json::to_value(&changed).expect("encode"),
            serde_json::json!({ "kind": "changed", "root": "/work/tree" })
        );
    }

    #[test]
    fn watch_id_is_a_transparent_string() {
        let id = WatchId("watch-1".to_owned());
        assert_eq!(
            serde_json::to_value(&id).expect("encode"),
            serde_json::json!("watch-1")
        );
        let decoded: WatchId =
            serde_json::from_value(serde_json::json!("watch-1")).expect("decode");
        assert_eq!(decoded, id);
    }
}
