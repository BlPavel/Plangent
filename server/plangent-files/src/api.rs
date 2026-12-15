//! Public module API: the `Files` handle and its constants.

use std::sync::Arc;
use std::time::Duration;

use crate::content_search::ContentSearcher;
use crate::contract::{
    ContentSearch, DirectoryListing, PathSearch, Reader, WatchEventSink, Watcher,
};
use crate::listing::TreeListing;
use crate::path_search::PathSearchCache;
use crate::reader::FileReader;
use crate::watcher::WatchRegistry;

/// Entry point of the `plangent-files` module. One instance per process;
/// cloning it shares the same caches and watchers.
#[derive(Clone)]
pub struct Files {
    inner: Arc<FilesInner>,
}

/// Shared state of one module instance.
struct FilesInner {
    reader: FileReader,
    listing: TreeListing,
    content_search: ContentSearcher,
    path_search: PathSearchCache,
    watcher: WatchRegistry,
}

impl Files {
    pub const MAX_FILE_SIZE: u64 = 1024 * 1024;
    pub const DEFAULT_MAX_MATCHES: usize = 2000;
    pub const DEFAULT_MAX_SEARCH_FILES: usize = 200;
    pub const MAX_PATH_SEARCH_FILES: usize = 50_000;
    pub const DEFAULT_PATH_CACHE_TTL: Duration = Duration::from_secs(15);
    pub const DEFAULT_DEBOUNCE: Duration = Duration::from_millis(500);

    /// Creates the module with the receiver of filesystem watch events.
    pub fn new(on_watch_event: WatchEventSink) -> Self {
        let path_search = PathSearchCache::new(Self::DEFAULT_PATH_CACHE_TTL);
        let watcher = WatchRegistry::new(path_search.clone(), on_watch_event);
        Self {
            inner: Arc::new(FilesInner {
                reader: FileReader,
                listing: TreeListing,
                content_search: ContentSearcher,
                path_search,
                watcher,
            }),
        }
    }

    /// Safe bounded file reads and their classification.
    pub fn reader(&self) -> impl Reader + '_ {
        self.inner.reader
    }

    /// Reads of working tree directories and the flat file list.
    pub fn listing(&self) -> impl DirectoryListing + '_ {
        self.inner.listing
    }

    /// Streaming full-text search over the working tree.
    pub fn content_search(&self) -> impl ContentSearch + '_ {
        self.inner.content_search
    }

    /// Cached fuzzy search of files and directories by name and path.
    pub fn path_search(&self) -> impl PathSearch + '_ {
        self.inner.path_search.clone()
    }

    /// Registry of working tree watchers.
    pub fn watcher(&self) -> impl Watcher + '_ {
        self.inner.watcher.clone()
    }
}
