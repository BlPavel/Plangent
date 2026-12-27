import type {
  AgentSession,
  IterativeCheckedArea,
  IterativeCheckCommand,
  IterativeFinding,
  IterativeIteration,
  IterativeRun,
} from '../../../models';
import { DomainError } from '../../../models/domain-error';
import {
  formatLedger,
  getIterativeEngine,
  type CheckCommandInput,
  type IterativeDecision,
} from '../../../core/execution';
import { defineTools } from './types';

const DECISIONS = ['accept', 'alternative', 'revert'] as const;
const DIRECTION_STATUSES = ['pending', 'in_progress', 'done', 'dead_end'] as const;
const STRATEGIES = ['stacking', 'branching', 'synthesis'] as const;
const ITERATION_KINDS = ['execute', 'consolidate'] as const;
const TERMINAL_STATUSES: readonly IterativeRun['status'][] = ['finished', 'stopped', 'failed'];
const EXECUTING_PHASES: readonly IterativeRun['phase'][] = ['executing', 'consolidating', 'checking', 'repairing'];

const locationSchema = {
  type: 'object',
  additionalProperties: false,
  required: ['file'],
  properties: {
    file: { type: 'string', description: 'Project-relative path of the affected file.' },
    startLine: { type: 'integer', minimum: 1, description: 'First affected line (1-based).' },
    endLine: { type: 'integer', minimum: 1, description: 'Last affected line (1-based).' },
  },
};

const findingSchema = {
  type: 'object',
  additionalProperties: false,
  required: ['id', 'title', 'category', 'severity', 'locations', 'description', 'recommendation'],
  properties: {
    id: { type: 'string', description: 'Stable finding identifier.' },
    iterationId: { type: 'string', description: 'Optional iteration id; the current iteration is used by default.' },
    title: { type: 'string' },
    category: { type: 'string' },
    severity: { type: 'string', enum: ['critical', 'high', 'medium', 'low', 'info'] },
    locations: { type: 'array', items: locationSchema },
    description: { type: 'string' },
    recommendation: { type: 'string' },
    status: { type: 'string', enum: ['open', 'converted', 'dismissed'] },
    linkedTaskIds: { type: 'array', items: { type: 'string' } },
    createdAt: { type: 'string' },
  },
};

const checkedAreaSchema = {
  type: 'object',
  additionalProperties: false,
  required: ['id', 'area'],
  properties: {
    id: { type: 'string', description: 'Stable checked area identifier.' },
    area: { type: 'string', description: 'What was checked.' },
    note: { type: 'string', description: 'Why no problem was found.' },
  },
};

const directionSchema = {
  type: 'object',
  additionalProperties: false,
  required: ['title'],
  properties: {
    id: { type: 'string', description: 'Optional stable direction id (generated when omitted).' },
    title: { type: 'string' },
    scope: { type: 'string' },
    lens: { type: 'string' },
    status: { type: 'string', enum: [...DIRECTION_STATUSES] },
    notes: { type: 'string' },
  },
};

const checkCommandSchema = {
  anyOf: [
    { type: 'string', description: 'Shell command line.' },
    {
      type: 'object',
      additionalProperties: false,
      required: ['command'],
      properties: {
        id: { type: 'string' },
        label: { type: 'string' },
        command: { type: 'string' },
        kind: { type: 'string', enum: ['test', 'benchmark', 'lint', 'typecheck', 'custom'] },
        heavy: { type: 'boolean' },
      },
    },
  ],
};

const definitions = {
  iterative_get_state: {
    description: 'Read the compact state of the active iterative run for this orchestrator session: goal, constraints, direction map, compact Ledger, saved alternatives and current limits.',
    fields: {},
  },
  iterative_save_recon: {
    description: 'Save Phase 0 reconnaissance: directions[] of the map, extracted_constraints from @-documents and check_commands[] (code mode only). Moves the run to paused_recon or planning.',
    fields: {
      directions: { type: 'array', items: directionSchema, description: 'Direction map produced by reconnaissance.' },
      extracted_constraints: { type: 'string', description: 'Constraints extracted from referenced documents or the task statement.' },
      check_commands: { type: 'array', items: checkCommandSchema, description: 'Check commands selected on Phase 0 for code mode.' },
    },
  },
  iterative_dispatch_iteration: {
    description: 'Start the next iteration in a fresh executor session: kind (execute | consolidate), focus, lens, direction_id, strategy (stacking | branching | synthesis), optional base_iteration_number and negative_constraints[].',
    fields: {
      kind: { type: 'string', enum: [...ITERATION_KINDS], description: 'execute (default) or consolidate (counts toward max_iterations).' },
      focus: { type: 'string', description: 'Concrete focus of this iteration.' },
      lens: { type: 'string', description: 'Optional angle or quality attribute to optimize.' },
      direction_id: { type: 'string', description: 'Direction id from the map.' },
      strategy: { type: 'string', enum: [...STRATEGIES], description: 'stacking (default), branching from a base iteration, or synthesis.' },
      base_iteration_number: { type: 'integer', minimum: 1, description: 'Iteration number to start from for a branching strategy.' },
      negative_constraints: { type: 'array', items: { type: 'string' }, description: 'What the executor must not repeat or do.' },
    },
  },
  iterative_record_decision: {
    description: 'Record the orchestrator decision for the deciding iteration: iteration_id, decision (accept | alternative | revert), reason, optional direction_status, trade_offs, pros and cons.',
    fields: {
      iteration_id: { type: 'string', description: 'ID of the deciding iteration.' },
      decision: { type: 'string', enum: [...DECISIONS], description: 'accept keeps the checkpoint, alternative saves it as an alternative, revert discards it.' },
      reason: { type: 'string', description: 'Why this decision was made.' },
      direction_status: { type: 'string', enum: [...DIRECTION_STATUSES], description: 'Optional new status of the iteration direction.' },
      trade_offs: { type: 'string', description: 'Optional compromises and risks.' },
      pros: { type: 'string', description: 'Optional pros of a viable alternative.' },
      cons: { type: 'string', description: 'Optional cons or risks of a viable alternative.' },
    },
  },
  iterative_finish_run: {
    description: 'Finish the cycle in the planning phase: reason and final_summary. In code mode this launches the final task-reviewer; in report mode it materializes the accumulated report.',
    fields: {
      reason: { type: 'string', description: 'Why the cycle is complete.' },
      final_summary: { type: 'string', description: 'Final summary for the task result.' },
    },
  },
  iterative_reply_executor: {
    description: 'Answer the executor help request (iteration_id, message) and resume its turn in the same executor session.',
    fields: {
      iteration_id: { type: 'string', description: 'ID of the iteration whose executor asked for help.' },
      message: { type: 'string', description: 'Answer or instruction for the executor.' },
    },
  },
  iterative_escalate_developer: {
    description: 'Escalate a question to the developer in the orchestrator chat: summary and optional options[]. Moves the run to waiting_developer.',
    fields: {
      summary: { type: 'string', description: 'Structured escalation summary for the developer.' },
      options: { type: 'array', items: { type: 'string' }, description: 'Concrete options for the developer.' },
    },
  },
  iterative_report_iteration: {
    description: 'Report the result of an executor or consolidator iteration: summary (up to 5 lines), trade_offs, optional pros, cons, covered_index[], findings[] and checked_areas[].',
    fields: {
      summary: { type: 'string', description: 'Short result summary (up to 5 lines).' },
      trade_offs: { type: 'string', description: 'Compromises and risks of this iteration.' },
      pros: { type: 'string', description: 'Optional pluses of the result.' },
      cons: { type: 'string', description: 'Optional minuses or risks of the result.' },
      covered_index: { type: 'array', items: { type: 'string' }, description: 'Compact index of what was covered or found (no source code).' },
      findings: { type: 'array', items: findingSchema, description: 'Structured audit findings (report mode).' },
      checked_areas: { type: 'array', items: checkedAreaSchema, description: 'Areas checked with no problems found (report mode).' },
    },
  },
  iterative_request_help: {
    description: 'Ask the orchestrator for help when a problem or ambiguity arises during an executor iteration: question and optional context. Pauses the executor turn until the reply.',
    fields: {
      question: { type: 'string', description: 'Question for the orchestrator.' },
      context: { type: 'string', description: 'Optional context needed to answer.' },
    },
  },
  iterative_publish_report: {
    description: 'Publish the consolidated audit report from the consolidator iteration: executive_summary (Markdown, may include Mermaid), deduplicated findings[] and checked_areas[].',
    fields: {
      executive_summary: { type: 'string', description: 'Consolidated executive summary in Markdown.' },
      findings: { type: 'array', items: findingSchema, description: 'Deduplicated findings of the report.' },
      checked_areas: { type: 'array', items: checkedAreaSchema, description: 'Areas checked with no problems found.' },
    },
  },
};

function optionalStringArg(args: Record<string, unknown>, key: string): string | undefined {
  const value = args[key];
  if (value === undefined || value === null) return undefined;
  if (typeof value !== 'string') throw new DomainError(`Поле ${key} должно быть строкой`, 400);
  return value;
}

function requiredStringArg(args: Record<string, unknown>, key: string, message: string): string {
  const value = args[key];
  if (typeof value !== 'string' || !value.trim()) throw new DomainError(message, 400);
  return value.trim();
}

function stringArrayArg(value: unknown, key: string): string[] {
  if (!Array.isArray(value) || value.some(item => typeof item !== 'string')) {
    throw new DomainError(`Поле ${key} должно быть массивом строк`, 400);
  }
  return (value as string[]).map(item => item.trim()).filter(Boolean);
}

function objectArrayArg(value: unknown, key: string): Record<string, unknown>[] {
  if (!Array.isArray(value) || value.some(item => !item || typeof item !== 'object' || Array.isArray(item))) {
    throw new DomainError(`Поле ${key} должно быть массивом объектов`, 400);
  }
  return value as Record<string, unknown>[];
}

function checkCommandsArg(value: unknown): CheckCommandInput[] {
  if (!Array.isArray(value)) throw new DomainError('Поле check_commands должно быть массивом', 400);
  return value.map((item, index) => {
    if (typeof item === 'string') {
      if (!item.trim()) throw new DomainError(`Команда проверки #${index + 1} пустая`, 400);
      return item.trim();
    }
    if (!item || typeof item !== 'object' || Array.isArray(item)) {
      throw new DomainError(`Некорректная команда проверки #${index + 1}`, 400);
    }
    const raw = item as Record<string, unknown>;
    if (typeof raw.command !== 'string' || !raw.command.trim()) {
      throw new DomainError(`У команды проверки #${index + 1} отсутствует command`, 400);
    }
    return { ...raw, command: raw.command.trim() } as IterativeCheckCommand;
  });
}

function assertNotTerminal(run: IterativeRun): void {
  if (TERMINAL_STATUSES.includes(run.status)) {
    throw new DomainError('Итеративный прогон уже завершён', 409);
  }
}

function runForSession(session: AgentSession): { engine: ReturnType<typeof getIterativeEngine>; run: IterativeRun } {
  if (!session.task_id) throw new DomainError('Сессия не привязана к задаче', 409);
  const engine = getIterativeEngine();
  const run = engine.getRun(session.task_id);
  if (!run) throw new DomainError('Итеративный прогон для задачи не найден', 409);
  const metaRunId = typeof session.metadata?.iterative_run_id === 'string' ? session.metadata.iterative_run_id.trim() : '';
  if (metaRunId && metaRunId !== run.id) {
    throw new DomainError('Сессия не принадлежит активному итеративному прогону', 409);
  }
  if (session.role === 'iterative-orchestrator') {
    if (run.orchestratorSessionId && run.orchestratorSessionId !== session.id) {
      throw new DomainError('Сессия не является оркестратором итеративного прогона', 409);
    }
    return { engine, run };
  }
  if (session.role !== 'iterative-executor' && session.role !== 'iterative-consolidator') {
    throw new DomainError('Роль недоступна для итеративных инструментов', 409);
  }
  return { engine, run };
}

function executorIteration(run: IterativeRun, session: AgentSession): IterativeIteration {
  const metaId = typeof session.metadata?.iterative_iteration_id === 'string'
    ? session.metadata.iterative_iteration_id.trim()
    : '';
  const fromMeta = metaId ? run.iterations.find(iteration => iteration.id === metaId) : undefined;
  const fromSession = [...run.iterations]
    .filter(iteration => iteration.sessionId === session.id)
    .sort((a, b) => b.number - a.number)[0];
  const iteration = fromMeta ?? fromSession;
  if (!iteration) throw new DomainError('Сессия не принадлежит итерации итеративного прогона', 409);
  if (iteration.sessionId && iteration.sessionId !== session.id) {
    throw new DomainError('Сессия не является активным исполнителем итерации', 409);
  }
  return iteration;
}

function compactRun(run: IterativeRun) {
  return {
    runId: run.id,
    taskId: run.taskId,
    status: run.status,
    phase: run.phase,
    currentIteration: run.currentIteration,
    noProgressCount: run.noProgressCount,
    activeCheckpointSha: run.activeCheckpointSha ?? null,
    stopReason: run.stopReason ?? null,
  };
}

function compactState(run: IterativeRun) {
  return {
    runId: run.id,
    taskId: run.taskId,
    outputMode: run.outputMode,
    status: run.status,
    phase: run.phase,
    goal: run.goal,
    constraints: run.constraints,
    extractedConstraints: run.extractedConstraints ?? '',
    directions: run.directions,
    ledger: formatLedger(run),
    alternatives: run.iterations
      .filter(iteration => iteration.status === 'alternative' || !!iteration.altRef)
      .map(iteration => ({
        iterationId: iteration.id,
        number: iteration.number,
        focus: iteration.focus,
        effectSummary: iteration.effectSummary ?? '',
        tradeOffs: iteration.tradeOffs ?? '',
        pros: iteration.pros ?? '',
        cons: iteration.cons ?? '',
        decisionReason: iteration.decisionReason ?? '',
        altRef: iteration.altRef ?? null,
        resultSha: iteration.resultSha ?? null,
      })),
    limits: {
      maxIterations: run.maxIterations,
      iterationsUsed: run.iterations.length,
      maxFixAttempts: run.maxFixAttempts,
      maxNoProgress: run.maxNoProgress,
      noProgressCount: run.noProgressCount,
      pauseAfterRecon: run.pauseAfterRecon,
      pauseRequested: run.pauseRequested,
    },
    checkCommands: run.checkCommands,
    baselineChecks: run.baselineChecks ?? [],
    baseCommit: run.baseCommit ?? null,
    activeCheckpointSha: run.activeCheckpointSha ?? null,
    currentIteration: run.currentIteration,
    finalSummary: run.finalSummary ?? null,
    finalReviewSessionId: run.finalReviewSessionId ?? null,
    finalReviewSummary: run.finalReviewSummary ?? null,
    stopReason: run.stopReason ?? null,
    findings: run.findings,
    checkedAreas: run.checkedAreas,
  };
}

async function handle(name: keyof typeof definitions, session: AgentSession, args: Record<string, unknown>) {
  const { engine, run } = runForSession(session);

  if (name === 'iterative_get_state') {
    return compactState(run);
  }

  if (name === 'iterative_save_recon') {
    assertNotTerminal(run);
    if (run.status !== 'running' || run.phase !== 'reconnaissance') {
      throw new DomainError('Сохранение разведки доступно только в фазе разведки активного прогона', 409);
    }
    if (!Array.isArray(args.directions)) throw new DomainError('Список направлений должен быть массивом', 400);
    const extractedConstraints = optionalStringArg(args, 'extracted_constraints');
    const checkCommands = args.check_commands === undefined ? undefined : checkCommandsArg(args.check_commands);
    const updated = await engine.submitRecon(run.id, {
      directions: args.directions as Parameters<typeof engine.submitRecon>[1]['directions'],
      ...(extractedConstraints !== undefined ? { extractedConstraints } : {}),
      ...(checkCommands !== undefined ? { checkCommands } : {}),
    });
    return compactRun(updated);
  }

  if (name === 'iterative_dispatch_iteration') {
    assertNotTerminal(run);
    if (run.phase !== 'planning' || run.status !== 'running') {
      throw new DomainError('Диспетчеризация итерации доступна только в фазе планирования', 409);
    }
    const kind = args.kind;
    if (kind !== undefined && !(ITERATION_KINDS as readonly unknown[]).includes(kind)) {
      throw new DomainError('Некорректный вид итерации', 400);
    }
    const focus = requiredStringArg(args, 'focus', 'Не указан фокус итерации');
    const lens = optionalStringArg(args, 'lens');
    const directionId = optionalStringArg(args, 'direction_id');
    const strategy = args.strategy;
    if (strategy !== undefined && !(STRATEGIES as readonly unknown[]).includes(strategy)) {
      throw new DomainError('Некорректная стратегия итерации', 400);
    }
    let baseIterationNumber: number | undefined;
    if (args.base_iteration_number !== undefined && args.base_iteration_number !== null) {
      if (typeof args.base_iteration_number !== 'number' || !Number.isInteger(args.base_iteration_number) || args.base_iteration_number < 1) {
        throw new DomainError('Некорректный номер базовой итерации', 400);
      }
      baseIterationNumber = args.base_iteration_number;
    }
    const negativeConstraints = args.negative_constraints === undefined
      ? undefined
      : stringArrayArg(args.negative_constraints, 'negative_constraints');
    const updated = await engine.dispatchIteration(run.id, {
      ...(kind !== undefined ? { kind: kind as IterativeIteration['kind'] } : {}),
      focus,
      ...(lens !== undefined && lens.trim() ? { lens: lens.trim() } : {}),
      ...(directionId !== undefined && directionId.trim() ? { directionId: directionId.trim() } : {}),
      ...(strategy !== undefined ? { strategy: strategy as IterativeRun['iterations'][number]['strategy'] } : {}),
      ...(baseIterationNumber !== undefined ? { baseIterationNumber } : {}),
      ...(negativeConstraints !== undefined ? { negativeConstraints } : {}),
    });
    const iteration = [...updated.iterations].sort((a, b) => b.number - a.number)[0];
    return {
      ...compactRun(updated),
      iterationId: iteration?.id ?? null,
      iterationNumber: iteration?.number ?? null,
    };
  }

  if (name === 'iterative_record_decision') {
    assertNotTerminal(run);
    if (run.phase !== 'deciding') {
      throw new DomainError('Решение по итерации доступно только в фазе deciding', 409);
    }
    const iterationId = requiredStringArg(args, 'iteration_id', 'Не указан идентификатор итерации');
    const decision = args.decision;
    if (!(DECISIONS as readonly unknown[]).includes(decision)) {
      throw new DomainError('Некорректное решение по итерации', 400);
    }
    const reason = requiredStringArg(args, 'reason', 'Не указана причина решения');
    const directionStatus = args.direction_status;
    if (directionStatus !== undefined && !(DIRECTION_STATUSES as readonly unknown[]).includes(directionStatus)) {
      throw new DomainError('Некорректный статус направления', 400);
    }
    const tradeOffs = optionalStringArg(args, 'trade_offs');
    const pros = optionalStringArg(args, 'pros');
    const cons = optionalStringArg(args, 'cons');
    const updated = await engine.recordDecision(run.id, {
      iterationId,
      decision: decision as IterativeDecision,
      reason,
      ...(directionStatus !== undefined ? { directionStatus: directionStatus as IterativeRun['directions'][number]['status'] } : {}),
      ...(tradeOffs !== undefined ? { tradeOffs } : {}),
      ...(pros !== undefined ? { pros } : {}),
      ...(cons !== undefined ? { cons } : {}),
    });
    const iteration = updated.iterations.find(item => item.id === iterationId);
    return {
      ...compactRun(updated),
      iterationId,
      iterationStatus: iteration?.status ?? null,
      altRef: iteration?.altRef ?? null,
    };
  }

  if (name === 'iterative_finish_run') {
    const reason = requiredStringArg(args, 'reason', 'Не указана причина завершения');
    const finalSummary = requiredStringArg(args, 'final_summary', 'Не указано итоговое резюме');
    const updated = await engine.finishRun(run.id, { reason, finalSummary });
    return {
      ...compactRun(updated),
      finalSummary: updated.finalSummary ?? null,
      finalReviewSessionId: updated.finalReviewSessionId ?? null,
    };
  }

  if (name === 'iterative_reply_executor') {
    assertNotTerminal(run);
    const allowed = run.status === 'waiting_developer'
      || (run.status === 'running' && EXECUTING_PHASES.includes(run.phase));
    if (!allowed) {
      throw new DomainError('Ответ исполнителю доступен только в активной итерации или при ожидании разработчика', 409);
    }
    const iterationId = optionalStringArg(args, 'iteration_id');
    const message = requiredStringArg(args, 'message', 'Не указано сообщение исполнителю');
    const updated = await engine.replyExecutor(run.id, {
      ...(iterationId !== undefined && iterationId.trim() ? { iterationId: iterationId.trim() } : {}),
      message,
    });
    return compactRun(updated);
  }

  if (name === 'iterative_escalate_developer') {
    assertNotTerminal(run);
    if (run.status !== 'running' && run.status !== 'waiting_developer') {
      throw new DomainError('Эскалация разработчику доступна только при активном прогоне', 409);
    }
    const summary = requiredStringArg(args, 'summary', 'Не указано описание эскалации');
    const options = args.options === undefined ? undefined : stringArrayArg(args.options, 'options');
    const updated = await engine.escalateDeveloper(run.id, {
      summary,
      ...(options !== undefined ? { options } : {}),
    });
    return compactRun(updated);
  }

  if (name === 'iterative_report_iteration') {
    assertNotTerminal(run);
    const iteration = executorIteration(run, session);
    const summary = requiredStringArg(args, 'summary', 'Не указано резюме итерации');
    const tradeOffs = optionalStringArg(args, 'trade_offs');
    const pros = optionalStringArg(args, 'pros');
    const cons = optionalStringArg(args, 'cons');
    let coveredIndex: string[] | undefined;
    if (args.covered_index !== undefined) coveredIndex = stringArrayArg(args.covered_index, 'covered_index');
    let findings: IterativeFinding[] | undefined;
    if (args.findings !== undefined) findings = objectArrayArg(args.findings, 'findings') as unknown as IterativeFinding[];
    let checkedAreas: IterativeCheckedArea[] | undefined;
    if (args.checked_areas !== undefined) {
      checkedAreas = objectArrayArg(args.checked_areas, 'checked_areas') as unknown as IterativeCheckedArea[];
    }
    const updated = await engine.reportIteration(run.id, iteration.id, {
      summary,
      ...(tradeOffs !== undefined ? { tradeOffs } : {}),
      ...(pros !== undefined ? { pros } : {}),
      ...(cons !== undefined ? { cons } : {}),
      ...(coveredIndex !== undefined ? { coveredIndex } : {}),
      ...(findings !== undefined ? { findings } : {}),
      ...(checkedAreas !== undefined ? { checkedAreas } : {}),
    });
    const fresh = updated.iterations.find(item => item.id === iteration.id) ?? iteration;
    return {
      ...compactRun(updated),
      iterationId: iteration.id,
      iterationStatus: fresh.status,
    };
  }

  if (name === 'iterative_request_help') {
    assertNotTerminal(run);
    const iteration = executorIteration(run, session);
    const question = requiredStringArg(args, 'question', 'Не указан вопрос исполнителя');
    const context = optionalStringArg(args, 'context');
    const updated = await engine.requestHelp(run.id, {
      iterationId: iteration.id,
      question,
      ...(context !== undefined ? { context } : {}),
    });
    return {
      ...compactRun(updated),
      iterationId: iteration.id,
    };
  }

  if (name === 'iterative_publish_report') {
    assertNotTerminal(run);
    const summary = requiredStringArg(args, 'executive_summary', 'Не указано резюме отчёта');
    let findings: IterativeFinding[] | undefined;
    if (args.findings !== undefined) findings = objectArrayArg(args.findings, 'findings') as unknown as IterativeFinding[];
    let checkedAreas: IterativeCheckedArea[] | undefined;
    if (args.checked_areas !== undefined) {
      checkedAreas = objectArrayArg(args.checked_areas, 'checked_areas') as unknown as IterativeCheckedArea[];
    }
    const updated = await engine.publishReport(run.id, {
      summary,
      ...(findings !== undefined ? { findings } : {}),
      ...(checkedAreas !== undefined ? { checkedAreas } : {}),
    });
    return {
      ...compactRun(updated),
      finalSummary: updated.finalSummary ?? null,
    };
  }

  throw new DomainError('Неизвестный итеративный инструмент', 400);
}

export const tools = defineTools(definitions, {
  iterative_get_state: { roles: { 'iterative-orchestrator': 0 }, required: [], validateStrings: [] },
  iterative_save_recon: { roles: { 'iterative-orchestrator': 1 }, required: ['directions'], validateStrings: [] },
  iterative_dispatch_iteration: { roles: { 'iterative-orchestrator': 2 }, required: ['focus'], validateStrings: ['focus'] },
  iterative_record_decision: {
    roles: { 'iterative-orchestrator': 3 },
    required: ['iteration_id', 'decision', 'reason'],
    validateStrings: ['iteration_id', 'decision', 'reason'],
  },
  iterative_finish_run: {
    roles: { 'iterative-orchestrator': 4 },
    required: ['reason', 'final_summary'],
    validateStrings: ['reason', 'final_summary'],
  },
  iterative_reply_executor: { roles: { 'iterative-orchestrator': 5 }, required: ['message'], validateStrings: ['message'] },
  iterative_escalate_developer: { roles: { 'iterative-orchestrator': 6 }, required: ['summary'], validateStrings: ['summary'] },
  iterative_report_iteration: { roles: { 'iterative-executor': 0, 'iterative-consolidator': 0 }, required: ['summary'], validateStrings: ['summary'] },
  iterative_request_help: { roles: { 'iterative-executor': 1 }, required: ['question'], validateStrings: ['question'] },
  iterative_publish_report: { roles: { 'iterative-consolidator': 1 }, required: ['executive_summary'], validateStrings: ['executive_summary'] },
}, handle);
