//! Inputs and results of the Git module.

mod error;

pub use error::{GitError, GitResult};

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

/// Receives redacted Git output as it arrives.
pub type ProgressSink = Arc<dyn Fn(&str) + Send + Sync>;

/// Context of one Git operation.
///
/// Cloning a context keeps the same cancellation token and progress receiver, so
/// operations started from one consumer can be cancelled together.
#[derive(Clone)]
pub struct GitContext {
    cancellation: CancellationToken,
    timeout: Option<Duration>,
    progress: Option<ProgressSink>,
    output_limit: usize,
}

impl GitContext {
    /// Tail of the combined command output kept for diagnostics. Older bytes are
    /// dropped first; the progress receiver still sees every chunk.
    pub const DEFAULT_OUTPUT_LIMIT: usize = 1024 * 1024;

    pub fn new() -> Self {
        Self {
            cancellation: CancellationToken::new(),
            timeout: None,
            progress: None,
            output_limit: Self::DEFAULT_OUTPUT_LIMIT,
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    pub fn with_progress<F>(mut self, progress: F) -> Self
    where
        F: Fn(&str) + Send + Sync + 'static,
    {
        self.progress = Some(Arc::new(progress));
        self
    }

    /// Overrides how many bytes of combined output are retained for diagnostics.
    pub fn with_output_limit(mut self, limit: usize) -> Self {
        self.output_limit = limit.max(1);
        self
    }

    pub fn timeout(&self) -> Option<Duration> {
        self.timeout
    }

    pub(crate) fn output_limit(&self) -> usize {
        self.output_limit
    }

    pub(crate) fn progress(&self) -> Option<&ProgressSink> {
        self.progress.as_ref()
    }

    /// Requests cancellation of every operation sharing this context.
    pub fn cancel(&self) {
        self.cancellation.cancel();
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancellation.is_cancelled()
    }

    pub fn check_cancelled(&self) -> GitResult<()> {
        if self.is_cancelled() {
            Err(GitError::cancelled())
        } else {
            Ok(())
        }
    }

    pub(crate) async fn cancelled(&self) {
        self.cancellation.cancelled().await;
    }
}

impl Default for GitContext {
    fn default() -> Self {
        Self::new()
    }
}

/// Path of a repository or worktree that the calling side has already verified.
///
/// The module trusts this path for the operation and determines the Git
/// directory itself.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RepoPath(PathBuf);

impl RepoPath {
    pub fn from_verified(path: impl Into<PathBuf>) -> Self {
        Self(path.into())
    }

    pub fn as_path(&self) -> &Path {
        &self.0
    }
}

impl AsRef<Path> for RepoPath {
    fn as_ref(&self) -> &Path {
        self.as_path()
    }
}

/// Full commit id (SHA-1 or SHA-256).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct CommitId(String);

impl TryFrom<String> for CommitId {
    type Error = GitError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl From<CommitId> for String {
    fn from(value: CommitId) -> Self {
        value.0
    }
}

impl CommitId {
    pub fn new(value: impl Into<String>) -> GitResult<Self> {
        let value = value.into();
        let length = value.len();
        if !(40..=64).contains(&length)
            || !value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(GitError::invalid_input(format!(
                "Invalid commit id: {value}"
            )));
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for CommitId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::str::FromStr for CommitId {
    type Err = GitError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::new(value)
    }
}

/// Reference name (branch, tag or remote ref) that is safe to pass to Git.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct GitRef(String);

impl TryFrom<String> for GitRef {
    type Error = GitError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl From<GitRef> for String {
    fn from(value: GitRef) -> Self {
        value.0
    }
}

impl GitRef {
    pub fn new(value: impl Into<String>) -> GitResult<Self> {
        let value = value.into();
        if value.is_empty()
            || value.starts_with('-')
            || value.contains('\0')
            || value.chars().any(char::is_whitespace)
        {
            return Err(GitError::invalid_input(format!(
                "Invalid Git reference: {value}"
            )));
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for GitRef {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::str::FromStr for GitRef {
    type Err = GitError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::new(value)
    }
}

/// Revision expression that is safe to pass to Git: `HEAD`, an object id or a
/// simple ref name. Revision syntax such as `HEAD:path`, `--option` or `a..b` is
/// rejected so a caller can never turn a value into an option or a range.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Revision(String);

impl TryFrom<String> for Revision {
    type Error = GitError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl From<Revision> for String {
    fn from(value: Revision) -> Self {
        value.0
    }
}

impl Revision {
    pub fn new(value: impl Into<String>) -> GitResult<Self> {
        let value = value.into();
        if value.is_empty() || value.contains("..") || value.starts_with('-') {
            return Err(GitError::invalid_input(format!(
                "Invalid revision: {value}"
            )));
        }
        let hexadecimal =
            (4..=64).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_hexdigit());
        let simple = {
            let mut characters = value.chars();
            match characters.next() {
                Some(first) if first.is_ascii_alphanumeric() || first == '_' => {
                    characters.all(|character| {
                        character.is_ascii_alphanumeric() || "_./-".contains(character)
                    })
                }
                _ => false,
            }
        };
        if value != "HEAD" && !hexadecimal && !simple {
            return Err(GitError::invalid_input(format!(
                "Invalid revision: {value}"
            )));
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for Revision {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::str::FromStr for Revision {
    type Err = GitError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::new(value)
    }
}

/// Two revisions compared by [`crate::api::Repository::merge_base`] and
/// [`crate::api::Repository::is_ancestor`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefPair {
    pub base: Revision,
    pub head: Revision,
}

impl RefPair {
    pub fn new(base: Revision, head: Revision) -> Self {
        Self { base, head }
    }
}

/// A repository this module has discovered. `root` is the canonical working
/// tree root, `git_dir` the Git directory of this checkout and `common_dir` the
/// Git directory shared by every linked worktree.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryInfo {
    pub root: PathBuf,
    pub git_dir: PathBuf,
    pub common_dir: PathBuf,
}

/// Kind of reference read by [`crate::api::Repository::refs`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RefKind {
    LocalBranch,
    RemoteBranch,
    Tag,
}

/// Which references to read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RefQuery {
    /// `refs/heads/`.
    LocalBranches,
    /// `refs/remotes/`, or one remote when a name is given. The symbolic
    /// `<remote>/HEAD` entry is never returned.
    RemoteBranches { remote: Option<String> },
    /// `refs/tags/`.
    Tags,
    /// Local branches, remote branches and tags.
    All,
}

impl RefQuery {
    pub fn remote_branches() -> Self {
        Self::RemoteBranches { remote: None }
    }
}

/// One reference and the commit it points to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefInfo {
    /// Full reference name, e.g. `refs/heads/main`.
    pub reference: String,
    /// Short name, e.g. `main` or `origin/main`.
    pub name: String,
    pub kind: RefKind,
    pub commit: CommitId,
}

/// How a path changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChangeKind {
    Modified,
    Added,
    Deleted,
    Renamed,
    Copied,
    Unmerged,
    Untracked,
}

/// One index or working tree entry of [`RepositoryStatus::changes`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusEntry {
    pub path: PathBuf,
    pub original_path: Option<PathBuf>,
    pub status: ChangeKind,
    /// Index status letter (`M`, `A`, `D`, `R`, `?`, …).
    pub index_status: char,
    /// Working tree status letter.
    pub worktree_status: char,
}

/// Tracking branch of the checked out branch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpstreamStatus {
    /// Symbolic name, e.g. `origin/main`.
    pub reference: String,
    pub ahead: u32,
    pub behind: u32,
}

/// HEAD, tracking and the index/working tree state of one checkout.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryStatus {
    /// Commit HEAD points to; `None` before the first commit.
    pub head: Option<CommitId>,
    /// Checked out branch; `None` for detached HEAD.
    pub branch: Option<String>,
    pub detached: bool,
    /// The branch has no commit yet.
    pub unborn: bool,
    pub upstream: Option<UpstreamStatus>,
    /// Local branches that contain HEAD.
    pub detached_branches: Vec<String>,
    pub changes: Vec<StatusEntry>,
}

/// HEAD, tracking and HEAD's message without scanning the working tree.
///
/// Used by screens that only need repository metadata while files are edited.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositorySummary {
    pub head: Option<CommitId>,
    pub branch: Option<String>,
    pub detached: bool,
    pub unborn: bool,
    pub upstream: Option<UpstreamStatus>,
    /// Local branches that contain HEAD.
    pub detached_branches: Vec<String>,
    /// Full message of HEAD; `None` before the first commit.
    pub message: Option<String>,
}

/// One commit of [`crate::api::Repository::history`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitInfo {
    pub id: CommitId,
    pub subject: String,
    pub author_name: String,
    pub author_email: String,
    /// Author date in ISO 8601.
    pub authored_at: String,
}

/// Range, order and limit of a history request.
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryQuery {
    /// `base..head`; `None` reads the history of HEAD.
    pub range: Option<RefPair>,
    /// Maximum number of commits; `None` reads everything in the range.
    pub limit: Option<usize>,
}

impl HistoryQuery {
    pub fn range(base: Revision, head: Revision) -> Self {
        Self {
            range: Some(RefPair::new(base, head)),
            limit: None,
        }
    }
}

/// What a diff compares.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DiffRange {
    /// The working tree against a base, HEAD by default. An unborn HEAD is the
    /// empty tree, so all working files are additions.
    Worktree { base: Option<Revision> },
    /// The index against a base, HEAD by default.
    Index { base: Option<Revision> },
    /// Two commits or trees.
    Commits { from: Revision, to: Revision },
}

/// A typed diff request. Text, per-file statistics and blob ids are requested
/// independently because each needs its own Git command.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffQuery {
    pub range: DiffRange,
    pub paths: Vec<PathBuf>,
    /// Previous path of a renamed file.
    pub original_path: Option<PathBuf>,
    pub ignore_whitespace: bool,
    /// Detect renames with Git's similarity detection.
    pub detect_renames: bool,
    /// Return the unified diff text.
    pub include_text: bool,
    /// Return statuses, line counts and rename information per file.
    pub include_stats: bool,
    /// Return the old and new blob ids per file.
    pub include_objects: bool,
}

impl DiffQuery {
    /// Working tree diff of `paths` against HEAD.
    pub fn worktree(paths: Vec<PathBuf>) -> Self {
        Self {
            range: DiffRange::Worktree { base: None },
            paths,
            original_path: None,
            ignore_whitespace: false,
            detect_renames: true,
            include_text: true,
            include_stats: false,
            include_objects: false,
        }
    }

    /// Staged changes against HEAD.
    pub fn staged() -> Self {
        Self {
            range: DiffRange::Index { base: None },
            paths: Vec::new(),
            original_path: None,
            ignore_whitespace: false,
            detect_renames: true,
            include_text: true,
            include_stats: false,
            include_objects: false,
        }
    }

    /// Text and statistics of a commit range.
    pub fn between(from: Revision, to: Revision) -> Self {
        Self {
            range: DiffRange::Commits { from, to },
            paths: Vec::new(),
            original_path: None,
            ignore_whitespace: false,
            detect_renames: true,
            include_text: false,
            include_stats: true,
            include_objects: false,
        }
    }
}

/// One file of a diff.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffFile {
    pub path: PathBuf,
    pub original_path: Option<PathBuf>,
    pub status: ChangeKind,
    pub added: u32,
    pub deleted: u32,
    /// Git reports binary files without line counts.
    pub binary: bool,
    /// Old blob id when [`DiffQuery::include_objects`] is set.
    pub old_object: Option<String>,
    /// New blob id when [`DiffQuery::include_objects`] is set.
    pub new_object: Option<String>,
}

/// Result of a diff request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Diff {
    /// Unified diff text when [`DiffQuery::include_text`] is set.
    pub text: Option<String>,
    /// Files when statistics or blob ids were requested.
    pub files: Vec<DiffFile>,
}

/// A file at a revision, read by [`crate::api::Repository::read_file`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevisionFile {
    pub revision: Revision,
    pub path: PathBuf,
}

/// Tree object written by [`crate::api::Repository::snapshot`].
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct TreeSnapshot(String);

impl TryFrom<String> for TreeSnapshot {
    type Error = GitError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl From<TreeSnapshot> for String {
    fn from(value: TreeSnapshot) -> Self {
        value.0
    }
}

impl TreeSnapshot {
    pub fn new(value: impl Into<String>) -> GitResult<Self> {
        let value = value.into();
        let valid = (40..=64).contains(&value.len())
            && value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
        if !valid {
            return Err(GitError::invalid_input(format!(
                "Invalid tree snapshot: {value}"
            )));
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for TreeSnapshot {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Typed Git search request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchQuery {
    pub query: String,
    /// Interpret `query` as a regular expression instead of a fixed string.
    pub regex: bool,
    pub case_sensitive: bool,
    pub whole_word: bool,
    /// Paths to search; empty searches the whole repository.
    pub paths: Vec<PathBuf>,
}

impl SearchQuery {
    pub fn new(query: impl Into<String>) -> Self {
        Self {
            query: query.into(),
            regex: false,
            case_sensitive: false,
            whole_word: false,
            paths: Vec::new(),
        }
    }
}

/// One search match.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchMatch {
    pub path: PathBuf,
    /// 1-based line number.
    pub line: u64,
    pub text: String,
}

/// Stream of search matches. Each item is either a match or the single failure
/// that ended the search; an empty search ends the stream without an item.
pub struct SearchStream {
    receiver: tokio::sync::mpsc::Receiver<GitResult<SearchMatch>>,
}

impl SearchStream {
    pub(crate) fn new(receiver: tokio::sync::mpsc::Receiver<GitResult<SearchMatch>>) -> Self {
        Self { receiver }
    }

    pub async fn next(&mut self) -> Option<GitResult<SearchMatch>> {
        self.receiver.recv().await
    }
}

impl std::fmt::Debug for SearchStream {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("SearchStream")
    }
}

/// File listing options of [`crate::api::Repository::list_files`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileQuery {
    /// Also return files that Git ignores.
    pub include_ignored: bool,
}

/// Update of the repository-local `info/exclude` file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ExcludeUpdate {
    /// Add one pattern unless the file already contains it.
    Add { pattern: String },
    /// Replace the marked block, or append it when it is absent.
    ReplaceBlock {
        start: String,
        end: String,
        lines: Vec<String>,
    },
    /// Remove the marked block when it is present.
    RemoveBlock { start: String, end: String },
}

impl ExcludeUpdate {
    pub fn add(pattern: impl Into<String>) -> Self {
        Self::Add {
            pattern: pattern.into(),
        }
    }

    pub fn replace_block(
        start: impl Into<String>,
        end: impl Into<String>,
        lines: Vec<String>,
    ) -> Self {
        Self::ReplaceBlock {
            start: start.into(),
            end: end.into(),
            lines,
        }
    }

    pub fn remove_block(start: impl Into<String>, end: impl Into<String>) -> Self {
        Self::RemoveBlock {
            start: start.into(),
            end: end.into(),
        }
    }
}

/// Author of a recent commit or a `Co-authored-by` trailer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Coauthor {
    pub name: String,
    pub email: String,
}

/// Commit-message policy of the project.
///
/// The application resolves the project settings and passes them by value; the
/// module never reads Plangent configuration.
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitMessageSettings {
    /// Regular expressions that may not appear in a commit message.
    pub forbidden_patterns: Vec<String>,
    /// Regular expression the whole message must match. Empty disables the
    /// check.
    pub commit_pattern: String,
    /// Whether the body is included when the input does not decide.
    pub include_description: bool,
}

/// Text and explicit coauthors of a commit the developer asks to create.
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitMessageInput {
    pub title: String,
    pub body: Option<String>,
    /// Overrides [`CommitMessageSettings::include_description`].
    pub include_description: Option<bool>,
    pub include_coauthors: Option<bool>,
    pub coauthors: Vec<Coauthor>,
}

/// Input of [`crate::api::Changes::prepare_commit_message`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitMessageRequest {
    pub input: CommitMessageInput,
    pub settings: CommitMessageSettings,
}

/// Kind of a commit-message rule violation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ViolationKind {
    Forbidden,
    Format,
}

/// Whether a violation blocks the commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ViolationSeverity {
    /// Forbidden text: the commit needs an explicit override.
    Error,
    /// Team format rule: only a warning.
    Warning,
}

/// One commit-message rule violation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitViolation {
    pub kind: ViolationKind,
    pub severity: ViolationSeverity,
    /// 1-based line of the message.
    pub line: u32,
    pub text: String,
    pub pattern: String,
}

/// Result of [`crate::api::Changes::prepare_commit_message`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreparedCommitMessage {
    /// Message that would be committed.
    pub message: String,
    /// Violations of the raw input and of the assembled message.
    pub violations: Vec<CommitViolation>,
    /// Raw text with the lines of forbidden matches removed.
    pub cleaned: String,
    /// Selected coauthors whose trailer is allowed by the policy.
    pub cleaned_coauthors: Vec<Coauthor>,
}

/// A commit request.
///
/// `paths` are repository-relative paths. A non-empty list stages the paths and
/// commits only them, leaving other staged changes untouched.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitRequest {
    pub input: CommitMessageInput,
    pub settings: CommitMessageSettings,
    pub paths: Vec<PathBuf>,
    /// Run the repository hooks, or bypass them after an explicit developer
    /// request.
    pub skip_hooks: bool,
    /// Commit even though a forbidden pattern matched.
    pub allow_forbidden: bool,
}

/// Result of a created commit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitOutcome {
    pub commit: CommitId,
    /// Redacted Git output, including progress lines.
    pub output: String,
}

/// One group of a commit plan: the paths staged and committed together and the
/// message policy the application prepared for them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedCommit {
    /// Repository-relative paths of this group.
    pub paths: Vec<PathBuf>,
    pub input: CommitMessageInput,
    pub settings: CommitMessageSettings,
    /// Run the repository hooks, or bypass them after an explicit developer
    /// decision.
    pub skip_hooks: bool,
    /// Commit even though a forbidden pattern matched.
    pub allow_forbidden: bool,
}

impl PlannedCommit {
    pub fn new(paths: Vec<PathBuf>, input: CommitMessageInput) -> Self {
        Self {
            paths,
            input,
            settings: CommitMessageSettings::default(),
            skip_hooks: false,
            allow_forbidden: false,
        }
    }
}

/// A reviewed commit plan applied under one lock.
///
/// The plan carries the branch, HEAD, working tree snapshot and base the
/// application reviewed. The module reassembles the commits only while all of
/// them still match, and never when the commits are published.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitPlan {
    /// Checked out branch the plan was reviewed on.
    pub branch: String,
    /// HEAD the plan was reviewed at: the last commit of the workflow or the
    /// base commit.
    pub expected_head: CommitId,
    /// Working tree snapshot the plan was reviewed against.
    pub snapshot: TreeSnapshot,
    /// Commit the reassembly starts from.
    pub base: CommitId,
    /// Ordered commit groups.
    pub commits: Vec<PlannedCommit>,
}

/// One commit created by [`crate::api::Changes::apply_commit_plan`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatedCommit {
    pub commit: CommitId,
    pub paths: Vec<PathBuf>,
    /// Prepared message that was committed.
    pub message: String,
}

/// Why a commit plan stopped before its last group.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CommitPlanStopKind {
    /// Git or a repository hook rejected a commit.
    Rejected,
    /// A repository hook rejected a commit.
    HookRejected,
    /// A hook rewrote the reviewed working files after a commit.
    FilesChanged,
    /// The operation was cancelled after the reassembly started writing.
    Cancelled,
    /// The operation timed out after the reassembly started writing.
    TimedOut,
}

/// A failure that stopped a commit plan. The commits made before it stay.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitPlanStop {
    pub kind: CommitPlanStopKind,
    /// Reason safe to show to the developer.
    pub message: String,
    /// Redacted Git diagnostics, including the output of a hook.
    pub output: String,
    /// Paths a hook changed after a commit.
    pub files: Vec<PathBuf>,
}

/// Result of [`crate::api::Changes::apply_commit_plan`].
///
/// `commits` is the prefix of the plan Git actually created, even when a hook
/// stopped the plan, a hook rewrote files or the operation was cancelled after
/// the first write. `needs_inspection` tells the caller to re-read Git state
/// before retrying, because the interrupted write may have changed the index or
/// HEAD.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitPlanOutcome {
    pub commits: Vec<CreatedCommit>,
    /// Why the remaining groups were not committed; `None` after success.
    pub stop: Option<CommitPlanStop>,
    /// HEAD after the operation, when it could be read.
    pub head: Option<CommitId>,
    pub needs_inspection: bool,
}

impl CommitPlanOutcome {
    /// Every group of the plan was committed and the working tree still matches.
    pub fn completed(&self) -> bool {
        self.stop.is_none()
    }
}

/// A request to take back the commits a workflow created.
///
/// The branch returns to `base` with a mixed reset: the index follows the base
/// commit and working files keep their content, including changes a hook made.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RollbackCommits {
    /// Branch the commits were made on.
    pub branch: String,
    /// HEAD the workflow left: its last created commit or the base commit.
    pub expected_head: CommitId,
    /// Commit the branch returns to.
    pub base: CommitId,
}

/// Throw away local changes of the selected paths.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscardRequest {
    pub paths: Vec<PathBuf>,
}

impl DiscardRequest {
    pub fn new(paths: Vec<PathBuf>) -> Self {
        Self { paths }
    }
}

/// How [`crate::api::Changes::reset`] moves the index and working tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ResetMode {
    Soft,
    Mixed,
    Hard,
}

/// A reset request. `reference` is resolved to one commit before Git runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResetRequest {
    pub reference: String,
    pub mode: ResetMode,
}

impl ResetRequest {
    pub fn new(reference: impl Into<String>, mode: ResetMode) -> Self {
        Self {
            reference: reference.into(),
            mode,
        }
    }
}

/// Result of [`crate::api::Changes::reset`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResetOutcome {
    pub head: CommitId,
    /// Redacted Git output, including progress lines.
    pub output: String,
}

/// Message and optional paths of an amend.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AmendRequest {
    /// New message; `None` keeps the current message.
    pub input: Option<CommitMessageInput>,
    pub settings: CommitMessageSettings,
    /// Repository-relative paths to amend into the last commit; empty amends
    /// the staged changes only.
    pub paths: Vec<PathBuf>,
    /// Amend even though a forbidden pattern matched.
    pub allow_forbidden: bool,
}

/// Squash the last `count` commits into one with this message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SquashRequest {
    /// Number of commits from HEAD to combine, at least two.
    pub count: u32,
    pub input: CommitMessageInput,
    pub settings: CommitMessageSettings,
    /// Squash even though a forbidden pattern matched.
    pub allow_forbidden: bool,
}

/// A cherry-pick request. `reference` resolves to one commit before Git runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CherryPickRequest {
    pub reference: String,
}

impl CherryPickRequest {
    pub fn new(reference: impl Into<String>) -> Self {
        Self {
            reference: reference.into(),
        }
    }
}

/// A revert request. `reference` resolves to one commit before Git runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevertRequest {
    pub reference: String,
}

impl RevertRequest {
    pub fn new(reference: impl Into<String>) -> Self {
        Self {
            reference: reference.into(),
        }
    }
}

/// Where a branch switch takes its target.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BranchTarget {
    /// A local branch, named exactly as Git stores it under `refs/heads/`.
    Local { name: String },
    /// A remote-tracking branch, for example `origin/feature` or
    /// `refs/remotes/origin/feature`. A missing local branch is created with the
    /// remote reference as its upstream.
    Remote { reference: String },
}

/// A typed branch action.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BranchAction {
    /// Create a branch at an existing local or `origin/` branch and switch to
    /// it.
    Create { name: String, base: String },
    /// Switch to a local or remote-tracking branch.
    Switch {
        target: BranchTarget,
        /// Require a clean index and working tree before switching.
        require_clean: bool,
    },
    /// Delete a local branch. A branch open in a worktree is refused.
    Delete {
        name: String,
        /// Delete a branch that is not fully merged. Requires an explicit
        /// developer decision.
        #[serde(default)]
        force: bool,
    },
    /// Rename a local branch. A branch open in another worktree is refused.
    Rename { from: String, to: String },
}

impl BranchAction {
    pub fn create(name: impl Into<String>, base: impl Into<String>) -> Self {
        Self::Create {
            name: name.into(),
            base: base.into(),
        }
    }

    pub fn switch_local(name: impl Into<String>) -> Self {
        Self::Switch {
            target: BranchTarget::Local { name: name.into() },
            require_clean: false,
        }
    }

    pub fn switch_remote(reference: impl Into<String>) -> Self {
        Self::Switch {
            target: BranchTarget::Remote {
                reference: reference.into(),
            },
            require_clean: false,
        }
    }

    /// Switch only when the working tree has no changes.
    pub fn require_clean(mut self) -> Self {
        if let Self::Switch { require_clean, .. } = &mut self {
            *require_clean = true;
        }
        self
    }

    pub fn delete(name: impl Into<String>) -> Self {
        Self::Delete {
            name: name.into(),
            force: false,
        }
    }

    /// Delete a branch even when it is not fully merged.
    pub fn delete_force(name: impl Into<String>) -> Self {
        Self::Delete {
            name: name.into(),
            force: true,
        }
    }

    pub fn rename(from: impl Into<String>, to: impl Into<String>) -> Self {
        Self::Rename {
            from: from.into(),
            to: to.into(),
        }
    }
}

/// Result of [`crate::api::Changes::branch`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BranchOutcome {
    Created { branch: String, commit: CommitId },
    Switched { branch: String, commit: CommitId },
    Deleted { branch: String },
    Renamed { from: String, to: String },
}

/// A write to an internal reference under `refs/plangent/`.
///
/// Internal references hold workflow snapshots such as iterative checkpoints
/// and alternatives. Names outside `refs/plangent/` are refused, so internal
/// references never appear as branches, tags or remote refs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum InternalRefAction {
    /// Point `name` at `target`.
    Update { name: String, target: CommitId },
    /// Delete `name`. A missing reference is accepted.
    Delete { name: String },
    /// Delete every reference under `prefix`.
    DeletePrefix { prefix: String },
}

impl InternalRefAction {
    pub fn update(name: impl Into<String>, target: CommitId) -> Self {
        Self::Update {
            name: name.into(),
            target,
        }
    }

    pub fn delete(name: impl Into<String>) -> Self {
        Self::Delete { name: name.into() }
    }

    pub fn delete_prefix(prefix: impl Into<String>) -> Self {
        Self::DeletePrefix {
            prefix: prefix.into(),
        }
    }
}

/// Kind of a stash action.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StashKind {
    Push,
    Pop,
    Apply,
    Drop,
}

/// A typed stash action. `reference` is `stash@{n}` and is only accepted by
/// pop, apply and drop.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StashAction {
    pub kind: StashKind,
    pub reference: Option<String>,
}

impl StashAction {
    pub fn push() -> Self {
        Self {
            kind: StashKind::Push,
            reference: None,
        }
    }

    pub fn pop(reference: Option<String>) -> Self {
        Self {
            kind: StashKind::Pop,
            reference,
        }
    }

    pub fn apply(reference: Option<String>) -> Self {
        Self {
            kind: StashKind::Apply,
            reference,
        }
    }

    pub fn drop(reference: Option<String>) -> Self {
        Self {
            kind: StashKind::Drop,
            reference,
        }
    }
}

/// Result of [`crate::api::Changes::stash`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StashOutcome {
    /// Redacted Git output, including progress lines.
    pub output: String,
}

/// A typed tag action. Publication of a tag belongs to `Remotes::push`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TagAction {
    /// Create a lightweight tag, or an annotated one when `message` is set.
    Create {
        name: String,
        /// Commit or branch the tag points to; `HEAD` when absent.
        target: Option<String>,
        message: Option<String>,
    },
    Delete {
        name: String,
    },
}

impl TagAction {
    pub fn create(
        name: impl Into<String>,
        target: Option<String>,
        message: Option<String>,
    ) -> Self {
        Self::Create {
            name: name.into(),
            target,
            message,
        }
    }

    pub fn delete(name: impl Into<String>) -> Self {
        Self::Delete { name: name.into() }
    }
}

/// Result of [`crate::api::Changes::tag`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TagOutcome {
    pub name: String,
    /// Commit the tag points to.
    pub commit: CommitId,
}

/// A merge request. `reference` is an exact local branch name or an
/// `origin/` branch name; revision syntax is not accepted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeRequest {
    pub reference: String,
}

impl MergeRequest {
    pub fn new(reference: impl Into<String>) -> Self {
        Self {
            reference: reference.into(),
        }
    }
}

/// A rebase request, resolved like [`MergeRequest`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RebaseRequest {
    pub reference: String,
}

impl RebaseRequest {
    pub fn new(reference: impl Into<String>) -> Self {
        Self {
            reference: reference.into(),
        }
    }
}

/// Remote address of SSH, SCP or HTTP(S) form, normalized for comparison and
/// display. Credentials never enter [`RemoteUrl::normalized`] or
/// [`RemoteUrl::public`].
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteUrl {
    /// `host[:port]/project/path` without scheme, user information or the final
    /// `.git`.
    pub normalized: String,
    /// Lowercased host. An IPv6 address keeps its brackets.
    pub host: String,
    /// Explicit port of a URL form; `None` for an SCP address and the default
    /// port of the scheme.
    pub port: Option<u16>,
    /// Path of the project on the host without leading or trailing slashes and
    /// without the final `.git`.
    pub project_path: String,
    /// Address safe to show and persist: the password and, for HTTP(S), the user
    /// name are removed.
    pub public: String,
}

/// Source of a clone and the folder it creates.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloneRequest {
    /// URL or local path Git clones from.
    pub source: String,
    /// Folder Git creates. Its parent must exist.
    pub destination: PathBuf,
}

impl CloneRequest {
    pub fn new(source: impl Into<String>, destination: impl Into<PathBuf>) -> Self {
        Self {
            source: source.into(),
            destination: destination.into(),
        }
    }
}

/// What [`crate::api::Remotes::fetch`] reads.
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchRequest {
    /// Remote name; `origin` when absent.
    pub remote: Option<String>,
}

impl FetchRequest {
    pub fn origin() -> Self {
        Self::default()
    }

    pub fn remote(name: impl Into<String>) -> Self {
        Self {
            remote: Some(name.into()),
        }
    }
}

/// Result of a fetch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchOutcome {
    /// Remote that was read.
    pub remote: String,
    /// Redacted Git output, including progress lines.
    pub output: String,
}

/// How [`crate::api::Remotes::pull`] integrates the upstream.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PullMode {
    /// Stop instead of creating a merge commit when the branches diverged.
    FastForward,
    /// Replay local commits on top of the upstream.
    Rebase,
}

/// A pull request. The remote and branch come from the branch's upstream.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequest {
    pub mode: PullMode,
}

impl PullRequest {
    pub fn fast_forward() -> Self {
        Self {
            mode: PullMode::FastForward,
        }
    }

    pub fn rebase() -> Self {
        Self {
            mode: PullMode::Rebase,
        }
    }
}

/// Result of an integration that applies commits to the current branch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntegrationOutcome {
    /// Redacted Git output, including progress lines.
    pub output: String,
    /// Git stopped with conflicts and left the operation for the developer.
    pub conflict: bool,
}

/// Kind of an unfinished Git operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConflictKind {
    Merge,
    Rebase,
    CherryPick,
    Revert,
    /// Unmerged index entries without a merge, rebase, cherry-pick or revert.
    Unmerged,
}

/// Commit a merge integrates, a rebase replays or a cherry-pick or revert
/// applies.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConflictCommit {
    pub id: CommitId,
    pub subject: String,
    /// Local or remote reference pointing at the commit, for example `feature`
    /// or `origin/feature`.
    pub name: Option<String>,
}

/// Base a rebase replays the branch onto.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConflictOnto {
    pub id: CommitId,
    pub name: Option<String>,
}

/// Position of a stopped rebase.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConflictStep {
    pub done: u32,
    pub total: u32,
}

/// One unmerged path and its two-letter `git status` code.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConflictFile {
    pub path: PathBuf,
    /// For example `UU` (modified by both sides), `DU` (deleted by us) or `UD`
    /// (deleted by them).
    pub code: String,
}

/// Unfinished Git operation, its unmerged paths and the commit it applies.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConflictState {
    pub kind: ConflictKind,
    /// Checked out branch; for a rebase, the branch being replayed.
    pub branch: Option<String>,
    /// Commit the operation applies; `None` when Git does not record one.
    pub commit: Option<ConflictCommit>,
    /// Base a rebase replays onto.
    pub onto: Option<ConflictOnto>,
    /// Position of a stopped rebase.
    pub step: Option<ConflictStep>,
    /// Full message of [`ConflictState::commit`].
    pub message: Option<String>,
    /// Unmerged paths that still need a resolution.
    pub files: Vec<ConflictFile>,
}

/// One recorded side of a conflicted path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexStage {
    /// Content of the blob, as bytes.
    pub content: Vec<u8>,
    /// Git file mode, for example `0o100644` or `0o100755`.
    pub mode: u32,
}

/// Ancestor, ours and theirs versions of a conflicted path.
///
/// A side that deleted the file has no stage: its entry is `None`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexStages {
    pub ancestor: Option<IndexStage>,
    pub ours: Option<IndexStage>,
    pub theirs: Option<IndexStage>,
}

/// Side of a conflicted path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConflictSide {
    Ancestor,
    Ours,
    Theirs,
}

/// How a conflict is resolved. Every variant records the decision in the index.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Resolution {
    /// Stages the current working file, or its deletion when the file is gone.
    Worktree { path: PathBuf },
    /// Writes the recorded stage to the working tree and stages it. A side that
    /// deleted the file removes the working file and stages the deletion.
    Stage { path: PathBuf, stage: ConflictSide },
    /// Writes the given bytes as the merged file and stages them. `mode` sets
    /// the executable bit; Git takes the file type from the working tree.
    Content {
        path: PathBuf,
        content: Vec<u8>,
        mode: Option<u32>,
    },
}

impl Resolution {
    /// Path of the resolved file.
    pub fn path(&self) -> &Path {
        match self {
            Self::Worktree { path } | Self::Stage { path, .. } | Self::Content { path, .. } => path,
        }
    }
}

/// What [`crate::api::Remotes::push`] publishes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PushTarget {
    /// The checked out branch. A branch tracked under another name is published
    /// under its own name and receives that upstream.
    CurrentBranch,
    /// A local branch, published under the same name.
    Branch { name: String },
    /// A tag from `refs/tags/`.
    Tag { name: String },
    /// Explicit source and destination refs.
    Refs { source: String, destination: String },
}

/// A push request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushRequest {
    pub target: PushTarget,
    /// Remote name; `origin` when absent. A current branch that already tracks
    /// the same name is pushed to its configured remote.
    pub remote: Option<String>,
    /// Use `--force-with-lease` instead of a plain push.
    pub force_with_lease: bool,
}

impl PushRequest {
    pub fn new(target: PushTarget) -> Self {
        Self {
            target,
            remote: None,
            force_with_lease: false,
        }
    }

    pub fn current_branch() -> Self {
        Self::new(PushTarget::CurrentBranch)
    }

    pub fn branch(name: impl Into<String>) -> Self {
        Self::new(PushTarget::Branch { name: name.into() })
    }

    pub fn tag(name: impl Into<String>) -> Self {
        Self::new(PushTarget::Tag { name: name.into() })
    }

    pub fn refs(source: impl Into<String>, destination: impl Into<String>) -> Self {
        Self::new(PushTarget::Refs {
            source: source.into(),
            destination: destination.into(),
        })
    }

    /// Requests an explicit `--force-with-lease` push.
    pub fn force_with_lease(mut self) -> Self {
        self.force_with_lease = true;
        self
    }

    pub fn remote(mut self, name: impl Into<String>) -> Self {
        self.remote = Some(name.into());
        self
    }
}

/// Result of a push.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushOutcome {
    /// Redacted Git output, including progress lines.
    pub output: String,
    /// Upstream of a published branch, for example `origin/feature`.
    pub upstream: Option<String>,
}

/// Where [`crate::api::Remotes::ls_remote`] reads references.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RemoteSource {
    /// A named remote of a repository, which also supplies its credentials.
    Repository {
        repo: RepoPath,
        remote: Option<String>,
    },
    /// An explicit URL or local path.
    Url(String),
}

/// References to read from a remote.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteRefsQuery {
    pub source: RemoteSource,
    /// References or patterns passed to `git ls-remote`; empty reads all.
    pub refs: Vec<String>,
    /// Restrict the result to branches.
    pub heads: bool,
    /// Restrict the result to tags.
    pub tags: bool,
}

impl RemoteRefsQuery {
    pub fn repository(repo: RepoPath, remote: Option<String>) -> Self {
        Self {
            source: RemoteSource::Repository { repo, remote },
            refs: Vec::new(),
            heads: false,
            tags: false,
        }
    }

    pub fn url(url: impl Into<String>) -> Self {
        Self {
            source: RemoteSource::Url(url.into()),
            refs: Vec::new(),
            heads: false,
            tags: false,
        }
    }

    pub fn with_refs(mut self, refs: Vec<String>) -> Self {
        self.refs = refs;
        self
    }

    pub fn heads(mut self) -> Self {
        self.heads = true;
        self
    }

    pub fn tags(mut self) -> Self {
        self.tags = true;
        self
    }
}

/// One registered worktree of a repository, read by
/// [`crate::api::Worktrees::list`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeInfo {
    /// Absolute path Git recorded.
    pub path: PathBuf,
    /// Commit HEAD points to; `None` when Git records no commit.
    pub head: Option<CommitId>,
    /// Full reference of the checked out branch, for example
    /// `refs/heads/main`.
    pub reference: Option<String>,
    /// Short name of the checked out branch.
    pub branch: Option<String>,
    /// HEAD is detached: no branch is checked out.
    pub detached: bool,
    /// Bare repository entry with no working files.
    pub bare: bool,
    /// Git locked the entry, so prune keeps it.
    pub locked: bool,
    /// Reason of the lock when Git recorded one.
    pub lock_reason: Option<String>,
    /// Git would drop the entry by prune, usually because its folder is gone.
    pub prunable: bool,
    /// Reason of the prunable state when Git recorded one.
    pub prune_reason: Option<String>,
    /// The recorded folder is not a directory on disk.
    pub missing: bool,
}

/// Where a new worktree takes its checkout.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorktreeSource {
    /// Checks out an existing local branch.
    Existing { branch: String },
    /// Creates a new local branch at `base`. `base` is a local branch name, an
    /// `origin/` branch, or a full `refs/heads/` / `refs/remotes/origin/` ref.
    /// A plain name uses the local branch when present and otherwise falls back
    /// to the fetched `origin/` branch; an explicit `origin/` prefers remote.
    New { branch: String, base: String },
    /// Checks out a remote-tracking branch as its local tracking branch.
    Tracking { reference: String },
    /// Detached checkout at a commit or tag, used for reviews.
    Detached { reference: Revision },
}

impl WorktreeSource {
    pub fn existing(branch: impl Into<String>) -> Self {
        Self::Existing {
            branch: branch.into(),
        }
    }

    pub fn new(branch: impl Into<String>, base: impl Into<String>) -> Self {
        Self::New {
            branch: branch.into(),
            base: base.into(),
        }
    }

    pub fn tracking(reference: impl Into<String>) -> Self {
        Self::Tracking {
            reference: reference.into(),
        }
    }

    pub fn detached(reference: Revision) -> Self {
        Self::Detached { reference }
    }
}

/// A request to add a worktree.
///
/// `destination` is a path the application has already verified as allowed.
/// The module refuses an existing or already registered folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateWorktree {
    pub destination: PathBuf,
    pub source: WorktreeSource,
}

impl CreateWorktree {
    pub fn new(destination: impl Into<PathBuf>, source: WorktreeSource) -> Self {
        Self {
            destination: destination.into(),
            source,
        }
    }
}

/// What a removal check reads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeRemovalQuery {
    /// Registered worktree folder to check.
    pub path: PathBuf,
    /// Local branch, or an `origin/` branch, excluded from the unpublished
    /// commits when the repository has no remote references at all. The
    /// application passes the base branch of the work.
    pub fallback_base: Option<String>,
}

impl WorktreeRemovalQuery {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            fallback_base: None,
        }
    }

    pub fn with_fallback_base(mut self, base: impl Into<String>) -> Self {
        self.fallback_base = Some(base.into());
        self
    }
}

/// State of a worktree before closing it.
///
/// A folder Git no longer knows, or a leftover whose `.git` link is broken,
/// has `registered = false` or `usable = false`: no Git command runs inside it,
/// because Git would find an enclosing repository instead. The application
/// deletes such leftovers itself and prunes the registration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeRemovalCheck {
    /// Git still lists the folder as a worktree.
    pub registered: bool,
    /// The registered entry; `None` when Git knows nothing about the folder.
    pub worktree: Option<WorktreeInfo>,
    /// The folder is a checkout Git can address: it exists and its `.git` link
    /// points at a Git directory. When false, the folder is a leftover of a
    /// partial removal: the application deletes it itself and the registration
    /// is pruned.
    pub usable: bool,
    /// Changed tracked files and new files Git would commit. Empty when the
    /// folder is not a usable checkout.
    pub files: Vec<PathBuf>,
    /// Commits of the branch that no remote reference contains.
    pub commits: Vec<CommitId>,
}

/// A request to remove a worktree while keeping its branch and every commit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveWorktree {
    /// Folder registered as a worktree.
    pub path: PathBuf,
    /// Delete uncommitted files instead of refusing the removal. Requires an
    /// explicit developer decision.
    pub discard_changes: bool,
}

impl RemoveWorktree {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            discard_changes: false,
        }
    }

    pub fn discard_changes(mut self) -> Self {
        self.discard_changes = true;
        self
    }
}

/// Result of one Git CLI invocation.
#[derive(Clone, Debug)]
pub struct GitOutput {
    /// Exit code, when the process exited normally.
    pub code: Option<i32>,
    /// Raw standard output.
    pub stdout: Vec<u8>,
    /// Standard output exceeded the internal storage cap.
    pub stdout_truncated: bool,
    /// Redacted combined output (standard output and standard error), trimmed to
    /// the context output limit from the front.
    pub output: String,
    /// Part of the combined output was dropped by the output limit.
    pub output_truncated: bool,
}

impl GitOutput {
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_commit_ids() {
        assert!(CommitId::new("0123456789abcdef0123456789abcdef01234567").is_ok());
        assert!(CommitId::new("0123456789ABCDEF0123456789abcdef01234567").is_err());
        assert!(CommitId::new("abc").is_err());
        assert!(CommitId::new("0".repeat(64)).is_ok());
        assert!(CommitId::new("g".repeat(40)).is_err());
    }

    #[test]
    fn rejects_unsafe_references() {
        assert_eq!(
            GitRef::new("feature/work").expect("branch").as_str(),
            "feature/work"
        );
        assert!(GitRef::new("-danger").is_err());
        assert!(GitRef::new("main branch").is_err());
        assert!(GitRef::new("").is_err());
        assert!(GitRef::new("line\nbreak").is_err());
    }

    #[test]
    fn validates_revision_expressions() {
        assert!(Revision::new("HEAD").is_ok());
        assert!(Revision::new("main").is_ok());
        assert!(Revision::new("origin/feature-1").is_ok());
        assert!(Revision::new("0123456789abcdef0123456789abcdef01234567").is_ok());
        assert!(Revision::new("a".repeat(40)).is_ok());
        assert!(Revision::new("").is_err());
        assert!(Revision::new("--output=outside").is_err());
        assert!(Revision::new("HEAD:outside").is_err());
        assert!(Revision::new("main..other").is_err());
        assert!(Revision::new("HEAD~1").is_err());
        assert!(Revision::new("main branch").is_err());
        assert!(Revision::new("ветка").is_err());
    }

    #[test]
    fn validates_tree_snapshots() {
        assert!(TreeSnapshot::new("a".repeat(40)).is_ok());
        assert!(TreeSnapshot::new("A".repeat(40)).is_err());
        assert!(TreeSnapshot::new("abc").is_err());
    }

    #[test]
    fn context_clones_share_cancellation() {
        let context = GitContext::new().with_timeout(Duration::from_secs(5));
        let clone = context.clone();
        assert!(!clone.is_cancelled());
        clone.cancel();
        assert!(context.is_cancelled());
        assert!(context.check_cancelled().is_err());
        assert_eq!(context.timeout(), Some(Duration::from_secs(5)));
    }
}
