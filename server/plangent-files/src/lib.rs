//! Read-only filesystem module for a Plangent working tree.
//!
//! Level 1 crate that operates strictly inside a working tree root and depends
//! locally only on `plangent-utils`. Consumers obtain typed interfaces from
//! [`api::Files`] and never access the filesystem or ignore rules directly.

#![forbid(unsafe_code)]

pub mod api;
pub mod content_search;
pub mod contract;
pub mod listing;
pub mod path_search;
pub mod reader;
pub mod watcher;

pub use api::Files;
pub use contract::{
    CodeFile, CodeFileContent, ContentSearch, ContentSearchEvent, ContentSearchQuery,
    ContentSearchStream, DirectoryEntry, DirectoryListing, DirectoryQuery, FilesContext,
    FilesError, FilesResult, ListFilesQuery, PathMatch, PathSearch, PathSearchQuery,
    ReadBytesOutcome, Reader, WatchEvent, WatchEventSink, WatchId, WatchOptions, WatchRegistration,
    Watcher,
};
