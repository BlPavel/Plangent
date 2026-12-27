import type { IterativeOutputMode, PreparationStage, StageSummary, Task, TaskKind, WorkEntry, WorkGroup, WorkState } from '@contracts'

export const workGroups: { id: WorkGroup; title: string }[] = [
  { id: 'attention', title: 'Нужно ваше действие' },
  { id: 'working', title: 'В работе' },
  { id: 'preparation', title: 'Подготовка' },
  { id: 'done', title: 'Готово' },
]

/** Stages of a work as tabs of its page: an errand skips the preparation (Анализ, Архитектура, QA, План). */
export function workStagesOf(task: Pick<Task, 'kind'>, outputMode?: IterativeOutputMode): { tab: string; label: string }[] {
  const tail = [{ tab: 'check', label: task.kind === 'iterative' && outputMode === 'report' ? 'Отчёт' : 'Проверка' }]
  if (task.kind === 'iterative') return [{ tab: 'exec', label: 'Выполнение' }, ...tail]
  return task.kind === 'errand'
    ? [{ tab: 'chat', label: 'Выполнение' }, ...tail]
    : [{ tab: 'analysis', label: 'Анализ' }, { tab: 'architecture', label: 'Архитектура' }, { tab: 'qa', label: 'QA' }, { tab: 'plan', label: 'План' }, { tab: 'exec', label: 'Выполнение' }, ...tail]
}
/** A draft can move the displayed stage ahead of the last completion mark. */
export function workStageIndex(task: Pick<Task, 'kind'>, state: WorkState | null, stages: StageSummary[] = [], drafts: PreparationStage[] = []): number {
  const stage = state?.stage ?? 'plan', offset = task.kind === 'task' ? 4 : 0
  if (stage === 'done') return workStagesOf(task).length
  if (stage === 'execution') return offset
  if (stage === 'check') return offset + 1
  const order = workStagesOf(task)
  const active = order.findIndex(({ tab }) => stages.some(stage => stage.stage === tab && stage.status === 'active'))
  const current = active >= 0 ? active : stages.length ? offset : 0
  const hasMarks = stages.some(stage => stage.status === 'ready' || stage.status === 'skipped')
  for (let i = offset - 1; i >= current; i--) {
    const summary = stages.find(stage => stage.stage === order[i].tab)
    if (summary?.status === 'ready' || summary?.status === 'skipped') continue
    if (drafts.some(stage => stage === order[i].tab) || (!hasMarks && summary?.has_material)) return i
  }
  return current
}

/** The task list follows the same preparation stage as its progress strip. */
export function workStatusText({ task, state, stages = [] }: WorkEntry, drafts: PreparationStage[] = []): string {
  if (task.kind !== 'task' || state.stage !== 'plan' || state.group !== 'preparation' || state.status !== 'draft') return state.text
  const current = workStagesOf(task)[workStageIndex(task, state, stages, drafts)]
  const active = stages.find(stage => stage.stage === current.tab)
  if (drafts.some(stage => stage === current.tab) || (active?.status === 'not_started' && active.has_material)) return `${current.label} в работе`
  switch (current.tab) {
    case 'exec': return 'Настройте выполнение'
    case 'architecture': return active?.has_material ? 'Завершите архитектуру' : 'Подготовьте архитектуру'
    case 'qa': return active?.has_material ? 'Завершите этап QA' : 'Подготовьте критерии QA'
    case 'plan': return active?.has_material ? 'Утвердите план' : 'Подготовьте план'
    default: return active?.has_material ? 'Завершите анализ' : 'Проведите анализ'
  }
}

/** Tone of the status icon in a list row. */
export function workTone(state: WorkState): 'danger' | 'warn' | 'progress' | 'done' | 'neutral' {
  if (state.status === 'failed') return 'danger'
  if (state.group === 'attention') return 'warn'
  if (state.group === 'working') return 'progress'
  if (state.group === 'done') return 'done'
  return 'neutral'
}

/** Where the main button of a row leads inside the work page. */
export function workTab(state: WorkState, kind: TaskKind): 'chat' | 'plan' | 'exec' | 'check' {
  switch (state.action) {
    case 'check': return 'check'
    case 'plan': return kind === 'iterative' ? 'exec' : 'plan'
    case 'queue': return 'exec'
    default:
      if (kind === 'errand') return 'chat'
      if (kind === 'iterative') return state.stage === 'check' || state.stage === 'done' ? 'check' : 'exec'
      return state.stage === 'check' ? 'check' : 'exec'
  }
}
