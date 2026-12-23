import { moduleDependencies } from './dependencies';
import { rootForTask } from '../workspaces';
import { markAgentWorkFinished } from '../agents';
import { OrchestratorQueueSession, TaskQueue } from '../../models';
import { getTask } from '../tasks';
import { getProject } from '../projects';
import { getAgent } from '../agents';
import { getLatestPlan, createPlan, parsePlanSteps, setStepDone, updatePlan } from '../preparation';
import { updateTask } from '../tasks';
import { resolvePlanTemplate } from '../library';
import { buildPrompt, EXECUTION_REPORT } from '../preparation';
import { captureTaskBaseCommit } from '../git';
import { createAgentSession as createChat, getSession as getChat, updateSession as updateChat } from '../agents';
import { runAgentWork, closeSession, cancelSession as cancelChat, enableExecution, onAgentEvent, waitForSessionTurnEnd } from '../agents';
import { getPlanFilePath } from '../tasks';
import { materializePlanFile, watchPlanFile, stopWatchPlanFile } from '../preparation';
import { archiveFinished, archiveOrchestratorSession, isActive, repeatReview, saveQueue } from './queue';
import { QueueSupervisor } from './supervisor';
import { countRunDeviations, supersedeDeviationsForSteps } from './deviations';
import { broadcast } from '../shared';
import { DomainError } from '../../models/domain-error';
import type { launchTaskReview, taskReviewCount } from '../review';

// Per-task orchestrator of a running (or paused) queue
const active = new Map<string, Orchestrator>();
onAgentEvent('turn_end', (id: string) => {
  const chat = getChat(id);
  if (chat.task_id) void active.get(chat.task_id)?.onChatTurnEnd(id).catch(e => active.get(chat.task_id!)?.fail(String(e)));
});
for (const signal of ['help', 'error-state']) onAgentEvent(signal, (id: string, reason: string) => {
  const chat = getChat(id);
  const orch = chat.task_id ? active.get(chat.task_id) : undefined;
  const session = orch?.sessions().find(s => s.sessionId === id);
  if (!orch || !session || !isActive(session)) return;
  // Events of an executor whose step is being handled by the orchestrator are stale.
  if (session.status === 'orchestrating') return;
  if (signal === 'error-state' && session.kind === 'review') { void orch.failReview(session, reason); return; }
  if (orch.supervisor && (session.kind ?? 'steps') === 'steps' && session.status === 'running' && session.queueMode !== 'review_first') {
    void orch.supervisor.handleIncident(session, signal === 'help' ? 'request_help' : 'agent_error', reason)
      .catch(error => orch.waitForDeveloper(session, String(error)));
    return;
  }
  orch.waitForDeveloper(session, reason, false);
});
// The developer answered (message or permission): the session is working again.
onAgentEvent('thinking', (id: string) => {
  const chat = getChat(id);
  const orch = chat.task_id ? active.get(chat.task_id) : undefined;
  const session = orch?.sessions().find(s => s.sessionId === id);
  if (!orch || !session) return;
  if (session.status === 'orchestrating') {
    orch.supervisor?.cancelStepIncident(session.id);
    orch.resumeWork(session, chat.policy === 'read-only');
    return;
  }
  if (session.status === 'waiting_for_developer' || session.status === 'ready_for_execution') {
    orch.supervisor?.cancelStepIncident(session.id);
    orch.resumeWork(session, chat.policy === 'read-only');
  }
});

// A queue session's agents were shut down on purpose: their chats must not keep showing
// "thinking" or count as waiting for the developer.
export function markChatsStopped(session: OrchestratorQueueSession, reason: string): void {
  for (const id of [session.sessionId]) {
    if (!id) continue;
    try {
      if (['starting', 'thinking', 'waiting', 'ready'].includes(getChat(id).status)) updateChat(id, { status: 'complete', reason });
    } catch { /* chat deleted */ }
  }
}

export function getOrchestrator(taskId: string): Orchestrator | undefined {
  return active.get(taskId);
}

function isOrchestrating(session: OrchestratorQueueSession): boolean {
  return session.status === 'orchestrating';
}

export class Orchestrator {
  supervisor!: QueueSupervisor;
  /** Chats of the executors launched during the current run, for the deviations count. */
  runStepSessionIds: string[] = [];

  constructor(readonly queue: TaskQueue) {
    active.set(queue.taskId, this);
  }

  sessions(): OrchestratorQueueSession[] {
    return this.queue.stages.flatMap(st => st.sessions);
  }

  save(): void { saveQueue(this.queue); }

  /** "- p2. Step text" lines for the visible chat messages. */
  private stepList(points: string[]): string {
    const steps = parsePlanSteps(getLatestPlan(this.queue.taskId)?.content ?? '');
    return points.map(p => `- ${p}. ${steps.find(s => s.id === p)?.text ?? ''}`.trimEnd()).join('\n');
  }

  // Queue events carry the task key and project so the client can notify about any task, not only the open one.
  private emit(event: { type: string; [key: string]: unknown }): void {
    const { taskId, projectId } = this.queue;
    broadcast({ ...event, taskId, projectId, taskKey: getTask(taskId)?.key });
  }

  // Launch the queue from its first unfinished stage. Sessions that were stopped or failed
  // run again, but only for their points that are still not done in the plan.
  async start(): Promise<void> {
    await captureTaskBaseCommit(this.queue.taskId);
    const done = new Set(parsePlanSteps(getLatestPlan(this.queue.taskId)?.content ?? '').filter(s => s.done && s.id).map(s => s.id!));
    for (const s of this.sessions()) {
      if (s.status === 'complete') continue;
      if (s.kind === 'review') { Object.assign(s, { status: 'queued', reason: undefined }); continue; }
      const pending = (s.points ?? []).filter(p => !done.has(p));
      s.orchestratorAttempts = 0;
      if (!pending.length) { s.status = 'complete'; continue; }
      Object.assign(s, { points: pending, status: 'queued', reason: undefined });
    }
    archiveFinished(this.queue);
    archiveOrchestratorSession(this.queue);
    this.queue.orchestratorSessionId = undefined;
    if (this.supervisor) await this.supervisor.dispose();
    this.runStepSessionIds = [];
    this.supervisor = new QueueSupervisor(this);
    Object.assign(this.queue, { status: 'running', stageIndex: 0, pauseRequested: false, reason: undefined });
    updateTask(this.queue.taskId, { status: 'in_progress' });
    this.emit({ type: 'task_status', status: 'in_progress' });
    await this.runStage();
  }

  // Start every queued session of the current stage, skipping stages with nothing left to do.
  private async runStage(): Promise<void> {
    const { stages } = this.queue;
    while (this.queue.stageIndex < stages.length && !stages[this.queue.stageIndex].sessions.some(s => s.status === 'queued')) this.queue.stageIndex++;
    if (this.queue.stageIndex >= stages.length) return this.finish();
    const stage = stages[this.queue.stageIndex];
    this.save();
    await Promise.all(stage.sessions.filter(s => s.status === 'queued').map(s => this.launchSession(s)));
  }

  async onChatTurnEnd(id: string): Promise<void> {
    const session = this.sessions().find(s => s.sessionId === id);
    if (!session || !isActive(session)) return;
    // The step is under the orchestrator: late executor events must not escalate it again.
    if (session.status === 'orchestrating') return;
    const chat = getChat(id);
    if (session.kind === 'review') {
      if (chat.status === 'waiting') { this.waitForDeveloper(session, chat.reason, false); return; }
      if (chat.status === 'error') { await this.failReview(session, chat.reason); return; }
      if (chat.status !== 'complete') updateChat(id, { status: 'complete' });
      session.status = 'running'; await this.completeSession(session); return;
    }
    if (chat.policy === 'read-only') { await this.markReadyForExecution(session.id); return; }
    if (chat.status === 'complete') { session.status = 'running'; await this.completeSession(session); return; }
    const reason = chat.reason || 'Агент остановился без отчёта';
    if (this.supervisor && (session.kind ?? 'steps') === 'steps' && session.status === 'running' && session.queueMode !== 'review_first') {
      await this.supervisor.handleIncident(session, 'turn_end_no_report', reason);
      return;
    }
    this.waitForDeveloper(session, reason);
  }

  /** Marks a step as handled by the orchestrator for the current run. */
  setOrchestrating(session: OrchestratorQueueSession): void {
    session.status = 'orchestrating';
    session.reason = undefined;
    this.save();
  }

  /** Orchestrator decision: send a message to the step's executor chat. */
  async reply(session: OrchestratorQueueSession, message: string): Promise<void> {
    if (!session.sessionId) throw new Error('У шага нет активного чата');
    // request_help can be reported before the current turn finishes. Wait for its actual end while the
    // step is still orchestrating, so that turn_end stays part of the current incident instead of a new one.
    await waitForSessionTurnEnd(session.sessionId);
    session.status = 'running';
    session.reason = undefined;
    this.save();
    await runAgentWork(session.sessionId, [{ type: 'text', text: message }]);
  }

  /** Orchestrator decision: accept the step as completed (like manualComplete) with a summary. */
  async complete(session: OrchestratorQueueSession, summary: string): Promise<void> {
    if (!isActive(session)) return;
    if (session.sessionId) {
      await cancelChat(session.sessionId);
      updateChat(session.sessionId, { status: 'complete', reason: summary });
    }
    session.status = 'running';
    await this.completeSession(session);
  }

  /** Orchestrator decision: restart the step in a fresh chat. */
  async restart(session: OrchestratorQueueSession, _reason?: string): Promise<void> {
    await this.restartSession(session.id);
  }

  /** Orchestrator decision: skip the step with the orchestrator's reason. */
  async skip(session: OrchestratorQueueSession, reason: string): Promise<void> {
    await this.skipStep(session.id, reason);
  }

  /** Orchestrator decision: hand the step to the developer with a structured summary. */
  escalate(session: OrchestratorQueueSession, summary: string, options?: string[]): void {
    const reason = options?.length ? `${summary}\n${options.map(option => `- ${option}`).join('\n')}` : summary;
    this.waitForDeveloper(session, reason);
  }

  /** Retry the orchestrator for a step waiting for the developer (for example, after switchAgent). */
  async reorchestrateSession(sessionId: string): Promise<void> {
    if (!this.supervisor || !['running', 'paused'].includes(this.queue.status)) {
      throw new DomainError('Очередь не запущена', 409);
    }
    const session = this.sessions().find(s => s.id === sessionId);
    if (!session || (session.kind ?? 'steps') !== 'steps' || session.status !== 'waiting_for_developer' || session.queueMode === 'review_first') {
      throw new DomainError('Шаг не ждёт разработчика', 409);
    }
    if (!this.supervisor.isOrchestratorEnabled()) throw new DomainError('Оркестратор очереди выключен', 400);
    const existingChatId = this.queue.orchestratorSessionId;
    let existingAgentId: string | undefined;
    if (existingChatId) {
      try { existingAgentId = getChat(existingChatId).agent_id; } catch { /* deleted chat: a new one uses the cascade */ }
    }
    const agentId = existingAgentId ?? this.supervisor.agentChoice().agentId;
    if (!getAgent(agentId)) throw new DomainError('Агент оркестратора не найден', 400);
    await this.supervisor.handleIncident(session, 'manual_retry', 'Повторный разбор шага оркестратором');
  }

  // The session needs the developer. The executor chat is flagged `waiting` too (unless the
  // agent already did it itself), which is what raises the system notification on the client.
  waitForDeveloper(session: OrchestratorQueueSession, reason: string, flagChat = true): void {
    session.status = 'waiting_for_developer'; session.reason = reason;
    if (flagChat && session.sessionId) updateChat(session.sessionId, { status: 'waiting', reason });
    this.save();
    this.emit({ type: 'session_waiting', sessionId: session.id, message: reason });
  }

  resumeWork(session: OrchestratorQueueSession, readOnly: boolean): void {
    session.status = readOnly ? 'reviewing' : 'running';
    session.reason = undefined;
    this.save();
  }

  async failReview(session: OrchestratorQueueSession, reason: string): Promise<void> {
    if (!isActive(session)) return;
    session.status = 'failed'; session.reason = reason;
    if (session.sessionId) markAgentWorkFinished(session.sessionId);
    if (session.sessionId) session.remarks = moduleDependencies.review.taskReviewCount(session.sessionId);
    this.save();
    this.emit({ type: 'session_failed', sessionId: session.id, reason });
    await this.maybeAdvance();
  }

  async restartSession(id: string): Promise<void> {
    if (repeatReview(this.queue, id)) { this.save(); return; }
    const session = this.sessions().find(s => s.id === id);
    if (!session || session.status === 'complete') return;
    this.supervisor?.cancelStepIncident(id);
    await this.killSessionProcess(session);
    markChatsStopped(session, 'Шаг начат заново в новом чате');
    session.reason = undefined;
    await this.launchSession(session);
  }

  private async launchSession(session: OrchestratorQueueSession): Promise<void> {
    const { taskId, projectId } = this.queue;
    const task = getTask(taskId);
    const project = getProject(projectId);
    const baseAgent = getAgent(session.agentId);
    const agent = baseAgent && {
      ...baseAgent,
      model: session.model || baseAgent.model,
      reasoning_effort: session.reasoningEffort || baseAgent.reasoning_effort,
    };

    if (!task || !project || !agent) {
      session.status = 'failed';
      session.reason = 'Не найдены задача, проект или агент';
      this.save();
      this.emit({ type: 'session_failed', sessionId: session.id, reason: session.reason });
      await this.maybeAdvance();
      return;
    }

    if (session.kind === 'review') {
      session.status = 'reviewing';
      session.remarks = 0;
      session.reviewId = undefined;
      session.sessionId = undefined;
      try {
        await moduleDependencies.review.launchTaskReview(this.queue, session, agent, () => this.save());
      } catch (error) {
        await this.failReview(session, String(error));
      }
      return;
    }

    // Ensure plan file exists
    let plan = getLatestPlan(taskId);
    if (!plan) {
      plan = createPlan({ task_id: taskId, content: '' });
    }
    const planRelPath = getPlanFilePath(project.repo_path, task.key);
    await materializePlanFile(task, plan, project.repo_path);
    watchPlanFile(task, plan.id, project.repo_path);

    // Build session-specific prompt
    const points = session.points ?? [];
    const purpose = session.queueMode === 'review_first' ? 'preflight' : 'execute';
    const prompt = buildPrompt({
      taskId: task.id, repoPath: rootForTask(task.id), analysisRepoPath: project.repo_path,
      projectName: project.name,
      taskKey: task.key,
      taskTitle: task.title ?? undefined,
      taskDescription: task.description ?? undefined,
      planContent: plan.content,
      planFilePath: planRelPath,
      planTemplate: resolvePlanTemplate(projectId),
      points: session.points ?? [],
      purpose,
    });

const chat = createChat({ project_id: projectId, task_id: taskId, // Plangent's protocol and task context go as a hidden briefing; the chat shows only the short request.
      metadata: { queue_step: true, reasoningEffort: agent.reasoning_effort, briefing: prompt + (session.queueMode === 'review_first' ? '' : EXECUTION_REPORT) },
      agent_id: agent.id, model: agent.model, step_ids: points, role: 'executor',
      policy: session.queueMode === 'review_first' ? 'read-only' : session.permissionPolicy, title: `${task.key} · ${points.join(', ')}` });
    session.sessionId = chat.id;
    if (!this.runStepSessionIds.includes(chat.id)) this.runStepSessionIds.push(chat.id);
    session.mode = 'acp';
    session.status = session.queueMode === 'review_first' ? 'reviewing' : 'running';
    this.save();
    this.emit({ type: 'session_started', sessionId: session.id, terminalSessionId: chat.id, mode: 'acp', points: session.points });
    try {
      await runAgentWork(chat.id, [{ type: 'text', text: session.queueMode === 'review_first'
        ? `Study the steps and explain how you will execute them. Do not change anything yet. Respond in the developer’s language, Russian by default:\n${this.stepList(session.points ?? [])}`
        : `Execute the steps:\n${this.stepList(session.points ?? [])}` }]);
    } catch (err) {
      if (isOrchestrating(session)) return;
      if (this.supervisor && (session.kind ?? 'steps') === 'steps' && session.status === 'running' && session.queueMode !== 'review_first') {
        await this.supervisor.handleIncident(session, 'agent_error', String(err));
      } else {
        this.waitForDeveloper(session, String(err));
      }
    }
  }

  // Save the result and advance the queue. Agents reclaims the process a minute
  // after the turn ends; a follow-up message starts it again.
  private async completeSession(session: OrchestratorQueueSession): Promise<void> {
    if (session.status !== 'running') return;
    session.status = 'complete';
    if (session.sessionId) markAgentWorkFinished(session.sessionId);
    session.reason = undefined;
    const plan = getLatestPlan(this.queue.taskId), task = getTask(this.queue.taskId), project = getProject(this.queue.projectId);
    if (session.kind === 'review' && session.sessionId) session.remarks = moduleDependencies.review.taskReviewCount(session.sessionId);
    if (session.kind !== 'review' && plan && task && project) {
      let content = plan.content;
      for (const step of parsePlanSteps(content)) if (step.id && (session.points ?? []).includes(step.id)) content = setStepDone(content, step.index, true);
      await materializePlanFile(task, updatePlan(plan.id, content, plan)!, project.repo_path);
      broadcast({ type: 'plan_updated', taskId: task.id });
    }
    if ((session.kind ?? 'steps') === 'steps') {
      const chatIds = session.sessionId ? [session.sessionId] : [];
      if (countRunDeviations(this.queue.taskId, chatIds) === 0) {
        supersedeDeviationsForSteps(this.queue.taskId, session.points ?? [], session.sessionId);
      }
    }
    this.save();
    this.emit({ type: 'session_complete', sessionId: session.id });
    await this.maybeAdvance();
  }

  private async killSessionProcess(session: OrchestratorQueueSession): Promise<void> {
    if (session.sessionId) await closeSession(session.sessionId);
  }

  // Developer accepts a session as done although the agent did not report it
  // (from `running` or `waiting_for_developer`). Idle cleanup follows the same rule.
  async manualComplete(sessionId: string): Promise<void> {
    const session = this.sessions().find(s => s.id === sessionId);
    if (!session || !isActive(session)) return;
    this.supervisor?.cancelStepIncident(sessionId);
    if (session.sessionId) { await cancelChat(session.sessionId); updateChat(session.sessionId, { status: 'complete' }); }
    session.status = 'running';
    await this.completeSession(session);
  }

  async executeReadySession(sessionId: string): Promise<void> {
    const session = this.sessions().find(s => s.id === sessionId);
    if (!session || session.queueMode !== 'review_first') return;
    if (session.status !== 'reviewing' && session.status !== 'ready_for_execution' && session.status !== 'waiting_for_developer') return;
    if (!session.sessionId || !session.mode) throw new Error('No live preflight session to continue');

    const task = getTask(this.queue.taskId);
    const project = getProject(this.queue.projectId);
    if (!task || !project) throw new Error('Missing task or project');

    const plan = getLatestPlan(this.queue.taskId);
    const planRelPath = getPlanFilePath(project.repo_path, task.key);
    const prompt = buildPrompt({
      taskId: task.id, repoPath: rootForTask(task.id), analysisRepoPath: project.repo_path,
      projectName: project.name,
      taskKey: task.key,
      taskTitle: task.title ?? undefined,
      taskDescription: task.description ?? undefined,
      planContent: plan?.content,
      planFilePath: planRelPath,
      points: session.points ?? [],
      purpose: 'execute',
    });

    session.status = 'running';
    session.reason = undefined;
    this.save();
    await enableExecution(session.sessionId, session.permissionPolicy);
    // The execution rules replace the preflight ones and go out hidden with the next message.
    updateChat(session.sessionId, { metadata: { ...getChat(session.sessionId).metadata, briefing: prompt + EXECUTION_REPORT, briefed: false } });
    await runAgentWork(session.sessionId, [{ type: 'text', text: 'Start executing these steps.' }]);
  }

  // A preflight ("обсудить") session finished its read-only pass and waits for the developer.
  async markReadyForExecution(sessionId: string): Promise<void> {
    const session = this.sessions().find(s => s.id === sessionId);
    if (!session || session.queueMode !== 'review_first') return;
    if (session.status !== 'reviewing' && session.status !== 'waiting_for_developer') return;
    session.status = 'ready_for_execution';
    if (session.sessionId) markAgentWorkFinished(session.sessionId);
    session.reason = 'Агент изучил шаги и ждёт команды на выполнение';
    if (session.sessionId) updateChat(session.sessionId, { status: 'waiting', reason: session.reason });
    this.save();
    this.emit({ type: 'session_ready_for_execution', sessionId: session.id, message: session.reason });
  }

  // Developer skips one session: it stops and the rest of the queue goes on.
  async skipSession(sessionId: string): Promise<void> {
    await this.skipStep(sessionId, 'Пропущен разработчиком');
  }

  private async skipStep(sessionId: string, reason: string): Promise<void> {
    const session = this.sessions().find(s => s.id === sessionId);
    if (!session || !isActive(session)) return;
    this.supervisor?.cancelStepIncident(sessionId);
    await this.killSessionProcess(session);
    markChatsStopped(session, 'Шаг пропущен');
    session.status = 'failed';
    session.reason = reason;
    this.save();
    await this.maybeAdvance();
  }

  // Pause once the current stage is done (toggle).
  requestPause(on: boolean): void {
    if (this.queue.status !== 'running') return;
    this.queue.pauseRequested = on;
    this.save();
  }

  async resume(): Promise<void> {
    if (this.queue.status !== 'paused') return;
    this.queue.status = 'running';
    this.queue.stageIndex++;
    await this.runStage();
  }

  // Stop the whole queue. Finished work stays finished; sessions in flight become `stopped`
  // and run again (for their undone points) when the queue is relaunched.
  async stop(reason = 'Остановлена разработчиком'): Promise<void> {
    active.delete(this.queue.taskId);
    await this.supervisor?.dispose(reason);
    const inFlight = this.sessions().filter(s => isActive(s) || (s.kind === 'review' && s.status === 'queued'));
    // An executor that already reported complete_step has finished its steps: they are checked off, not lost to the stop.
    const reported = inFlight.filter(s => s.kind !== 'review' && s.sessionId && s.status === 'running' && getChat(s.sessionId).status === 'complete');
    const live = inFlight.filter(s => !reported.includes(s));
    this.queue.status = 'stopped'; // before completing, so that no next stage starts
    for (const s of reported) await this.completeSession(s);
    for (const s of live) {
      s.status = 'stopped';
      s.reason = undefined;
    }
    Object.assign(this.queue, { status: 'stopped', pauseRequested: false, reason });
    this.save();
    this.stopWatching();
    await Promise.all(live.map(s => this.killSessionProcess(s)));
    for (const s of live) markChatsStopped(s, 'Очередь остановлена');
  }

  // Once every session of the stage is done, go on — or pause if the stage asks for it.
  private async maybeAdvance(): Promise<void> {
    if (this.queue.status !== 'running') return;
    const stage = this.queue.stages[this.queue.stageIndex];
    if (!stage || stage.sessions.some(isActive) || stage.sessions.some(s => s.status === 'queued')) return;
    const hasNext = this.queue.stages.slice(this.queue.stageIndex + 1).some(st => st.sessions.some(s => s.status === 'queued'));
    if (hasNext && (stage.pauseAfter || this.queue.pauseRequested)) {
      // The stage's agents stay alive so the developer can talk to them during the review.
      Object.assign(this.queue, { status: 'paused', pauseRequested: false });
      this.save();
      this.emit({ type: 'queue_paused', stageIndex: this.queue.stageIndex });
      return;
    }
    this.queue.stageIndex++;
    await this.runStage();
  }

  private stopWatching(): void {
    const task = getTask(this.queue.taskId);
    if (task) stopWatchPlanFile(task.id);
  }

  private async finish(): Promise<void> {
    active.delete(this.queue.taskId);
    const failed = this.sessions().filter(s => s.status === 'failed').length;
    const reviewed = this.sessions().filter(s => s.kind === 'review');
    const remarks = reviewed.length ? reviewed.reduce((n, s) => n + (s.remarks ?? 0), 0) : undefined;
    const deviations = countRunDeviations(this.queue.taskId, this.runStepSessionIds, this.queue.orchestratorSessionId);
    await this.supervisor?.dispose();
    Object.assign(this.queue, { status: 'finished', pauseRequested: false, reason: undefined, stageIndex: 0 });
    archiveFinished(this.queue);
    this.save();
    this.stopWatching();
    this.emit({ type: 'queue_finished', failed, remarks, deviations });
  }

  fail(reason: string): void {
    void this.stop(reason).then(() => {
      this.queue.status = 'failed';
      this.save();
      this.emit({ type: 'run_failed', reason });
    });
  }
}
