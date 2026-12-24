import { ref, computed, watch } from 'vue'
import { defineStore } from 'pinia'
import { onServerEvent } from '@core/api/events'
import { conflictsApi, type ConflictsFileInput, type ConflictsResolveInput } from '../api'
import type { ConflictState } from '../git-types'

/** The merge/rebase the developer runs themselves or with the agent, its cards and operation controls. */
export const useConflictsStore = defineStore('code-conflicts', () => {
  const projectId = ref(''), workspaceId = ref<string | undefined>()
  const state = ref<ConflictState | null>(null), busy = ref(false), error = ref('')
  /** The agent is being launched (operation just created) — hide the start form until its session appears. */
  const launchingAgent = ref(false)
  /** A mode picked before the agent is started; once a resolution exists the server owns the mode. */
  const modeOverride = ref<'auto' | 'check' | null>(null)
  const operation = computed(() => state.value?.operation ?? null)
  const files = computed(() => state.value?.files ?? [])
  const history = computed(() => state.value?.history ?? [])
  const result = computed(() => state.value?.result ?? null)
  const conflicted = computed(() => files.value.filter(f => f.conflicted))
  const session = computed(() => state.value?.session ?? null)
  const working = computed(() => launchingAgent.value || ['starting', 'thinking', 'waiting'].includes(session.value?.status ?? '') || !!state.value?.busy)
  const mode = computed<'auto' | 'check'>(() => {
    if (session.value) return state.value?.mode ?? 'auto'
    return modeOverride.value ?? state.value?.mode ?? state.value?.defaults.mode ?? 'auto'
  })
  const defaultMode = computed(() => state.value?.defaults.mode ?? 'auto')
  const autoStart = computed(() => !!state.value?.defaults.auto_start)
  /** The agent's questions still waiting for an answer. */
  const questions = computed(() => conflicted.value.filter(f => f.note?.outcome === 'question' && !f.note.answer_sent))
  /** Every conflict is staged — the operation can continue. */
  const canContinue = computed(() => !!operation.value && !working.value && !state.value?.error && conflicted.value.length === 0)
  const resolvedUnaccepted = computed(() => conflicted.value.filter(f => f.note?.outcome === 'resolved'))
  const unresolvedByUser = computed(() => conflicted.value.filter(f => f.note?.outcome === 'recommend' || f.note?.outcome === 'failed'))
  const unnoted = computed(() => conflicted.value.filter(f => !f.note))
  const needsAgent = computed(() => !working.value && !!operation.value && unnoted.value.length > 0)
  let unsubscribe: (() => void) | undefined, timer: ReturnType<typeof setTimeout> | undefined, generation = 0

  async function refresh() {
    const p = projectId.value, token = ++generation
    if (!p) return
    try {
      const next = await conflictsApi.state(p, workspaceId.value)
      if (token === generation && p === projectId.value) {
        state.value = next
        if (next.session) modeOverride.value = null
      }
    } catch { /* not a git project or the server is busy: keep the last known state */ }
  }
  async function start(p: string, workspace?: string) {
    stop()
    projectId.value = p; workspaceId.value = workspace; state.value = null; error.value = ''; modeOverride.value = null; launchingAgent.value = false
    unsubscribe = onServerEvent<{ type: string; projectId?: string; workspaceId?: string; session?: { id: string } }>(event => {
      const mine = event.type === 'conflicts:changed' && event.projectId === projectId.value
      const agent = event.type === 'agent_session' && event.session?.id === state.value?.session?.id
      // Files of another project or of another folder of this one do not change these conflicts.
      const filesChanged = event.type === 'code:changed' && event.projectId === projectId.value && (event.workspaceId ?? undefined) === workspaceId.value
      if (mine || agent || filesChanged || event.type === 'events:connected') {
        clearTimeout(timer)
        timer = setTimeout(() => void refresh(), 150)
      }
    })
    await refresh()
  }
  function stop() { unsubscribe?.(); unsubscribe = undefined; clearTimeout(timer); generation++; projectId.value = ''; modeOverride.value = null; launchingAgent.value = false }
  watch(() => state.value?.operation?.id, () => { /* keep overrides reset on a new operation */ if (!state.value?.session) modeOverride.value = null })
  async function act(action: () => Promise<ConflictState | unknown>) {
    const p = projectId.value
    busy.value = true; error.value = ''
    try {
      const next = await action()
      if (p === projectId.value && next && typeof next === 'object' && 'files' in next) state.value = next as ConflictState
    } catch (cause) { if (p === projectId.value) error.value = (cause instanceof Error ? cause.message : String(cause)).replace(/^Error:\s*/, '') }
    finally { if (p === projectId.value) busy.value = false }
  }
  async function resolve(input: ConflictsResolveInput = {}) {
    const starting = !session.value
    if (starting) launchingAgent.value = true
    try { await act(() => conflictsApi.resolve(projectId.value, { ...input, resolution_mode: input.resolution_mode ?? mode.value }, workspaceId.value)) }
    finally { if (starting) launchingAgent.value = false }
  }
  function setLaunchingAgent(value: boolean) { launchingAgent.value = value }
  const fileAction = (path: string, action: ConflictsFileInput['action'], note?: string) => act(() => conflictsApi.file(projectId.value, { path, action, ...(note !== undefined ? { note } : {}) }, workspaceId.value))
  async function acceptAll() {
    const pendingFiles = resolvedUnaccepted.value.map(f => f.path)
    if (!pendingFiles.length) return
    const p = projectId.value
    busy.value = true; error.value = ''
    try {
      for (const path of pendingFiles) {
        const next = await conflictsApi.file(p, { path, action: 'accept' }, workspaceId.value)
        if (p === projectId.value && next && typeof next === 'object' && 'files' in next) state.value = next
      }
    } catch (cause) { if (p === projectId.value) error.value = (cause instanceof Error ? cause.message : String(cause)).replace(/^Error:\s*/, '') }
    finally { if (p === projectId.value) busy.value = false }
  }
  const continueOperation = () => act(() => conflictsApi.continue(projectId.value, workspaceId.value))
  const abortOperation = () => act(() => conflictsApi.abort(projectId.value, workspaceId.value))
  const retry = () => act(() => conflictsApi.retry(projectId.value, workspaceId.value))
  const dismissResult = () => act(() => conflictsApi.dismissResult(projectId.value, workspaceId.value))
  const stopAgent = () => act(async () => { await conflictsApi.stop(projectId.value, workspaceId.value); await refresh() })
  async function setMode(next: 'auto' | 'check') {
    if (mode.value === next) return
    const previous = mode.value
    modeOverride.value = next
    if (!session.value) return
    await act(() => conflictsApi.mode(projectId.value, next, workspaceId.value))
    if (error.value) modeOverride.value = previous
    else modeOverride.value = null
  }
  return {
    projectId, workspaceId, state, busy, error, modeOverride, operation, files, history, result, conflicted, session,
    working, mode, defaultMode, autoStart, questions, canContinue, resolvedUnaccepted, unresolvedByUser, unnoted, needsAgent,
    start, stop, refresh, resolve, setLaunchingAgent, fileAction, acceptAll, continueOperation, abortOperation, retry, dismissResult, stopAgent, setMode,
  }
})
