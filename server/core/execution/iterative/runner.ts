/**
 * Fresh executor/consolidator sessions and the internal repair loop of an
 * iterative iteration.
 *
 * Every external iteration runs in a fresh session. Code iterations get
 * `allow-edits` limited to the task workspace; report iterations are strictly
 * read-only with an explicit `FolderScope`. The repair loop stays in the same
 * executor session and re-runs Level 0 checks after each turn.
 */
import type {
  Agent,
  AgentSession,
  IterativeCheckedArea,
  IterativeCheckResult,
  IterativeFinding,
  IterativeIteration,
  IterativeIterationStatus,
  IterativePhase,
  IterativeRun,
  PermissionPolicy,
  Workspace,
} from '../../../models';
import { DomainError } from '../../../models/domain-error';
import { getAgent, queueAgent } from '../../settings';
import { getTask } from '../../tasks';
import { activeWorkspace, rootForTask, workspaceEnv } from '../../workspaces';
import {
  cancelSession,
  createAgentSession,
  getSession,
  onAgentEvent,
  runAgentWork,
  updateSession,
  waitForSessionTurnEnd,
} from '../../agents';
import { changedFiles } from '../../../infrastructure/git/operations';
import { AutoCheckRunner, type BaselineComparison, type CheckCommandInput } from './checks';

export interface IterativeSessionCreateInput {
  project_id: string;
  task_id?: string | null;
  agent_id: string;
  model?: string;
  role: AgentSession['role'];
  policy: PermissionPolicy;
  title?: string;
  metadata?: Record<string, unknown>;
}

export interface IterativePromptOptions {
  signal?: AbortSignal;
}

/**
 * The narrow agent boundary the iterative loop needs. Production uses the real
 * session runtime below; tests substitute this boundary to inspect prompts and
 * simulate executor turns without ACP processes or MCP tools.
 */
export interface IterativeSessionDriver {
  createSession(input: IterativeSessionCreateInput): AgentSession | Promise<AgentSession>;
  getSession(id: string): AgentSession | Promise<AgentSession>;
  updateSession?(id: string, patch: Partial<Pick<AgentSession, 'status' | 'reason' | 'metadata' | 'policy' | 'title'>>): AgentSession | void;
  runPrompt(sessionId: string, text: string, options?: IterativePromptOptions): Promise<void>;
  cancelSession(sessionId: string): Promise<void>;
  onSessionEvent?(event: 'turn_end' | 'error-state', listener: (sessionId: string, reason?: string) => void): () => void;
}

export function iterativeAbortError(): Error {
  const error = new Error('The iterative operation was cancelled');
  error.name = 'AbortError';
  return error;
}

export function isIterativeAbortError(error: unknown): boolean {
  return !!error && typeof error === 'object' && (error as { name?: string }).name === 'AbortError';
}

/** Real session runtime behind the iterative engine. */
export function createDefaultIterativeSessionDriver(): IterativeSessionDriver {
  return {
    createSession: input => createAgentSession(input),
    getSession: id => getSession(id),
    updateSession: (id, patch) => updateSession(id, patch),
    async runPrompt(sessionId: string, text: string, options: IterativePromptOptions = {}): Promise<void> {
      const signal = options.signal;
      if (signal?.aborted) throw iterativeAbortError();
      let onAbort: (() => void) | undefined;
      if (signal) {
        onAbort = () => { void cancelSession(sessionId).catch(() => {}); };
        signal.addEventListener('abort', onAbort, { once: true });
      }
      try {
        await runAgentWork(sessionId, [{ type: 'text', text }]);
        await waitForSessionTurnEnd(sessionId);
        if (signal?.aborted) throw iterativeAbortError();
      } finally {
        if (signal && onAbort) signal.removeEventListener('abort', onAbort);
      }
    },
    cancelSession: id => cancelSession(id),
    onSessionEvent: (event, listener) => onAgentEvent(event, (id, reason) => listener(id, reason)),
  };
}

export interface IterationPromptContext {
  negativeConstraints?: string[];
  baseIterationNumber?: number | null;
}

export interface PromptDirection {
  id: string;
  title: string;
  scope: string;
  lens?: string;
  status: string;
}

/** One-line compact representation for prompts and ledger entries. */
export function oneLine(value: string | null | undefined): string {
  return typeof value === 'string' ? value.replace(/\s+/g, ' ').trim() : '';
}

/** First `limit` non-empty lines of a text, compacted per line. */
export function firstLines(value: string | null | undefined, limit: number): string {
  if (typeof value !== 'string') return '';
  return value.split(/\r?\n/).map(line => line.trim()).filter(Boolean).slice(0, limit).join('\n');
}

export function formatDirections(directions: readonly PromptDirection[]): string {
  if (!directions.length) return '(карта направлений пуста)';
  return directions
    .map(direction => `- [${direction.status}] ${direction.id}: ${oneLine(direction.title)}`
      + `${direction.scope ? ` — ${oneLine(direction.scope)}` : ''}`
      + `${direction.lens ? ` (линза: ${oneLine(direction.lens)})` : ''}`)
    .join('\n');
}

/** Compact ledger: 3–5 lines per iteration, never source code or test files. */
export function formatLedger(run: Pick<IterativeRun, 'iterations'>, options: { excludeIterationId?: string } = {}): string {
  const iterations = [...(run.iterations ?? [])]
    .filter(iteration => iteration.id !== options.excludeIterationId)
    .sort((a, b) => a.number - b.number);
  if (!iterations.length) return '(журнал пока пуст)';
  return iterations.map(iteration => {
    const summary = firstLines(iteration.summary, 2) || '—';
    const effect = oneLine(iteration.effectSummary)
      || (iteration.effectImproved === true ? 'улучшение подтверждено'
        : iteration.effectImproved === false ? 'улучшения нет' : '—');
    const checks = iteration.checks?.length
      ? iteration.checks.map(check => `${check.label}: ${check.passed ? 'ok' : 'fail'}`).join(', ')
      : '—';
    const sanity = iteration.sanityWarnings?.length
      ? ` | sanity: ${iteration.sanityWarnings.map(oneLine).join('; ')}`
      : '';
    const reason = oneLine(iteration.decisionReason)
      || (iteration.status === 'reverted' ? 'откачено' : iteration.status === 'accepted' ? 'принято' : '—');
    return [
      `#${iteration.number} [${iteration.status}] ${iteration.kind === 'consolidate' ? 'консолидация' : 'итерация'}`
        + `${iteration.directionId ? ` dir=${iteration.directionId}` : ''}: ${oneLine(iteration.focus)}`
        + `${iteration.lens ? ` / линза: ${oneLine(iteration.lens)}` : ''}`,
      `  Итог: ${summary.replace(/\n/g, ' | ')}`,
      `  Эффект: ${effect}`,
      `  Проверки: ${checks}${sanity}`,
      `  Решение: ${reason}`,
    ].join('\n');
  }).join('\n');
}

export function formatCheckResults(checks: readonly IterativeCheckResult[] | null | undefined): string {
  if (!checks?.length) return '(проверок нет)';
  return checks.map(check => {
    const metrics = check.metrics && Object.keys(check.metrics).length
      ? ` | метрики: ${Object.entries(check.metrics).map(([key, value]) => `${key}=${value}`).join(', ')}`
      : '';
    return `- ${check.label || check.commandId}: ${check.passed ? 'passed' : 'failed'}`
      + ` (${check.summary}${check.exitCode !== null && check.exitCode !== undefined ? `, exit ${check.exitCode}` : ''}, ${check.durationMs} ms)${metrics}`;
  }).join('\n');
}

export function formatSavedFindings(findings: readonly IterativeFinding[] | null | undefined): string {
  if (!findings?.length) return '(сохранённых находок нет)';
  return findings.map((finding, index) => {
    const locations = (finding.locations ?? []).map(location => {
      if (!location?.file) return '';
      const start = location.startLine !== undefined ? `:${location.startLine}` : '';
      const end = location.endLine !== undefined && location.endLine !== location.startLine ? `-${location.endLine}` : '';
      return `${location.file}${start}${end}`;
    }).filter(Boolean).join(', ');
    return [
      `- #${index + 1} [${finding.id}] ${oneLine(finding.title)} — приоритет: ${finding.severity}`
        + `${finding.category ? `, категория: ${oneLine(finding.category)}` : ''}`
        + `${finding.status ? `, статус: ${finding.status}` : ''}`,
      `  Где: ${locations || '—'}`,
      `  Описание: ${oneLine(finding.description) || '—'}`,
      `  Рекомендация: ${oneLine(finding.recommendation) || '—'}`,
    ].join('\n');
  }).join('\n');
}

export function formatCheckedAreas(areas: readonly IterativeCheckedArea[] | null | undefined): string {
  if (!areas?.length) return '(проверенных зон нет)';
  return areas.map((area, index) => `- #${index + 1} [${area.id}] ${oneLine(area.area)}`
    + `${area.note?.trim() ? ` — ${oneLine(area.note)}` : ''}`).join('\n');
}

export function buildExecutorPrompt(
  run: IterativeRun,
  iteration: IterativeIteration,
  context: IterationPromptContext = {},
): string {
  const direction = iteration.directionId
    ? run.directions.find(item => item.id === iteration.directionId)
    : undefined;
  const lens = iteration.lens ?? direction?.lens ?? '';
  const covered = (run.iterations ?? [])
    .filter(item => item.id !== iteration.id && item.status === 'accepted')
    .sort((a, b) => a.number - b.number)
    .flatMap(item => (item.coveredIndex ?? []).map(entry => `#${item.number}: ${entry}`));
  const negative = (context.negativeConstraints ?? []).map(oneLine).filter(Boolean);
  const modeText = run.outputMode === 'report'
    ? [
      'Режим: только исследование / отчёт (read-only). Запрещено изменять файлы и состояние Git.',
      'Изучай реальный код в границах фокуса и линзы, собирай подтверждённые находки.',
      iteration.kind === 'consolidate'
        ? 'Это шаг консолидации: сопоставь переданные ниже сохранённые находки и проверенные зоны всех проходов, убери дубли, выровняй приоритеты и опубликуй итоговый отчёт через iterative_publish_report (executive_summary в Markdown, findings[], checked_areas[]).'
        : 'Заверши работу вызовом iterative_report_iteration (summary, trade_offs, covered_index[], findings[], checked_areas[]).',
    ].join('\n')
    : [
      'Режим: изменения в коде. Редактируй файлы только внутри рабочей папки задачи; Git-записи запрещены.',
      iteration.kind === 'consolidate'
        ? 'Это шаг консолидации: убери дубли тест-кейсов, выровняй структуру и синтезируй совместимые улучшения поверх текущего стека.'
        : 'Найди и реализуй одну инженерную гипотезу в рамках выданного фокуса.',
      'Заверши работу вызовом iterative_report_iteration (summary до 5 строк, trade_offs, covered_index[]).',
    ].join('\n');
  const consolidationData = run.outputMode === 'report' && iteration.kind === 'consolidate'
    ? [
      `Сохранённые находки всех проходов (${run.findings?.length ?? 0}):\n${formatSavedFindings(run.findings ?? [])}`,
      `Проверенные зоны без проблем (${run.checkedAreas?.length ?? 0}):\n${formatCheckedAreas(run.checkedAreas ?? [])}`,
    ]
    : [];
  return [
    '# Итеративная задача Plangent',
    `Цель:\n${run.goal}`,
    `Ограничения пользователя:\n${run.constraints?.trim() || '(не заданы)'}`,
    `Извлечённые ограничения (Фаза 0):\n${run.extractedConstraints?.trim() || '(не заданы)'}`,
    `Итерация #${iteration.number} (${iteration.kind === 'consolidate' ? 'консолидация' : 'execute'}), стратегия: ${iteration.strategy}`,
    `Фокус:\n${iteration.focus}`,
    `Линза:\n${lens || '(не задана)'}`,
    direction ? `Направление карты: [${direction.status}] ${direction.id}: ${direction.title} — ${direction.scope}` : 'Направление карты: не задано',
    `Уже покрыто и найдено (coveredIndex принятых итераций, без исходного кода тестов):\n${covered.length ? covered.map(entry => `- ${entry}`).join('\n') : '(пока пусто)'}`,
    ...consolidationData,
    `Журнал принятых и откаченных гипотез (Ledger):\n${formatLedger(run, { excludeIterationId: iteration.id })}`,
    `Negative constraints (чего не повторять):\n${negative.length ? negative.map(item => `- ${item}`).join('\n') : '(нет)'}`,
    modeText,
  ].join('\n\n');
}

export function buildRepairPrompt(
  run: IterativeRun,
  iteration: IterativeIteration,
  info: { checks: readonly IterativeCheckResult[]; comparison: BaselineComparison; attempt: number; maxAttempts: number },
): string {
  const failed = info.checks.filter(check => !check.passed);
  return [
    `# Внутренний ремонт итерации #${iteration.number} (попытка ${info.attempt} из ${info.maxAttempts})`,
    `Цель:\n${run.goal}`,
    `Фокус:\n${iteration.focus}`,
    `Эффект по автопроверкам:\n${info.comparison.effectSummary}`,
    `Упавшие проверки:\n${formatCheckResults(failed)}`,
    [
      'Почини упавшие тесты в этой же сессии, сохранив подтверждённый эффект/улучшение.',
      'Нельзя отключать или удалять тесты и подменять файлы бенчмарков.',
      'После исправления просто заверши ход — автопроверки запустятся повторно.',
    ].join('\n'),
  ].join('\n\n');
}

export interface CheckLoopStatePatch {
  status?: IterativeIterationStatus;
  checks?: IterativeCheckResult[];
  effectSummary?: string;
  effectImproved?: boolean;
  sanityWarnings?: string[];
  fixAttempts?: number;
}

export interface CheckLoopUpdate {
  run: IterativeRun;
  iteration: IterativeIteration;
}

export interface CheckLoopOptions {
  repoPath: string;
  env?: NodeJS.ProcessEnv;
  signal?: AbortSignal;
  onState: (patch: CheckLoopStatePatch) => Promise<CheckLoopUpdate>;
}

export interface CheckLoopResult {
  outcome: 'decide' | 'auto_revert';
  checks: IterativeCheckResult[];
  comparison: BaselineComparison;
  sanityWarnings: string[];
  reason?: string;
}

export class IterationRunner {
  constructor(
    readonly driver: IterativeSessionDriver = createDefaultIterativeSessionDriver(),
    private readonly checks: typeof AutoCheckRunner = AutoCheckRunner,
  ) {}

  private resolveAgent(projectId: string): Agent {
    const choice = queueAgent(projectId);
    const base = getAgent(choice.agentId);
    if (!base) throw new DomainError('Агент исполнителя не найден', 400);
    return {
      ...base,
      model: choice.model || base.model,
      reasoning_effort: choice.effort || base.reasoning_effort,
    } as Agent;
  }

  private workspaceFor(run: IterativeRun): { workspace: Workspace | null; root: string; env: Record<string, string> } {
    const workspace = activeWorkspace(run.taskId);
    const root = workspace?.path ?? rootForTask(run.taskId);
    return {
      workspace,
      root,
      env: workspace ? workspaceEnv(workspace) : {},
    };
  }

  private async createExecutorSession(run: IterativeRun, iteration: IterativeIteration): Promise<AgentSession> {
    const agent = this.resolveAgent(run.projectId);
    const { workspace, root } = this.workspaceFor(run);
    const task = getTask(run.taskId);
    const role: AgentSession['role'] = iteration.kind === 'consolidate' ? 'iterative-consolidator' : 'iterative-executor';
    const policy: PermissionPolicy = run.outputMode === 'report' ? 'read-only' : 'allow-edits';
    const workspacePath = workspace?.path ?? root;
    const folderScope = run.outputMode === 'report'
      ? { root: workspacePath, writable: [], readOnly: [workspacePath], restrictWrites: true }
      : { root: workspacePath, writable: [workspacePath], readOnly: [], restrictWrites: true };
    const title = `${task?.key ?? run.taskId} · Итерация ${iteration.number}${iteration.kind === 'consolidate' ? ' · Консолидация' : ''}`;
    const metadata: Record<string, unknown> = {
      reasoningEffort: agent.reasoning_effort,
      iterative_run_id: run.id,
      iterative_iteration_id: iteration.id,
      iterative_kind: iteration.kind,
      folder_scope: folderScope,
      ...(workspace ? { workspace_id: workspace.id } : {}),
    };
    return await this.driver.createSession({
      project_id: run.projectId,
      task_id: run.taskId,
      agent_id: agent.id,
      ...(agent.model ? { model: agent.model } : {}),
      role,
      policy,
      title,
      metadata,
    });
  }

  /**
   * Creates a fresh executor/consolidator session and starts its first turn.
   * The returned `done` promise settles when that turn ends; the caller tracks
   * it without blocking dispatch.
   */
  async launch(
    run: IterativeRun,
    iteration: IterativeIteration,
    context: IterationPromptContext = {},
    signal?: AbortSignal,
  ): Promise<{ session: AgentSession; prompt: string; done: Promise<void> }> {
    const session = await this.createExecutorSession(run, iteration);
    const prompt = buildExecutorPrompt(run, iteration, context);
    const done = this.driver.runPrompt(session.id, prompt, { signal });
    // Attach a no-op catch so a rejected turn never becomes an unhandled rejection
    // before the engine starts tracking it.
    done.catch(() => undefined);
    return { session, prompt, done };
  }

  /** Sends a follow-up message to an already created executor session (orchestrator reply). */
  async reply(run: IterativeRun, iteration: IterativeIteration, message: string, signal?: AbortSignal): Promise<void> {
    if (!iteration.sessionId) throw new DomainError('У итерации нет активной сессии исполнителя', 409);
    await this.driver.runPrompt(iteration.sessionId, message, { signal });
  }

  /** Sends a repair request into the same executor session and waits for its turn. */
  async repair(
    run: IterativeRun,
    iteration: IterativeIteration,
    info: { checks: readonly IterativeCheckResult[]; comparison: BaselineComparison; attempt: number; maxAttempts: number },
    signal?: AbortSignal,
  ): Promise<void> {
    if (!iteration.sessionId) throw new DomainError('У итерации нет активной сессии исполнителя', 409);
    const prompt = buildRepairPrompt(run, iteration, info);
    await this.driver.runPrompt(iteration.sessionId, prompt, { signal });
  }

  /**
   * Runs Level 0 checks, the deterministic Level 1 sanity-check and the internal
   * repair loop (same executor session, at most `run.maxFixAttempts` attempts).
   */
  async evaluateWithRepairs(
    run: IterativeRun,
    iteration: IterativeIteration,
    options: CheckLoopOptions,
  ): Promise<CheckLoopResult> {
    let currentRun = run;
    let currentIteration = iteration;
    for (;;) {
      options.signal?.throwIfAborted();
      const checks = await this.checks.runChecks(options.repoPath, currentRun.checkCommands ?? [], options.env, options.signal);
      options.signal?.throwIfAborted();
      const hasDiff = (await changedFiles(options.repoPath)).length > 0;
      const comparison = this.checks.compareWithBaseline(currentRun.baselineChecks ?? [], checks, hasDiff);
      const baseSha = currentIteration.baseSha ?? currentRun.baseCommit ?? '';
      const sanityWarnings = comparison.allPassed && /^[a-f0-9]{7,64}$/i.test(baseSha)
        ? await this.checks.runSanityCheck(options.repoPath, baseSha)
        : [];
      options.signal?.throwIfAborted();
      const updated = await options.onState({
        status: 'checking',
        checks,
        effectSummary: comparison.effectSummary,
        effectImproved: comparison.effectImproved,
        sanityWarnings,
      });
      currentRun = updated.run;
      currentIteration = updated.iteration;
      if (comparison.effectImproved && comparison.testsFailed
        && (currentIteration.fixAttempts ?? 0) < currentRun.maxFixAttempts) {
        const attempt = (currentIteration.fixAttempts ?? 0) + 1;
        const repairing = await options.onState({ status: 'repairing', fixAttempts: attempt });
        currentRun = repairing.run;
        currentIteration = repairing.iteration;
        await this.repair(currentRun, currentIteration, {
          checks,
          comparison,
          attempt,
          maxAttempts: currentRun.maxFixAttempts,
        }, options.signal);
        continue;
      }
      if (!comparison.effectImproved) {
        return {
          outcome: 'auto_revert',
          checks,
          comparison,
          sanityWarnings,
          reason: `Эффект отсутствует: ${comparison.effectSummary}`,
        };
      }
      if (comparison.testsFailed) {
        return {
          outcome: 'auto_revert',
          checks,
          comparison,
          sanityWarnings,
          reason: `Попытки ремонта исчерпаны: ${comparison.effectSummary}`,
        };
      }
      return { outcome: 'decide', checks, comparison, sanityWarnings };
    }
  }
}
