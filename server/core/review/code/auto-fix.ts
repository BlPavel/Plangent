import type { CodeFixerPick, CodeReviewAutoFixConfig, CodeReviewAutoFixState } from '@contracts';
import type { RepositoryInfo } from '../../../infrastructure/git/operations';
import type { AgentSession } from '../../agents';
import { createAgentSession, getAgent, getSession, waitForAgentTurn } from '../../agents';
import { getTask } from '../../tasks';
import { effectiveGitSettings, fixerAgent } from '../../settings';
import { repositoryInfo, reviewBase, taskWorktreeChanges } from '../../../infrastructure/git/operations';
import { createReviewStore } from '../../../infrastructure/db/repositories/review/code';
import { broadcast } from '../../shared';
import { activeWorkspace } from '../../workspaces';
import { DomainError } from '../../../models/domain-error';
import { cancelReviewerQueue } from '../kernel/reviewer-queue';
import { moduleDependencies } from '../dependencies';

const FIXER_POLICIES = ['ask', 'allow-edits', 'allow-all'] as const;
type FixerPolicy = typeof FIXER_POLICIES[number];

function optionalText(value: unknown, name: string): string {
  if (value !== undefined && value !== null && typeof value !== 'string') throw new DomainError('Invalid ' + name);
  return typeof value === 'string' ? value.trim() : '';
}

function readFixerPick(value: unknown, name: string): CodeFixerPick {
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw new DomainError('Invalid ' + name);
  const raw = value as Record<string, unknown>;
  if (raw.target !== 'work' && raw.target !== 'new') throw new DomainError('Invalid ' + name + ' target');
  const pick: CodeFixerPick = { target: raw.target };
  const agentId = optionalText(raw.agent_id, name + ' agent');
  if (agentId) {
    if (!getAgent(agentId)) throw new DomainError('Агент-исправитель не найден', 400);
    pick.agent_id = agentId;
  }
  const model = optionalText(raw.model, name + ' model');
  if (model) pick.model = model;
  const effort = optionalText(raw.effort, name + ' effort');
  if (effort) pick.effort = effort;
  if (raw.policy !== undefined && raw.policy !== null) {
    if (typeof raw.policy !== 'string' || !FIXER_POLICIES.includes(raw.policy as FixerPolicy))
      throw new DomainError('Invalid ' + name + ' policy');
    pick.policy = raw.policy as FixerPolicy;
  }
  const config = raw.config;
  if (config !== undefined && config !== null) {
    if (!config || typeof config !== 'object' || Array.isArray(config)
      || Object.values(config).some(item => typeof item !== 'string')) throw new DomainError('Invalid ' + name + ' config');
    if (Object.keys(config).length) pick.config = Object.fromEntries(Object.entries(config).map(([key, item]) => [key, item as string]));
  }
  return pick;
}

/** Validate auto-fix settings at the HTTP boundary; invalid values are rejected with 400. */
export function validateCodeReviewAutoFix(value: unknown): CodeReviewAutoFixConfig | undefined {
  if (value === undefined || value === null) return undefined;
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw new DomainError('Invalid auto_fix');
  const raw = value as Record<string, unknown>;
  if (typeof raw.enabled !== 'boolean') throw new DomainError('Invalid auto_fix enabled');
  const iterations = raw.iterations;
  if (typeof iterations !== 'number' || !Number.isInteger(iterations) || iterations < 1 || iterations > 10)
    throw new DomainError('Invalid auto_fix iterations');
  const config: CodeReviewAutoFixConfig = { ...readFixerPick(raw, 'auto_fix'), enabled: raw.enabled, iterations };
  if (raw.session_mode !== undefined && raw.session_mode !== null) {
    if (raw.session_mode !== 'reuse' && raw.session_mode !== 'fresh') throw new DomainError('Invalid auto_fix session_mode');
    config.session_mode = raw.session_mode;
  }
  if (raw.per_iteration !== undefined && raw.per_iteration !== null) {
    if (!Array.isArray(raw.per_iteration) || raw.per_iteration.length > iterations)
      throw new DomainError('Invalid auto_fix per_iteration');
    config.per_iteration = raw.per_iteration.map(item => readFixerPick(item, 'auto_fix per_iteration'));
  }
  return config;
}

/** Draft findings saved by the given reviewers of the current iteration, including questions. */
export function collectIterationDraftItemIds(reviewId: string, reviewerSessionIds: string[]): string[] {
  const ids = new Set<string>();
  for (const sessionId of reviewerSessionIds) {
    try {
      const saved = getSession(sessionId).metadata.task_review_items;
      if (Array.isArray(saved)) for (const id of saved) if (typeof id === 'string') ids.add(id);
    } catch { /* a stopped or removed reviewer session has no new findings */ }
  }
  if (!ids.size) return [];
  const store = createReviewStore();
  return store.listItems(reviewId)
    .filter(item => ids.has(item.id) && item.author === 'agent' && item.status === 'draft' && !item.closed && !item.outdated)
    .map(item => item.id);
}

/** Cards that need a developer decision after a fixer round. */
export function unresolvedDecisionSummary(reviewId: string, itemIds: string[]): { needsDecision: number; summary: string } {
  const wanted = new Set(itemIds);
  const store = createReviewStore();
  const items = store.listItems(reviewId).filter(item => wanted.has(item.id) && item.status === 'needs_decision' && !item.closed);
  const summary = items.map((item, index) => {
    const messages = store.listMessages(reviewId, item.id).filter(message => message.author === 'agent');
    const last = messages.at(-1);
    const kind = last && ['disagree', 'options', 'questions'].includes(last.kind) ? last.kind : 'question';
    const detail = last?.text || item.answer || item.text;
    const options = last?.options?.length ? ` (${last.options.map(option => option.label).join(' | ')})` : '';
    const where = item.file ? `${item.file}${item.line_start ? ':' + item.line_start : ''}` : 'general';
    return `${index + 1}. ${kind} · ${where}: ${item.text}${detail && detail !== item.text ? ` — ${detail}` : ''}${options}`;
  }).join('\n');
  return { needsDecision: items.length, summary };
}

/** Detect that the review’s working tree no longer has any changes for its range. */
export async function hasReviewDiff(input: {
  taskId?: string | null; root: string; mode?: 'task' | 'worktree' | 'branch'; ref?: string;
}): Promise<boolean> {
  const mode = input.mode ?? 'task';
  let base: string | null = null;
  if (mode === 'task') {
    base = input.taskId ? getTask(input.taskId)?.base_commit ?? null : null;
    const info = await repositoryInfo(input.root);
    // Without Git or a recorded baseline the task review reads reports instead of a diff.
    if (!info || !base) return true;
  } else {
    if (mode === 'branch' && !input.ref?.trim()) throw new DomainError('Выберите ветку для сравнения');
    const info = await repositoryInfo(input.root);
    if (!info) throw new DomainError('Для ревью нужен Git-репозиторий');
    base = await reviewBase(input.root, mode === 'branch' ? input.ref : undefined).catch(error => {
      throw new DomainError(error instanceof Error && /Ветка не найдена|первый коммит/.test(error.message)
        ? error.message : 'Не удалось определить общую базу для ревью');
    });
  }
  const changes = await taskWorktreeChanges(input.root, base);
  return changes.length > 0;
}

/** The task/review must stay open and the checkout must keep the branch and HEAD captured at launch. */
export async function assertReviewInvariants(input: {
  projectId: string; taskId?: string | null; reviewId?: string | null; root: string; captured: RepositoryInfo | null;
}): Promise<void> {
  if (input.reviewId) {
    const review = createReviewStore().getReview(input.reviewId);
    if (!review || review.project_id !== input.projectId || review.status !== 'open')
      throw new DomainError('Ревью закрыто или не найдено', 409);
  }
  if (input.taskId) {
    const task = getTask(input.taskId);
    if (!task || task.closed_at || task.status === 'done') throw new DomainError('Работа закрыта или не найдена', 409);
  }
  const current = await repositoryInfo(input.root);
  const before = input.captured;
  if ((before?.branch ?? null) !== (current?.branch ?? null) || (before?.head ?? null) !== (current?.head ?? null))
    throw new DomainError('Ветка или HEAD изменились; цикл автоисправления остановлен', 409);
}

/** Send a queue fix round to a fresh fixer chat bound to the task workspace. */
export async function sendQueueFixRound(
  projectId: string,
  taskId: string,
  reviewId: string,
  fixerSessionId: string,
  itemIds: string[],
  options?: { cancelled?: () => boolean },
): Promise<void> {
  const workspaceId = activeWorkspace(taskId)?.id;
  const { reviews } = await import('./reviews');
  await reviews(workspaceId, taskId).sendRound(projectId, reviewId, fixerSessionId, '', itemIds, options);
}

export interface AutoFixBatchResult {
  sessionIds: string[];
  ok: boolean;
}

export interface AutoFixRun {
  readonly reviewId: string;
  readonly projectId: string;
  readonly taskId?: string | null;
  readonly workspaceId?: string | null;
  readonly config: CodeReviewAutoFixConfig;
  readonly mode: 'task' | 'worktree' | 'branch';
  readonly ref?: string;
  readonly root: string;
  readonly captured: RepositoryInfo | null;
  readonly launchReviewers: (iteration: number, run: AutoFixRun) => Promise<boolean>;
  state: CodeReviewAutoFixState;
  cancelled: boolean;
  lastFixer?: { sessionId: string; key: string };
  readonly batchWaiters: Map<number, (result: AutoFixBatchResult) => void>;
  readonly batchResults: Map<number, AutoFixBatchResult>;
  readonly abortWaiters: Set<() => void>;
  readonly reviewerSessions: Set<string>;
  reportBatch: (iteration: number, sessionIds: string[], ok: boolean) => void;
  waitBatch: (iteration: number) => Promise<AutoFixBatchResult>;
}

export interface AutoFixRunContext {
  reviewId: string;
  projectId: string;
  taskId?: string | null;
  workspaceId?: string | null;
  config: CodeReviewAutoFixConfig;
  mode: 'task' | 'worktree' | 'branch';
  ref?: string;
  root: string;
  captured: RepositoryInfo | null;
  launchReviewers: (iteration: number, run: AutoFixRun) => Promise<boolean>;
}

const activeRuns = new Map<string, AutoFixRun>();
const finalStates = new Map<string, CodeReviewAutoFixState>();
const CANCELLED = Symbol('auto-fix-cancelled');

function snapshotState(run: AutoFixRun): CodeReviewAutoFixState {
  return { ...run.state };
}

function publishState(run: AutoFixRun, patch: Partial<CodeReviewAutoFixState>, force = false) {
  const next: CodeReviewAutoFixState = { ...run.state, ...patch };
  if (!force && JSON.stringify(next) === JSON.stringify(run.state)) return;
  run.state = next;
  finalStates.set(run.reviewId, snapshotState(run));
  broadcast({ type: 'code_review_updated', projectId: run.projectId, reviewId: run.reviewId, autoFix: snapshotState(run) });
}

export function getAutoFixState(reviewId: string): CodeReviewAutoFixState | null {
  const active = activeRuns.get(reviewId);
  if (active) return snapshotState(active);
  const saved = finalStates.get(reviewId);
  return saved ? { ...saved } : null;
}

export function cancelAutoFix(reviewId: string): void {
  const run = activeRuns.get(reviewId);
  if (!run || run.cancelled) return;
  run.cancelled = true;
  for (const sessionId of run.reviewerSessions) cancelReviewerQueue(sessionId);
  publishState(run, { phase: 'stopped', reason: 'Остановлено разработчиком' });
  for (const abort of [...run.abortWaiters]) abort();
  for (const waiter of [...run.batchWaiters.values()]) waiter({ sessionIds: [], ok: false });
}

function resolveFixerPolicy(projectId: string, pick: CodeFixerPick): FixerPolicy {
  const raw = pick.policy ?? (effectiveGitSettings(projectId).values.fixer_agent_policy || 'allow-all');
  if (!FIXER_POLICIES.includes(raw as FixerPolicy)) throw new DomainError('Invalid policy');
  return raw as FixerPolicy;
}

function existingSession(id: string): AgentSession | undefined {
  try { return getSession(id); } catch { return undefined; }
}

async function ensureFixerSession(run: AutoFixRun, pick: CodeFixerPick, iteration: number): Promise<AgentSession> {
  const task = run.taskId ? getTask(run.taskId) : null;
  if (run.taskId && (!task || task.closed_at || task.status === 'done')) throw new DomainError('Работа закрыта или не найдена', 409);
  const chosen = fixerAgent(run.projectId, { agentId: pick.agent_id, model: pick.model, effort: pick.effort });
  const agent = getAgent(chosen.agentId);
  if (!agent) throw new DomainError('Агент-исправитель не найден', 400);
  const model = chosen.model || agent.model;
  const effort = chosen.effort || agent.reasoning_effort;
  const policy = resolveFixerPolicy(run.projectId, pick);
  const config = Object.fromEntries(Object.entries(pick.config ?? {}).sort(([a], [b]) => a.localeCompare(b)));
  const key = JSON.stringify({ agentId: agent.id, model, effort, policy, config });
  const isErrand = task?.kind === 'errand';
  const fresh = run.config.session_mode === 'fresh';
  if (pick.target === 'work' && task) {
    // The errand chat is fixed; a task uses its task-chat, created on first need (replaced only for fresh later rounds).
    run.lastFixer = undefined;
    const session = await moduleDependencies.work.ensureTaskChat(run.projectId, task.id, {
      agent_id: pick.agent_id, model: pick.model, reasoning_effort: pick.effort, policy,
      config: pick.config, replace: !isErrand && fresh && iteration > 1,
    });
    return existingSession(session.id) ?? session;
  }
  const reuse = !fresh && run.lastFixer?.key === key ? existingSession(run.lastFixer.sessionId) : undefined;
  if (reuse) return reuse;
  let session: AgentSession;
  if (task && !isErrand) {
    session = await moduleDependencies.work.ensureTaskChat(run.projectId, task.id, {
      agent_id: pick.agent_id, model: pick.model, reasoning_effort: pick.effort, policy,
      config: pick.config, replace: true,
    });
  } else {
    session = createAgentSession({
      project_id: run.projectId, task_id: task?.id ?? null, agent_id: agent.id, model,
      role: 'code-fixer', policy, config: pick.config,
      title: (task ? task.key : 'Код') + ' · Исправление',
      metadata: {
        ...(run.workspaceId ? { workspace_id: run.workspaceId } : {}),
        ...(effort ? { reasoningEffort: effort } : {}),
      },
    });
  }
  run.lastFixer = { sessionId: session.id, key };
  return existingSession(session.id) ?? session;
}

async function raceAbort<T>(run: AutoFixRun, promise: Promise<T>): Promise<T | typeof CANCELLED> {
  if (run.cancelled) return CANCELLED;
  let abort = () => {};
  const aborted = new Promise<typeof CANCELLED>(resolve => {
    abort = () => resolve(CANCELLED);
    run.abortWaiters.add(abort);
  });
  try {
    return await Promise.race([promise, aborted]);
  } finally {
    run.abortWaiters.delete(abort);
  }
}

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function finishRun(run: AutoFixRun, phase: CodeReviewAutoFixState['phase'], reason?: string) {
  const effectivePhase = run.cancelled && phase !== 'stopped' ? 'stopped' : phase;
  publishState(run, { iteration: run.state.iteration, phase: effectivePhase, reason: effectivePhase === 'stopped' ? 'Остановлено разработчиком' : reason });
  if (activeRuns.get(run.reviewId) === run) activeRuns.delete(run.reviewId);
  finalStates.set(run.reviewId, snapshotState(run));
}

async function invariantProblem(run: AutoFixRun): Promise<string | null> {
  try {
    await assertReviewInvariants({ projectId: run.projectId, taskId: run.taskId, reviewId: run.reviewId, root: run.root, captured: run.captured });
    return null;
  } catch (error) {
    return errorText(error);
  }
}

async function executeAutoFix(run: AutoFixRun) {
  try {
    let iteration = 1;
    for (;;) {
      const batch = await waitBatch(run, iteration);
      if (run.cancelled) return finishRun(run, 'stopped');
      if (!batch.ok) return finishRun(run, 'error', 'Ревьюер завершился с ошибкой или был отменён');
      const invariant = await invariantProblem(run);
      if (run.cancelled) return finishRun(run, 'stopped');
      if (invariant) return finishRun(run, 'error', invariant);
      const itemIds = collectIterationDraftItemIds(run.reviewId, batch.sessionIds);
      if (!itemIds.length) return finishRun(run, 'done');
      const pick = run.config.per_iteration?.[iteration - 1] ?? run.config;
      let session: AgentSession;
      try { session = await ensureFixerSession(run, pick, iteration); }
      catch (error) {
        if (run.cancelled) return finishRun(run, 'stopped');
        return finishRun(run, 'error', errorText(error));
      }
      if (run.cancelled) return finishRun(run, 'stopped');
      publishState(run, { iteration, phase: 'fixing', fixer_session_id: session.id, reason: undefined });
      const turn = waitForAgentTurn(session.id, 60 * 60 * 1000);
      let ended: AgentSession;
      try {
        const work = (async () => {
          const { reviews } = await import('./reviews');
          await reviews(run.workspaceId ?? undefined, run.taskId ?? undefined).sendRound(
            run.projectId, run.reviewId, session.id, '', itemIds, { cancelled: () => run.cancelled },
          );
          return await turn.result;
        })();
        const outcome = await raceAbort(run, work);
        if (outcome === CANCELLED) return finishRun(run, 'stopped');
        ended = outcome;
      } catch (error) {
        if (run.cancelled) return finishRun(run, 'stopped');
        return finishRun(run, 'error', errorText(error));
      } finally {
        turn.dispose();
      }
      if (run.cancelled) return finishRun(run, 'stopped');
      if (ended.status === 'error') return finishRun(run, 'error', ended.reason || 'Исправитель завершился с ошибкой');
      const decisions = unresolvedDecisionSummary(run.reviewId, itemIds);
      if (decisions.needsDecision > 0) return finishRun(run, 'needs_decision', decisions.summary);
      if (iteration >= run.config.iterations) return finishRun(run, 'done');
      iteration += 1;
      const nextInvariant = await invariantProblem(run);
      if (run.cancelled) return finishRun(run, 'stopped');
      if (nextInvariant) return finishRun(run, 'error', nextInvariant);
      let hasChanges: boolean;
      try { hasChanges = await hasReviewDiff({ taskId: run.taskId, root: run.root, mode: run.mode, ref: run.ref }); }
      catch (error) {
        if (run.cancelled) return finishRun(run, 'stopped');
        return finishRun(run, 'error', errorText(error));
      }
      if (run.cancelled) return finishRun(run, 'stopped');
      if (!hasChanges) return finishRun(run, 'done');
      publishState(run, { iteration, phase: 'reviewing', reason: undefined });
      try {
        const launched = await run.launchReviewers(iteration, run);
        if (!launched) return finishRun(run, 'done');
      } catch (error) {
        if (run.cancelled) return finishRun(run, 'stopped');
        return finishRun(run, 'error', errorText(error));
      }
    }
  } catch (error) {
    if (run.cancelled) finishRun(run, 'stopped');
    else finishRun(run, 'error', errorText(error));
  } finally {
    if (activeRuns.get(run.reviewId) === run) activeRuns.delete(run.reviewId);
    finalStates.set(run.reviewId, snapshotState(run));
  }
}

function waitBatch(run: AutoFixRun, iteration: number): Promise<AutoFixBatchResult> {
  const saved = run.batchResults.get(iteration);
  if (saved) {
    run.batchResults.delete(iteration);
    return Promise.resolve(saved);
  }
  return new Promise<AutoFixBatchResult>(resolve => {
    let settled = false;
    const finish = (result: AutoFixBatchResult) => {
      if (settled) return;
      settled = true;
      run.batchWaiters.delete(iteration);
      run.abortWaiters.delete(abort);
      resolve(result);
    };
    const abort = () => finish({ sessionIds: [], ok: false });
    run.batchWaiters.set(iteration, finish);
    run.abortWaiters.add(abort);
    if (run.cancelled) abort();
  });
}

export function registerAutoFixRun(options: AutoFixRunContext): AutoFixRun {
  if (activeRuns.has(options.reviewId)) throw new DomainError('Автоисправление ревью уже выполняется', 409);
  const run: AutoFixRun = {
    ...options,
    state: { review_id: options.reviewId, iteration: 1, max_iterations: options.config.iterations, phase: 'reviewing', fixer_session_id: null },
    cancelled: false,
    batchWaiters: new Map(),
    batchResults: new Map(),
    abortWaiters: new Set(),
    reviewerSessions: new Set(),
    reportBatch(iteration, sessionIds, ok) {
      for (const id of sessionIds) run.reviewerSessions.add(id);
      const result = { sessionIds: [...sessionIds], ok };
      const waiter = run.batchWaiters.get(iteration);
      if (waiter) waiter(result);
      else run.batchResults.set(iteration, result);
    },
    waitBatch(iteration) { return waitBatch(run, iteration); },
  };
  activeRuns.set(run.reviewId, run);
  finalStates.set(run.reviewId, snapshotState(run));
  publishState(run, {}, true);
  void executeAutoFix(run);
  return run;
}
