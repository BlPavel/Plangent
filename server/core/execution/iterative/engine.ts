/**
 * Iterative task engine: run state machine, guardrails, pause/stop/recovery,
 * checkpoint invariant and the final Level 2 review launch.
 *
 * The engine exposes public commands used by HTTP routes and MCP tools. All
 * agent interaction goes through `IterativeSessionDriver`; production uses real
 * Plangent sessions, tests substitute the driver to inspect prompts and drive
 * turns deterministically.
 */
import { v4 as uuidv4 } from 'uuid';
import type {
  Agent,
  AgentSession,
  IterativeCheckCommand,
  IterativeCheckResult,
  IterativeCheckedArea,
  IterativeDirection,
  IterativeFinding,
  IterativeIteration,
  IterativePhase,
  IterativeRun,
  IterativeRunStatus,
  IterativeStrategy,
  OrchestratorQueueSession,
  Task,
  TaskQueue,
} from '../../../models';
import { DomainError } from '../../../models/domain-error';
import * as repository from '../../../infrastructure/db/repositories/execution/iterative';
import type { InterruptedIterativeRun } from '../../../infrastructure/db/repositories/execution/iterative';
import { moduleDependencies } from '../dependencies';
import { broadcast } from '../../shared';
import { getTask } from '../../tasks';
import { activeWorkspace, rootForTask, workspaceEnv } from '../../workspaces';
import { getAgent, reviewAgent } from '../../settings';
import { changedFiles, repositoryInfo, serializeGit } from '../../../infrastructure/git/operations';
import { listLaunchCommands } from '../../../infrastructure/commands/adapter';
import { AutoCheckRunner, type CheckCommandInput } from './checks';
import { CheckpointManager } from './checkpoints';
import { AuditReportStore, type PublishReportInput as StorePublishReportInput } from './report';
import { IterativeOrchestrator } from './orchestrator';
import {
  IterationRunner,
  createDefaultIterativeSessionDriver,
  isIterativeAbortError,
  type CheckLoopStatePatch,
  type IterativeSessionDriver,
  type IterationPromptContext,
} from './runner';

const CHECK_COMMAND_NAME = /(?:^|[\s:_-])(?:test|tests|vitest|jest|mocha|pytest|spec|lint|eslint|biome|typecheck|type-check|tsc|check)(?:$|[\s:_-])/i;
const NON_CHECK_COMMAND_NAME = /\b(?:dev|start|serve|watch|build)\b/i;
const DECISIONS = ['accept', 'alternative', 'revert'] as const;
const DIRECTION_STATUSES = ['pending', 'in_progress', 'done', 'dead_end'] as const;
const STRATEGIES = ['stacking', 'branching', 'synthesis'] as const;
const ACTIVE_ITERATION_STATUSES = ['running', 'checking', 'repairing', 'deciding'];

export interface IterativeEngineOptions {
  driver?: IterativeSessionDriver;
  orchestrator?: IterativeOrchestrator;
  runner?: IterationRunner;
  checks?: typeof AutoCheckRunner;
  checkpoints?: typeof CheckpointManager;
  reportStore?: typeof AuditReportStore;
  review?: Pick<typeof moduleDependencies.review, 'launchTaskReview'>;
  /** Overrides project check discovery (used by tests and project integrations). */
  projectCommands?: CheckCommandInput[] | ((context: { run: IterativeRun; repoPath: string; task: Task | null }) => CheckCommandInput[] | Promise<CheckCommandInput[]>);
}

export interface ReconDirectionInput {
  id?: string;
  title: string;
  scope?: string;
  lens?: string;
  status?: IterativeDirection['status'];
  notes?: string;
}

export interface SubmitReconInput {
  directions: ReconDirectionInput[];
  extractedConstraints?: string;
  checkCommands?: CheckCommandInput[];
}

export interface DispatchIterationInput {
  kind?: IterativeIteration['kind'];
  focus: string;
  lens?: string;
  directionId?: string | null;
  strategy?: IterativeStrategy;
  baseIterationNumber?: number | null;
  negativeConstraints?: string[];
}

export interface ReportIterationInput {
  summary: string;
  tradeOffs?: string;
  pros?: string;
  cons?: string;
  coveredIndex?: string[];
  findings?: IterativeFinding[];
  checkedAreas?: IterativeCheckedArea[];
}

export type IterativeDecision = typeof DECISIONS[number];

export interface RecordDecisionInput {
  iterationId?: string;
  decision: IterativeDecision;
  reason: string;
  directionStatus?: IterativeDirection['status'];
  tradeOffs?: string;
  pros?: string;
  cons?: string;
}

export interface RequestHelpInput {
  iterationId?: string;
  question: string;
  context?: string;
}

export interface ReplyExecutorInput {
  iterationId?: string;
  message: string;
}

export interface EscalateDeveloperInput {
  summary: string;
  options?: string[];
}

export interface PublishIterativeReportInput extends StorePublishReportInput {
  iterationId?: string;
}

export interface FinishRunInput {
  reason?: string;
  finalSummary?: string;
}

export interface StopRunOptions {
  finalize?: boolean;
}

type MaybePromise<T> = T | Promise<T>;

interface ActiveRunState {
  abort: AbortController;
  stopping: boolean;
  pendingReport?: string;
  pendingHelp?: { iterationId: string; question: string };
  resumePhase?: IterativePhase;
  processing?: Promise<IterativeRun>;
  processingIterationId?: string;
  activeTurns: Map<string, Promise<void>>;
  reviewListener?: () => void;
  reviewTimer?: ReturnType<typeof setInterval>;
  pendingStopReason?: string;
}

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function nowIso(): string {
  return new Date().toISOString();
}

function nonEmpty(value: unknown, message: string): string {
  if (typeof value !== 'string' || !value.trim()) throw new DomainError(message, 400);
  return value.trim();
}

function optionalString(value: unknown, message: string): string | undefined {
  if (value === undefined || value === null) return undefined;
  if (typeof value !== 'string') throw new DomainError(message, 400);
  return value;
}

function stringArray(value: unknown, message: string): string[] {
  if (value === undefined || value === null) return [];
  if (!Array.isArray(value)) throw new DomainError(message, 400);
  return value
    .filter((item): item is string => typeof item === 'string')
    .map(item => item.trim())
    .filter(Boolean);
}

function normalizeDirections(value: unknown): IterativeDirection[] {
  if (!Array.isArray(value)) throw new DomainError('Список направлений должен быть массивом', 400);
  const used = new Set<string>();
  return value.map((raw, index) => {
    if (!raw || typeof raw !== 'object' || Array.isArray(raw)) throw new DomainError(`Некорректное направление #${index + 1}`, 400);
    const item = raw as ReconDirectionInput;
    const title = nonEmpty(item.title, `У направления #${index + 1} отсутствует название`);
    let id = typeof item.id === 'string' ? item.id.trim() : '';
    if (!id) id = `dir-${index + 1}`;
    if (used.has(id)) id = `${id}-${index + 1}`;
    used.add(id);
    const status = item.status && (DIRECTION_STATUSES as readonly string[]).includes(item.status)
      ? item.status
      : 'pending';
    const direction: IterativeDirection = {
      id,
      title,
      scope: typeof item.scope === 'string' ? item.scope.trim() : '',
      status,
      position: index,
    };
    if (typeof item.lens === 'string' && item.lens.trim()) direction.lens = item.lens.trim();
    if (typeof item.notes === 'string' && item.notes.trim()) direction.notes = item.notes.trim();
    return direction;
  });
}

function isActiveIterationStatus(status: string): boolean {
  return ACTIVE_ITERATION_STATUSES.includes(status);
}

/** Creates a fresh state bucket for a run. */
function createState(): ActiveRunState {
  return {
    abort: new AbortController(),
    stopping: false,
    activeTurns: new Map(),
  };
}

export class IterativeEngine {
  private readonly driver: IterativeSessionDriver;
  private readonly orchestrator: IterativeOrchestrator;
  private readonly runner: IterationRunner;
  private readonly checks: typeof AutoCheckRunner;
  private readonly checkpoints: typeof CheckpointManager;
  private readonly reportStore: typeof AuditReportStore;
  private readonly projectCommands: IterativeEngineOptions['projectCommands'];
  private readonly reviewOverride?: Pick<typeof moduleDependencies.review, 'launchTaskReview'>;
  private readonly states = new Map<string, ActiveRunState>();

  constructor(options: IterativeEngineOptions = {}) {
    this.driver = options.driver ?? createDefaultIterativeSessionDriver();
    this.orchestrator = options.orchestrator ?? new IterativeOrchestrator(this.driver);
    this.checks = options.checks ?? AutoCheckRunner;
    this.runner = options.runner ?? new IterationRunner(this.driver, this.checks);
    this.checkpoints = options.checkpoints ?? CheckpointManager;
    this.reportStore = options.reportStore ?? AuditReportStore;
    this.projectCommands = options.projectCommands;
    this.reviewOverride = options.review;
  }

  getRun(id: string): IterativeRun | null {
    return repository.getIterativeRun(id) ?? repository.getIterativeRunByTaskId(id);
  }

  isRunActive(id: string): boolean {
    const run = this.getRun(id);
    return !!run && (run.status === 'running' || run.status === 'waiting_developer');
  }

  private requireRun(id: string): IterativeRun {
    if (typeof id !== 'string' || !id.trim()) throw new DomainError('Не указан идентификатор прогона', 400);
    const run = this.getRun(id);
    if (!run) throw new DomainError('Итеративный прогон не найден', 404);
    return run;
  }

  private stateFor(runId: string): ActiveRunState {
    let state = this.states.get(runId);
    if (!state) {
      state = createState();
      this.states.set(runId, state);
    }
    return state;
  }

  /** Fresh reconnaissance run, or null when it was stopped, paused or moved past Phase 0. */
  private activeReconRun(runId: string, signal: AbortSignal, state: ActiveRunState): IterativeRun | null {
    const latest = this.getRun(runId);
    if (!latest) return null;
    if (signal.aborted || state.stopping || latest.status !== 'running' || latest.phase !== 'reconnaissance') {
      return null;
    }
    return latest;
  }

  /** Waits for an in-flight stop to settle so its terminal state is returned to a cancelled reconnaissance. */
  private async cancelledReconResult(runId: string, state: ActiveRunState): Promise<IterativeRun> {
    const deadline = Date.now() + 10_000;
    while (state.stopping && Date.now() < deadline) {
      await new Promise<void>(resolve => setTimeout(resolve, 1));
    }
    return this.requireRun(runId);
  }

  private findIteration(run: IterativeRun, iterationId?: string | null): IterativeIteration {
    if (iterationId) {
      const found = run.iterations.find(iteration => iteration.id === iterationId);
      if (!found) throw new DomainError('Итерация не найдена', 404);
      return found;
    }
    const active = this.activeIteration(run);
    if (active) return active;
    const last = [...run.iterations].sort((a, b) => b.number - a.number)[0];
    if (!last) throw new DomainError('В прогоне ещё нет итераций', 409);
    return last;
  }

  private activeIteration(run: IterativeRun): IterativeIteration | undefined {
    return [...run.iterations]
      .sort((a, b) => b.number - a.number)
      .find(iteration => isActiveIterationStatus(iteration.status));
  }

  private repoPath(run: IterativeRun): string {
    const workspace = activeWorkspace(run.taskId);
    return workspace?.path ?? rootForTask(run.taskId);
  }

  private checkEnv(run: IterativeRun): NodeJS.ProcessEnv | undefined {
    const workspace = activeWorkspace(run.taskId);
    return workspace ? workspaceEnv(workspace) : undefined;
  }

  private taskInfo(run: IterativeRun): Task | null {
    try { return getTask(run.taskId); } catch { return null; }
  }

  private emitUpdated(run: IterativeRun): void {
    const task = this.taskInfo(run);
    broadcast({
      type: 'iterative_updated',
      run,
      taskId: run.taskId,
      projectId: run.projectId,
      ...(task ? { taskKey: task.key } : {}),
    });
  }

  private emitFinished(run: IterativeRun): void {
    const task = this.taskInfo(run);
    broadcast({
      type: 'iterative_finished',
      taskId: run.taskId,
      projectId: run.projectId,
      ...(task ? { taskKey: task.key } : {}),
      outputMode: run.outputMode,
      stopReason: run.stopReason ?? '',
    });
  }

  private emitWaiting(run: IterativeRun, message: string, options?: string[]): void {
    const task = this.taskInfo(run);
    broadcast({
      type: 'iterative_waiting',
      taskId: run.taskId,
      projectId: run.projectId,
      ...(task ? { taskKey: task.key } : {}),
      orchestratorSessionId: run.orchestratorSessionId ?? '',
      message,
      ...(options?.length ? { options } : {}),
    });
  }

  private emitFailed(run: IterativeRun, reason: string): void {
    const task = this.taskInfo(run);
    broadcast({
      type: 'iterative_failed',
      taskId: run.taskId,
      projectId: run.projectId,
      ...(task ? { taskKey: task.key } : {}),
      reason,
    });
  }

  private cleanupState(runId: string): void {
    const state = this.states.get(runId);
    if (!state) return;
    state.reviewListener?.();
    state.reviewListener = undefined;
    if (state.reviewTimer) clearInterval(state.reviewTimer);
    state.reviewTimer = undefined;
    state.pendingReport = undefined;
    state.pendingHelp = undefined;
    this.states.delete(runId);
  }

  private clearIterationAbort(runId: string): void {
    const state = this.states.get(runId);
    if (state) state.abort = new AbortController();
  }

  private handleOrchestratorError(runId: string, error: unknown): void {
    if (isIterativeAbortError(error)) return;
    const state = this.states.get(runId);
    if (state?.stopping) return;
    const run = this.getRun(runId);
    if (!run || ['finished', 'stopped', 'failed'].includes(run.status)) return;
    void this.failRun(runId, `Ошибка оркестратора: ${errorMessage(error)}`);
  }

  private handleProcessingError(runId: string, error: unknown): void {
    if (isIterativeAbortError(error)) return;
    const state = this.states.get(runId);
    if (state?.stopping) return;
    const run = this.getRun(runId);
    if (!run || ['finished', 'stopped', 'failed'].includes(run.status)) return;
    void this.failRun(runId, errorMessage(error));
  }

  private async failRun(id: string, reason: string): Promise<IterativeRun> {
    const run = this.requireRun(id);
    if (['finished', 'stopped', 'failed'].includes(run.status)) return run;
    const updated = repository.updateIterativeRun(run.id, {
      status: 'failed',
      stopReason: reason,
      pauseRequested: false,
    })!;
    this.emitUpdated(updated);
    this.emitFailed(updated, reason);
    this.cleanupState(updated.id);
    return updated;
  }

  private async persistOrchestratorSession(run: IterativeRun, sessionId: string): Promise<IterativeRun> {
    if (run.orchestratorSessionId === sessionId) return run;
    const updated = repository.updateIterativeRun(run.id, { orchestratorSessionId: sessionId }) ?? run;
    this.emitUpdated(updated);
    return updated;
  }

  private async sendPlanning(run: IterativeRun): Promise<void> {
    try {
      const result = await this.orchestrator.requestPlanning(run, error => this.handleOrchestratorError(run.id, error));
      await this.persistOrchestratorSession(run, result.sessionId);
    } catch (error) {
      await this.failRun(run.id, `Ошибка оркестратора: ${errorMessage(error)}`);
    }
  }

  private async sendDecision(run: IterativeRun, iteration: IterativeIteration): Promise<void> {
    try {
      const result = await this.orchestrator.requestDecision(run, iteration, error => this.handleOrchestratorError(run.id, error));
      await this.persistOrchestratorSession(run, result.sessionId);
    } catch (error) {
      await this.failRun(run.id, `Ошибка оркестратора: ${errorMessage(error)}`);
    }
  }

  private async resolveProjectCommands(run: IterativeRun, repoPath: string): Promise<CheckCommandInput[]> {
    if (typeof this.projectCommands === 'function') {
      return await this.projectCommands({ run, repoPath, task: this.taskInfo(run) });
    }
    if (Array.isArray(this.projectCommands)) return this.projectCommands;
    try {
      const commands = await listLaunchCommands(repoPath);
      return commands
        .filter(command => {
          const label = `${command.name} ${command.id}`;
          return CHECK_COMMAND_NAME.test(label) && !NON_CHECK_COMMAND_NAME.test(command.name);
        })
        .map(command => command.cwd
          ? `${process.platform === 'win32' ? 'cd /d' : 'cd'} "${command.cwd}" && ${command.command}`
          : command.command);
    } catch {
      return [];
    }
  }

  // -------------------------------------------------------------------------
  // Lifecycle commands

  async start(id: string): Promise<IterativeRun> {
    let run = this.requireRun(id);
    if (run.status !== 'idle') throw new DomainError('Итеративный прогон уже запущен', 409);
    run = repository.updateIterativeRun(run.id, {
      status: 'running',
      phase: 'reconnaissance',
      currentIteration: 0,
      noProgressCount: 0,
      pauseRequested: false,
      stopReason: null,
    })!;
    const state = this.stateFor(run.id);
    state.stopping = false;
    state.pendingReport = undefined;
    state.pendingHelp = undefined;
    state.abort = new AbortController();
    this.emitUpdated(run);
    try {
      const result = await this.orchestrator.startPhase0(run, error => this.handleOrchestratorError(run.id, error));
      run = await this.persistOrchestratorSession(run, result.sessionId);
    } catch (error) {
      await this.failRun(run.id, `Ошибка оркестратора: ${errorMessage(error)}`);
      throw error;
    }
    return this.requireRun(run.id);
  }

  async submitRecon(id: string, input: SubmitReconInput): Promise<IterativeRun> {
    let run = this.requireRun(id);
    if (run.phase !== 'reconnaissance') throw new DomainError('Разведка уже завершена', 409);
    const state = this.stateFor(run.id);
    const signal = state.abort.signal;
    const directions = normalizeDirections(input?.directions);
    const extractedConstraints = typeof input?.extractedConstraints === 'string'
      ? input.extractedConstraints.trim()
      : '';
    if (input?.checkCommands !== undefined && !Array.isArray(input.checkCommands)) {
      throw new DomainError('Команды проверки должны быть массивом', 400);
    }
    const reconCommands = input?.checkCommands ?? [];
    const repoPath = this.repoPath(run);
    const projectCommands = await this.resolveProjectCommands(run, repoPath);
    if (!this.activeReconRun(run.id, signal, state)) return await this.cancelledReconResult(run.id, state);
    const explicit = run.checkCommands.filter(command => command.source === 'developer');
    const resolved = this.checks.resolveCheckCommands(explicit, projectCommands, reconCommands, run.outputMode);

    try {
      run = repository.replaceIterativeDirections(run.id, directions) ?? run;
    } catch (error) {
      if (!/UNIQUE constraint failed/i.test(errorMessage(error))) throw error;
      // Direction ids are primary keys in storage; namespace colliding ids per run.
      const namespaced = directions.map(direction => ({ ...direction, id: `${run.id}:${direction.id}` }));
      run = repository.replaceIterativeDirections(run.id, namespaced) ?? run;
    }
    run = repository.updateIterativeRun(run.id, { extractedConstraints, checkCommands: resolved }) ?? run;

    if (run.outputMode === 'code') {
      const info = await repositoryInfo(repoPath);
      const afterInfo = this.activeReconRun(run.id, signal, state);
      if (!afterInfo) return await this.cancelledReconResult(run.id, state);
      run = afterInfo;
      const baseCommit = run.baseCommit || info?.head || null;
      if (!baseCommit) throw new DomainError('Не удалось определить базовый коммит задачи', 409);
      if (info?.head && info.head !== baseCommit) {
        await this.checkpoints.revertToCheckpoint(repoPath, baseCommit);
        if (!this.activeReconRun(run.id, signal, state)) return await this.cancelledReconResult(run.id, state);
      }
      let baseline: IterativeCheckResult[];
      try {
        baseline = await this.checks.captureBaseline(repoPath, run.checkCommands, this.checkEnv(run), signal);
      } catch (error) {
        if (isIterativeAbortError(error) || signal.aborted || state.stopping) {
          return await this.cancelledReconResult(run.id, state);
        }
        throw error;
      }
      if (!this.activeReconRun(run.id, signal, state)) return await this.cancelledReconResult(run.id, state);
      run = repository.updateIterativeRun(run.id, { baseCommit, baselineChecks: baseline }) ?? run;
    }

    const current = this.activeReconRun(run.id, signal, state);
    if (!current) return await this.cancelledReconResult(run.id, state);
    run = current;
    if (run.pauseAfterRecon || run.pauseRequested) {
      run = repository.updateIterativeRun(run.id, {
        status: 'paused',
        phase: 'paused_recon',
        pauseRequested: false,
      })!;
      this.emitUpdated(run);
      return run;
    }

    run = repository.updateIterativeRun(run.id, { status: 'running', phase: 'planning' })!;
    this.emitUpdated(run);
    await this.sendPlanning(run);
    return this.requireRun(run.id);
  }

  async dispatchIteration(id: string, input: DispatchIterationInput): Promise<IterativeRun> {
    let run = this.requireRun(id);
    if (run.phase !== 'planning' || run.status !== 'running') {
      throw new DomainError('Диспетчеризация итерации доступна только в фазе планирования', 409);
    }
    const kind = input?.kind ?? 'execute';
    if (kind !== 'execute' && kind !== 'consolidate') throw new DomainError('Некорректный вид итерации', 400);
    const focus = nonEmpty(input?.focus, 'Не указан фокус итерации');
    const lens = optionalString(input?.lens, 'Некорректная линза итерации')?.trim() || undefined;
    const strategy = input?.strategy ?? 'stacking';
    if (!(STRATEGIES as readonly string[]).includes(strategy)) throw new DomainError('Некорректная стратегия итерации', 400);
    const baseIterationNumber = input?.baseIterationNumber ?? null;
    if (baseIterationNumber !== null && (!Number.isInteger(baseIterationNumber) || baseIterationNumber < 1)) {
      throw new DomainError('Некорректный номер базовой итерации', 400);
    }
    if (run.iterations.length >= run.maxIterations) {
      throw new DomainError('Исчерпан лимит итераций', 409);
    }

    const directionId = input?.directionId ?? null;
    let selectedDirectionId: string | null = null;
    if (directionId) {
      const direction = run.directions.find(item => item.id === directionId || item.id.endsWith(`:${directionId}`));
      if (!direction) throw new DomainError('Направление не найдено', 400);
      selectedDirectionId = direction.id;
      if (direction.status === 'pending') {
        const directions = run.directions.map(item => item.id === direction.id ? { ...item, status: 'in_progress' as const } : item);
        run = repository.replaceIterativeDirections(run.id, directions) ?? run;
      }
    }

    let baseSha: string | null = run.activeCheckpointSha ?? run.baseCommit ?? null;
    if (run.outputMode === 'code') {
      const repoPath = this.repoPath(run);
      if (strategy === 'branching') {
        let target = run.baseCommit ?? null;
        if (baseIterationNumber !== null) {
          const baseIteration = run.iterations.find(iteration => iteration.number === baseIterationNumber);
          if (!baseIteration) throw new DomainError('Базовая итерация не найдена', 400);
          target = baseIteration.resultSha ?? baseIteration.altRef ?? target;
        }
        if (!target) throw new DomainError('Не определён базовый коммит для ветвления', 409);
        await this.checkpoints.revertToCheckpoint(repoPath, target);
        baseSha = target;
      } else if (baseSha) {
        const info = await repositoryInfo(repoPath);
        if (info?.head && info.head !== baseSha) await this.checkpoints.revertToCheckpoint(repoPath, baseSha);
      }
    } else {
      baseSha = null;
    }

    const number = (run.iterations.reduce((max, iteration) => Math.max(max, iteration.number), 0)) + 1;
    const iteration: IterativeIteration = {
      id: uuidv4(),
      number,
      kind,
      directionId: selectedDirectionId,
      focus,
      ...(lens ? { lens } : {}),
      strategy,
      baseSha,
      resultSha: null,
      altRef: null,
      sessionId: null,
      status: 'running',
      fixAttempts: 0,
      checks: [],
      coveredIndex: [],
      sanityWarnings: [],
      createdAt: nowIso(),
      finishedAt: null,
    };
    repository.insertIterativeIteration(run.id, iteration);
    run = repository.updateIterativeRun(run.id, {
      status: 'running',
      phase: kind === 'consolidate' ? 'consolidating' : 'executing',
      currentIteration: number,
    })!;
    this.emitUpdated(run);

    const state = this.stateFor(run.id);
    state.stopping = false;
    state.pendingReport = undefined;
    state.abort = new AbortController();
    const context: IterationPromptContext = {
      negativeConstraints: stringArray(input?.negativeConstraints, 'negative_constraints должен быть массивом строк'),
      baseIterationNumber,
    };
    try {
      const launched = await this.runner.launch(run, iteration, context, state.abort.signal);
      iteration.sessionId = launched.session.id;
      repository.updateIterativeIteration(run.id, iteration);
      run = this.requireRun(run.id);
      this.emitUpdated(run);
      this.trackExecutorTurn(run.id, iteration.id, launched.done);
    } catch (error) {
      iteration.status = 'failed';
      iteration.decisionReason = errorMessage(error);
      iteration.finishedAt = nowIso();
      repository.updateIterativeIteration(run.id, iteration);
      await this.failRun(run.id, `Не удалось запустить итерацию: ${errorMessage(error)}`);
      throw error;
    }
    return this.requireRun(run.id);
  }

  private trackExecutorTurn(runId: string, iterationId: string, done: Promise<void>): void {
    const state = this.stateFor(runId);
    const tracked = done.then(() => undefined, error => {
      if (isIterativeAbortError(error) || state.stopping) return;
      if (!this.isRunActive(runId)) return;
      void this.failRun(runId, `Ошибка исполнителя: ${errorMessage(error)}`);
    });
    state.activeTurns.set(iterationId, tracked);
    tracked.finally(() => {
      if (state.activeTurns.get(iterationId) === tracked) state.activeTurns.delete(iterationId);
      if (state.pendingReport && !state.stopping) {
        const pendingIterationId = state.pendingReport;
        state.pendingReport = undefined;
        const processing = this.processReport(runId, pendingIterationId)
          .catch(error => {
            this.handleProcessingError(runId, error);
            return this.requireRun(runId);
          })
          .finally(() => {
            if (state.processing === processing) {
              state.processing = undefined;
              state.processingIterationId = undefined;
            }
          });
        state.processing = processing;
        state.processingIterationId = pendingIterationId;
      }
    });
  }

  async reportIteration(
    id: string,
    iterationIdOrInput: string | ReportIterationInput,
    maybeInput?: ReportIterationInput,
  ): Promise<IterativeRun> {
    let run = this.requireRun(id);
    let iterationId: string | undefined;
    let input: ReportIterationInput;
    if (typeof iterationIdOrInput === 'string') {
      iterationId = iterationIdOrInput;
      input = maybeInput as ReportIterationInput;
    } else {
      input = iterationIdOrInput;
    }
    if (!input || typeof input !== 'object' || Array.isArray(input)) throw new DomainError('Некорректный отчёт итерации', 400);
    const iteration = this.findIteration(run, iterationId);
    if (!['executing', 'consolidating', 'checking', 'repairing'].includes(run.phase)
      || !['running', 'checking', 'repairing'].includes(iteration.status)) {
      throw new DomainError('Отчёт итерации нельзя принять в текущей фазе', 409);
    }
    const summary = nonEmpty(input.summary, 'Не указано резюме итерации');
    const coveredIndex = stringArray(input.coveredIndex, 'covered_index должен быть массивом строк');
    const tradeOffs = optionalString(input.tradeOffs, 'trade_offs должен быть строкой');
    const pros = optionalString(input.pros, 'pros должен быть строкой');
    const cons = optionalString(input.cons, 'cons должен быть строкой');
    const updatedIteration: IterativeIteration = {
      ...iteration,
      summary,
      coveredIndex,
      ...(tradeOffs !== undefined ? { tradeOffs } : {}),
      ...(pros !== undefined ? { pros } : {}),
      ...(cons !== undefined ? { cons } : {}),
    };
    repository.updateIterativeIteration(run.id, updatedIteration);
    if (input.findings !== undefined || input.checkedAreas !== undefined) {
      const findings = (input.findings ?? []).map(finding => ({
        ...finding,
        iterationId: finding.iterationId ?? updatedIteration.id,
      }));
      this.reportStore.saveIterationFindings(run.id, findings, input.checkedAreas ?? []);
    }
    run = this.requireRun(run.id);
    const state = this.stateFor(run.id);
    if (state.processingIterationId === iteration.id) return run;
    // Let an already-resolved executor turn settle before deciding whether it is still active.
    await new Promise<void>(resolve => setImmediate(resolve));
    const freshRun = this.requireRun(run.id);
    const freshIteration = this.findIteration(freshRun, iteration.id);
    if (!['running', 'checking', 'repairing'].includes(freshIteration.status)) {
      throw new DomainError('Отчёт итерации уже обработан', 409);
    }
    if (state.activeTurns.has(iteration.id)) {
      state.pendingReport = iteration.id;
      return freshRun;
    }
    return await this.startReportProcessing(freshRun.id, iteration.id);
  }

  private async startReportProcessing(runId: string, iterationId: string): Promise<IterativeRun> {
    const state = this.stateFor(runId);
    const processing = this.processReport(runId, iterationId).finally(() => {
      if (state.processing === processing) {
        state.processing = undefined;
        state.processingIterationId = undefined;
      }
    });
    state.processing = processing;
    state.processingIterationId = iterationId;
    try {
      return await processing;
    } catch (error) {
      this.handleProcessingError(runId, error);
      return this.requireRun(runId);
    }
  }

  private async applyCheckState(
    runId: string,
    iterationId: string,
    patch: CheckLoopStatePatch,
  ): Promise<{ run: IterativeRun; iteration: IterativeIteration }> {
    let run = this.requireRun(runId);
    const iteration = this.findIteration(run, iterationId);
    const next: IterativeIteration = {
      ...iteration,
      ...(patch.status ? { status: patch.status } : {}),
      ...(patch.checks ? { checks: patch.checks } : {}),
      ...(patch.effectSummary !== undefined ? { effectSummary: patch.effectSummary } : {}),
      ...(patch.effectImproved !== undefined ? { effectImproved: patch.effectImproved } : {}),
      ...(patch.sanityWarnings ? { sanityWarnings: patch.sanityWarnings } : {}),
      ...(patch.fixAttempts !== undefined ? { fixAttempts: patch.fixAttempts } : {}),
    };
    repository.updateIterativeIteration(run.id, next);
    run = repository.updateIterativeRun(run.id, {
      status: 'running',
      phase: patch.status === 'repairing' ? 'repairing' : 'checking',
    })!;
    this.emitUpdated(run);
    return { run, iteration: next };
  }

  private async processReport(runId: string, iterationId: string): Promise<IterativeRun> {
    let run = this.requireRun(runId);
    let iteration = this.findIteration(run, iterationId);
    const state = this.stateFor(runId);
    if (state.stopping) return run;

    if (run.outputMode === 'report') {
      iteration = { ...iteration, status: 'deciding' };
      repository.updateIterativeIteration(run.id, iteration);
      run = repository.updateIterativeRun(run.id, { status: 'running', phase: 'deciding' })!;
      this.emitUpdated(run);
      await this.sendDecision(run, iteration);
      return this.requireRun(run.id);
    }

    const repoPath = this.repoPath(run);
    const env = this.checkEnv(run);
    const signal = state.abort.signal;
    try {
      const result = await this.runner.evaluateWithRepairs(run, iteration, {
        repoPath,
        ...(env ? { env } : {}),
        signal,
        onState: patch => this.applyCheckState(runId, iterationId, patch),
      });
      run = this.requireRun(runId);
      iteration = this.findIteration(run, iterationId);
      if (state.stopping || signal.aborted) return run;
      if (result.outcome === 'auto_revert') {
        return await this.autoRevert(run, iteration, result.reason ?? result.comparison.effectSummary);
      }
      iteration = {
        ...iteration,
        status: 'deciding',
        checks: result.checks,
        effectSummary: result.comparison.effectSummary,
        effectImproved: result.comparison.effectImproved,
        sanityWarnings: result.sanityWarnings,
      };
      repository.updateIterativeIteration(run.id, iteration);
      run = repository.updateIterativeRun(run.id, { status: 'running', phase: 'deciding' })!;
      this.emitUpdated(run);
      await this.sendDecision(run, iteration);
      return this.requireRun(run.id);
    } catch (error) {
      if (isIterativeAbortError(error) || state.stopping) return this.requireRun(runId);
      throw error;
    }
  }

  private guardStopReason(run: IterativeRun): string | null {
    if (run.iterations.length >= run.maxIterations) return 'max_iterations';
    if ((run.noProgressCount ?? 0) >= run.maxNoProgress) return 'max_no_progress';
    if (run.directions.length > 0 && run.directions.every(direction => direction.status === 'done' || direction.status === 'dead_end')) {
      return 'directions_exhausted';
    }
    return null;
  }

  private decisionMadeProgress(run: IterativeRun, iteration: IterativeIteration, decision: IterativeDecision): boolean {
    if (decision === 'revert') return false;
    if (run.outputMode === 'code') return iteration.effectImproved !== false;
    if (iteration.effectImproved === false) return false;
    if ((iteration.coveredIndex?.length ?? 0) > 0) return true;
    return run.findings.some(finding => finding.iterationId === iteration.id);
  }

  private async autoRevert(run: IterativeRun, iteration: IterativeIteration, reason: string): Promise<IterativeRun> {
    const target = run.activeCheckpointSha ?? run.baseCommit;
    if (run.outputMode === 'code' && target) {
      await this.checkpoints.revertToCheckpoint(this.repoPath(run), target);
    }
    const updatedIteration: IterativeIteration = {
      ...iteration,
      status: 'reverted',
      resultSha: null,
      decisionReason: reason,
      finishedAt: nowIso(),
    };
    repository.updateIterativeIteration(run.id, updatedIteration);
    let updatedRun = repository.updateIterativeRun(run.id, {
      noProgressCount: (run.noProgressCount ?? 0) + 1,
    })!;
    this.clearIterationAbort(run.id);
    const state = this.stateFor(run.id);
    if (state.stopping) return this.requireRun(run.id);
    if (updatedRun.pauseRequested) {
      updatedRun = repository.updateIterativeRun(updatedRun.id, { status: 'paused', phase: 'deciding' })!;
      this.emitUpdated(updatedRun);
      return updatedRun;
    }
    const guard = this.guardStopReason(updatedRun);
    if (guard) return await this.stopByGuard(updatedRun, guard);
    updatedRun = repository.updateIterativeRun(updatedRun.id, { status: 'running', phase: 'planning' })!;
    this.emitUpdated(updatedRun);
    await this.sendPlanning(updatedRun);
    return this.requireRun(updatedRun.id);
  }

  async recordDecision(id: string, input: RecordDecisionInput): Promise<IterativeRun> {
    let run = this.requireRun(id);
    if (run.phase !== 'deciding') throw new DomainError('Решение по итерации доступно только в фазе deciding', 409);
    if (!input || typeof input !== 'object') throw new DomainError('Некорректное решение по итерации', 400);
    const decision = input.decision;
    if (!(DECISIONS as readonly string[]).includes(decision)) throw new DomainError('Некорректное решение по итерации', 400);
    const reason = nonEmpty(input.reason, 'Не указана причина решения');
    if (input.directionStatus !== undefined && !(DIRECTION_STATUSES as readonly string[]).includes(input.directionStatus)) {
      throw new DomainError('Некорректный статус направления', 400);
    }
    let iteration = this.findIteration(run, input.iterationId);
    if (iteration.status !== 'deciding') throw new DomainError('Решение уже принято по этой итерации', 409);
    const state = this.stateFor(run.id);
    if (state.stopping) throw new DomainError('Прогон останавливается', 409);
    const tradeOffs = optionalString(input.tradeOffs, 'trade_offs должен быть строкой');
    const pros = optionalString(input.pros, 'pros должен быть строкой');
    const cons = optionalString(input.cons, 'cons должен быть строкой');
    let updatedIteration: IterativeIteration = {
      ...iteration,
      decisionReason: reason,
      finishedAt: nowIso(),
      ...(tradeOffs !== undefined ? { tradeOffs } : {}),
      ...(pros !== undefined ? { pros } : {}),
      ...(cons !== undefined ? { cons } : {}),
    };

    if (run.outputMode === 'code') {
      const repoPath = this.repoPath(run);
      const target = run.activeCheckpointSha ?? run.baseCommit ?? null;
      if (decision === 'accept') {
        const sha = await this.checkpoints.createCheckpoint(repoPath, iteration.number, reason);
        updatedIteration = { ...updatedIteration, status: 'accepted', resultSha: sha };
        run = repository.updateIterativeRun(run.id, { activeCheckpointSha: sha })!;
      } else if (decision === 'alternative') {
        const saved = await this.checkpoints.saveAlternative(repoPath, run.taskId, iteration.number, reason);
        updatedIteration = { ...updatedIteration, status: 'alternative', resultSha: saved.sha, altRef: saved.ref };
        if (target) await this.checkpoints.revertToCheckpoint(repoPath, target);
      } else {
        if (target) await this.checkpoints.revertToCheckpoint(repoPath, target);
        updatedIteration = { ...updatedIteration, status: 'reverted', resultSha: null };
      }
    } else {
      updatedIteration = {
        ...updatedIteration,
        status: decision === 'accept' ? 'accepted' : decision === 'alternative' ? 'alternative' : 'reverted',
        resultSha: null,
      };
    }

    repository.updateIterativeIteration(run.id, updatedIteration);
    if (iteration.directionId && input.directionStatus) {
      const directions = run.directions.map(direction => direction.id === iteration.directionId
        ? { ...direction, status: input.directionStatus! }
        : direction);
      run = repository.replaceIterativeDirections(run.id, directions) ?? run;
    }
    const progress = this.decisionMadeProgress(run, updatedIteration, decision);
    const noProgressCount = progress ? 0 : (run.noProgressCount ?? 0) + 1;
    run = repository.updateIterativeRun(run.id, { noProgressCount })!;
    this.clearIterationAbort(run.id);

    if (run.pauseRequested) {
      run = repository.updateIterativeRun(run.id, { status: 'paused', phase: 'deciding' })!;
      this.emitUpdated(run);
      return run;
    }
    const guard = this.guardStopReason(run);
    if (guard) return await this.stopByGuard(run, guard);
    run = repository.updateIterativeRun(run.id, { status: 'running', phase: 'planning' })!;
    this.emitUpdated(run);
    await this.sendPlanning(run);
    return this.requireRun(run.id);
  }

  private async stopByGuard(run: IterativeRun, reason: string): Promise<IterativeRun> {
    if (run.outputMode === 'report') return await this.finishReportRun(run, reason);
    return await this.beginReview(run, reason);
  }

  // -------------------------------------------------------------------------
  // Orchestrator interaction

  async pause(id: string): Promise<IterativeRun> {
    let run = this.requireRun(id);
    if (['finished', 'stopped', 'failed'].includes(run.status)) throw new DomainError('Прогон уже завершён', 409);
    if (run.status === 'paused') return run;
    run = repository.updateIterativeRun(run.id, { pauseRequested: true })!;
    const active = this.activeIteration(run);
    if (!active && run.phase === 'planning' && run.status === 'running') {
      run = repository.updateIterativeRun(run.id, { status: 'paused' })!;
    }
    this.emitUpdated(run);
    return run;
  }

  async resume(id: string): Promise<IterativeRun> {
    let run = this.requireRun(id);
    if (run.status !== 'paused') throw new DomainError('Прогон не находится на паузе', 409);
    if (run.outputMode === 'code') {
      const dirty = await changedFiles(this.repoPath(run));
      if (dirty.length) throw new DomainError('Рабочее дерево содержит незакоммиченные изменения', 409);
    }
    const state = this.stateFor(run.id);
    state.stopping = false;
    state.pendingReport = undefined;
    state.pendingHelp = undefined;
    state.resumePhase = undefined;
    state.abort = new AbortController();

    if (run.phase === 'reconnaissance') {
      run = repository.updateIterativeRun(run.id, {
        status: 'running',
        phase: 'reconnaissance',
        pauseRequested: false,
      })!;
      this.emitUpdated(run);
      try {
        const result = await this.orchestrator.startPhase0(run, error => this.handleOrchestratorError(run.id, error));
        run = await this.persistOrchestratorSession(run, result.sessionId);
      } catch (error) {
        await this.failRun(run.id, `Ошибка оркестратора: ${errorMessage(error)}`);
        throw error;
      }
      return this.requireRun(run.id);
    }

    if (run.phase === 'reviewing') {
      const reviewSessionId = run.finalReviewSessionId ?? null;
      if (!reviewSessionId) {
        state.pendingStopReason = run.stopReason ?? 'completed';
        return await this.beginReview(run, run.stopReason ?? 'completed');
      }
      const session = await this.readSession(reviewSessionId);
      if (!session) {
        return await this.failRun(run.id, 'Сессия финального ревью недоступна после перезапуска');
      }
      run = repository.updateIterativeRun(run.id, {
        status: 'running',
        phase: 'reviewing',
        pauseRequested: false,
      })!;
      state.pendingStopReason = run.stopReason ?? 'completed';
      this.emitUpdated(run);
      await this.attachReviewCompletion(run.id, reviewSessionId);
      return this.requireRun(run.id);
    }

    run = repository.updateIterativeRun(run.id, {
      status: 'running',
      phase: 'planning',
      pauseRequested: false,
    })!;
    this.emitUpdated(run);
    await this.sendPlanning(run);
    return this.requireRun(run.id);
  }

  async stop(id: string, options: StopRunOptions = {}): Promise<IterativeRun> {
    const finalize = options.finalize !== false;
    let run = this.requireRun(id);
    if (['finished', 'stopped', 'failed'].includes(run.status)) return run;
    const state = this.stateFor(run.id);
    state.stopping = true;
    const active = this.activeIteration(run);
    if (!state.abort.signal.aborted) state.abort.abort();
    if (active?.sessionId) {
      try { await Promise.resolve(this.driver.cancelSession(active.sessionId)); } catch { /* session may already be closed */ }
    }
    if (state.processing) {
      try { await state.processing; } catch { /* the aborted work is ignored */ }
      state.processing = undefined;
      state.processingIterationId = undefined;
    }
    state.pendingReport = undefined;
    run = this.requireRun(run.id);
    if (run.outputMode === 'code') {
      const target = run.activeCheckpointSha ?? run.baseCommit;
      if (target) await this.checkpoints.revertToCheckpoint(this.repoPath(run), target);
    }
    if (active) {
      const current = this.findIteration(run, active.id);
      if (isActiveIterationStatus(current.status)) {
        repository.updateIterativeIteration(run.id, {
          ...current,
          status: 'failed',
          decisionReason: 'Остановлено разработчиком',
          finishedAt: nowIso(),
        });
      }
    }
    this.clearIterationAbort(run.id);
    run = this.requireRun(run.id);

    if (!finalize) {
      run = repository.updateIterativeRun(run.id, {
        status: 'stopped',
        phase: 'done',
        stopReason: 'user_stop',
        pauseRequested: false,
      })!;
      this.emitUpdated(run);
      this.emitFinished(run);
      state.stopping = false;
      return this.requireRun(run.id);
    }

    if (run.outputMode === 'report') {
      state.stopping = false;
      return await this.finishReportRun(run, 'user_stop');
    }
    if (run.activeCheckpointSha) {
      state.stopping = false;
      return await this.beginReview(run, 'user_stop');
    }
    run = repository.updateIterativeRun(run.id, {
      status: 'finished',
      phase: 'done',
      stopReason: 'user_stop',
      pauseRequested: false,
    })!;
    this.emitUpdated(run);
    this.emitFinished(run);
    state.stopping = false;
    this.cleanupState(run.id);
    return this.requireRun(run.id);
  }

  private async finishReportRun(run: IterativeRun, stopReason: string): Promise<IterativeRun> {
    try {
      this.reportStore.materializeReport(run.id);
    } catch (error) {
      if (!(error instanceof DomainError && error.status === 404)) throw error;
    }
    const updated = repository.updateIterativeRun(run.id, {
      status: 'finished',
      phase: 'done',
      stopReason,
      pauseRequested: false,
    })!;
    this.emitUpdated(updated);
    this.emitFinished(updated);
    this.cleanupState(updated.id);
    return this.requireRun(updated.id);
  }

  // -------------------------------------------------------------------------
  // Help / escalation / report publication

  async requestHelp(id: string, input: RequestHelpInput): Promise<IterativeRun> {
    const run = this.requireRun(id);
    if (!['running', 'waiting_developer'].includes(run.status)) throw new DomainError('Обращение к оркестратору недоступно', 409);
    if (!['executing', 'consolidating', 'checking', 'repairing'].includes(run.phase)) {
      throw new DomainError('Обращение к оркестратору доступно только во время итерации', 409);
    }
    const question = nonEmpty(input?.question, 'Не указан вопрос исполнителя');
    const context = optionalString(input?.context, 'Контекст вопроса должен быть строкой');
    const iteration = this.findIteration(run, input?.iterationId);
    const state = this.stateFor(run.id);
    state.pendingHelp = { iterationId: iteration.id, question };
    try {
      const result = await this.orchestrator.requestHelpReply(
        run,
        iteration,
        question,
        context,
        error => this.handleOrchestratorError(run.id, error),
      );
      await this.persistOrchestratorSession(run, result.sessionId);
    } catch (error) {
      await this.failRun(run.id, `Ошибка оркестратора: ${errorMessage(error)}`);
      throw error;
    }
    return this.requireRun(run.id);
  }

  async replyExecutor(id: string, input: ReplyExecutorInput): Promise<IterativeRun> {
    let run = this.requireRun(id);
    const message = nonEmpty(input?.message, 'Не указано сообщение исполнителю');
    const state = this.stateFor(run.id);
    const iterationId = input?.iterationId ?? state.pendingHelp?.iterationId ?? this.activeIteration(run)?.id;
    const iteration = this.findIteration(run, iterationId);
    if (!iteration.sessionId) throw new DomainError('У итерации нет активной сессии исполнителя', 409);
    state.pendingHelp = undefined;
    if (run.status === 'waiting_developer') {
      const resumePhase = state.resumePhase ?? run.phase;
      state.resumePhase = undefined;
      run = repository.updateIterativeRun(run.id, { status: 'running', phase: resumePhase })!;
      this.emitUpdated(run);
    }
    const done = this.runner.reply(run, iteration, message, state.abort.signal);
    void done.catch(error => { this.handleProcessingError(run.id, error); });
    return this.requireRun(run.id);
  }

  async escalateDeveloper(id: string, input: EscalateDeveloperInput): Promise<IterativeRun> {
    let run = this.requireRun(id);
    if (['finished', 'stopped', 'failed'].includes(run.status)) throw new DomainError('Прогон уже завершён', 409);
    const summary = nonEmpty(input?.summary, 'Не указано описание эскалации');
    const options = input?.options === undefined
      ? undefined
      : stringArray(input.options, 'Варианты ответа должны быть массивом строк');
    const state = this.stateFor(run.id);
    try {
      const session = await this.orchestrator.ensureSession(run);
      run = await this.persistOrchestratorSession(run, session.id);
    } catch { /* the chat will be created on the next prompt if possible */ }
    if (run.status === 'running') state.resumePhase = run.phase;
    run = repository.updateIterativeRun(run.id, { status: 'waiting_developer' })!;
    this.emitUpdated(run);
    const message = options?.length ? `${summary}\n${options.map(option => `- ${option}`).join('\n')}` : summary;
    this.emitWaiting(run, message, options);
    return this.requireRun(run.id);
  }

  async publishReport(id: string, input: PublishIterativeReportInput): Promise<IterativeRun> {
    let run = this.requireRun(id);
    if (run.outputMode !== 'report') throw new DomainError('Публикация отчёта доступна только в режиме отчёта', 409);
    if (run.phase !== 'consolidating') throw new DomainError('Публикация отчёта доступна только в фазе консолидации', 409);
    if (!input || typeof input !== 'object') throw new DomainError('Некорректные данные отчёта', 400);
    let updated = this.reportStore.publishConsolidatedReport(run.id, {
      summary: input.summary,
      ...(input.findings !== undefined ? { findings: input.findings } : {}),
      ...(input.checkedAreas !== undefined ? { checkedAreas: input.checkedAreas } : {}),
    });
    const active = this.activeIteration(updated);
    if (active) {
      repository.updateIterativeIteration(updated.id, {
        ...active,
        status: 'accepted',
        resultSha: null,
        finishedAt: nowIso(),
      });
    }
    updated = repository.updateIterativeRun(updated.id, {
      status: 'finished',
      phase: 'done',
      stopReason: 'completed',
      pauseRequested: false,
    })!;
    this.emitUpdated(updated);
    this.emitFinished(updated);
    this.cleanupState(updated.id);
    return this.requireRun(updated.id);
  }

  async finishRun(id: string, input: FinishRunInput = {}): Promise<IterativeRun> {
    let run = this.requireRun(id);
    if (run.status === 'finished') return run;
    if (['stopped', 'failed'].includes(run.status)) throw new DomainError('Прогон уже завершён', 409);
    if (run.phase === 'reviewing') return run;
    if (run.phase !== 'planning' && run.status !== 'paused') {
      throw new DomainError('Завершение цикла доступно только в фазе планирования', 409);
    }
    const reason = typeof input?.reason === 'string' && input.reason.trim() ? input.reason.trim() : 'completed';
    if (typeof input?.finalSummary === 'string' && input.finalSummary.trim()) {
      run = repository.updateIterativeRun(run.id, { finalSummary: input.finalSummary.trim() })!;
    }
    if (run.outputMode === 'report') return await this.finishReportRun(run, reason);
    return await this.beginReview(run, reason);
  }

  // -------------------------------------------------------------------------
  // Final Level 2 review

  private async beginReview(run: IterativeRun, stopReason: string): Promise<IterativeRun> {
    let updated = this.requireRun(run.id);
    if (updated.finalReviewSessionId) {
      if (updated.phase !== 'reviewing' && updated.status !== 'finished') {
        updated = repository.updateIterativeRun(updated.id, { phase: 'reviewing', status: 'running' })!;
        this.emitUpdated(updated);
      }
      return this.requireRun(updated.id);
    }
    const state = this.stateFor(updated.id);
    state.pendingStopReason = stopReason;
    updated = repository.updateIterativeRun(updated.id, {
      status: 'running',
      phase: 'reviewing',
      stopReason,
      pauseRequested: false,
    })!;
    this.emitUpdated(updated);
    const target = updated.activeCheckpointSha ?? updated.baseCommit;
    if (target) await this.checkpoints.revertToCheckpoint(this.repoPath(updated), target);

    const task = this.taskInfo(updated);
    if (!task) return await this.failRun(updated.id, 'Задача итеративного прогона не найдена');
    const review = this.reviewOverride ?? moduleDependencies.review;
    if (!review) return await this.failRun(updated.id, 'Финальное ревью не настроено');

    let agent: Agent;
    try {
      const pick = reviewAgent(updated.projectId);
      const base = getAgent(pick.agentId);
      if (!base) throw new DomainError('Агент ревью не найден', 400);
      agent = {
        ...base,
        model: pick.model || base.model,
        reasoning_effort: pick.effort || base.reasoning_effort,
      } as Agent;
    } catch (error) {
      return await this.failRun(updated.id, errorMessage(error));
    }

    const item: OrchestratorQueueSession = {
      id: uuidv4(),
      kind: 'review',
      status: 'reviewing',
      agentId: agent.id,
      queueMode: 'execute',
      permissionPolicy: 'ask',
    };
    const queue: TaskQueue = {
      taskId: updated.taskId,
      projectId: updated.projectId,
      status: 'running',
      stages: [],
      stageIndex: 0,
      pauseRequested: false,
      updatedAt: nowIso(),
    };
    try {
      await review.launchTaskReview(queue, item, agent, () => {}, true);
    } catch (error) {
      return await this.failRun(updated.id, `Не удалось запустить финальное ревью: ${errorMessage(error)}`);
    }
    if (!item.sessionId) return await this.failRun(updated.id, 'Финальное ревью не создало сессию');
    updated = repository.updateIterativeRun(updated.id, { finalReviewSessionId: item.sessionId })!;
    this.emitUpdated(updated);
    await this.attachReviewCompletion(updated.id, item.sessionId);
    return this.requireRun(updated.id);
  }

  private async readSession(sessionId: string): Promise<AgentSession | null> {
    try { return await Promise.resolve(this.driver.getSession(sessionId)); } catch { return null; }
  }

  private async attachReviewCompletion(runId: string, sessionId: string): Promise<void> {
    const state = this.stateFor(runId);
    if (await this.checkReviewCompletion(runId, sessionId)) return;
    const onEvent = () => { void this.checkReviewCompletion(runId, sessionId); };
    if (this.driver.onSessionEvent) {
      const offEnd = this.driver.onSessionEvent('turn_end', id => { if (id === sessionId) onEvent(); });
      const offError = this.driver.onSessionEvent('error-state', id => { if (id === sessionId) onEvent(); });
      state.reviewListener = () => { offEnd(); offError(); };
    } else {
      const timer = setInterval(() => { void this.checkReviewCompletion(runId, sessionId); }, 25);
      timer.unref?.();
      state.reviewTimer = timer;
    }
  }

  private async checkReviewCompletion(runId: string, sessionId: string): Promise<boolean> {
    const run = this.getRun(runId);
    if (!run || run.status === 'finished' || run.finalReviewSummary !== null && run.finalReviewSummary !== undefined) {
      this.stopReviewWaiters(runId);
      return true;
    }
    const session = await this.readSession(sessionId);
    if (!session || (session.status !== 'complete' && session.status !== 'error')) return false;
    const state = this.states.get(runId);
    const stopReason = state?.pendingStopReason ?? run.stopReason ?? 'completed';
    this.stopReviewWaiters(runId);
    const summary = (session.reason ?? '').trim() || (session.status === 'error' ? 'Финальное ревью завершилось ошибкой' : '');
    const updated = repository.updateIterativeRun(runId, {
      status: 'finished',
      phase: 'done',
      stopReason,
      finalReviewSummary: summary,
      pauseRequested: false,
    });
    if (!updated) return true;
    this.emitUpdated(updated);
    this.emitFinished(updated);
    this.cleanupState(runId);
    return true;
  }

  private stopReviewWaiters(runId: string): void {
    const state = this.states.get(runId);
    if (!state) return;
    state.reviewListener?.();
    state.reviewListener = undefined;
    if (state.reviewTimer) clearInterval(state.reviewTimer);
    state.reviewTimer = undefined;
  }

  // -------------------------------------------------------------------------
  // Alternatives

  async switchAlternative(id: string, iterationId: string): Promise<IterativeRun> {
    const initial = this.requireRun(id);
    if (initial.outputMode !== 'code') throw new DomainError('Альтернативы доступны только для задач с кодом', 409);
    const repoPath = this.repoPath(initial);
    return serializeGit(repoPath, async () => {
      const run = this.requireRun(id);
      if (run.outputMode !== 'code') throw new DomainError('Альтернативы доступны только для задач с кодом', 409);
      if (['running', 'waiting_developer', 'idle'].includes(run.status) || this.activeIteration(run)) {
        throw new DomainError('Нельзя переключаться во время активного прогона', 409);
      }
      const target = run.iterations.find(iteration => iteration.id === iterationId);
      if (!target) throw new DomainError('Итерация не найдена', 404);
      if (!target.altRef) throw new DomainError('У итерации нет сохранённой альтернативы', 409);
      const expectedHead = run.activeCheckpointSha ?? run.baseCommit ?? null;
      if (expectedHead) {
        const info = await repositoryInfo(repoPath);
        if (info?.head !== expectedHead) {
          throw new DomainError('Текущий чекпоинт прогона не совпадает с HEAD ветки', 409);
        }
      }
      const accepted = [...run.iterations]
        .filter(iteration => iteration.status === 'accepted')
        .sort((a, b) => b.number - a.number)[0] ?? null;
      const result = await this.checkpoints.switchToAlternative(
        repoPath,
        run.taskId,
        target.altRef,
        accepted ? { iterationNumber: accepted.number, altRef: accepted.altRef ?? null } : undefined,
      );
      const updated = repository.applyAlternativeSwitch({
        runId: run.id,
        targetIterationId: target.id,
        newHeadSha: result.newHeadSha,
        preservedRef: result.preservedRef ?? null,
        previousIterationId: accepted?.id ?? null,
      });
      if (!updated) throw new DomainError('Итеративный прогон не найден', 404);
      this.emitUpdated(updated);
      return updated;
    });
  }

  // -------------------------------------------------------------------------
  // Orchestrator chat

  async ensureOrchestratorChat(id: string): Promise<string> {
    let run = this.requireRun(id);
    const session = await this.orchestrator.ensureSession(run);
    run = await this.persistOrchestratorSession(run, session.id);
    return session.id;
  }
}

/** Production singleton used by HTTP routes and MCP tools (p8, p9). */
export const iterativeEngine = new IterativeEngine();

export function getIterativeEngine(): IterativeEngine {
  return iterativeEngine;
}

/** Persists a freshly constructed run aggregate (used by iterative task creation). */
export function createIterativeRunRecord(run: IterativeRun): IterativeRun {
  return repository.createIterativeRun(run);
}

/** Reads the run that belongs to a task, regardless of the run id. */
export function getIterativeRunByTaskId(taskId: string): IterativeRun | null {
  return repository.getIterativeRunByTaskId(taskId);
}

/**
 * Startup recovery: interrupted active runs become paused, unfinished
 * iterations fail with a restart reason and code workspaces are restored to
 * the best valid checkpoint (or the task base commit).
 */
export async function initIterativeRuns(): Promise<InterruptedIterativeRun[]> {
  const interrupted = repository.pauseInterruptedRuns();
  for (const entry of interrupted) {
    if (entry.outputMode !== 'code') continue;
    const target = entry.activeCheckpointSha ?? entry.baseCommit;
    if (!target) continue;
    const workspace = activeWorkspace(entry.taskId);
    if (!workspace) continue;
    try {
      await CheckpointManager.revertToCheckpoint(workspace.path, target);
    } catch (error) {
      console.error('[iterative] failed to restore workspace after restart:', entry.taskId, error);
    }
  }
  return interrupted;
}

export type { CheckCommandInput, IterativeCheckCommand, IterativeCheckResult, IterativeRunStatus };
