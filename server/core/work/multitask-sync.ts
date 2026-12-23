import fs from 'node:fs';
import path from 'node:path';
import { DomainError } from '../../models/domain-error';
import type { MultitaskRepo, MultitaskRepoApprovalStatus, Project, UpstreamDelta, Workspace } from '../../models';
import {
  diffFile,
  repositoryInfo,
  snapshot,
  treeChanges,
} from '../../infrastructure/git/operations';
import * as records from '../../infrastructure/db/repositories/work/index';
import { listSessions, runAgentWork, waitForAgentTurn } from '../agents';
import { captureUpstreamSnapshots } from '../execution';
import { activeFinish } from '../git';
import { getProject } from '../projects';
import { broadcast } from '../shared';
import {
  getMultitaskRepoByChildTask,
  getTask,
  listMultitaskRepoRecords,
  listRepoSnapshots,
  updateMultitaskRepo,
  upsertRepoSnapshot,
  type MultitaskRepoRecord,
} from '../tasks';
import {
  activeWorkspace,
  applyRepoLinksForTarget,
  listActiveWorkspaces,
  resolveUpstreamRepos,
} from '../workspaces';
import { taskChat } from './task-chat';

export interface ApproveMultitaskRepoInput {
  approved: boolean;
  force?: boolean;
}

export interface SyncMultitaskRepoInput {
  mode: 'update' | 'ignore';
  agent_id?: string;
  model?: string;
  reasoning_effort?: string;
}

export interface SyncMultitaskRepoResult {
  repo: MultitaskRepo;
  session_id?: string;
}

interface RefreshOptions {
  forceBroadcast?: boolean;
}

interface CurrentSnapshotState {
  upstream: MultitaskRepoRecord;
  project: Project;
  workspace: Workspace;
  tree_hash: string;
  head_sha: string;
}

interface RepoEvaluation {
  record: MultitaskRepoRecord;
  stale: boolean;
  stale_reason: string | null;
  deltas: UpstreamDelta[];
  signature: string;
}

const parentLocks = new Map<string, Promise<unknown>>();
const staleSignatures = new Map<string, string>();

function withParentLock<T>(parentTaskId: string, action: () => Promise<T>): Promise<T> {
  const previous = parentLocks.get(parentTaskId) ?? Promise.resolve();
  const run = previous.catch(() => {}).then(action);
  parentLocks.set(parentTaskId, run);
  return run.finally(() => {
    if (parentLocks.get(parentTaskId) === run) parentLocks.delete(parentTaskId);
  });
}

function requireRepo(parentTaskId: string, childTaskId: string): MultitaskRepoRecord {
  const record = getMultitaskRepoByChildTask(childTaskId);
  if (!record || record.parent_task_id !== parentTaskId) {
    throw new DomainError('Multitask repository not found', 404);
  }
  return record;
}

function canonicalPath(value: string): string {
  try { return fs.realpathSync(value); }
  catch { return path.resolve(value); }
}

function samePath(a: string, b: string): boolean {
  const left = canonicalPath(a);
  const right = canonicalPath(b);
  return process.platform === 'win32' ? left.toLowerCase() === right.toLowerCase() : left === right;
}

async function readUpstreamState(
  upstream: MultitaskRepoRecord,
  strict: boolean,
): Promise<CurrentSnapshotState> {
  const project = getProject(upstream.project_id);
  const workspace = activeWorkspace(upstream.child_task_id);
  if (!project || !workspace || workspace.status === 'removed') {
    if (strict) throw new DomainError('Upstream workspace is unavailable', 409);
    throw new Error('upstream workspace is unavailable');
  }
  const [treeHash, info] = await Promise.all([snapshot(workspace.path), repositoryInfo(workspace.path)]);
  if (!treeHash || !info) {
    if (strict) throw new DomainError('Upstream repository is unavailable', 409);
    throw new Error('upstream repository is unavailable');
  }
  return { upstream, project, workspace, tree_hash: treeHash, head_sha: info.head ?? '' };
}

async function readCurrentUpstreamStates(record: MultitaskRepoRecord, strict: boolean): Promise<CurrentSnapshotState[]> {
  const states: CurrentSnapshotState[] = [];
  for (const upstream of resolveUpstreamRepos(record.parent_task_id, record.child_task_id)) {
    try {
      states.push(await readUpstreamState(upstream, strict));
    } catch (error) {
      if (strict) throw error;
    }
  }
  return states;
}

async function computeDelta(state: CurrentSnapshotState, saved: { tree_hash: string }, treeHash: string): Promise<UpstreamDelta> {
  const files: string[] = [];
  const statLines: string[] = [];
  const diffs: string[] = [];
  if (saved.tree_hash !== treeHash) {
    try {
      const { changes, stats } = await treeChanges(state.workspace.path, saved.tree_hash, treeHash);
      for (const change of changes) {
        files.push(change.path);
        const stat = stats[change.path] ?? (change.originalPath ? stats[change.originalPath] : undefined);
        statLines.push(stat?.binary
          ? `${change.path} | binary`
          : `${change.path} | +${stat?.added ?? 0} -${stat?.deleted ?? 0}`);
        const diff = await diffFile(state.workspace.path, change.path, {
          base: saved.tree_hash,
          end: treeHash,
          originalPath: change.originalPath,
        });
        if (diff) diffs.push(diff);
      }
    } catch {
      // A diff failure must not hide the stale state; files/stat/diff stay empty.
    }
  }
  return {
    upstream_task_id: state.upstream.child_task_id,
    upstream_project_id: state.upstream.project_id,
    upstream_key: state.project.key?.trim() || state.project.name,
    files: [...new Set(files)],
    stat: statLines.join('\n'),
    diff: diffs.join('\n'),
  };
}

async function evaluateRepo(record: MultitaskRepoRecord): Promise<RepoEvaluation> {
  const saved = new Map(listRepoSnapshots(record.id).map(item => [item.upstream_task_id, item]));
  const upstreamRepos = resolveUpstreamRepos(record.parent_task_id, record.child_task_id);
  const states: CurrentSnapshotState[] = [];
  const unavailable: { upstream: MultitaskRepoRecord; reason: string }[] = [];
  for (const upstream of upstreamRepos) {
    try {
      states.push(await readUpstreamState(upstream, false));
    } catch (error) {
      unavailable.push({ upstream, reason: error instanceof Error ? error.message : String(error) });
    }
  }
  const deltas: UpstreamDelta[] = [];
  const signature: string[] = [];
  for (const state of states) {
    const old = saved.get(state.upstream.child_task_id);
    if (!old) continue;
    if (old.tree_hash === state.tree_hash && old.head_sha === state.head_sha) continue;
    deltas.push(await computeDelta(state, old, state.tree_hash));
    signature.push(`${state.upstream.child_task_id}:${state.tree_hash}:${state.head_sha}`);
  }
  for (const item of unavailable) {
    const project = getProject(item.upstream.project_id);
    signature.push(`${item.upstream.child_task_id}:unavailable:${project?.key?.trim() || project?.name || item.upstream.project_id}`);
  }
  const lockedUnavailable = record.stale ? unavailable : [];
  const stale = deltas.length > 0 || lockedUnavailable.length > 0;
  let stale_reason: string | null = null;
  if (deltas.length) {
    stale_reason = 'Upstream изменён: ' + deltas.map(delta => '@' + delta.upstream_key).join(', ');
  } else if (stale) {
    stale_reason = record.stale_reason;
    if (!stale_reason) {
      const keys = lockedUnavailable.map(item => {
        const project = getProject(item.upstream.project_id);
        return '@' + (project?.key?.trim() || project?.name || item.upstream.project_id);
      });
      stale_reason = 'Не удалось проверить upstream: ' + keys.join(', ');
    }
  }
  return { record, stale, stale_reason, deltas, signature: signature.join('|') };
}

function approvalStatus(record: MultitaskRepoRecord, task: { closed_at?: string | null; status?: string }, workspace: Workspace | null): MultitaskRepoApprovalStatus {
  if (task.closed_at || task.status === 'done' || workspace?.status === 'removed') return 'closed';
  if (record.stale) return 'stale';
  return record.approved ? 'approved' : 'pending';
}

function buildRepos(parentTaskId: string, evaluations: RepoEvaluation[]): MultitaskRepo[] {
  const repos: MultitaskRepo[] = [];
  for (const evaluation of evaluations) {
    const record = evaluation.record;
    const child_task = getTask(record.child_task_id);
    if (!child_task) continue;
    const workspace = activeWorkspace(record.child_task_id);
    const approved = record.stale ? false : record.approved;
    const approved_at = record.stale ? null : record.approved_at;
    repos.push({
      id: record.id,
      parent_task_id: record.parent_task_id,
      child_task_id: record.child_task_id,
      project_id: record.project_id,
      stage_order: record.stage_order,
      position: record.position,
      approved,
      approved_at,
      stale: record.stale,
      stale_reason: record.stale_reason,
      status: approvalStatus(record, child_task, workspace),
      child_task,
      workspace,
      upstream_deltas: evaluation.deltas,
    });
  }
  return repos;
}

function broadcastRepos(parentTaskId: string, evaluations: RepoEvaluation[]): void {
  const parent = getTask(parentTaskId);
  if (!parent) return;
  broadcast({
    type: 'multitask:repos_updated',
    projectId: parent.project_id,
    taskId: parentTaskId,
    repos: buildRepos(parentTaskId, evaluations),
  });
}

async function refreshLocked(parentTaskId: string, options: RefreshOptions = {}): Promise<RepoEvaluation[]> {
  const recordsList = listMultitaskRepoRecords(parentTaskId);
  const evaluations: RepoEvaluation[] = [];
  let changed = false;
  for (const record of recordsList) {
    const evaluation = await evaluateRepo(record);
    const previousSignature = staleSignatures.get(record.id);
    staleSignatures.set(record.id, evaluation.signature);
    const resetApproval = evaluation.stale && record.approved;
    const stateChanged = record.stale !== evaluation.stale
      || record.stale_reason !== evaluation.stale_reason
      || resetApproval;
    let updated = record;
    if (stateChanged) {
      updated = updateMultitaskRepo(record.id, {
        stale: evaluation.stale,
        stale_reason: evaluation.stale_reason,
        ...(resetApproval ? { approved: false, approved_at: null } : {}),
      }) ?? record;
      changed = true;
    }
    if (previousSignature !== undefined && previousSignature !== evaluation.signature && evaluation.stale) changed = true;
    evaluations.push({ ...evaluation, record: updated });
  }
  if (recordsList.length && (changed || options.forceBroadcast)) broadcastRepos(parentTaskId, evaluations);
  return evaluations;
}

/** Recomputes stale/upstream deltas for every child repository of a multitask. */
export async function refreshMultitaskRepoStale(parentTaskId: string, options: RefreshOptions = {}): Promise<MultitaskRepo[]> {
  return withParentLock(parentTaskId, async () => {
    const evaluations = await refreshLocked(parentTaskId, options);
    return buildRepos(parentTaskId, evaluations);
  });
}

/** Recomputes stale state for repositories whose upstream is the given child task. */
export async function recomputeStaleForUpstream(upstreamChildTaskId: string): Promise<void> {
  const record = getMultitaskRepoByChildTask(upstreamChildTaskId);
  if (!record) return;
  await refreshMultitaskRepoStale(record.parent_task_id);
}

/** Watches of files/Git callbacks arrive with a workspace root; only multitask child workspaces matter. */
export async function onWorkspaceRootChanged(root: string): Promise<void> {
  if (typeof root !== 'string' || !root.trim()) return;
  const workspace = listActiveWorkspaces().find(item => samePath(item.path, root));
  if (!workspace) return;
  const task = getTask(workspace.task_id);
  if (!task?.parent_task_id || !getMultitaskRepoByChildTask(task.id)) return;
  await recomputeStaleForUpstream(task.id);
}

/** Builds the API view of the multitask repositories with a control stale check. */
export async function listMultitaskRepos(parentTaskId: string): Promise<MultitaskRepo[]> {
  if (!getTask(parentTaskId)) throw new DomainError('Task not found', 404);
  return refreshMultitaskRepoStale(parentTaskId);
}

function openRemarksCount(childTaskId: string): number {
  const row = records.multitaskOpenCodeReviewItem(childTaskId) as { n?: number } | undefined;
  return Number(row?.n ?? 0);
}

/** Approves or revokes approval of a child repository after a control stale/remarks check. */
export async function approveMultitaskRepo(
  parentTaskId: string,
  childTaskId: string,
  input: ApproveMultitaskRepoInput,
): Promise<MultitaskRepo> {
  if (!input || typeof input !== 'object' || Array.isArray(input)
    || typeof input.approved !== 'boolean'
    || (input.force !== undefined && typeof input.force !== 'boolean')) {
    throw new DomainError('Invalid approval input', 400);
  }
  return withParentLock(parentTaskId, async () => {
    let record = requireRepo(parentTaskId, childTaskId);
    const evaluations = await refreshLocked(parentTaskId);
    record = evaluations.find(item => item.record.child_task_id === childTaskId)?.record ?? requireRepo(parentTaskId, childTaskId);
    if (input.approved) {
      if (record.stale) throw new DomainError('Upstream изменён: сначала актуализируйте репозиторий', 409);
      if (openRemarksCount(childTaskId) > 0 && input.force !== true) {
        throw new DomainError('В репозитории есть открытые замечания; подтвердите одобрение', 409);
      }
      record = updateMultitaskRepo(record.id, {
        approved: true,
        approved_at: new Date().toISOString(),
        stale: false,
        stale_reason: null,
      }) ?? record;
    } else {
      record = updateMultitaskRepo(record.id, { approved: false, approved_at: null }) ?? record;
    }
    const updatedEvaluations = evaluations.map(item => item.record.id === record.id
      ? { ...item, record, stale: record.stale, stale_reason: record.stale_reason }
      : item);
    broadcastRepos(parentTaskId, updatedEvaluations);
    const repos = buildRepos(parentTaskId, updatedEvaluations);
    const repo = repos.find(item => item.child_task_id === childTaskId);
    if (!repo) throw new DomainError('Multitask repository not found', 404);
    return repo;
  });
}

function assertSyncIdle(record: MultitaskRepoRecord, projectId: string, workspace: Workspace): void {
  const active = listSessions(projectId).filter(session =>
    (session.task_id === record.child_task_id || session.metadata.workspace_id === workspace.id)
    && ['starting', 'thinking', 'waiting'].includes(session.status));
  if (active.length) throw new DomainError('Агент ещё работает: дождитесь конца хода', 409);
  if (activeFinish(projectId, workspace.id)) throw new DomainError('Сначала завершите или отмените Завершение', 409);
}

function buildSyncPrompt(deltas: UpstreamDelta[]): string {
  const lines = [
    'Upstream repositories changed. Update this repository to match the new upstream state.',
    'The repository links (copy_files and before_start) have already been applied to this worktree.',
    '',
  ];
  if (!deltas.length) {
    lines.push('No upstream delta was recorded against the saved baseline.', 'Inspect the worktree and upstream changes before updating this repository.');
  } else {
    for (const delta of deltas) {
      lines.push(`## Upstream @${delta.upstream_key}`);
      lines.push('Changed files:');
      if (delta.files.length) for (const file of delta.files) lines.push(`- ${file}`);
      else lines.push('- (no file content changes)');
      if (delta.stat) lines.push('', 'Stat:', delta.stat);
      if (delta.diff) lines.push('', 'Diff:', '```diff', delta.diff.trimEnd(), '```');
      lines.push('');
    }
    lines.push('Review the deltas and update this repository accordingly. Do not change upstream worktrees.');
  }
  return lines.join('\n');
}

/**
 * Manual synchronization of a stale repository:
 * `ignore` accepts the current upstream state as the new baseline without an agent;
 * `update` reapplies links, sends the delta to the task chat and stores the snapshot captured before the turn.
 */
export async function syncMultitaskRepo(
  parentTaskId: string,
  childTaskId: string,
  input: SyncMultitaskRepoInput,
): Promise<SyncMultitaskRepoResult> {
  if (!input || typeof input !== 'object' || Array.isArray(input)
    || !['update', 'ignore'].includes(input.mode)) {
    throw new DomainError('Invalid sync mode', 400);
  }
  for (const field of ['agent_id', 'model', 'reasoning_effort'] as const) {
    if (input[field] !== undefined && typeof input[field] !== 'string') {
      throw new DomainError(`Invalid ${field}`, 400);
    }
  }
  const initial = requireRepo(parentTaskId, childTaskId);
  const project = getProject(initial.project_id);
  if (!project) throw new DomainError('Project not found', 404);
  const workspace = activeWorkspace(childTaskId);
  if (!workspace || workspace.status === 'removed') throw new DomainError('Workspace is unavailable', 409);

  if (input.mode === 'ignore') {
    return withParentLock(parentTaskId, async () => {
      await captureUpstreamSnapshots(childTaskId);
      updateMultitaskRepo(initial.id, { stale: false, stale_reason: null });
      const evaluations = await refreshLocked(parentTaskId, { forceBroadcast: true });
      const repos = buildRepos(parentTaskId, evaluations);
      const repo = repos.find(item => item.child_task_id === childTaskId);
      if (!repo) throw new DomainError('Multitask repository not found', 404);
      return { repo };
    });
  }

  assertSyncIdle(initial, project.id, workspace);
  const oldSnapshots = new Map(listRepoSnapshots(initial.id).map(item => [item.upstream_task_id, item]));
  const capturedStates = await readCurrentUpstreamStates(initial, true);
  const capturedSnapshots = capturedStates.map(state => ({
    upstream_task_id: state.upstream.child_task_id,
    tree_hash: state.tree_hash,
    head_sha: state.head_sha,
  }));
  const upstreamDeltas: UpstreamDelta[] = [];
  for (const state of capturedStates) {
    const old = oldSnapshots.get(state.upstream.child_task_id);
    if (!old) continue;
    if (old.tree_hash === state.tree_hash && old.head_sha === state.head_sha) continue;
    upstreamDeltas.push(await computeDelta(state, old, state.tree_hash));
  }
  const links = await applyRepoLinksForTarget(childTaskId);
  if (!links.ok) {
    const detail = [links.error, links.log].filter(Boolean).join('\n').trim() || 'Не удалось применить связки';
    throw new DomainError(detail, 409);
  }
  const chat = await taskChat(childTaskId, input.agent_id, {
    model: input.model,
    reasoningEffort: input.reasoning_effort,
  });
  const turn = waitForAgentTurn(chat.id, 10 * 60_000);
  try {
    await runAgentWork(chat.id, [{ type: 'text', text: buildSyncPrompt(upstreamDeltas) }]);
    await turn.result;
  } finally {
    turn.dispose();
  }
  const repos = await withParentLock(parentTaskId, async () => {
    for (const captured of capturedSnapshots) {
      upsertRepoSnapshot({ multitask_repo_id: initial.id, ...captured });
    }
    const evaluations = await refreshLocked(parentTaskId, { forceBroadcast: true });
    return buildRepos(parentTaskId, evaluations);
  });
  const repo = repos.find(item => item.child_task_id === childTaskId);
  if (!repo) throw new DomainError('Multitask repository not found', 404);
  return { repo, session_id: chat.id };
}
