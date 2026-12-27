import { v4 as uuidv4 } from 'uuid';
import { moduleDependencies } from './dependencies';
import {
  activeWorkspace,
  applyRepoLinksForTarget,
  createWorkspace,
  ensureWorkspaceSetup,
  listWorkspaces,
  removeSharedDir,
  removeWorkspace,
  resolveUpstreamRepos,
  rootForTask,
  runAfterCompleteHooks,
  sharedDirForMultitask,
} from '../workspaces';
import {
  cancelSession as cancelChat,
  closeSession,
  createAgentSession as createChat,
  enableExecution,
  getAgent,
  getSession as getChat,
  history,
  markAgentWorkFinished,
  onAgentEvent,
  runAgentWork,
  updateSession as updateChat,
  waitForAgentTurn,
  waitForSessionTurnEnd,
} from '../agents';
import type { AgentSession } from '../agents';
import type { Agent, CodeReviewAutoFixConfig, CodeFixerPick, ExecutionPolicy, MultitaskBranchChoice, OrchestratorQueueSession, Project, QueueStage, Task, TaskDeviation, TaskQueue } from '../../models';
import {
  createMultitaskRepo,
  createTask,
  deleteTask,
  getPlanFilePath,
  getTask,
  listMultitaskRepoRecords,
  updateTask,
  type MultitaskRepoRecord,
} from '../tasks';
import { getProject, groupMembers } from '../projects';
import {
  buildPrompt,
  createPlan,
  EXECUTION_REPORT,
  EXECUTION_REPORT_WITH_ORCHESTRATOR,
  getLatestPlan,
  isGitProjectFolder,
  materializePlanFile,
  parsePlanSteps,
  setStepDone,
  stopWatchPlanFile,
  updatePlan,
  watchPlanFile,
} from '../preparation';
import { captureTaskBaseCommit } from '../git';
import { resolvePlanTemplate } from '../settings';
import { effectiveGitSettings, fixerAgent, reviewAgent } from '../settings';
import { deleteBranch, repositoryInfo } from '../../infrastructure/git/operations';
import type { RepositoryInfo } from '../../infrastructure/git/operations';
import {
  archiveFinished,
  archiveOrchestratorSession,
  assertValidMultitaskQueue,
  isActive,
  repeatReview,
  saveQueue,
} from './queue';
import { QueueSupervisor } from './supervisor';
import { countRunDeviations, getTaskDeviation, listActiveTaskDeviations, markDeviationFix, recordTaskDeviations, supersedeDeviationsForSteps } from './deviations';
import type { DeviationInput } from './deviations';
import { cancelStageHandoff, captureUpstreamSnapshots, runStageHandoff } from './handoff';
import { broadcast, slugify } from '../shared';
import { DomainError } from '../../models/domain-error';
import type { launchTaskReview, taskReviewCount } from '../review';

const QUEUE_FIX_BRIEFING = 'You are the queue fixer: fix the code review remarks of this task. Call get_review to see the sent items, work on them in this workspace, and finish with a short summary. Do not change Git state or mark plan steps complete. Respond in the developer’s language, Russian by default.';
const FIXER_POLICIES: ExecutionPolicy[] = ['ask', 'allow-edits', 'allow-all'];

// Per-task orchestrator of a running (or paused) queue
const active = new Map<string, Orchestrator>();

function orchestratorForTaskId(taskId?: string | null): Orchestrator | undefined {
  if (!taskId) return undefined;
  const direct = active.get(taskId);
  if (direct) return direct;
  const parentId = getTask(taskId)?.parent_task_id;
  return parentId ? active.get(parentId) : undefined;
}

onAgentEvent('turn_end', (id: string) => {
  const chat = getChat(id);
  const orch = orchestratorForTaskId(chat.task_id);
  if (orch) void orch.onChatTurnEnd(id).catch(e => active.get(orch.queue.taskId)?.fail(String(e)));
});
for (const signal of ['help', 'error-state']) onAgentEvent(signal, (id: string, reason: string) => {
  const chat = getChat(id);
  const orch = orchestratorForTaskId(chat.task_id);
  const session = orch?.sessions().find(s => s.sessionId === id);
  if (!orch || !session || !isActive(session)) return;
  // Events of an executor whose step is being handled by the orchestrator are stale.
  if (session.status === 'orchestrating') return;
  if (signal === 'error-state' && session.kind === 'review') { void orch.failReview(session, reason); return; }
  const kind = session.kind ?? 'steps';
  if (orch.supervisor && (kind === 'steps' || kind === 'review_fix') && session.status === 'running' && session.queueMode !== 'review_first') {
    void orch.supervisor.handleIncident(session, signal === 'help' ? 'request_help' : 'agent_error', reason)
      .catch(error => orch.waitForDeveloper(session, String(error)));
    return;
  }
  orch.waitForDeveloper(session, reason, false);
});
// The developer answered (message or permission): the session is working again.
onAgentEvent('thinking', (id: string) => {
  const chat = getChat(id);
  const orch = orchestratorForTaskId(chat.task_id);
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

type PrepareResult = { ok: true; log: string; error: '' } | { ok: false; log: string; error: string };
type PauseKind = 'stage' | 'before_start' | 'after_complete' | 'auto_review' | 'l2';

interface RepoPlan {
  project: Project;
  stageOrder: number;
  position: number;
  place: 'new' | 'existing';
  branch: string;
  base: string;
  portSlot: number;
}

interface CreatedRepo {
  child: Task;
  project: Project;
  place: 'new' | 'existing';
  branch: string;
}

export class Orchestrator {
  supervisor!: QueueSupervisor;
  /** Chats of the executors launched during the current run, for the deviations count. */
  runStepSessionIds: string[] = [];
  private prepared = new Map<string, Promise<PrepareResult>>();
  private autoReviewDone = new Set<string>();
  private afterCompleteDone = new Set<string>();
  private l2Done = new Set<number>();
  private pauseKind?: PauseKind;
  private pausedChildTaskId?: string;
  private pausedStageIndex?: number;
  private advancing?: Promise<void>;
  private advanceAgain = false;
  private autoReviewChatIds = new Set<string>();

  constructor(readonly queue: TaskQueue) {
    active.set(queue.taskId, this);
  }

  sessions(): OrchestratorQueueSession[] {
    return this.queue.stages.flatMap(st => st.sessions);
  }

  save(): void { saveQueue(this.queue); }

  private isMultitask(): boolean {
    const task = getTask(this.queue.taskId);
    const project = task && getProject(task.project_id);
    return project?.kind === 'group';
  }

  private recordForSession(session: OrchestratorQueueSession): MultitaskRepoRecord | null {
    if (!session.projectId) return null;
    return listMultitaskRepoRecords(this.queue.taskId).find(record => record.project_id === session.projectId) ?? null;
  }

  private reposForStage(stageIndex: number): MultitaskRepoRecord[] {
    const stage = this.queue.stages[stageIndex];
    const projectIds = [...new Set((stage?.sessions ?? []).map(session => session.projectId).filter((id): id is string => !!id))];
    return listMultitaskRepoRecords(this.queue.taskId)
      .filter(record => projectIds.includes(record.project_id))
      .sort((a, b) => a.stage_order - b.stage_order || a.position - b.position);
  }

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
  async start(options?: MultitaskBranchChoice[] | { repo_branches?: MultitaskBranchChoice[] }): Promise<void> {
    const parentTask = getTask(this.queue.taskId);
    const parentProject = parentTask ? getProject(parentTask.project_id) : null;
    const repoBranches = Array.isArray(options) ? options : options?.repo_branches;
    if (parentTask && parentProject?.kind === 'group') {
      assertValidMultitaskQueue(this.queue);
      if (repoBranches !== undefined && !Array.isArray(repoBranches)) throw new DomainError('repo_branches must be an array', 400);
      await this.startMultitaskPhase1(parentTask, parentProject, repoBranches ?? []);
    }
    await captureTaskBaseCommit(this.queue.taskId);
    const done = new Set(parsePlanSteps(getLatestPlan(this.queue.taskId)?.content ?? '').filter(s => s.done && s.id).map(s => s.id!));
    for (const s of this.sessions()) {
      if (s.status === 'complete') continue;
      if (s.kind === 'review' || s.kind === 'review_fix') { Object.assign(s, { status: 'queued', reason: undefined }); continue; }
      const pending = (s.points ?? []).filter(p => !done.has(p));
      s.orchestratorAttempts = 0;
      if (!pending.length) { s.status = 'complete'; continue; }
      Object.assign(s, { points: pending, status: 'queued', reason: undefined });
    }
    archiveFinished(this.queue);
    if (this.supervisor) await this.supervisor.dispose();
    this.runStepSessionIds = [];
    this.prepared.clear();
    this.autoReviewDone.clear();
    this.afterCompleteDone.clear();
    this.l2Done.clear();
    this.pauseKind = undefined;
    this.pausedChildTaskId = undefined;
    this.pausedStageIndex = undefined;
    this.autoReviewChatIds.clear();
    this.supervisor = new QueueSupervisor(this);
    Object.assign(this.queue, { status: 'running', stageIndex: 0, pauseRequested: false, reason: undefined });
    updateTask(this.queue.taskId, { status: 'in_progress' });
    this.emit({ type: 'task_status', status: 'in_progress' });
    await this.runStage();
  }

  private collectCompositions(): { projectId: string; stageOrder: number; position: number }[] {
    const result = new Map<string, { projectId: string; stageOrder: number; position: number }>();
    const positions = new Map<number, number>();
    for (let stageIndex = 0; stageIndex < this.queue.stages.length; stageIndex++) {
      for (const session of this.queue.stages[stageIndex].sessions) {
        if (!session.projectId || result.has(session.projectId)) continue;
        const position = positions.get(stageIndex) ?? 0;
        result.set(session.projectId, { projectId: session.projectId, stageOrder: stageIndex, position });
        positions.set(stageIndex, position + 1);
      }
    }
    return [...result.values()];
  }

  private readRepoBranches(input: MultitaskBranchChoice[]): Map<string, MultitaskBranchChoice> {
    const result = new Map<string, MultitaskBranchChoice>();
    if (!Array.isArray(input)) throw new DomainError('repo_branches must be an array', 400);
    for (const raw of input) {
      if (!raw || typeof raw !== 'object' || Array.isArray(raw)) throw new DomainError('Invalid repo_branches item', 400);
      const item = raw as MultitaskBranchChoice & Record<string, unknown>;
      if (typeof item.project_id !== 'string' || !item.project_id.trim()) throw new DomainError('repo_branches project_id is required', 400);
      if (result.has(item.project_id)) throw new DomainError('Duplicate repo_branches project_id: ' + item.project_id, 400);
      if (item.place !== 'new' && item.place !== 'existing') throw new DomainError('repo_branches place must be new or existing', 400);
      for (const field of ['base_branch', 'branch_name', 'branch'] as const) {
        if (item[field] !== undefined && typeof item[field] !== 'string') throw new DomainError(`Invalid repo_branches ${field}`, 400);
      }
      result.set(item.project_id, item);
    }
    return result;
  }

  private validBranch(branch: string, field: string): string {
    const value = branch.trim();
    if (!value || value.startsWith('-') || /[\r\n\0]/.test(value)) throw new DomainError(`Invalid ${field}`, 400);
    return value;
  }

  private async startMultitaskPhase1(parentTask: Task, group: Project, repoBranches: MultitaskBranchChoice[]): Promise<void> {
    if (listMultitaskRepoRecords(parentTask.id).length) return;
    const choices = this.readRepoBranches(repoBranches);
    const compositions = this.collectCompositions();
    const compositionIds = new Set(compositions.map(item => item.projectId));
    for (const projectId of choices.keys()) {
      if (!compositionIds.has(projectId)) throw new DomainError('repo_branches references a repository outside the queue: ' + projectId, 400);
    }
    const usedSlots = new Set<number>();
    for (const member of groupMembers(group.id)) {
      if (member.kind !== 'project') continue;
      for (const workspace of listWorkspaces(member.id)) usedSlots.add(workspace.port_slot);
    }
    let nextSlot = 1;
    const plans: RepoPlan[] = [];
    for (const composition of compositions) {
      const project = getProject(composition.projectId);
      if (!project || project.kind !== 'project' || project.group_id !== group.id) {
        throw new DomainError('Multitask queue project must be a project of the group', 400);
      }
      if (!isGitProjectFolder(project.repo_path)) {
        throw new DomainError('Multitask queue project must be a Git repository: ' + project.name, 400);
      }
      if (!project.key) throw new DomainError('Multitask queue project requires a key: ' + project.name, 400);
      const choice = choices.get(project.id);
      const settings = effectiveGitSettings(project.id).values;
      const place = choice?.place ?? 'new';
      let branch: string, base: string;
      if (place === 'existing') {
        branch = this.validBranch((choice?.branch ?? choice?.branch_name ?? '').replace(/^origin\//, ''), 'branch');
        base = this.validBranch((choice?.base_branch ?? '').replace(/^origin\//, '') || settings.base_branch || branch, 'base_branch');
      } else {
        base = (choice?.base_branch ?? '').replace(/^origin\//, '').trim()
          || settings.base_branch
          || (await repositoryInfo(project.repo_path))?.branch
          || '';
        base = this.validBranch(base, 'base_branch');
        branch = (choice?.branch_name ?? choice?.branch ?? '').trim();
        if (!branch) {
          branch = (settings.branch_prefixes?.[0] || 'feature') + '/'
            + slugify(parentTask.external_key || parentTask.title || parentTask.key).slice(0, 80)
            + '-' + uuidv4().slice(0, 8);
        }
        branch = this.validBranch(branch, 'branch_name');
      }
      while (usedSlots.has(nextSlot)) nextSlot++;
      const portSlot = nextSlot++;
      usedSlots.add(portSlot);
      plans.push({ project, stageOrder: composition.stageOrder, position: composition.position, place, branch, base, portSlot });
    }
    await sharedDirForMultitask(parentTask.id);
    const created: CreatedRepo[] = [];
    try {
      for (const plan of plans) {
        const child = createTask({
          project_id: plan.project.id,
          parent_task_id: parentTask.id,
          title: parentTask.title ? `${parentTask.title} · ${plan.project.name}` : plan.project.name,
        });
        created.push({ child, project: plan.project, place: plan.place, branch: plan.branch });
        createMultitaskRepo({
          parent_task_id: parentTask.id,
          child_task_id: child.id,
          project_id: plan.project.id,
          stage_order: plan.stageOrder,
          position: plan.position,
        });
        await createWorkspace(child.id, { branch: plan.branch, base: plan.base, portSlot: plan.portSlot, mode: plan.place });
        updateTask(child.id, { branch_name: plan.branch, base_branch: plan.base, status: 'in_progress' });
        await captureTaskBaseCommit(child.id);
      }
    } catch (error) {
      await this.rollbackMultitaskPhase1(parentTask.id, created);
      throw error;
    }
  }

  private async rollbackMultitaskPhase1(parentTaskId: string, created: CreatedRepo[]): Promise<void> {
    for (const item of [...created].reverse()) {
      try {
        const workspace = activeWorkspace(item.child.id);
        if (workspace) await removeWorkspace(workspace.id, { discard: true });
      } catch { /* best effort rollback */ }
      if (item.place === 'new') {
        try { await deleteBranch(item.project.repo_path, item.branch, {}, true); }
        catch { /* branch was not created or is still in use */ }
      }
      try { await deleteTask(item.child.id, { discard: true }); }
      catch { /* best effort rollback */ }
    }
    try { await removeSharedDir(parentTaskId); }
    catch { /* best effort rollback */ }
  }

  private ensureSessionPrepared(session: OrchestratorQueueSession): Promise<PrepareResult> {
    const record = this.recordForSession(session);
    if (!record) throw new DomainError('Multitask repository not found', 404);
    let pending = this.prepared.get(record.child_task_id);
    if (!pending) {
      const next = this.prepareChild(record.child_task_id).then(result => {
        if (!result.ok && this.prepared.get(record.child_task_id) === next) this.prepared.delete(record.child_task_id);
        return result;
      });
      this.prepared.set(record.child_task_id, next);
      pending = next;
    }
    return pending;
  }

  private async prepareChild(childTaskId: string): Promise<PrepareResult> {
    try {
      await ensureWorkspaceSetup(childTaskId);
      const links = await applyRepoLinksForTarget(childTaskId);
      if (!links.ok) return { ok: false, log: links.log, error: links.error };
      await captureUpstreamSnapshots(childTaskId);
      return { ok: true, log: links.log, error: '' };
    } catch (error) {
      return { ok: false, log: '', error: error instanceof Error ? error.message : String(error) };
    }
  }

  private pauseForPrepareFailures(
    failures: { session: OrchestratorQueueSession; result: PrepareResult }[],
    stage: { sessions: OrchestratorQueueSession[] },
  ): void {
    const reasons: string[] = [];
    for (const failure of failures) {
      const text = [failure.result.error, failure.result.log].filter(Boolean).join('\n').trim() || 'Не удалось подготовить репозиторий';
      reasons.push(text);
      for (const session of stage.sessions) {
        if (session.projectId !== failure.session.projectId || session.status !== 'queued') continue;
        session.status = 'waiting_for_developer';
        session.reason = text;
        this.emit({ type: 'session_waiting', sessionId: session.id, message: text });
      }
    }
    this.pauseKind = 'before_start';
    this.pausedStageIndex = this.queue.stageIndex;
    Object.assign(this.queue, { status: 'paused', reason: [...new Set(reasons)].join('\n'), pauseRequested: false });
    this.save();
    this.emit({ type: 'queue_paused', stageIndex: this.queue.stageIndex });
  }

  private pauseAtBarrier(kind: PauseKind, reason: string, childTaskId?: string): void {
    if (this.queue.status !== 'running') return;
    this.pauseKind = kind;
    this.pausedChildTaskId = childTaskId;
    this.pausedStageIndex = this.queue.stageIndex;
    Object.assign(this.queue, { status: 'paused', reason, pauseRequested: false });
    this.save();
    this.emit({ type: 'queue_paused', stageIndex: this.queue.stageIndex });
  }

  // Start every queued session of the current stage, skipping stages with nothing left to do.
  private async runStage(): Promise<void> {
    const { stages } = this.queue;
    while (this.queue.stageIndex < stages.length && !stages[this.queue.stageIndex].sessions.some(s => s.status === 'queued')) this.queue.stageIndex++;
    if (this.queue.stageIndex >= stages.length) return this.finish();
    const stage = stages[this.queue.stageIndex];
    this.save();
    if (this.isMultitask()) {
      const queued = stage.sessions.filter(s => s.status === 'queued');
      const unique = new Map<string, OrchestratorQueueSession>();
      for (const session of queued) {
        if (session.projectId && !unique.has(session.projectId)) unique.set(session.projectId, session);
      }
      const failures: { session: OrchestratorQueueSession; result: PrepareResult }[] = [];
      await Promise.all([...unique.values()].map(async session => {
        const result = await this.ensureSessionPrepared(session);
        if (!result.ok) failures.push({ session, result });
      }));
      if (failures.length) {
        if (this.queue.status === 'running') this.pauseForPrepareFailures(failures, stage);
        return;
      }
      if (this.queue.status !== 'running') return;
    }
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
    if (session.kind === 'review_fix') {
      if (chat.status === 'waiting') { this.waitForDeveloper(session, chat.reason, false); return; }
      if (chat.status === 'error') {
        if (this.supervisor) await this.supervisor.handleIncident(session, 'agent_error', chat.reason || 'Ошибка исправителя');
        else this.waitForDeveloper(session, chat.reason || 'Ошибка исправителя');
        return;
      }
      const decisions = session.reviewId
        ? moduleDependencies.review.unresolvedDecisionSummary(session.reviewId, session.reviewItemIds ?? [])
        : { needsDecision: 0, summary: '' };
      if (decisions.needsDecision > 0) {
        if (this.supervisor) await this.supervisor.handleIncident(session, 'review_needs_decision', decisions.summary);
        else this.waitForDeveloper(session, decisions.summary);
        return;
      }
      if (chat.status === 'complete' || chat.status === 'ready') {
        session.status = 'running';
        await this.completeSession(session);
        return;
      }
      const reason = chat.reason || 'Агент остановился без отчёта';
      if (this.supervisor) await this.supervisor.handleIncident(session, 'turn_end_no_report', reason);
      else this.waitForDeveloper(session, reason);
      return;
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

  /** Orchestrator decision: hand the step to the developer in the orchestrator chat. */
  escalate(session: OrchestratorQueueSession, summary: string, options?: string[]): void {
    const reason = options?.length ? `${summary}\n${options.map(option => `- ${option}`).join('\n')}` : summary;
    session.status = 'waiting_for_developer';
    session.reason = reason;
    this.save();
  }

  emitOrchestratorWaiting(sessionId: string, orchestratorSessionId: string, message: string): void {
    this.emit({ type: 'orchestrator_waiting', sessionId, orchestratorSessionId, message });
  }

  /** Hand a developer's disagreement with a deviation to the orchestrator chat. */
  async handleDeviationDispute(deviation: TaskDeviation): Promise<void> {
    await this.supervisor?.notifyDeviationDispute(deviation);
  }

  /** Orchestrator tool: pass a fix request to the step's executor chat. */
  async requestDeviationFix(deviationId: string, message?: string): Promise<TaskDeviation> {
    const deviation = getTaskDeviation(this.queue.taskId, deviationId);
    if (!deviation) throw new DomainError('Deviation not found', 404);
    if (deviation.status === 'superseded') throw new DomainError('Отклонение уже снято', 409);
    if (!['running', 'paused'].includes(this.queue.status)) throw new DomainError('Очередь не запущена', 409);
    const session = this.sessions().find(item => item.sessionId && item.sessionId === deviation.stepSessionId)
      ?? this.sessions().find(item => (item.points ?? []).some(point => (deviation.stepIds ?? []).includes(point)));
    if (!session?.sessionId) throw new DomainError('Чат исполнителя не найден', 409);
    try { getChat(session.sessionId); } catch { throw new DomainError('Чат исполнителя не найден', 409); }
    const comment = deviation.disputeComment?.trim() || 'переделать без этого отклонения';
    const extra = typeof message === 'string' && message.trim() ? `${message.trim()}\n` : '';
    const text = `Разработчик не согласен с отклонением «${deviation.summary}» (${deviation.id}).\n${extra}Что переделать: ${comment}.\nКогда закончишь, вызови Plangent MCP tool report_deviation_fix с deviation_id "${deviation.id}" и outcome "fixed" или "cannot_fix" (и коротким comment, если не можешь исправить).`;
    markDeviationFix(this.queue.taskId, deviation.id, 'assigned');
    try {
      await waitForSessionTurnEnd(session.sessionId);
      await runAgentWork(session.sessionId, [{ type: 'text', text }]);
    } catch (error) {
      markDeviationFix(this.queue.taskId, deviation.id, 'needs_human', { resolution: error instanceof Error ? error.message : String(error) });
      throw error;
    }
    return getTaskDeviation(this.queue.taskId, deviation.id)!;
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
    this.supervisor.cancelStepIncident(session.id);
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
    if (!session) return;
    if (this.queue.status === 'paused' && this.pauseKind === 'before_start' && session.status === 'waiting_for_developer') {
      Object.assign(this.queue, { status: 'running', reason: undefined });
      this.pauseKind = undefined;
      this.pausedStageIndex = undefined;
      for (const item of this.queue.stages[this.queue.stageIndex]?.sessions ?? []) {
        if (item.status === 'waiting_for_developer') { item.status = 'queued'; item.reason = undefined; }
      }
      this.save();
      await this.runStage();
      return;
    }
    if (session.status === 'complete') return;
    this.supervisor?.cancelStepIncident(id);
    await this.killSessionProcess(session);
    markChatsStopped(session, 'Шаг начат заново в новом чате');
    session.reason = undefined;
    const record = this.recordForSession(session);
    if (record) this.prepared.delete(record.child_task_id);
    await this.launchSession(session);
  }

  private sessionTarget(session: OrchestratorQueueSession): {
    parentTask: Task;
    parentProject: Project;
    chatTask: Task;
    chatProject: Project;
    record: MultitaskRepoRecord | null;
    isMultitask: boolean;
  } | null {
    const parentTask = getTask(this.queue.taskId);
    const parentProject = getProject(this.queue.projectId);
    if (!parentTask || !parentProject) return null;
    if (!session.projectId) {
      return { parentTask, parentProject, chatTask: parentTask, chatProject: parentProject, record: null, isMultitask: false };
    }
    const record = this.recordForSession(session);
    if (!record) return null;
    const childTask = getTask(record.child_task_id);
    const childProject = getProject(record.project_id);
    if (!childTask || !childProject) return null;
    return { parentTask, parentProject, chatTask: childTask, chatProject: childProject, record, isMultitask: true };
  }

  private async launchSession(session: OrchestratorQueueSession): Promise<void> {
    const target = this.sessionTarget(session);
    const baseAgent = getAgent(session.agentId);
    const agent = baseAgent && {
      ...baseAgent,
      model: session.model || baseAgent.model,
      reasoning_effort: session.reasoningEffort || baseAgent.reasoning_effort,
    };

    if (!target || !agent) {
      session.status = 'failed';
      session.reason = 'Не найдены задача, проект или агент';
      this.save();
      this.emit({ type: 'session_failed', sessionId: session.id, reason: session.reason });
      await this.maybeAdvance();
      return;
    }
    const { parentTask, parentProject, chatTask, chatProject, record, isMultitask } = target;

    if (session.kind === 'review') {
      const iteration = session.reviewIteration ?? 1;
      const expectedReviewId = iteration > 1 ? session.reviewId : undefined;
      let options: { expectedReviewId?: string; range?: { mode: 'task' | 'worktree' | 'branch'; ref?: string } } | undefined;
      if (expectedReviewId) {
        const sourceStage = this.findSourceReviewStage(expectedReviewId, session.projectId);
        const sourceSessions = sourceStage?.sessions.filter(item => item.kind === 'review'
          && item.reviewId === expectedReviewId && item.projectId === session.projectId) ?? [];
        options = { expectedReviewId, range: this.reviewRangeOf(sourceSessions) };
      }
      session.status = 'reviewing';
      session.remarks = 0;
      if (!expectedReviewId) session.reviewId = undefined;
      session.sessionId = undefined;
      try {
        if (isMultitask && record) {
          const childQueue = { ...this.queue, taskId: chatTask.id, projectId: chatProject.id } as TaskQueue;
          Object.defineProperty(childQueue, 'status', { get: () => this.queue.status, enumerable: true });
          await moduleDependencies.review.launchTaskReview(childQueue, session, agent, () => this.save(), false, options);
        } else {
          await moduleDependencies.review.launchTaskReview(this.queue, session, agent, () => this.save(), false, options);
        }
      } catch (error) {
        await this.failReview(session, String(error));
      }
      return;
    }

    if (session.kind === 'review_fix') {
      await this.launchReviewFix(session, agent, chatTask, chatProject);
      return;
    }

    if (isMultitask) {
      const ready = await this.ensureSessionPrepared(session);
      if (!ready.ok) {
        const stage = this.queue.stages[this.queue.stageIndex] ?? { sessions: [session] };
        this.pauseForPrepareFailures([{ session, result: ready }], stage);
        return;
      }
    }

    // Ensure plan file exists
    let plan = getLatestPlan(parentTask.id);
    if (!plan) {
      plan = createPlan({ task_id: parentTask.id, content: '' });
    }
    const planRelPath = getPlanFilePath(parentProject.repo_path, parentTask.key);
    await materializePlanFile(parentTask, plan, parentProject.repo_path);
    watchPlanFile(parentTask, plan.id, parentProject.repo_path);

    // Build session-specific prompt
    const points = session.points ?? [];
    const purpose = session.queueMode === 'review_first' ? 'preflight' : 'execute';
    const repoRoot = isMultitask ? (activeWorkspace(chatTask.id)?.path ?? rootForTask(chatTask.id)) : rootForTask(parentTask.id);
    const prompt = buildPrompt({
      taskId: parentTask.id, repoPath: repoRoot, analysisRepoPath: parentProject.repo_path,
      projectName: isMultitask ? `${parentProject.name} · ${chatProject.name}` : parentProject.name,
      taskKey: parentTask.key,
      taskTitle: parentTask.title ?? undefined,
      taskDescription: parentTask.description ?? undefined,
      planContent: plan.content,
      planFilePath: planRelPath,
      planTemplate: resolvePlanTemplate(parentProject.id),
      points: session.points ?? [],
      purpose,
    });
    const orchestratorOn = !!this.supervisor?.isOrchestratorEnabled();
    const activeDeviations = listActiveTaskDeviations(parentTask.id);
    const deviationNote = activeDeviations.length
      ? '\n\n# Active deviations from the plan\n' + activeDeviations.map(item => `- ${item.id} [${item.source}/${item.status}] steps ${item.stepIds.join(', ') || '—'}: ${item.summary} — ${item.reason}`).join('\n')
      : '';
    const report = session.queueMode === 'review_first' ? '' : orchestratorOn ? EXECUTION_REPORT_WITH_ORCHESTRATOR : EXECUTION_REPORT;
    const upstreamRoots = isMultitask
      ? resolveUpstreamRepos(parentTask.id, chatTask.id)
        .map(upstream => activeWorkspace(upstream.child_task_id)?.path)
        .filter((value): value is string => !!value)
      : [];
    const chat = createChat({
      project_id: chatProject.id, task_id: chatTask.id, // Plangent's protocol and task context go as a hidden briefing; the chat shows only the short request.
      metadata: {
        queue_step: true,
        reasoningEffort: agent.reasoning_effort,
        briefing: prompt + report + deviationNote,
        ...(upstreamRoots.length ? { read_only_roots: upstreamRoots } : {}),
      },
      agent_id: agent.id, model: agent.model, step_ids: points, role: 'executor',
      policy: session.queueMode === 'review_first' ? 'read-only' : session.permissionPolicy,
      title: `${isMultitask ? chatTask.key : parentTask.key} · ${points.join(', ')}`,
    });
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
    if ((session.kind ?? 'steps') === 'steps' && plan && task && project) {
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
    const repoRecord = this.recordForSession(session);
    if (repoRecord) {
      try { await moduleDependencies.work?.recomputeStaleForUpstream(repoRecord.child_task_id); }
      catch { /* stale recomputation must not block queue progress */ }
    }
    await this.maybeAdvance();
  }

  private findSourceReviewStage(reviewId: string, projectId?: string): QueueStage | undefined {
    const matches = (stage: QueueStage) => stage.sessions.some(session => session.kind === 'review'
      && session.reviewId === reviewId && session.projectId === projectId);
    for (let index = this.queue.stageIndex - 1; index >= 0; index--) {
      if (matches(this.queue.stages[index])) return this.queue.stages[index];
    }
    for (const run of this.queue.history ?? []) {
      for (let index = run.stages.length - 1; index >= 0; index--) {
        if (matches(run.stages[index])) return run.stages[index];
      }
    }
    return undefined;
  }

  private reviewRangeOf(sessions: OrchestratorQueueSession[]): { mode: 'task' | 'worktree' | 'branch'; ref?: string } {
    for (const session of sessions) {
      if (!session.sessionId) continue;
      try {
        const range = getChat(session.sessionId).metadata.task_review_range as { mode?: unknown; ref?: unknown } | undefined;
        if (range && (range.mode === 'task' || range.mode === 'worktree' || range.mode === 'branch')) {
          const ref = typeof range.ref === 'string' && range.ref.trim() ? range.ref : undefined;
          if (range.mode !== 'branch' || ref) return { mode: range.mode, ...(ref ? { ref } : {}) };
        }
      } catch { /* the reviewer chat may be gone */ }
    }
    return { mode: 'task' };
  }

  private async capturedForReviewSessions(sessions: OrchestratorQueueSession[], root: string): Promise<RepositoryInfo | null> {
    for (const session of sessions) {
      if (!session.sessionId) continue;
      try {
        const metadata = getChat(session.sessionId).metadata;
        if (Object.prototype.hasOwnProperty.call(metadata, 'task_review_repository'))
          return (metadata.task_review_repository as RepositoryInfo | null | undefined) ?? null;
      } catch { /* the reviewer chat may be gone */ }
    }
    return repositoryInfo(root);
  }

  private async failReviewAutoFix(reason: string): Promise<void> {
    await this.stop(reason);
    this.queue.status = 'failed';
    this.queue.reason = reason;
    this.queue.pauseRequested = false;
    this.save();
    this.emit({ type: 'run_failed', reason });
  }

  private createReviewFixSession(stage: QueueStage, reviewSession: OrchestratorQueueSession, itemIds: string[], iteration: number): OrchestratorQueueSession {
    const config = stage.reviewAutoFix!;
    const projectId = reviewSession.projectId ?? this.queue.projectId;
    const pick: CodeFixerPick = config.per_iteration?.[iteration - 1] ?? config;
    const fallbackPolicy = effectiveGitSettings(projectId).values.fixer_agent_policy || 'allow-all';
    const policy = pick.policy ?? config.policy ?? fallbackPolicy;
    if (!FIXER_POLICIES.includes(policy as ExecutionPolicy)) throw new DomainError('Invalid fixer policy: ' + policy, 400);
    const resolved = fixerAgent(projectId, { agentId: pick.agent_id, model: pick.model, effort: pick.effort });
    if (!getAgent(resolved.agentId)) throw new DomainError('Агент-исправитель не найден', 400);
    return {
      id: uuidv4(),
      kind: 'review_fix',
      status: 'queued',
      ...(reviewSession.projectId ? { projectId: reviewSession.projectId } : {}),
      agentId: resolved.agentId,
      ...(resolved.model ? { model: resolved.model } : {}),
      ...(resolved.effort ? { reasoningEffort: resolved.effort } : {}),
      queueMode: 'execute',
      permissionPolicy: policy as ExecutionPolicy,
      reviewId: reviewSession.reviewId,
      reviewIteration: iteration,
      reviewItemIds: itemIds,
    };
  }

  private async advanceReviewStageAutoFix(stage: QueueStage): Promise<boolean> {
    if (stage.sessions.some(session => session.kind === 'review_fix')) return this.advanceReviewFixStage(stage);
    const config: CodeReviewAutoFixConfig | undefined = stage.reviewAutoFix;
    const reviews = stage.sessions.filter(session => session.kind === 'review');
    if (!config?.enabled || !reviews.length || !reviews.every(session => session.status === 'complete')) return true;
    const groups = new Map<string, OrchestratorQueueSession[]>();
    for (const session of reviews) {
      const key = `${session.projectId ?? ''}\u0000${session.reviewId ?? ''}`;
      const group = groups.get(key) ?? [];
      group.push(session);
      groups.set(key, group);
    }
    const iteration = Math.max(1, ...reviews.map(session => session.reviewIteration ?? 1));
    const fixes: OrchestratorQueueSession[] = [];
    for (const group of groups.values()) {
      const lead = group[0];
      const target = this.sessionTarget(lead);
      if (!target || !lead.reviewId) {
        await this.failReviewAutoFix('Не найдены задача, проект или ревью для автоисправления');
        return false;
      }
      const root = rootForTask(target.chatTask.id);
      const captured = await this.capturedForReviewSessions(group, root);
      try {
        await moduleDependencies.review.assertReviewInvariants({
          projectId: target.chatProject.id, taskId: target.chatTask.id, reviewId: lead.reviewId, root, captured,
        });
      } catch (error) {
        await this.failReviewAutoFix(error instanceof Error ? error.message : String(error));
        return false;
      }
      const reviewerSessionIds = group.map(session => session.sessionId).filter((id): id is string => !!id);
      const itemIds = moduleDependencies.review.collectIterationDraftItemIds(lead.reviewId, reviewerSessionIds);
      if (!itemIds.length) continue;
      try {
        fixes.push(this.createReviewFixSession(stage, lead, itemIds, iteration));
      } catch (error) {
        await this.failReviewAutoFix(error instanceof Error ? error.message : String(error));
        return false;
      }
    }
    if (!fixes.length) return true;
    this.queue.stages.splice(this.queue.stageIndex + 1, 0, { id: uuidv4(), pauseAfter: false, sessions: fixes });
    this.save();
    return true;
  }

  private async launchReviewFix(session: OrchestratorQueueSession, agent: Agent, chatTask: Task, chatProject: Project): Promise<void> {
    const active = () => this.queue.status === 'running' && session.status === 'running';
    const markFailed = async (message: string): Promise<void> => {
      if (!active()) return;
      session.status = 'failed';
      session.reason = message;
      this.save();
      this.emit({ type: 'session_failed', sessionId: session.id, reason: message });
      await this.failReviewAutoFix(message);
    };
    session.status = 'running';
    session.reason = undefined;
    const sourceStage = session.reviewId ? this.findSourceReviewStage(session.reviewId, session.projectId) : undefined;
    const sourceSessions = sourceStage?.sessions.filter(item => item.kind === 'review'
      && item.reviewId === session.reviewId && item.projectId === session.projectId) ?? [];
    const root = rootForTask(chatTask.id);
    try {
      if (!session.reviewId || !session.reviewItemIds?.length) throw new DomainError('Не заданы замечания для исправления', 409);
      const captured = await this.capturedForReviewSessions(sourceSessions, root);
      await moduleDependencies.review.assertReviewInvariants({
        projectId: chatProject.id, taskId: chatTask.id, reviewId: session.reviewId, root, captured,
      });
    } catch (error) {
      await markFailed(error instanceof Error ? error.message : String(error));
      return;
    }
    if (!active()) return;
    const workspaceId = activeWorkspace(chatTask.id)?.id;
    const chat = createChat({
      project_id: chatProject.id, task_id: chatTask.id,
      agent_id: agent.id, model: agent.model,
      role: 'task-chat', policy: session.permissionPolicy,
      title: `${chatTask.key} · Исправление ревью`,
      metadata: {
        queue_step: true,
        ...(workspaceId ? { workspace_id: workspaceId } : {}),
        reasoningEffort: agent.reasoning_effort,
        briefing: QUEUE_FIX_BRIEFING,
      },
    });
    session.sessionId = chat.id;
    session.mode = 'acp';
    session.status = 'running';
    session.reason = undefined;
    this.save();
    this.emit({ type: 'session_started', sessionId: session.id, terminalSessionId: chat.id, mode: 'acp', points: [] });
    try {
      await moduleDependencies.review.sendQueueFixRound(chatProject.id, chatTask.id, session.reviewId!, chat.id, session.reviewItemIds ?? [], {
        cancelled: () => !active(),
      });
    } catch (error) {
      await markFailed(error instanceof Error ? error.message : String(error));
    }
  }

  private async advanceReviewFixStage(stage: QueueStage): Promise<boolean> {
    const fixes = stage.sessions.filter(session => session.kind === 'review_fix' && session.status === 'complete');
    if (!fixes.length) return true;
    const nextSessions: OrchestratorQueueSession[] = [];
    let nextConfig: CodeReviewAutoFixConfig | undefined;
    const seen = new Set<string>();
    for (const session of fixes) {
      if (!session.reviewId) continue;
      const groupKey = `${session.projectId ?? ''}\u0000${session.reviewId}`;
      if (seen.has(groupKey)) continue;
      seen.add(groupKey);
      const iteration = session.reviewIteration ?? 1;
      const sourceStage = this.findSourceReviewStage(session.reviewId, session.projectId);
      const config = sourceStage?.reviewAutoFix;
      if (!sourceStage || !config?.enabled || iteration >= config.iterations) continue;
      const sourceSessions = sourceStage.sessions.filter(item => item.kind === 'review'
        && item.reviewId === session.reviewId && item.projectId === session.projectId);
      const target = this.sessionTarget(session);
      if (!target || !sourceSessions.length) {
        await this.failReviewAutoFix('Не найдены ревьюеры для следующей итерации автоисправления');
        return false;
      }
      const root = rootForTask(target.chatTask.id);
      const captured = await this.capturedForReviewSessions(sourceSessions, root);
      try {
        await moduleDependencies.review.assertReviewInvariants({
          projectId: target.chatProject.id, taskId: target.chatTask.id, reviewId: session.reviewId, root, captured,
        });
      } catch (error) {
        await this.failReviewAutoFix(error instanceof Error ? error.message : String(error));
        return false;
      }
      const range = this.reviewRangeOf(sourceSessions);
      try {
        const hasDiff = await moduleDependencies.review.hasReviewDiff({
          taskId: target.chatTask.id, root, mode: range.mode, ref: range.ref,
        });
        if (!hasDiff) continue;
      } catch (error) {
        await this.failReviewAutoFix(error instanceof Error ? error.message : String(error));
        return false;
      }
      const nextIteration = iteration + 1;
      nextConfig ??= config;
      nextSessions.push(...sourceSessions.map((original): OrchestratorQueueSession => ({
        id: uuidv4(),
        kind: 'review',
        status: 'queued',
        ...(original.projectId ? { projectId: original.projectId } : {}),
        agentId: original.agentId,
        ...(original.model ? { model: original.model } : {}),
        ...(original.reasoningEffort ? { reasoningEffort: original.reasoningEffort } : {}),
        ...(original.skillId ? { skillId: original.skillId } : {}),
        ...(original.reviewContext ? { reviewContext: original.reviewContext } : {}),
        queueMode: original.queueMode ?? 'execute',
        permissionPolicy: original.permissionPolicy,
        reviewIteration: nextIteration,
        reviewId: session.reviewId,
      })));
    }
    if (!nextSessions.length) return true;
    this.queue.stages.splice(this.queue.stageIndex + 1, 0, {
      id: uuidv4(),
      pauseAfter: false,
      sessions: nextSessions,
      ...(nextConfig ? { reviewAutoFix: nextConfig } : {}),
    });
    this.save();
    return true;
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

    const target = this.sessionTarget(session);
    if (!target) throw new Error('Missing task or project');
    const { parentTask, parentProject, chatTask, isMultitask } = target;
    const plan = getLatestPlan(parentTask.id);
    const planRelPath = getPlanFilePath(parentProject.repo_path, parentTask.key);
    const repoRoot = isMultitask ? (activeWorkspace(chatTask.id)?.path ?? rootForTask(chatTask.id)) : rootForTask(parentTask.id);
    const prompt = buildPrompt({
      taskId: parentTask.id, repoPath: repoRoot, analysisRepoPath: parentProject.repo_path,
      projectName: isMultitask ? `${parentProject.name} · ${target.chatProject.name}` : parentProject.name,
      taskKey: parentTask.key,
      taskTitle: parentTask.title ?? undefined,
      taskDescription: parentTask.description ?? undefined,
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
    if (this.queue.status === 'paused' && this.pauseKind === 'before_start') {
      const stage = this.queue.stages[this.queue.stageIndex];
      const session = stage?.sessions.find(item => item.id === sessionId && item.status === 'waiting_for_developer');
      if (session && stage) {
        session.status = 'failed';
        session.reason = reason;
        this.save();
        this.emit({ type: 'session_failed', sessionId: session.id, reason });
        if (stage.sessions.some(item => item.status === 'waiting_for_developer')) return;
        Object.assign(this.queue, { status: 'running', reason: undefined });
        this.pauseKind = undefined;
        this.pausedStageIndex = undefined;
        this.save();
        if (stage.sessions.some(item => item.status === 'queued')) await this.runStage();
        else await this.maybeAdvance();
        return;
      }
    }
    if (this.queue.status === 'paused' && this.pauseKind === 'after_complete' && this.pausedChildTaskId) {
      this.afterCompleteDone.add(this.afterCompleteKey(this.queue.stageIndex, this.pausedChildTaskId));
      Object.assign(this.queue, { status: 'running', reason: undefined });
      this.pauseKind = undefined;
      this.pausedChildTaskId = undefined;
      this.pausedStageIndex = undefined;
      this.save();
      await this.maybeAdvance();
      return;
    }
    if (this.queue.status === 'paused' && this.pauseKind === 'auto_review' && this.pausedChildTaskId) {
      this.autoReviewDone.add(this.autoReviewKey(this.queue.stageIndex, this.pausedChildTaskId));
      Object.assign(this.queue, { status: 'running', reason: undefined });
      this.pauseKind = undefined;
      this.pausedChildTaskId = undefined;
      this.pausedStageIndex = undefined;
      this.save();
      await this.maybeAdvance();
      return;
    }
    if (this.queue.status === 'paused' && this.pauseKind === 'l2') {
      this.l2Done.add(this.queue.stageIndex);
      Object.assign(this.queue, { status: 'running', reason: undefined });
      this.pauseKind = undefined;
      this.pausedStageIndex = undefined;
      this.save();
      await this.maybeAdvance();
      return;
    }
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
    const kind = this.pauseKind;
    const stageIndex = this.queue.stageIndex;
    Object.assign(this.queue, { status: 'running', reason: undefined, pauseRequested: false });
    this.pauseKind = undefined;
    this.pausedChildTaskId = undefined;
    this.pausedStageIndex = undefined;
    if (!kind || kind === 'stage') {
      this.queue.stageIndex = stageIndex + 1;
      this.save();
      await this.runStage();
      return;
    }
    if (kind === 'before_start') {
      const stage = this.queue.stages[stageIndex];
      for (const session of stage?.sessions ?? []) {
        if (session.status === 'waiting_for_developer') { session.status = 'queued'; session.reason = undefined; }
      }
      this.save();
      await this.runStage();
      return;
    }
    this.save();
    await this.maybeAdvance();
  }

  // Stop the whole queue. Finished work stays finished; sessions in flight become `stopped`
  // and run again (for their undone points) when the queue is relaunched.
  async stop(reason = 'Остановлена разработчиком'): Promise<void> {
    active.delete(this.queue.taskId);
    await cancelStageHandoff(this.queue.taskId).catch(() => {});
    await this.supervisor?.dispose(reason);
    const inFlight = this.sessions().filter(s => isActive(s) || ((s.kind === 'review' || s.kind === 'review_fix') && s.status === 'queued'));
    // An executor that already reported complete_step has finished its steps: they are checked off, not lost to the stop.
    const reported = inFlight.filter(s => s.kind !== 'review' && s.kind !== 'review_fix' && s.sessionId && s.status === 'running' && getChat(s.sessionId).status === 'complete');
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
    // The orchestrator chat stays available for discussion even while the unfinished queue is stopped.
    if (this.queue.orchestratorSessionId) {
      try { updateChat(this.queue.orchestratorSessionId, { status: 'ready', reason: '' }); } catch { /* deleted chat */ }
    }
    for (const id of [...this.autoReviewChatIds]) {
      try { await cancelChat(id); await closeSession(id); } catch { /* already closed */ }
    }
    this.autoReviewChatIds.clear();
  }

  private autoReviewKey(stageIndex: number, childTaskId: string): string {
    return `${stageIndex}:${childTaskId}`;
  }

  private afterCompleteKey(stageIndex: number, childTaskId: string): string {
    return `${stageIndex}:${childTaskId}`;
  }

  private async runAutoReview(record: MultitaskRepoRecord): Promise<{ ok: boolean; error?: string }> {
    const parentTask = getTask(this.queue.taskId);
    const childProject = getProject(record.project_id);
    if (!parentTask || !childProject) return { ok: false, error: 'Не найдена задача или проект авто-ревью' };
    if (!parentTask.auto_review) return { ok: true };
    const pick = parentTask.review_agent;
    const selected = reviewAgent(childProject.id, pick ? { agentId: pick.agent_id, model: pick.model, effort: pick.effort } : undefined);
    const baseAgent = getAgent(selected.agentId);
    if (!baseAgent) return { ok: false, error: 'Агент авто-ревью не найден' };
    const agent = {
      ...baseAgent,
      model: selected.model || baseAgent.model,
      reasoning_effort: selected.effort || baseAgent.reasoning_effort,
    };
    const item: OrchestratorQueueSession = {
      id: uuidv4(), kind: 'review', projectId: record.project_id, status: 'reviewing',
      agentId: agent.id, queueMode: 'execute', permissionPolicy: 'ask',
    };
    const childQueue = { ...this.queue, taskId: record.child_task_id, projectId: childProject.id } as TaskQueue;
    Object.defineProperty(childQueue, 'status', { get: () => this.queue.status, enumerable: true });
    try {
      await moduleDependencies.review.launchTaskReview(childQueue, item, agent, () => this.save(), true);
    } catch (error) {
      return { ok: false, error: error instanceof Error ? error.message : String(error) };
    }
    if (!item.sessionId) return { ok: true };
    const chatId = item.sessionId;
    this.autoReviewChatIds.add(chatId);
    try {
      while (this.queue.status === 'running') {
        let chat;
        try { chat = getChat(chatId); }
        catch { return { ok: false, error: 'Сессия авто-ревью не найдена' }; }
        if (chat.status === 'complete') { markAgentWorkFinished(chatId); return { ok: true }; }
        if (chat.status === 'error') { markAgentWorkFinished(chatId); return { ok: false, error: chat.reason || 'Авто-ревью завершилось ошибкой' }; }
        if (chat.status === 'waiting') return { ok: false, error: chat.reason || 'Авто-ревью ждёт разработчика' };
        if (history(chatId).some(event => event.type === 'turn_end')) {
          await new Promise(resolve => setTimeout(resolve, 25));
          const latest = getChat(chatId);
          if (latest.status === 'complete' || latest.status === 'error' || latest.status === 'waiting') continue;
          updateChat(chatId, { status: 'complete' });
          markAgentWorkFinished(chatId);
          return { ok: true };
        }
        await new Promise(resolve => setTimeout(resolve, 25));
      }
      return { ok: false, error: 'Очередь остановлена' };
    } finally {
      this.autoReviewChatIds.delete(chatId);
    }
  }

  private async runMultitaskBarrier(stageIndex: number): Promise<boolean> {
    const stage = this.queue.stages[stageIndex];
    if (!stage) return true;
    const parentTask = getTask(this.queue.taskId);
    const records = this.reposForStage(stageIndex);
    if (parentTask?.auto_review) {
      for (const record of records) {
        const sessions = stage.sessions.filter(session => session.projectId === record.project_id);
        const hasSteps = sessions.some(session => (session.kind ?? 'steps') === 'steps' && session.status === 'complete');
        const hasExplicitReview = sessions.some(session => session.kind === 'review');
        if (!hasSteps || hasExplicitReview) continue;
        const key = this.autoReviewKey(stageIndex, record.child_task_id);
        if (this.autoReviewDone.has(key)) continue;
        const result = await this.runAutoReview(record);
        if (this.queue.status !== 'running') return false;
        if (!result.ok) {
          this.pauseAtBarrier('auto_review', result.error ?? 'Авто-ревью не завершено', record.child_task_id);
          return false;
        }
        this.autoReviewDone.add(key);
      }
    }
    for (const record of records) {
      const key = this.afterCompleteKey(stageIndex, record.child_task_id);
      if (this.afterCompleteDone.has(key)) continue;
      const result = await runAfterCompleteHooks(record.child_task_id);
      if (this.queue.status !== 'running') return false;
      if (!result.ok) {
        const reason = [result.error, result.log].filter(Boolean).join('\n').trim() || 'Хук after_complete завершился ошибкой';
        this.pauseAtBarrier('after_complete', reason, record.child_task_id);
        return false;
      }
      this.afterCompleteDone.add(key);
    }
    const hasNext = this.queue.stages.slice(stageIndex + 1)
      .some(stageItem => stageItem.sessions.some(session => session.status === 'queued' || isActive(session)));
    if (hasNext && !this.l2Done.has(stageIndex)) {
      const result = await runStageHandoff(this.queue, stageIndex, this.supervisor);
      if (this.queue.status !== 'running') return false;
      if (!result.ok) {
        this.pauseAtBarrier('l2', result.reason, undefined);
        return false;
      }
      this.l2Done.add(stageIndex);
    }
    return true;
  }

  // Once every session of the stage is done, go on — or pause if the stage asks for it.
  private async maybeAdvance(): Promise<void> {
    if (this.queue.status !== 'running') return;
    if (this.advancing) { this.advanceAgain = true; return this.advancing; }
    this.advancing = (async () => {
      try {
        do {
          this.advanceAgain = false;
          await this.advanceOnce();
        } while (this.advanceAgain && this.queue.status === 'running');
      } finally {
        this.advancing = undefined;
      }
    })();
    return this.advancing;
  }

  private async advanceOnce(): Promise<void> {
    if (this.queue.status !== 'running') return;
    const stage = this.queue.stages[this.queue.stageIndex];
    if (!stage) { await this.finish(); return; }
    if (stage.sessions.some(isActive) || stage.sessions.some(s => s.status === 'queued')) return;
    if (!(await this.advanceReviewStageAutoFix(stage))) return;
    if (this.queue.status !== 'running') return;
    if (this.isMultitask()) {
      const ready = await this.runMultitaskBarrier(this.queue.stageIndex);
      if (!ready || this.queue.status !== 'running') return;
    }
    const hasNext = this.queue.stages.slice(this.queue.stageIndex + 1).some(st => st.sessions.some(s => s.status === 'queued'));
    if (hasNext && (stage.pauseAfter || this.queue.pauseRequested)) {
      // The stage's agents stay alive so the developer can talk to them during the review.
      this.pauseKind = 'stage';
      this.pausedStageIndex = this.queue.stageIndex;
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
    await cancelStageHandoff(this.queue.taskId).catch(() => {});
    const failed = this.sessions().filter(s => s.status === 'failed').length;
    const reviewed = this.sessions().filter(s => s.kind === 'review');
    const remarks = reviewed.length ? reviewed.reduce((n, s) => n + (s.remarks ?? 0), 0) : undefined;
    const deviations = countRunDeviations(this.queue.taskId, this.runStepSessionIds, this.queue.orchestratorSessionId);
    await this.supervisor?.dispose();
    Object.assign(this.queue, { status: 'finished', pauseRequested: false, reason: undefined, stageIndex: 0 });
    archiveFinished(this.queue);
    archiveOrchestratorSession(this.queue);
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

/**
 * Executor asks the queue orchestrator to allow a deviation from the plan. Without an active
 * orchestrator (or outside a live queue step) the executor itself decides and records it.
 */
export async function requestQueueDeviation(
  session: AgentSession,
  proposal: DeviationInput,
): Promise<{ pending?: boolean; recorded?: boolean; message: string; deviation?: TaskDeviation }> {
  const summary = typeof proposal?.summary === 'string' ? proposal.summary.trim() : '';
  const reason = typeof proposal?.reason === 'string' ? proposal.reason.trim() : '';
  if (!summary || !reason) throw new DomainError('Deviation requires non-empty summary and reason');
  const taskId = session.task_id;
  if (!taskId) throw new DomainError('Task not found', 404);
  const orch = active.get(taskId);
  const step = orch?.sessions().find(item => item.sessionId === session.id);
  const canArbitrate = !!orch && !!step && orch.supervisor?.isOrchestratorEnabled()
    && step.status === 'running' && (step.kind ?? 'steps') === 'steps' && step.queueMode !== 'review_first';
  if (!canArbitrate) {
    const [deviation] = recordTaskDeviations({
      taskId,
      stepIds: session.step_ids ?? [],
      planVersion: getLatestPlan(taskId)?.version ?? null,
      source: 'executor',
      decidedBy: 'executor',
      stepSessionId: session.id,
      items: [{ summary, reason }],
    });
    return { recorded: true, deviation, message: 'The deviation is recorded. Continue the work.' };
  }
  await orch!.supervisor.handleIncident(step!, 'deviation_request', `Executor asks to deviate: ${summary} — ${reason}`, { summary, reason });
  try { updateChat(session.id, { status: 'waiting', reason: `Оркестратор рассматривает отклонение: ${summary}` }); } catch { /* chat deleted */ }
  return { pending: true, message: 'The request was sent to the queue orchestrator. End your turn and wait for its decision before departing from the plan.' };
}
