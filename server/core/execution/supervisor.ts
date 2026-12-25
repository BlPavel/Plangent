import { v4 as uuidv4 } from 'uuid';
import { DomainError } from '../../models/domain-error';
import type {
  AgentSession,
  ExecutionPolicy,
  OrchestratorQueueSession,
  OrchestratorSessionStatus,
  QueueSessionMode,
  TaskDeviation,
} from '../../models';
import {
  cancelSession as cancelChat,
  createAgentSession as createChat,
  getAgent,
  getSession,
  history,
  markAgentWorkFinished,
  onAgentEvent,
  runAgentWork,
} from '../agents';
import { resolveQueueOrchestratorInstruction } from '../settings';
import { getLatestPlan, parsePlanSteps } from '../preparation';
import { effectiveGitSettings, orchestratorAgent } from '../settings';
import { getTask } from '../tasks';
import { countRunDeviations, listTaskDeviations, recordTaskDeviations } from './deviations';
import type { DeviationInput } from './deviations';
import type { Orchestrator } from './orchestrator';

export const MAX_INTERVENTIONS_PER_STEP = 3;

export type IncidentTrigger = 'request_help' | 'turn_end_no_report' | 'agent_error' | 'manual_retry';

export type SupervisorDecision =
  | { kind: 'reply'; message: string; deviation?: DeviationInput }
  | { kind: 'complete'; summary: string; deviation?: DeviationInput }
  | { kind: 'restart'; reason: string; deviation?: DeviationInput }
  | { kind: 'skip'; reason: string; deviation: DeviationInput }
  | { kind: 'escalate'; summary: string; options?: string[] };

export interface StepIncidentLogEvent {
  seq: number;
  type: string;
  payload: Record<string, unknown>;
  createdAt: string;
}

export interface StepIncidentLog {
  step: {
    id: string;
    kind: 'steps' | 'review';
    points: string[];
    status: OrchestratorSessionStatus;
    reason?: string;
    queueMode: QueueSessionMode;
    permissionPolicy: ExecutionPolicy;
    orchestratorAttempts: number;
    chatSessionId?: string;
  };
  trigger?: IncidentTrigger;
  reason?: string;
  events: StepIncidentLogEvent[];
  deviations: TaskDeviation[];
}

type IncidentState = 'queued' | 'active' | 'applying' | 'done' | 'failed' | 'cancelled';

interface Incident {
  id: string;
  session: OrchestratorQueueSession;
  trigger: IncidentTrigger;
  reason: string;
  state: IncidentState;
  decisionApplied: boolean;
  /** Exact prompt text of the incident turn; used to bind events to its actual start. */
  prompt?: string;
  finished: Promise<void>;
  resolveFinished: () => void;
}

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function makeIncident(session: OrchestratorQueueSession, trigger: IncidentTrigger, reason: string): Incident {
  let resolveFinished!: () => void;
  const finished = new Promise<void>(resolve => { resolveFinished = resolve; });
  return { id: uuidv4(), session, trigger, reason, state: 'queued', decisionApplied: false, finished, resolveFinished };
}

function validateDeviationInput(deviation: unknown, label: string): void {
  const item = deviation as Partial<DeviationInput> | null;
  if (!item || typeof item !== 'object'
    || typeof item.summary !== 'string' || !item.summary.trim()
    || typeof item.reason !== 'string' || !item.reason.trim()) {
    throw new DomainError(`${label} requires non-empty summary and reason`);
  }
  if (item.projectId !== undefined && (typeof item.projectId !== 'string' || !item.projectId.trim())) {
    throw new DomainError(`${label} project_id must be a non-empty string`);
  }
}

function validateDecision(decision: SupervisorDecision): void {
  if (!decision || typeof decision !== 'object') throw new DomainError('Invalid supervisor decision');
  const nonEmpty = (value: unknown) => typeof value === 'string' && value.trim().length > 0;
  switch (decision.kind) {
    case 'reply':
      if (!nonEmpty(decision.message)) throw new DomainError('reply_to_step requires a non-empty message');
      break;
    case 'complete':
      if (!nonEmpty(decision.summary)) throw new DomainError('complete_queue_step requires a non-empty summary');
      break;
    case 'restart':
      if (!nonEmpty(decision.reason)) throw new DomainError('restart_queue_step requires a non-empty reason');
      break;
    case 'skip':
      if (!nonEmpty(decision.reason)) throw new DomainError('skip_queue_step requires a non-empty reason');
      if (!decision.deviation) throw new DomainError('skip_queue_step requires a deviation');
      break;
    case 'escalate':
      if (!nonEmpty(decision.summary)) throw new DomainError('escalate_to_developer requires a non-empty summary');
      if (decision.options !== undefined && (!Array.isArray(decision.options)
        || decision.options.some(option => typeof option !== 'string' || !option.trim()))) {
        throw new DomainError('escalate_to_developer options must be non-empty strings');
      }
      break;
    default:
      throw new DomainError('Unknown supervisor decision');
  }
  const deviation = 'deviation' in decision ? decision.deviation : undefined;
  if (deviation !== undefined) validateDeviationInput(deviation, decision.kind);
}

/**
 * On-demand LLM supervisor of one queue run: serializes incidents through a single lazy
 * read-only chat, enforces the intervention limit and escalates on its own failure.
 */
export class QueueSupervisor {
  private incidents: Incident[] = [];
  private activeIncident?: Incident;
  private incidentTurnActive = false;
  private draining = false;
  private disposed = false;
  private currentOrchestratorSessionId?: string;
  private readonly offTurnEnd: () => void;
  private readonly offErrorState: () => void;
  private readonly offTurnStart: () => void;
  private handoff?: { chatId: string; parentTaskId: string; targetProjectIds: string[]; escalated?: string };

  constructor(private readonly orchestrator: Orchestrator) {
    this.offTurnStart = onAgentEvent('turn_start', (id: string, text: string) => this.onOrchestratorTurnStart(id, text));
    this.offTurnEnd = onAgentEvent('turn_end', (id: string) => this.onOrchestratorEvent(id, 'turn_end'));
    this.offErrorState = onAgentEvent('error-state', (id: string, reason: string) => this.onOrchestratorEvent(id, 'error-state', reason));
  }

  private get queue() { return this.orchestrator.queue; }

  beginHandoff(chatId: string, parentTaskId: string, targetProjectIds: string[]): void {
    this.handoff = { chatId, parentTaskId, targetProjectIds };
  }

  endHandoff(chatId: string): { escalated?: string } | undefined {
    const current = this.handoff;
    if (!current || current.chatId !== chatId) return undefined;
    this.handoff = undefined;
    return { ...(current.escalated ? { escalated: current.escalated } : {}) };
  }

  private get configuredOrchestratorSessionId(): string | undefined {
    return this.currentOrchestratorSessionId ?? this.queue.orchestratorSessionId;
  }

  /** Deviations saved by the executors and the orchestrator during the current run. */
  get runDeviationsCount(): number {
    return countRunDeviations(this.queue.taskId, this.orchestrator.runStepSessionIds, this.queue.orchestratorSessionId);
  }

  isOrchestratorEnabled(): boolean {
    const configured = this.queue.orchestrator?.enabled;
    if (typeof configured === 'boolean') return configured;
    try {
      return effectiveGitSettings(this.queue.projectId).values.orchestrator_enabled === true;
    } catch {
      return false;
    }
  }

  /** The orchestrator agent and model choice: the queue override, then the project cascade. */
  agentChoice(): { agentId: string; model: string; effort: string } {
    const config = this.queue.orchestrator;
    return orchestratorAgent(this.queue.projectId, config
      ? { agentId: config.agentId, model: config.model, effort: config.reasoningEffort }
      : undefined);
  }

  async handleIncident(session: OrchestratorQueueSession, trigger: IncidentTrigger, reason: string): Promise<void> {
    if (this.disposed) return;
    if ((session.kind ?? 'steps') !== 'steps' || session.queueMode === 'review_first') {
      this.orchestrator.waitForDeveloper(session, reason);
      return;
    }
    if (!this.isOrchestratorEnabled() || (session.orchestratorAttempts ?? 0) >= MAX_INTERVENTIONS_PER_STEP) {
      this.orchestrator.waitForDeveloper(session, reason);
      return;
    }
    if (trigger === 'manual_retry' ? session.status !== 'waiting_for_developer' : session.status !== 'running') return;
    if (this.incidents.some(incident => incident.session.id === session.id && ['queued', 'active'].includes(incident.state))) return;
    this.orchestrator.setOrchestrating(session);
    const incident = makeIncident(session, trigger, reason);
    this.incidents.push(incident);
    void this.drain();
  }

  async applyDecision(orchestratorSessionId: string, stepSessionId: string, decision: SupervisorDecision): Promise<void> {
    validateDecision(decision);
    if (this.handoff && this.handoff.chatId === orchestratorSessionId) {
      if (decision.kind === 'escalate') {
        this.handoff.escalated = decision.summary;
        return;
      }
      throw new DomainError('Нет активного инцидента для этого шага');
    }
    const incident = this.activeIncident;
    if (this.disposed || !incident || incident.state !== 'active' || !this.incidentTurnActive
      || incident.session.id !== stepSessionId
      || !this.configuredOrchestratorSessionId || orchestratorSessionId !== this.configuredOrchestratorSessionId) {
      throw new DomainError('Нет активного инцидента для этого шага');
    }
    // Claim the incident synchronously, before any mutation or await: concurrent calls are rejected here.
    incident.state = 'applying';
    incident.decisionApplied = true;
    const session = incident.session;
    const deviation = 'deviation' in decision ? decision.deviation : undefined;
    try {
      if (deviation) {
        recordTaskDeviations({
          taskId: this.queue.taskId,
          stepIds: session.points ?? [],
          planVersion: getLatestPlan(this.queue.taskId)?.version ?? null,
          source: 'orchestrator',
          ...(session.sessionId ? { stepSessionId: session.sessionId } : {}),
          orchestratorSessionId,
          items: [deviation],
        });
      }
      session.orchestratorAttempts = (session.orchestratorAttempts ?? 0) + 1;
      this.orchestrator.save();
      switch (decision.kind) {
        case 'reply': await this.orchestrator.reply(session, decision.message); break;
        case 'complete': await this.orchestrator.complete(session, decision.summary); break;
        case 'restart': await this.orchestrator.restart(session, decision.reason); break;
        case 'skip': await this.orchestrator.skip(session, decision.reason); break;
        case 'escalate': this.orchestrator.escalate(session, decision.summary, decision.options); break;
      }
      incident.state = 'done';
    } catch (error) {
      incident.state = 'failed';
      try { this.orchestrator.waitForDeveloper(session, `Ошибка оркестратора: ${errorMessage(error)}`); } catch { /* keep the original failure */ }
      throw error;
    } finally {
      this.incidentTurnActive = false;
      if (this.activeIncident === incident) this.activeIncident = undefined;
      incident.resolveFinished();
    }
  }

  recordIncidentDeviation(orchestratorSessionId: string, stepSessionId: string, deviation: DeviationInput, projectId?: string): TaskDeviation {
    if (this.handoff && this.handoff.chatId === orchestratorSessionId) {
      validateDeviationInput(deviation, 'record_deviation');
      if (projectId !== undefined && (typeof projectId !== 'string' || !projectId.trim())) {
        throw new DomainError('record_deviation project_id must be a non-empty string');
      }
      const item: DeviationInput = {
        ...deviation,
        ...((projectId ?? deviation.projectId) ? { projectId: projectId ?? deviation.projectId } : {}),
      };
      const [recorded] = recordTaskDeviations({
        taskId: this.handoff.parentTaskId,
        stepIds: [],
        planVersion: getLatestPlan(this.handoff.parentTaskId)?.version ?? null,
        source: 'orchestrator',
        orchestratorSessionId,
        items: [item],
      });
      return recorded;
    }
    const incident = this.activeIncident;
    if (this.disposed || !incident || incident.state !== 'active' || !this.incidentTurnActive
      || incident.session.id !== stepSessionId
      || !this.configuredOrchestratorSessionId || orchestratorSessionId !== this.configuredOrchestratorSessionId) {
      throw new DomainError('Нет активного инцидента для этого шага');
    }
    validateDeviationInput(deviation, 'record_deviation');
    if (projectId !== undefined && (typeof projectId !== 'string' || !projectId.trim())) {
      throw new DomainError('record_deviation project_id must be a non-empty string');
    }
    const item: DeviationInput = {
      ...deviation,
      ...((projectId ?? deviation.projectId) ? { projectId: projectId ?? deviation.projectId } : {}),
    };
    const session = incident.session;
    const [recorded] = recordTaskDeviations({
      taskId: this.queue.taskId,
      stepIds: session.points ?? [],
      planVersion: getLatestPlan(this.queue.taskId)?.version ?? null,
      source: 'orchestrator',
      ...(session.sessionId ? { stepSessionId: session.sessionId } : {}),
      orchestratorSessionId,
      items: [item],
    });
    return recorded;
  }

  getStepLog(orchestratorSessionId: string, stepSessionId: string, limit = 50): StepIncidentLog {
    if (!this.configuredOrchestratorSessionId || orchestratorSessionId !== this.configuredOrchestratorSessionId) {
      throw new DomainError('Сессия оркестратора не найдена');
    }
    const session = this.orchestrator.sessions().find(item => item.id === stepSessionId);
    if (!session) throw new DomainError('Шаг очереди не найден', 404);
    const max = typeof limit === 'number' && Number.isFinite(limit) && limit > 0 ? Math.min(Math.floor(limit), 200) : 50;
    let events: StepIncidentLogEvent[] = [];
    if (session.sessionId) {
      try {
        events = history(session.sessionId).slice(-max).map(event => ({
          seq: event.seq, type: event.type, payload: event.payload, createdAt: event.created_at,
        }));
      } catch {
        events = [];
      }
    }
    const incident = [this.activeIncident, ...this.incidents]
      .find(item => item && item.session.id === stepSessionId && ['queued', 'active', 'applying'].includes(item.state));
    return {
      step: {
        id: session.id,
        kind: session.kind === 'review' ? 'review' : 'steps',
        points: session.points ?? [],
        status: session.status,
        ...(session.reason !== undefined ? { reason: session.reason } : {}),
        queueMode: session.queueMode,
        permissionPolicy: session.permissionPolicy,
        orchestratorAttempts: session.orchestratorAttempts ?? 0,
        ...(session.sessionId ? { chatSessionId: session.sessionId } : {}),
      },
      ...(incident ? { trigger: incident.trigger, reason: incident.reason } : {}),
      events,
      deviations: listTaskDeviations(this.queue.taskId, { status: 'open' }),
    };
  }

  cancelStepIncident(stepQueueId: string): void {
    const cancelled = this.incidents.filter(incident => incident.session.id === stepQueueId
      && (incident.state === 'queued' || incident.state === 'active'));
    for (const incident of cancelled) {
      incident.state = 'cancelled';
      if (this.activeIncident === incident) {
        this.activeIncident = undefined;
        this.incidentTurnActive = false;
      }
      incident.resolveFinished();
    }
    if (cancelled.length) this.incidents = this.incidents.filter(incident => !cancelled.includes(incident));
  }

  async dispose(reason?: string): Promise<void> {
    void reason;
    if (this.disposed) return;
    this.disposed = true;
    this.offTurnEnd();
    this.offErrorState();
    this.offTurnStart();
    for (const incident of this.incidents) {
      if (incident.state === 'queued' || incident.state === 'active') incident.state = 'cancelled';
      incident.resolveFinished();
    }
    this.incidents = [];
    this.activeIncident = undefined;
    this.incidentTurnActive = false;
    this.handoff = undefined;
    const chatId = this.configuredOrchestratorSessionId;
    if (chatId) {
      try {
        const chat = getSession(chatId);
        if (['starting', 'thinking'].includes(chat.status)) void cancelChat(chatId).catch(() => {});
        markAgentWorkFinished(chatId);
        if (chat.status === 'starting') {
          // A booting chat writes its metadata after the start; mark it again when its turn begins.
          let timer: ReturnType<typeof setTimeout> | undefined;
          const offs: (() => void)[] = [];
          const stop = () => {
            if (timer) clearTimeout(timer);
            for (const off of offs) off();
          };
          const remark = (id: string) => {
            if (id !== chatId) return;
            stop();
            try {
              markAgentWorkFinished(chatId);
              void cancelChat(chatId).catch(() => {});
            } catch { /* chat deleted */ }
          };
          offs.push(onAgentEvent('thinking', remark));
          offs.push(onAgentEvent('turn_end', remark));
          offs.push(onAgentEvent('error-state', remark));
          timer = setTimeout(stop, 5000);
          timer.unref?.();
        }
      } catch { /* chat deleted */ }
    }
  }

  private async drain(): Promise<void> {
    if (this.draining) return;
    this.draining = true;
    try {
      while (!this.disposed) {
        const incident = this.incidents.find(item => item.state === 'queued');
        if (!incident) return;
        await this.processIncident(incident);
      }
    } finally {
      this.draining = false;
    }
  }

  private async processIncident(incident: Incident): Promise<void> {
    if (incident.state !== 'queued' || this.disposed) return;
    incident.state = 'active';
    this.activeIncident = incident;
    let chatId: string;
    try {
      chatId = await this.ensureOrchestratorChat();
    } catch (error) {
      if (incident.state === 'active') this.failFast(incident, `Ошибка оркестратора: ${errorMessage(error)}`);
      return;
    }
    if (this.disposed || incident.state !== 'active') return;
    try {
      await this.waitForChatIdle(chatId);
    } catch (error) {
      if (incident.state === 'active' && !this.disposed) this.failFast(incident, `Ошибка оркестратора: ${errorMessage(error)}`);
      return;
    }
    if (this.disposed || incident.state !== 'active') return;
    // A prompt may be queued behind a developer turn: activate handlers only when this incident's
    // turn really starts, so the tail of a user turn cannot fail-fast the FIFO.
    const prompt = this.incidentPrompt(incident);
    incident.prompt = prompt;
    try {
      await runAgentWork(chatId, [{ type: 'text', text: prompt }]);
    } catch (error) {
      if (incident.state === 'active' && !incident.decisionApplied) {
        this.incidentTurnActive = false;
        this.failFast(incident, `Ошибка оркестратора: ${errorMessage(error)}`);
      }
      return;
    }
    if (incident.state === 'active' && !this.disposed) await incident.finished;
  }

  private async ensureOrchestratorChat(): Promise<string> {
    const existing = this.queue.orchestratorSessionId;
    if (existing) {
      try {
        getSession(existing);
        this.currentOrchestratorSessionId = existing;
        return existing;
      } catch { /* deleted chat: create a new one */ }
    }
    const choice = this.agentChoice();
    if (!getAgent(choice.agentId)) throw new DomainError('Агент оркестратора не найден');
    const task = getTask(this.queue.taskId);
    const chat = createChat({
      project_id: this.queue.projectId,
      task_id: this.queue.taskId,
      agent_id: choice.agentId,
      model: choice.model,
      role: 'queue-orchestrator',
      policy: 'read-only',
      title: `${task?.key ?? this.queue.taskId} · Оркестратор очереди`,
      metadata: { reasoningEffort: choice.effort, briefing: this.orchestratorBriefing() },
    });
    this.currentOrchestratorSessionId = chat.id;
    this.queue.orchestratorSessionId = chat.id;
    this.orchestrator.save();
    return chat.id;
  }

  private orchestratorBriefing(): string {
    const instruction = resolveQueueOrchestratorInstruction(this.queue.projectId);
    const deviations = listTaskDeviations(this.queue.taskId, { status: 'open' });
    const journal = deviations.length
      ? deviations.map(item => `- ${item.id} [${item.source}] steps ${item.stepIds.join(', ') || '—'}: ${item.summary} — ${item.reason}`).join('\n')
      : 'No open deviations.';
    return `${instruction}\n\n# Open deviations from the plan\n${journal}`;
  }

  private incidentPrompt(incident: Incident): string {
    const session = incident.session;
    const task = getTask(this.queue.taskId);
    const steps = parsePlanSteps(getLatestPlan(this.queue.taskId)?.content ?? '');
    const points = session.points ?? [];
    const stepList = points.map(point => `- ${point}. ${steps.find(step => step.id === point)?.text ?? ''}`.trimEnd()).join('\n');
    return [
      `An incident occurred in queue step session ${session.id}.`,
      `Task: ${task?.key ?? this.queue.taskId}${task?.title ? ` — ${task.title}` : ''}`,
      stepList ? `Steps:\n${stepList}` : '',
      `Trigger: ${incident.trigger}`,
      `Reason: ${incident.reason}`,
      `Intervention ${(session.orchestratorAttempts ?? 0) + 1} of ${MAX_INTERVENTIONS_PER_STEP}.`,
      'Investigate in read-only mode and apply exactly one terminal supervisor action for this step session ID.',
    ].filter(Boolean).join('\n');
  }

  private async waitForChatIdle(chatId: string): Promise<void> {
    while (!this.disposed) {
      let session: AgentSession;
      try {
        session = getSession(chatId);
      } catch {
        return;
      }
      const busy = session.status === 'thinking' || (session.status === 'starting' && !!session.acp_session_id);
      if (!busy) return;
      await new Promise<void>(resolve => {
        const finish = () => { offTurn(); offError(); resolve(); };
        const offTurn = onAgentEvent('turn_end', id => { if (id === chatId) finish(); });
        const offError = onAgentEvent('error-state', id => { if (id === chatId) finish(); });
      });
    }
  }

  private onOrchestratorTurnStart(id: string, text: string): void {
    if (this.disposed) return;
    const chatId = this.configuredOrchestratorSessionId;
    if (!chatId || id !== chatId) return;
    const incident = this.activeIncident;
    if (!incident || incident.state !== 'active' || incident.decisionApplied || !incident.prompt || text !== incident.prompt) return;
    this.incidentTurnActive = true;
  }

  private onOrchestratorEvent(id: string, kind: 'turn_end' | 'error-state', reason?: string): void {
    if (this.disposed) return;
    const chatId = this.configuredOrchestratorSessionId;
    if (!chatId || id !== chatId) return;
    const incident = this.activeIncident;
    if (!this.incidentTurnActive || !incident || incident.state !== 'active' || incident.decisionApplied) return;
    this.incidentTurnActive = false;
    const detail = kind === 'error-state'
      ? (reason?.trim() || 'неизвестная ошибка агента')
      : 'агент завершил ход без терминального действия';
    this.failFast(incident, `Ошибка оркестратора: ${detail}`);
  }

  private failFast(current: Incident, message: string): void {
    const reason = message.startsWith('Ошибка оркестратора') ? message : `Ошибка оркестратора: ${message}`;
    this.incidentTurnActive = false;
    if (this.activeIncident === current) this.activeIncident = undefined;
    const targets = new Set<Incident>([current, ...this.incidents.filter(incident => incident.state === 'queued' || incident.state === 'active')]);
    this.incidents = this.incidents.filter(incident => !targets.has(incident));
    for (const incident of targets) {
      if (incident.state === 'queued' || incident.state === 'active') {
        incident.state = 'failed';
        try { this.orchestrator.waitForDeveloper(incident.session, reason); } catch { /* step is no longer active */ }
      }
      incident.resolveFinished();
    }
  }
}
