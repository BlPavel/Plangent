import * as records from '../../infrastructure/db/repositories/work/actions';
import { getTask, updateTask, listMultitaskRepoRecords, type MultitaskRepoRecord } from '../tasks';
import {
  activeWorkspace, createWorkspace, ensureWorkspaceSetup, removeWorkspace, removalBlockers, getWorkspace, rootForTask,
  sharedDirForMultitask, removeSharedDir, WorkspaceRemovalError,
} from '../workspaces';
import { withWorkStart } from './start';
import { getQueue, isFrozen, getIterativeEngine, getIterativeRunByTaskId, CheckpointManager } from '../execution';
import { listSessions, updateSession } from '../agents';
import { closeSession } from '../agents';
import { getOrchestrator } from '../execution';
import { taskMrs } from '../git';
import { activeFinish } from '../git';
import { getActiveMultitaskFinish } from '../git';
import { getProject } from '../projects';
import { createErrand, type ErrandInput } from './errands';
import { listMultitaskRepos } from './multitask-sync';
import { broadcast } from '../shared';
import { DomainError } from '../../models/domain-error';
import type { MultitaskRepo, Task } from '../../models';
import { initTaskFile } from '../tasks';

function taskContext(id: string) {
  const task = getTask(id);
  if (!task) throw new DomainError('Task not found', 404);
  return task;
}
function changed(id: string) {
  const task = taskContext(id);
  broadcast({ type: 'task_updated', taskId: id, projectId: task.project_id });
  return task;
}
function isGroupTask(task: Pick<Task, 'project_id' | 'kind'>): boolean {
  return task.kind === 'task' && getProject(task.project_id)?.kind === 'group';
}
function isBusyStatus(status: string): boolean {
  return ['thinking', 'starting', 'waiting'].includes(status);
}
function assertIdle(id: string) {
  const task = taskContext(id), workspace = activeWorkspace(id);
  if (getIterativeEngine().isRunActive(id)) throw new DomainError('Сначала остановите итеративный прогон', 409);
  if (isFrozen(getQueue(id, task.project_id)) || listSessions(task.project_id).some(s => s.task_id === id && isBusyStatus(s.status))
    || workspace && activeFinish(task.project_id, workspace.id)) throw new DomainError('Сначала остановите работу агента или Завершение', 409);
  if (!isGroupTask(task)) return;
  for (const record of listMultitaskRepoRecords(task.id)) {
    const childWorkspace = activeWorkspace(record.child_task_id);
    if (listSessions(record.project_id).some(s =>
      (s.task_id === record.child_task_id || (childWorkspace && s.metadata.workspace_id === childWorkspace.id))
      && isBusyStatus(s.status))
      || childWorkspace && activeFinish(record.project_id, childWorkspace.id)) {
      throw new DomainError('Сначала остановите работу агента или Завершение', 409);
    }
  }
}
function assertRepoCloseIdle(parent: Task, record: MultitaskRepoRecord) {
  if (isFrozen(getQueue(parent.id, parent.project_id))) throw new DomainError('Сначала остановите очередь и агентов перед закрытием', 409);
  if (getActiveMultitaskFinish(parent.id)) throw new DomainError('Сначала остановите работу агента или Завершение', 409);
  const workspace = activeWorkspace(record.child_task_id);
  if (workspace && activeFinish(record.project_id, workspace.id)) throw new DomainError('Сначала остановите работу агента или Завершение', 409);
  if (listSessions(record.project_id).some(s =>
    (s.task_id === record.child_task_id || (workspace && s.metadata.workspace_id === workspace.id))
    && isBusyStatus(s.status))) throw new DomainError('Сначала остановите работу агента или Завершение', 409);
}
async function broadcastMultitaskRepos(parentTaskId: string): Promise<MultitaskRepo[]> {
  const repos = await listMultitaskRepos(parentTaskId);
  const parent = getTask(parentTaskId);
  if (parent) broadcast({ type: 'multitask:repos_updated', projectId: parent.project_id, taskId: parentTaskId, repos });
  return repos;
}
async function closeParentIfAllReposClosed(parentTaskId: string): Promise<Task | null> {
  const parent = getTask(parentTaskId);
  if (!parent || !isGroupTask(parent) || parent.closed_at || parent.status === 'done') return null;
  const recordsList = listMultitaskRepoRecords(parentTaskId);
  if (!recordsList.length) return null;
  const allClosed = recordsList.every(item => {
    const itemTask = getTask(item.child_task_id);
    return !itemTask || !!itemTask.closed_at || itemTask.status === 'done';
  });
  if (!allClosed) return null;
  const updated = updateTask(parentTaskId, {
    status: 'done',
    closed_at: parent.closed_at ?? new Date().toISOString(),
    close_reason: 'done',
  }) ?? parent;
  await removeSharedDir(parentTaskId);
  broadcast({ type: 'task_updated', taskId: parentTaskId, projectId: parent.project_id });
  return updated;
}
async function collectMultitaskBlockers(recordsList: MultitaskRepoRecord[]) {
  const blockers = { files: [] as string[], commits: [] as string[] };
  for (const record of recordsList) {
    const workspace = activeWorkspace(record.child_task_id);
    if (!workspace) continue;
    const current = await removalBlockers(workspace.id);
    blockers.files.push(...current.files);
    blockers.commits.push(...current.commits);
  }
  return blockers;
}

/** What closing would lose (uncommitted files) and what stays only in the local branch (unpushed commits): the developer confirms with this. */
export async function closeCheck(id: string) {
  const task = taskContext(id);
  if (isGroupTask(task)) {
    const files: string[] = [], commits: string[] = [];
    const repos: { child_task_id: string; project_id: string; blockers: { files: string[]; commits: string[] } }[] = [];
    for (const record of listMultitaskRepoRecords(task.id)) {
      const child = getTask(record.child_task_id);
      if (!child) continue;
      const workspace = activeWorkspace(child.id);
      const closed = !!child.closed_at || child.status === 'done' || workspace?.status === 'removed';
      if (closed) continue;
      const blockers = workspace ? await removalBlockers(workspace.id) : { files: [], commits: [] };
      repos.push({ child_task_id: child.id, project_id: record.project_id, blockers });
      files.push(...blockers.files);
      commits.push(...blockers.commits);
    }
    return { files, commits, repos };
  }
  const workspace = activeWorkspace(task.id);
  return workspace ? removalBlockers(workspace.id) : { files: [], commits: [] };
}
/** Closing keeps the branch with all its commits, pushed or not; only uncommitted files need `discard`. */
export async function closeWork(id: string, input: { discard?: boolean } = {}) {
  return withWorkStart(id, async () => {
    const task = taskContext(id);
    if (isGroupTask(task)) return closeGroupWork(task, input);
    assertIdle(id);
    const workspace = activeWorkspace(id);
    const iterativeRun = task.kind === 'iterative' ? getIterativeRunByTaskId(id) : null;
    // Closing an iterative code task drops its hidden alternative refs; a report
    // task is removed as a lightweight readonly checkout without any Git writes.
    if (iterativeRun?.outputMode === 'code') {
      await CheckpointManager.cleanupRefs(workspace?.path ?? rootForTask(id), id);
    }
    const discard = iterativeRun?.outputMode === 'report' ? true : input.discard;
    if (workspace) await removeWorkspace(workspace.id, { discard });
    updateTask(id, { status: 'done', closed_at: task.closed_at ?? new Date().toISOString(), close_reason: 'done' });
    const updated = changed(id);
    if (task.parent_task_id) {
      const parent = getTask(task.parent_task_id);
      if (parent && isGroupTask(parent)) {
        await closeParentIfAllReposClosed(parent.id).catch(() => {});
        await broadcastMultitaskRepos(parent.id).catch(() => {});
      }
    }
    return updated;
  });
}
async function closeGroupWork(task: Task, input: { discard?: boolean }) {
  assertIdle(task.id);
  const recordsList = listMultitaskRepoRecords(task.id);
  if (!input.discard) {
    const blockers = await collectMultitaskBlockers(recordsList);
    if (blockers.files.length) throw new WorkspaceRemovalError(blockers);
  }
  for (const record of recordsList) {
    const child = getTask(record.child_task_id);
    if (!child) continue;
    const workspace = activeWorkspace(child.id);
    if (workspace) await removeWorkspace(workspace.id, { discard: input.discard });
    if (!child.closed_at && child.status !== 'done') {
      updateTask(child.id, { status: 'done', closed_at: new Date().toISOString(), close_reason: 'done' });
    }
  }
  const workspace = activeWorkspace(task.id);
  if (workspace) await removeWorkspace(workspace.id, { discard: input.discard });
  updateTask(task.id, { status: 'done', closed_at: task.closed_at ?? new Date().toISOString(), close_reason: 'done' });
  await removeSharedDir(task.id);
  const updated = changed(task.id);
  await broadcastMultitaskRepos(task.id).catch(() => {});
  return updated;
}
export async function closeMultitaskRepo(parentTaskId: string, childTaskId: string, input: { discard?: boolean } = {}) {
  if (!input || typeof input !== 'object' || Array.isArray(input)
    || (input.discard !== undefined && typeof input.discard !== 'boolean')) {
    throw new DomainError('Invalid close input', 400);
  }
  return withWorkStart(parentTaskId, async () => {
    const parent = taskContext(parentTaskId);
    if (!isGroupTask(parent)) throw new DomainError('Multitask not found', 404);
    const record = listMultitaskRepoRecords(parentTaskId).find(item => item.child_task_id === childTaskId);
    if (!record) throw new DomainError('Multitask repository not found', 404);
    const child = taskContext(childTaskId);
    assertRepoCloseIdle(parent, record);
    const workspace = activeWorkspace(childTaskId);
    if (workspace) await removeWorkspace(workspace.id, { discard: input.discard });
    updateTask(childTaskId, { status: 'done', closed_at: child.closed_at ?? new Date().toISOString(), close_reason: 'done' });
    await closeParentIfAllReposClosed(parentTaskId);
    const repos = await broadcastMultitaskRepos(parentTaskId);
    const repo = repos.find(item => item.child_task_id === childTaskId);
    if (!repo) throw new DomainError('Multitask repository not found', 404);
    return { repo, parent_task: getTask(parentTaskId)! };
  });
}
async function reopenGroupWork(task: Task) {
  const recordsList = listMultitaskRepoRecords(task.id);
  const states: { record: MultitaskRepoRecord; child: Task; merged: boolean }[] = [];
  for (const record of recordsList) {
    const child = getTask(record.child_task_id);
    if (!child) continue;
    let merged = false;
    if (child.mr_link) {
      const mr = await taskMrs().refresh(record.project_id, child.id);
      merged = mr?.state === 'merged';
    }
    states.push({ record, child, merged });
  }
  if (states.length > 0 && states.every(item => item.merged)) {
    throw new DomainError('МР влит — создайте поручение по этой работе', 409);
  }
  await sharedDirForMultitask(task.id);
  for (const { record, child, merged } of states) {
    if (merged) continue;
    let workspace = activeWorkspace(child.id);
    if (!workspace) {
      const previous = records.reopenWorkWorkspaces(child.id) as { id: string } | undefined;
      if (previous) {
        const old = getWorkspace(previous.id);
        workspace = await createWorkspace(child.id, { branch: old.branch, base: old.base_branch, portSlot: old.port_slot });
        if (old.setup_done) void ensureWorkspaceSetup(child.id).catch(() => {});
      }
    }
    if (workspace && workspace.status !== 'ready') throw new DomainError(workspace.error || 'Рабочее место недоступно', 409);
    if (workspace) for (const session of listSessions(record.project_id).filter(s => s.task_id === child.id))
      updateSession(session.id, { metadata: { ...session.metadata, workspace_id: workspace.id } });
    updateTask(child.id, { status: 'in_progress', closed_at: null, close_reason: null });
  }
  updateTask(task.id, { status: 'in_progress', closed_at: null, close_reason: null });
  await broadcastMultitaskRepos(task.id).catch(() => {});
  return changed(task.id);
}
export async function reopenWork(id: string) {
  return withWorkStart(id, async () => {
    const task = taskContext(id);
    if (isGroupTask(task)) {
      if (!task.closed_at && task.status !== 'done') throw new DomainError('Работа уже открыта', 409);
      return reopenGroupWork(task);
    }
    if (!task.closed_at && task.status !== 'done') throw new DomainError('Работа уже открыта', 409);
    if (task.mr_link && (await taskMrs().refresh(task.project_id, id))?.state === 'merged')
      throw new DomainError('МР влит — создайте поручение по этой работе', 409);
    const previous = records.reopenWorkWorkspaces(id) as { id: string } | undefined;
    let workspace = activeWorkspace(id);
    if (!workspace && previous) {
      const old = getWorkspace(previous.id);
      workspace = await createWorkspace(id, { branch: old.branch, base: old.base_branch });
      if (old.setup_done) void ensureWorkspaceSetup(id).catch(() => {});
    }
    if (workspace && workspace.status !== 'ready') throw new DomainError(workspace.error || 'Рабочее место недоступно', 409);
    if (workspace) for (const session of listSessions(task.project_id).filter(s => s.task_id === id))
      updateSession(session.id, { metadata: { ...session.metadata, workspace_id: workspace.id } });
    updateTask(id, { status: 'in_progress', closed_at: null, close_reason: null });
    if (!workspace) await initTaskFile(getTask(id)!);
    return changed(id);
  });
}
export async function cancelErrand(id: string, mode: 'discard' | 'keep') {
  return withWorkStart(id, async () => {
    const task = taskContext(id);
    if (task.kind !== 'errand' || !['discard', 'keep'].includes(mode)) throw new DomainError('Выберите способ отмены поручения');
    const currentWorkspace = activeWorkspace(id);
    if (currentWorkspace && activeFinish(task.project_id, currentWorkspace.id)) throw new DomainError('Сначала завершите Завершение', 409);
    await getOrchestrator(id)?.stop('Поручение отменено');
    for (const session of listSessions(task.project_id).filter(s => s.task_id === id)) await closeSession(session.id);
    const workspace = activeWorkspace(id);
    if (workspace && mode === 'discard') await removeWorkspace(workspace.id, { discard: true });
    updateTask(id, { status: 'done', closed_at: new Date().toISOString(), close_reason: 'cancelled' });
    return changed(id);
  });
}
export async function addPlan(id: string) {
  return withWorkStart(id, async () => {
    const task = taskContext(id);
    if (task.kind !== 'errand' || task.closed_at) throw new DomainError('Нужно открытое поручение', 409);
    assertIdle(id);
    updateTask(id, { kind: 'task' });
    return changed(id);
  });
}
export async function errandFromWork(id: string, input: ErrandInput) {
  const task = taskContext(id);
  if (typeof input.text !== 'string' || !input.text.trim()) throw new DomainError('Введите текст поручения');
  if (!task.mr_link || (await taskMrs().refresh(task.project_id, id))?.state !== 'merged')
    throw new DomainError('Поручение по этой работе доступно после влития МР', 409);
  const sections = records.errandFromWorkAnalysisSections(id);
  return createErrand(task.project_id, { ...input, text: input.text + '\n\nИсходная работа: ' + task.key + ' ' + (task.title ?? '') + '\n' + JSON.stringify(sections) },
    created => { updateTask(created.id, { origin_task_id: id }); changed(created.id); });
}
