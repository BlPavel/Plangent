import type { PlanReviewAutoFixConfig } from '@contracts';
import type { AgentSession } from '../../agents';
import type { ReviewTarget } from '../../../models/plan-review';
import { DomainError } from '../../../models/domain-error';
import {
  cancelSession,
  closeSession,
  getAgent,
  getSession,
  onAgentEvent,
  sessionAvailability,
  updateSession,
} from '../../agents';
import { fixerAgent } from '../../settings';
import { stopReviewTurns } from '../kernel/stop';
import { planReviews } from './index';
import { candidates, deliver } from './planner-transport';

const RECIPIENT_META_KEY = 'plan_review_auto_fix_recipient_session_id';

interface PlanAutoFixRun {
  readonly key: string;
  readonly reviewId: string;
  readonly projectId: string;
  readonly taskId: string;
  readonly target: ReviewTarget;
  readonly reviewerSessionId: string;
  recipientSessionId?: string;
  delivering: boolean;
  stopped: boolean;
  turnFinished: boolean;
}

const activeRuns = new Map<string, PlanAutoFixRun>();
const runsByReview = new Map<string, PlanAutoFixRun>();
const runsByRecipient = new Map<string, PlanAutoFixRun>();

function optionalText(value: unknown, name: string): string {
  if (value !== undefined && value !== null && typeof value !== 'string') throw new DomainError('Invalid ' + name);
  return typeof value === 'string' ? value.trim() : '';
}

/** Validate a plan/architecture/QA auto-fix configuration at the HTTP boundary. */
export function validatePlanReviewAutoFix(value: unknown): PlanReviewAutoFixConfig | undefined {
  if (value === undefined || value === null) return undefined;
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw new DomainError('Invalid auto_fix');
  const raw = value as Record<string, unknown>;
  if (typeof raw.enabled !== 'boolean') throw new DomainError('Invalid auto_fix enabled');
  if (raw.target !== 'author' && raw.target !== 'new') throw new DomainError('Invalid auto_fix target');
  const config: PlanReviewAutoFixConfig = { enabled: raw.enabled, target: raw.target };
  if (raw.session_id !== undefined) {
    if (raw.session_id === null) config.session_id = null;
    else if (typeof raw.session_id === 'string' && raw.session_id.trim()) config.session_id = raw.session_id.trim();
    else throw new DomainError('Invalid auto_fix session_id');
  }
  const agentId = optionalText(raw.agent_id, 'auto_fix agent');
  if (agentId) {
    if (!getAgent(agentId)) throw new DomainError('Агент-исправитель не найден', 400);
    config.agent_id = agentId;
  }
  const model = optionalText(raw.model, 'auto_fix model');
  if (model) config.model = model;
  const effort = optionalText(raw.reasoning_effort, 'auto_fix reasoning_effort');
  if (effort) config.reasoning_effort = effort;
  return config;
}

export function hasActivePlanReviewAutoFix(taskId: string, target: ReviewTarget): boolean {
  return activeRuns.has(taskId + ':' + target);
}

function reviewStopped(reviewerSessionId: string): boolean {
  try { return getSession(reviewerSessionId).metadata.review_stopped === true; } catch { return true; }
}

function recordRecipient(run: PlanAutoFixRun, recipientSessionId: string) {
  run.recipientSessionId = recipientSessionId;
  runsByRecipient.set(recipientSessionId, run);
  for (const id of [run.reviewerSessionId, recipientSessionId]) {
    try {
      const session = getSession(id);
      updateSession(id, { metadata: { ...session.metadata, [RECIPIENT_META_KEY]: recipientSessionId } });
    } catch { /* a deleted chat has no metadata to update */ }
  }
}

function clearRecipientRecord(run: PlanAutoFixRun) {
  const ids = new Set<string>([run.reviewerSessionId, ...(run.recipientSessionId ? [run.recipientSessionId] : [])]);
  for (const id of ids) {
    try {
      const session = getSession(id);
      if (!Object.prototype.hasOwnProperty.call(session.metadata, RECIPIENT_META_KEY)) continue;
      const metadata = { ...session.metadata };
      delete metadata[RECIPIENT_META_KEY];
      updateSession(id, { metadata });
    } catch { /* a deleted chat has no metadata to update */ }
  }
}

function cleanupRun(run: PlanAutoFixRun) {
  if (activeRuns.get(run.key) === run) activeRuns.delete(run.key);
  if (runsByReview.get(run.reviewId) === run) runsByReview.delete(run.reviewId);
  if (run.recipientSessionId && runsByRecipient.get(run.recipientSessionId) === run) {
    runsByRecipient.delete(run.recipientSessionId);
  }
  clearRecipientRecord(run);
}

function recipientInput(run: PlanAutoFixRun, config: PlanReviewAutoFixConfig): Record<string, unknown> {
  if (config.target === 'author') {
    const selection = candidates(run.projectId, run.taskId, run.target);
    const selectedId = config.session_id || selection.default_session_id;
    const candidate = selectedId ? selection.sessions.find(session => session.id === selectedId) : undefined;
    if (candidate?.available) return { session_id: candidate.id };
  }
  // A new chat falls back through the configured agent, fixer_agent_*, review_agent_* and the project default.
  const chosen = fixerAgent(run.projectId, {
    agentId: config.agent_id,
    model: config.model,
    effort: config.reasoning_effort,
  });
  if (!chosen.agentId) throw new DomainError('Выберите агента для исправления в настройках проекта', 409);
  return {
    session_id: null,
    agent_id: chosen.agentId,
    ...(chosen.model ? { model: chosen.model } : {}),
    ...(chosen.effort ? { reasoning_effort: chosen.effort } : {}),
  };
}

async function stopRecipientTurn(run: PlanAutoFixRun) {
  const recipientId = run.recipientSessionId;
  if (!recipientId) return;
  const active = () => {
    try {
      const { busy, booting } = sessionAvailability(recipientId);
      return busy ? [{ id: recipientId, status: getSession(recipientId).status, booting }] : [];
    } catch { return []; }
  };
  const stopped = await stopReviewTurns(active, cancelSession, closeSession);
  if (!stopped.length) return;
  try {
    const current = getSession(recipientId);
    updateSession(recipientId, {
      status: ['starting', 'thinking', 'waiting'].includes(current.status) ? 'ready' : current.status,
      reason: 'Остановлено разработчиком',
      metadata: { ...current.metadata },
    });
  } catch { /* the recipient chat may be gone */ }
}

/** Stop an active auto-fix delivery or recipient turn for the review. */
export async function stopPlanReviewAutoFix(reviewId: string): Promise<boolean> {
  const run = runsByReview.get(reviewId);
  if (!run) return false;
  run.stopped = true;
  await stopRecipientTurn(run);
  cleanupRun(run);
  return true;
}

function onRecipientFinished(sessionId: string) {
  const run = runsByRecipient.get(sessionId);
  if (!run) return;
  if (run.delivering) {
    run.turnFinished = true;
    return;
  }
  cleanupRun(run);
}

onAgentEvent('turn_end', id => onRecipientFinished(id));
onAgentEvent('error-state', id => onRecipientFinished(id));

/** Run the single auto-fix pass of a completed plan/architecture/QA review round. */
export async function runPlanReviewAutoFix(
  session: AgentSession,
  configured?: PlanReviewAutoFixConfig,
): Promise<void> {
  const reviewerId = session.id;
  let fresh: AgentSession;
  try { fresh = getSession(reviewerId); } catch { return; }
  if (fresh.metadata.review_stopped === true) return;
  const config = validatePlanReviewAutoFix(fresh.metadata.plan_review_auto_fix ?? configured);
  if (!config?.enabled) return;
  if (fresh.role !== 'plan-reviewer' || !fresh.task_id || typeof fresh.metadata.plan_review_id !== 'string') return;
  if (!fresh.project_id) return;
  const projectId = fresh.project_id;
  const taskId = fresh.task_id;
  const reviewId = fresh.metadata.plan_review_id;
  const initial = planReviews().detail(projectId, taskId, reviewId);
  if (initial.review.status !== 'completed') return;
  if (!initial.remarks.some(remark => !remark.closed && remark.status === 'open')) return;
  const target = initial.review.target;
  const key = taskId + ':' + target;
  if (activeRuns.has(key)) throw new DomainError('Автоисправление ревью уже выполняется', 409);
  const run: PlanAutoFixRun = {
    key, reviewId, projectId, taskId, target, reviewerSessionId: reviewerId,
    delivering: false, stopped: false, turnFinished: false,
  };
  activeRuns.set(key, run);
  runsByReview.set(reviewId, run);
  let keepAlive = false;
  try {
    if (reviewStopped(reviewerId) || run.stopped) return;
    planReviews().acceptAllOpen(projectId, taskId, reviewId);
    if (reviewStopped(reviewerId) || run.stopped) return;
    const input = recipientInput(run, config);
    if (reviewStopped(reviewerId) || run.stopped) return;
    run.delivering = true;
    let sent: { session_id: string };
    try {
      sent = await deliver(projectId, taskId, reviewId, input, {
        shouldAbort: () => run.stopped || reviewStopped(reviewerId),
        onRecipient: recipient => { recordRecipient(run, recipient.id); },
      });
    } finally {
      run.delivering = false;
    }
    if (!run.recipientSessionId) recordRecipient(run, sent.session_id);
    if (run.stopped) return;
    if (run.turnFinished) return;
    keepAlive = true;
  } catch (error) {
    if (run.stopped || (error instanceof DomainError && /Автоисправление остановлено/.test(error.message))) return;
    throw error;
  } finally {
    if (!keepAlive) cleanupRun(run);
  }
}
