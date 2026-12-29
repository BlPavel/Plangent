/**
 * Iterative checkpoint storage on top of the native Git adapter.
 *
 * Every write runs under the server-side Git queue (`serializeGit`); agents
 * never receive Git write tools for this workflow. Internal checkpoints are
 * ordinary commits on the task branch, while viable alternatives live behind
 * hidden `refs/plangent/iterative/<taskId>/alt-<N>` refs until cleanup.
 */
import { DomainError } from '../../../models/domain-error';
import {
  changedFiles,
  commitAllChanges,
  diffFile,
  discard,
  mapConcurrent,
  repositoryInfo,
  resetTo,
  serializeGit,
  squashCommitsSince,
  treeChanges,
  updateInternalRef,
} from '../../../infrastructure/git/operations';

const COMMIT_SHA = /^[a-f0-9]{7,64}$/i;
const SAFE_SEGMENT = /^[A-Za-z0-9_][A-Za-z0-9._-]*$/;
const REF_PREFIX = 'refs/plangent/iterative/';

export interface AlternativeDiffFile {
  path: string;
  additions: number;
  deletions: number;
  patch: string;
}

export interface AlternativeBestContext {
  iterationNumber: number;
  altRef?: string | null;
}

export interface AlternativeSwitchResult {
  newHeadSha: string;
  preservedRef?: string;
}

export interface CheckpointManager {
  createCheckpoint(repoPath: string, iterationNumber: number, summary: string): Promise<string>;
  revertToCheckpoint(repoPath: string, targetSha: string): Promise<void>;
  saveAlternative(repoPath: string, taskId: string, iterationNumber: number, summary: string): Promise<{ sha: string; ref: string }>;
  diffAlternative(repoPath: string, baseCommit: string, altRef: string): Promise<AlternativeDiffFile[]>;
  switchToAlternative(repoPath: string, taskId: string, targetRef: string, currentBest?: AlternativeBestContext): Promise<AlternativeSwitchResult>;
  squashAndCleanup(repoPath: string, taskId: string, baseCommit: string, message: string): Promise<string>;
  cleanupRefs(repoPath: string, taskId: string): Promise<void>;
}

function assertRepoPath(repoPath: string): string {
  if (typeof repoPath !== 'string' || !repoPath.trim()) throw new DomainError('Invalid repository path');
  return repoPath;
}

function assertCommitSha(value: string, label = 'commit'): string {
  if (typeof value !== 'string' || !COMMIT_SHA.test(value)) throw new DomainError('Invalid ' + label);
  return value;
}

function assertIterationNumber(value: number): number {
  if (typeof value !== 'number' || !Number.isInteger(value) || value < 1) throw new DomainError('Invalid iteration number');
  return value;
}

function assertTaskId(taskId: string): string {
  if (typeof taskId !== 'string' || !taskId || taskId.length > 128 || !SAFE_SEGMENT.test(taskId) || taskId.includes('..'))
    throw new DomainError('Invalid task id');
  return taskId;
}

function taskRefPrefix(taskId: string): string {
  return `${REF_PREFIX}${taskId}/`;
}

function alternativeRef(taskId: string, iterationNumber: number): string {
  return `${taskRefPrefix(taskId)}alt-${iterationNumber}`;
}

function assertInternalRef(ref: string, taskId?: string): string {
  if (typeof ref !== 'string' || !ref.startsWith(taskId ? taskRefPrefix(taskId) : REF_PREFIX)
    || ref.includes('..') || /[\x00-\x1f\x7f\s~^:?*[\]\\]/.test(ref) || ref.split('/').some(part => !part))
    throw new DomainError('Invalid iterative ref');
  return ref;
}

function normalizeBody(summary: string): string {
  return typeof summary === 'string' ? summary.replace(/\0/g, '').trim() : '';
}

function parseCommitMessage(message: string): { title: string; body: string } {
  if (typeof message !== 'string') throw new DomainError('Commit message is required');
  const normalized = message.replace(/\0/g, '').replace(/\r\n?/g, '\n').trim();
  if (!normalized) throw new DomainError('Commit message is required');
  const [first, ...rest] = normalized.split('\n');
  const title = first.trim();
  if (!title) throw new DomainError('Commit message title is required');
  return { title, body: rest.join('\n').trim() };
}

/** Commits all worktree changes into an internal checkpoint of the stack. */
export async function createCheckpoint(repoPath: string, iterationNumber: number, summary: string): Promise<string> {
  const root = assertRepoPath(repoPath);
  const number = assertIterationNumber(iterationNumber);
  return serializeGit(root, () => commitAllChanges(root, {
    title: `plangent: iteration ${number} checkpoint`,
    body: normalizeBody(summary),
  }));
}

/** Hard-resets branch, index and worktree, then removes remaining untracked files. */
export async function revertToCheckpoint(repoPath: string, targetSha: string): Promise<void> {
  const root = assertRepoPath(repoPath);
  const target = assertCommitSha(targetSha, 'checkpoint');
  await serializeGit(root, async () => {
    await resetTo(root, target, 'hard');
    const remaining = await changedFiles(root);
    if (remaining.length) await discard(root, [...new Set(remaining.flatMap(change => change.originalPath ? [change.originalPath, change.path] : [change.path]))]);
  });
}

/** Commits the current tree and protects it under an internal alternative ref. */
export async function saveAlternative(
  repoPath: string,
  taskId: string,
  iterationNumber: number,
  summary: string,
): Promise<{ sha: string; ref: string }> {
  const root = assertRepoPath(repoPath);
  const task = assertTaskId(taskId);
  const number = assertIterationNumber(iterationNumber);
  const ref = alternativeRef(task, number);
  return serializeGit(root, async () => {
    const sha = await commitAllChanges(root, {
      title: `plangent: alternative iteration ${number}`,
      body: normalizeBody(summary),
    });
    await updateInternalRef(root, { update: { name: ref, target: sha } });
    return { sha, ref };
  });
}

/** Per-file patches between the task base and a saved alternative ref. */
export async function diffAlternative(repoPath: string, baseCommit: string, altRef: string): Promise<AlternativeDiffFile[]> {
  const root = assertRepoPath(repoPath);
  const base = assertCommitSha(baseCommit, 'base commit');
  const ref = assertInternalRef(altRef);
  const { changes, stats } = await treeChanges(root, base, ref);
  return mapConcurrent(changes, 4, async change => {
    const patch = await diffFile(root, change.path, {
      base,
      end: ref,
      ...(change.originalPath ? { originalPath: change.originalPath } : {}),
    });
    const stat = stats[change.path];
    return {
      path: change.path,
      additions: stat ? (stat.binary ? 0 : stat.added) : 0,
      deletions: stat ? (stat.binary ? 0 : stat.deleted) : 0,
      patch,
    };
  });
}

/**
 * Switches the task branch to an alternative snapshot under one lock. The
 * previous head is preserved as an alt ref when it is not saved yet; a dirty
 * worktree is refused with 409 before anything changes.
 */
export async function switchToAlternative(
  repoPath: string,
  taskId: string,
  targetRef: string,
  currentBest?: AlternativeBestContext,
): Promise<AlternativeSwitchResult> {
  const root = assertRepoPath(repoPath);
  const task = assertTaskId(taskId);
  const target = assertInternalRef(targetRef, task);
  if (currentBest !== undefined && currentBest !== null) assertIterationNumber(currentBest.iterationNumber);
  return serializeGit(root, async () => {
    if ((await changedFiles(root)).length) throw new DomainError('Рабочее дерево содержит незакоммиченные изменения', 409);
    let preservedRef: string | undefined;
    if (currentBest && !currentBest.altRef) {
      const info = await repositoryInfo(root);
      if (!info?.head) throw new DomainError('Git repository has no commits', 409);
      preservedRef = alternativeRef(task, currentBest.iterationNumber);
      await updateInternalRef(root, { update: { name: preservedRef, target: info.head } });
    }
    await resetTo(root, target, 'hard');
    const head = (await repositoryInfo(root))?.head;
    if (!head) throw new DomainError('Git repository has no commits', 409);
    return preservedRef ? { newHeadSha: head, preservedRef } : { newHeadSha: head };
  });
}

/** Squashes all checkpoints since the task base into one commit and drops alt refs. */
export async function squashAndCleanup(
  repoPath: string,
  taskId: string,
  baseCommit: string,
  message: string,
): Promise<string> {
  const root = assertRepoPath(repoPath);
  const task = assertTaskId(taskId);
  const base = assertCommitSha(baseCommit, 'base commit');
  const parsed = parseCommitMessage(message);
  return serializeGit(root, async () => {
    const sha = await squashCommitsSince(root, base, parsed);
    await updateInternalRef(root, { deletePrefix: { prefix: taskRefPrefix(task) } });
    return sha;
  });
}

/** Removes every temporary alternative ref of the task. */
export async function cleanupRefs(repoPath: string, taskId: string): Promise<void> {
  const root = assertRepoPath(repoPath);
  const task = assertTaskId(taskId);
  await serializeGit(root, async () => {
    await updateInternalRef(root, { deletePrefix: { prefix: taskRefPrefix(task) } });
  });
}

export const CheckpointManager: CheckpointManager = {
  createCheckpoint,
  revertToCheckpoint,
  saveAlternative,
  diffAlternative,
  switchToAlternative,
  squashAndCleanup,
  cleanupRefs,
};
