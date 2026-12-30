import * as records from '../../infrastructure/db/repositories/work/index';
import { getTask, listTasks, listMultitaskRepoRecords } from '../tasks';
import { getProject, listProjects } from '../projects';
import { activeWorkspace } from '../workspaces';
import { getQueue, getIterativeRunByTaskId } from '../execution';
import { history, listSessions, listTaskSessions } from '../agents';
import { getLatestPlan, getPreparationStages } from '../preparation';
import { taskFinishState, getActiveMultitaskFinish } from '../git';
import { computeWorkState, type WorkInput } from './state';
import { DomainError } from '../../models/domain-error';
export { computeWorkState } from './state';
export function workEntry(taskId: string) {
  const task = getTask(taskId);
  if (!task) throw new DomainError('Task not found', 404);
  const workspace = activeWorkspace(taskId);
  let mrState: string | undefined;
  try { mrState = task.mr_link ? JSON.parse(task.mr_link).state : undefined; } catch { /* Older tasks can have a plain URL. */ }
  const row = records.workEntryCodeReviewItem(taskId, workspace?.id ?? null) as { n: number };
  let sessions = listTaskSessions(task.project_id, task.id);
  let remarks = row.n;
  let stale = false;
  let hasBranch: boolean | undefined;
  let finish: WorkInput['finish'] = taskFinishState(task.id);
  const project = getProject(task.project_id);
  if (task.kind === 'task' && project?.kind === 'group') {
    const repoRecords = listMultitaskRepoRecords(task.id);
    const childSessions: typeof sessions = [];
    let childRemarks = 0;
    let anyStale = false;
    let anyReady = false;
    for (const record of repoRecords) {
      const child = getTask(record.child_task_id);
      if (!child) continue;
      const childWorkspace = activeWorkspace(child.id);
      if (childWorkspace?.status === 'ready') anyReady = true;
      childSessions.push(...listSessions(record.project_id).filter(session =>
        session.task_id === child.id || (childWorkspace && session.metadata.workspace_id === childWorkspace.id)));
      const open = records.multitaskOpenCodeReviewItem(child.id) as { n?: number } | undefined;
      childRemarks += Number(open?.n ?? 0);
      if (record.stale) anyStale = true;
    }
    sessions = [...sessions, ...childSessions];
    remarks += childRemarks;
    stale = anyStale;
    hasBranch = anyReady;
    const activeFinish = getActiveMultitaskFinish(task.id);
    if (activeFinish) {
      const current = activeFinish.items[activeFinish.current_index]
        ?? activeFinish.items.find(item => item.status === 'error' || item.status === 'waiting');
      finish = { status: activeFinish.status, error: current?.error || '' };
    }
  }
  // The errand's chat waits for the developer's first message (history is read only for such a fresh chat).
  const awaitingBrief = sessions.some(s => s.role === 'errand' && s.metadata.awaiting_brief && !history(s.id).some(e => e.type === 'user'));
  const queue = getQueue(task.id, task.project_id);
  const iterativeRun = task.kind === 'iterative' ? getIterativeRunByTaskId(task.id) : null;
  // Проверка opens once the agent has done the work: an errand was explicitly completed, a plan's queue was launched at least once
  // (the state keeps it closed while a queue runs) or the work was checked already.
  const workDone = task.kind === 'errand'
    ? sessions.some(s => s.role === 'errand' && (s.metadata.work_done || s.metadata.auto_review_turn || s.status === 'complete'))
    : task.kind === 'iterative'
      ? !!iterativeRun && ['finished', 'stopped', 'failed'].includes(iterativeRun.status)
      : queue.status !== 'idle' || !!queue.history?.length || sessions.some(s => ['task-chat', 'task-reviewer'].includes(s.role));
  // A task's list row leads to its current preparation stage, as the stage strip on its page.
  return { task, workspace, ...(task.kind === 'task' ? { stages: getPreparationStages(task.id) } : {}), state: computeWorkState({ task, workspace, awaitingBrief, workDone,
    queue, sessions, iterativeRun,
    plan: getLatestPlan(task.id)?.content, remarks, finish, mrState, stale, hasBranch }) };
}
export function listWork(projectId: string) { return listTasks(projectId).map(task => workEntry(task.id)); }
export function workAttention() {
  return listProjects().map(project => ({ projectId: project.id,
    count: listWork(project.id).filter(entry => entry.state.group === 'attention').length }));
}

export { withWorkStart } from './start';
export { closeWork, closeCheck, closeMultitaskRepo } from './actions';
export { createIterativeTask, createTasksFromFindings } from './iterative-tasks';
export * from './multitask-sync';
export { completeAgentWork, publishWorkCompletion, markAgentWorkFinished, requestAgentHelp } from './completion';
export { librarianSectionBriefing, librarianTargetTypes } from './librarian-context';
export * from './library-proposals';
import './chat-contexts';
