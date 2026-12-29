
import { tasksEndpoints } from '@features/tasks'
import { agentChatEndpoints } from '@features/agent-chat'
import { computed, ref, watch } from 'vue'
import { defineStore, type Pinia } from 'pinia'
import { useChatStore, type ChatSession, type NewChatRequest } from '@features/agent-chat'
import { useCodeStore } from './code'
import { isSendable } from '../utils/accepted'
import { threadState } from '../utils/thread'
import type { TaskKind } from '@contracts'

/** Sessions that can take a round: the review's own fixer, or the chat of the work (errand or task) it belongs to. */
const FIXERS = ['code-fixer', 'errand', 'task-chat']

/** Statuses in which the agent is busy with a turn (a permission request shows in `permissions`). */
const BUSY = ['starting', 'thinking']

/**
 * The agent of the open review. A review has one agent session behind the scenes: it is set up
 * (agent, model, permissions) on the first «Отправить» and receives every later batch. The
 * developer talks to it in the items' threads; its raw log is the «Журнал».
 */
export const useReviewAgentStore = (instanceOrPinia: string | Pinia = 'main') => {
  const pinia = typeof instanceOrPinia === 'object' && instanceOrPinia !== null ? instanceOrPinia : undefined
  const instance = typeof instanceOrPinia === 'string' ? instanceOrPinia : 'main'
  const useStore = defineStore(instance === 'main' ? 'code-review-agent' : 'code-review-agent:' + instance, () => {
  const code = useCodeStore(instance)
  const chats = useChatStore()
  /** Items waiting for the agent to be set up (null: everything pending); shows the setup form. */
  const setup = ref<{ ids: string[] | null } | null>(null)
  const starting = ref<string | null>(null)
  const sending = ref(false)
  /** A batch has been handed over but the agent has not started thinking yet: no gap where it looks idle. */
  const awaiting = ref(false)
  let awaitTimer: ReturnType<typeof setTimeout> | undefined
  const error = ref('')
  /**
   * Проверка of a work: an errand's own chat (its executor, with all the context) takes the remarks by
   * default; a task's fixer comes from the settings (or the agent picked for this work).
   */
  const work = ref<{ projectId: string; taskId: string; workspaceId?: string; kind?: TaskKind } | null>(null)
  /** A task has its own follow-up agent, created or replaced when remarks are sent. */
  const ownFixer = computed(() => work.value?.kind === 'task')
  /**
   * Who takes the next «Отправить» in a work, chosen with «изменить» (nothing starts until then):
   * the work's own chat, or a new session — always a fresh one, even with the very agent and model of the executor.
   */
  const planned = ref<{ kind: 'work' } | { kind: 'new'; request: NewChatRequest; effort?: string } | null>(null)
  watch([() => work.value?.taskId, () => work.value?.workspaceId], () => { planned.value = null })
  watch(() => code.review?.id, (_id, previous) => { if (previous) planned.value = null })
  /** Auto-fix cycle state of the current review (also fed by `code_review_updated`). */
  const autoFix = computed(() => code.autoFix ?? code.current?.auto_fix ?? null)
  /** The work's own chat (errand or task chat), the default taker of a work's remarks. */
  const workChat = computed(() => work.value ? chats.sessions.find(s => s.task_id === work.value!.taskId && ['errand', 'task-chat'].includes(s.role)) ?? null : null) // the list is newest first

  /** The session of the latest round that still exists, or the one being started. */
  const sessionId = computed(() => {
    if (starting.value) return starting.value
    if (ownFixer.value && workChat.value) return workChat.value.id
    const rounds = [...code.rounds].reverse()
    return rounds.find(r => r.session_id && chats.sessions.some(s => s.id === r.session_id && FIXERS.includes(s.role)))?.session_id ?? null
  })
  const session = computed<ChatSession | null>(() => chats.sessions.find(s => s.id === sessionId.value) ?? null)
  const snapshot = computed(() => (sessionId.value ? chats.snapshots[sessionId.value] ?? null : null))
  const permissions = computed(() => snapshot.value?.permissions ?? [])
  const busy = computed(() => BUSY.includes(session.value?.status ?? '') || permissions.value.length > 0 || code.agentWorking || awaiting.value)
  const stopping = ref(false)
  /** The item the agent said it works on (start_review_item) during the current turn. */
  const focusItem = computed(() => {
    const events = snapshot.value?.events ?? []
    for (let i = events.length - 1; i >= 0; i--) {
      if (events[i].type === 'user') return null
      if (events[i].type === 'review_focus') return String((events[i].payload as { item_id?: unknown }).item_id ?? '')
    }
    return null
  })

  /** Marks the turn as expected until the session reports «thinking» (or a while passes, so a lost event cannot stick). */
  function expectTurn() {
    clearTimeout(awaitTimer)
    if (BUSY.includes(session.value?.status ?? '')) { awaiting.value = false; return }
    awaiting.value = true
    awaitTimer = setTimeout(() => { awaiting.value = false; if (starting.value && !hasRound(starting.value)) starting.value = null }, 20_000)
  }
  const hasRound = (id: string) => code.rounds.some(r => r.session_id === id)
  // «ready» and «starting» are still the wait; anything else means the turn began (or ended without beginning).
  watch(() => session.value?.status, status => { if (awaiting.value && !['ready', 'starting', undefined].includes(status)) { awaiting.value = false; clearTimeout(awaitTimer) } })
  // The new session stays «the review's agent» until its round is known: no flash of the agent picker in between.
  watch(() => code.rounds.length, () => { if (starting.value && hasRound(starting.value)) starting.value = null })

  void chats.connect()
  // The snapshot carries permission requests and focus events; it follows the review's session.
  watch(sessionId, id => { if (id && !chats.snapshots[id]) void chats.load(id).catch(() => undefined) }, { immediate: true })

  /** A work's chat takes only explicit items: everything waiting to be sent. */
  /** Everything «Отправить» carries: the agent's own drafts only once the developer accepted them. */
  const sendableIds = () => code.items.filter(i => isSendable(i, threadState(i, code.messages))).map(i => i.id)
  const pendingIds = () => code.items.filter(i => i.origin_id === work.value?.taskId && isSendable(i, threadState(i, code.messages))).map(i => i.id)
  function discussionBatches(ids: string[] | null) {
    const batches = new Map<string, string[]>()
    const chosen = new Set(ids ?? sendableIds())
    for (const item of code.items) {
      if (item.author !== 'agent' || item.kind !== 'question' || !chosen.has(item.id)) continue
      if (!code.messages.some(m => m.item_id === item.id && m.author === 'developer' && !m.sent)) continue
      const round = code.rounds.find(r => r.id === item.round_id)
      const author = chats.sessions.find(s => s.role === 'task-reviewer' && (s.id === round?.session_id ||
        Array.isArray(s.metadata.task_review_items) && s.metadata.task_review_items.includes(item.id)))
      if (author) batches.set(author.id, [...(batches.get(author.id) ?? []), item.id])
    }
    return batches
  }
  async function sendReviewerDiscussions(ids: string[] | null) {
    const review = code.review
    if (!review) return false
    const batches = discussionBatches(ids)
    if (!batches.size) return false
    sending.value = true
    try {
      for (const [recipient, items] of batches) await code.sendRound(review.id, recipient, '', items)
    } catch (cause) { error.value = cause instanceof Error ? cause.message : String(cause) }
    finally { sending.value = false }
    return true
  }
  /** Sends the batch (or one thread); without an agent yet it asks to set one up first (a work's chat is there already). */
  async function send(ids: string[] | null = null) {
    error.value = ''
    const review = code.review
    if (!review) return
    if (await sendReviewerDiscussions(ids)) return
    if (!sessionId.value && !work.value) { setup.value = { ids }; return }
    const choice = planned.value
    const place = work.value
    const replacement = ownFixer.value && choice?.kind === 'new' ? choice : null
    if (choice?.kind === 'new' && place && !replacement) { await start(place.projectId, choice.request, '', ids); if (!error.value) planned.value = null; return }
    const taskItems = replacement ? ids ?? pendingIds() : null
    if (taskItems?.length === 0) { error.value = 'Нет замечаний этой задачи для отправки'; return }
    sending.value = true
    try {
      let id = ownFixer.value || choice?.kind === 'work' ? workChat.value?.id ?? null : sessionId.value
      if (place && (!id || replacement)) {
        const chat = await tasksEndpoints.postProjectsByProjectIdTasksByTaskIdChat({
          params: { projectId: place.projectId, taskId: place.taskId },
          body: replacement ? { replace: true, agent_id: replacement.request.agent_id, model: replacement.request.model || undefined, reasoning_effort: replacement.effort || undefined } : {},
        })
        chats.put(chat); id = chat.id
        // Retry a failed dispatch in the chat that was already created.
        if (replacement && planned.value === choice) planned.value = null
        if (code.review?.id !== review.id) return
      }
      const role = chats.sessions.find(s => s.id === id)?.role
      await code.sendRound(review.id, id!, '', taskItems ?? ids ?? (role === 'code-fixer' ? sendableIds() : pendingIds()))
      expectTurn()
      planned.value = null
    }
    catch (cause) { error.value = cause instanceof Error ? cause.message : String(cause) }
    finally { sending.value = false }
  }

  /** Setup form submitted: creates the agent session and sends the waiting batch to it. */
  async function start(projectId: string, { content, ...options }: NewChatRequest, defaultNote: string, only?: string[] | null) {
    const review = code.review
    if (!review) return
    // Started from the agent bar there is no setup form: `only` names the items (null — all waiting ones).
    const ids = only !== undefined ? only : setup.value?.ids ?? null
    if (await sendReviewerDiscussions(ids)) return
    error.value = ''
    sending.value = true
    let created: ChatSession | null = null
    try {
      created = await agentChatEndpoints.postAgentSessions({ params: {  }, body: { project_id: projectId, role: 'code-fixer', ...options, ...(work.value?.workspaceId ? { workspace_id: work.value.workspaceId } : {}) } })
      chats.put(created)
      // The status «Подключается» is visible at once: connecting to the agent takes a while.
      starting.value = created.id
      setup.value = null
      void chats.load(created.id).catch(() => undefined)
      const note = content.flatMap(block => (block.type === 'text' && typeof block.text === 'string' ? [block.text] : [])).join('\n').trim()
      await code.sendRound(review.id, created.id, note === defaultNote ? '' : note, ids ?? sendableIds())
      expectTurn()
    } catch (cause) {
      error.value = cause instanceof Error ? cause.message : String(cause)
      setup.value = { ids }
      starting.value = null
      // A session that never got a round would be an orphan nobody can find.
      if (created) await chats.remove(created.id).catch(() => undefined)
    } finally { sending.value = false; if (starting.value && hasRound(starting.value)) starting.value = null }
  }

  async function answerPermission(permissionId: string, optionId: string) {
    const id = sessionId.value
    if (!id) return
    try { await agentChatEndpoints.postAgentSessionsByIdByAction({ params: { id: id, action: "permission" }, body: { permissionId, optionId } }); await chats.load(id) }
    catch (cause) { error.value = cause instanceof Error ? cause.message : String(cause) }
  }

  /** Interrupts the agent (a hung one is shut down); unanswered threads can then be sent again. */
  async function stop() {
    const review = code.review
    if (!review || stopping.value) return
    error.value = ''
    stopping.value = true
    try {
      await code.stopAgent(review.id)
      if (sessionId.value) await chats.load(sessionId.value).catch(() => undefined)
    } catch (cause) { error.value = cause instanceof Error ? cause.message : String(cause) }
    finally { stopping.value = false }
  }

  return { work, ownFixer, planned, autoFix, workChat, setup, sending, awaiting, stopping, error, sessionId, session, busy, permissions, focusItem, send, start, answerPermission, stop }
  })
  return pinia ? useStore(pinia) : useStore()
}
