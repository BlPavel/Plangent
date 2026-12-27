/**
 * Server-facing Git operations on top of the native adapter.
 *
 * The legacy `read`/`write` executors are replaced area by area. This module
 * keeps the shapes the server has always used (repository info, changed files,
 * branch list, operation state, typed actions) while every command runs through
 * `gitAdapter`, so the Rust module owns parsing, locking, redaction and process
 * lifetime.
 */
import fs from 'node:fs/promises';
import { realpathSync } from 'node:fs';
import path from 'node:path';
import { AsyncLocalStorage } from 'node:async_hooks';
import type { DiffOptions, GitBranch, GitChange, GitOperationState, LineStat, RepositoryInfo } from '@contracts';
import {
  gitAdapter, isNotRepository,
  type ChangeKind, type CommitPlan, type CommitPlanOutcome, type ConflictSide, type ConflictState,
  type CreateWorktree, type DiffFile, type GitOperationOptions as AdapterOptions,
  type InternalRefAction, type RefInfo, type WorktreeInfo,
} from './adapter';
import { GitOperationError } from './errors';
import { codePath } from '../files/code-path';
import { resolveProjectPath } from '../files/paths';
import { DomainError } from '../../models/domain-error';

export { GitOperationError, isNotRepository };

export interface GitOperationOptions extends AdapterOptions {
  /** Refuses to write while a finish run owns this repository. */
  assertIdle?: () => void;
}

function callOptions(options: GitOperationOptions = {}): AdapterOptions {
  return { signal: options.signal, timeoutMs: options.timeoutMs, onOutput: options.onOutput };
}

const adapter = () => gitAdapter();

/** Runs async work with a bounded number of calls in flight, preserving order. */
export async function mapConcurrent<T, R>(items: readonly T[], limit: number, worker: (item: T, index: number) => Promise<R>): Promise<R[]> {
  const results = new Array<R>(items.length);
  let next = 0;
  let failed = false;
  const lanes = Math.max(1, Math.min(limit, items.length));
  await Promise.all(Array.from({ length: lanes }, async () => {
    while (!failed) {
      const index = next++;
      if (index >= items.length) return;
      try {
        results[index] = await worker(items[index], index);
      } catch (error) {
        failed = true;
        throw error;
      }
    }
  }));
  return results;
}

// ---------------------------------------------------------------------------
// Repository reads

const REVISION = /^(?:HEAD|[a-fA-F0-9]{4,64}|[a-zA-Z0-9_][a-zA-Z0-9_./-]*)$/;

/** Reject option-like and revision-expression arguments before they reach Git. */
function assertRevision(value: string): string {
  if (!REVISION.test(value) || value.includes('..')) throw new Error('Invalid git base');
  return value;
}

function isRemoteBase(base: string): boolean {
  return base.startsWith('origin/') || base.startsWith('refs/remotes/');
}

function relativePath(root: string, file: string): string {
  const full = codePath(root, file);
  let base = root;
  try { base = realpathSync(root); } catch { /* the caller's spelling is the best we have */ }
  const relative = path.relative(base, full).replace(/\\/g, '/');
  if (!relative) throw new DomainError('Invalid code path');
  return relative;
}

/** A file path for reading or diffing: escapes and `.git` entries are refused with the old messages. */
function gitFilePath(root: string, file: string): string {
  const full = resolveProjectPath(root, file);
  const relative = path.relative(resolveProjectPath(root, ''), full).replace(/\\/g, '/');
  if (!relative || relative.split('/').some(part => part.toLowerCase() === '.git')) throw new Error('Invalid git file path');
  return relative;
}

function relativePaths(root: string, list: unknown): string[] {
  if (!Array.isArray(list) || !list.length || list.length > 10000 || list.some(file => typeof file !== 'string'))
    throw new DomainError('Choose files');
  return (list as string[]).map(file => relativePath(root, file));
}

/** Validate caller paths and convert them to repository-relative paths. */
export function repositoryPaths(root: string, paths: unknown): string[] {
  return relativePaths(root, paths);
}

export async function isRepository(root: string): Promise<boolean> {
  const found = await adapter().repository.discover(root);
  if (!found) return false;
  try { return await fs.realpath(root) === await fs.realpath(found.root); }
  catch { return path.resolve(root) === path.resolve(found.root); }
}

export async function repositoryInfo(root: string): Promise<RepositoryInfo | null> {
  if (!await isRepository(root)) return null;
  const summary = await adapter().repository.summary(root);
  return { branch: summary.branch, head: summary.head, message: summary.message, detached: summary.detached };
}

export async function trackingInfo(root: string) {
  if (!await isRepository(root)) return null;
  const [summary, origin] = await Promise.all([adapter().repository.summary(root), originUrl(root)]);
  return {
    branch: summary.branch,
    head: summary.head,
    message: summary.message,
    detached: summary.detached,
    upstream: summary.upstream?.reference ?? null,
    ahead: summary.upstream?.ahead ?? 0,
    behind: summary.upstream?.behind ?? 0,
    origin: origin ? publicRemoteUrl(origin) : null,
    detachedBranches: summary.detachedBranches,
  };
}

export async function localBranches(root: string): Promise<string[]> {
  const refs = await adapter().repository.refs(root, 'localBranches');
  return refs.map(ref => ref.name);
}

/** Resolve a local branch via its exact name, never by interpreting revision syntax. */
export async function localBranchHead(root: string, branch: string): Promise<string | null> {
  const refs = await adapter().repository.refs(root, 'localBranches');
  return refs.find(ref => ref.name === branch)?.commit ?? null;
}

export async function reviewCommitCount(root: string, start: string, end: string): Promise<number> {
  const commit = /^[a-f0-9]{40,64}$/;
  if (!commit.test(start) || !commit.test(end)) throw new Error('Invalid commit');
  return adapter().repository.historyCount(root, { base: start, head: end });
}

/** Local branches plus the fetched `origin/` branches, in the shape the pickers use. */
export async function branches(root: string): Promise<GitBranch[]> {
  const refs = await adapter().repository.refs(root, 'all');
  return refs
    .filter(ref => ref.kind === 'localBranch' || (ref.kind === 'remoteBranch' && ref.name.startsWith('origin/')))
    .map(ref => ({ ref: ref.reference, name: ref.name, remote: ref.kind === 'remoteBranch' }));
}

export async function originUrl(root: string): Promise<string | null> {
  try { return await adapter().remotes.origin(root); }
  catch (error) { if (isNotRepository(error)) return null; throw error; }
}

export interface ParsedRemote { host: string; port: string; projectPath: string; normalized: string }

/** Accept SSH scp syntax and ssh/http URLs; credentials never enter persisted metadata. */
export function parseRemoteUrl(value: string): ParsedRemote | null {
  try {
    const parsed = adapter().remotes.parseUrl(value);
    return { host: parsed.host, port: parsed.port === null ? '' : String(parsed.port), projectPath: parsed.projectPath, normalized: parsed.normalized };
  } catch { return null; }
}

export function sameRemoteUrl(a: string, b: string): boolean {
  try { return adapter().remotes.sameUrl(a, b); }
  catch { return a.replace(/[\\/]+$/, '') === b.replace(/[\\/]+$/, ''); }
}

export function publicRemoteUrl(value: string): string {
  if (!/^(https?|ssh):\/\//i.test(value)) return value;
  try { return adapter().remotes.parseUrl(value).public; }
  catch { return value; }
}

export async function stagedDiff(root: string): Promise<string> {
  const diff = await adapter().repository.diff(root, {
    range: { index: { base: null } }, paths: [], originalPath: null,
    ignoreWhitespace: false, detectRenames: true, includeText: true, includeStats: false, includeObjects: false,
  });
  return diff.text ?? '';
}

export async function recentCoauthors(root: string): Promise<{ name: string; email: string }[]> {
  return adapter().repository.recentCoauthors(root);
}

export async function listFiles(root: string, includeIgnored = false): Promise<string[]> {
  return adapter().repository.listFiles(root, { includeIgnored });
}

const statusLetter: Record<ChangeKind, GitChange['status']> = {
  modified: 'M', added: 'A', deleted: 'D', renamed: 'R', copied: 'C', unmerged: 'U', untracked: '?',
};

/** Working tree changes in the shape existing callers handle. */
export async function changedFiles(root: string): Promise<GitChange[]> {
  if (!await isRepository(root)) return [];
  return toChanges((await adapter().repository.status(root)).changes);
}

function toChanges(entries: { path: string; originalPath: string | null; status: ChangeKind; indexStatus: string; worktreeStatus: string }[]): GitChange[] {
  return entries.map(entry => ({
    path: entry.path,
    ...(entry.originalPath ? { originalPath: entry.originalPath } : {}),
    status: statusLetter[entry.status],
    indexStatus: entry.indexStatus,
    worktreeStatus: entry.worktreeStatus,
  }));
}

/** Unmerged files with their two-letter code (UU both modified, DU deleted by us, …). */
export async function conflictedFiles(root: string): Promise<{ path: string; code: string }[]> {
  return (await changedFiles(root))
    .filter(change => change.status === 'U')
    .map(change => ({ path: change.path, code: change.indexStatus + change.worktreeStatus }));
}

export type NativeOperationState = GitOperationState & { message: string | null };

const operationKind: Record<ConflictState['kind'], GitOperationState['kind']> = {
  merge: 'merge', rebase: 'rebase', cherryPick: 'cherry-pick', revert: 'revert', unmerged: 'conflict',
};
const operationNames: Record<GitOperationState['kind'], string> = {
  merge: 'merge', rebase: 'rebase', 'cherry-pick': 'cherry-pick', revert: 'revert', conflict: 'conflict resolution',
};

function operationId(state: ConflictState, kind: GitOperationState['kind']): string {
  if (kind === 'rebase') return 'rebase:' + (state.branch ?? '') + ':' + (state.onto?.id ?? '');
  if (kind === 'merge') return 'merge:' + (state.branch ?? '') + ':' + (state.commit?.id ?? '');
  if (kind === 'conflict') return 'conflict:' + (state.branch ?? '');
  return kind + ':' + (state.commit?.id ?? state.branch ?? '');
}

/** A merge, rebase, cherry-pick or revert the developer started and has not finished yet. */
export async function gitOperation(root: string): Promise<NativeOperationState | null> {
  if (!await isRepository(root)) return null;
  const state = await adapter().conflicts.state(root);
  if (!state) return null;
  const kind = operationKind[state.kind];
  return {
    kind,
    id: operationId(state, kind),
    branch: state.branch,
    commit: state.commit ? { sha: state.commit.id, subject: state.commit.subject, name: state.commit.name } : null,
    onto: state.onto ? { sha: state.onto.id, name: state.onto.name } : null,
    step: state.step,
    message: state.message,
  };
}

// ---------------------------------------------------------------------------
// Diffs

async function remoteMergeBaseFor(root: string, ref: string, end = 'HEAD'): Promise<string> {
  const full = ref.startsWith('refs/remotes/') ? ref : 'refs/remotes/' + ref;
  if (full.includes('\0') || full.endsWith('/HEAD') || full.includes('..')) throw new Error('Invalid remote ref');
  const remote = await adapter().repository.resolveRef(root, full);
  if (!/^(?:HEAD|[a-fA-F0-9]{40,64})$/.test(end)) throw new Error('Invalid comparison end');
  const base = await adapter().repository.mergeBase(root, { base: remote, head: end });
  if (!base) throw new Error('No merge base');
  return base;
}

/** Resolve a remote branch to the common ancestor with the selected local commit. */
export async function remoteMergeBase(root: string, ref: string, end = 'HEAD'): Promise<string> {
  return remoteMergeBaseFor(root, ref, end);
}

/** Common ancestor of any two resolved revisions. */
export async function commitMergeBase(root: string, base: string, head: string): Promise<string> {
  const result = await adapter().repository.mergeBase(root, { base, head });
  if (!result) throw new Error('No merge base');
  return result;
}

/** Heads of the named remote branches, as published on `origin`. */
export async function remoteHeads(root: string, refs: string[]): Promise<RefInfo[]> {
  return adapter().remotes.lsRemote({ source: { repository: { repo: root, remote: 'origin' } }, refs, heads: true, tags: false });
}

/** Publish the branch under its own name and set it as upstream. */
export async function publishBranch(root: string, name: string, options: GitOperationOptions = {}): Promise<string> {
  const outcome = await adapter().remotes.push(root, {
    target: { branch: { name } }, remote: 'origin', forceWithLease: false,
  }, callOptions(options));
  return outcome.output;
}

/** Resolve an exact local or remote branch, without accepting revision expressions. */
export async function branchMergeBase(root: string, ref: string, head: string): Promise<string> {
  const all = await branches(root);
  const selected = all.find(branch => branch.ref === ref)
    ?? all.find(branch => branch.name === ref && !branch.remote)
    ?? all.find(branch => branch.name === ref);
  if (!selected) throw new Error('Ветка не найдена');
  const base = await adapter().repository.mergeBase(root, { base: selected.ref, head });
  if (!base) throw new Error('Ветка не найдена');
  return base;
}

/** Pin the base even for a repository before its first commit. */
export async function reviewBase(root: string, ref?: string): Promise<string> {
  const info = await repositoryInfo(root);
  if (!info) throw new Error('Для ревью нужен Git-репозиторий');
  if (ref) {
    if (!info.head) throw new Error('Для сравнения с веткой нужен первый коммит');
    return branchMergeBase(root, ref, info.head);
  }
  // The empty tree of a repository before its first commit.
  return info.head ?? '4b825dc642cb6eb9a060e54bf8d69288fbee4904';
}

export async function diffFile(root: string, file: string, options: DiffOptions = {}): Promise<string> {
  const relative = gitFilePath(root, file);
  const original = options.originalPath ? gitFilePath(root, options.originalPath) : null;
  const inputBase = options.base ?? 'HEAD';
  const ignoreWhitespace = options.ignoreWhitespace ?? false;
  if (isRemoteBase(inputBase)) {
    const end = options.end ?? 'HEAD';
    const base = await remoteMergeBaseFor(root, inputBase, end);
    assertRevision(base);
    assertRevision(end);
    const diff = await adapter().repository.diff(root, {
      range: { commits: { from: base, to: end } }, paths: [relative], originalPath: original,
      ignoreWhitespace, detectRenames: true, includeText: true, includeStats: false, includeObjects: false,
    });
    return diff.text ?? '';
  }
  if (options.end !== undefined) {
    assertRevision(inputBase);
    assertRevision(options.end);
    const diff = await adapter().repository.diff(root, {
      range: { commits: { from: inputBase, to: options.end } }, paths: [relative], originalPath: original,
      ignoreWhitespace, detectRenames: true, includeText: true, includeStats: false, includeObjects: false,
    });
    return diff.text ?? '';
  }
  assertRevision(inputBase);
  const diff = await adapter().repository.diff(root, {
    range: { worktree: { base: inputBase } }, paths: [relative], originalPath: original,
    ignoreWhitespace, detectRenames: true, includeText: true, includeStats: false, includeObjects: false,
  });
  return diff.text ?? '';
}

export async function oldFile(root: string, file: string, base = 'HEAD'): Promise<string> {
  const relative = gitFilePath(root, file);
  assertRevision(base);
  const bytes = await adapter().repository.readFile(root, { revision: base, path: relative });
  return bytes.toString('utf8');
}

function toStats(files: DiffFile[]): Record<string, LineStat> {
  return Object.fromEntries(files.map(file => [
    file.path,
    file.binary ? { added: 0, deleted: 0, binary: true } : { added: file.added, deleted: file.deleted },
  ]));
}

/** Files that differ between two trees/commits with their line counts; renames are detected. */
export async function treeChanges(root: string, base: string, end: string): Promise<{ changes: GitChange[]; stats: Record<string, LineStat> }> {
  if (!await isRepository(root)) return { changes: [], stats: {} };
  const from = isRemoteBase(base) ? await remoteMergeBaseFor(root, base, end) : base;
  assertRevision(from);
  assertRevision(end);
  const diff = await adapter().repository.diff(root, {
    range: { commits: { from, to: end } }, paths: [], originalPath: null,
    ignoreWhitespace: false, detectRenames: true, includeText: false, includeStats: true, includeObjects: false,
  });
  return {
    changes: diff.files.map(file => ({
      path: file.path,
      ...(file.originalPath ? { originalPath: file.originalPath } : {}),
      status: statusLetter[file.status],
      indexStatus: statusLetter[file.status],
      worktreeStatus: ' ',
    })),
    stats: toStats(diff.files),
  };
}

/** `--numstat` of the working tree against HEAD (the empty tree before the first commit). */
export async function trackedStats(root: string): Promise<Record<string, LineStat>> {
  if (!await isRepository(root)) return {};
  try {
    const diff = await adapter().repository.diff(root, {
      range: { worktree: { base: 'HEAD' } }, paths: [], originalPath: null,
      ignoreWhitespace: false, detectRenames: true, includeText: false, includeStats: true, includeObjects: false,
    });
    return toStats(diff.files);
  } catch { return {}; }
}

/** Writes unreachable objects only. Never touches refs or the developer's index. */
export async function snapshot(root: string): Promise<string | null> {
  try { return await adapter().repository.snapshot(root); }
  catch (error) { if (isNotRepository(error)) return null; throw error; }
}

export async function taskWorktreeChanges(root: string, base: string) {
  const from = isRemoteBase(base) ? await remoteMergeBaseFor(root, base, 'HEAD') : assertRevision(base);
  const [files, changes] = await Promise.all([
    adapter().repository.diff(root, {
      range: { worktree: { base: from } }, paths: [], originalPath: null,
      ignoreWhitespace: false, detectRenames: true, includeText: false, includeStats: true, includeObjects: false,
    }),
    changedFiles(root),
  ]);
  const tracked = files.files.map(file => file.path);
  const untracked = changes.filter(change => change.status === '?').map(change => change.path);
  return mapConcurrent([...new Set([...tracked, ...untracked])], 8, async file => ({
    file, diff: await diffFile(root, file, { base: from }),
  }));
}

/** True when any commit created after the workflow base is reachable from fetched origin refs. */
export async function publishedWorkflowCommits(root: string, base: string, head: string): Promise<boolean> {
  const commit = /^[a-f0-9]{40,64}$/;
  if (!commit.test(base) || !commit.test(head)) throw new Error('Invalid commit');
  return adapter().remotes.isPublished(root, { base, head });
}

/** Pure porcelain-v2 parser kept for callers that already have the raw output. */
export function parseStatus(output: string): GitChange[] {
  const records = output.split('\0');
  const changes: GitChange[] = [];
  for (let i = 0; i < records.length; i++) {
    const record = records[i];
    if (!record || record[0] === '!' || record[0] === '#') continue;
    if (record.startsWith('? ')) {
      changes.push({ path: record.slice(2), status: '?', indexStatus: '?', worktreeStatus: '?' });
      continue;
    }
    const fields = record[0] === '1' ? 8 : record[0] === '2' ? 9 : record[0] === 'u' ? 10 : 0;
    if (!fields) throw new Error('Invalid git status record');
    let offset = 0;
    for (let n = 0; n < fields; n++) offset = record.indexOf(' ', offset) + 1;
    const xy = record.split(' ', 2)[1];
    const status = record[0] === 'u' ? 'U' : xy.includes('R') ? 'R' : xy.includes('C') ? 'C' : xy.includes('D') ? 'D' : xy.includes('A') ? 'A' : 'M';
    changes.push({ path: record.slice(offset), status, indexStatus: xy[0], worktreeStatus: xy[1],
      ...(record[0] === '2' ? { originalPath: records[++i] } : {}) });
  }
  return changes;
}

// ---------------------------------------------------------------------------
// Queues

const queues = new Map<string, Promise<unknown>>();
const ownership = new AsyncLocalStorage<{ key: string; active: boolean }>();

async function canonical(root: string): Promise<string> {
  try {
    const resolved = await fs.realpath(root);
    return process.platform === 'win32' ? resolved.toLowerCase() : resolved;
  } catch {
    const resolved = path.resolve(root);
    return process.platform === 'win32' ? resolved.toLowerCase() : resolved;
  }
}

/** Serialize application-level writes of one checkout (database update plus Git call). */
export async function serializeGit<T>(root: string, operation: () => Promise<T>): Promise<T> {
  const key = await canonical(root);
  const owner = ownership.getStore();
  if (owner?.key === key && owner.active) return operation();
  const previous = queues.get(key) ?? Promise.resolve();
  const next = previous.catch(() => {}).then(() => {
    const current = { key, active: true };
    return ownership.run(current, async () => { try { return await operation(); } finally { current.active = false; } });
  });
  queues.set(key, next);
  try { return await next; } finally { if (queues.get(key) === next) queues.delete(key); }
}

// ---------------------------------------------------------------------------
// Guarded writes

export async function check(root: string, options: GitOperationOptions = {}, idle = false) {
  options.signal?.throwIfAborted();
  if (!await isRepository(root)) throw new DomainError('Project is not a Git repository');
  if (idle) options.assertIdle?.();
}

/** The developer runs merge/rebase themselves; until they finish it, Plangent does not write. */
export async function assertNoGitOperation(root: string) {
  const operation = await gitOperation(root);
  if (operation) throw new GitOperationError('Идёт ' + operationNames[operation.kind] + ': завершите или отмените его в своём git-клиенте', '', 'operation_in_progress');
}

export async function stage(root: string, paths: string[], options: GitOperationOptions = {}): Promise<string> {
  const list = relativePaths(root, paths);
  await check(root, options, true);
  await adapter().changes.stage(root, list, callOptions(options));
  return '';
}

export async function unstage(root: string, paths: string[], options: GitOperationOptions = {}): Promise<string> {
  const list = relativePaths(root, paths);
  await check(root, options, true);
  await adapter().changes.unstage(root, list, callOptions(options));
  return '';
}

/** Throws away the local changes of the files: tracked ones go back to HEAD, new ones are deleted. */
export async function discard(root: string, paths: string[], options: GitOperationOptions = {}): Promise<string> {
  const list = relativePaths(root, paths);
  await check(root, options, true);
  await assertNoGitOperation(root);
  await adapter().changes.discard(root, { paths: list }, callOptions(options));
  return '';
}

export async function fetchRepository(root: string, options: GitOperationOptions = {}): Promise<string> {
  await check(root, options);
  const outcome = await adapter().remotes.fetch(root, { remote: 'origin' }, callOptions(options));
  return outcome.output;
}

export async function pull(root: string, options: GitOperationOptions = {}): Promise<string> {
  await check(root, options, true);
  await assertNoGitOperation(root);
  const outcome = await adapter().remotes.pull(root, { mode: 'fastForward' }, callOptions(options));
  return outcome.output;
}

/** Replays local commits on top of the upstream; on a failure the rebase is aborted inside the module. */
export async function pullRebase(root: string, options: GitOperationOptions = {}): Promise<string> {
  await check(root, options, true);
  await assertNoGitOperation(root);
  const outcome = await adapter().remotes.pull(root, { mode: 'rebase' }, callOptions(options));
  return outcome.output;
}

export async function push(root: string, options: GitOperationOptions = {}, force = false): Promise<string> {
  await check(root, options, true);
  await assertNoGitOperation(root);
  const outcome = await adapter().remotes.push(root, { target: 'currentBranch', remote: null, forceWithLease: force }, callOptions(options));
  return outcome.output;
}

export const pushForce = (root: string, options: GitOperationOptions = {}) => push(root, options, true);

export async function switchBranch(root: string, branch: string, options: GitOperationOptions = {}): Promise<string> {
  await check(root, options, true);
  await assertNoGitOperation(root);
  if (typeof branch !== 'string' || !branch) throw new DomainError('Invalid branch name');
  const target = branch.startsWith('refs/remotes/') || branch.startsWith('origin/')
    ? { remote: { reference: branch } }
    : { local: { name: branch } };
  await adapter().changes.branch(root, { switch: { target, require_clean: false } }, callOptions(options));
  return '';
}

export async function createBranch(root: string, name: string, base: string, options: GitOperationOptions = {}): Promise<string> {
  await check(root, options, true);
  await assertNoGitOperation(root);
  if (typeof name !== 'string' || !name || name.startsWith('-')) throw new DomainError('Invalid branch name');
  const baseName = base.replace(/^refs\/heads\//, '');
  await adapter().changes.branch(root, { create: { name, base: baseName } }, callOptions(options));
  return '';
}

export async function deleteBranch(root: string, name: string, options: GitOperationOptions = {}, force = false): Promise<string> {
  await check(root, options, true);
  await assertNoGitOperation(root);
  await adapter().changes.branch(root, { delete: { name, force } }, callOptions(options));
  return '';
}

export async function renameBranch(root: string, from: string, to: string, options: GitOperationOptions = {}): Promise<string> {
  await check(root, options, true);
  await assertNoGitOperation(root);
  if (typeof from !== 'string' || !from || typeof to !== 'string' || !to) throw new DomainError('Invalid branch name');
  await adapter().changes.branch(root, { rename: { from, to } }, callOptions(options));
  return '';
}

export async function stashChanges(root: string, action: 'push' | 'pop' | 'apply' | 'drop', reference: string | undefined, options: GitOperationOptions = {}): Promise<string> {
  await check(root, options, true);
  await assertNoGitOperation(root);
  if (!['push', 'pop', 'apply', 'drop'].includes(action)) throw new DomainError('Invalid stash action');
  if (reference !== undefined && !/^stash@\{\d+\}$/.test(reference)) throw new DomainError('Invalid stash reference');
  if (action === 'push' && reference !== undefined) throw new DomainError('Invalid stash reference');
  const outcome = await adapter().changes.stash(root, { kind: action, reference: reference ?? null }, callOptions(options));
  return outcome.output;
}

/** Creates (lightweight, or annotated with a message), deletes locally or publishes a tag. */
export async function manageTag(root: string, action: 'create' | 'delete' | 'push', name: string, extra: { ref?: string; message?: string } = {}, options: GitOperationOptions = {}): Promise<string> {
  await check(root, options, true);
  await assertNoGitOperation(root);
  if (!['create', 'delete', 'push'].includes(action)) throw new DomainError('Invalid tag action');
  if (typeof name !== 'string' || !name || name.startsWith('-')) throw new DomainError('Invalid tag name');
  if (action === 'create') {
    if (extra.ref !== undefined && (typeof extra.ref !== 'string' || !extra.ref.trim() || extra.ref.startsWith('-'))) throw new DomainError('Invalid tag target');
    await adapter().changes.tag(root, { create: { name, target: extra.ref?.trim() || null, message: extra.message?.trim() || null } }, callOptions(options));
    return '';
  }
  if (action === 'delete') {
    await adapter().changes.tag(root, { delete: { name } }, callOptions(options));
    return '';
  }
  const outcome = await adapter().remotes.push(root, { target: { tag: { name } }, remote: 'origin', forceWithLease: false }, callOptions(options));
  return outcome.output;
}

/**
 * Updates, deletes or deletes a prefix of internal `refs/plangent/` refs.
 * Only workflow snapshots use this namespace; names outside it are refused.
 */
export async function updateInternalRef(root: string, action: InternalRefAction, options: GitOperationOptions = {}): Promise<void> {
  await adapter().changes.updateInternalRef(root, action, callOptions(options));
}

/** Marks the current working file as resolved (stages it) or takes a recorded side wholesale. */
export async function resolveConflictWorktree(root: string, file: string, options: GitOperationOptions = {}): Promise<void> {
  const relative = relativePath(root, file);
  await check(root, options, true);
  await adapter().conflicts.updateResolution(root, { type: 'worktree', path: relative }, callOptions(options));
}

export async function resolveConflictStage(root: string, file: string, stage: ConflictSide, options: GitOperationOptions = {}): Promise<void> {
  const relative = relativePath(root, file);
  await check(root, options, true);
  await adapter().conflicts.updateResolution(root, { type: 'stage', path: relative, stage }, callOptions(options));
}

export async function integrateBranchOutcome(root: string, action: 'merge' | 'rebase', branch: string, options: GitOperationOptions = {}): Promise<{ output: string; conflict: boolean }> {
  await check(root, options, true);
  await assertNoGitOperation(root);
  if (action !== 'merge' && action !== 'rebase') throw new DomainError('Invalid integration action');
  const outcome = action === 'merge'
    ? await adapter().changes.merge(root, { reference: branch }, callOptions(options))
    : await adapter().changes.rebase(root, { reference: branch }, callOptions(options));
  return { output: outcome.output, conflict: outcome.conflict };
}

export async function integrateBranch(root: string, action: 'merge' | 'rebase', branch: string, options: GitOperationOptions = {}): Promise<string> {
  return (await integrateBranchOutcome(root, action, branch, options)).output;
}

/** Applies one commit on top of the current branch; a conflict is left for the conflict workflow. */
export async function cherryPick(root: string, reference: string, options: GitOperationOptions = {}): Promise<string> {
  await check(root, options, true);
  await assertNoGitOperation(root);
  if (typeof reference !== 'string' || !reference.trim()) throw new DomainError('Invalid commit');
  const outcome = await adapter().changes.cherryPick(root, { reference: reference.trim() }, callOptions(options));
  return outcome.output;
}

/** Creates a commit that undoes one commit; a conflict is left for the conflict workflow. */
export async function revertCommit(root: string, reference: string, options: GitOperationOptions = {}): Promise<string> {
  await check(root, options, true);
  await assertNoGitOperation(root);
  if (typeof reference !== 'string' || !reference.trim()) throw new DomainError('Invalid commit');
  const outcome = await adapter().changes.revert(root, { reference: reference.trim() }, callOptions(options));
  return outcome.output;
}

/** Moves HEAD, the index and optionally the working tree to a resolved commit. */
export async function resetTo(root: string, reference: string, mode: 'soft' | 'mixed' | 'hard', options: GitOperationOptions = {}): Promise<string> {
  await check(root, options, true);
  await assertNoGitOperation(root);
  if (typeof reference !== 'string' || !reference.trim()) throw new DomainError('Invalid commit');
  if (!['soft', 'mixed', 'hard'].includes(mode)) throw new DomainError('Invalid reset mode');
  const outcome = await adapter().changes.reset(root, { reference: reference.trim(), mode }, callOptions(options));
  return outcome.output;
}

const INTERNAL_COMMIT_SETTINGS = {
  forbiddenPatterns: [] as string[],
  commitPattern: '',
  includeDescription: true,
};

function internalCommitMessage(message: { title: string; body?: string }) {
  const title = typeof message?.title === 'string' ? message.title.replace(/[\r\n\0]+/g, ' ').trim() : '';
  if (!title) throw new DomainError('Commit message title is required');
  return {
    input: {
      title,
      body: typeof message.body === 'string' ? message.body.replace(/\0/g, '') : '',
      includeDescription: true,
      includeCoauthors: false,
      coauthors: [] as { name: string; email: string }[],
    },
    settings: INTERNAL_COMMIT_SETTINGS,
  };
}

/**
 * Stages every changed and untracked path and records one internal commit.
 * Used by iterative checkpoints and alternatives; hooks are skipped and project
 * message rules do not apply to internal bookkeeping commits.
 */
export async function commitAllChanges(
  root: string,
  message: { title: string; body?: string },
  options: GitOperationOptions = {},
): Promise<string> {
  await check(root, options, true);
  await assertNoGitOperation(root);
  const payload = internalCommitMessage(message);
  const changes = await changedFiles(root);
  const info = await repositoryInfo(root);
  if (!changes.length) {
    if (!info?.head) throw new DomainError('No changes to commit', 409);
    return info.head;
  }
  const paths = [...new Set(changes.flatMap(change => change.originalPath ? [change.originalPath, change.path] : [change.path]))];
  const outcome = await adapter().changes.commit(root, {
    ...payload,
    paths,
    skipHooks: true,
    allowForbidden: true,
  }, callOptions(options));
  return outcome.commit;
}

/**
 * Rewrites the history between `base` and HEAD into one commit with the given
 * message. Working files and the index stay untouched.
 */
export async function squashCommitsSince(
  root: string,
  base: string,
  message: { title: string; body?: string },
  options: GitOperationOptions = {},
): Promise<string> {
  await check(root, options, true);
  await assertNoGitOperation(root);
  if (typeof base !== 'string' || !/^[a-f0-9]{40,64}$/i.test(base)) throw new DomainError('Invalid base commit');
  const info = await repositoryInfo(root);
  if (!info?.head) throw new DomainError('Git repository has no commits');
  const payload = internalCommitMessage(message);
  const count = await adapter().repository.historyCount(root, { base, head: info.head }, callOptions(options));
  if (count <= 0) return info.head;
  if (count === 1) {
    const outcome = await adapter().changes.amend(root, { ...payload, paths: [], allowForbidden: true }, callOptions(options));
    return outcome.commit;
  }
  const outcome = await adapter().changes.squash(root, { ...payload, count, allowForbidden: true }, callOptions(options));
  return outcome.commit;
}

/** Continues the stopped merge, rebase, cherry-pick or revert after its conflicts are resolved. */
export async function continueGitOperationOutcome(root: string, options: GitOperationOptions = {}): Promise<{ output: string; conflict: boolean }> {
  await check(root, options, true);
  const outcome = await adapter().conflicts.continueOperation(root, callOptions(options));
  return { output: outcome.output, conflict: outcome.conflict };
}

export async function continueGitOperation(root: string, options: GitOperationOptions = {}): Promise<string> {
  return (await continueGitOperationOutcome(root, options)).output;
}

/** Aborts the stopped merge, rebase, cherry-pick or revert and restores the checkout. */
export async function abortGitOperation(root: string, options: GitOperationOptions = {}): Promise<string> {
  await check(root, options, true);
  await adapter().conflicts.abortOperation(root, callOptions(options));
  return '';
}

/**
 * Reassembles a reviewed plan in one native operation: the branch, HEAD,
 * snapshot and publication are checked under the checkout lock, then the reset,
 * staging and commits run without another writer in between. The outcome keeps
 * the commits Git actually made when a hook or a cancellation stops the plan.
 */
export async function applyCommitPlan(root: string, plan: CommitPlan, options: GitOperationOptions = {}): Promise<CommitPlanOutcome> {
  return adapter().changes.applyCommitPlan(root, plan, callOptions(options));
}

/** Reserved for finish reassembly: the workflow must provide its original HEAD. No HTTP route. */
export async function resetForReassembly(root: string, base: string, expectedHead: string, options: GitOperationOptions = {}): Promise<string> {
  await check(root, options, true);
  await assertNoGitOperation(root);
  const commit = /^[a-f0-9]{40,64}$/;
  if (!commit.test(base) || !commit.test(expectedHead)) throw new DomainError('Invalid commit');
  const status = await adapter().repository.status(root);
  if (status.head !== expectedHead) throw new GitOperationError('HEAD changed; reassembly is unavailable');
  if (!status.branch) throw new GitOperationError('HEAD changed; reassembly is unavailable');
  await adapter().changes.rollbackCommits(root, { branch: status.branch, expectedHead, base }, callOptions(options));
  return '';
}

export async function cloneRepository(url: string, destination: string, options: GitOperationOptions = {}): Promise<string> {
  await adapter().remotes.clone({ source: url, destination }, callOptions(options));
  return '';
}

// ---------------------------------------------------------------------------
// Worktrees

export async function listWorktrees(root: string, options: GitOperationOptions = {}): Promise<WorktreeInfo[]> {
  return adapter().worktrees.list(root, callOptions(options));
}

export async function createWorktree(root: string, request: CreateWorktree, options: GitOperationOptions = {}): Promise<WorktreeInfo> {
  return adapter().worktrees.create(root, request, callOptions(options));
}

export async function inspectWorktreeRemoval(root: string, query: { path: string; fallbackBase: string | null }, options: GitOperationOptions = {}) {
  return adapter().worktrees.inspectRemoval(root, query, callOptions(options));
}

export async function removeWorktree(root: string, request: { path: string; discardChanges: boolean }, options: GitOperationOptions = {}): Promise<void> {
  return adapter().worktrees.remove(root, request, callOptions(options));
}

export async function pruneWorktrees(root: string, options: GitOperationOptions = {}): Promise<void> {
  return adapter().worktrees.prune(root, callOptions(options));
}

export type { DiffOptions, GitBranch, GitChange, GitOperationState, LineStat, RepositoryInfo } from '@contracts';
export type { AmendRequest, CommitPlan, CommitPlanOutcome, CommitPlanStop, InternalRefAction, PlannedCommit, ResetMode, RollbackCommits, RefInfo, SquashRequest, WorktreeInfo } from './adapter';
