//! JavaScript exports of the Git module.
//!
//! One `Git` class serves every consumer of the process. Requests are decoded
//! from JSON objects, results are encoded back to JSON and byte payloads cross
//! the boundary as `Buffer`. Errors keep their server codes through
//! [`crate::bridge::NativeError`].

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use napi::bindgen_prelude::Buffer;
use plangent_git::{
    AmendRequest, BranchAction, Changes, CherryPickRequest, CloneRequest, CommitId,
    CommitMessageRequest, CommitMessageSettings, CommitPlan, CommitRequest, ConflictSide,
    Conflicts, CreateWorktree, DiffQuery, DiscardRequest, ExcludeUpdate, FetchRequest, FileQuery,
    Git, GitContext, GitError, GitRef, HistoryQuery, InternalRefAction, MergeRequest, PushRequest,
    RebaseRequest, RefPair, RefQuery, RemoteRefsQuery, Remotes, RemoveWorktree, RepoPath,
    Repository, ResetRequest, Resolution, RevertRequest, RevisionFile, RollbackCommits,
    SearchQuery, SearchStream, SquashRequest, StashAction, TagAction, WorktreeRemovalQuery,
    Worktrees,
};

use crate::bridge::{
    NativeCallResult, NativeIndexStages, NativeSearchItem, NativeStagesResult, OperationRegistry,
    ProgressFunction,
};

struct StreamEntry {
    operation: String,
    stream: Arc<tokio::sync::Mutex<Option<SearchStream>>>,
}

/// The Git section of the addon.
#[napi(js_name = "Git")]
#[derive(Default)]
pub struct GitModule {
    git: Git,
    operations: Arc<OperationRegistry>,
    streams: Mutex<HashMap<String, StreamEntry>>,
}

#[napi]
impl GitModule {
    #[napi(constructor)]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates the context of one operation. The adapter passes the progress
    /// receiver converted from the server's callback and the optional timeout.
    #[napi]
    pub fn begin_operation(
        &self,
        progress: Option<ProgressFunction>,
        timeout_ms: Option<u32>,
    ) -> String {
        self.operations.begin(progress, timeout_ms)
    }

    /// Requests cancellation of the operation; its Git process tree is stopped.
    #[napi]
    pub fn cancel_operation(&self, operation: String) {
        self.operations.cancel(&operation);
    }

    /// Releases the operation context, its progress callback and any stream it
    /// started. The adapter calls it on success, failure and cancellation.
    #[napi]
    pub fn end_operation(&self, operation: String) {
        self.operations.finish(&operation);
        self.streams
            .lock()
            .expect("search streams")
            .retain(|_, entry| entry.operation != operation);
    }

    // Repository reads -----------------------------------------------------

    /// Determines the working tree and Git directories of a folder.
    #[napi]
    pub async fn repository_discover(&self, path: String) -> NativeCallResult {
        match self
            .git
            .repository(GitContext::new())
            .discover(&PathBuf::from(path))
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn repository_status(
        &self,
        operation: String,
        repository: String,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        match self
            .git
            .repository(context)
            .status(&as_repo(repository))
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn repository_summary(
        &self,
        operation: String,
        repository: String,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        match self
            .git
            .repository(context)
            .summary(&as_repo(repository))
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn repository_changes(
        &self,
        operation: String,
        repository: String,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        match self
            .git
            .repository(context)
            .changes(&as_repo(repository))
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn repository_refs(
        &self,
        operation: String,
        repository: String,
        query: serde_json::Value,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        let query: RefQuery = match decode(query) {
            Ok(query) => query,
            Err(error) => return NativeCallResult::error(error),
        };
        match self
            .git
            .repository(context)
            .refs(&as_repo(repository), query)
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn repository_resolve_ref(
        &self,
        operation: String,
        repository: String,
        reference: String,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        let reference = match GitRef::new(reference) {
            Ok(reference) => reference,
            Err(error) => return NativeCallResult::error(error),
        };
        match self
            .git
            .repository(context)
            .resolve_ref(&as_repo(repository), &reference)
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn repository_merge_base(
        &self,
        operation: String,
        repository: String,
        range: serde_json::Value,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        let range: RefPair = match decode(range) {
            Ok(range) => range,
            Err(error) => return NativeCallResult::error(error),
        };
        match self
            .git
            .repository(context)
            .merge_base(&as_repo(repository), range)
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn repository_is_ancestor(
        &self,
        operation: String,
        repository: String,
        range: serde_json::Value,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        let range: RefPair = match decode(range) {
            Ok(range) => range,
            Err(error) => return NativeCallResult::error(error),
        };
        match self
            .git
            .repository(context)
            .is_ancestor(&as_repo(repository), range)
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn repository_history(
        &self,
        operation: String,
        repository: String,
        query: serde_json::Value,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        let query: HistoryQuery = match decode(query) {
            Ok(query) => query,
            Err(error) => return NativeCallResult::error(error),
        };
        match self
            .git
            .repository(context)
            .history(&as_repo(repository), query)
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn repository_history_count(
        &self,
        operation: String,
        repository: String,
        range: serde_json::Value,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        let range: RefPair = match decode(range) {
            Ok(range) => range,
            Err(error) => return NativeCallResult::error(error),
        };
        match self
            .git
            .repository(context)
            .history_count(&as_repo(repository), range)
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn repository_commit_message(
        &self,
        operation: String,
        repository: String,
        commit: String,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        let commit = match CommitId::new(commit) {
            Ok(commit) => commit,
            Err(error) => return NativeCallResult::error(error),
        };
        match self
            .git
            .repository(context)
            .commit_message(&as_repo(repository), &commit)
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn repository_diff(
        &self,
        operation: String,
        repository: String,
        query: serde_json::Value,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        let query: DiffQuery = match decode(query) {
            Ok(query) => query,
            Err(error) => return NativeCallResult::error(error),
        };
        match self
            .git
            .repository(context)
            .diff(&as_repo(repository), query)
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn repository_read_file(
        &self,
        operation: String,
        repository: String,
        query: serde_json::Value,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        let query: RevisionFile = match decode(query) {
            Ok(query) => query,
            Err(error) => return NativeCallResult::error(error),
        };
        match self
            .git
            .repository(context)
            .read_file(&as_repo(repository), query)
            .await
        {
            Ok(value) => NativeCallResult::bytes(value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn repository_snapshot(
        &self,
        operation: String,
        repository: String,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        match self
            .git
            .repository(context)
            .snapshot(&as_repo(repository))
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    /// Starts a search and returns `{ "stream": "<id>" }`.
    #[napi]
    pub async fn repository_search(
        &self,
        operation: String,
        repository: String,
        query: serde_json::Value,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        let query: SearchQuery = match decode(query) {
            Ok(query) => query,
            Err(error) => return NativeCallResult::error(error),
        };
        match self
            .git
            .repository(context)
            .search(&as_repo(repository), query)
            .await
        {
            Ok(stream) => {
                let id = self.operations.next_id("search");
                self.streams.lock().expect("search streams").insert(
                    id.clone(),
                    StreamEntry {
                        operation,
                        stream: Arc::new(tokio::sync::Mutex::new(Some(stream))),
                    },
                );
                NativeCallResult::value(serde_json::json!({ "stream": id }))
            }
            Err(error) => NativeCallResult::error(error),
        }
    }

    /// Reads the next match in order; the first terminal item ends the stream.
    #[napi]
    pub async fn search_next(&self, stream: String) -> NativeSearchItem {
        let entry = self
            .streams
            .lock()
            .expect("search streams")
            .get(&stream)
            .map(|entry| Arc::clone(&entry.stream));
        let Some(entry) = entry else {
            return NativeSearchItem::done();
        };
        let mut guard = entry.lock().await;
        let item = match guard.as_mut() {
            None => NativeSearchItem::done(),
            Some(search) => match search.next().await {
                None => NativeSearchItem::done(),
                Some(Ok(found)) => NativeSearchItem::matched(&found),
                Some(Err(error)) => NativeSearchItem::failed(error),
            },
        };
        if item.done {
            *guard = None;
        }
        item
    }

    /// Stops the search and releases its bounded channel.
    #[napi]
    pub fn search_close(&self, stream: String) {
        self.streams.lock().expect("search streams").remove(&stream);
    }

    #[napi]
    pub async fn repository_list_files(
        &self,
        operation: String,
        repository: String,
        query: serde_json::Value,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        let query: FileQuery = match decode(query) {
            Ok(query) => query,
            Err(error) => return NativeCallResult::error(error),
        };
        match self
            .git
            .repository(context)
            .list_files(&as_repo(repository), query)
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn repository_hook_support_files(
        &self,
        operation: String,
        repository: String,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        match self
            .git
            .repository(context)
            .hook_support_files(&as_repo(repository))
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn repository_update_excludes(
        &self,
        operation: String,
        repository: String,
        update: serde_json::Value,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        let update: ExcludeUpdate = match decode(update) {
            Ok(update) => update,
            Err(error) => return NativeCallResult::error(error),
        };
        match self
            .git
            .repository(context)
            .update_excludes(&as_repo(repository), update)
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn repository_recent_coauthors(
        &self,
        operation: String,
        repository: String,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        match self
            .git
            .repository(context)
            .recent_coauthors(&as_repo(repository))
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    // Remotes --------------------------------------------------------------

    #[napi]
    pub async fn remotes_origin(&self, operation: String, repository: String) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        match self.git.remotes(context).origin(&as_repo(repository)).await {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub fn remotes_parse_url(&self, raw: String) -> NativeCallResult {
        match self.git.remotes(GitContext::new()).parse_url(&raw) {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub fn remotes_same_url(&self, left: String, right: String) -> NativeCallResult {
        NativeCallResult::value(serde_json::Value::Bool(
            self.git.remotes(GitContext::new()).same_url(&left, &right),
        ))
    }

    #[napi]
    pub async fn remotes_clone(
        &self,
        operation: String,
        request: serde_json::Value,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        let request: CloneRequest = match decode(request) {
            Ok(request) => request,
            Err(error) => return NativeCallResult::error(error),
        };
        match self.git.remotes(context).clone(request).await {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn remotes_fetch(
        &self,
        operation: String,
        repository: String,
        request: serde_json::Value,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        let request: FetchRequest = match decode(request) {
            Ok(request) => request,
            Err(error) => return NativeCallResult::error(error),
        };
        match self
            .git
            .remotes(context)
            .fetch(&as_repo(repository), request)
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn remotes_pull(
        &self,
        operation: String,
        repository: String,
        request: serde_json::Value,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        let request: plangent_git::PullRequest = match decode(request) {
            Ok(request) => request,
            Err(error) => return NativeCallResult::error(error),
        };
        match self
            .git
            .remotes(context)
            .pull(&as_repo(repository), request)
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn remotes_push(
        &self,
        operation: String,
        repository: String,
        request: serde_json::Value,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        let request: PushRequest = match decode(request) {
            Ok(request) => request,
            Err(error) => return NativeCallResult::error(error),
        };
        match self
            .git
            .remotes(context)
            .push(&as_repo(repository), request)
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn remotes_ls_remote(
        &self,
        operation: String,
        request: serde_json::Value,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        let request: RemoteRefsQuery = match decode(request) {
            Ok(request) => request,
            Err(error) => return NativeCallResult::error(error),
        };
        match self.git.remotes(context).ls_remote(request).await {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn remotes_is_published(
        &self,
        operation: String,
        repository: String,
        range: serde_json::Value,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        let range: RefPair = match decode(range) {
            Ok(range) => range,
            Err(error) => return NativeCallResult::error(error),
        };
        match self
            .git
            .remotes(context)
            .is_published(&as_repo(repository), range)
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    // Changes --------------------------------------------------------------

    #[napi]
    pub async fn changes_stage(
        &self,
        operation: String,
        repository: String,
        paths: Vec<String>,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        let paths = to_paths(paths);
        match self
            .git
            .changes(context)
            .stage(&as_repo(repository), &paths)
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn changes_unstage(
        &self,
        operation: String,
        repository: String,
        paths: Vec<String>,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        let paths = to_paths(paths);
        match self
            .git
            .changes(context)
            .unstage(&as_repo(repository), &paths)
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn changes_discard(
        &self,
        operation: String,
        repository: String,
        request: serde_json::Value,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        let request: DiscardRequest = match decode(request) {
            Ok(request) => request,
            Err(error) => return NativeCallResult::error(error),
        };
        match self
            .git
            .changes(context)
            .discard(&as_repo(repository), request)
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    /// Pure message assembly and policy check. Kept synchronous: it never
    /// touches the repository or the Git CLI.
    #[napi]
    pub fn changes_prepare_commit_message(&self, request: serde_json::Value) -> NativeCallResult {
        let request: CommitMessageRequest = match decode(request) {
            Ok(request) => request,
            Err(error) => return NativeCallResult::error(error),
        };
        match self
            .git
            .changes(GitContext::new())
            .prepare_commit_message(request)
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub fn changes_validate_commit_message(
        &self,
        message: String,
        settings: serde_json::Value,
    ) -> NativeCallResult {
        let settings: CommitMessageSettings = match decode(settings) {
            Ok(settings) => settings,
            Err(error) => return NativeCallResult::error(error),
        };
        match self
            .git
            .changes(GitContext::new())
            .validate_commit_message(&message, &settings)
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub fn changes_clean_commit_message(
        &self,
        message: String,
        settings: serde_json::Value,
    ) -> NativeCallResult {
        let settings: CommitMessageSettings = match decode(settings) {
            Ok(settings) => settings,
            Err(error) => return NativeCallResult::error(error),
        };
        match self
            .git
            .changes(GitContext::new())
            .clean_commit_message(&message, &settings)
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn changes_commit(
        &self,
        operation: String,
        repository: String,
        request: serde_json::Value,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        let request: CommitRequest = match decode(request) {
            Ok(request) => request,
            Err(error) => return NativeCallResult::error(error),
        };
        match self
            .git
            .changes(context)
            .commit(&as_repo(repository), request)
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn changes_amend(
        &self,
        operation: String,
        repository: String,
        request: serde_json::Value,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        let request: AmendRequest = match decode(request) {
            Ok(request) => request,
            Err(error) => return NativeCallResult::error(error),
        };
        match self
            .git
            .changes(context)
            .amend(&as_repo(repository), request)
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn changes_squash(
        &self,
        operation: String,
        repository: String,
        request: serde_json::Value,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        let request: SquashRequest = match decode(request) {
            Ok(request) => request,
            Err(error) => return NativeCallResult::error(error),
        };
        match self
            .git
            .changes(context)
            .squash(&as_repo(repository), request)
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn changes_cherry_pick(
        &self,
        operation: String,
        repository: String,
        request: serde_json::Value,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        let request: CherryPickRequest = match decode(request) {
            Ok(request) => request,
            Err(error) => return NativeCallResult::error(error),
        };
        match self
            .git
            .changes(context)
            .cherry_pick(&as_repo(repository), request)
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn changes_revert(
        &self,
        operation: String,
        repository: String,
        request: serde_json::Value,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        let request: RevertRequest = match decode(request) {
            Ok(request) => request,
            Err(error) => return NativeCallResult::error(error),
        };
        match self
            .git
            .changes(context)
            .revert(&as_repo(repository), request)
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn changes_reset(
        &self,
        operation: String,
        repository: String,
        request: serde_json::Value,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        let request: ResetRequest = match decode(request) {
            Ok(request) => request,
            Err(error) => return NativeCallResult::error(error),
        };
        match self
            .git
            .changes(context)
            .reset(&as_repo(repository), request)
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn changes_branch(
        &self,
        operation: String,
        repository: String,
        action: serde_json::Value,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        let action: BranchAction = match decode(action) {
            Ok(action) => action,
            Err(error) => return NativeCallResult::error(error),
        };
        match self
            .git
            .changes(context)
            .branch(&as_repo(repository), action)
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn changes_stash(
        &self,
        operation: String,
        repository: String,
        action: serde_json::Value,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        let action: StashAction = match decode(action) {
            Ok(action) => action,
            Err(error) => return NativeCallResult::error(error),
        };
        match self
            .git
            .changes(context)
            .stash(&as_repo(repository), action)
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn changes_tag(
        &self,
        operation: String,
        repository: String,
        action: serde_json::Value,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        let action: TagAction = match decode(action) {
            Ok(action) => action,
            Err(error) => return NativeCallResult::error(error),
        };
        match self
            .git
            .changes(context)
            .tag(&as_repo(repository), action)
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn changes_update_internal_ref(
        &self,
        operation: String,
        repository: String,
        action: serde_json::Value,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        let action: InternalRefAction = match decode(action) {
            Ok(action) => action,
            Err(error) => return NativeCallResult::error(error),
        };
        match self
            .git
            .changes(context)
            .update_internal_ref(&as_repo(repository), action)
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn changes_merge(
        &self,
        operation: String,
        repository: String,
        request: serde_json::Value,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        let request: MergeRequest = match decode(request) {
            Ok(request) => request,
            Err(error) => return NativeCallResult::error(error),
        };
        match self
            .git
            .changes(context)
            .merge(&as_repo(repository), request)
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn changes_rebase(
        &self,
        operation: String,
        repository: String,
        request: serde_json::Value,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        let request: RebaseRequest = match decode(request) {
            Ok(request) => request,
            Err(error) => return NativeCallResult::error(error),
        };
        match self
            .git
            .changes(context)
            .rebase(&as_repo(repository), request)
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn changes_apply_commit_plan(
        &self,
        operation: String,
        repository: String,
        plan: serde_json::Value,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        let plan: CommitPlan = match decode(plan) {
            Ok(plan) => plan,
            Err(error) => return NativeCallResult::error(error),
        };
        match self
            .git
            .changes(context)
            .apply_commit_plan(&as_repo(repository), plan)
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn changes_rollback_commits(
        &self,
        operation: String,
        repository: String,
        request: serde_json::Value,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        let request: RollbackCommits = match decode(request) {
            Ok(request) => request,
            Err(error) => return NativeCallResult::error(error),
        };
        match self
            .git
            .changes(context)
            .rollback_commits(&as_repo(repository), request)
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    // Conflicts ------------------------------------------------------------

    #[napi]
    pub async fn conflicts_state(&self, operation: String, repository: String) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        match self
            .git
            .conflicts(context)
            .state(&as_repo(repository))
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    /// Ancestor, ours and theirs content of one conflicted path; bytes cross as
    /// `Buffer`.
    #[napi]
    pub async fn conflicts_read_index_stages(
        &self,
        operation: String,
        repository: String,
        path: String,
    ) -> NativeStagesResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return stages_failure(result),
        };
        match self
            .git
            .conflicts(context)
            .read_index_stages(&as_repo(repository), &PathBuf::from(path))
            .await
        {
            Ok(stages) => NativeStagesResult {
                ok: true,
                error: None,
                stages: Some(NativeIndexStages::from(stages)),
            },
            Err(error) => stages_failure(NativeCallResult::error(error)),
        }
    }

    #[napi]
    pub async fn conflicts_resolve_worktree(
        &self,
        operation: String,
        repository: String,
        path: String,
    ) -> NativeCallResult {
        self.resolve(
            operation,
            repository,
            Resolution::Worktree {
                path: PathBuf::from(path),
            },
        )
        .await
    }

    #[napi]
    pub async fn conflicts_resolve_stage(
        &self,
        operation: String,
        repository: String,
        path: String,
        stage: String,
    ) -> NativeCallResult {
        let side = match stage.as_str() {
            "ancestor" => ConflictSide::Ancestor,
            "ours" => ConflictSide::Ours,
            "theirs" => ConflictSide::Theirs,
            other => {
                return NativeCallResult::error(GitError::invalid_input(format!(
                    "Invalid conflict side: {other}"
                )))
            }
        };
        self.resolve(
            operation,
            repository,
            Resolution::Stage {
                path: PathBuf::from(path),
                stage: side,
            },
        )
        .await
    }

    #[napi]
    pub async fn conflicts_resolve_content(
        &self,
        operation: String,
        repository: String,
        path: String,
        content: Buffer,
        mode: Option<u32>,
    ) -> NativeCallResult {
        self.resolve(
            operation,
            repository,
            Resolution::Content {
                path: PathBuf::from(path),
                content: content.to_vec(),
                mode,
            },
        )
        .await
    }

    #[napi]
    pub async fn conflicts_continue_operation(
        &self,
        operation: String,
        repository: String,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        match self
            .git
            .conflicts(context)
            .continue_operation(&as_repo(repository))
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn conflicts_abort_operation(
        &self,
        operation: String,
        repository: String,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        match self
            .git
            .conflicts(context)
            .abort_operation(&as_repo(repository))
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    // Worktrees ------------------------------------------------------------

    #[napi]
    pub async fn worktrees_list(&self, operation: String, repository: String) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        match self.git.worktrees(context).list(&as_repo(repository)).await {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn worktrees_create(
        &self,
        operation: String,
        repository: String,
        request: serde_json::Value,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        let request: CreateWorktree = match decode(request) {
            Ok(request) => request,
            Err(error) => return NativeCallResult::error(error),
        };
        match self
            .git
            .worktrees(context)
            .create(&as_repo(repository), request)
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn worktrees_inspect_removal(
        &self,
        operation: String,
        repository: String,
        query: serde_json::Value,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        let query: WorktreeRemovalQuery = match decode(query) {
            Ok(query) => query,
            Err(error) => return NativeCallResult::error(error),
        };
        match self
            .git
            .worktrees(context)
            .inspect_removal(&as_repo(repository), query)
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn worktrees_remove(
        &self,
        operation: String,
        repository: String,
        request: serde_json::Value,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        let request: RemoveWorktree = match decode(request) {
            Ok(request) => request,
            Err(error) => return NativeCallResult::error(error),
        };
        match self
            .git
            .worktrees(context)
            .remove(&as_repo(repository), request)
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }

    #[napi]
    pub async fn worktrees_prune(&self, operation: String, repository: String) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        match self
            .git
            .worktrees(context)
            .prune(&as_repo(repository))
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }
}

impl GitModule {
    #[expect(
        clippy::result_large_err,
        reason = "Return the existing Node-API error response without a separate heap allocation"
    )]
    fn context(&self, operation: &str) -> Result<GitContext, NativeCallResult> {
        self.operations
            .context(operation)
            .map_err(|error| NativeCallResult::failure("bridge", error.to_string(), 500))
    }

    async fn resolve(
        &self,
        operation: String,
        repository: String,
        resolution: Resolution,
    ) -> NativeCallResult {
        let context = match self.context(&operation) {
            Ok(context) => context,
            Err(result) => return result,
        };
        match self
            .git
            .conflicts(context)
            .update_resolution(&as_repo(repository), resolution)
            .await
        {
            Ok(value) => NativeCallResult::json(&value),
            Err(error) => NativeCallResult::error(error),
        }
    }
}

fn as_repo(path: String) -> RepoPath {
    RepoPath::from_verified(path)
}

fn to_paths(paths: Vec<String>) -> Vec<PathBuf> {
    paths.into_iter().map(PathBuf::from).collect()
}

fn decode<T: serde::de::DeserializeOwned>(value: serde_json::Value) -> Result<T, GitError> {
    serde_json::from_value(value).map_err(|error| GitError::invalid_input(error.to_string()))
}

fn stages_failure(result: NativeCallResult) -> NativeStagesResult {
    NativeStagesResult {
        ok: false,
        error: result.error,
        stages: None,
    }
}
