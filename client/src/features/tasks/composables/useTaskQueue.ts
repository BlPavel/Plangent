import { computed, ref, type InjectionKey, type Ref } from 'vue'
import { tasksEndpoints } from '../api'
import { useAppStore } from '@core/stores/app'
import type { OrchestratorQueueSession, OrchestratorPUTQueueBody, PlanStep, QueueOrchestratorConfig, QueueStage, TaskDeviation, TaskQueue } from '@contracts'
import type { MenuItem } from '@shared/ui/AppMenu.vue'
import { isReviewStage } from '../utils/queue-status'

export type NewQueueSession = Pick<OrchestratorQueueSession, 'projectId' | 'kind' | 'skillId' | 'points' | 'agentId' | 'queueMode' | 'permissionPolicy' | 'model' | 'reasoningEffort'>
/** Where to put sessions: a new stage at the end, or an existing stage (runs in parallel with it). */
export type StageTarget = 'new' | string
export type SessionAction = 'complete' | 'execute' | 'skip' | 'restart'

const clone = (stages: QueueStage[]): QueueStage[] => stages.map(st => ({ ...st, sessions: st.sessions.map(s => ({ ...s })) }))
const newStage = (sessions: OrchestratorQueueSession[]): QueueStage => ({ id: crypto.randomUUID(), pauseAfter: false, sessions })
/** The closing review always runs last: a stage holding only a waiting review sinks to the end. */
const pinReview = (stages: QueueStage[]) => [...stages.filter(st => !isReviewStage(st)), ...stages.filter(isReviewStage)]
const draftSession = (s: NewQueueSession): OrchestratorQueueSession => ({ ...s, id: crypto.randomUUID(), status: 'queued' })

/**
 * The task's execution queue as the server keeps it. While the queue runs it is frozen;
 * every edit (only allowed when not running) sends the whole stage layout back.
 */
export function useTaskQueue(projectId: Ref<string | undefined>, taskId: Ref<string | undefined>) {
  const app = useAppStore()
  const queue = ref<TaskQueue | null>(null)
  const deviations = ref<TaskDeviation[]>([])
  /** New deviations reported by the last `queue_finished` event of this task. */
  const finishedDeviations = ref<number | null>(null)
  const params = () => ({ projectId: projectId.value!, taskId: taskId.value! })

  const stages = computed(() => queue.value?.stages ?? [])
  const sessions = computed(() => stages.value.flatMap(st => st.sessions))
  const history = computed(() => queue.value?.history ?? [])
  // Current and earlier runs: any of them can be opened to read its agent's chat.
  const allSessions = computed(() => [...sessions.value, ...history.value.flatMap(r => r.stages.flatMap(st => st.sessions))])
  const frozen = computed(() => queue.value?.status === 'running' || queue.value?.status === 'paused')
  const pending = computed(() => sessions.value.filter(s => s.status !== 'complete'))
  // Points taken by a session that has not finished yet (they cannot be queued twice).
  const assigned = computed(() => new Set(pending.value.flatMap(s => s.points ?? [])))

  async function load() {
    if (!projectId.value || !taskId.value) return
    const target = params()
    try { queue.value = await tasksEndpoints.getQueue({ params: target }) } catch (e) { app.toast(String(e), 'error') }
    if (typeof tasksEndpoints.deviations !== 'function') return
    try {
      const list = await tasksEndpoints.deviations({ params: target })
      if (target.taskId === taskId.value && target.projectId === projectId.value) deviations.value = list ?? []
    } catch (e) { app.toast(String(e), 'error') }
  }

  /** The last failed command, for dialogs that show it next to their own form. */
  const lastError = ref('')
  async function run<T>(job: () => Promise<T>): Promise<T | undefined> {
    lastError.value = ''
    try { return await job() } catch (e) { lastError.value = e instanceof Error ? e.message : String(e); app.toast(lastError.value, 'error'); await load() }
  }

  // Optimistic: the new layout shows at once, the server's answer replaces it.
  // Both layout edits and orchestrator settings save the whole queue, so they share one serial chain.
  let pendingSave: Promise<boolean> | null = null
  async function persist(target: ReturnType<typeof params>, body: OrchestratorPUTQueueBody) {
    const previous = pendingSave
    const save = async () => {
      await previous
      if (target.taskId !== taskId.value || target.projectId !== projectId.value) return false
      const saved = await run(() => tasksEndpoints.saveQueue({ params: target, body }))
      if (saved && pendingSave === request && target.taskId === taskId.value && target.projectId === projectId.value) queue.value = saved
      return !!saved
    }
    const request = save()
    pendingSave = request
    void request.finally(() => { if (pendingSave === request) pendingSave = null })
    return request
  }
  async function setStages(next: QueueStage[]) {
    if (!queue.value || frozen.value) return
    const target = params()
    const orchestrator = queue.value.orchestrator
    queue.value = { ...queue.value, stages: next }
    await persist(target, { stages: next, ...(orchestrator ? { orchestrator } : {}) })
  }

  function edit(change: (stages: QueueStage[]) => void) {
    const next = clone(stages.value)
    change(next)
    return setStages(pinReview(next.filter(st => st.sessions.length)))
  }

  function take(list: QueueStage[], sessionId: string) {
    for (const st of list) {
      const i = st.sessions.findIndex(s => s.id === sessionId)
      if (i >= 0) return st.sessions.splice(i, 1)[0]
    }
  }

  const addSessions = (added: NewQueueSession[], target: StageTarget) => edit(list => {
    const drafts = added.map(draftSession)
    const stage = target !== 'new' && list.find(st => st.id === target)
    if (stage) stage.sessions.push(...drafts)
    else list.push(newStage(drafts))
  })

  /**
   * Lay the plan out as stages: every step is its own stage (a fresh agent each, in plan order),
   * and neighbouring steps with the same @parallel:<group> mark share one stage and run together.
   */
  const addFromPlan = (steps: PlanStep[], settings: Omit<NewQueueSession, 'points' | 'projectId'>, projectIdForStep?: (step: PlanStep) => string | undefined) => edit(list => {
    let group: { name: string; stage: QueueStage } | null = null
    for (const step of steps) {
      if (!step.id) continue
      const projectId = projectIdForStep?.(step)
      if (projectIdForStep && !projectId) { group = null; continue }
      const session = draftSession({ ...settings, ...(projectId ? { projectId } : {}), points: [step.id] })
      if (step.parallelGroup && group?.name === step.parallelGroup) { group.stage.sessions.push(session); continue }
      const stage = newStage([session])
      list.push(stage)
      group = step.parallelGroup ? { name: step.parallelGroup, stage } : null
    }
  })

  const removeSession = (id: string) => edit(list => { take(list, id) })
  const removeStage = (id: string) => edit(list => { list.splice(list.findIndex(st => st.id === id), 1) })
  const updateSession = (id: string, patch: Partial<OrchestratorQueueSession>) => edit(list => {
    const s = list.flatMap(st => st.sessions).find(x => x.id === id)
    if (s) Object.assign(s, patch)
  })
  const updateStage = (id: string, patch: Partial<Pick<QueueStage, 'pauseAfter' | 'reviewAutoFix'>>) => edit(list => {
    const st = list.find(x => x.id === id)
    if (st) Object.assign(st, patch)
  })
  /** Move a session into a stage (parallel with it) or into a new stage inserted at `index`. */
  const moveSession = (id: string, to: { stageId: string } | { index: number }) => edit(list => {
    const s = take(list, id)
    if (!s) return
    if ('stageId' in to) {
      const stage = list.find(st => st.id === to.stageId)
      if (stage) { stage.sessions.push(s); return }
    }
    // Emptied stages are still in the list here, so `index` refers to the layout the developer saw.
    list.splice('index' in to ? to.index : list.length, 0, newStage([s]))
  })
  /** Run a whole stage in parallel with another one (it joins the target's place in the order). */
  const mergeStages = (sourceId: string, targetId: string) => edit(list => {
    const source = list.find(st => st.id === sourceId)
    const target = list.find(st => st.id === targetId)
    if (!source || !target || source === target) return
    target.sessions.push(...source.sessions)
    target.pauseAfter ||= source.pauseAfter
    source.sessions = []
  })
  /** Take a session out of its parallel stage into its own stage right after it. */
  const splitSession = (id: string) => edit(list => {
    const i = list.findIndex(st => st.sessions.some(s => s.id === id))
    if (i < 0 || list[i].sessions.length < 2) return
    list.splice(i + 1, 0, newStage([take(list, id)!]))
  })
  const clearFinished = () => edit(list => {
    for (const st of list) st.sessions = st.sessions.filter(s => s.status !== 'complete')
  })
  const clearAll = () => setStages([])

  async function command(job: () => Promise<TaskQueue>) {
    const next = await run(job)
    if (next) queue.value = next
    return next
  }
  const start = async (options: import('@contracts').QueueStartBody = {}) => {
    const target = params()
    while (pendingSave) {
      const current = pendingSave
      if (!await current) return
      if (pendingSave === current) break
    }
    if (target.taskId !== taskId.value || target.projectId !== projectId.value) return
    finishedDeviations.value = null
    return command(() => tasksEndpoints.start({ params: target, body: options }))
  }
  const stop = () => command(() => tasksEndpoints.stop({ params: params() }))
  const pauseAfterStage = (on: boolean) => command(() => tasksEndpoints.pause({ params: params(), body: { on } }))
  const resume = () => command(() => tasksEndpoints.resume({ params: params() }))
  const clearHistory = () => command(() => tasksEndpoints.clearhistory({ params: params() }))
  const sessionAction = (id: string, action: SessionAction) => command(() => tasksEndpoints[action]({ params: { ...params(), sessionId: id } }))

  /** Save the queue's own orchestrator override together with the current stages. */
  async function setOrchestratorConfig(config: QueueOrchestratorConfig) {
    if (!queue.value || frozen.value) return
    const target = params()
    const stages = queue.value.stages
    queue.value = { ...queue.value, orchestrator: config }
    await persist(target, { stages, orchestrator: config })
  }

  const reorchestrate = (sessionId: string) => command(() => tasksEndpoints.orchestrate({ params: { ...params(), sessionId } }))

  async function acknowledgeDeviation(id: string) {
    const target = params()
    return run(async () => {
      const updated = await tasksEndpoints.acknowledgeDeviation({ params: { ...target, deviationId: id } })
      if (updated && target.taskId === taskId.value && target.projectId === projectId.value) {
        deviations.value = deviations.value.map(d => d.id === updated.id ? updated : d)
      }
      return updated
    })
  }

  async function acknowledgeStaleDeviations() {
    const target = params()
    const result = await run(() => tasksEndpoints.acknowledgeStaleDeviations({ params: target, body: {} }))
    if (result && target.taskId === taskId.value && target.projectId === projectId.value && typeof tasksEndpoints.deviations === 'function') {
      try {
        const list = await tasksEndpoints.deviations({ params: target })
        if (target.taskId === taskId.value && target.projectId === projectId.value) deviations.value = list ?? []
      } catch { /* the deviations_updated event will bring the fresh list */ }
    }
    return result
  }

  async function disputeDeviation(id: string, comment?: string) {
    const target = params()
    return run(async () => {
      const updated = await tasksEndpoints.disputeDeviation({ params: { ...target, deviationId: id }, body: comment?.trim() ? { comment: comment.trim() } : {} })
      if (updated && target.taskId === taskId.value && target.projectId === projectId.value) {
        deviations.value = deviations.value.map(d => d.id === updated.id ? updated : d)
      }
      return updated
    })
  }

  async function addDeviationMessage(id: string, text: string) {
    const target = params()
    return run(async () => {
      const updated = await tasksEndpoints.deviationMessage({ params: { ...target, deviationId: id }, body: { text } })
      if (updated && target.taskId === taskId.value && target.projectId === projectId.value) {
        deviations.value = deviations.value.map(d => d.id === updated.id ? updated : d)
      }
      return updated
    })
  }

  async function ensureOrchestratorChat() {
    const target = params()
    return run(() => tasksEndpoints.orchestratorChat({ params: target }))
  }

  function applyEvent(event: { type: string; taskId?: unknown; queue?: unknown; deviations?: unknown }) {
    if (event.taskId !== taskId.value) return
    if (event.type === 'queue_updated') queue.value = event.queue as TaskQueue
    else if (event.type === 'deviations_updated' && Array.isArray(event.deviations)) deviations.value = event.deviations as TaskDeviation[]
    else if (event.type === 'queue_finished' && typeof event.deviations === 'number') finishedDeviations.value = event.deviations
  }

  return {
    queue, stages, sessions, history, allSessions, frozen, assigned, deviations, finishedDeviations, lastError, load, applyEvent,
    addSessions, addFromPlan, removeSession, removeStage, updateSession, updateStage, moveSession, mergeStages, splitSession, clearFinished, clearAll,
    start, stop, pauseAfterStage, resume, clearHistory, sessionAction,
    setOrchestratorConfig, reorchestrate, acknowledgeDeviation, acknowledgeStaleDeviations,
    disputeDeviation, addDeviationMessage, ensureOrchestratorChat,
  }
}

export type TaskQueueController = ReturnType<typeof useTaskQueue>
export const TaskQueueKey: InjectionKey<TaskQueueController> = Symbol('task-queue')

/** Rare actions on a session that is being executed — kept out of sight in a "⋯" menu. */
export function liveSessionMenu(queue: TaskQueueController, s: OrchestratorQueueSession): MenuItem[] {
  return [
    ...(s.queueMode === 'review_first' && s.status !== 'running' ? [{ label: 'Приступить к выполнению', action: () => queue.sessionAction(s.id, 'execute') }] : []),
    { label: 'Считать выполненным', hint: 'Агент сделал работу, но не отчитался — отметить шаги и идти дальше', action: () => queue.sessionAction(s.id, 'complete') },
    { label: 'Начать заново', hint: 'Остановить агента и запустить шаг с чистым контекстом', action: () => queue.sessionAction(s.id, 'restart') },
    { separator: true },
    { label: 'Пропустить шаг', hint: 'Остановить агента; шаги останутся невыполненными, очередь пойдёт дальше', danger: true, action: () => queue.sessionAction(s.id, 'skip') },
  ]
}
