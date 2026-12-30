<template>
  <section v-if="snap" class="chat" :class="{ 'chat-start': starting }">
    <header v-if="!starting" class="chat-head">
      <div class="chat-title">
        <strong :title="snap.session.title">{{ snap.session.title }}</strong>
        <span v-if="agentName" class="chat-agent">{{ agentName }}</span>
      </div>
      <AppBadge dot :tone="statusTone(snap.session.status)">{{ statusLabel(snap.session.status) }}</AppBadge>
      <slot name="actions" />
    </header>

    <div v-if="snap.session.status === 'error'" class="chat-error" role="alert">
      <span class="chat-error-text">{{ error || snap.session.reason || 'Агент завершился с ошибкой' }}</span>
      <AppButton size="xs" variant="ghost" :disabled="retrying" @click="retry">Повторить</AppButton>
    </div>
    <div v-else-if="snap.session.status === 'waiting' && snap.session.reason && !snap.permissions.length" class="banner banner-wait">
      <div class="banner-text">{{ snap.session.reason }}</div>
    </div>

    <div ref="feed" class="feed" @scroll="trackScroll">
      <div ref="inner" class="feed-inner">
        <div v-if="starting" class="feed-empty">
          <div class="feed-empty-title">Что сделать агенту?</div>
          <div class="feed-empty-text">Подробности, файлы через <kbd>@</kbd>, скриншоты. Агент начнёт работу после первого сообщения.</div>
        </div>
        <div v-else-if="!rows.length && !pending.length" class="feed-empty">
          <div class="feed-empty-title">{{ snap.session.status === 'starting' ? 'Подключаемся к агенту…' : 'С чего начнём?' }}</div>
          <div class="feed-empty-text">Опишите задачу. Введите <kbd>@</kbd>, чтобы сослаться на файл проекта, или <kbd>/</kbd> для команд агента.</div>
        </div>

        <div v-if="hiddenCount" class="earlier">
          <AppButton size="xs" variant="subtle" type="button" @click="showEarlier">Показать более ранние сообщения ({{ hiddenCount }})</AppButton>
        </div>
        <div v-for="row in visibleRows" :key="row.seq" v-memo="[row, row.payload]" class="chat-row">
          <template v-if="row.type === 'user' && answerSeqs.has(row.seq)" />
          <div v-else-if="row.type === 'user'" class="msg-user">
            <div class="bubble">
              <div v-if="row.payload.text" class="bubble-text"><template v-for="(part, i) in withMentions(row.payload.text)" :key="i"><span v-if="part.mention" class="mention">{{ part.text }}</span><template v-else>{{ part.text }}</template></template></div>
              <div v-if="extras(row).length" class="bubble-extras">
                <span v-for="(extra, i) in extras(row)" :key="i" class="extra">{{ extra }}</span>
              </div>
            </div>
          </div>
          <div v-else-if="row.type === 'assistant'" class="msg-agent">
            <MessageMarkdown :text="String(row.payload.text ?? '')" :live="row.live" />
          </div>
          <details v-else-if="row.type === 'thought'" class="thought" :open="row.live">
            <summary>
              <svg viewBox="0 0 16 16" fill="none"><path d="M8 2.5a4 4 0 0 0-2.5 7.1V11h5V9.6A4 4 0 0 0 8 2.5zM6 13.5h4" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round" /></svg>
              {{ row.live ? 'Размышляет…' : 'Размышления' }}
            </summary>
            <MessageMarkdown class="thought-body" :text="String(row.payload.text ?? '')" :live="row.live" />
          </details>
          <div v-else-if="row.type === 'save_section'" class="card notice">
            <MessageMarkdown :text="String(row.payload.summary ?? '') + ' ' + String(row.payload.link ?? '')" />
          </div>
          <InterviewCard
            v-else-if="row.type === 'interview_questions' && row.payload.questions?.length"
            :session-id="sessionId"
            :seq="row.seq"
            :round="row.payload as InterviewRound"
            :sent="interview.sent.get(row.seq)?.answers ?? sending.get(row.seq)?.answers ?? null"
            :finished="interview.sent.get(row.seq)?.finish ?? sending.get(row.seq)?.finish"
            :closed="row.seq !== interview.latest"
            :clarified="interview.clarified.get(row.seq)"
            :submit="(answers, finish) => answerRound(row, answers, finish)"
          />
          <slot v-else-if="cards?.includes(row.type)" name="card" :event="row" />
          <template v-else-if="row.type === 'tool_call' && String(row.payload.title ?? '').endsWith('ask_interview_questions')" />
          <ToolCallCard v-else-if="row.type === 'tool_call'" :call="row.payload" />
          <component v-else-if="row.type === 'git_action_progress'" :is="row.payload.output?.trim() ? 'details' : 'div'" class="card git-progress">
            <component :is="row.payload.output?.trim() ? 'summary' : 'div'" class="card-label git-progress-head">
              Git · {{ row.payload.state === 'finished' ? 'завершено' : 'выполняется' }}
              <UIIconChevronRight v-if="row.payload.output?.trim()" class="git-progress-chevron" aria-hidden="true" />
            </component>
            <pre v-if="row.payload.output?.trim()" class="notice-text git-progress-output">{{ row.payload.output }}</pre>
          </component>
          <div v-else-if="row.type === 'plan'" class="card plan">
            <div class="card-label">План</div>
            <div v-for="(entry, index) in row.payload.entries" :key="index" class="plan-entry" :class="entry.status">
              <span class="plan-check" />
              <span>{{ entry.content }}</span>
            </div>
          </div>
          <div v-else-if="row.type === 'notice'" class="notice-line">{{ row.payload.text }}</div>
          <div v-else-if="NOTICES[row.type]" class="card notice" :class="row.type">
            <div class="card-label">{{ NOTICES[row.type] }}</div>
            <div class="notice-text">{{ row.payload.summary ?? row.payload.question ?? row.payload.note ?? row.payload.text ?? '' }}</div>
          </div>
        </div>

        <div v-for="item in pending" :key="item.id" class="msg-user pending">
          <div class="bubble"><div class="bubble-text">{{ item.text || 'Вложение' }}</div></div>
        </div>

        <div v-if="showTyping" class="typing-dots"><span /><span /><span /></div>

        <div v-for="permission in snap.permissions" :key="permission.permissionId" class="card permission">
          <div class="card-label">Нужно разрешение</div>
          <div v-if="permissionRuleTitle(permission)" class="permission-rule">
            <AppBadge tone="warning">Правило ограничения: {{ permissionRuleTitle(permission) }}</AppBadge>
          </div>
          <div class="permission-title">{{ permission.toolCall.title }}</div>
          <div class="permission-actions">
            <AppButton
              v-for="option in permission.options"
              :key="option.optionId"
              size="sm"
              :variant="option.kind === 'allow_once' ? 'primary' : option.kind?.startsWith('reject') ? 'danger-ghost' : 'ghost'"
              @click="action('permission', { permissionId: permission.permissionId, optionId: option.optionId })"
            >{{ option.name }}</AppButton>
          </div>
        </div>
      </div>
    </div>

    <div class="dock">
      <div class="dock-inner">
        <div v-if="snap.queue.length" class="queue">
          <div v-for="queued in snap.queue" :key="queued.id" class="queue-item">
            <span class="queue-label">В очереди</span>
            <span class="queue-text">{{ queueText(queued.content) }}</span>
            <AppButton size="xs" variant="subtle" @click="editQueue(queued)">Изменить</AppButton>
            <AppButton size="xs" variant="subtle" @click="removeQueue(queued.id)">Убрать</AppButton>
          </div>
        </div>
        <ChatComposer
          v-if="!noComposer"
          ref="composer"
          :project-id="noProjectContext ? '' : snap.session.project_id ?? ''"
          :workspace-id="workspaceId"
          :draft-key="`session:${sessionId}`"
          :commands="commands"
          :busy="thinking"
          @send="send"
          @cancel="action('cancel')"
          @error="error = $event"
        >
          <template #tools>
            <AppButton v-if="canUseGit" type="button" variant="subtle" size="xs" :pressed="gitForTurn" title="Разрешить Git-действия на один ход" @click="gitForTurn = !gitForTurn">Git</AppButton>
          </template>
          <template #status>
            <UsageMeter :agent-id="snap.session.agent_id" :model="usageModel" :usage="usage" />
          </template>
        </ChatComposer>
        <AgentSettingsBar
          :policy="snap.session.policy"
          :selects="selects"
          :locked="locked"
          :busy="busy"
          :agents="chatAgentOptions"
          :agent="snap.session.agent_id"
          @agent="agentChanged"
          @policy="policyChanged"
          @change="changeOption"
        />
        <div v-if="error && snap.session.status !== 'error'" class="dock-error" role="alert">{{ error }} <AppButton variant="subtle" size="xs" icon aria-label="Закрыть" @click="error = ''"><UIIconClose /></AppButton></div>
      </div>
    </div>
  </section>
  <AppEmptyState v-else>{{ error || 'Загрузка чата…' }}</AppEmptyState>
</template>

<script setup lang="ts">
import AppEmptyState from '@shared/ui/AppEmptyState.vue'
import AppBadge from '@shared/ui/AppBadge.vue'
import { IconChevronRight as UIIconChevronRight, IconClose as UIIconClose } from '@shared/ui/icons'
import { agentChatEndpoints } from '../api'

import { computed, ref, watch, nextTick, onBeforeUnmount } from 'vue'
import { useAgentsStore, permissionPolicy } from '@features/agents'
import { useProjectsStore } from '@features/projects'
import AppButton from '@shared/ui/AppButton.vue'
import ChatComposer, { type ContentBlock } from './ChatComposer.vue'
import { MessageMarkdown } from '@shared/markdown'
import ToolCallCard from './ToolCallCard.vue'
import InterviewCard from './InterviewCard.vue'
import { answersMessage, clarifiedQuestions, sentAnswers, type InterviewRound } from '../utils/interview'
import type { InterviewAnswer } from '@contracts'
import UsageMeter, { type UsageInfo } from './UsageMeter.vue'
import AgentSettingsBar from './AgentSettingsBar.vue'
import { agentSelects, type AgentOptionsSource, type AgentSelect } from '../utils/agent-options'
import { mergeCommands, type ChatCommand } from '../utils/commands'
import { useChatStore, statusLabel, statusTone, type ChatEvent} from '../stores/sessions'

// `cards`: event types the host feature renders itself through the `card` slot (e.g. library proposals).
interface ChatAgentOption { value: string; label: string; description?: string; disabled?: boolean }
const props = defineProps<{ sessionId: string; workspaceId?: string | null; initialContent?: ContentBlock[]; /** Git actions are allowed for the initial message. */ initialGit?: boolean; cards?: string[]; noProjectContext?: boolean; /** Messages are written elsewhere (e.g. a batch of review questions): no input field. */ noComposer?: boolean; /** The host awaits the first request: no head, the prompt is centered until the conversation starts. */ start?: boolean; /** Host-filtered agent choices (e.g. the Assistant compatibility list). */ agentOptions?: ChatAgentOption[] }>()
defineEmits<{ session: [id: string] }>()
defineExpose({ setText: (text: string) => composer.value?.setText(text) })
const store = useChatStore()
const agents = useAgentsStore()
const projects = useProjectsStore()
const gitForTurn = ref(false)
const snap = computed(() => store.snapshots[props.sessionId])
const CHAT_INITIAL_ROWS = 120
const CHAT_PAGE_ROWS = 80
const windowStart = ref(0)
// A chat opened from history renders its latest page first; a live chat growing from
// the start keeps every row. Older loaded rows stay visible when the snapshot refreshes.
watch(snap, (value, previous) => {
  if (!value) { windowStart.value = 0; return }
  if (!previous || previous.session.id !== value.session.id) {
    windowStart.value = Math.max(0, (value.events?.length ?? 0) - CHAT_INITIAL_ROWS)
  }
}, { immediate: true })
const canUseGit = computed(() => !!snap.value && ['chat', 'task-chat', 'errand'].includes(snap.value.session.role) && !snap.value.session.metadata.branch_review && !snap.value.session.metadata.mr_private && projects.byId(snap.value.session.project_id)?.kind === 'project')
const error = ref('')
const retrying = ref(false)
const feed = ref<HTMLElement>(), inner = ref<HTMLElement>(), composer = ref<InstanceType<typeof ChatComposer>>()
const pending = ref<{ id: number; text: string }[]>([])
let follow = true
let pendingId = 0

const NOTICES: Record<string, string> = { notice: 'Сессия перезапущена', complete_step: 'Шаг завершён', request_help: 'Агенту нужна помощь', report_progress: 'Прогресс', submit_plan: 'План', delete_section: 'Раздел анализа удалён' }

interface PermissionWithRule { permissionId: string; restrictionRule?: { title?: string } }
function permissionRuleTitle(permission: PermissionWithRule): string {
  return permission.restrictionRule?.title ?? ''
}

const agentList = computed(() => agents.agents.filter(a => a.active || a.id === snap.value?.session.agent_id).map(a => ({ value: a.id, label: a.name })))
const chatAgentOptions = computed(() => props.agentOptions ?? (['errand', 'queue-orchestrator'].includes(snap.value?.session.role ?? '') ? agentList.value : undefined))
const agentName = computed(() => agents.agents.find(a => a.id === snap.value?.session.agent_id)?.name
  ?? (snap.value?.session.metadata.deletedAgentName ? `${snap.value.session.metadata.deletedAgentName} (удалён)` : ''))
const busy = computed(() => ['thinking', 'starting'].includes(snap.value?.session.status ?? ''))
const thinking = computed(() => snap.value?.session.status === 'thinking')
const commands = computed(() => {
  const own = snap.value?.commands ?? []
  const agent = ([...(snap.value?.events ?? [])].reverse().find(e => e.type === 'available_commands_update')?.payload.availableCommands ?? []) as ChatCommand[]
  return mergeCommands(agent, own)
})
interface SessionMeta extends AgentOptionsSource { usage?: UsageInfo; preferredMode?: string; preferredConfig?: Record<string, string> }
const meta = computed(() => (snap.value?.session.metadata ?? {}) as SessionMeta)
const cachedOptions = computed(() => {
  const value = snap.value ? store.agentOptions?.[snap.value.session.agent_id] : undefined
  return value && !('error' in value) ? value : null
})
// Planning/review steps pin the session read-only until execution starts.
const locked = computed(() => snap.value?.session.policy === 'read-only' && snap.value?.session.role !== 'chat')
const selects = computed(() => {
  const own = agentSelects(meta.value)
  // A new session reports its models, modes and reasoning levels only when its agent starts.
  // Until then keep the choices picked in the new-chat screen from the agent's reported options.
  const cached = !own.length
  const base = cached ? agentSelects(cachedOptions.value) : own
  const pending = !snap.value?.events.length
  return base.map(select => {
    if (select.kind === 'model') {
      // session.model may be an alias the agent reports differently; prefer a value that is actually listed.
      const listed = [snap.value?.session.model, select.current].find(v => v && select.options.some(o => o.value === v))
      return { ...select, current: listed ?? select.current }
    }
    const preferred = select.kind === 'mode' ? meta.value.preferredMode : meta.value.preferredConfig?.[select.configId]
    const chosen = preferred && select.options.some(o => o.value === preferred) ? preferred : undefined
    if (cached && select.kind === 'mode') {
      return { ...select, current: chosen ?? '', options: [{ value: '', label: 'Автоматически', description: 'Режим определяется выбранными разрешениями сессии' }, ...select.options] }
    }
    if (chosen && (cached || pending)) return { ...select, current: chosen }
    return select
  })
})
watch(() => snap.value?.session.agent_id, agentId => {
  if (agentId && !agentSelects(meta.value).length && !store.agentOptions?.[agentId]) void store.fetchAgentOptions?.(agentId)
}, { immediate: true })

const usageModel = computed(() => {
  const select = selects.value.find(s => s.kind === 'model')
  return select?.options.find(o => o.value === select.current)?.label ?? snap.value?.session.model
})
const usage = computed(() => meta.value.usage ?? null)

type Row = ChatEvent & { live?: boolean }
interface CommittedRows {
  events: ChatEvent[]
  built: number
  rows: Row[]
  tools: Map<unknown, Row>
  operations: Map<unknown, Row>
}
let committedCache: CommittedRows | null = null

function appendCommitted(cache: CommittedRows, event: ChatEvent): void {
  if (event.type === 'tool_call_update') {
    const tool = cache.tools.get(event.payload.toolCallId)
    if (tool) tool.payload = { ...tool.payload, ...event.payload }
    return
  }
  const row: Row = { ...event, payload: { ...event.payload } }
  if (event.type === 'git_action_progress') {
    const operation = cache.operations.get(event.payload.operationId)
    if (operation) {
      operation.payload = { ...operation.payload, ...event.payload, output: (operation.payload.output ?? '') + (event.payload.output ?? '') }
      return
    }
    cache.operations.set(event.payload.operationId, row)
  } else if (event.type === 'restriction_proposal_resolved') {
    // The proposal card reflects the decision; it has no separate chat row.
    return
  } else if (event.type === 'plan') {
    const old = cache.rows.findIndex(entry => entry.type === 'plan')
    if (old >= 0) cache.rows.splice(old, 1)
  } else if (event.type === 'tool_call' && !cache.tools.has(event.payload.toolCallId)) {
    cache.tools.set(event.payload.toolCallId, row)
  }
  cache.rows.push(row)
  if (event.type === 'permission_result' && event.payload.gitReason) {
    const tool = cache.tools.get(event.payload.toolCallId)
    if (tool) tool.payload = { ...tool.payload, gitReason: event.payload.gitReason }
  }
}

// Committed events only append, so each row is built once and keeps its identity:
// `v-memo` then repaints just the changed tool call or the streaming answer, not the
// whole conversation, while an agent works in a long chat.
const committedRows = computed<Row[]>(() => {
  const events = (snap.value?.events ?? []) as ChatEvent[]
  let cache = committedCache
  if (!cache || cache.events !== events) {
    cache = { events, built: 0, rows: [], tools: new Map(), operations: new Map() }
    committedCache = cache
  }
  for (; cache.built < events.length; cache.built++) appendCommitted(cache, events[cache.built])
  // A fresh array reference notifies the view; row objects keep their identity for `v-memo`.
  return cache.rows.slice()
})
const rows = computed(() => {
  // The in-flight chunk becomes a row keyed by the seq its final event will get, so the same
  // component instance keeps typing when the message is committed — no jump at the end.
  const streaming = snap.value?.streaming
  if (!streaming?.text) return committedRows.value
  const seq = (snap.value!.events[snap.value!.events.length - 1]?.seq ?? 0) + 1
  return [...committedRows.value, { seq, session_id: props.sessionId, type: streaming.type === 'thought' ? 'thought' : 'assistant', payload: { text: streaming.text }, live: true } as Row]
})
const effectiveWindowStart = computed(() => Math.min(windowStart.value, Math.max(0, rows.value.length - CHAT_INITIAL_ROWS)))
const visibleRows = computed(() => {
  const start = effectiveWindowStart.value
  return start > 0 ? rows.value.slice(start) : rows.value
})
const hiddenCount = computed(() => effectiveWindowStart.value)
// Interview answers are a user message whose text block carries `_meta.plangent_interview`: the round's card shows
// them, so the message itself is not repeated as a bubble. Only the newest round can still be answered.
const interview = computed(() => {
  const events = snap.value?.events ?? []
  const sent = sentAnswers(events)
  return { sent, clarified: clarifiedQuestions(events, sent), latest: [...events].reverse().find(e => e.type === 'interview_questions')?.seq ?? -1 }
})
const answerSeqs = computed(() => new Set([...interview.value.sent.values()].map(s => s.userSeq)))
// Answers accepted by the server but not in the history yet (the agent is finishing its turn: they wait in the queue).
const sending = ref(new Map<number, { answers: InterviewAnswer[]; finish: boolean }>())
async function answerRound(row: Row, answers: InterviewAnswer[], finish: boolean) {
  try {
    error.value = ''; follow = true
    await agentChatEndpoints.postAgentSessionsByIdByAction({ params: { id: props.sessionId, action: 'prompt' }, body: { content: [answersMessage(row.seq, row.payload as InterviewRound, answers, finish)] } })
    sending.value.set(row.seq, { answers, finish })
    await store.load(props.sessionId)
    return true
  } catch (e) { error.value = String(e); return false }
}
const hasConversation = computed(() => rows.value.some(r => r.type === 'user' && r.payload.text))
const starting = computed(() => !!props.start && !hasConversation.value && !pending.value.length)
const showTyping = computed(() => (busy.value || pending.value.length > 0) && !rows.value[rows.value.length - 1]?.live && !snap.value?.permissions.length)

function withMentions(text: string) {
  return text.split(/((?:^|(?<=\s))@\S+)/).filter(Boolean).map(part => ({ text: part, mention: part.startsWith('@') }))
}
const briefingLabel = computed(() => {
  if (props.noProjectContext) return 'контекст чата'
  const session = snap.value?.session
  if (session?.task_id) return 'контекст задачи'
  switch (projects.byId(session?.project_id)?.kind) {
    case 'project': return 'контекст проекта'
    case 'group': return 'контекст группы'
    case 'source': return 'контекст источника'
    default: return 'контекст чата'
  }
})
function extras(row: Row) {
  const content = (row.payload as { content?: { type: string; name?: string; resource?: { uri?: string } }[] }).content ?? []
  const files = content.flatMap(c => c.type === 'image' ? ['🖼 изображение'] : c.type === 'resource' ? ['📎 ' + decodeURIComponent(c.resource?.uri?.split('/').pop() ?? 'файл')] : [])
  return row.payload.briefing ? ['📋 ' + briefingLabel.value, ...files] : files
}

// ── Scrolling: stick to the bottom while the user hasn't scrolled up ───────
function scrollDown() { if (follow && feed.value) feed.value.scrollTop = feed.value.scrollHeight }
let expandingEarlier = false
async function showEarlier() {
  if (expandingEarlier || effectiveWindowStart.value <= 0) return
  expandingEarlier = true
  const el = feed.value
  const beforeHeight = el?.scrollHeight ?? 0
  const beforeTop = el?.scrollTop ?? 0
  windowStart.value = Math.max(0, effectiveWindowStart.value - CHAT_PAGE_ROWS)
  await nextTick()
  if (el) el.scrollTop = beforeTop + (el.scrollHeight - beforeHeight)
  expandingEarlier = false
}
function trackScroll() {
  const el = feed.value!
  if (!expandingEarlier && el.scrollTop < 80 && hiddenCount.value) { void showEarlier(); return }
  follow = el.scrollHeight - el.scrollTop - el.clientHeight < 80
}
const observer = new ResizeObserver(scrollDown)
watch(inner, (el, old) => { if (old) observer.unobserve(old); if (el) observer.observe(el) })
onBeforeUnmount(() => observer.disconnect())

watch(() => props.sessionId, async id => {
  gitForTurn.value = false
  error.value = ''
  pending.value = []
  sending.value = new Map()
  follow = true
  await store.connect()
  try { await store.load(id) } catch (e) { error.value = String(e); return }
  await nextTick()
  scrollDown()
  if (props.initialContent?.length && !snap.value?.events.some(e => e.type === 'user')) { gitForTurn.value = !!props.initialGit; void send(props.initialContent) }
  else composer.value?.focus()
}, { immediate: true })

// A finished (or failed) turn is when limits actually move, so refresh them right away.
watch(thinking, (now, before) => { if (before && !now && snap.value) void store.fetchLimits(snap.value.session.agent_id, true) })

// The real user event usually arrives over the socket before the POST resolves.
watch(() => snap.value?.events.length ?? 0, (count, before) => {
  if (pending.value.length && count > before && snap.value!.events.slice(before).some(e => e.type === 'user')) pending.value.shift()
})

async function action(name: string, body: import('@contracts').AgentSessionsPOSTIdActionBody = {}) {
  try { error.value = ''; await agentChatEndpoints.postAgentSessionsByIdByAction({ params: { id: props.sessionId, action: name }, body: body }); await store.load(props.sessionId) }
  catch (e) { error.value = String(e) }
}
async function retry() {
  if (retrying.value) return
  retrying.value = true
  try { await action('retry') }
  finally { retrying.value = false }
}
async function send(content: ContentBlock[]) {
  const gitAllowed = canUseGit.value && gitForTurn.value
  gitForTurn.value = false
  const item = { id: ++pendingId, text: content.filter(c => c.type === 'text').map(c => String(c.text)).join('\n') }
  follow = true
  if (!thinking.value) pending.value.push(item) // a prompt sent mid-turn shows up in the queue instead
  try { error.value = ''; await agentChatEndpoints.postAgentSessionsByIdByAction({ params: { id: props.sessionId, action: "prompt" }, body: { content, ...(gitAllowed ? { gitForTurn: true } : {}) } }); await store.load(props.sessionId) }
  catch (e) { error.value = String(e); if (item.text) void composer.value?.setText(item.text) }
  finally { pending.value = pending.value.filter(p => p.id !== item.id) }
}
async function policyChanged(value: string) {
  try { store.put(await agentChatEndpoints.patchAgentSessionsById({ params: { id: props.sessionId }, body: { policy: permissionPolicy(value) } })) } catch (e) { error.value = String(e) }
}
function agentChanged(value: string) { void action('agent', { agent_id: value }) }
function changeOption(select: AgentSelect, value: string) {
  if (select.kind === 'model') void action('model', { model: value })
  else if (select.kind === 'mode') void action('mode', { mode: value })
  else void action('config', { configId: select.configId, value })
}
function queueText(content: string) { try { const value = JSON.parse(content); return (Array.isArray(value) ? value : value.content).map((c: { text?: string }) => c.text ?? '[вложение]').join(' ') } catch { return content } }
async function removeQueue(id: string) { await agentChatEndpoints.deleteAgentSessionsByIdQueueByPromptId({ params: { id: props.sessionId, promptId: id } }); await store.load(props.sessionId) }
async function editQueue(item: { id: string; content: string }) { void composer.value?.setText(queueText(item.content)); await removeQueue(item.id) }
</script>

<style scoped>
.chat { display: flex; flex-direction: column; height: 100%; min-height: 0; background: var(--bg); }

.chat-head { display: flex; align-items: center; gap: var(--sp-3); height: 48px; padding: 0 var(--sp-5); border-bottom: 1px solid var(--border); flex-shrink: 0; }
.chat-title { flex: 1; min-width: 0; display: flex; align-items: baseline; gap: var(--sp-2); }
.chat-title strong { font-size: var(--fs-base); font-weight: 600; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.chat-agent { font-size: var(--fs-sm); color: var(--text-faint); white-space: nowrap; }

.banner { display: flex; align-items: center; gap: var(--sp-2); padding: 10px var(--sp-4); font-size: var(--fs-md); border-bottom: 1px solid var(--border); flex-shrink: 0; }
.banner-text { flex: 1; min-width: 0; overflow-wrap: anywhere; max-height: 90px; overflow-y: auto; }
/* As wide as the feed and the composer (820px column), not the whole panel. */
.chat-error { display: flex; align-items: center; gap: var(--sp-2); width: calc(100% - 2 * var(--sp-5)); max-width: calc(820px - 2 * var(--sp-5)); margin: var(--sp-2) auto; padding: var(--sp-1) var(--sp-2); border: 1px solid var(--border); border-radius: var(--radius-sm); font-size: var(--fs-sm); color: var(--danger-hover); flex-shrink: 0; }
.chat-error-text { flex: 1; min-width: 0; max-height: 3lh; overflow-y: auto; overflow-wrap: anywhere; }
.chat-error > :last-child { flex-shrink: 0; }
.banner-wait { background: var(--warning-soft); color: var(--warning-text); }

.feed { flex: 1; min-height: 0; overflow-y: auto; }
.feed-inner { max-width: 820px; margin: 0 auto; padding: var(--sp-6) var(--sp-5) var(--sp-4); display: flex; flex-direction: column; gap: 14px; }
.chat-row { min-width: 0; }
.chat-row:empty { display: none; }
.earlier { display: flex; justify-content: center; }

.feed-empty { margin: 12vh auto 0; max-width: 420px; text-align: center; }
/* The first request of an errand: the prompt sits in the middle of the screen instead of the bottom edge. */
.chat-start { justify-content: center; }
.chat-start .feed { flex: 0 0 auto; overflow: visible; }
.chat-start .feed-empty { margin: 0; max-width: none; text-align: center; }
.chat-start .feed-inner { padding-bottom: var(--sp-3); }
.feed-empty-title { font-size: var(--fs-xl); font-weight: 600; margin-bottom: 6px; }
.feed-empty-text { font-size: var(--fs-md); color: var(--text-muted); line-height: 1.6; }
kbd { font-family: inherit; font-size: var(--fs-xs); padding: 1px 5px; border: 1px solid var(--border-strong); border-radius: var(--radius-4); background: var(--bg3); }

.msg-user { display: flex; justify-content: flex-end; }
.bubble { max-width: 82%; padding: 9px 14px; background: var(--bg3); border: 1px solid var(--border); border-radius: var(--radius-14) 14px 4px 14px; }
.bubble-text { white-space: pre-wrap; overflow-wrap: anywhere; font-size: var(--fs-base); line-height: 1.55; }
.bubble-extras { display: flex; flex-wrap: wrap; gap: 4px; margin-top: 6px; }
.extra { font-size: var(--fs-sm); color: var(--text-muted); padding: 1px 7px; border-radius: var(--radius-pill); background: var(--bg2); border: 1px solid var(--border); }
.mention { color: var(--blue-hover); background: var(--blue-soft); border-radius: var(--radius-4); padding: 0 3px; font-family: var(--font-mono); font-size: var(--fs-md); }
.pending .bubble { opacity: 0.6; }

.msg-agent { padding: 0 2px; }

.thought { color: var(--text-muted); }
.thought summary { display: inline-flex; align-items: center; gap: 6px; font-size: var(--fs-md); cursor: pointer; list-style: none; user-select: none; padding: 2px 0; }
.thought summary::-webkit-details-marker { display: none; }
.thought summary:hover { color: var(--text); }
.thought summary svg { width: 14px; height: 14px; }
.thought-body { margin-top: 6px; padding-left: 12px; border-left: 2px solid var(--border); font-size: var(--fs-md); color: var(--text-muted); }

.card { padding: 12px 14px; background: var(--bg2); border: 1px solid var(--border); border-radius: var(--radius); }
.card-label { font-size: var(--fs-xs); font-weight: 600; text-transform: uppercase; letter-spacing: 0.04em; color: var(--text-muted); margin-bottom: 8px; }

.plan-entry { display: flex; align-items: flex-start; gap: 8px; font-size: var(--fs-md); padding: 2px 0; }
.plan-check { width: 14px; height: 14px; margin-top: 3px; flex-shrink: 0; border: 1.5px solid var(--border-strong); border-radius: var(--radius-4); }
.plan-entry.in_progress .plan-check { border-color: var(--blue-hover); background: var(--blue-soft); }
.plan-entry.completed { color: var(--text-muted); text-decoration: line-through; }
.plan-entry.completed .plan-check { border-color: var(--accent); background: var(--accent) url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 16 16'%3E%3Cpath d='M4 8.5l2.5 2.5 5.5-6' stroke='white' stroke-width='2' fill='none' stroke-linecap='round' stroke-linejoin='round'/%3E%3C/svg%3E") center/12px no-repeat; }

.notice-line { font-size: var(--fs-sm); color: var(--text-faint); text-align: center; overflow-wrap: anywhere; }
.notice-text { font-size: var(--fs-md); white-space: pre-wrap; overflow-wrap: anywhere; }
.git-progress { padding: 0; }
.git-progress-head { display: flex; align-items: center; justify-content: space-between; gap: var(--sp-2); min-block-size: calc(var(--size-md) - 2px); margin: 0; padding-inline: var(--sp-3); }
summary.git-progress-head { cursor: pointer; border-radius: inherit; }
summary.git-progress-head::-webkit-details-marker { display: none; }
summary.git-progress-head:hover { color: var(--text); background: var(--bg3); }
.git-progress-chevron { width: var(--sp-3); height: var(--sp-3); flex-shrink: 0; }
.git-progress[open] .git-progress-chevron { transform: rotate(90deg); }
.git-progress-output { margin: 0; padding: var(--sp-2) var(--sp-3); border-top: 1px solid var(--border); max-block-size: 360px; overflow: auto; }
.notice.request_help { border-color: var(--warning-soft); background: var(--warning-soft); }
.notice.complete_step { border-color: var(--accent-soft); }

.permission { border-color: var(--blue); box-shadow: 0 0 0 3px var(--blue-soft); }
.permission-rule { margin-bottom: 8px; }
.permission-title { font-family: var(--font-mono); font-size: var(--fs-md); margin-bottom: 10px; overflow-wrap: anywhere; }
.permission-actions { display: flex; flex-wrap: wrap; gap: 6px; }

.typing-dots { display: flex; gap: 4px; padding: 6px 2px; }
.typing-dots span { width: 6px; height: 6px; border-radius: var(--radius-round); background: var(--text-faint); animation: bounce 1.2s infinite ease-in-out; }
.typing-dots span:nth-child(2) { animation-delay: var(--motion-modal); }
.typing-dots span:nth-child(3) { animation-delay: var(--motion-slow); }
@keyframes bounce { 0%, 60%, 100% { opacity: 0.35; transform: translateY(0); } 30% { opacity: 1; transform: translateY(-3px); } }

.dock { flex-shrink: 0; padding: 0 var(--sp-5) var(--sp-4); }
.dock-inner { max-width: 820px; margin: 0 auto; container: chat-dock / inline-size; }
.dock-error { display: flex; justify-content: space-between; gap: 8px; margin-top: 6px; font-size: var(--fs-sm); color: var(--danger-hover); }

.queue { display: flex; flex-direction: column; gap: 4px; margin-bottom: 8px; }
.queue-item { display: flex; align-items: center; gap: 8px; padding: 4px 6px 4px 10px; font-size: var(--fs-md); background: var(--bg2); border: 1px dashed var(--border-strong); border-radius: var(--radius); }
.queue-label { font-size: var(--fs-xs); font-weight: 600; color: var(--warning-text); white-space: nowrap; }
.queue-text { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--text-muted); }

</style>
