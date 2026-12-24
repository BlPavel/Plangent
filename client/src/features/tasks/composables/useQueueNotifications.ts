
import { tasksEndpoints } from '../api'
import { announceChanges } from '@features/code'
import { onServerEvent } from '@core/api/events'
import type { WorkEvent } from '@contracts'
import { platform } from '@core/platform'
import { compactNotificationText, useAppStore } from '@core/stores/app'
import type { OrchestratorEvent} from '@contracts'
import { remarksLabel } from '../utils/queue-status'

/** Route that opens a task (in its project) and, optionally, one of its agent chats. */
export function taskTarget(taskId: string, projectId?: string | null, chatId?: string | null) {
  const query = new URLSearchParams()
  if (projectId) query.set('project', projectId)
  if (chatId) query.set('session', chatId)
  const qs = query.toString()
  return `/task/${taskId}${qs ? `?${qs}` : ''}`
}

/**
 * Queue events of every task become notifications: a toast while the app is in front, a system
 * notification (opening the task on click) while it is not. "The agent needs you" is raised by
 * the agent-chat store when the chat turns `waiting`, so here it is only a toast.
 */
export function startQueueNotifications() {
  const app = useAppStore()
  const focused = () => typeof document !== 'undefined' && document.hasFocus()
  const actionFor = (target: string, label = 'Открыть задачу') =>
    !app.isAtTarget?.(target) ? { label, run: () => { void app.openTarget?.(target) } } : undefined
  // A paused stage that left changes in the repository offers the way to review them (only while the app is in front).
  const announce = (event: { taskId: string; taskKey?: string; projectId?: string }) => {
    if (focused() && event.projectId && event.taskKey) void announceChanges(event.projectId, { id: event.taskId, key: event.taskKey })
  }
  // «Готово к проверке» (a finished errand turn) and «исправления готовы» (the agent answered the remarks): open the Проверка tab.
  // The queue of a plan task announces itself above, so only errands and fixes are raised here.
  onServerEvent<WorkEvent>(event => {
    if (!['work:ready_for_check', 'work:fixes_ready'].includes(event.type) || !event.taskId || !event.projectId) return
    const { taskId, projectId } = event
    void tasksEndpoints.getProjectsByProjectIdTasksByTaskId({ params: { projectId: projectId, taskId: taskId } }).then(task => {
      const fixes = event.type === 'work:fixes_ready'
      if (!fixes && task.kind !== 'errand') return
      const name = compactNotificationText((task.kind === 'errand' ? '⚡ ' : '') + ([task.external_key, task.title].filter(Boolean).join(' ') || task.key), 60)
      const body = fixes ? 'исправления готовы' : 'готово к проверке'
      const target = taskTarget(taskId, projectId) + '&tab=check'
      if (focused()) app.toast(`${name}: ${body}`, 'success', actionFor(target, 'Открыть проверку'))
      platform.notify?.(name, body, target)
    }).catch(() => { /* the task is gone: nothing to announce */ })
  })
  onServerEvent<OrchestratorEvent>(event => {
    if (!event.taskKey) return
    const key = event.taskKey
    const target = taskTarget(event.taskId, event.projectId)
    const alert = (title: string, body: string, tone: 'success' | 'warning' | 'error') => {
      const shortBody = compactNotificationText(body, 110)
      if (focused()) app.toast(`${key}: ${shortBody}`, tone, actionFor(target))
      platform.notify?.(compactNotificationText(`${key}: ${title}`, 60), shortBody, target)
    }
    switch (event.type) {
      case 'session_waiting':
        alert('нужна помощь', event.message, 'warning')
        break
      case 'orchestrator_waiting': {
        const chatTarget = taskTarget(event.taskId, event.projectId, event.orchestratorSessionId)
        const shortBody = compactNotificationText(event.message, 110)
        if (focused()) app.toast(`${key}: ${shortBody}`, 'warning', actionFor(chatTarget, 'Открыть чат оркестратора'))
        platform.notify?.(compactNotificationText(`${key}: нужна помощь`, 60), shortBody, chatTarget)
        break
      }
      case 'session_ready_for_execution':
        alert('шаг ждёт команды', event.message, 'warning')
        break
      case 'queue_paused':
        alert('очередь на паузе', 'Этап выполнен — проверьте результат и продолжите очередь', 'warning')
        void announce(event)
        break
      case 'queue_finished':
        alert('очередь выполнена', (event.failed ? `Готово, но пропущено шагов: ${event.failed}` : 'Все шаги выполнены — можно проверять изменения') + (event.remarks !== undefined ? ` · Ревью: ${remarksLabel(event.remarks)}, они в «Коде»` : '') + (event.deviations ? ` · Отклонений от плана: ${event.deviations}` : ''), event.failed ? 'warning' : 'success')
        break
      case 'session_failed':
        alert('шаг не выполнен', event.reason, 'error')
        break
      case 'run_failed':
        alert('очередь остановлена из-за ошибки', event.reason, 'error')
        break
    }
  })
}
