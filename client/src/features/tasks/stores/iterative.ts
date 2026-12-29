import { computed, ref } from 'vue'
import { defineStore } from 'pinia'
import type { CreateTasksFromFindingsBody, ExportIterativeReportBody, IterativeRun, Task } from '@contracts'
import { onServerEvent } from '@core/api/events'
import { iterativeEndpoints } from '../api'
import { onIterativeEvent, type IterativeServerEvent } from '../events'

export interface IterativeWaitingState {
  orchestratorSessionId: string
  message: string
  options?: string[]
}

export interface AlternativeDiffFile {
  path: string
  additions: number
  deletions: number
  patch: string
}

export interface CreatedTaskFromFindings {
  task: Task
  run: IterativeRun
}

function errorText(cause: unknown): string {
  return (cause instanceof Error ? cause.message : String(cause)).replace(/^Error:\s*/, '')
}

/**
 * Iterative runs keyed by taskId. WebSocket `iterative_*` events keep every
 * known run in sync; HTTP responses are guarded by a per-task request version
 * so a slower response can never replace a newer snapshot or a task the
 * developer already switched away from.
 */
export const useIterativeStore = defineStore('iterative', () => {
  const runsByTaskId = ref<Record<string, IterativeRun>>({})
  const loadingByTaskId = ref<Record<string, boolean>>({})
  const errorsByTaskId = ref<Record<string, string>>({})
  const waitingByTaskId = ref<Record<string, IterativeWaitingState>>({})
  const activeTaskId = ref<string | null>(null)

  let requestCounter = 0
  const latestByTask = new Map<string, number>()
  const projectsByTask = new Map<string, string>()

  const activeRun = computed<IterativeRun | null>(() => activeTaskId.value ? runsByTaskId.value[activeTaskId.value] ?? null : null)

  function setLoading(taskId: string, value: boolean) {
    if (!!loadingByTaskId.value[taskId] === value) return
    loadingByTaskId.value = { ...loadingByTaskId.value, [taskId]: value }
  }
  function setError(taskId: string, value: string) {
    if ((errorsByTaskId.value[taskId] ?? '') === value) return
    errorsByTaskId.value = { ...errorsByTaskId.value, [taskId]: value }
  }
  function clearWaiting(taskId: string) {
    if (!(taskId in waitingByTaskId.value)) return
    const next = { ...waitingByTaskId.value }
    delete next[taskId]
    waitingByTaskId.value = next
  }
  function rememberTask(projectId: string, taskId: string) {
    if (projectId) projectsByTask.set(taskId, projectId)
  }
  function beginRequest(taskId: string) {
    const requestId = ++requestCounter
    latestByTask.set(taskId, requestId)
    setError(taskId, '')
    return requestId
  }
  const isCurrent = (taskId: string, requestId: number) => latestByTask.get(taskId) === requestId

  function storeRun(run: IterativeRun): IterativeRun {
    runsByTaskId.value = { ...runsByTaskId.value, [run.taskId]: run }
    if (run.projectId) projectsByTask.set(run.taskId, run.projectId)
    return run
  }

  /** Applies a server snapshot (usually an `iterative_updated` event) as the newest known state. */
  function applyRun(run: IterativeRun): void {
    if (!run || typeof run.taskId !== 'string' || !run.taskId) return
    latestByTask.set(run.taskId, ++requestCounter)
    setLoading(run.taskId, false)
    setError(run.taskId, '')
    storeRun(run)
    if (run.status !== 'waiting_developer') clearWaiting(run.taskId)
  }

  async function fetchRun(projectId: string, taskId: string, activate: boolean): Promise<IterativeRun | null> {
    if (!projectId || !taskId) return null
    rememberTask(projectId, taskId)
    if (activate) activeTaskId.value = taskId
    const requestId = beginRequest(taskId)
    setLoading(taskId, true)
    try {
      const run = await iterativeEndpoints.getRun({ params: { projectId, taskId } })
      if (!isCurrent(taskId, requestId)) return null
      // The developer moved to another task while this snapshot was loading.
      if (activate && activeTaskId.value !== taskId) return null
      if (!run || run.taskId !== taskId) return null
      storeRun(run)
      return run
    } catch (cause) {
      if (isCurrent(taskId, requestId)) setError(taskId, errorText(cause))
      return null
    } finally {
      if (isCurrent(taskId, requestId)) setLoading(taskId, false)
    }
  }

  async function loadRun(projectId: string, taskId: string): Promise<IterativeRun | null> {
    return fetchRun(projectId, taskId, true)
  }

  async function runAction(projectId: string, taskId: string, call: () => Promise<IterativeRun>): Promise<IterativeRun | null> {
    if (!projectId || !taskId) return null
    rememberTask(projectId, taskId)
    const requestId = beginRequest(taskId)
    setLoading(taskId, true)
    try {
      const run = await call()
      if (!isCurrent(taskId, requestId)) return null
      if (!run || run.taskId !== taskId) return null
      storeRun(run)
      return run
    } catch (cause) {
      if (isCurrent(taskId, requestId)) setError(taskId, errorText(cause))
      return null
    } finally {
      if (isCurrent(taskId, requestId)) setLoading(taskId, false)
    }
  }

  const start = (projectId: string, taskId: string) =>
    runAction(projectId, taskId, () => iterativeEndpoints.start({ params: { projectId, taskId } }))
  const pause = (projectId: string, taskId: string) =>
    runAction(projectId, taskId, () => iterativeEndpoints.pause({ params: { projectId, taskId } }))
  const resume = (projectId: string, taskId: string) =>
    runAction(projectId, taskId, () => iterativeEndpoints.resume({ params: { projectId, taskId } }))
  const stop = (projectId: string, taskId: string, finalize = true) =>
    runAction(projectId, taskId, () => iterativeEndpoints.stop({ params: { projectId, taskId }, body: { finalize } }))
  const switchAlternative = (projectId: string, taskId: string, iterationId: string) =>
    runAction(projectId, taskId, () => iterativeEndpoints.switchAlternative({ params: { projectId, taskId, iterationId } }))

  async function openOrchestratorChat(projectId: string, taskId: string): Promise<string | null> {
    if (!projectId || !taskId) return null
    rememberTask(projectId, taskId)
    setError(taskId, '')
    try {
      const result = await iterativeEndpoints.orchestratorChat({ params: { projectId, taskId } })
      const sessionId = result?.sessionId ?? ''
      if (!sessionId) return null
      const existing = runsByTaskId.value[taskId]
      if (existing && existing.orchestratorSessionId !== sessionId) {
        runsByTaskId.value = { ...runsByTaskId.value, [taskId]: { ...existing, orchestratorSessionId: sessionId } }
      }
      return sessionId
    } catch (cause) {
      setError(taskId, errorText(cause))
      return null
    }
  }

  async function loadAlternativeDiff(projectId: string, taskId: string, iterationId: string): Promise<AlternativeDiffFile[] | null> {
    if (!projectId || !taskId || !iterationId) return null
    rememberTask(projectId, taskId)
    setError(taskId, '')
    try {
      const result = await iterativeEndpoints.alternativeDiff({ params: { projectId, taskId, iterationId } })
      return result?.files ?? []
    } catch (cause) {
      setError(taskId, errorText(cause))
      return null
    }
  }

  async function createTaskFromFindings(projectId: string, taskId: string, body: CreateTasksFromFindingsBody): Promise<CreatedTaskFromFindings | null> {
    if (!projectId || !taskId) return null
    rememberTask(projectId, taskId)
    setError(taskId, '')
    try {
      const result = await iterativeEndpoints.createTaskFromFindings({ params: { projectId, taskId }, body })
      if (result?.run && result.run.taskId === taskId) applyRun(result.run)
      return result ?? null
    } catch (cause) {
      setError(taskId, errorText(cause))
      return null
    }
  }

  async function exportReport(projectId: string, taskId: string, body: ExportIterativeReportBody = {}): Promise<{ markdown: string; savedPath?: string } | null> {
    if (!projectId || !taskId) return null
    rememberTask(projectId, taskId)
    setError(taskId, '')
    try {
      return await iterativeEndpoints.exportReport({ params: { projectId, taskId }, body })
    } catch (cause) {
      setError(taskId, errorText(cause))
      return null
    }
  }

  function handleEvent(event: IterativeServerEvent) {
    if (event.type === 'iterative_updated') {
      applyRun(event.run)
      return
    }
    if (event.type === 'iterative_waiting') {
      if (event.projectId) rememberTask(event.projectId, event.taskId)
      waitingByTaskId.value = {
        ...waitingByTaskId.value,
        [event.taskId]: {
          orchestratorSessionId: event.orchestratorSessionId,
          message: event.message,
          ...(event.options ? { options: event.options } : {}),
        },
      }
      return
    }
    if (event.type === 'iterative_finished' || event.type === 'iterative_failed') {
      const taskId = event.taskId
      if (!taskId) return
      if (event.projectId) rememberTask(event.projectId, taskId)
      clearWaiting(taskId)
      const projectId = event.projectId || projectsByTask.get(taskId) || runsByTaskId.value[taskId]?.projectId
      if (projectId) void fetchRun(projectId, taskId, false)
    }
  }

  /** Re-reads every known run snapshot after the WebSocket reconnects. */
  function resync() {
    for (const [taskId, projectId] of projectsByTask) {
      if (projectId) void fetchRun(projectId, taskId, false)
    }
  }

  onIterativeEvent(handleEvent)
  onServerEvent(event => { if (event.type === 'events:connected') resync() })

  const runFor = (taskId: string): IterativeRun | null => runsByTaskId.value[taskId] ?? null
  const isLoading = (taskId: string): boolean => !!loadingByTaskId.value[taskId]
  const errorFor = (taskId: string): string => errorsByTaskId.value[taskId] ?? ''
  const waitingFor = (taskId: string): IterativeWaitingState | null => waitingByTaskId.value[taskId] ?? null

  return {
    runsByTaskId,
    loadingByTaskId,
    errorsByTaskId,
    waitingByTaskId,
    activeTaskId,
    activeRun,
    loadRun,
    start,
    pause,
    resume,
    stop,
    openOrchestratorChat,
    loadAlternativeDiff,
    switchAlternative,
    createTaskFromFindings,
    exportReport,
    applyRun,
    resync,
    runFor,
    isLoading,
    errorFor,
    waitingFor,
  }
})
