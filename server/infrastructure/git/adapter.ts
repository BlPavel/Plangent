/**
 * Connection of the native Git addon to the server.
 *
 * The addon exports one `Git` instance per process, so every consumer shares
 * the checkout and network locks. Requests are typed objects encoded as JSON;
 * byte payloads cross the boundary as `Buffer`. Native failures are restored as
 * the server's `GitOperationError` with the same code, message and output.
 *
 * The addon is packed as an Electron `extraResources` file and copied next to
 * the compiled server for ordinary Node runs.
 */
import type { GitBranch, GitChange, LineStat } from '@contracts';
import { loadNativeAddon } from '../native/addon';
import type { NativeCallResult, NativeError } from '../native/addon';
import { GitOperationError } from './errors';

export { nativeAddonCandidates, nativeAddonPath } from '../native/addon';

// ---------------------------------------------------------------------------
// Native surface

interface NativeSearchItem {
  done: boolean;
  matched?: string | null;
  error?: NativeError | null;
}

interface NativeIndexStage {
  content: Buffer;
  mode: number;
}

interface NativeIndexStages {
  ancestor?: NativeIndexStage | null;
  ours?: NativeIndexStage | null;
  theirs?: NativeIndexStage | null;
}

interface NativeStagesResult {
  ok: boolean;
  error?: NativeError | null;
  stages?: NativeIndexStages | null;
}

interface NativeGit {
  beginOperation(progress?: ((chunk: string) => void) | null, timeoutMs?: number | null): string;
  cancelOperation(operation: string): void;
  endOperation(operation: string): void;

  repositoryDiscover(path: string): Promise<NativeCallResult>;
  repositoryStatus(operation: string, repository: string): Promise<NativeCallResult>;
  repositorySummary(operation: string, repository: string): Promise<NativeCallResult>;
  repositoryChanges(operation: string, repository: string): Promise<NativeCallResult>;
  repositoryRefs(operation: string, repository: string, query: unknown): Promise<NativeCallResult>;
  repositoryResolveRef(operation: string, repository: string, reference: string): Promise<NativeCallResult>;
  repositoryMergeBase(operation: string, repository: string, range: unknown): Promise<NativeCallResult>;
  repositoryIsAncestor(operation: string, repository: string, range: unknown): Promise<NativeCallResult>;
  repositoryHistory(operation: string, repository: string, query: unknown): Promise<NativeCallResult>;
  repositoryHistoryCount(operation: string, repository: string, range: unknown): Promise<NativeCallResult>;
  repositoryCommitMessage(operation: string, repository: string, commit: string): Promise<NativeCallResult>;
  repositoryDiff(operation: string, repository: string, query: unknown): Promise<NativeCallResult>;
  repositoryReadFile(operation: string, repository: string, query: unknown): Promise<NativeCallResult>;
  repositorySnapshot(operation: string, repository: string): Promise<NativeCallResult>;
  repositorySearch(operation: string, repository: string, query: unknown): Promise<NativeCallResult>;
  searchNext(stream: string): Promise<NativeSearchItem>;
  searchClose(stream: string): void;
  repositoryListFiles(operation: string, repository: string, query: unknown): Promise<NativeCallResult>;
  repositoryHookSupportFiles(operation: string, repository: string): Promise<NativeCallResult>;
  repositoryUpdateExcludes(operation: string, repository: string, update: unknown): Promise<NativeCallResult>;
  repositoryRecentCoauthors(operation: string, repository: string): Promise<NativeCallResult>;

  remotesOrigin(operation: string, repository: string): Promise<NativeCallResult>;
  remotesParseUrl(raw: string): NativeCallResult;
  remotesSameUrl(left: string, right: string): NativeCallResult;
  remotesClone(operation: string, request: unknown): Promise<NativeCallResult>;
  remotesFetch(operation: string, repository: string, request: unknown): Promise<NativeCallResult>;
  remotesPull(operation: string, repository: string, request: unknown): Promise<NativeCallResult>;
  remotesPush(operation: string, repository: string, request: unknown): Promise<NativeCallResult>;
  remotesLsRemote(operation: string, request: unknown): Promise<NativeCallResult>;
  remotesIsPublished(operation: string, repository: string, range: unknown): Promise<NativeCallResult>;

  changesStage(operation: string, repository: string, paths: string[]): Promise<NativeCallResult>;
  changesUnstage(operation: string, repository: string, paths: string[]): Promise<NativeCallResult>;
  changesDiscard(operation: string, repository: string, request: unknown): Promise<NativeCallResult>;
  changesPrepareCommitMessage(request: unknown): NativeCallResult;
  changesValidateCommitMessage(message: string, settings: unknown): NativeCallResult;
  changesCleanCommitMessage(message: string, settings: unknown): NativeCallResult;
  changesCommit(operation: string, repository: string, request: unknown): Promise<NativeCallResult>;
  changesAmend(operation: string, repository: string, request: unknown): Promise<NativeCallResult>;
  changesSquash(operation: string, repository: string, request: unknown): Promise<NativeCallResult>;
  changesCherryPick(operation: string, repository: string, request: unknown): Promise<NativeCallResult>;
  changesRevert(operation: string, repository: string, request: unknown): Promise<NativeCallResult>;
  changesReset(operation: string, repository: string, request: unknown): Promise<NativeCallResult>;
  changesBranch(operation: string, repository: string, action: unknown): Promise<NativeCallResult>;
  changesStash(operation: string, repository: string, action: unknown): Promise<NativeCallResult>;
  changesTag(operation: string, repository: string, action: unknown): Promise<NativeCallResult>;
  changesUpdateInternalRef(operation: string, repository: string, action: unknown): Promise<NativeCallResult>;
  changesMerge(operation: string, repository: string, request: unknown): Promise<NativeCallResult>;
  changesRebase(operation: string, repository: string, request: unknown): Promise<NativeCallResult>;
  changesApplyCommitPlan(operation: string, repository: string, plan: unknown): Promise<NativeCallResult>;
  changesRollbackCommits(operation: string, repository: string, request: unknown): Promise<NativeCallResult>;

  conflictsState(operation: string, repository: string): Promise<NativeCallResult>;
  conflictsReadIndexStages(operation: string, repository: string, file: string): Promise<NativeStagesResult>;
  conflictsResolveWorktree(operation: string, repository: string, file: string): Promise<NativeCallResult>;
  conflictsResolveStage(operation: string, repository: string, file: string, stage: ConflictSide): Promise<NativeCallResult>;
  conflictsResolveContent(operation: string, repository: string, file: string, content: Buffer, mode?: number | null): Promise<NativeCallResult>;
  conflictsContinueOperation(operation: string, repository: string): Promise<NativeCallResult>;
  conflictsAbortOperation(operation: string, repository: string): Promise<NativeCallResult>;

  worktreesList(operation: string, repository: string): Promise<NativeCallResult>;
  worktreesCreate(operation: string, repository: string, request: unknown): Promise<NativeCallResult>;
  worktreesInspectRemoval(operation: string, repository: string, query: unknown): Promise<NativeCallResult>;
  worktreesRemove(operation: string, repository: string, request: unknown): Promise<NativeCallResult>;
  worktreesPrune(operation: string, repository: string): Promise<NativeCallResult>;
}

interface NativeBinding {
  Git: new () => NativeGit;
}

// ---------------------------------------------------------------------------
// Loading

let binding: NativeBinding | undefined;

/** The single native Git section; the shared loader caches the addon per process. */
export function loadNativeGit(): NativeBinding {
  binding ??= loadNativeAddon<new () => NativeGit>();
  return binding;
}

let instance: NativeGit | undefined;

/** The single native `Git` instance of this process. */
export function nativeGit(): NativeGit {
  instance ??= new (loadNativeGit().Git)();
  return instance;
}

// ---------------------------------------------------------------------------
// Results and errors

function toGitOperationError(error: NativeError | null | undefined): GitOperationError {
  const failure = error ?? {
    code: 'git_io',
    message: 'Git operation failed',
    status: 500,
  };
  const result = new GitOperationError(failure.message, failure.output ?? '', failure.code);
  result.status = failure.status;
  if (failure.details) {
    try {
      (result as GitOperationError & { details?: unknown }).details = JSON.parse(failure.details);
    } catch {
      // Diagnostics are informative; a malformed payload must not hide the error.
    }
  }
  return result;
}

function decode<T>(result: NativeCallResult): T {
  if (!result.ok) throw toGitOperationError(result.error);
  return (result.json ? JSON.parse(result.json) : null) as T;
}

function decodeBytes(result: NativeCallResult): Buffer {
  if (!result.ok) throw toGitOperationError(result.error);
  return result.bytes ?? Buffer.alloc(0);
}

function cancelled(): GitOperationError {
  return new GitOperationError('Git operation cancelled', '', 'cancelled');
}

/** A folder without Git is not an error for reads that also work outside a repository. */
export function isNotRepository(error: unknown): boolean {
  return (error as { code?: unknown } | null)?.code === 'not_repository';
}

export interface GitOperationOptions {
  /** Cancels the Git process tree; the error code is `cancelled`. */
  signal?: AbortSignal;
  /** Total limit of one Git command; 120 seconds when omitted, as before the native executor. */
  timeoutMs?: number;
  /** Redacted output as it arrives; already accepted chunks are delivered first. */
  onOutput?: (chunk: string) => void;
}

/** The former TypeScript executor bounded every call; keep that guarantee here. */
const DEFAULT_TIMEOUT_MS = 120_000;

async function withOperation(
  options: GitOperationOptions,
  call: (operation: string) => Promise<NativeCallResult>,
): Promise<any> {
  const signal = options.signal;
  if (signal?.aborted) throw cancelled();
  const git = nativeGit();
  const operation = git.beginOperation(options.onOutput, options.timeoutMs ?? DEFAULT_TIMEOUT_MS);
  const onAbort = () => git.cancelOperation(operation);
  signal?.addEventListener('abort', onAbort, { once: true });
  try {
    return decode(await call(operation));
  } finally {
    signal?.removeEventListener('abort', onAbort);
    git.endOperation(operation);
  }
}

// ---------------------------------------------------------------------------
// Protocol types (camelCase JSON of the Rust contract)

export interface DiscoveredRepository {
  root: string;
  gitDir: string;
  commonDir: string;
}

export type RefKind = 'localBranch' | 'remoteBranch' | 'tag';

export type RefQuery =
  | 'localBranches'
  | { remoteBranches: { remote: string | null } }
  | 'tags'
  | 'all';

export interface RefInfo {
  reference: string;
  name: string;
  kind: RefKind;
  commit: string;
}

export type ChangeKind =
  | 'modified'
  | 'added'
  | 'deleted'
  | 'renamed'
  | 'copied'
  | 'unmerged'
  | 'untracked';

export interface StatusEntry {
  path: string;
  originalPath: string | null;
  status: ChangeKind;
  indexStatus: string;
  worktreeStatus: string;
}

export interface UpstreamStatus {
  reference: string;
  ahead: number;
  behind: number;
}

export interface RepositoryStatus {
  head: string | null;
  branch: string | null;
  detached: boolean;
  unborn: boolean;
  upstream: UpstreamStatus | null;
  detachedBranches: string[];
  changes: StatusEntry[];
}

export interface RepositorySummary {
  head: string | null;
  branch: string | null;
  detached: boolean;
  unborn: boolean;
  upstream: UpstreamStatus | null;
  detachedBranches: string[];
  message: string | null;
}

export interface CommitInfo {
  id: string;
  subject: string;
  authorName: string;
  authorEmail: string;
  authoredAt: string;
}

export interface RefPair {
  base: string;
  head: string;
}

export interface HistoryQuery {
  range: RefPair | null;
  limit: number | null;
}

export type DiffRange =
  | { worktree: { base: string | null } }
  | { index: { base: string | null } }
  | { commits: { from: string; to: string } };

export interface DiffQuery {
  range: DiffRange;
  paths: string[];
  originalPath: string | null;
  ignoreWhitespace: boolean;
  detectRenames: boolean;
  includeText: boolean;
  includeStats: boolean;
  includeObjects: boolean;
}

export interface DiffFile {
  path: string;
  originalPath: string | null;
  status: ChangeKind;
  added: number;
  deleted: number;
  binary: boolean;
  oldObject: string | null;
  newObject: string | null;
}

export interface Diff {
  text: string | null;
  files: DiffFile[];
}

export interface RevisionFile {
  revision: string;
  path: string;
}

export interface SearchQuery {
  query: string;
  regex: boolean;
  caseSensitive: boolean;
  wholeWord: boolean;
  paths: string[];
}

export interface SearchMatch {
  path: string;
  line: number;
  text: string;
}

export interface FileQuery {
  includeIgnored: boolean;
}

export type ExcludeUpdate =
  | { add: { pattern: string } }
  | { replaceBlock: { start: string; end: string; lines: string[] } }
  | { removeBlock: { start: string; end: string } };

export interface Coauthor {
  name: string;
  email: string;
}

export interface CommitMessageSettings {
  forbiddenPatterns: string[];
  commitPattern: string;
  includeDescription: boolean;
}

export interface CommitMessageInput {
  title: string;
  body: string | null;
  includeDescription: boolean | null;
  includeCoauthors: boolean | null;
  coauthors: Coauthor[];
}

export interface CommitMessageRequest {
  input: CommitMessageInput;
  settings: CommitMessageSettings;
}

export interface CommitViolation {
  kind: 'forbidden' | 'format';
  severity: 'error' | 'warning';
  line: number;
  text: string;
  pattern: string;
}

export interface PreparedCommitMessage {
  message: string;
  violations: CommitViolation[];
  cleaned: string;
  cleanedCoauthors: Coauthor[];
}

export interface CommitRequest {
  input: CommitMessageInput;
  settings: CommitMessageSettings;
  paths: string[];
  skipHooks: boolean;
  allowForbidden: boolean;
}

export interface CommitOutcome {
  commit: string;
  output: string;
}

export interface PlannedCommit {
  paths: string[];
  input: CommitMessageInput;
  settings: CommitMessageSettings;
  skipHooks: boolean;
  allowForbidden: boolean;
}

export interface CommitPlan {
  branch: string;
  expectedHead: string;
  snapshot: string;
  base: string;
  commits: PlannedCommit[];
}

export interface CreatedCommit {
  commit: string;
  paths: string[];
  message: string;
}

export type CommitPlanStopKind =
  | 'rejected'
  | 'hookRejected'
  | 'filesChanged'
  | 'cancelled'
  | 'timedOut';

export interface CommitPlanStop {
  kind: CommitPlanStopKind;
  message: string;
  output: string;
  files: string[];
}

export interface CommitPlanOutcome {
  commits: CreatedCommit[];
  stop: CommitPlanStop | null;
  head: string | null;
  needsInspection: boolean;
}

export interface RollbackCommits {
  branch: string;
  expectedHead: string;
  base: string;
}

export interface DiscardRequest {
  paths: string[];
}

export interface AmendRequest {
  input: CommitMessageInput | null;
  settings: CommitMessageSettings;
  paths: string[];
  allowForbidden: boolean;
}

export interface SquashRequest {
  count: number;
  input: CommitMessageInput;
  settings: CommitMessageSettings;
  allowForbidden: boolean;
}

export interface CherryPickRequest {
  reference: string;
}

export interface RevertRequest {
  reference: string;
}

export type ResetMode = 'soft' | 'mixed' | 'hard';

export interface ResetRequest {
  reference: string;
  mode: ResetMode;
}

export interface ResetOutcome {
  head: string;
  output: string;
}

export type BranchTarget =
  | { local: { name: string } }
  | { remote: { reference: string } };

export type BranchAction =
  | { create: { name: string; base: string } }
  | { switch: { target: BranchTarget; require_clean: boolean } }
  | { delete: { name: string; force?: boolean } }
  | { rename: { from: string; to: string } };

export type BranchOutcome =
  | { created: { branch: string; commit: string } }
  | { switched: { branch: string; commit: string } }
  | { deleted: { branch: string } }
  | { renamed: { from: string; to: string } };

export type StashKind = 'push' | 'pop' | 'apply' | 'drop';

export interface StashAction {
  kind: StashKind;
  reference: string | null;
}

export interface StashOutcome {
  output: string;
}

export type TagAction =
  | { create: { name: string; target: string | null; message: string | null } }
  | { delete: { name: string } };

export interface TagOutcome {
  name: string;
  commit: string;
}

export type InternalRefAction =
  | { update: { name: string; target: string } }
  | { delete: { name: string } }
  | { deletePrefix: { prefix: string } };

export interface MergeRequest {
  reference: string;
}

export interface RebaseRequest {
  reference: string;
}

export interface RemoteUrl {
  normalized: string;
  host: string;
  port: number | null;
  projectPath: string;
  public: string;
}

export interface CloneRequest {
  source: string;
  destination: string;
}

export interface FetchRequest {
  remote: string | null;
}

export interface FetchOutcome {
  remote: string;
  output: string;
}

export type PullMode = 'fastForward' | 'rebase';

export interface PullRequest {
  mode: PullMode;
}

export interface IntegrationOutcome {
  output: string;
  conflict: boolean;
}

export type ConflictKind = 'merge' | 'rebase' | 'cherryPick' | 'revert' | 'unmerged';

export interface ConflictCommit {
  id: string;
  subject: string;
  name: string | null;
}

export interface ConflictOnto {
  id: string;
  name: string | null;
}

export interface ConflictStep {
  done: number;
  total: number;
}

export interface ConflictFile {
  path: string;
  code: string;
}

export interface ConflictState {
  kind: ConflictKind;
  branch: string | null;
  commit: ConflictCommit | null;
  onto: ConflictOnto | null;
  step: ConflictStep | null;
  message: string | null;
  files: ConflictFile[];
}

export interface IndexStage {
  content: Buffer;
  mode: number;
}

export interface IndexStages {
  ancestor: IndexStage | null;
  ours: IndexStage | null;
  theirs: IndexStage | null;
}

export type ConflictSide = 'ancestor' | 'ours' | 'theirs';

export type Resolution =
  | { type: 'worktree'; path: string }
  | { type: 'stage'; path: string; stage: ConflictSide }
  | { type: 'content'; path: string; content: Buffer; mode?: number };

export type PushTarget =
  | 'currentBranch'
  | { branch: { name: string } }
  | { tag: { name: string } }
  | { refs: { source: string; destination: string } };

export interface PushRequest {
  target: PushTarget;
  remote: string | null;
  forceWithLease: boolean;
}

export interface PushOutcome {
  output: string;
  upstream: string | null;
}

export type RemoteSource =
  | { repository: { repo: string; remote: string | null } }
  | { url: string };

export interface RemoteRefsQuery {
  source: RemoteSource;
  refs: string[];
  heads: boolean;
  tags: boolean;
}

export interface WorktreeInfo {
  path: string;
  head: string | null;
  reference: string | null;
  branch: string | null;
  detached: boolean;
  bare: boolean;
  locked: boolean;
  lockReason: string | null;
  prunable: boolean;
  pruneReason: string | null;
  missing: boolean;
}

export type WorktreeSource =
  | { existing: { branch: string } }
  | { new: { branch: string; base: string } }
  | { tracking: { reference: string } }
  | { detached: { reference: string } };

export interface CreateWorktree {
  destination: string;
  source: WorktreeSource;
}

export interface WorktreeRemovalQuery {
  path: string;
  fallbackBase: string | null;
}

export interface WorktreeRemovalCheck {
  registered: boolean;
  worktree: WorktreeInfo | null;
  usable: boolean;
  files: string[];
  commits: string[];
}

export interface RemoveWorktree {
  path: string;
  discardChanges: boolean;
}

// ---------------------------------------------------------------------------
// Existing server forms

/**
 * Windows canonical paths carry a verbatim `\\?\` prefix that the rest of the
 * server never uses. Absolute paths from the module are returned in the form
 * `fs.realpath` and the project services already compare.
 */
export function toHostPath(value: string): string {
  if (process.platform !== 'win32') return value;
  if (value.startsWith('\\\\?\\UNC\\')) return `\\\\${value.slice('\\\\?\\UNC\\'.length)}`;
  if (value.startsWith('\\\\?\\')) return value.slice(4);
  return value;
}

function normalizeRepository(repository: DiscoveredRepository): DiscoveredRepository {
  return {
    root: toHostPath(repository.root),
    gitDir: toHostPath(repository.gitDir),
    commonDir: toHostPath(repository.commonDir),
  };
}

function normalizeWorktree(worktree: WorktreeInfo): WorktreeInfo {
  return { ...worktree, path: toHostPath(worktree.path) };
}

const statusLetter: Record<ChangeKind, GitChange['status']> = {
  modified: 'M',
  added: 'A',
  deleted: 'D',
  renamed: 'R',
  copied: 'C',
  unmerged: 'U',
  untracked: '?',
};

/** Status entries in the shape the Code screen and review workflows already use. */
export function toGitChanges(entries: StatusEntry[]): GitChange[] {
  return entries.map(entry => ({
    path: entry.path,
    ...(entry.originalPath ? { originalPath: entry.originalPath } : {}),
    status: statusLetter[entry.status],
    indexStatus: entry.indexStatus,
    worktreeStatus: entry.worktreeStatus,
  }));
}

/** Branches read through `refs` in the shape existing callers handle. */
export function toGitBranches(refs: RefInfo[]): GitBranch[] {
  return refs
    .filter(ref => ref.kind !== 'tag')
    .map(ref => ({
      ref: ref.reference,
      name: ref.name,
      remote: ref.kind === 'remoteBranch',
    }));
}

/** Per-file line counts of a diff in the existing `LineStat` shape. */
export function toLineStats(files: DiffFile[]): Record<string, LineStat> {
  return Object.fromEntries(files.map(file => [
    file.path,
    file.binary ? { added: 0, deleted: 0, binary: true } : { added: file.added, deleted: file.deleted },
  ]));
}

// ---------------------------------------------------------------------------
// Five operation groups

export interface RepositoryOperations {
  discover(path: string): Promise<DiscoveredRepository | null>;
  status(repository: string, options?: GitOperationOptions): Promise<RepositoryStatus>;
  summary(repository: string, options?: GitOperationOptions): Promise<RepositorySummary>;
  changes(repository: string, options?: GitOperationOptions): Promise<StatusEntry[]>;
  refs(repository: string, query: RefQuery, options?: GitOperationOptions): Promise<RefInfo[]>;
  resolveRef(repository: string, reference: string, options?: GitOperationOptions): Promise<string>;
  mergeBase(repository: string, range: RefPair, options?: GitOperationOptions): Promise<string | null>;
  isAncestor(repository: string, range: RefPair, options?: GitOperationOptions): Promise<boolean>;
  history(repository: string, query: HistoryQuery, options?: GitOperationOptions): Promise<CommitInfo[]>;
  historyCount(repository: string, range: RefPair, options?: GitOperationOptions): Promise<number>;
  /** Full message of one commit, body and trailers included. */
  commitMessage(repository: string, commit: string, options?: GitOperationOptions): Promise<string>;
  diff(repository: string, query: DiffQuery, options?: GitOperationOptions): Promise<Diff>;
  readFile(repository: string, query: RevisionFile, options?: GitOperationOptions): Promise<Buffer>;
  snapshot(repository: string, options?: GitOperationOptions): Promise<string>;
  search(repository: string, query: SearchQuery, options?: GitOperationOptions): Promise<SearchStreamHandle>;
  listFiles(repository: string, query: FileQuery, options?: GitOperationOptions): Promise<string[]>;
  hookSupportFiles(repository: string, options?: GitOperationOptions): Promise<string[]>;
  updateExcludes(repository: string, update: ExcludeUpdate, options?: GitOperationOptions): Promise<void>;
  recentCoauthors(repository: string, options?: GitOperationOptions): Promise<Coauthor[]>;
}

export interface RemotesOperations {
  origin(repository: string, options?: GitOperationOptions): Promise<string | null>;
  parseUrl(raw: string): RemoteUrl;
  sameUrl(left: string, right: string): boolean;
  clone(request: CloneRequest, options?: GitOperationOptions): Promise<DiscoveredRepository>;
  fetch(repository: string, request: FetchRequest, options?: GitOperationOptions): Promise<FetchOutcome>;
  pull(repository: string, request: PullRequest, options?: GitOperationOptions): Promise<IntegrationOutcome>;
  push(repository: string, request: PushRequest, options?: GitOperationOptions): Promise<PushOutcome>;
  lsRemote(request: RemoteRefsQuery, options?: GitOperationOptions): Promise<RefInfo[]>;
  isPublished(repository: string, range: RefPair, options?: GitOperationOptions): Promise<boolean>;
}

export interface ChangesOperations {
  stage(repository: string, paths: string[], options?: GitOperationOptions): Promise<void>;
  unstage(repository: string, paths: string[], options?: GitOperationOptions): Promise<void>;
  discard(repository: string, request: DiscardRequest, options?: GitOperationOptions): Promise<void>;
  prepareCommitMessage(request: CommitMessageRequest): PreparedCommitMessage;
  validateCommitMessage(
    message: string,
    settings: Pick<CommitMessageSettings, 'forbiddenPatterns' | 'commitPattern'>,
  ): CommitViolation[];
  cleanCommitMessage(
    message: string,
    settings: Pick<CommitMessageSettings, 'forbiddenPatterns' | 'commitPattern'>,
  ): string;
  commit(repository: string, request: CommitRequest, options?: GitOperationOptions): Promise<CommitOutcome>;
  amend(repository: string, request: AmendRequest, options?: GitOperationOptions): Promise<CommitOutcome>;
  squash(repository: string, request: SquashRequest, options?: GitOperationOptions): Promise<CommitOutcome>;
  cherryPick(repository: string, request: CherryPickRequest, options?: GitOperationOptions): Promise<IntegrationOutcome>;
  revert(repository: string, request: RevertRequest, options?: GitOperationOptions): Promise<IntegrationOutcome>;
  reset(repository: string, request: ResetRequest, options?: GitOperationOptions): Promise<ResetOutcome>;
  branch(repository: string, action: BranchAction, options?: GitOperationOptions): Promise<BranchOutcome>;
  stash(repository: string, action: StashAction, options?: GitOperationOptions): Promise<StashOutcome>;
  tag(repository: string, action: TagAction, options?: GitOperationOptions): Promise<TagOutcome>;
  updateInternalRef(repository: string, action: InternalRefAction, options?: GitOperationOptions): Promise<void>;
  merge(repository: string, request: MergeRequest, options?: GitOperationOptions): Promise<IntegrationOutcome>;
  rebase(repository: string, request: RebaseRequest, options?: GitOperationOptions): Promise<IntegrationOutcome>;
  applyCommitPlan(repository: string, plan: CommitPlan, options?: GitOperationOptions): Promise<CommitPlanOutcome>;
  rollbackCommits(repository: string, request: RollbackCommits, options?: GitOperationOptions): Promise<void>;
}

export interface ConflictsOperations {
  state(repository: string, options?: GitOperationOptions): Promise<ConflictState | null>;
  readIndexStages(repository: string, file: string, options?: GitOperationOptions): Promise<IndexStages>;
  updateResolution(repository: string, resolution: Resolution, options?: GitOperationOptions): Promise<void>;
  continueOperation(repository: string, options?: GitOperationOptions): Promise<IntegrationOutcome>;
  abortOperation(repository: string, options?: GitOperationOptions): Promise<void>;
}

export interface WorktreesOperations {
  list(repository: string, options?: GitOperationOptions): Promise<WorktreeInfo[]>;
  create(repository: string, request: CreateWorktree, options?: GitOperationOptions): Promise<WorktreeInfo>;
  inspectRemoval(repository: string, query: WorktreeRemovalQuery, options?: GitOperationOptions): Promise<WorktreeRemovalCheck>;
  remove(repository: string, request: RemoveWorktree, options?: GitOperationOptions): Promise<void>;
  prune(repository: string, options?: GitOperationOptions): Promise<void>;
}

export interface GitAdapter {
  repository: RepositoryOperations;
  remotes: RemotesOperations;
  changes: ChangesOperations;
  conflicts: ConflictsOperations;
  worktrees: WorktreesOperations;
}

/** Ordered matches of a Git search with a bounded native queue. */
export class SearchStreamHandle implements AsyncIterable<SearchMatch> {
  private closed = false;

  constructor(
    private readonly operation: string,
    private readonly stream: string,
    private readonly signal?: AbortSignal,
    private readonly onAbort?: () => void,
  ) {}

  /** Next match in order; `null` is the single completion signal. */
  async next(): Promise<SearchMatch | null> {
    if (this.closed) return null;
    let item: NativeSearchItem;
    try {
      item = await nativeGit().searchNext(this.stream);
    } catch (error) {
      await this.close();
      throw error;
    }
    if (item.done) {
      await this.close();
      if (item.error) throw toGitOperationError(item.error);
      return null;
    }
    return JSON.parse(item.matched ?? 'null') as SearchMatch;
  }

  /**
   * Stops the search and releases its operation and callback. Cancellation makes
   * the native side stop the Git process tree; reading the stream once more waits
   * for that to finish, so a stopped search never leaves a locked folder behind.
   */
  async close(): Promise<void> {
    if (this.closed) return;
    this.closed = true;
    if (this.signal && this.onAbort) this.signal.removeEventListener('abort', this.onAbort);
    const git = nativeGit();
    git.cancelOperation(this.operation);
    try {
      // Already delivered matches are discarded; only the terminal item waits.
      while (!(await git.searchNext(this.stream)).done) { /* drain while cancelling */ }
    } catch {
      // The stream may already be gone; releasing the operation is what matters.
    } finally {
      git.searchClose(this.stream);
      git.endOperation(this.operation);
    }
  }

  async *[Symbol.asyncIterator](): AsyncIterator<SearchMatch> {
    try {
      for (;;) {
        const match = await this.next();
        if (!match) return;
        yield match;
      }
    } finally {
      await this.close();
    }
  }
}

async function startSearch(
  repository: string,
  query: SearchQuery,
  options: GitOperationOptions = {},
): Promise<SearchStreamHandle> {
  const signal = options.signal;
  if (signal?.aborted) throw cancelled();
  const git = nativeGit();
  const operation = git.beginOperation(options.onOutput, options.timeoutMs ?? DEFAULT_TIMEOUT_MS);
  let handle: SearchStreamHandle | undefined;
  // Cancellation stops the Git process tree; the next read of the stream waits
  // for it to finish and then releases the operation, so the caller never sees
  // a folder still locked by a running process. The listener is removed by close().
  const onAbort = () => git.cancelOperation(operation);
  signal?.addEventListener('abort', onAbort, { once: true });
  try {
    const result = await git.repositorySearch(operation, repository, query);
    const { stream } = decode<{ stream: string }>(result);
    // A cancellation that arrived during the call surfaces on the first read,
    // after the Git process tree has been stopped.
    handle = new SearchStreamHandle(operation, stream, signal, onAbort);
    return handle;
  } catch (error) {
    signal?.removeEventListener('abort', onAbort);
    git.endOperation(operation);
    throw error;
  }
}

function createAdapter(): GitAdapter {
  const git = () => nativeGit();
  return {
    repository: {
      discover: async path => {
        const found = await withOperation({}, () => git().repositoryDiscover(path));
        return found ? normalizeRepository(found) : null;
      },
      status: (repository, options = {}) => withOperation(options, operation => git().repositoryStatus(operation, repository)),
      summary: (repository, options = {}) => withOperation(options, operation => git().repositorySummary(operation, repository)),
      changes: (repository, options = {}) => withOperation(options, operation => git().repositoryChanges(operation, repository)),
      refs: (repository, query, options = {}) => withOperation(options, operation => git().repositoryRefs(operation, repository, query)),
      resolveRef: (repository, reference, options = {}) => withOperation(options, operation => git().repositoryResolveRef(operation, repository, reference)),
      mergeBase: (repository, range, options = {}) => withOperation(options, operation => git().repositoryMergeBase(operation, repository, range)),
      isAncestor: (repository, range, options = {}) => withOperation(options, operation => git().repositoryIsAncestor(operation, repository, range)),
      history: (repository, query, options = {}) => withOperation(options, operation => git().repositoryHistory(operation, repository, query)),
      historyCount: (repository, range, options = {}) => withOperation(options, operation => git().repositoryHistoryCount(operation, repository, range)),
      commitMessage: (repository, commit, options = {}) => withOperation(options, operation => git().repositoryCommitMessage(operation, repository, commit)),
      diff: (repository, query, options = {}) => withOperation(options, operation => git().repositoryDiff(operation, repository, query)),
      readFile: (repository, query, options = {}) =>
        withOperationBytes(options, operation => git().repositoryReadFile(operation, repository, query)),
      snapshot: (repository, options = {}) => withOperation(options, operation => git().repositorySnapshot(operation, repository)),
      search: startSearch,
      listFiles: (repository, query, options = {}) => withOperation(options, operation => git().repositoryListFiles(operation, repository, query)),
      hookSupportFiles: (repository, options = {}) => withOperation(options, operation => git().repositoryHookSupportFiles(operation, repository)),
      updateExcludes: (repository, update, options = {}) => withOperation(options, operation => git().repositoryUpdateExcludes(operation, repository, update)),
      recentCoauthors: (repository, options = {}) => withOperation(options, operation => git().repositoryRecentCoauthors(operation, repository)),
    },
    remotes: {
      origin: (repository, options = {}) => withOperation(options, operation => git().remotesOrigin(operation, repository)),
      parseUrl: raw => decode<RemoteUrl>(git().remotesParseUrl(raw)),
      sameUrl: (left, right) => decode<boolean>(git().remotesSameUrl(left, right)),
      clone: async (request, options = {}) =>
        normalizeRepository(await withOperation(options, operation => git().remotesClone(operation, request))),
      fetch: (repository, request, options = {}) => withOperation(options, operation => git().remotesFetch(operation, repository, request)),
      pull: (repository, request, options = {}) => withOperation(options, operation => git().remotesPull(operation, repository, request)),
      push: (repository, request, options = {}) => withOperation(options, operation => git().remotesPush(operation, repository, request)),
      lsRemote: (request, options = {}) => withOperation(options, operation => git().remotesLsRemote(operation, request)),
      isPublished: (repository, range, options = {}) => withOperation(options, operation => git().remotesIsPublished(operation, repository, range)),
    },
    changes: {
      stage: (repository, paths, options = {}) => withOperation(options, operation => git().changesStage(operation, repository, paths)),
      unstage: (repository, paths, options = {}) => withOperation(options, operation => git().changesUnstage(operation, repository, paths)),
      discard: (repository, request, options = {}) => withOperation(options, operation => git().changesDiscard(operation, repository, request)),
      prepareCommitMessage: request => decode<PreparedCommitMessage>(git().changesPrepareCommitMessage(request)),
      validateCommitMessage: (message, settings) =>
        decode<CommitViolation[]>(git().changesValidateCommitMessage(message, { ...settings, includeDescription: false })),
      cleanCommitMessage: (message, settings) =>
        decode<string>(git().changesCleanCommitMessage(message, { ...settings, includeDescription: false })),
      commit: (repository, request, options = {}) => withOperation(options, operation => git().changesCommit(operation, repository, request)),
      amend: (repository, request, options = {}) => withOperation(options, operation => git().changesAmend(operation, repository, request)),
      squash: (repository, request, options = {}) => withOperation(options, operation => git().changesSquash(operation, repository, request)),
      cherryPick: (repository, request, options = {}) => withOperation(options, operation => git().changesCherryPick(operation, repository, request)),
      revert: (repository, request, options = {}) => withOperation(options, operation => git().changesRevert(operation, repository, request)),
      reset: (repository, request, options = {}) => withOperation(options, operation => git().changesReset(operation, repository, request)),
      branch: (repository, action, options = {}) => withOperation(options, operation => git().changesBranch(operation, repository, action)),
      stash: (repository, action, options = {}) => withOperation(options, operation => git().changesStash(operation, repository, action)),
      tag: (repository, action, options = {}) => withOperation(options, operation => git().changesTag(operation, repository, action)),
      updateInternalRef: (repository, action, options = {}) => withOperation(options, operation => git().changesUpdateInternalRef(operation, repository, action)),
      merge: (repository, request, options = {}) => withOperation(options, operation => git().changesMerge(operation, repository, request)),
      rebase: (repository, request, options = {}) => withOperation(options, operation => git().changesRebase(operation, repository, request)),
      applyCommitPlan: (repository, plan, options = {}) => withOperation(options, operation => git().changesApplyCommitPlan(operation, repository, plan)),
      rollbackCommits: (repository, request, options = {}) => withOperation(options, operation => git().changesRollbackCommits(operation, repository, request)),
    },
    conflicts: {
      state: (repository, options = {}) => withOperation(options, operation => git().conflictsState(operation, repository)),
      readIndexStages: (repository, file, options = {}) =>
        withStages(options, operation => git().conflictsReadIndexStages(operation, repository, file)),
      updateResolution: (repository, resolution, options = {}) =>
        withResolution(repository, resolution, options),
      continueOperation: (repository, options = {}) => withOperation(options, operation => git().conflictsContinueOperation(operation, repository)),
      abortOperation: (repository, options = {}) => withOperation(options, operation => git().conflictsAbortOperation(operation, repository)),
    },
    worktrees: {
      list: async (repository, options = {}) =>
        (await withOperation(options, operation => git().worktreesList(operation, repository))).map(normalizeWorktree),
      create: async (repository, request, options = {}) =>
        normalizeWorktree(await withOperation(options, operation => git().worktreesCreate(operation, repository, request))),
      inspectRemoval: async (repository, query, options = {}) => {
        const check: WorktreeRemovalCheck = await withOperation(options, operation =>
          git().worktreesInspectRemoval(operation, repository, query));
        return {
          ...check,
          worktree: check.worktree ? normalizeWorktree(check.worktree) : null,
          files: check.files.map(toHostPath),
        };
      },
      remove: (repository, request, options = {}) => withOperation(options, operation => git().worktreesRemove(operation, repository, request)),
      prune: (repository, options = {}) => withOperation(options, operation => git().worktreesPrune(operation, repository)),
    },
  };
}

async function withOperationBytes<T>(
  options: GitOperationOptions,
  call: (operation: string) => Promise<NativeCallResult>,
): Promise<Buffer> {
  const signal = options.signal;
  if (signal?.aborted) throw cancelled();
  const git = nativeGit();
  const operation = git.beginOperation(options.onOutput, options.timeoutMs ?? DEFAULT_TIMEOUT_MS);
  const onAbort = () => git.cancelOperation(operation);
  signal?.addEventListener('abort', onAbort, { once: true });
  try {
    return decodeBytes(await call(operation));
  } finally {
    signal?.removeEventListener('abort', onAbort);
    git.endOperation(operation);
  }
}

async function withStages(
  options: GitOperationOptions,
  call: (operation: string) => Promise<NativeStagesResult>,
): Promise<IndexStages> {
  const signal = options.signal;
  if (signal?.aborted) throw cancelled();
  const git = nativeGit();
  const operation = git.beginOperation(options.onOutput, options.timeoutMs ?? DEFAULT_TIMEOUT_MS);
  const onAbort = () => git.cancelOperation(operation);
  signal?.addEventListener('abort', onAbort, { once: true });
  try {
    const result = await call(operation);
    if (!result.ok) throw toGitOperationError(result.error);
    const stages = result.stages ?? {};
    return {
      ancestor: stages.ancestor ?? null,
      ours: stages.ours ?? null,
      theirs: stages.theirs ?? null,
    };
  } finally {
    signal?.removeEventListener('abort', onAbort);
    git.endOperation(operation);
  }
}

function withResolution(
  repository: string,
  resolution: Resolution,
  options: GitOperationOptions,
): Promise<void> {
  if (resolution.type === 'worktree') {
    return withOperation(options, operation => nativeGit().conflictsResolveWorktree(operation, repository, resolution.path));
  }
  if (resolution.type === 'stage') {
    return withOperation(options, operation => nativeGit().conflictsResolveStage(operation, repository, resolution.path, resolution.stage));
  }
  return withOperation(options, operation =>
    nativeGit().conflictsResolveContent(operation, repository, resolution.path, resolution.content, resolution.mode));
}

let adapter: GitAdapter | undefined;

/** The single Git adapter of this process; it wraps the single native instance. */
export function gitAdapter(): GitAdapter {
  adapter ??= createAdapter();
  return adapter;
}
