import fs from 'node:fs/promises';
import path from 'node:path';
import { unwatchRoot } from '../files';
import { closeSession, listSessions } from '../agents';
import { getProject } from '../projects';
import { getTask } from '../tasks';
import type { Workspace } from '../../models';
import { DomainError } from '../../models/domain-error';
import {
  serializeGit, fetchRepository, GitOperationError, type GitOperationOptions,
  localBranchHead, branches, listWorktrees, createWorktree, inspectWorktreeRemoval, removeWorktree, pruneWorktrees,
} from '../../infrastructure/git/operations';
import { activeWorkspace, getWorkspace, insertWorkspace, isManagedWorkspacePath, listWorkspaces, updateWorkspace, workspaceFolder } from './store';
import { openWorkspace, prepareWorkspace } from './prepare';
import { allocatePortSlot } from './ports';
import { moduleDependencies } from './dependencies';
export * from './roots';
export * from './store';
export * from './links';
export { prepareWorkspace } from './prepare';
export { workspaceEnv, PORT_STEP } from './ports';

function context(taskId: string) {
  const task = getTask(taskId), project = task && getProject(task.project_id);
  if (!task || !project || project.kind !== 'project') throw new DomainError('Workspaces require an ordinary project', 409);
  return { task, project };
}
async function validBranch(_root: string, branch: string) {
  // The Git module validates the exact name before creating a ref or a checkout.
  if (!branch || branch.startsWith('-') || /[\r\n\0]/.test(branch)) throw new DomainError('Invalid branch');
}
export interface CreateWorkspaceInput { branch: string; base: string; portSlot?: number; mode?: 'new' | 'existing' }
export interface CreateWorkspaceOptions extends GitOperationOptions { mode?: 'new' | 'existing' }
export interface CreateReadonlyWorkspaceOptions { baseRef: string }
export async function createWorkspace(taskId: string, input: CreateWorkspaceInput, options: CreateWorkspaceOptions = {}) {
  const { task, project } = context(taskId), root = project.repo_path;
  const mode = input.mode ?? options.mode;
  if (mode !== undefined && mode !== 'new' && mode !== 'existing') throw new DomainError('Invalid workspace mode');
  return serializeGit(root, async () => {
    await validBranch(root, input.branch);
    await validBranch(root, input.base.replace(/^origin\//, ''));
    if (activeWorkspace(taskId)) throw new DomainError('Task already has an active workspace', 409);
    const owner = listWorkspaces(project.id).find(w => w.branch === input.branch);
    if (owner) throw new DomainError('Ветка уже в работе у ' + (getTask(owner.task_id)?.key ?? owner.task_id), 409);
    const occupied = await listWorktrees(root, options);
    if (occupied.some(worktree => worktree.branch === input.branch) || occupied.some(worktree => worktree.reference === 'refs/heads/' + input.branch)) throw new DomainError('Ветка уже используется в другом рабочем месте', 409);
    const destination = workspaceFolder(project, task.key);
    if (await fs.lstat(destination).then(() => true, () => false)) throw new DomainError('Workspace folder already exists', 409);
    if (mode) {
      // Explicit modes validate the selected branch before creating a workspace record.
      await fetchRepository(root, options);
      const existing = await localBranchHead(root, input.branch);
      const refs = await branches(root);
      const remoteOnly = !existing && refs.some(branch => branch.remote && branch.name === 'origin/' + input.branch);
      if (mode === 'new' && (existing || remoteOnly)) throw new DomainError('Ветка уже существует: ' + input.branch, 409);
      if (mode === 'existing' && !existing && !remoteOnly) throw new DomainError('Ветка не найдена: ' + input.branch, 409);
    }
    const port_slot = await allocatePortSlot(project.id, input.portSlot);
    const workspace = insertWorkspace({ project_id: project.id, task_id: taskId, branch: input.branch, base_branch: input.base, path: destination, port_slot });
    try {
      // Record preparation before the network request so a failed fetch remains visible and retryable.
      if (!mode) await fetchRepository(root, options);
      const existing = await localBranchHead(root, input.branch);
      const refs = await branches(root);
      // A branch that exists only in origin (pushed from elsewhere) is checked out as its local tracking copy.
      const remoteOnly = !existing && refs.some(branch => branch.remote && branch.name === 'origin/' + input.branch);
      await fs.mkdir(path.dirname(destination), { recursive: true });
      await createWorktree(root, {
        destination,
        source: existing ? { existing: { branch: input.branch } }
          : remoteOnly ? { tracking: { reference: 'origin/' + input.branch } }
          : { new: { branch: input.branch, base: input.base } },
      }, options);
      options.signal?.throwIfAborted();
      return openWorkspace(workspace.id);
    } catch (error) {
      const detail = error instanceof GitOperationError ? error.output.trim() : '';
      updateWorkspace(workspace.id, { status: 'failed', error: String(error) + (detail ? '\n' + detail : '') });
      throw error;
    }
  });
}

/**
 * Creates a lightweight detached worktree for read-only work: no task branch,
 * no port slot and no heavy preparation. Git access stays serialized with
 * ordinary workspaces.
 */
export async function createReadonlyWorkspace(taskId: string, input: CreateReadonlyWorkspaceOptions, options: GitOperationOptions = {}): Promise<Workspace> {
  const { task, project } = context(taskId), root = project.repo_path;
  const baseRef = typeof input?.baseRef === 'string' ? input.baseRef.trim() : '';
  if (!baseRef || baseRef.startsWith('-') || baseRef.includes('..') || /[\r\n\0]/.test(baseRef))
    throw new DomainError('Invalid base ref');
  return serializeGit(root, async () => {
    if (activeWorkspace(taskId)) throw new DomainError('Task already has an active workspace', 409);
    const destination = workspaceFolder(project, task.key);
    if (await fs.lstat(destination).then(() => true, () => false)) throw new DomainError('Workspace folder already exists', 409);
    const workspace = insertWorkspace({
      project_id: project.id, task_id: taskId, branch: '', base_branch: baseRef, path: destination, port_slot: 0, mode: 'readonly',
    });
    try {
      await fs.mkdir(path.dirname(destination), { recursive: true });
      await createWorktree(root, { destination, source: { detached: { reference: baseRef } } }, options);
      options.signal?.throwIfAborted();
      return updateWorkspace(workspace.id, { status: 'ready', error: '', setup_log: '', setup_done: 1 });
    } catch (error) {
      const detail = error instanceof GitOperationError ? error.output.trim() : '';
      updateWorkspace(workspace.id, { status: 'failed', error: String(error) + (detail ? '\n' + detail : '') });
      throw error;
    }
  });
}

const setups = new Map<string, Promise<Workspace>>();
/**
 * Prepares the task's workspace once, when its work really starts: later calls (or concurrent ones) find it set up.
 * The folder stays usable meanwhile; callers that need the result (commands) await it, the rest start it and go on.
 */
export async function ensureWorkspaceSetup(taskId: string, options: { signal?: AbortSignal } = {}): Promise<void> {
  const workspace = activeWorkspace(taskId);
  if (!workspace || workspace.setup_done) return;
  // A readonly workspace is a lightweight checkout without dependencies or a setup command.
  if (workspace.mode === 'readonly') {
    updateWorkspace(workspace.id, { setup_done: 1 });
    return;
  }
  if (workspace.status !== 'ready') throw new DomainError(workspace.error || 'Workspace is not ready', 409);
  let running = setups.get(workspace.id);
  if (!running) {
    running = prepareWorkspace(workspace.id, { signal: options.signal, background: true }).finally(() => setups.delete(workspace.id));
    setups.set(workspace.id, running);
  }
  const result = await running;
  if (!result.setup_done) throw new DomainError('Подготовка рабочего места не удалась: ' + result.error, 409);
}

export interface WorkspaceRemovalBlockers { files: string[]; commits: string[] }
export class WorkspaceRemovalError extends DomainError {
  constructor(public blockers: WorkspaceRemovalBlockers) { super('Рабочее место содержит незакоммиченные изменения', 409); }
}
/**
 * A removal that failed half-way (a process held the folder) leaves files without their worktree: git already dropped its record.
 * Git commands must not run there, they would find the enclosing repository instead.
 */
async function isWorktree(folder: string): Promise<boolean> {
  const link = await fs.readFile(path.join(folder, '.git'), 'utf8').catch(() => '');
  const gitDir = /^gitdir:\s*(.+)$/m.exec(link)?.[1]?.trim();
  return !!gitDir && await fs.stat(path.resolve(folder, gitDir)).then(() => true, () => false);
}
async function removeLeftovers(folder: string): Promise<void> {
  try {
    await fs.rm(folder, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
  } catch (error) {
    throw new DomainError('Не удалось удалить папку рабочего места: её держит другая программа (терминал, редактор, запущенный сервер). '
      + 'Закройте её и повторите.\n' + folder + '\n' + String(error), 409);
  }
}
/** Uncommitted work is changed tracked files and new files git would commit; git-ignored ones (copied `.env`, dependencies, builds) go with the folder. */
export async function removalBlockers(id: string): Promise<WorkspaceRemovalBlockers> {
  const workspace = getWorkspace(id), { project } = context(workspace.task_id);
  const check = await inspectWorktreeRemoval(project.repo_path, { path: workspace.path, fallbackBase: workspace.base_branch });
  return { files: check.files, commits: check.commits };
}
/** Remove the working folder and keep its branch with all commits. */
export async function removeWorkspace(id: string, input: { discard?: boolean } = {}, options: GitOperationOptions = {}) {
  const workspace = getWorkspace(id), { project, task } = context(workspace.task_id);
  return serializeGit(project.repo_path, async () => {
    if (getWorkspace(id).status === 'removed') return getWorkspace(id);
    // Never pass arbitrary persisted paths to worktree remove.
    if (!isManagedWorkspacePath(workspace.path, project, task.key)) throw new DomainError('Invalid workspace path');
    const blockers = await removalBlockers(id);
    if (!input.discard && blockers.files.length) throw new WorkspaceRemovalError(blockers);
    await moduleDependencies.closeTerminals?.(id);
    // Idle agent processes and file watchers also keep handles on the folder on Windows.
    for (const session of listSessions(project.id).filter(s => s.task_id === workspace.task_id || s.metadata.workspace_id === id)) {
      await closeSession(session.id).catch(() => {});
    }
    unwatchRoot(workspace.path);
    if (await isWorktree(workspace.path)) {
      try {
        await removeWorktree(project.repo_path, { path: workspace.path, discardChanges: !!input.discard }, options);
      } catch (error) {
        // Git refused before deleting anything: the folder is intact. Otherwise it dropped the worktree and left what it could not delete.
        if (await isWorktree(workspace.path)) throw error;
      }
    }
    // The path is the workspace folder itself (checked above), so only it is deleted.
    await removeLeftovers(workspace.path);
    await pruneWorktrees(project.repo_path, options);
    // Clean up empty workspace directories; rmdir keeps non-empty ones.
    for (const folder of [path.dirname(workspace.path), path.dirname(path.dirname(workspace.path))]) await fs.rmdir(folder).catch(() => {});
    return updateWorkspace(id, { status: 'removed', removed_at: new Date().toISOString() });
  });
}
/** Reuse the branch and its commits; only replace the working folder after the usual safety checks. */
export async function recreateWorkspace(id: string, input: { discard?: boolean } = {}, options: GitOperationOptions = {}) {
  const workspace = getWorkspace(id), { project } = context(workspace.task_id);
  return serializeGit(project.repo_path, async () => {
    await removeWorkspace(id, input, options);
    if (workspace.mode === 'readonly')
      return createReadonlyWorkspace(workspace.task_id, { baseRef: workspace.base_branch }, options);
    const created = await createWorkspace(workspace.task_id, { branch: workspace.branch, base: workspace.base_branch, portSlot: workspace.port_slot }, options);
    // A workspace that was already prepared comes back prepared.
    if (!workspace.setup_done) return created;
    void ensureWorkspaceSetup(workspace.task_id).catch(() => {});
    return getWorkspace(created.id);
  });
}

export { rootForViewing, viewedWorkspaceId } from './viewing';
export { configureDependencies as configureWorkspacesDependencies } from './dependencies';
