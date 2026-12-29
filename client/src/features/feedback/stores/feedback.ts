import { defineStore } from 'pinia'
import { onScopeDispose, ref } from 'vue'
import type {
  CyclePassportEntry,
  FeedbackAgentSelection,
  FeedbackCycle,
  FeedbackDashboard,
  FeedbackRun,
  FeedbackRunKind,
  FeedbackScope,
  FeedbackSettings,
  FeedbackSettingsState,
} from '@contracts'
import { feedbackEndpoints } from '../api'
import { onFeedbackEvent } from '../events'

export type FeedbackSettingsScope = 'global' | FeedbackScope
export type PassportEntryInput = Omit<CyclePassportEntry, 'id' | 'created_at'>

export interface StartFeedbackRunInput {
  scope: FeedbackScope
  scopeId: string
  kind: FeedbackRunKind
  extractor?: FeedbackAgentSelection
  analyzer?: FeedbackAgentSelection
}

export interface SaveFeedbackSettingsInput {
  scope: FeedbackSettingsScope
  scopeId?: string
  settings?: Partial<FeedbackSettings>
  reset?: (keyof FeedbackSettings)[]
}

export const feedbackKey = (scope: FeedbackScope, scopeId: string) => `${scope}:${scopeId}`
export const feedbackSettingsKey = (scope: FeedbackSettingsScope, scopeId?: string) =>
  scope === 'global' ? 'global' : `${scope}:${scopeId ?? ''}`

function messageOf(cause: unknown): string {
  return cause instanceof Error ? cause.message : String(cause)
}

export const useFeedbackStore = defineStore('feedback', () => {
  const dashboards = ref<Record<string, FeedbackDashboard>>({})
  const runs = ref<Record<string, FeedbackRun[]>>({})
  const settings = ref<Record<string, FeedbackSettingsState>>({})
  const dashboardLoading = ref<Record<string, boolean>>({})
  const runsLoading = ref<Record<string, boolean>>({})
  const settingsLoading = ref<Record<string, boolean>>({})
  const dashboardErrors = ref<Record<string, string>>({})
  const runsErrors = ref<Record<string, string>>({})
  const settingsErrors = ref<Record<string, string>>({})

  // Request counters protect each cached entry from late responses after switching
  // projects, baseline cycles or settings levels.
  const dashboardSequence = new Map<string, number>()
  const runsSequence = new Map<string, number>()
  const settingsSequence = new Map<string, number>()
  const dashboardBaseline = new Map<string, string | undefined>()
  const runsCycle = new Map<string, string | undefined>()

  function nextSequence(map: Map<string, number>, key: string): number {
    const sequence = (map.get(key) ?? 0) + 1
    map.set(key, sequence)
    return sequence
  }

  function patchDashboard(key: string, update: (current: FeedbackDashboard) => FeedbackDashboard) {
    const current = dashboards.value[key]
    if (!current) return
    dashboards.value = { ...dashboards.value, [key]: update(current) }
  }

  function applyRun(run: FeedbackRun, preferLatest = false) {
    const key = feedbackKey(run.scope, run.scope_id)
    const own = runs.value[key] ?? []
    const index = own.findIndex(item => item.id === run.id)
    const next = index >= 0 ? own.map(item => item.id === run.id ? run : item) : [run, ...own]
    const updates: Record<string, FeedbackRun[]> = { [key]: next }
    for (const [listKey, list] of Object.entries(runs.value)) {
      if (listKey !== key && list.some(item => item.id === run.id)) {
        updates[listKey] = list.map(item => item.id === run.id ? run : item)
      }
    }
    runs.value = { ...runs.value, ...updates }
    patchDashboard(key, current => {
      if (preferLatest || current.latest_run?.id === run.id) return { ...current, latest_run: run }
      return current
    })
  }

  async function loadDashboard(scope: FeedbackScope, scopeId: string, baselineCycleId?: string): Promise<FeedbackDashboard> {
    const key = feedbackKey(scope, scopeId)
    const sequence = nextSequence(dashboardSequence, key)
    dashboardBaseline.set(key, baselineCycleId)
    dashboardLoading.value = { ...dashboardLoading.value, [key]: true }
    try {
      const query: { scope: FeedbackScope; scopeId: string; baselineCycleId?: string } = { scope, scopeId }
      if (baselineCycleId) query.baselineCycleId = baselineCycleId
      const value = await feedbackEndpoints.getFeedbackDashboard({ params: {}, query })
      if (dashboardSequence.get(key) === sequence) {
        dashboards.value = { ...dashboards.value, [key]: value }
        const errors = { ...dashboardErrors.value }
        delete errors[key]
        dashboardErrors.value = errors
      }
      return value
    } catch (cause) {
      if (dashboardSequence.get(key) === sequence) {
        dashboardErrors.value = { ...dashboardErrors.value, [key]: messageOf(cause) }
      }
      throw cause
    } finally {
      if (dashboardSequence.get(key) === sequence) {
        dashboardLoading.value = { ...dashboardLoading.value, [key]: false }
      }
    }
  }

  async function loadRuns(scope: FeedbackScope, scopeId: string, cycleId?: string): Promise<FeedbackRun[]> {
    const key = feedbackKey(scope, scopeId)
    const sequence = nextSequence(runsSequence, key)
    runsCycle.set(key, cycleId)
    runsLoading.value = { ...runsLoading.value, [key]: true }
    try {
      const query: { scope: FeedbackScope; scopeId: string; cycleId?: string } = { scope, scopeId }
      if (cycleId) query.cycleId = cycleId
      const value = await feedbackEndpoints.getFeedbackRuns({ params: {}, query })
      if (runsSequence.get(key) === sequence) {
        runs.value = { ...runs.value, [key]: value }
        const errors = { ...runsErrors.value }
        delete errors[key]
        runsErrors.value = errors
      }
      return value
    } catch (cause) {
      if (runsSequence.get(key) === sequence) {
        runsErrors.value = { ...runsErrors.value, [key]: messageOf(cause) }
      }
      throw cause
    } finally {
      if (runsSequence.get(key) === sequence) {
        runsLoading.value = { ...runsLoading.value, [key]: false }
      }
    }
  }

  async function startRun(input: StartFeedbackRunInput): Promise<FeedbackRun> {
    const body: StartFeedbackRunInput = {
      scope: input.scope,
      scopeId: input.scopeId,
      kind: input.kind,
    }
    if (input.extractor !== undefined) body.extractor = input.extractor
    if (input.analyzer !== undefined) body.analyzer = input.analyzer
    const run = await feedbackEndpoints.postFeedbackRuns({ params: {}, body })
    applyRun(run, true)
    return run
  }

  async function cancelRun(runId: string): Promise<FeedbackRun>
  async function cancelRun(scope: FeedbackScope, scopeId: string, runId: string): Promise<FeedbackRun>
  async function cancelRun(first: string, second?: string, third?: string): Promise<FeedbackRun> {
    const runId = third ?? first
    const run = await feedbackEndpoints.postFeedbackRunsByRunIdCancel({ params: { runId } })
    if (third !== undefined) {
      const key = feedbackKey(first as FeedbackScope, second ?? '')
      const list = runs.value[key]
      if (list && !list.some(item => item.id === run.id)) {
        runs.value = { ...runs.value, [key]: [run, ...list] }
      }
    }
    applyRun(run)
    return run
  }

  async function updatePassport(cycleId: string, passport: PassportEntryInput[]): Promise<FeedbackCycle> {
    const cycle = await feedbackEndpoints.putFeedbackCyclesByCycleIdPassport({ params: { cycleId }, body: { passport } })
    const key = feedbackKey(cycle.scope, cycle.scope_id)
    patchDashboard(key, current => {
      if (current.active_cycle.id === cycle.id) return { ...current, active_cycle: cycle }
      return {
        ...current,
        history: current.history.map(item => item.id === cycle.id ? cycle : item),
      }
    })
    return cycle
  }

  async function closeCycle(cycleId: string, passport?: PassportEntryInput[]): Promise<{ closed_cycle: FeedbackCycle; next_cycle: FeedbackCycle }> {
    const body = passport === undefined ? {} : { passport }
    const result = await feedbackEndpoints.postFeedbackCyclesByCycleIdClose({ params: { cycleId }, body })
    const { closed_cycle: closed, next_cycle: next } = result
    const key = feedbackKey(closed.scope, closed.scope_id)
    patchDashboard(key, current => {
      const history = [next, closed, ...current.history.filter(item => item.id !== closed.id && item.id !== next.id)]
      const comparable = current.comparable_cycles.filter(item => item.id !== closed.id)
      const comparableCycle = closed.closed_at ? {
        id: closed.id,
        cycle_number: closed.cycle_number,
        started_at: closed.started_at,
        closed_at: closed.closed_at,
      } : null
      return {
        ...current,
        active_cycle: next,
        active_metrics: {
          tasks_count: 0,
          remarks_total: 0,
          remarks_per_task: 0,
          critical_count: 0,
          critical_share: 0,
          by_stage: { architecture: 0, planning: 0, implementation: 0, review: 0, qa: 0 },
          gitlab_count: 0,
          by_category: {},
          models_used: [],
        },
        comparison: null,
        comparable_cycles: comparableCycle ? [comparableCycle, ...comparable] : comparable,
        history,
      }
    })
    return result
  }

  async function loadSettings(scope: FeedbackSettingsScope, scopeId?: string): Promise<FeedbackSettingsState>
  async function loadSettings(input: { scope: FeedbackSettingsScope; scopeId?: string }): Promise<FeedbackSettingsState>
  async function loadSettings(first: FeedbackSettingsScope | { scope: FeedbackSettingsScope; scopeId?: string }, second?: string): Promise<FeedbackSettingsState> {
    const scope = typeof first === 'string' ? first : first.scope
    const scopeId = typeof first === 'string' ? second : first.scopeId
    const key = feedbackSettingsKey(scope, scopeId)
    const sequence = nextSequence(settingsSequence, key)
    settingsLoading.value = { ...settingsLoading.value, [key]: true }
    try {
      const query: { scope: FeedbackSettingsScope; scopeId?: string } = { scope }
      if (scope !== 'global' && scopeId) query.scopeId = scopeId
      const value = await feedbackEndpoints.getFeedbackSettings({ params: {}, query })
      if (settingsSequence.get(key) === sequence) {
        settings.value = { ...settings.value, [key]: value }
        const errors = { ...settingsErrors.value }
        delete errors[key]
        settingsErrors.value = errors
      }
      return value
    } catch (cause) {
      if (settingsSequence.get(key) === sequence) {
        settingsErrors.value = { ...settingsErrors.value, [key]: messageOf(cause) }
      }
      throw cause
    } finally {
      if (settingsSequence.get(key) === sequence) {
        settingsLoading.value = { ...settingsLoading.value, [key]: false }
      }
    }
  }

  async function saveSettings(input: SaveFeedbackSettingsInput): Promise<FeedbackSettingsState>
  async function saveSettings(scope: FeedbackSettingsScope, scopeId: string | undefined, payload: { settings?: Partial<FeedbackSettings>; reset?: (keyof FeedbackSettings)[] }): Promise<FeedbackSettingsState>
  async function saveSettings(
    first: SaveFeedbackSettingsInput | FeedbackSettingsScope,
    second?: string,
    third?: { settings?: Partial<FeedbackSettings>; reset?: (keyof FeedbackSettings)[] },
  ): Promise<FeedbackSettingsState> {
    const input: SaveFeedbackSettingsInput = typeof first === 'string'
      ? { scope: first, scopeId: second, ...third }
      : first
    const key = feedbackSettingsKey(input.scope, input.scopeId)
    const sequence = nextSequence(settingsSequence, key)
    settingsLoading.value = { ...settingsLoading.value, [key]: true }
    const body: {
      scope: FeedbackSettingsScope
      scopeId?: string
      settings?: Partial<FeedbackSettings>
      reset?: (keyof FeedbackSettings)[]
    } = { scope: input.scope }
    if (input.scope !== 'global' && input.scopeId) body.scopeId = input.scopeId
    if (input.settings !== undefined) body.settings = input.settings
    if (input.reset !== undefined) body.reset = input.reset
    try {
      const value = await feedbackEndpoints.putFeedbackSettings({ params: {}, body })
      if (settingsSequence.get(key) === sequence) {
        settings.value = { ...settings.value, [key]: value }
        const errors = { ...settingsErrors.value }
        delete errors[key]
        settingsErrors.value = errors
      }
      return value
    } catch (cause) {
      if (settingsSequence.get(key) === sequence) {
        settingsErrors.value = { ...settingsErrors.value, [key]: messageOf(cause) }
      }
      throw cause
    } finally {
      if (settingsSequence.get(key) === sequence) {
        settingsLoading.value = { ...settingsLoading.value, [key]: false }
      }
    }
  }

  const unsubscribe = onFeedbackEvent(event => {
    const key = feedbackKey(event.scope, event.scopeId)
    if (key in dashboards.value) {
      void loadDashboard(event.scope, event.scopeId, dashboardBaseline.get(key)).catch(() => {})
    }
    if (key in runs.value) {
      void loadRuns(event.scope, event.scopeId, runsCycle.get(key)).catch(() => {})
    }
  })
  onScopeDispose(unsubscribe)

  const dashboardFor = (scope: FeedbackScope, scopeId: string) => dashboards.value[feedbackKey(scope, scopeId)] ?? null
  const runsFor = (scope: FeedbackScope, scopeId: string) => runs.value[feedbackKey(scope, scopeId)] ?? []
  const settingsFor = (scope: FeedbackSettingsScope, scopeId?: string) => settings.value[feedbackSettingsKey(scope, scopeId)] ?? null

  return {
    dashboards,
    runs,
    settings,
    dashboardLoading,
    runsLoading,
    settingsLoading,
    dashboardErrors,
    runsErrors,
    settingsErrors,
    dashboardFor,
    runsFor,
    settingsFor,
    loadDashboard,
    loadRuns,
    startRun,
    cancelRun,
    updatePassport,
    closeCycle,
    loadSettings,
    saveSettings,
  }
})
