/**
 * The single read-only strategist chat of an iterative run.
 *
 * The same `iterative-orchestrator` session lives for the whole unfinished run.
 * It receives compact prompts only: goal, constraints, the direction map, the
 * compact Ledger, check results, sanity warnings and short executor summaries.
 * Source files and test bodies are never copied into orchestrator prompts.
 */
import type { AgentSession, IterativeIteration, IterativeRun } from '../../../models';
import { DomainError } from '../../../models/domain-error';
import { getAgent, orchestratorAgent } from '../../settings';
import { getTask } from '../../tasks';
import { activeWorkspace } from '../../workspaces';
import type { IterativeSessionDriver } from './runner';
import {
  firstLines,
  formatCheckResults,
  formatDirections,
  formatLedger,
  oneLine,
} from './runner';

export const ITERATIVE_ORCHESTRATOR_BRIEFING = [
  'You are the strategist orchestrator of a Plangent iterative task run.',
  'You work read-only: never edit files and never run Git write commands. Keep the direction map, choose the next focus and lens, and decide the outcome of every iteration.',
  'Never ask for or expect full source files or test bodies: use the goal, constraints, direction map, compact Ledger, Level 0 check results and the short executor summaries in each prompt.',
  'Use the Plangent iterative MCP tools for every state transition. Follow the requested tool named at the end of each user message.',
].join('\n');

export function buildPhase0Prompt(run: IterativeRun): string {
  const mode = run.outputMode === 'report' ? 'только исследование / отчёт (read-only)' : 'изменения в коде';
  return [
    '# Фаза 0: разведка и планирование',
    `Цель:\n${run.goal}`,
    `Формат результата: ${mode}`,
    `Ограничения пользователя:\n${run.constraints?.trim() || '(не заданы)'}`,
    `Лимит итераций (включая консолидацию): ${run.maxIterations}`,
    run.outputMode === 'report'
      ? 'Автопроверки в режиме отчёта не запускаются.'
      : `Явные команды разработчика: ${run.checkCommands?.length ? run.checkCommands.map(command => command.command).join('; ') : '(не заданы)'}.\nПроектные проверки добавляются автоматически по приоритету; если ни явных, ни проектных команд нет, подбери команды проверки сам.`,
    [
      'Сформируй карту направлений/точек приложения (directions[] с id, title, scope, lens, status), выжми ограничения из @-документов цели (extracted_constraints)',
      run.outputMode === 'code'
        ? 'и при необходимости подбери команды проверки (check_commands[]).'
        : '.',
      'Затем вызови инструмент iterative_save_recon с directions[], extracted_constraints и check_commands (для code).',
    ].join(' '),
    run.pauseAfterRecon
      ? 'После разведки прогон встанет на паузу (paused_recon) для подтверждения карты разработчиком.'
      : 'После разведки прогон перейдёт к планированию первой итерации.',
    'Не пересказывай исходники и не копируй файлы тестов в ответ.',
  ].join('\n\n');
}

export function buildPlanningPrompt(run: IterativeRun): string {
  const remaining = Math.max(0, run.maxIterations - (run.iterations?.length ?? 0));
  const last = [...(run.iterations ?? [])].sort((a, b) => a.number - b.number).at(-1);
  const latest = last
    ? [
      `Итог последней итерации #${last.number} (до 5 строк):\n${firstLines(last.summary, 5) || '(нет резюме)'}`,
      `Уровень 0 (сравнение с baseline): ${last.effectSummary || (last.effectImproved === undefined ? '(нет данных)' : String(last.effectImproved))}`,
      last.checks?.length ? `Проверки:\n${formatCheckResults(last.checks)}` : '',
      last.sanityWarnings?.length ? `Уровень 1 (sanityWarnings):\n${last.sanityWarnings.map(warning => `- ${oneLine(warning)}`).join('\n')}` : 'Уровень 1: предупреждений нет',
    ].filter(Boolean).join('\n')
    : 'Последней итерации ещё нет.';
  const baseline = run.baselineChecks?.length
    ? `Базовый замер (baseCommit):\n${formatCheckResults(run.baselineChecks)}`
    : '';
  return [
    '# Планирование следующей итерации',
    `Цель:\n${run.goal}`,
    `Формат результата: ${run.outputMode === 'report' ? 'отчёт (read-only)' : 'изменения в коде'}`,
    `Ограничения пользователя:\n${run.constraints?.trim() || '(не заданы)'}`,
    `Извлечённые ограничения (Фаза 0):\n${run.extractedConstraints?.trim() || '(не заданы)'}`,
    `Карта направлений:\n${formatDirections(run.directions ?? [])}`,
    `Журнал цикла (Ledger):\n${formatLedger(run)}`,
    latest,
    baseline,
    `Бюджет: использовано ${run.iterations?.length ?? 0} из ${run.maxIterations}, осталось ${remaining}; `
      + `no_progress_count=${run.noProgressCount ?? 0} из ${run.maxNoProgress}.`,
    run.outputMode === 'code'
      ? `Команды проверки заморожены на весь прогон: ${(run.checkCommands ?? []).map(command => command.command).join('; ') || '(нет)'}.`
      : 'Команды проверки в режиме отчёта не используются.',
    [
      'Прими решение по следующему шагу: выбери фокус, линзу, направление и стратегию (stacking, branching или synthesis) и вызови iterative_dispatch_iteration',
      'с kind="execute" или kind="consolidate" (консолидация расходует одну единицу бюджета), focus, lens, direction_id, strategy, base_iteration_number (при необходимости), negative_constraints[].',
      'Если цикл пора завершать, вызови iterative_finish_run с reason и final_summary.',
      'Не запрашивай и не пересказывай исходники и файлы тестов — опирайся на компактный Ledger и цифры проверок.',
    ].join(' '),
  ].filter(Boolean).join('\n\n');
}

export function buildDecisionPrompt(run: IterativeRun, iteration: IterativeIteration): string {
  return [
    '# Решение по итогам итерации',
    `Цель:\n${run.goal}`,
    `Ограничения:\n${run.constraints?.trim() || '(не заданы)'}`,
    `Извлечённые ограничения:\n${run.extractedConstraints?.trim() || '(не заданы)'}`,
    `Итерация: #${iteration.number} (${iteration.id}), вид ${iteration.kind}, стратегия ${iteration.strategy}`
      + `${iteration.directionId ? `, направление ${iteration.directionId}` : ''}`,
    `Фокус:\n${iteration.focus}`,
    `Линза:\n${iteration.lens || '(не задана)'}`,
    `Резюме Исполнителя (до 5 строк):\n${firstLines(iteration.summary, 5) || '(нет резюме)'}`,
    iteration.tradeOffs ? `Компромиссы и риски:\n${firstLines(iteration.tradeOffs, 5)}` : '',
    `Уровень 0:\n${formatCheckResults(iteration.checks)}`,
    `Сравнение с baseline:\n${iteration.effectSummary || '(нет данных)'}`
      + `${iteration.effectImproved === undefined ? '' : `\nЭффект улучшен: ${iteration.effectImproved ? 'да' : 'нет'}`}`,
    run.baselineChecks?.length ? `Базовый замер:\n${formatCheckResults(run.baselineChecks)}` : '',
    iteration.sanityWarnings?.length
      ? `Уровень 1 (sanityWarnings):\n${iteration.sanityWarnings.map(warning => `- ${oneLine(warning)}`).join('\n')}`
      : 'Уровень 1 (sanityWarnings): предупреждений нет',
    iteration.coveredIndex?.length ? `Покрыто в этой итерации:\n${iteration.coveredIndex.map(item => `- ${item}`).join('\n')}` : '',
    `Журнал цикла (Ledger):\n${formatLedger(run)}`,
    `Бюджет: использовано ${run.iterations?.length ?? 0} из ${run.maxIterations}; no_progress_count=${run.noProgressCount ?? 0} из ${run.maxNoProgress}.`,
    [
      'Вызови iterative_record_decision с iteration_id, decision (accept | alternative | revert), reason,',
      'при необходимости direction_status (pending | in_progress | done | dead_end), trade_offs, pros, cons.',
      'Не запрашивай исходники и тела тестов: используй только резюме, метрики и предупреждения выше.',
    ].join(' '),
  ].filter(Boolean).join('\n\n');
}

export function buildHelpPrompt(
  run: IterativeRun,
  iteration: IterativeIteration,
  question: string,
  context?: string,
): string {
  return [
    '# Обращение Исполнителя за помощью',
    `Цель:\n${run.goal}`,
    `Ограничения:\n${run.constraints?.trim() || '(не заданы)'}`,
    `Итерация #${iteration.number} (${iteration.id}), фокус: ${iteration.focus}${iteration.lens ? `, линза: ${iteration.lens}` : ''}`,
    `Вопрос Исполнителя:\n${question}`,
    context?.trim() ? `Контекст:\n${context.trim()}` : '',
    [
      'Ответь Исполнителю инструментом iterative_reply_executor (iteration_id, message),',
      'если решение в твоей компетенции; иначе вызови iterative_escalate_developer (summary, options[]) для эскалации разработчику.',
    ].join(' '),
  ].filter(Boolean).join('\n\n');
}

export interface OrchestratorPromptResult {
  sessionId: string;
  prompt: string;
}

export class IterativeOrchestrator {
  constructor(readonly driver: IterativeSessionDriver) {}

  /** Returns the run's single read-only orchestrator session, creating it lazily. */
  async ensureSession(run: IterativeRun): Promise<AgentSession> {
    if (run.orchestratorSessionId) {
      try {
        return await Promise.resolve(this.driver.getSession(run.orchestratorSessionId));
      } catch { /* deleted chat: create a replacement */ }
    }
    const choice = orchestratorAgent(run.projectId);
    const base = getAgent(choice.agentId);
    if (!base) throw new DomainError('Агент оркестратора не найден', 400);
    const task = getTask(run.taskId);
    const workspace = activeWorkspace(run.taskId);
    const metadata: Record<string, unknown> = {
      reasoningEffort: choice.effort || base.reasoning_effort,
      briefing: ITERATIVE_ORCHESTRATOR_BRIEFING,
      iterative_run_id: run.id,
      ...(workspace ? { workspace_id: workspace.id } : {}),
    };
    if (run.outputMode === 'report' && workspace) {
      metadata.folder_scope = {
        root: workspace.path,
        writable: [],
        readOnly: [workspace.path],
        restrictWrites: true,
      };
    }
    return await Promise.resolve(this.driver.createSession({
      project_id: run.projectId,
      task_id: run.taskId,
      agent_id: base.id,
      ...(choice.model || base.model ? { model: choice.model || base.model } : {}),
      role: 'iterative-orchestrator',
      policy: 'read-only',
      title: `${task?.key ?? run.taskId} · Оркестратор итераций`,
      metadata,
    }));
  }

  private launchPrompt(
    sessionId: string,
    prompt: string,
    onError?: (error: unknown) => void,
  ): Promise<void> {
    const done = this.driver.runPrompt(sessionId, prompt);
    done.catch(error => { onError?.(error); });
    return done;
  }

  async startPhase0(run: IterativeRun, onError?: (error: unknown) => void): Promise<OrchestratorPromptResult> {
    const session = await this.ensureSession(run);
    const prompt = buildPhase0Prompt(run);
    void this.launchPrompt(session.id, prompt, onError);
    return { sessionId: session.id, prompt };
  }

  async requestPlanning(run: IterativeRun, onError?: (error: unknown) => void): Promise<OrchestratorPromptResult> {
    const session = await this.ensureSession(run);
    const prompt = buildPlanningPrompt(run);
    void this.launchPrompt(session.id, prompt, onError);
    return { sessionId: session.id, prompt };
  }

  async requestDecision(run: IterativeRun, iteration: IterativeIteration, onError?: (error: unknown) => void): Promise<OrchestratorPromptResult> {
    const session = await this.ensureSession(run);
    const prompt = buildDecisionPrompt(run, iteration);
    void this.launchPrompt(session.id, prompt, onError);
    return { sessionId: session.id, prompt };
  }

  async requestHelpReply(
    run: IterativeRun,
    iteration: IterativeIteration,
    question: string,
    context?: string,
    onError?: (error: unknown) => void,
  ): Promise<OrchestratorPromptResult> {
    const session = await this.ensureSession(run);
    const prompt = buildHelpPrompt(run, iteration, question, context);
    void this.launchPrompt(session.id, prompt, onError);
    return { sessionId: session.id, prompt };
  }
}
