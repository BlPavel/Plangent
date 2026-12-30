import { agentsApi } from '@features/agents'

import { agentChatEndpoints } from '../api'
import type { ChatSession, AgentLimits, SocketMessage, ChatSnapshot } from '@contracts';
export type { ChatSession, ChatPayload, LimitWindow, AgentLimits, ChatEvent, ChatSnapshot } from '@contracts';
import { defineStore } from 'pinia'
import { ref } from 'vue'
import { platform } from '@core/platform'
import { compactNotificationText, useAppStore } from '@core/stores/app'
import type { AgentOptionsSource } from '../utils/agent-options'
import type { AgentCliInstall } from '@contracts'
import { useChatDraftsStore } from './drafts'

/** An options probe that failed; `agent_cli_missing` carries what the UI may offer to install. */
export interface AgentOptionsError { error: string; code?: string; install?: AgentCliInstall | null }







export const useChatStore = defineStore('agent-chat', () => {
  const sessions = ref<ChatSession[]>([])
  const snapshots = ref<Record<string, ChatSnapshot>>({})
  let socket: WebSocket | undefined
  let connecting = false
  function keepLatestMessage(session: ChatSession, previous?: ChatSession) {
    const latest = previous?.last_message_at
    return latest && latest > (session.last_message_at ?? '') ? { ...session, last_message_at: latest } : session
  }
  function replaceSessions(rows: ChatSession[]) {
    const previous = new Map(sessions.value.map(session => [session.id, session]))
    sessions.value = rows.map(session => keepLatestMessage(session, previous.get(session.id)))
  }
  function shouldNotify(session: ChatSession): boolean {
    if (session.role === 'assistant') return false
    if (session.status !== 'waiting' && session.status !== 'error') return false
    // Queue agents and the queue orchestrator are coordinated by the server: only an explicit
    // permission request or a queue event when the developer is really needed raises a notification.
    const queueManaged = session.metadata?.queue_step === true
      || session.role === 'queue-orchestrator'
      || (session.role === 'executor' && !session.metadata?.taskLaunchPurpose)
    if (queueManaged) {
      return session.status === 'waiting' && session.metadata?.awaiting_permission === true
    }
    return true
  }
  function put(session: ChatSession) {
    const index = sessions.value.findIndex(s => s.id === session.id)
    session = keepLatestMessage(session, sessions.value[index])
    const previous = index < 0 ? undefined : sessions.value[index].status
    if (previous !== session.status && shouldNotify(session)) {
      // A task's chat opens on click right in that task (see features/tasks taskTarget);
      // other sessions open on the project tab they belong to.
      const target = session.task_id
        ? `/task/${session.task_id}?project=${session.project_id}&session=${session.id}`
        : session.project_id
          ? session.role === 'code-fixer' || session.metadata?.code_review
            ? `/?project=${session.project_id}&tab=code`
            : session.metadata?.branch_review
              ? `/?project=${session.project_id}&tab=review`
              : session.role === 'chat' && !session.metadata?.mr_private
                ? `/?project=${session.project_id}&tab=agents`
                : `/?project=${session.project_id}`
          : undefined
      const title = compactNotificationText(session.title || 'Агент', 60)
      const fallback = session.status === 'error' ? 'Агент завершился с ошибкой' : 'Агент ждёт вашего ответа'
      const body = session.reason ? compactNotificationText(session.reason, 110) : fallback
      if (typeof document !== 'undefined' && document.hasFocus()) {
        const app = useAppStore()
        const action = target && !app.isAtTarget?.(target)
          ? { label: session.task_id ? 'Открыть задачу' : 'Перейти', run: () => { void app.openTarget?.(target) } }
          : undefined
        app.toast?.(`${title}: ${body}`, session.status === 'error' ? 'error' : 'warning', action)
      }
      platform.notify?.(title, body, target)
    }
    if (index < 0) sessions.value.unshift(session)
    else sessions.value[index] = session
    if (snapshots.value[session.id]) snapshots.value[session.id].session = session
  }
  // Socket messages that arrive while a snapshot is in flight would land in the object it is about to
  // replace (or nowhere, on first open); they are collected here and replayed onto the fresh snapshot.
  const missed = new Map<string, Set<SocketMessage[]>>()
  async function load(id: string) {
    const buffer: SocketMessage[] = []
    if (!missed.has(id)) missed.set(id, new Set())
    missed.get(id)!.add(buffer)
    let snap: ChatSnapshot
    try { snap = await agentChatEndpoints.getAgentSessionsById({ params: { id: id } }) }
    finally { missed.get(id)!.delete(buffer); if (!missed.get(id)!.size) missed.delete(id) }
    const previous = snapshots.value[id]
    // The server takes a snapshot atomically, so a delta is surely newer than it only once an event newer
    // than the snapshot has passed; earlier deltas may already be inside snapshot.streaming.
    const newest = snap.events[snap.events.length - 1]?.seq ?? 0
    let after = false
    for (const message of buffer) {
      if (message.type === 'agent_event' && message.event.seq > newest) after = true
      if (message.type === 'agent_event' || after) apply(snap, message)
    }
    // The live object followed every delta, so its streaming text is the freshest one.
    if (previous && buffer.length) snap.streaming = previous.streaming
    snapshots.value[id] = snap
    put(snap.session)
  }
  function apply(snap: ChatSnapshot, message: SocketMessage) {
    if (message.type === 'agent_delta') {
      if (!snap.streaming || snap.streaming.type !== message.kind) snap.streaming = { type: message.kind, text: '' }
      snap.streaming.text += message.text
    } else if (message.type === 'agent_event') {
      const event = message.event
      const last = snap.events[snap.events.length - 1]
      if (last && last.seq >= event.seq) return
      snap.events.push(event)
      if (['assistant', 'thought'].includes(event.type)) snap.streaming = null
      if (event.type === 'permission') snap.permissions.push(event.payload as ChatSnapshot['permissions'][number])
      if (event.type === 'permission_result') snap.permissions = snap.permissions.filter(p => p.permissionId !== event.payload.permissionId)
    }
  }
  function drop(id: string) {
    useChatDraftsStore().removeSession(id)
    sessions.value = sessions.value.filter(s => s.id !== id)
    delete snapshots.value[id]
  }
  async function remove(id: string) {
    await agentChatEndpoints.deleteAgentSessionsById({ params: { id: id } })
    drop(id)
  }
  async function connect() {
    if (connecting || socket) return
    connecting = true
    try {
      replaceSessions(await agentChatEndpoints.getAgentSessions({ params: {  } }))
      socket = new WebSocket(`${location.protocol === 'https:' ? 'wss:' : 'ws:'}//${location.host}/ws/events`)
      socket.onopen = () => {
        void agentChatEndpoints.getAgentSessions({ params: {  } }).then(replaceSessions)
        for (const id of Object.keys(snapshots.value)) void load(id)
      }
      socket.onmessage = message => {
        const event = JSON.parse(message.data)
        if (event.type === 'agent_session') put(event.session)
        if (event.type === 'agent_session_deleted') drop(event.sessionId)
        const id = event.sessionId ?? event.event?.session_id ?? event.session?.id
        if (event.type === 'agent_event' && (event.event.type === 'user' || event.event.type === 'assistant') && event.event.created_at) {
          const session = sessions.value.find(s => s.id === id && (s.role === 'chat' || s.role === 'assistant'))
          if (session) put({ ...session, last_message_at: event.event.created_at })
        }
        if (event.type === 'agent_delta' || event.type === 'agent_event') for (const buffer of missed.get(id) ?? []) buffer.push(event)
        const snap = snapshots.value[id]
        if (!snap) return
        if (event.type === 'agent_delta' || event.type === 'agent_event') apply(snap, event)
        else if (event.type === 'agent_queue') { void load(id) }
      }
      socket.onclose = () => { socket = undefined; setTimeout(() => void connect(), 2000) }
    } catch { setTimeout(() => void connect(), 2000) }
    finally { connecting = false }
  }
  // Subscription limits are per account, so they live per agent, not per chat.
  const limits = ref<Record<string, AgentLimits>>({})
  const inflight = new Map<string, Promise<void>>()
  function fetchLimits(agentId: string, force = false) {
    if (!agentId) return Promise.resolve()
    if (inflight.has(agentId)) return inflight.get(agentId)!
    const job = agentsApi.limits({ params: { id: agentId }, query: { refresh: force ? '1' : undefined } })
      .then(value => { limits.value[agentId] = value })
      .catch(() => {})
      .finally(() => inflight.delete(agentId))
    inflight.set(agentId, job)
    return job
  }
  // Models/modes/reasoning levels an agent offers, as it reported them (first fetch may take a few seconds).
  // `refresh` starts the agent again; 'cached' only reads what is already known and never starts it.
  const agentOptions = ref<Record<string, AgentOptionsSource | AgentOptionsError>>({})
  const optionJobs = new Map<string, Promise<void>>()
  function fetchAgentOptions(agentId: string, refresh: boolean | 'cached' = false) {
    if (!agentId) return Promise.resolve()
    if (optionJobs.has(agentId)) return optionJobs.get(agentId)!
    const query = refresh === 'cached' ? '?cached=1' : refresh ? '?refresh=1' : ''
    const job = agentsApi.options({ params: { id: agentId }, query: Object.fromEntries(new URLSearchParams(query)) })
      .then(value => { if (value) agentOptions.value[agentId] = value })
      .catch((e: unknown) => {
        const failure = e as { message?: string; code?: string; install?: AgentCliInstall | null }
        agentOptions.value[agentId] = {
          error: e instanceof Error ? e.message : String(e),
          ...(failure?.code ? { code: failure.code } : {}),
          ...(failure?.install ? { install: failure.install } : {}),
        }
      })
      .finally(() => optionJobs.delete(agentId))
    optionJobs.set(agentId, job)
    return job
  }
  return { sessions, snapshots, limits, agentOptions, connect, load, put, remove, fetchLimits, fetchAgentOptions }
})
export function statusLabel(status: string) {
  return ({ starting: 'Подключается', thinking: 'Думает', waiting: 'Ждёт вас', ready: 'Готов', complete: 'Завершён', error: 'Ошибка' } as Record<string, string>)[status] ?? status
}
/** Maps a session status onto the shared .status-badge colour classes. */
export function statusTone(status: string) {
  return ({ starting: 'neutral', thinking: 'open', waiting: 'progress', ready: 'done', complete: 'done', error: 'danger' } as Record<string, string>)[status] ?? 'neutral'
}
