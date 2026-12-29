export type FeedbackScope = 'project' | 'group';
export type FeedbackStage = 'architecture' | 'planning' | 'implementation' | 'review' | 'qa';
export type FeedbackSource = 'developer' | 'agent_reviewer' | 'gitlab';
export type FeedbackSeverity = 'blocker' | 'major' | 'minor';
export type FeedbackRunKind = 'extract' | 'analyze' | 'extract_and_analyze';
export type FeedbackRunStatus = 'running' | 'completed' | 'failed' | 'cancelled';
export type FeedbackEffectStatus = 'improved' | 'low_data' | 'no_effect' | 'regression';

export interface FeedbackAgentSelection {
    agent_id: string;
    model?: string;
    effort?: string;
}

export interface FeedbackSettings {
    capture_enabled: boolean;
    extractor_agent?: FeedbackAgentSelection | null;
    analyzer_agent?: FeedbackAgentSelection | null;
    min_sample_tasks: number;
    raw_buffer_days: number;
}

export interface FeedbackSettingsState {
    own: Partial<FeedbackSettings>;
    values: FeedbackSettings;
    sources: Record<keyof FeedbackSettings, 'own' | 'group' | 'global' | 'default'>;
}

export interface CyclePassportEntry {
    id: string;
    source: 'proposal' | 'manual';
    proposal_id?: string | null;
    target_kind: 'instruction' | 'skill' | 'external';
    target_ref: string;
    summary: string;
    target_categories: string[];
    created_at: string;
}

export interface CycleRecommendation {
    id: string;
    kind: 'linter' | 'ci' | 'process' | 'tooling';
    title: string;
    detail: string;
    categories: string[];
    created_at: string;
}

export interface CycleMetricsSummary {
    tasks_count: number;
    remarks_total: number;
    remarks_per_task: number;
    critical_count: number;
    critical_share: number;
    by_stage: Record<FeedbackStage, number>;
    gitlab_count: number;
    by_category: Record<string, { count: number; task_count: number }>;
    models_used: string[];
}

export interface FeedbackCycle {
    id: string;
    scope: FeedbackScope;
    scope_id: string;
    cycle_number: number;
    status: 'active' | 'closed';
    started_at: string;
    closed_at: string | null;
    passport: CyclePassportEntry[];
    recommendations: CycleRecommendation[];
    summary: CycleMetricsSummary | null;
}

export interface FeedbackCard {
    id: string;
    project_id: string;
    group_id: string | null;
    task_id: string | null;
    stage: FeedbackStage;
    source: FeedbackSource;
    agent_id: string;
    model: string;
    category: string;
    severity: FeedbackSeverity;
    what_wrong: string;
    expected: string;
    project_cycle_id: string;
    group_cycle_id: string | null;
    created_at: string;
}

export interface FeedbackRun {
    id: string;
    scope: FeedbackScope;
    scope_id: string;
    cycle_id: string;
    kind: FeedbackRunKind;
    status: FeedbackRunStatus;
    extract_session_id: string | null;
    analyze_session_id: string | null;
    raw_processed: number;
    cards_created: number;
    noise_filtered: number;
    error: string;
    created_at: string;
    finished_at: string | null;
}

export interface PassportEffectRow {
    entry: CyclePassportEntry;
    before_rate: number;
    after_rate: number;
    before_count: number;
    after_count: number;
    status: FeedbackEffectStatus;
}

export interface CategoryRegressionRow {
    category: string;
    before_per_task: number;
    after_per_task: number;
    before_count: number;
    after_count: number;
}

export interface FeedbackComparison {
    baseline_cycle_id: string;
    baseline_cycle_number: number;
    sample_status: 'sufficient' | 'low_data';
    min_sample_tasks: number;
    model_changed: boolean;
    models_before: string[];
    models_after: string[];
    before: CycleMetricsSummary;
    after: CycleMetricsSummary;
    passport_effects: PassportEffectRow[];
    regressions: CategoryRegressionRow[];
}

export interface FeedbackDashboard {
    scope: FeedbackScope;
    scope_id: string;
    active_cycle: FeedbackCycle;
    active_metrics: CycleMetricsSummary;
    unprocessed_raw_count: number;
    comparison: FeedbackComparison | null;
    comparable_cycles: Pick<FeedbackCycle, 'id' | 'cycle_number' | 'started_at' | 'closed_at'>[];
    history: FeedbackCycle[];
    latest_run: FeedbackRun | null;
}

// HTTP endpoint map: full mounted paths, including the /api prefix.
import type { Endpoint } from "./endpoint";

export interface FeedbackEndpoints {
    /** Сводка главного экрана: активный цикл, счётчики, детерминированное Было→Стало и мини-история. */
    "GET /api/feedback/dashboard": Endpoint<"GET /api/feedback/dashboard", never, FeedbackDashboard, { scope: FeedbackScope; scopeId: string; baselineCycleId?: string }, "json", never>;
    /** Список карточек замечаний выбранного цикла (с опциональными фильтрами). */
    "GET /api/feedback/cards": Endpoint<"GET /api/feedback/cards", never, FeedbackCard[], { scope: FeedbackScope; scopeId: string; cycleId?: string; category?: string; stage?: FeedbackStage }, "json", never>;
    /** Запуск «Разобрать», «Проанализировать» или «Разобрать и проанализировать». 409 при активном запуске в той же области. */
    "POST /api/feedback/runs": Endpoint<"POST /api/feedback/runs", {
        scope: FeedbackScope;
        scopeId: string;
        kind: FeedbackRunKind;
        extractor?: FeedbackAgentSelection;
        analyzer?: FeedbackAgentSelection;
    }, FeedbackRun, Record<string, never>, "json", never>;
    /** История запусков разбора и анализа (для открытия журнала/чата). */
    "GET /api/feedback/runs": Endpoint<"GET /api/feedback/runs", never, FeedbackRun[], { scope: FeedbackScope; scopeId: string; cycleId?: string }, "json", never>;
    /** Отмена активного запуска разбора/анализа. */
    "POST /api/feedback/runs/:runId/cancel": Endpoint<"POST /api/feedback/runs/:runId/cancel", never, FeedbackRun, Record<string, never>, "json", never>;
    /** Обновление черновика паспорта активного цикла (добавление/редактирование ручных правок). */
    "PUT /api/feedback/cycles/:cycleId/passport": Endpoint<"PUT /api/feedback/cycles/:cycleId/passport", { passport: Omit<CyclePassportEntry, 'id' | 'created_at'>[] }, FeedbackCycle, Record<string, never>, "json", never>;
    /** Ручное закрытие текущего цикла с фиксацией паспорта и открытием следующего цикла. 409 если цикл уже закрыт или идёт разбор. */
    "POST /api/feedback/cycles/:cycleId/close": Endpoint<"POST /api/feedback/cycles/:cycleId/close", { passport?: Omit<CyclePassportEntry, 'id' | 'created_at'>[] }, { closed_cycle: FeedbackCycle; next_cycle: FeedbackCycle }, Record<string, never>, "json", never>;
    /** Чтение эффективных настроек контура обратной связи (global / group / project). */
    "GET /api/feedback/settings": Endpoint<"GET /api/feedback/settings", never, FeedbackSettingsState, { scope: 'global' | FeedbackScope; scopeId?: string }, "json", never>;
    /** Сохранение собственных настроек уровня и явный сброс переопределений через reset. */
    "PUT /api/feedback/settings": Endpoint<"PUT /api/feedback/settings", {
        scope: 'global' | FeedbackScope;
        scopeId?: string;
        settings?: Partial<FeedbackSettings>;
        reset?: (keyof FeedbackSettings)[];
    }, FeedbackSettingsState, Record<string, never>, "json", never>;
}
