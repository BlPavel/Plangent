import type { Endpoint } from './endpoint';
import type { Task } from './tasks';

export type IterativeOutputMode = 'code' | 'report';

export type IterativeRunStatus =
    | 'idle'
    | 'running'
    | 'paused'
    | 'waiting_developer'
    | 'finished'
    | 'stopped'
    | 'failed';

export type IterativePhase =
    | 'reconnaissance'
    | 'paused_recon'
    | 'planning'
    | 'executing'
    | 'checking'
    | 'repairing'
    | 'deciding'
    | 'consolidating'
    | 'reviewing'
    | 'done';

export type IterativeDirectionStatus = 'pending' | 'in_progress' | 'done' | 'dead_end';
export type IterativeStrategy = 'stacking' | 'branching' | 'synthesis';

export type IterativeIterationStatus =
    | 'running'
    | 'checking'
    | 'repairing'
    | 'deciding'
    | 'accepted'
    | 'alternative'
    | 'reverted'
    | 'failed';

export interface IterativeCheckCommand {
    id: string;
    label: string;
    command: string;
    kind: 'test' | 'benchmark' | 'lint' | 'typecheck' | 'custom';
    heavy: boolean;
    source: 'developer' | 'project' | 'orchestrator';
}

export interface IterativeCheckResult {
    commandId: string;
    label: string;
    exitCode: number | null;
    passed: boolean;
    durationMs: number;
    summary: string;
    logId?: string;
    metrics?: Record<string, number>;
    metricDirection?: 'higher_is_better' | 'lower_is_better';
}

export interface IterativeDirection {
    id: string;
    title: string;
    scope: string;
    lens?: string;
    status: IterativeDirectionStatus;
    notes?: string;
    position: number;
}

export interface IterativeIteration {
    id: string;
    number: number;
    kind: 'execute' | 'consolidate';
    directionId?: string | null;
    focus: string;
    lens?: string;
    strategy: IterativeStrategy;
    baseSha?: string | null;
    resultSha?: string | null;
    /** Внутренняя Git-ссылка для жизнеспособной альтернативы (refs/plangent/iterative/...). */
    altRef?: string | null;
    sessionId?: string | null;
    status: IterativeIterationStatus;
    fixAttempts: number;
    summary?: string;
    tradeOffs?: string;
    effectSummary?: string;
    effectImproved?: boolean;
    pros?: string;
    cons?: string;
    coveredIndex?: string[];
    checks: IterativeCheckResult[];
    /** Предупреждения детерминированного Уровня 1 (sanity-check по diff: skip/удаление тестов, правка бенчмарка). */
    sanityWarnings?: string[];
    decisionReason?: string;
    createdAt: string;
    finishedAt?: string | null;
}

export interface IterativeFindingLocation {
    file: string;
    startLine?: number;
    endLine?: number;
}

export type FindingSeverity = 'critical' | 'high' | 'medium' | 'low' | 'info';

export interface IterativeFinding {
    id: string;
    iterationId?: string | null;
    title: string;
    category: string;
    severity: FindingSeverity;
    locations: IterativeFindingLocation[];
    description: string;
    recommendation: string;
    status: 'open' | 'converted' | 'dismissed';
    linkedTaskIds: string[];
    createdAt: string;
}

export interface IterativeCheckedArea {
    id: string;
    area: string;
    note: string;
}

export interface IterativeRun {
    id: string;
    taskId: string;
    projectId: string;
    goal: string;
    outputMode: IterativeOutputMode;
    constraints: string;
    extractedConstraints?: string;
    checkCommands: IterativeCheckCommand[];
    baselineChecks?: IterativeCheckResult[];
    maxIterations: number;
    maxFixAttempts: number;
    maxNoProgress: number;
    pauseAfterRecon: boolean;
    status: IterativeRunStatus;
    phase: IterativePhase;
    currentIteration: number;
    noProgressCount: number;
    pauseRequested: boolean;
    orchestratorSessionId?: string | null;
    baseCommit?: string | null;
    activeCheckpointSha?: string | null;
    finalSummary?: string | null;
    stopReason?: string | null;
    finalReviewSessionId?: string | null;
    finalReviewSummary?: string | null;
    directions: IterativeDirection[];
    iterations: IterativeIteration[];
    findings: IterativeFinding[];
    checkedAreas: IterativeCheckedArea[];
    createdAt: string;
    updatedAt: string;
}

export interface IterativeTaskInput {
    title?: string;
    external_key?: string;
    goal: string;
    max_iterations: number;
    output_mode?: IterativeOutputMode;
    constraints?: string;
    check_commands?: string[];
    max_fix_attempts?: number;
    max_no_progress?: number;
    pause_after_recon?: boolean;
    /** Для output_mode='code': ветка/место работы; для 'report': только base_branch (опционально). */
    place?: 'new' | 'existing';
    base_branch?: string;
    branch_name?: string;
    branch?: string;
    auto_start?: boolean;
}

export interface CreateTasksFromFindingsBody {
    findingIds: string[];
    targetKind: 'task' | 'errand' | 'iterative';
    title?: string;
    /** Опциональные параметры ветки/запуска для создаваемой задачи. */
    base_branch?: string;
}

export interface ExportIterativeReportBody {
    findingIds?: string[];
    /** Целевой путь на диске (например, в docs/ проекта или выбранная папка). */
    targetPath?: string;
}

export interface IterativeEndpoints {
    /** Создание итеративной задачи (и опциональный немедленный старт Фазы 0). */
    'POST /api/projects/:projectId/iterative-tasks': Endpoint<
        'POST /api/projects/:projectId/iterative-tasks',
        IterativeTaskInput,
        { task: Task; run: IterativeRun },
        Record<string, never>,
        'json',
        never
    >;
    'GET /api/projects/:projectId/tasks/:taskId/iterative': Endpoint<
        'GET /api/projects/:projectId/tasks/:taskId/iterative',
        never,
        IterativeRun,
        Record<string, never>,
        'json',
        never
    >;
    'POST /api/projects/:projectId/tasks/:taskId/iterative/start': Endpoint<
        'POST /api/projects/:projectId/tasks/:taskId/iterative/start',
        never,
        IterativeRun,
        Record<string, never>,
        'json',
        never
    >;
    /** Мягкая пауза: текущая итерация завершается, затем прогон переходит в paused. */
    'POST /api/projects/:projectId/tasks/:taskId/iterative/pause': Endpoint<
        'POST /api/projects/:projectId/tasks/:taskId/iterative/pause',
        never,
        IterativeRun,
        Record<string, never>,
        'json',
        never
    >;
    'POST /api/projects/:projectId/tasks/:taskId/iterative/resume': Endpoint<
        'POST /api/projects/:projectId/tasks/:taskId/iterative/resume',
        never,
        IterativeRun,
        Record<string, never>,
        'json',
        never
    >;
    /** Остановка цикла и переход к финализации (или немедленная остановка). */
    'POST /api/projects/:projectId/tasks/:taskId/iterative/stop': Endpoint<
        'POST /api/projects/:projectId/tasks/:taskId/iterative/stop',
        { finalize?: boolean },
        IterativeRun,
        Record<string, never>,
        'json',
        never
    >;
    /** Получить или создать единый чат Оркестратора для текущего прогона. */
    'POST /api/projects/:projectId/tasks/:taskId/iterative/orchestrator-chat': Endpoint<
        'POST /api/projects/:projectId/tasks/:taskId/iterative/orchestrator-chat',
        never,
        { sessionId: string },
        Record<string, never>,
        'json',
        never
    >;
    /** Просмотр diff между baseCommit и снапшотом жизнеспособной альтернативы. */
    'GET /api/projects/:projectId/tasks/:taskId/iterative/alternatives/:iterationId/diff': Endpoint<
        'GET /api/projects/:projectId/tasks/:taskId/iterative/alternatives/:iterationId/diff',
        never,
        { files: { path: string; additions: number; deletions: number; patch: string }[] },
        Record<string, never>,
        'json',
        never
    >;
    /** Переключение рабочей ветки на сохранённый снапшот альтернативы (409 при грязном worktree или активном прогоне). */
    'POST /api/projects/:projectId/tasks/:taskId/iterative/alternatives/:iterationId/switch': Endpoint<
        'POST /api/projects/:projectId/tasks/:taskId/iterative/alternatives/:iterationId/switch',
        never,
        IterativeRun,
        Record<string, never>,
        'json',
        never
    >;
    /** Создание задачи Plangent (task / errand / iterative) из выбранных находок отчёта. */
    'POST /api/projects/:projectId/tasks/:taskId/iterative/report/create-task': Endpoint<
        'POST /api/projects/:projectId/tasks/:taskId/iterative/report/create-task',
        CreateTasksFromFindingsBody,
        { task: Task; run: IterativeRun },
        Record<string, never>,
        'json',
        never
    >;
    /** Экспорт полного отчёта или выбранных находок в Markdown (текст для буфера или запись на диск). */
    'POST /api/projects/:projectId/tasks/:taskId/iterative/report/export': Endpoint<
        'POST /api/projects/:projectId/tasks/:taskId/iterative/report/export',
        ExportIterativeReportBody,
        { markdown: string; savedPath?: string },
        Record<string, never>,
        'json',
        never
    >;
}
