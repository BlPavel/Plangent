<template>
  <div v-if="op" class="cp">
    <div class="cp-head">
      <div class="cp-title">{{ operationTitle(op) }}</div>
      <div v-if="op.commit" class="cp-sub">{{ op.kind === 'merge' ? 'Вливается' : 'Применяется' }} <code>{{ op.commit.sha.slice(0, 7) }}</code> «{{ op.commit.subject }}»</div>
    </div>

    <AppErrorNotice v-if="session?.status === 'error'" :key="session.id" :message="'Агент остановился с ошибкой: ' + session.reason" />
    <AppErrorNotice :message="store.error" @dismiss="store.error = ''" />

    <ReviewAgentControls
      v-if="chatSession" v-model:journal="journal" :session="chatSession" :agent-name="agentName"
      skill="Разрешение конфликтов" :status="agentStatus" :running="store.working" :stopping="store.busy"
      journal-back-label="Конфликты" journal-back-title="Вернуться к конфликтам" @stop="store.stopAgent()"
    />
    <div v-else-if="session" class="cp-status" role="status">
      <span>{{ agentStatus }}</span>
      <AppButton v-if="store.working" variant="ghost" size="xs" :disabled="store.busy" @click="store.stopAgent()">Остановить</AppButton>
      <AppButton variant="ghost" size="xs" :title="journal === session.id ? 'Вернуться к конфликтам' : 'Полный лог агента: рассуждения, команды, настройки модели'" @click="journal = journal === session.id ? '' : session.id">{{ journal === session.id ? '← Конфликты' : 'Журнал' }}</AppButton>
    </div>

    <ChatView v-if="session && journal === session.id" :key="session.id" :session-id="session.id" class="cp-journal" />
    <div v-else class="cp-body">
      <!-- One main action per state: start, answer the agent's questions, or (once everything is handled) ask for a redo. -->
      <form v-if="store.mode === 'start'" class="cp-send" @submit.prevent="send">
        <ReviewAgentBar
          v-if="!session" label="Агент для конфликтов" purpose="conflict" :project-id="projectId" :fallback-agent-id="defaultAgentId"
          :show-policy="false" :disabled="store.busy" @change="pick = $event"
        />
        <AppTextarea
          v-model="note" block size="sm" rows="3" placeholder="Пожелание агенту (необязательно)" aria-label="Пожелание агенту"
          @keydown.enter.ctrl.exact.prevent="send"
        />
        <div class="cp-send-actions">
          <AppButton type="submit" variant="blue" size="xs" :disabled="store.busy || (!session && !pick)" :title="!session && !pick ? 'Выберите агента' : 'Ctrl+Enter'">Разрешить с агентом</AppButton>
        </div>
      </form>
      <template v-else-if="store.mode === 'done'">
        <form v-if="redoing" class="cp-redo" @submit.prevent="send">
          <AppTextarea block
            ref="redoInput" v-model="note" size="sm" rows="3" placeholder="Что сделать иначе" aria-label="Что сделать иначе"
            @keydown.esc="redoing = false" @keydown.enter.ctrl.exact.prevent="note.trim() && send()"
          />
          <div class="cp-redo-actions">
            <AppButton variant="ghost" size="xs" @click="redoing = false">Отмена</AppButton>
            <AppButton type="submit" variant="blue" size="xs" :disabled="store.busy || !note.trim()" title="Ctrl+Enter">Переделать</AppButton>
          </div>
        </form>
        <div v-else-if="store.conflicted.length" class="cp-status">
          <span>Агент разобрал все конфликты</span>
          <AppButton variant="ghost" size="xs" title="Попросить агента сделать иначе" @click="redo">Переделать</AppButton>
        </div>
      </template>
      <p v-if="!files.length" class="cp-muted">Конфликтов нет</p>

      <ul v-else class="cp-files">
        <li v-for="file in files" :key="file.path" class="cp-file">
          <div class="cp-row">
            <AppButton class="cp-path" variant="link" size="sm" block start multiline :title="'Открыть ' + file.path + (CODES[file.code] ? ' · ' + CODES[file.code] : '')" @click="emit('open', file.path)"><span class="cp-path-text">{{ file.path }}</span></AppButton>
            <AppBadge v-if="badgeOf(file)" :tone="badgeOf(file)!.tone">{{ badgeOf(file)!.label }}</AppBadge>
          </div>
          <p v-if="file.note" class="cp-note">{{ file.note.text }}</p>
          <p v-if="file.note?.answer && file.note.answer_sent" class="cp-answer">Ваш ответ: {{ file.note.answer }}</p>
          <AppTextarea
            v-else-if="store.mode === 'answer' && asked.has(file.path)" v-model="drafts[file.path]" block rows="2"
            placeholder="Ответ агенту" :aria-label="'Ответ агенту по ' + file.path"
          />
        </li>
      </ul>
      <div v-if="store.mode === 'answer'" class="cp-answers">
        <AppButton variant="blue" size="xs" :disabled="store.busy || !answered" @click="sendAnswers">
          {{ answered ? `Отправить ответы (${answered})` : 'Ответьте на вопросы агента' }}
        </AppButton>
      </div>
    </div>
  </div>
</template>

<script setup lang="ts">
import AppErrorNotice from '@shared/ui/AppErrorNotice.vue'
import AppBadge from '@shared/ui/AppBadge.vue'
import AppTextarea from '@shared/ui/AppTextarea.vue'
import { useDraft } from '@core/composables/useDraft'
import { computed, nextTick, ref, watch } from 'vue'
import AppButton from '@shared/ui/AppButton.vue'
import { ChatView, ReviewAgentBar, ReviewAgentControls, statusLabel, useChatStore, type ReviewAgentPick } from '@features/agent-chat'
import { useAgentsStore } from '@features/agents'
import { useConflictsStore } from '../stores/conflicts'
import { operationTitle } from '../utils/operation'
import type { ConflictFile } from '../git-types'
import type { ConflictsResolveInput } from '../api'

/** The card of the developer's merge/rebase: the agent edits the conflicted files, the developer checks, stages and continues. */
withDefaults(defineProps<{ projectId: string; defaultAgentId?: string | null }>(), { defaultAgentId: null })
const emit = defineEmits<{ open: [path: string] }>()
const store = useConflictsStore()
const chats = useChatStore()
const agents = useAgentsStore()
if (!agents.agents.length) void agents.load()
void chats.connect?.()
const op = computed(() => store.operation)
const session = computed(() => store.state?.session ?? null)
const chatSession = computed(() => session.value ? chats.sessions.find(s => s.id === session.value!.id) ?? null : null)
const agentName = computed(() => {
  const chat = chatSession.value
  const name = agents.agents.find(a => a.id === chat?.agent_id)?.name
    ?? (typeof chat?.metadata.deletedAgentName === 'string' ? chat.metadata.deletedAgentName + ' (удалён)' : '')
  return name || 'Агент'
})
const agentStatus = computed(() => store.working ? 'Агент разбирает конфликты…' : statusLabel(session.value?.status ?? chatSession.value?.status ?? ''))
const journal = ref('')
watch(() => session.value?.id, id => {
  journal.value = ''
  if (id && !chats.snapshots?.[id]) void chats.load(id).catch(() => undefined)
}, { immediate: true })
const pick = ref<ReviewAgentPick | null>(null)
const files = computed(() => store.state?.files ?? [])
const note = useDraft(() => `project:${store.projectId}:conflict:${op.value?.id ?? "current"}:note`, () => ''), redoInput = ref<InstanceType<typeof AppTextarea>>(), redoing = ref(false)
async function redo() { redoing.value = true; note.value = ''; await nextTick(); redoInput.value?.focus() }
watch(() => store.mode, () => { redoing.value = false })

/** Replies to the agent's questions, sent together in one turn. */
const drafts = useDraft<Record<string, string>>(() => `project:${store.projectId}:conflict:${op.value?.id ?? "current"}:drafts`, () => ({}))
const asked = computed(() => new Set(store.questions.map(f => f.path)))
const answered = computed(() => store.questions.filter(f => drafts.value[f.path]?.trim()).length)

const CODES: Record<string, string> = {
  UU: 'Изменён с обеих сторон', AA: 'Добавлен с обеих сторон', DD: 'Удалён с обеих сторон',
  DU: 'Удалён в ours, изменён в theirs', UD: 'Изменён в ours, удалён в theirs', AU: 'Добавлен только в ours', UA: 'Добавлен только в theirs',
}
/** A plain unresolved conflict needs no badge: the tab itself says so. */
function badgeOf(file: ConflictFile): { label: string; tone: string } | null {
  if (!file.conflicted) return { label: 'добавлен к коммиту', tone: 'ok' }
  if (file.note?.outcome === 'resolved') return { label: 'решён — проверьте', tone: 'info' }
  if (file.note?.outcome === 'question') return file.note.answer_sent ? { label: 'ответ отправлен', tone: 'info' } : { label: 'вопрос', tone: 'warn' }
  if (file.note?.outcome === 'recommend') return { label: 'нужно ваше действие', tone: 'warn' }
  return null
}
async function send() {
  const input: ConflictsResolveInput = { note: note.value.trim() || undefined }
  const choice = pick.value
  if (!session.value && !choice) return
  if (!session.value && choice) Object.assign(input, {
    agent_id: choice.agent_id, model: choice.model, effort: choice.effort, mode: choice.mode, config: choice.config,
  })
  await store.resolve(input)
  if (!store.error) note.value = ''
}
async function sendAnswers() {
  const answers = Object.fromEntries(store.questions.map(f => [f.path, drafts.value[f.path]?.trim() ?? '']).filter(([, text]) => text))
  await store.resolve({ answers })
  if (!store.error) for (const path of Object.keys(answers)) delete drafts.value[path]
}
</script>

<style scoped>
.cp { flex: 1; min-height: 0; min-width: 0; display: flex; flex-direction: column; gap: 10px; padding: 10px 12px; font-size: var(--fs-md); }
.cp-body { flex: 1; min-height: 0; min-width: 0; display: flex; flex-direction: column; gap: 10px; overflow-y: auto; overflow-x: hidden; }
.cp-journal { flex: 1; min-height: 0; min-width: 0; }
.cp-head { display: flex; flex-direction: column; gap: 2px; min-width: 0; }
.cp-title { font-weight: 600; color: var(--text); }
.cp-sub { min-width: 0; color: var(--text-muted); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.cp-status { display: flex; align-items: center; gap: 8px; min-width: 0; color: var(--text-muted); }
.cp-status span { flex: 1; min-width: 0; }
.cp-send { display: flex; flex-direction: column; gap: 6px; }
.cp-send-actions { display: flex; justify-content: flex-end; }
.cp-files { display: flex; flex-direction: column; min-width: 0; margin: 0; padding: 0; list-style: none; }
.cp-file { display: flex; flex-direction: column; gap: 4px; min-width: 0; padding: 8px 0; border-top: 1px solid var(--border); }
.cp-row { display: flex; align-items: center; gap: 6px; min-width: 0; }
.cp-path { flex: 1; min-width: 0; max-width: 100%; }
.cp-path-text { display: block; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; line-height: var(--lh-normal); text-align: left; }
.cp-badge { flex-shrink: 0; padding: 1px 6px; font-size: var(--fs-xs); border-radius: var(--radius); background: var(--bg3); color: var(--text-muted); }
.cp-badge.ok { color: var(--diff-add, var(--syntax-added)); }
.cp-badge.info { color: var(--blue-hover); }
.cp-badge.warn { color: var(--warning-text); background: var(--warning-soft); }
.cp-badge.bad { color: var(--danger-hover); }
.cp-note { margin: 0; color: var(--text); white-space: pre-wrap; overflow-wrap: anywhere; }
.cp-answer { margin: 0; color: var(--text-muted); white-space: pre-wrap; overflow-wrap: anywhere; }
/* `textarea.control` has a fixed one-line height. */
.cp-answers { display: flex; justify-content: flex-end; }
.cp-redo { display: flex; flex-direction: column; gap: 6px; }
.cp-redo-actions { display: flex; justify-content: flex-end; gap: 6px; }
.cp-muted { margin: 0; font-size: var(--fs-sm); color: var(--text-muted); overflow-wrap: anywhere; }
</style>
