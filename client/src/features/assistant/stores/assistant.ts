import { defineStore } from 'pinia'
import { computed, ref } from 'vue'
import type {
  AssistantAgentOption,
  AssistantSessionCreateBody,
  ChatSession,
  SettingsProposal,
} from '@contracts'
import { useChatStore } from '@features/agent-chat'
import { assistantEndpoints } from '../api'
import { subscribeAssistantEvents } from '../events'

function errorMessage(cause: unknown): string {
  return cause instanceof Error ? cause.message : String(cause)
}

function sessionTime(session: ChatSession): number {
  const raw = session.last_message_at ?? session.updated_at ?? session.created_at ?? ''
  if (!raw) return 0
  const time = Date.parse(raw.includes('T') ? raw : raw.replace(' ', 'T') + 'Z')
  return Number.isFinite(time) ? time : 0
}

export const useAssistantStore = defineStore('assistant', () => {
  const open = ref(false)
  const selectedSessionId = ref('')
  const sessions = ref<ChatSession[]>([])
  const proposals = ref<Record<string, SettingsProposal>>({})
  const agents = ref<AssistantAgentOption[]>([])
  const loading = ref(false)
  const error = ref('')
  const pendingPrompt = ref<string | null>(null)
  const promptAt = ref(0)

  const chat = useChatStore()
  let initialized = false
  let initializing: Promise<void> | undefined
  let autoSelected = false
  let stopEvents: (() => void) | undefined

  const history = computed<ChatSession[]>(() => {
    const merged = new Map<string, ChatSession>()
    for (const session of sessions.value) {
      if (session.role === 'assistant') merged.set(session.id, session)
    }
    const chatSessions = Array.isArray(chat.sessions) ? chat.sessions : []
    for (const session of chatSessions) {
      if (session.role !== 'assistant') continue
      const existing = merged.get(session.id)
      if (!existing || sessionTime(session) >= sessionTime(existing)) merged.set(session.id, session)
    }
    return [...merged.values()].sort((a, b) => sessionTime(b) - sessionTime(a))
  })

  const selectedSession = computed(() => history.value.find(session => session.id === selectedSessionId.value) ?? null)
  const proposalList = computed<SettingsProposal[]>(() =>
    Object.values(proposals.value).sort((a, b) => a.created_at.localeCompare(b.created_at)))
  const attention = computed(() => history.value.some(session => session.status === 'waiting'))

  function proposalsForSession(sessionId: string): SettingsProposal[] {
    return proposalList.value.filter(proposal => proposal.session_id === sessionId)
  }

  function upsertProposal(proposal: SettingsProposal | null | undefined): void {
    if (!proposal) return
    proposals.value = { ...proposals.value, [proposal.id]: proposal }
  }

  async function loadAgents(): Promise<void> {
    try {
      agents.value = await assistantEndpoints.getAgents({ params: {} })
    } catch (cause) {
      error.value = errorMessage(cause)
    }
  }

  async function loadSessions(): Promise<void> {
    try {
      const list = await assistantEndpoints.getSessions({ params: {} })
      sessions.value = list
      for (const session of list) chat.put?.(session)
    } catch (cause) {
      error.value = errorMessage(cause)
    }
  }

  async function loadProposals(): Promise<void> {
    try {
      const list = await assistantEndpoints.getProposals({ params: {} })
      const next = { ...proposals.value }
      for (const proposal of list) next[proposal.id] = proposal
      proposals.value = next
    } catch (cause) {
      error.value = errorMessage(cause)
    }
  }

  async function initialize(force = false): Promise<void> {
    if (initialized && !force) return
    if (initializing) return initializing
    loading.value = true
    error.value = ''
    initializing = (async () => {
      await Promise.all([loadAgents(), loadSessions(), loadProposals()])
      initialized = !error.value
      if (!selectedSessionId.value && !pendingPrompt.value && !autoSelected) {
        autoSelected = true
        const latest = history.value[0]
        if (latest) selectedSessionId.value = latest.id
      }
    })().finally(() => {
      loading.value = false
      initializing = undefined
    })
    return initializing
  }

  function openDrawer(): void {
    open.value = true
    void initialize()
  }

  function closeDrawer(): void {
    open.value = false
  }

  function toggle(): void {
    if (open.value) closeDrawer()
    else openDrawer()
  }

  function newChat(): void {
    selectedSessionId.value = ''
    pendingPrompt.value = null
  }

  function selectSession(id: string): void {
    selectedSessionId.value = id
    pendingPrompt.value = null
  }

  function openWithPrompt(prompt: string): void {
    open.value = true
    selectedSessionId.value = ''
    pendingPrompt.value = prompt
    promptAt.value = Date.now()
    void initialize()
  }

  async function createSession(body: AssistantSessionCreateBody): Promise<ChatSession> {
    const session = await assistantEndpoints.createSession({ params: {}, body })
    sessions.value = [session, ...sessions.value.filter(item => item.id !== session.id)]
    chat.put?.(session)
    selectedSessionId.value = session.id
    pendingPrompt.value = null
    return session
  }

  async function applyProposal(id: string): Promise<SettingsProposal> {
    try {
      const updated = await assistantEndpoints.applyProposal({ params: { id } })
      upsertProposal(updated)
      return updated
    } catch (cause) {
      if ((cause as { status?: number } | null)?.status === 409) {
        // The server marks a stale proposal before returning 409; refresh in case the WS event was missed.
        try {
          await loadProposals()
        } catch {
          // Keep the original apply error.
        }
      }
      throw cause
    }
  }

  async function rejectProposal(id: string): Promise<SettingsProposal> {
    const updated = await assistantEndpoints.rejectProposal({ params: { id } })
    upsertProposal(updated)
    return updated
  }

  function startEvents(): () => void {
    if (stopEvents) return () => {}
    const stop = subscribeAssistantEvents({
      onProposal: proposal => upsertProposal(proposal),
      onSettingsChanged: event => {
        if (event.areas.some(area => area === 'agents' || area === 'roles')) void loadAgents()
      },
    })
    stopEvents = stop
    return () => {
      stop()
      if (stopEvents === stop) stopEvents = undefined
    }
  }

  return {
    open,
    selectedSessionId,
    sessions,
    proposals,
    agents,
    loading,
    error,
    pendingPrompt,
    promptAt,
    history,
    selectedSession,
    proposalList,
    attention,
    proposalsForSession,
    upsertProposal,
    loadAgents,
    loadSessions,
    loadProposals,
    initialize,
    openDrawer,
    closeDrawer,
    toggle,
    newChat,
    selectSession,
    openWithPrompt,
    createSession,
    applyProposal,
    rejectProposal,
    startEvents,
  }
})
