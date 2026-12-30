import { onServerEvent } from '@core/api/events'
import { platform } from '@core/platform'
import { compactNotificationText, useAppStore } from '@core/stores/app'
import { useChatStore } from '@features/agent-chat'
import { codeApi } from './api'
import { codeTarget } from './navigation'

/** Tells the developer that a stage left changes to review. No automatic navigation: the toast only offers the link. */
export async function announceChanges(projectId: string, task: { id: string; key: string }) {
  let count = 0
  try { count = (await codeApi.changes(projectId)).length } catch { return }
  if (!count) return
  const app = useAppStore()
  const target = codeTarget(projectId, task)
  const action = !app.isAtTarget?.(target) ? { label: 'Посмотреть изменения', run: () => { void app.openTarget?.(target) } } : undefined
  app.toast(`${task.key}: Есть изменения для просмотра`, 'info', action)
}

/** Completed review rounds and requests for a decision use the shared toast/system channels. */
export function startCodeNotifications() {
  const stopFinish = startFinishNotifications()
  const app = useAppStore()
  const chats = useChatStore()
  const completed = new Map<string, number>()
  const reviewed = new Set<string>()
  const actionFor = (target: string, label = 'Открыть код') =>
    !app.isAtTarget?.(target) ? { label, run: () => { void app.openTarget?.(target) } } : undefined
  const stopReview = onServerEvent<{ type: string; projectId?: string; event?: { type: string; session_id: string; seq: number; payload: { stopReason?: string } } }>(event => {
    const turn = event.event
    if (event.type === 'agent_event' && turn?.type === 'turn_end' && turn.payload.stopReason !== 'cancelled') {
      const session = chats.sessions.find(session => session.id === turn.session_id)
      if (!session) return
      if (session.role === 'code-fixer') {
        if (turn.seq <= (completed.get(session.id) ?? 0)) return
        completed.set(session.id, turn.seq)
        const target = codeTarget(session.project_id ?? '')
        const text = compactNotificationText(`${session.title}: агент завершил обработку замечаний`, 110)
        if (document.hasFocus()) app.toast(text, 'success', actionFor(target))
        platform.notify?.('Ревью: агент закончил работу', text, target)
        return
      }
      if (session.role !== 'task-reviewer' || session.metadata?.task_review_independent !== true
        || session.metadata?.queue_step === true || session.status === 'error'
        || session.metadata?.code_review === true && session.metadata?.code_review_submitted !== true
        || reviewed.has(session.id)) return
      reviewed.add(session.id)
      const taskId = typeof session.task_id === 'string' && session.task_id ? session.task_id : ''
      const target = taskId ? `/task/${taskId}?project=${session.project_id ?? ''}&tab=check` : codeTarget(session.project_id ?? '')
      const remarks = Array.isArray(session.metadata.task_review_items) ? session.metadata.task_review_items.length : 0
      const text = compactNotificationText(`${session.title || 'Ревью'}: агент завершил ревью${remarks ? ` · замечаний: ${remarks}` : ''}`, 110)
      if (document.hasFocus()) app.toast(text, 'success', actionFor(target, taskId ? 'Открыть проверку' : 'Открыть код'))
      platform.notify?.('Ревью: агент закончил работу', text, target)
      return
    }
    if (event.type !== 'code_review_needs_decision' || !event.projectId) return
    const projectId = event.projectId
    const target = codeTarget(projectId)
    const text = 'Агент не согласен с замечанием — нужно ваше решение'
    if (document.hasFocus()) app.toast(text, 'warning', actionFor(target))
    platform.notify?.('Код: нужно ваше решение', text, target)
  })
  return () => { stopFinish(); stopReview() }
}

/** Server finish events use the same toast and system notification path as review. */
export function startFinishNotifications() {
  const app = useAppStore()
  return onServerEvent<{ type: string; projectId?: string; title?: string; message?: string }>(event => {
    if (event.type !== 'finish:notification' || !event.projectId) return
    const target = codeTarget(event.projectId)
    const text = compactNotificationText(event.message || event.title || 'Завершение работ', 110)
    const action = !app.isAtTarget?.(target) ? { label: 'Открыть код', run: () => { void app.openTarget?.(target) } } : undefined
    app.toast(text, event.title?.startsWith('Ошибка') ? 'error' : 'info', action)
    platform.notify?.(compactNotificationText(event.title || 'Завершение работ', 60), text, target)
  })
}
