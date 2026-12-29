import type {
  FeedbackAgentSelection,
  FeedbackRun,
  FeedbackRunKind,
  FeedbackScope,
  StartFeedbackRunInput,
} from '../../models/feedback';
import { DomainError } from '../../models/domain-error';
import { broadcast } from '../shared';
import { getProject, groupMembers } from '../projects';
import {
  cancelSession,
  createAgentSession,
  getAgent,
  getSession,
  listAgents,
  resolveAgentChoice,
  runAgentWork,
  sessionTurnActive,
  waitForSessionTurnEnd,
} from '../agents';
import {
  countUnprocessedRaw,
  createRunForActiveCycle,
  failInterruptedRuns,
  getFeedbackRun,
  listFeedbackRuns,
  updateFeedbackRun,
  type FeedbackRunPatch,
} from '../../infrastructure/db/repositories/feedback';
import { ensureActiveCycle } from './cycles';
import { getFeedbackSettings } from './settings';
import { runRetentionCleanup } from './retention';
import { buildAnalyzerBriefing, buildExtractorBriefing } from './prompts';

const RUN_KINDS: readonly FeedbackRunKind[] = ['extract', 'analyze', 'extract_and_analyze'];
const INTERRUPTED_RUN_ERROR = 'Прервано из-за перезапуска сервера';

const EXTRACT_PROMPT = 'Обработай необработанные замечания по брифингу: вызывай get_feedback_raw_batch, затем отправляй результаты через submit_feedback_extraction, пока батчи не закончатся.';
const ANALYZE_PROMPT = 'Проанализируй активный цикл по брифингу: получи сводку через get_feedback_digest, затем предложи улучшения инструкций и скиллов и при необходимости рекомендации.';

interface ResolvedRunAgent {
  agentId: string;
  model: string;
  effort: string;
}

interface RunExecutionState {
  cancelled: boolean;
  activeSessionId: string | null;
}

interface ExecuteRunParams {
  runId: string;
  scope: FeedbackScope;
  scopeId: string;
  kind: FeedbackRunKind;
  cycleId: string;
  extractor: ResolvedRunAgent | null;
  analyzer: ResolvedRunAgent | null;
  state: RunExecutionState;
}

const activeRuns = new Map<string, RunExecutionState>();

function nonEmptyString(value: unknown): string {
  return typeof value === 'string' && value.trim() ? value.trim() : '';
}

function errorMessage(error: unknown): string {
  if (error instanceof Error) return error.message || error.name;
  return String(error);
}

function normalizeSelection(value: unknown, label: string): FeedbackAgentSelection | null {
  if (value === undefined || value === null) return null;
  if (typeof value !== 'object' || Array.isArray(value)) {
    throw new DomainError(`${label} must be an agent selection`, 400);
  }
  const selection = value as Record<string, unknown>;
  const agentId = nonEmptyString(selection.agent_id);
  if (!agentId) throw new DomainError(`${label}.agent_id is required`, 400);
  if (selection.model !== undefined && selection.model !== null && typeof selection.model !== 'string') {
    throw new DomainError(`${label}.model must be a string`, 400);
  }
  if (selection.effort !== undefined && selection.effort !== null && typeof selection.effort !== 'string') {
    throw new DomainError(`${label}.effort must be a string`, 400);
  }
  const model = nonEmptyString(selection.model);
  const effort = nonEmptyString(selection.effort);
  return {
    agent_id: agentId,
    ...(model ? { model } : {}),
    ...(effort ? { effort } : {}),
  };
}

function validateScope(scope: unknown, scopeId: unknown): { scope: FeedbackScope; scopeId: string } {
  if (scope !== 'project' && scope !== 'group') {
    throw new DomainError('Invalid feedback scope', 400);
  }
  const normalizedScopeId = nonEmptyString(scopeId);
  if (!normalizedScopeId) throw new DomainError('scopeId is required', 400);
  const target = getProject(normalizedScopeId);
  if (!target) throw new DomainError('Project not found', 404);
  if (scope === 'project' && target.kind !== 'project') {
    throw new DomainError('Feedback scope target must be a project', 400);
  }
  if (scope === 'group' && target.kind !== 'group') {
    throw new DomainError('Feedback scope target must be a group', 400);
  }
  return { scope, scopeId: normalizedScopeId };
}

function resolveRunAgent(
  role: 'extractor' | 'analyzer',
  scope: FeedbackScope,
  scopeId: string,
  explicit: FeedbackAgentSelection | null,
): ResolvedRunAgent {
  const settings = getFeedbackSettings(scope, scopeId).values;
  const configuredRaw = role === 'extractor' ? settings.extractor_agent : settings.analyzer_agent;
  const configured = configuredRaw ? normalizeSelection(configuredRaw, role) : null;
  const selection = explicit ?? configured;

  let agentId = selection?.agent_id ?? '';
  if (!agentId) {
    const choice = resolveAgentChoice(scopeId, {});
    agentId = nonEmptyString(choice.agentId) || nonEmptyString(listAgents(true)[0]?.id);
  }
  if (!agentId) {
    throw new DomainError(`Feedback ${role} agent is not configured`, 400);
  }
  const agent = getAgent(agentId);
  if (!agent) throw new DomainError(`Agent not found: ${agentId}`, 400);
  return {
    agentId,
    model: nonEmptyString(selection?.model) || nonEmptyString(agent.model),
    effort: nonEmptyString(selection?.effort) || nonEmptyString(agent.reasoning_effort),
  };
}

function notifyRunUpdated(run: Pick<FeedbackRun, 'id' | 'scope' | 'scope_id'>): void {
  broadcast({
    type: 'feedback_updated',
    scope: run.scope,
    scopeId: run.scope_id,
    reason: 'run_updated',
    runId: run.id,
  });
}

function patchRun(runId: string, patch: FeedbackRunPatch): FeedbackRun {
  const updated = updateFeedbackRun(runId, patch);
  notifyRunUpdated(updated);
  return updated;
}

function isRunStopped(runId: string, state: RunExecutionState): boolean {
  if (state.cancelled) return true;
  try {
    const run = getFeedbackRun(runId);
    return !run || run.status !== 'running';
  } catch {
    return state.cancelled;
  }
}

function briefingContext(scope: FeedbackScope, scopeId: string) {
  return scope === 'group'
    ? {
      scope,
      scopeId,
      projects: groupMembers(scopeId).map(project => ({ id: project.id, name: project.name })),
    }
    : { scope, scopeId };
}

function cleanupRetention(): void {
  try {
    runRetentionCleanup();
  } catch (error) {
    console.error('[feedback] retention cleanup after extraction failed:', error);
  }
}

async function stopSessionTurn(sessionId: string): Promise<void> {
  for (let attempt = 0; attempt < 5; attempt++) {
    if (!sessionTurnActive(sessionId)) return;
    // A session that is still booting has no turn to cancel yet; the pipeline re-checks
    // after the turn starts and cancels it then instead of losing the signal during startup.
    try {
      if (getSession(sessionId).status === 'starting') return;
    } catch {
      return;
    }
    try {
      await cancelSession(sessionId);
    } catch (error) {
      console.error('[feedback] failed to cancel feedback session:', error);
      return;
    }
    for (let waited = 0; waited < 80; waited += 10) {
      await new Promise(resolve => setTimeout(resolve, 10));
      if (!sessionTurnActive(sessionId)) return;
    }
  }
}

function sessionMetadata(
  scope: FeedbackScope,
  scopeId: string,
  cycleId: string,
  runId: string,
  briefing: string,
  agent: ResolvedRunAgent,
): Record<string, unknown> {
  return {
    feedback_scope: scope,
    feedback_scope_id: scopeId,
    feedback_cycle_id: cycleId,
    feedback_run_id: runId,
    briefing,
    ...(agent.effort ? { reasoningEffort: agent.effort } : {}),
  };
}

async function runExtractPhase(params: ExecuteRunParams): Promise<'completed' | 'cancelled'> {
  const { runId, scope, scopeId, cycleId, extractor, state } = params;
  if (isRunStopped(runId, state)) return 'cancelled';
  if (!extractor) throw new DomainError('Feedback extractor agent is not configured', 400);
  if (countUnprocessedRaw(scope, scopeId) === 0) {
    cleanupRetention();
    return 'completed';
  }

  const briefing = buildExtractorBriefing(briefingContext(scope, scopeId));
  const session = createAgentSession({
    project_id: scopeId,
    agent_id: extractor.agentId,
    role: 'feedback-extractor',
    policy: 'read-only',
    model: extractor.model,
    title: 'Замечания · Разбор',
    metadata: sessionMetadata(scope, scopeId, cycleId, runId, briefing, extractor),
  });
  state.activeSessionId = session.id;
  patchRun(runId, { extract_session_id: session.id });
  if (isRunStopped(runId, state)) return 'cancelled';

  try {
    await runAgentWork(session.id, [{ type: 'text', text: EXTRACT_PROMPT }]);
    if (isRunStopped(runId, state)) await stopSessionTurn(session.id);
    await waitForSessionTurnEnd(session.id);
  } catch (error) {
    if (isRunStopped(runId, state)) return 'cancelled';
    throw error;
  } finally {
    if (state.activeSessionId === session.id) state.activeSessionId = null;
  }

  if (isRunStopped(runId, state)) return 'cancelled';
  const finished = getSession(session.id);
  if (finished.status === 'error') {
    throw new Error(finished.reason || 'Feedback extractor session failed');
  }
  cleanupRetention();
  return 'completed';
}

async function runAnalyzePhase(params: ExecuteRunParams): Promise<'completed' | 'cancelled'> {
  const { runId, scope, scopeId, cycleId, analyzer, state } = params;
  if (isRunStopped(runId, state)) return 'cancelled';
  if (!analyzer) throw new DomainError('Feedback analyzer agent is not configured', 400);

  const briefing = buildAnalyzerBriefing(briefingContext(scope, scopeId));
  const session = createAgentSession({
    project_id: scopeId,
    agent_id: analyzer.agentId,
    role: 'feedback-analyzer',
    policy: 'read-only',
    model: analyzer.model,
    title: 'Замечания · Анализ',
    metadata: sessionMetadata(scope, scopeId, cycleId, runId, briefing, analyzer),
  });
  state.activeSessionId = session.id;
  patchRun(runId, { analyze_session_id: session.id });
  if (isRunStopped(runId, state)) return 'cancelled';

  try {
    await runAgentWork(session.id, [{ type: 'text', text: ANALYZE_PROMPT }]);
    if (isRunStopped(runId, state)) await stopSessionTurn(session.id);
    await waitForSessionTurnEnd(session.id);
  } catch (error) {
    if (isRunStopped(runId, state)) return 'cancelled';
    throw error;
  } finally {
    if (state.activeSessionId === session.id) state.activeSessionId = null;
  }

  if (isRunStopped(runId, state)) return 'cancelled';
  const finished = getSession(session.id);
  if (finished.status === 'error') {
    throw new Error(finished.reason || 'Feedback analyzer session failed');
  }
  // The analyzer session stays open for the developer's follow-up chat.
  return 'completed';
}

async function executeFeedbackRun(params: ExecuteRunParams): Promise<void> {
  const { runId, kind, state } = params;
  try {
    if (kind === 'extract' || kind === 'extract_and_analyze') {
      const extractResult = await runExtractPhase(params);
      if (extractResult !== 'completed') return;
    }
    if (isRunStopped(runId, state)) return;
    if (kind === 'analyze' || kind === 'extract_and_analyze') {
      const analyzeResult = await runAnalyzePhase(params);
      if (analyzeResult !== 'completed') return;
    }
    if (isRunStopped(runId, state)) return;
    patchRun(runId, { status: 'completed' });
  } catch (error) {
    if (isRunStopped(runId, state)) return;
    try {
      patchRun(runId, { status: 'failed', error: errorMessage(error) });
    } catch (updateError) {
      console.error('[feedback] failed to mark feedback run failed:', updateError);
    }
  } finally {
    if (activeRuns.get(runId) === state) activeRuns.delete(runId);
  }
}

/** Starts extraction/analysis for a scope and returns the running run immediately. */
export async function startFeedbackRun(input: StartFeedbackRunInput): Promise<FeedbackRun> {
  if (!input || typeof input !== 'object' || Array.isArray(input)) {
    throw new DomainError('Invalid feedback run input', 400);
  }
  const { scope, scopeId } = validateScope(input.scope, input.scopeId);
  const kind = input.kind;
  if (!RUN_KINDS.includes(kind)) throw new DomainError('Invalid feedback run kind', 400);

  const extractorInput = normalizeSelection(input.extractor, 'extractor');
  const analyzerInput = normalizeSelection(input.analyzer, 'analyzer');
  const needsExtract = kind === 'extract' || kind === 'extract_and_analyze';
  const needsAnalyze = kind === 'analyze' || kind === 'extract_and_analyze';
  const extractor = needsExtract ? resolveRunAgent('extractor', scope, scopeId, extractorInput) : null;
  const analyzer = needsAnalyze ? resolveRunAgent('analyzer', scope, scopeId, analyzerInput) : null;

  const cycle = ensureActiveCycle(scope, scopeId);
  const run = createRunForActiveCycle({
    scope,
    scope_id: scopeId,
    cycle_id: cycle.id,
    kind,
  });
  notifyRunUpdated(run);

  const state: RunExecutionState = { cancelled: false, activeSessionId: null };
  activeRuns.set(run.id, state);
  const params: ExecuteRunParams = {
    runId: run.id,
    scope,
    scopeId,
    kind,
    cycleId: cycle.id,
    extractor,
    analyzer,
    state,
  };
  setImmediate(() => {
    void executeFeedbackRun(params).catch(error => {
      console.error('[feedback] feedback run execution failed:', error);
    });
  });
  return run;
}

/** Cancels the active turn of a running feedback run and preserves committed batches. */
export async function cancelFeedbackRun(runId: string): Promise<FeedbackRun> {
  const normalizedId = nonEmptyString(runId);
  if (!normalizedId) throw new DomainError('Feedback run not found', 404);
  const run = getFeedbackRun(normalizedId);
  if (!run) throw new DomainError('Feedback run not found', 404);
  if (run.status !== 'running') return run;

  const state = activeRuns.get(normalizedId);
  if (state) state.cancelled = true;
  const sessionId = state?.activeSessionId ?? null;
  if (sessionId) await stopSessionTurn(sessionId);
  return patchRun(normalizedId, { status: 'cancelled' });
}

/** Marks runs left in `running` by a previous server process as failed on startup. */
export function recoverInterruptedFeedbackRuns(): number {
  return failInterruptedRuns(INTERRUPTED_RUN_ERROR);
}

/** Lists feedback runs of a scope (optionally narrowed to one cycle), newest first. */
export function listRuns(scope: FeedbackScope, scopeId: string, cycleId?: string): FeedbackRun[] {
  return listFeedbackRuns(scope, scopeId, cycleId);
}
