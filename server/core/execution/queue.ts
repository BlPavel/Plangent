import * as queries from '../../infrastructure/db/repositories/execution/queue';
import { moduleDependencies } from './dependencies';
import { remapDeviationPoints } from './deviations';
import { v4 as uuidv4 } from 'uuid';
import { broadcast } from '../shared';
import { updateSession } from '../agents';
import { getTask, listMultitaskRepoRecords } from '../tasks';
import { getProject } from '../projects';
import { getLatestPlan, isGitProjectFolder, parsePlanSteps } from '../preparation';
import { DomainError } from '../../models/domain-error';
import type { CodeReviewAutoFixConfig, ExecutionPolicy, OrchestratorQueueSession, QueueRun, QueueStage, TaskQueue } from '../../models';

export function initQueues(): void {
  queries.initQueueTable();
  // Agents do not survive a restart: a queue that was executing is stopped, its live
  // sessions become `stopped` and run again when the developer relaunches the queue.
  for (const queue of allQueues()) {
    if (queue.status !== 'running' && queue.status !== 'paused') continue;
    queue.status = 'stopped';
    queue.reason = 'Приложение перезапущено';
    for (const s of queue.stages.flatMap(st => st.sessions)) {
      if (!isActive(s) && !((s.kind === 'review' || s.kind === 'review_fix') && s.status === 'queued')) continue;
      s.status = 'stopped';
      // initSessions() flagged their chats "waiting — continue the session"; the queue will start them anew instead.
      for (const id of [s.sessionId]) {
        if (id && queries.initQueuesSelectAgentSessions(id)) updateSession(id, { status: 'complete', reason: 'Очередь остановлена: приложение перезапущено' });
      }
    }
    if (queue.orchestratorSessionId && queries.initQueuesSelectAgentSessions(queue.orchestratorSessionId)) {
      updateSession(queue.orchestratorSessionId, { status: 'ready', reason: 'Очередь остановлена: приложение перезапущено' });
    }
    saveQueue(queue, false);
  }
}

export const isActive = (s: OrchestratorQueueSession) => !['queued', 'complete', 'failed', 'stopped'].includes(s.status);
export const isFrozen = (q: TaskQueue) => q.status === 'running' || q.status === 'paused';

// Drop obsolete queue configuration when loading queues saved by older versions.
function parseQueue(data: string): TaskQueue {
  const fields: (keyof OrchestratorQueueSession)[] = ['projectId', 'kind', 'skillId', 'reviewContext', 'reviewId', 'reviewIteration', 'reviewItemIds', 'remarks', 'id', 'points', 'agentId', 'queueMode', 'permissionPolicy', 'status', 'reason', 'model', 'reasoningEffort', 'sessionId', 'mode', 'orchestratorAttempts'];
  return JSON.parse(data, (key, value) => key === 'sessions' && Array.isArray(value)
    ? value.map(session => ({ kind: 'steps', ...Object.fromEntries(fields.filter(field => field in session).map(field => [field, session[field]])) })) : value);
}

function allQueues(): TaskQueue[] {
  return (queries.allQueuesSelectTaskQueues() as { data: string }[]).map(r => parseQueue(r.data));
}

export function getQueue(taskId: string, projectId: string): TaskQueue {
  const row = queries.rowSelectTaskQueues(taskId) as { data: string } | undefined;
  return row ? parseQueue(row.data) : { taskId, projectId, status: 'idle', stages: [], stageIndex: 0, pauseRequested: false, updatedAt: new Date().toISOString() };
}

export function saveQueue(queue: TaskQueue, notify = true): TaskQueue {
  queue.updatedAt = new Date().toISOString();
  queries.saveQueueInsertTaskQueues(queue.taskId, JSON.stringify(queue));
  if (notify) broadcast({ type: 'queue_updated', taskId: queue.taskId, queue });
  return queue;
}

/**
 * Move the stages whose every session is done into the history, so the queue holds only
 * what is still to run and a new run numbers its stages from one again.
 */
export function archiveFinished(queue: TaskQueue): void {
  const done = queue.stages.filter(st => st.sessions.every(s => s.status === 'complete'));
  if (!done.length) return;
  queue.stages = queue.stages.filter(st => !done.includes(st));
  const run: QueueRun = { id: uuidv4(), finishedAt: new Date().toISOString(), stages: done };
  // The orchestrator chat belongs to the current unfinished work; only a fully completed run archives it.
  if (queue.orchestratorSessionId && queue.stages.length === 0) {
    run.orchestratorSessionId = queue.orchestratorSessionId;
    queue.orchestratorSessionId = undefined;
  }
  queue.history = [run, ...(queue.history ?? [])].slice(0, 20);
}

/** Keeps the chat of a run that ended without any fully completed stage (for example, a stop). */
export function archiveOrchestratorSession(queue: TaskQueue): void {
  if (!queue.orchestratorSessionId) return;
  const run: QueueRun = { id: uuidv4(), finishedAt: new Date().toISOString(), stages: [], orchestratorSessionId: queue.orchestratorSessionId };
  queue.history = [run, ...(queue.history ?? [])].slice(0, 20);
  queue.orchestratorSessionId = undefined;
}

/** Keep the completed result and its chat; a deliberate repeat is fresh work. */
export function repeatReview(queue: TaskQueue, id: string): boolean {
  const source = [...queue.stages, ...(queue.history ?? []).flatMap(r => r.stages)]
    .flatMap(st => st.sessions).find(s => s.id === id && s.kind === 'review' && s.status === 'complete');
  if (!source) return false;
  queue.stages.push({ id: uuidv4(), pauseAfter: false, sessions: [{
    id: uuidv4(), kind: 'review', agentId: source.agentId, model: source.model,
    reasoningEffort: source.reasoningEffort, skillId: source.skillId, reviewContext: source.reviewContext,
    queueMode: 'execute', permissionPolicy: 'ask', status: 'queued',
  }] });
  return true;
}

export interface ActiveQueue { projectId: string; taskId: string; taskKey: string }

/** Queues that are executing right now (running or paused) — a restart would stop them. */
export function activeQueues(): ActiveQueue[] {
  return allQueues().filter(isFrozen).flatMap(queue => {
    const task = getTask(queue.taskId);
    return task ? [{ projectId: queue.projectId, taskId: queue.taskId, taskKey: task.key }] : [];
  });
}

export interface BlockedQueue { projectId: string; taskId: string; taskKey: string; reason: string }

/**
 * Executing queues that cannot go on without the developer: paused, a step asking a question
 * or waiting for the go-ahead, or an agent's permission request (visible only on its chat).
 */
export function blockedQueues(): BlockedQueue[] {
  const result: BlockedQueue[] = [];
  for (const queue of allQueues()) {
    if (!isFrozen(queue)) continue;
    const task = getTask(queue.taskId);
    if (!task) continue;
    const add = (reason: string) => result.push({ projectId: queue.projectId, taskId: queue.taskId, taskKey: task.key, reason });
    if (queue.status === 'paused') { add('очередь на паузе'); continue; }
    const live = queue.stages.flatMap(st => st.sessions).filter(isActive);
    const chatWaiting = (id?: string) => {
      if (!id) return false;
      const row = queries.rowSelectAgentSessions(id) as { status: string } | undefined;
      return row?.status === 'waiting';
    };
    const asking = live.find(s => s.status === 'waiting_for_developer' || s.status === 'ready_for_execution'
      || (s.status !== 'orchestrating' && chatWaiting(s.sessionId)));
    if (asking) add(asking.status === 'ready_for_execution' ? 'шаг ждёт команды на выполнение' : 'агенту нужен ваш ответ');
  }
  return result;
}

// The planner renumbered the plan's steps (only while the queue is not executing): the queue follows.
export function remapQueuePoints(taskId: string, idMap: Record<string, string>): void {
  if (!Object.keys(idMap).length) return;
  remapDeviationPoints(taskId, idMap);
  const row = queries.rowSelectTaskQueues2(taskId) as { data: string } | undefined;
  if (!row) return;
  const queue: TaskQueue = JSON.parse(row.data);
  for (const s of queue.stages.flatMap(st => st.sessions)) {
    if (s.kind !== 'review' && s.kind !== 'review_fix') s.points = (s.points ?? []).map(p => idMap[p.toLowerCase()] ?? p);
  }
  saveQueue(queue);
}

export interface StageInput {
  id?: string;
  pauseAfter?: boolean;
  reviewAutoFix?: CodeReviewAutoFixConfig;
  sessions: (Partial<OrchestratorQueueSession> & { points?: string[]; agentId: string })[];
}

const POLICIES: ExecutionPolicy[] = ['allow-all', 'allow-edits', 'ask'];

/**
 * A group task queue belongs to concrete Git repositories of the group: every session
 * names one project and its step points must belong to that repository in the plan.
 * Once the multitask repository set is fixed, new repositories cannot join the queue.
 */
export function assertValidMultitaskQueue(queue: TaskQueue): void {
  const task = getTask(queue.taskId);
  if (!task) return;
  const group = getProject(task.project_id);
  if (!group || group.kind !== 'group') return;
  const steps = parsePlanSteps(getLatestPlan(task.id)?.content ?? '');
  const fixed = listMultitaskRepoRecords(task.id);
  const fixedProjectIds = fixed.length ? new Set(fixed.map(record => record.project_id)) : null;
  for (const stage of queue.stages) {
    for (const session of stage.sessions) {
      if (!session.projectId) throw new DomainError('Multitask queue session requires projectId', 400);
      const project = getProject(session.projectId);
      if (!project || project.kind !== 'project' || project.group_id !== group.id) {
        throw new DomainError('Multitask queue session project must be a project of the group', 400);
      }
      if (!isGitProjectFolder(project.repo_path)) {
        throw new DomainError('Multitask queue session project must be a Git repository: ' + project.name, 400);
      }
      if (!project.key) throw new DomainError('Multitask queue session project requires a key: ' + project.name, 400);
      if (fixedProjectIds && !fixedProjectIds.has(project.id)) {
        throw new DomainError('Multitask queue repository outside the fixed multitask composition: ' + project.key, 409);
      }
      if ((session.kind ?? 'steps') === 'review' || session.kind === 'review_fix') continue;
      for (const point of session.points ?? []) {
        const step = steps.find(item => item.id?.toLowerCase() === String(point).toLowerCase());
        if (!step) throw new DomainError(`Queue step ${point} not found in the plan`, 400);
        if (!step.repoKey || step.repoKey.toLowerCase() !== project.key.toLowerCase()) {
          throw new DomainError(`Queue step ${point} belongs to @repo:${step.repoKey ?? '?'} instead of @repo:${project.key}`, 400);
        }
      }
    }
  }
  if (!fixed.length) return;
  // Stage order and positions are fixed with the saved upstream topology and finish order.
  const compositions = new Map<string, { stageOrder: number; position: number }>();
  const stagePositions = new Map<number, number>();
  for (let stageIndex = 0; stageIndex < queue.stages.length; stageIndex++) {
    for (const session of queue.stages[stageIndex].sessions) {
      if (!session.projectId || compositions.has(session.projectId)) continue;
      const position = stagePositions.get(stageIndex) ?? 0;
      compositions.set(session.projectId, { stageOrder: stageIndex, position });
      stagePositions.set(stageIndex, position + 1);
    }
  }
  for (const record of fixed) {
    const composition = compositions.get(record.project_id);
    if (!composition) {
      throw new DomainError('Multitask queue repository missing from the fixed multitask composition: ' + record.project_id, 409);
    }
    if (composition.stageOrder !== record.stage_order || composition.position !== record.position) {
      throw new DomainError('Multitask queue topology cannot change after start: ' + record.project_id, 409);
    }
  }
}

// Replace the queue layout from the editor. Only configuration comes from the client:
// the status and run bookkeeping of sessions it already knows are kept from the stored queue.
export function replaceStages(queue: TaskQueue, input: StageInput[]): TaskQueue {
  const known = new Map(queue.stages.flatMap(st => st.sessions).map(s => [s.id, s]));
  const stages: QueueStage[] = [];
  for (const st of input) {
    const sessions = (st.sessions ?? []).filter(s => s.agentId && (s.kind === 'review' || (Array.isArray(s.points) && s.points.length))).map(s => {
      const prev = s.id ? known.get(s.id) : undefined;
      if (s.projectId !== undefined && (typeof s.projectId !== 'string' || !s.projectId.trim())) throw new DomainError('Invalid session projectId', 400);
      const session: OrchestratorQueueSession = {
        ...(prev ?? { id: uuidv4(), status: 'queued' as const }),
        ...(typeof s.projectId === 'string' && s.projectId.trim() ? { projectId: s.projectId.trim() } : {}),
        kind: s.kind === 'review' ? 'review' : 'steps',
        points: s.kind === 'review' ? undefined : s.points!.map(String),
        skillId: s.kind === 'review' && typeof s.skillId === 'string' ? s.skillId : undefined,
        reviewContext: s.kind === 'review' && typeof s.reviewContext === 'string' ? s.reviewContext.trim().slice(0, 20000) || undefined : undefined,
        agentId: s.agentId,
        queueMode: s.queueMode === 'review_first' ? 'review_first' : 'execute',
        permissionPolicy: POLICIES.includes(s.permissionPolicy as ExecutionPolicy) ? s.permissionPolicy as ExecutionPolicy : 'allow-all',
        model: s.model || undefined,
        reasoningEffort: s.reasoningEffort || undefined,
      };
      return session;
    });
    const hasReview = sessions.some(s => s.kind === 'review');
    const reviewAutoFix = hasReview && st.reviewAutoFix !== undefined && st.reviewAutoFix !== null
      ? moduleDependencies.review.validateCodeReviewAutoFix(st.reviewAutoFix)
      : undefined;
    if (sessions.length) stages.push({
      id: st.id || uuidv4(), pauseAfter: !!st.pauseAfter, sessions,
      ...(reviewAutoFix ? { reviewAutoFix } : {}),
    });
  }
  queue.stages = stages;
  if (!stages.length) { queue.status = 'idle'; queue.reason = undefined; }
  assertValidMultitaskQueue(queue);
  return queue;
}
