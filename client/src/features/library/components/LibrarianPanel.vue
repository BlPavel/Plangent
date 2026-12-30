<template>
  <aside class="librarian">
    <ChatTabs :items="tabs" :selected="selected" :label="'Чаты: ' + sectionLabel" @select="$event ? (selected = $event) : newChat()" @remove="remove">
      <template #actions><AppButton class="close" variant="ghost" size="xs" icon title="Скрыть панель" aria-label="Скрыть панель" @click="$emit('close')"><UIIconClose /></AppButton></template>
    </ChatTabs>

    <div v-if="selected && noProposalYet" class="nudge">
      {{ restrictions ? 'Агент пока не предложил правило.' : 'Агент пока ничего не предложил. Библиотека меняется только через карточку предложения.' }}
      <AppButton variant="link" size="md" type="button" @click="chat?.setText(restrictions ? 'Оформи это предложением правила ограничения.' : 'Оформи это предложением изменения библиотеки.')">Попросить оформить</AppButton>
    </div>

    <div class="body">
      <ChatView
        v-if="selected" ref="chat" :key="selected" :session-id="selected" :initial-content="initial?.id === selected ? initial.content : undefined"
        :cards="[proposalEvent]" :no-project-context="restrictions && isGlobal" @session="selected = $event"
      >
        <template #card="{ event }">
          <slot v-if="restrictions" name="restriction" :event="event" :discuss="discuss" />
          <ProposalCard v-else :proposal-id="event.payload.proposal_id ?? ''" @discuss="discuss" />
        </template>
      </ChatView>
      <div v-else-if="!agents.agents.length" class="empty">
        <div class="empty-title">Нет агентов</div>
        <div class="empty-text">{{ restrictions ? 'Добавьте агента в настройках, чтобы составлять ограничения вместе с ним.' : 'Добавьте агента в настройках, чтобы записывать инструкции вместе с ним.' }}</div>
        <AppButton size="sm" @click="router.push('/settings')">Открыть настройки</AppButton>
      </div>
      <NewChatPanel
        v-else
        :draft-key="newChatDraftKey"
        :project-id="restrictions && isGlobal ? '' : projectId"
        :default-agent-id="defaultAgentId"
        :initial-text="startText"
        :title="restrictions ? 'Настройка ограничений' : 'Запись инструкций'"
        :text="restrictions ? restrictionIntro : 'Опишите, что нужно: новый скилл, правило после ошибки агента, команда. Агент изучит библиотеку и код (только чтение) и предложит изменение — вы проверите его и примените.'"
        :placeholder="restrictions ? 'Например, запрети агентам читать README.md' : 'Например: нужен скилл про то, как у нас устроены диалоги'"
        fixed-policy="read-only"
        :busy="creating"
        :error="error"
        @start="create"
      />
    </div>
  </aside>
</template>

<script setup lang="ts">
import { IconClose as UIIconClose } from '@shared/ui/icons'
import { agentChatEndpoints } from '@features/agent-chat'

import { computed, ref, watch } from 'vue'
import { useRouter } from 'vue-router'
import { useAppStore } from '@core/stores/app'
import { useDraftsStore } from '@core/stores/drafts'
import { useAgentsStore } from '@features/agents'
import { ChatTabs, ChatView, NewChatPanel, useChatStore, type NewChatRequest, type ContentBlock } from '@features/agent-chat'
import AppButton from '@shared/ui/AppButton.vue'
import { useLibraryStore } from '../stores/library'
import ProposalCard from './ProposalCard.vue'
import type { LibraryScope } from '@contracts'
import { librarySection, librarySectionForType } from '../../../../../common/library-registry'

/** `request` starts a new chat with the developer's wish already written (the «Изменить с агентом» buttons). */
const props = defineProps<{ projectId: string; libraryScope?: LibraryScope; section?: string; defaultAgentId?: string | null; request?: { text: string; at: number } | null }>()
defineEmits<{ close: [] }>()
const chats = useChatStore(), agents = useAgentsStore(), library = useLibraryStore(), app = useAppStore(), router = useRouter()
const selected = ref(''), creating = ref(false), error = ref('')
const initial = ref<{ id: string; content: ContentBlock[] } | null>(null)
const chat = ref<InstanceType<typeof ChatView> | null>(null)
const startText = ref('')
const drafts = useDraftsStore()
const isGlobal = computed(() => props.libraryScope === 'global')
const restrictions = computed(() => props.section === 'restrictions')
const proposalEvent = computed(() => restrictions.value ? 'propose_restriction_rule' : 'propose_library_change')
const restrictionIntro = computed(() => isGlobal.value
  ? 'Опишите, какие действия нужно ограничить во всех проектах. Проверьте и примените предложенные правила.'
  : 'Опишите, какие действия нужно ограничить. Агент может изучить файлы проекта, чтобы подобрать шаблоны. Правила вступят в силу после вашего подтверждения.')
const newChatDraftKey = computed(() => `project:${restrictions.value && isGlobal.value ? 'global' : props.projectId}:librarian-chat:${props.libraryScope ?? 'project'}:${props.section ?? 'items'}`)
watch(() => props.request?.at, () => { if (props.request) { startText.value = props.request.text; newChat() } }, { immediate: true })
function discuss(text: string) { chat.value?.setText(text) }

function newChat() {
  const draft = drafts.drafts[newChatDraftKey.value] as { text: string; attachments: unknown[] } | undefined
  if (draft && !draft.text && !draft.attachments.length) drafts.clear(newChatDraftKey.value)
  selected.value = ''
}

function sessionSection(id: string, metadata: Record<string, unknown>): string {
  if (typeof metadata.library_section === 'string') return metadata.library_section
  // Older chats can be assigned only when their saved proposals identify one section.
  const sections = new Set(library.proposalsFor({ sessionId: id }).map(p => {
    return librarySectionForType(props.libraryScope ?? 'project', p.type) ?? p.type
  }))
  return sections.size === 1 ? [...sections][0] : 'items'
}
// A project or group shows only its own chats; global settings show all global ones, whichever project gave the agent its code.
const sessions = computed(() => chats.sessions.filter(s => s.role === 'librarian' && (isGlobal.value || s.project_id === props.projectId) && (s.metadata.library_scope ?? 'project') === (props.libraryScope ?? 'project') && sessionSection(s.id, s.metadata) === (props.section ?? 'items')))
// «Скиллы 1», «Скиллы 2»: a chat is named after the section it works on, not after what was asked.
const sectionLabel = computed(() => restrictions.value ? 'Ограничения' : librarySection(props.libraryScope ?? 'project', props.section ?? 'items')?.title ?? 'Запись')
const tabs = computed(() => sessions.value.map((session, i) => ({ id: session.id, name: `${sectionLabel.value} ${i + 1}`, title: session.title, status: session.status, count: pendingIn(session.id) })))
function pendingIn(sessionId: string) {
  if (!restrictions.value) return library.proposalsFor({ sessionId }).filter(p => p.status === 'pending').length
  const events = chats.snapshots[sessionId]?.events ?? []
  const resolved = new Set(events.map(e => e.payload.restrictionResolution?.proposalSeq))
  return events.filter(e => e.type === proposalEvent.value && !resolved.has(e.seq)).length
}

// The latest librarian chat opens by default; a new one starts from the start screen.
watch(() => props.projectId, id => {
  const proposalLoad = restrictions.value ? Promise.resolve() : library.loadProposals(id)
  void Promise.all([chats.connect(), proposalLoad]).then(async () => {
    // Global chats of other projects bring their proposals along.
    if (isGlobal.value && !restrictions.value) await Promise.all([...new Set(sessions.value.map(s => s.project_id).filter((p): p is string => typeof p === 'string'))].filter(p => p !== id).map(p => library.loadProposals(p)))
    if (props.projectId === id) selected.value = startText.value ? '' : sessions.value[0]?.id ?? ''
  }).catch(e => app.toast(String(e), 'error'))
}, { immediate: true })
watch(selected, id => { if (initial.value && initial.value.id !== id) initial.value = null })

// After a finished turn with an answer but no proposal the agent may have only talked; offer to ask for one.
const noProposalYet = computed(() => {
  const snap = chats.snapshots[selected.value]
  if (!snap || ['thinking', 'starting'].includes(snap.session.status)) return false
  return snap.events.some(e => e.type === 'assistant') && (restrictions.value
    ? !snap.events.some(e => e.type === proposalEvent.value)
    : !library.proposalsFor({ sessionId: selected.value }).length)
})

async function create({ content, ...options }: NewChatRequest) {
  creating.value = true
  error.value = ''
  try {
    const session = await agentChatEndpoints.postAgentSessions({ params: {  }, body: { project_id: props.projectId, role: 'librarian', ...options, library_scope: props.libraryScope, library_section: props.section ?? 'items' } })
    chats.put(session)
    initial.value = { id: session.id, content }
    selected.value = session.id
    drafts.clear(newChatDraftKey.value)
  } catch (e) { error.value = e instanceof Error ? e.message : String(e) }
  finally { creating.value = false }
}

async function remove(id: string, name: string) {
  const session = sessions.value.find(s => s.id === id)
  if (!session || !(await app.confirm(`Удалить чат «${name}»? Применённые ${restrictions.value ? 'правила останутся в настройках' : 'изменения останутся в библиотеке'}.`, { confirmLabel: "Удалить", danger: true }))) return
  try { await chats.remove(session.id); if (selected.value === id) selected.value = sessions.value[0]?.id ?? '' }
  catch (e) { app.toast(String(e), 'error') }
}
</script>

<style scoped>
.librarian { display: flex; flex-direction: column; min-height: 0; min-width: 0; height: 100%; background: var(--bg); }
.close { align-self: center; }

.nudge { padding: 8px var(--sp-4); font-size: var(--fs-sm); color: var(--text-muted); background: var(--bg2); border-bottom: 1px solid var(--border); flex-shrink: 0; }
.link { background: none; border: none; padding: 0; margin-left: 4px; font: inherit; color: var(--blue-hover); cursor: pointer; }
.link:hover { text-decoration: underline; }

.body { flex: 1; min-height: 0; display: flex; flex-direction: column; }
.empty { margin: auto; max-width: 340px; text-align: center; display: flex; flex-direction: column; align-items: center; gap: 8px; padding: var(--sp-6); }
.empty-title { font-size: var(--fs-lg); font-weight: 600; }
.empty-text { font-size: var(--fs-md); color: var(--text-muted); }
</style>
