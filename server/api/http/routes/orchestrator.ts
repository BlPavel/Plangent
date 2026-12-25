import type { ErrorResponse } from '../typed-route';
﻿import { typedRoutes } from '../typed-route';
import { Router, Request, Response } from 'express';
import { prepareWork, withWorkStart } from '../../../core/work/start';
import { ensureWorkspaceSetup } from '../../../core/workspaces';
import { readReviewAgent } from '../../../core/work/place';
import { listSessions, updateSession, runAgentWork } from '../../../core/agents';
import { closeSession } from '../../../core/agents';
import { getTask, updateTask } from '../../../core/tasks';
import { getProject } from '../../../core/projects';
import { getAgent } from '../../../core/settings';
import { Orchestrator, getOrchestrator } from '../../../core/execution/orchestrator';
import { ensureOrchestratorChatForQueue, orchestratorEnabledForQueue, deviationDisputeText } from '../../../core/execution/supervisor';
import { getQueue, saveQueue, replaceStages, repeatReview, isFrozen, blockedQueues, activeQueues, StageInput } from '../../../core/execution/queue';
import { deletePlanFile, materializePlanFile } from '../../../core/preparation/plan-file';
import { materializeTaskAnalysis } from '../../../core/preparation/analysis';
import { getLatestPlan, parsePlanSteps } from '../../../core/preparation/plans';
import { broadcast } from '../../../core/shared/events';
import { listTaskDeviations, acknowledgeDeviation, acknowledgeStaleDeviations, disputeDeviation, addDeviationMessage, markDeviationFix } from '../../../core/execution/deviations';
import { DomainError } from '../../../models/domain-error';
import type { DeviationStatus, QueueOrchestratorConfig } from '../../../models';

export const orchestratorRouter = Router({ mergeParams: true });
const orchestratorRouterRoutes = typedRoutes(orchestratorRouter, '/api/projects/:projectId/tasks/:taskId');

// GET /api/queues/blocked — executing queues (of every project) that wait for the developer
export const queuesRouter = Router();
const queuesRouterRoutes = typedRoutes(queuesRouter, '/api/queues');
queuesRouterRoutes.json('GET /api/queues/blocked', (_req, res) => res.json(blockedQueues()));
// GET /api/queues/active — executing queues (of every project); a restart would stop them
queuesRouterRoutes.json('GET /api/queues/active', (_req, res) => res.json(activeQueues()));

function taskQueue(req: Request, res: ErrorResponse) {
  const { projectId, taskId } = req.params;
  if (!getProject(projectId) || getTask(taskId)?.project_id !== projectId) { res.status(404).json({ error: 'Task not found' }); return null; }
  return getOrchestrator(taskId)?.queue ?? getQueue(taskId, projectId);
}

const DEVIATION_STATUSES: DeviationStatus[] = ['open', 'acknowledged', 'superseded', 'disputed'];

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function parseOrchestratorConfig(value: unknown): QueueOrchestratorConfig {
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw new DomainError('Invalid orchestrator config');
  const input = value as Record<string, unknown>;
  if (typeof input.enabled !== 'boolean') throw new DomainError('orchestrator.enabled must be a boolean');
  const optionalText = (field: 'agentId' | 'model' | 'reasoningEffort', keepEmpty = false): string | undefined => {
    const raw = input[field];
    if (raw === undefined) return undefined;
    if (typeof raw !== 'string') throw new DomainError(`orchestrator.${field} must be a string`);
    const trimmed = raw.trim();
    // For model/effort an explicit empty string means the agent's own default; omission inherits the project setting.
    return trimmed || (keepEmpty ? '' : undefined);
  };
  const agentId = optionalText('agentId');
  const model = optionalText('model', true);
  const reasoningEffort = optionalText('reasoningEffort', true);
  if (agentId !== undefined && !getAgent(agentId)) throw new DomainError(`Agent not found: ${agentId}`);
  return {
    enabled: input.enabled,
    ...(agentId !== undefined ? { agentId } : {}),
    ...(model !== undefined ? { model } : {}),
    ...(reasoningEffort !== undefined ? { reasoningEffort } : {}),
  };
}



// GET /projects/:projectId/tasks/:taskId/queue
orchestratorRouterRoutes.json('GET /api/projects/:projectId/tasks/:taskId/queue', (req, res) => {
  const queue = taskQueue(req, res);
  if (queue) res.json(queue);
});

// PUT /projects/:projectId/tasks/:taskId/queue — replace the stages (only while not running)
orchestratorRouterRoutes.json('PUT /api/projects/:projectId/tasks/:taskId/queue', (req, res) => {
  const queue = taskQueue(req, res);
  if (!queue) return;
  if (isFrozen(queue)) return res.status(409).json({ error: 'Очередь выполняется — остановите её, чтобы изменить' });
  const body = (req.body ?? {}) as { stages?: StageInput[]; orchestrator?: unknown };
  const { stages, orchestrator } = body;
  if (!Array.isArray(stages)) return res.status(400).json({ error: 'stages array required' });
  for (const s of stages.flatMap(st => st.sessions ?? [])) {
    if (!getAgent(s.agentId)) return res.status(400).json({ error: `Agent not found: ${s.agentId}` });
  }
  let config: QueueOrchestratorConfig | undefined;
  if (orchestrator !== undefined) {
    try { config = parseOrchestratorConfig(orchestrator); }
    catch (error) { return res.status(400).json({ error: errorText(error) }); }
  }
  try {
    const updated = replaceStages(queue, stages);
    if (config !== undefined) updated.orchestrator = config;
    res.json(saveQueue(updated));
  } catch (error) {
    res.status(error instanceof DomainError ? error.status : 400).json({ error: errorText(error) });
  }
});

// POST /projects/:projectId/tasks/:taskId/queue/start — (re)launch from the first unfinished stage
orchestratorRouterRoutes.json('POST /api/projects/:projectId/tasks/:taskId/queue/start', async (req, res) => {
  const queue = taskQueue(req, res);
  if (!queue) return;
  if (getTask(req.params.taskId)?.status === 'done') return res.status(409).json({ error: 'Завершённая задача доступна только для чтения' });
  if (isFrozen(queue)) return res.status(409).json({ error: 'Очередь уже выполняется' });
  if (!queue.stages.length) return res.status(400).json({ error: 'Очередь пуста' });
  const options = req.body ?? {};
  let orchestratorConfig: QueueOrchestratorConfig | undefined;
  if (options.orchestrator !== undefined) {
    try { orchestratorConfig = parseOrchestratorConfig(options.orchestrator); }
    catch (error) { return res.status(400).json({ error: errorText(error) }); }
  }
  if (options.repo_branches !== undefined && !Array.isArray(options.repo_branches)) {
    return res.status(400).json({ error: 'repo_branches must be an array' });
  }
  try {
    await withWorkStart(queue.taskId, async () => {
      for (const field of (['base_branch', 'branch_name', 'branch', 'place'] as const)) if (options[field] !== undefined && typeof options[field] !== 'string') throw new Error('Invalid ' + field);
      await prepareWork(queue.taskId, { ...options, place: options.place === 'main' ? undefined : options.place });
      // Dependencies and the setup command are prepared only now, in the background: the first step starts at once and its commands wait.
      void ensureWorkspaceSetup(queue.taskId).catch(() => {});
      // The automatic review is chosen here; it starts once after the queue finishes (core/work/plan-tasks).
      if (options.auto_review !== undefined) {
        if (typeof options.auto_review !== 'boolean') throw new Error('Invalid auto_review');
        updateTask(queue.taskId, { auto_review: options.auto_review, ...(options.review_agent !== undefined ? { review_agent: readReviewAgent(options.review_agent) ?? null } : {}) });
      }
      if (orchestratorConfig !== undefined) queue.orchestrator = orchestratorConfig;
      const orch = new Orchestrator(queue);
      try { await orch.start({ repo_branches: options.repo_branches }); } catch (error) { await orch.fail(String(error)); throw error; }
    });
    res.status(202).json(queue);
  } catch (error) { res.status(error instanceof DomainError ? error.status : 400).json({ error: errorText(error) }); }
});

// POST /projects/:projectId/tasks/:taskId/queue/clear-history — forget earlier runs
orchestratorRouterRoutes.json('POST /api/projects/:projectId/tasks/:taskId/queue/clear-history', (req, res) => {
  const queue = taskQueue(req, res);
  if (!queue) return;
  queue.history = [];
  res.json(saveQueue(queue));
});

orchestratorRouterRoutes.json('POST /api/projects/:projectId/tasks/:taskId/queue/stop', async (req, res) => { const orch = getOrchestrator(req.params.taskId); if (!orch) return res.status(409).json({ error: 'Очередь не запущена' }); try { await ((orch: Orchestrator) => orch.stop())(orch); res.json(orch.queue); } catch (error) { res.status(400).json({ error: error instanceof Error ? error.message : String(error) }); } });
orchestratorRouterRoutes.json('POST /api/projects/:projectId/tasks/:taskId/queue/pause', async (req, res) => { const orch = getOrchestrator(req.params.taskId); if (!orch) return res.status(409).json({ error: 'Очередь не запущена' }); try { await orch.requestPause(req.body?.on !== false); res.json(orch.queue); } catch (error) { res.status(400).json({ error: error instanceof Error ? error.message : String(error) }); } });
orchestratorRouterRoutes.json('POST /api/projects/:projectId/tasks/:taskId/queue/resume', async (req, res) => { const orch = getOrchestrator(req.params.taskId); if (!orch) return res.status(409).json({ error: 'Очередь не запущена' }); try { await ((orch: Orchestrator) => orch.resume())(orch); res.json(orch.queue); } catch (error) { res.status(400).json({ error: error instanceof Error ? error.message : String(error) }); } });
orchestratorRouterRoutes.json('POST /api/projects/:projectId/tasks/:taskId/queue/sessions/:sessionId/complete', async (req, res) => { const orch = getOrchestrator(req.params.taskId); if (!orch) return res.status(409).json({ error: 'Очередь не запущена' }); try { await orch.manualComplete(req.params.sessionId); res.json(orch.queue); } catch (error) { res.status(400).json({ error: error instanceof Error ? error.message : String(error) }); } });
orchestratorRouterRoutes.json('POST /api/projects/:projectId/tasks/:taskId/queue/sessions/:sessionId/execute', async (req, res) => { const orch = getOrchestrator(req.params.taskId); if (!orch) return res.status(409).json({ error: 'Очередь не запущена' }); try { await orch.executeReadySession(req.params.sessionId); res.json(orch.queue); } catch (error) { res.status(400).json({ error: error instanceof Error ? error.message : String(error) }); } });
orchestratorRouterRoutes.json('POST /api/projects/:projectId/tasks/:taskId/queue/sessions/:sessionId/skip', async (req, res) => { const orch = getOrchestrator(req.params.taskId); if (!orch) return res.status(409).json({ error: 'Очередь не запущена' }); try { await orch.skipSession(req.params.sessionId); res.json(orch.queue); } catch (error) { res.status(400).json({ error: error instanceof Error ? error.message : String(error) }); } });
orchestratorRouterRoutes.json('POST /api/projects/:projectId/tasks/:taskId/queue/sessions/:sessionId/restart', async (req, res) => {
  const queue = taskQueue(req, res);
  if (!queue) return;
  if (getTask(req.params.taskId)?.status === 'done') return res.status(409).json({ error: 'Задача завершена' });
  const orch = getOrchestrator(req.params.taskId);
  try {
    if (orch) { await orch.restartSession(req.params.sessionId); return res.json(orch.queue); }
    if (!repeatReview(queue, req.params.sessionId)) return res.status(409).json({ error: 'Нет завершённого ревью для повторного запуска' });
    return res.json(saveQueue(queue));
  } catch (error) { return res.status(400).json({ error: String(error instanceof Error ? error.message : error) }); }
});

// POST /projects/:projectId/tasks/:taskId/queue/sessions/:sessionId/orchestrate — retry a waiting step through the orchestrator
orchestratorRouterRoutes.json('POST /api/projects/:projectId/tasks/:taskId/queue/sessions/:sessionId/orchestrate', async (req, res) => {
  const queue = taskQueue(req, res);
  if (!queue) return;
  const orch = getOrchestrator(req.params.taskId);
  if (!orch) return res.status(409).json({ error: 'Очередь не запущена' });
  try {
    await orch.reorchestrateSession(req.params.sessionId);
    res.json(orch.queue);
  } catch (error) {
    res.status(error instanceof DomainError ? error.status : 400).json({ error: errorText(error) });
  }
});

// GET /projects/:projectId/tasks/:taskId/deviations — task deviation journal
orchestratorRouterRoutes.json('GET /api/projects/:projectId/tasks/:taskId/deviations', (req, res) => {
  const queue = taskQueue(req, res);
  if (!queue) return;
  const rawStatus = req.query.status as unknown;
  if (rawStatus !== undefined && (typeof rawStatus !== 'string' || !DEVIATION_STATUSES.includes(rawStatus as DeviationStatus))) {
    return res.status(400).json({ error: 'Invalid status' });
  }
  const status = rawStatus as DeviationStatus | undefined;
  res.json(listTaskDeviations(req.params.taskId, status ? { status } : undefined));
});

// POST /projects/:projectId/tasks/:taskId/deviations/:deviationId/acknowledge
orchestratorRouterRoutes.json('POST /api/projects/:projectId/tasks/:taskId/deviations/:deviationId/acknowledge', (req, res) => {
  const queue = taskQueue(req, res);
  if (!queue) return;
  try { res.json(acknowledgeDeviation(req.params.taskId, req.params.deviationId)); }
  catch (error) { res.status(error instanceof DomainError ? error.status : 400).json({ error: errorText(error) }); }
});

// POST /projects/:projectId/tasks/:taskId/queue/orchestrator-chat — get or create the orchestrator chat for discussion
orchestratorRouterRoutes.json('POST /api/projects/:projectId/tasks/:taskId/queue/orchestrator-chat', (req, res) => {
  const queue = taskQueue(req, res);
  if (!queue) return;
  if (!orchestratorEnabledForQueue(queue)) return res.status(409).json({ error: 'Оркестратор очереди выключен' });
  if (!['running', 'paused', 'stopped', 'failed'].includes(queue.status)) return res.status(409).json({ error: 'Очередь не запущена' });
  try {
    const sessionId = ensureOrchestratorChatForQueue(queue);
    res.json({ sessionId });
  } catch (error) {
    res.status(error instanceof DomainError ? error.status : 400).json({ error: errorText(error) });
  }
});

// POST /projects/:projectId/tasks/:taskId/deviations/:deviationId/dispute
orchestratorRouterRoutes.json('POST /api/projects/:projectId/tasks/:taskId/deviations/:deviationId/dispute', async (req, res) => {
  const queue = taskQueue(req, res);
  if (!queue) return;
  const comment = req.body && typeof req.body === 'object' && !Array.isArray(req.body) ? (req.body as { comment?: unknown }).comment : undefined;
  if (comment !== undefined && typeof comment !== 'string') return res.status(400).json({ error: 'Invalid comment' });
  if (typeof comment === 'string' && comment.length > 4000) return res.status(400).json({ error: 'Comment is too long' });
  try {
    const updated = disputeDeviation(req.params.taskId, req.params.deviationId, comment);
    const taskId = req.params.taskId;
    if (queue.status === 'running' || queue.status === 'paused') {
      const orch = getOrchestrator(taskId);
      if (orch?.supervisor?.isOrchestratorEnabled()) {
        void orch.handleDeviationDispute(updated).catch(() => {
          try { markDeviationFix(taskId, updated.id, 'needs_human'); } catch { /* keep dispute */ }
        });
      } else if (orch) {
        void orch.requestDeviationFix(updated.id).catch(() => {
          try { markDeviationFix(taskId, updated.id, 'needs_human'); } catch { /* keep dispute */ }
        });
      }
    } else if (['stopped', 'failed'].includes(queue.status) && orchestratorEnabledForQueue(queue)) {
      try {
        const chatId = ensureOrchestratorChatForQueue(queue);
        void runAgentWork(chatId, [{ type: 'text', text: deviationDisputeText(updated) }]).catch(() => {
          try { markDeviationFix(taskId, updated.id, 'needs_human'); } catch { /* keep dispute */ }
        });
      } catch { /* keep dispute as a thread */ }
    }
    res.json(updated);
  } catch (error) {
    res.status(error instanceof DomainError ? error.status : 400).json({ error: errorText(error) });
  }
});

// POST /projects/:projectId/tasks/:taskId/deviations/:deviationId/messages — developer note in the deviation thread
orchestratorRouterRoutes.json('POST /api/projects/:projectId/tasks/:taskId/deviations/:deviationId/messages', (req, res) => {
  const queue = taskQueue(req, res);
  if (!queue) return;
  const raw = req.body && typeof req.body === 'object' && !Array.isArray(req.body) ? (req.body as { text?: unknown }).text : undefined;
  if (typeof raw !== 'string' || !raw.trim()) return res.status(400).json({ error: 'Message text is required' });
  if (raw.length > 4000) return res.status(400).json({ error: 'Message is too long' });
  try { res.json(addDeviationMessage(req.params.taskId, req.params.deviationId, raw)); }
  catch (error) { res.status(error instanceof DomainError ? error.status : 400).json({ error: errorText(error) }); }
});

// POST /projects/:projectId/tasks/:taskId/deviations/acknowledge-stale
orchestratorRouterRoutes.json('POST /api/projects/:projectId/tasks/:taskId/deviations/acknowledge-stale', (req, res) => {
  const queue = taskQueue(req, res);
  if (!queue) return;
  const body: unknown = req.body ?? {};
  if (!body || typeof body !== 'object' || Array.isArray(body)) return res.status(400).json({ error: 'Invalid body' });
  const raw = (body as { beforePlanVersion?: unknown }).beforePlanVersion;
  if (raw !== undefined && raw !== null && (typeof raw !== 'number' || !Number.isInteger(raw) || raw < 0)) {
    return res.status(400).json({ error: 'Invalid beforePlanVersion' });
  }
  const version = (raw as number | null | undefined) ?? getLatestPlan(req.params.taskId)?.version ?? null;
  res.json({ updated: acknowledgeStaleDeviations(req.params.taskId, version) });
});

// POST /projects/:projectId/tasks/:taskId/done
// Mark task done — delete plan file, keep DB records
orchestratorRouterRoutes.json('POST /api/projects/:projectId/tasks/:taskId/done', async (req, res) => {
  const { projectId, taskId } = req.params;
  const project = getProject(projectId);
  const task = getTask(taskId);
  if (!project || !task || task.project_id !== projectId) return res.status(404).json({ error: 'Not found' });

  await getOrchestrator(taskId)?.stop('Задача завершена');
  const chats = listSessions(projectId).filter(s => s.task_id === taskId && ['planner', 'analyst', 'material-author'].includes(s.role));
  for (const chat of chats) {
    await closeSession(chat.id);
    updateSession(chat.id, { status: 'ready', reason: 'Задача завершена. Верните её в работу, чтобы продолжить.' });
  }
  deletePlanFile(task, project.repo_path);

  const updated = updateTask(taskId, { status: 'done' });
  broadcast({ type: 'task_status', taskId, status: 'done' });
  if (!updated) return res.status(404).json({ error: 'Task not found' }); res.json(updated);
});

