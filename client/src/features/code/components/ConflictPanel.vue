<template>
  <div v-if="op" class="cp">
    <div class="cp-head">
      <div class="cp-title">{{ operationTitle(op) }}</div>
      <div v-if="op.commit" class="cp-sub">{{ op.kind === 'merge' ? 'Вливается' : 'Применяется' }} <code>{{ op.commit.sha.slice(0, 7) }}</code> «{{ op.commit.subject }}»</div>
    </div>
    <div v-if="op.kind === 'rebase' && op.step" class="cp-progress" aria-hidden="true">
      <span v-for="index in op.step.total" :key="index" :class="{ done: index < op.step.done, current: index === op.step.done }" />
    </div>
    <div class="cp-mode">
      <span class="cp-mode-label" :title="modeTitle">Режим</span>
      <AppSegmented
        :model-value="store.mode" :options="modeOptions" label="Режим разрешения конфликтов"
        @update:model-value="setMode"
      />
    </div>
    <p class="cp-mode-hint" :class="{ active: modeHint.active }">{{ modeHint.text }}</p>

    <AppErrorNotice v-if="session?.status === 'error'" :key="session.id" :message="'Агент остановился с ошибкой: ' + session.reason" />
    <AppErrorNotice v-if="store.state?.error" :key="store.state.error" :message="resolutionErrorText" />
    <AppErrorNotice :message="store.error" @dismiss="store.error = ''" />

    <div v-if="chatSession" class="cp-agent-controls">
      <ReviewAgentControls
        v-model:journal="journal" :session="chatSession" :agent-name="agentName"
        skill="Разрешение конфликтов" :status="agentStatus" :running="store.working" :stopping="store.busy"
        journal-back-label="Конфликты" journal-back-title="Вернуться к конфликтам" @stop="store.stopAgent()"
      />
    </div>
    <div v-else-if="session" class="cp-status" role="status">
      <span>{{ agentStatus }}</span>
      <AppButton v-if="store.working" variant="ghost" size="xs" :disabled="store.busy" @click="store.stopAgent()">Остановить</AppButton>
      <AppButton variant="ghost" size="xs" :title="journal === session.id ? 'Вернуться к конфликтам' : 'Полный лог агента: рассуждения, команды, настройки модели'" @click="journal = journal === session.id ? '' : session.id">{{ journal === session.id ? '← Конфликты' : 'Журнал' }}</AppButton>
    </div>

    <ChatView v-if="session && journal === session.id" :key="session.id" :session-id="session.id" class="cp-journal" />
    <div v-else class="cp-body">
      <AppButton v-if="store.history.length" variant="subtle" size="xs" block start :aria-expanded="historyOpen" @click="historyOpen = !historyOpen">
        <span>{{ historyOpen ? '▾' : '▸' }}</span>
        <span>{{ store.history.length === 1 ? store.history[0].label + ' — решён' : `История: ${store.history.length} шага — решены` }}</span>
      </AppButton>
      <div v-if="historyOpen" class="cp-history-list">
        <div v-for="(step, index) in store.history.slice().reverse()" :key="step.commit + index" class="cp-history-item">
          <div class="cp-history-title">{{ step.label }} · <code>{{ step.commit.slice(0, 7) }}</code> «{{ step.subject }}»</div>
          <span v-for="file in step.files" :key="file.path" class="cp-history-file">✓ {{ file.path }}<template v-if="file.label"> · {{ file.label }}</template></span>
        </div>
      </div>

      <section v-if="reportItems.length" class="cp-report" aria-label="Отчёт агента">
        <div class="cp-report-head">Отчёт агента — кратко, что сделано</div>
        <div v-for="item in reportItems" :key="item.path + item.kind" class="cp-report-line" :class="item.kind">
          <span class="mark">{{ item.mark }}</span>
          <span><b>{{ item.path }}</b> — {{ item.text }}<span class="cp-report-status" :class="{ ok: item.ok }"> · {{ item.status }}</span></span>
        </div>
      </section>

      <form v-if="store.needsAgent" class="cp-send" @submit.prevent="send">
        <p class="cp-start-note">Операция остановлена на конфликте. Запустите агента или разрешите файлы вручную и примите их в списке изменений.</p>
        <ReviewAgentBar
          v-if="!session" label="Агент для конфликтов" purpose="conflict" :project-id="projectId" :fallback-agent-id="defaultAgentId"
          :show-policy="false" :disabled="store.busy || store.working" @change="pick = $event"
        />
        <p v-else class="cp-start-note">Агент: {{ agentName || 'выбранный' }}. Контекст уйдёт ему следующим сообщением.</p>
        <label class="cp-field-label" :for="noteId">Контекст для агента (необязательно)</label>
        <AppTextarea
          :id="noteId" v-model="note" block size="sm" rows="2"
          placeholder="Что важно учесть: публичный API, формат данных, ограничения…" aria-label="Контекст для агента"
          @keydown.enter.ctrl.exact.prevent="send"
        />
        <div class="cp-send-actions">
          <AppButton type="submit" variant="blue" size="sm" :disabled="store.busy || (!session && !pick)" :title="!session && !pick ? 'Выберите агента' : 'Запустить агента'">Разрешить с агентом</AppButton>
        </div>
      </form>

      <p v-if="!files.length" class="cp-muted">Конфликтов нет</p>
      <div v-else class="cp-files">
        <ConflictCard
          v-for="file in files" :key="file.path"
          :file="file" :answer-draft="drafts[file.path] ?? ''" :busy="store.busy" :working="store.working"
          :session-started="!!session" :mode="store.mode"
          @goto="emit('open', file.path)"
          @accept="store.fileAction(file.path, 'accept')"
          @manual="store.fileAction(file.path, 'manual')"
          @side="store.fileAction(file.path, $event)"
          @redo="store.fileAction(file.path, 'redo', $event)"
          @discuss="store.fileAction(file.path, 'discuss', $event)"
          @send-answer="sendAnswers"
          @update:answer-draft="setDraft(file.path, $event)"
        />
      </div>
    </div>

    <div class="cp-foot">
      <AppButton variant="danger-ghost" size="xs" :disabled="store.busy" :title="'Вернуть рабочую копию к состоянию до операции'" @click="abort">Отменить {{ op.kind === 'rebase' ? 'rebase' : op.kind === 'merge' ? 'merge' : 'операцию' }}</AppButton>
      <span class="cp-foot-spacer" />
      <template v-if="store.state?.error">
        <AppButton variant="blue" size="xs" :disabled="store.busy" title="Повторить продолжение операции: прогресс в индексе сохранён" @click="store.retry()">Повторить</AppButton>
      </template>
      <template v-else>
        <AppButton v-if="store.questions.length" variant="blue" size="xs" :disabled="store.busy || !answered" @click="sendAnswers">
          {{ answered ? `Отправить ответы (${answered})` : 'Ответьте на вопросы агента' }}
        </AppButton>
        <AppButton v-if="store.resolvedUnaccepted.length" variant="ghost" size="xs" :disabled="store.busy || store.working" @click="store.acceptAll()">Принять все ({{ store.resolvedUnaccepted.length }})</AppButton>
        <AppButton variant="blue" size="xs" :disabled="store.busy || !store.canContinue" :title="continueTitle" @click="store.continueOperation()">Продолжить</AppButton>
      </template>
    </div>
  </div>
  <div v-else-if="store.result" class="cp">
    <div class="cp-result" :class="store.result.type">
      <div class="ic">{{ store.result.type === 'success' ? '✓' : '↩' }}</div>
      <h3>{{ store.result.title }}</h3>
      <p>{{ store.result.desc }}</p>
      <div v-if="store.result.lines.length" class="lines">
        <span v-for="line in store.result.lines" :key="line">{{ line }}</span>
      </div>
      <div v-if="store.result.type !== 'aborted' && store.result.report.length" class="report-list">
        <div class="report-head">Отчёт агента: что исправлено</div>
        <div v-for="item in store.result.report" :key="item.path" class="report-item">
          <span><b>{{ item.path }}</b> — {{ item.note }}</span>
        </div>
      </div>
      <div class="rp-actions">
        <AppButton variant="ghost" size="sm" :disabled="store.busy" @click="store.dismissResult()">Скрыть</AppButton>
      </div>
    </div>
  </div>
</template>

<script setup lang="ts">
import AppErrorNotice from '@shared/ui/AppErrorNotice.vue'
import AppSegmented from '@shared/ui/AppSegmented.vue'
import AppTextarea from '@shared/ui/AppTextarea.vue'
import { useDraft } from '@core/composables/useDraft'
import { useAppStore } from '@core/stores/app'
import { computed, ref, watch } from 'vue'
import AppButton from '@shared/ui/AppButton.vue'
import { ChatView, ReviewAgentBar, ReviewAgentControls, statusLabel, useChatStore, type ReviewAgentPick } from '@features/agent-chat'
import { useAgentsStore } from '@features/agents'
import { useConflictsStore } from '../stores/conflicts'
import { operationTitle } from '../utils/operation'
import ConflictCard from './ConflictCard.vue'
import type { ConflictsResolveInput } from '../api'

/** Cards of the developer's merge/rebase conflicts, the agent resolving them and the operation controls. */
withDefaults(defineProps<{ projectId: string; defaultAgentId?: string | null }>(), { defaultAgentId: null })
const emit = defineEmits<{ open: [path: string] }>()
const store = useConflictsStore()
const app = useAppStore()
const chats = useChatStore()
const agents = useAgentsStore()
if (!agents.agents.length) void agents.load()
void chats.connect?.()
const op = computed(() => store.operation)
const session = computed(() => store.session)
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
const files = computed(() => store.files)
const note = useDraft(() => `project:${store.projectId}:conflict:${op.value?.id ?? 'current'}:${op.value?.commit?.sha ?? 'merge'}:note`, () => '')
const noteId = `conflict-note-${store.projectId}`
const modeOptions = computed(() => [
  { value: 'auto', label: 'Автономно', disabled: store.busy || store.working },
  { value: 'check', label: 'С проверкой', disabled: store.busy || store.working },
])
const modeTitle = computed(() => store.mode === 'auto'
  ? 'Агент сам применяет решённые файлы и продолжает операцию; остановится на вопросе, спорном файле или ошибке'
  : 'Каждый решённый файл ждёт вашего «Принять»')
async function setMode(value: string) { await store.setMode(value === 'check' ? 'check' : 'auto') }

const modeHint = computed(() => {
  const total = files.value.length, unmerged = store.conflicted.length, accepted = total - unmerged
  const resolvedUnaccepted = store.resolvedUnaccepted.length
  const questions = store.questions.length
  const recommend = store.files.filter(f => f.conflicted && f.note?.outcome === 'recommend').length
  const failed = store.files.filter(f => f.conflicted && f.note?.outcome === 'failed').length
  if (store.state?.error) return { text: 'Продолжение не выполнено. Прогресс сохранён: файлы уже в индексе — повторите, когда связь восстановится.', active: true }
  if (store.mode === 'check') {
    if (store.working) return { text: 'Агент разбирает файлы. Результат появится в карточке: его нужно «Принять» или «Переделать».', active: false }
    if (total > 0 && unmerged === 0) return { text: 'Все файлы приняты в индекс — Git считает конфликты решёнными. Можно нажать «Продолжить».', active: false }
    if (resolvedUnaccepted > 0) return { text: `Решено агентом, но не принято: ${resolvedUnaccepted} из ${total}. Пока не нажмёте «Принять», Git считает файл конфликтным, и «Продолжить» недоступно.`, active: true }
    if (questions > 0 || recommend > 0 || failed > 0) return { text: 'Есть файлы, которые ждут вашего ответа или решения — без этого продолжить нельзя.', active: true }
    if (total === 0) return { text: '', active: false }
    return { text: 'Каждый файл ждёт вашего решения: «Принять» — файл уйдёт в индекс, «Переделать» — агент попробует иначе.', active: false }
  }
  if (questions > 0 || recommend > 0 || failed > 0) {
    const parts: string[] = []
    if (questions) parts.push(`вопросов: ${questions}`)
    if (recommend) parts.push(`ждут решения: ${recommend}`)
    if (failed) parts.push(`не смог решить: ${failed}`)
    return { text: `Автономный режим остановлен: ${parts.join(', ')}. Решённые файлы уже приняты; ответьте и выберите действия, чтобы продолжить.`, active: true }
  }
  if (store.working) return { text: 'Автономный режим: агент разбирает файлы, решённые применяет сам и затем продолжит операцию.', active: false }
  if (resolvedUnaccepted > 0) return { text: `Автономный режим: агент применит решённые файлы сам (осталось ${resolvedUnaccepted}) и продолжит операцию.`, active: false }
  if (total > 0 && accepted === total) return { text: 'Все файлы приняты автоматически — операция продолжится сама.', active: false }
  return { text: 'Автономный режим: агент сам применяет решённые файлы и продолжает операцию. Карточки остаются кратким отчётом; на вопросе или спорном файле режим остановится и попросит ваше решение.', active: false }
})

const reportItems = computed(() => {
  const items: { path: string; kind: string; mark: string; text: string; status: string; ok: boolean }[] = []
  for (const file of files.value) {
    const lastAgent = [...(file.messages ?? [])].reverse().find(m => m.author === 'agent')
    if (file.note?.outcome === 'resolved') {
      const accepted = !file.conflicted
      const decision = [...(file.messages ?? [])].reverse().find(m => m.author === 'developer' && m.kind === 'decision')?.text
      items.push({
        path: file.path, kind: 'ok', mark: '✓', ok: accepted,
        text: lastAgent?.text.replace(/\s+/g, ' ').trim() || 'решено',
        status: accepted ? (decision || 'принято') : (store.mode === 'check' ? 'ждёт «Принять»' : 'применяется'),
      })
    } else if (file.note?.outcome === 'failed' && file.conflicted) {
      items.push({ path: file.path, kind: 'fail', mark: '!', ok: false, text: lastAgent?.text.replace(/\s+/g, ' ').trim() || 'не удалось решить', status: 'нужно ваше действие' })
    } else if (file.note?.outcome === 'recommend' && file.conflicted) {
      items.push({ path: file.path, kind: 'warn', mark: '!', ok: false, text: lastAgent?.text.replace(/\s+/g, ' ').trim() || 'нужно решение', status: 'нужно ваше решение' })
    }
  }
  const question = store.questions.length ? [{ path: store.questions.map(f => f.path).join(', '), kind: 'ask', mark: '?', ok: false, text: 'Агент задал вопрос', status: 'ждёт ответа' }] : []
  return [...items, ...question]
})

const drafts = useDraft<Record<string, string>>(() => `project:${store.projectId}:conflict:${op.value?.id ?? 'current'}:${op.value?.commit?.sha ?? 'merge'}:drafts`, () => ({}))
function setDraft(path: string, value: string) {
  if (!drafts.value[path] && !value) return
  drafts.value = { ...drafts.value, [path]: value }
}
const answered = computed(() => store.questions.filter(f => drafts.value[f.path]?.trim()).length)
async function send() {
  const input: ConflictsResolveInput = { note: note.value.trim() || undefined, resolution_mode: store.mode }
  const choice = pick.value
  if (!session.value && !choice) return
  if (!session.value && choice) Object.assign(input, {
    agent_id: choice.agent_id, model: choice.model, effort: choice.effort, mode: choice.mode, config: choice.config,
  })
  await store.resolve(input)
  if (!store.error) note.value = ''
}
async function sendAnswers() {
  if (store.busy || !answered.value) return
  const answers = Object.fromEntries(store.questions.map(f => [f.path, drafts.value[f.path]?.trim() ?? '']).filter(([, text]) => text))
  await store.resolve({ answers, resolution_mode: store.mode })
  if (!store.error) {
    const rest = { ...drafts.value }
    for (const path of Object.keys(answers)) delete rest[path]
    drafts.value = rest
  }
}
async function abort() {
  const kindLabel = op.value?.kind === 'rebase' ? 'rebase' : op.value?.kind === 'merge' ? 'merge' : 'операцию'
  if (!(await app.confirm(`Отменить ${kindLabel}? Рабочая копия вернётся к состоянию до начала операции, правки агента и принятые решения будут потеряны.`, { confirmLabel: 'Отменить ' + kindLabel, danger: true }))) return
  await store.abortOperation()
}
const resolutionErrorText = computed(() => {
  const kind = op.value?.kind === 'rebase' ? 'rebase' : op.value?.kind === 'merge' ? 'merge' : 'операцию'
  return `Не удалось продолжить ${kind}: ${store.state?.error ?? ''}`
})
const continueTitle = computed(() => store.canContinue
  ? 'Продолжить операцию'
  : store.state?.error ? 'Сначала повторите операцию' : store.working ? 'Агент работает' : 'Сначала примите все конфликты и ответьте на вопросы')
const historyOpen = ref(false)
watch(() => [op.value?.id, op.value?.commit?.sha, store.history.length], () => { historyOpen.value = false })
</script>

<style scoped>
.cp { flex: 1; min-height: 0; min-width: 0; display: flex; flex-direction: column; font-size: var(--fs-md); }
.cp-head { flex-shrink: 0; display: flex; flex-direction: column; gap: 2px; padding: 10px 12px 6px; min-width: 0; }
.cp-title { font-weight: var(--fw-semibold); color: var(--text); font-size: var(--fs-md); }
.cp-sub { min-width: 0; color: var(--text-muted); font-size: var(--fs-sm); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.cp-progress { display: flex; gap: var(--sp-1); padding: 0 var(--sp-3) 5px; flex-shrink: 0; }
.cp-progress span { height: 3px; flex: 1; border-radius: var(--radius-xs); background: var(--bg3); }
.cp-progress span.done { background: var(--accent-hover); }
.cp-progress span.current { background: var(--blue-hover); }
.cp-mode { display: flex; align-items: center; justify-content: space-between; gap: var(--sp-2); padding: 0 var(--sp-3) var(--sp-1); flex-shrink: 0; }
.cp-mode-label { font-size: var(--fs-xs); color: var(--text-faint); white-space: nowrap; }
.cp-mode-hint { flex-shrink: 0; margin: 0; padding: 0 var(--sp-3) var(--sp-2); font-size: var(--fs-xs); line-height: var(--lh-normal); color: var(--text-faint); }
.cp-mode-hint.active { color: var(--warning-text); }
.cp-agent-controls { flex-shrink: 0; display: flex; flex-direction: column; gap: var(--sp-2); padding: 2px var(--sp-3) 8px; min-width: 0; }
.cp-status { display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-1) var(--sp-2); padding: var(--sp-1) var(--sp-3); border-top: 1px solid var(--border); border-bottom: 1px solid var(--border); background: var(--bg2); color: var(--text-muted); font-size: var(--fs-sm); flex-shrink: 0; }
.cp-status span:first-child { flex: 1; min-width: 0; }
.cp-journal { flex: 1; min-height: 0; min-width: 0; }
.cp-body { flex: 1; min-height: 0; min-width: 0; display: flex; flex-direction: column; gap: var(--sp-2); overflow-y: auto; overflow-x: hidden; padding: var(--sp-2) var(--sp-3) var(--sp-3); }
.cp-history-list { display: flex; flex-direction: column; gap: var(--sp-1); }
.cp-history-item { display: flex; flex-direction: column; gap: 2px; padding: var(--sp-1) var(--sp-2); border: 1px solid var(--border); border-radius: var(--radius-sm); background: var(--bg2); font-size: var(--fs-xs); color: var(--text-muted); overflow-wrap: anywhere; }
.cp-history-title { color: var(--text); font-weight: var(--fw-medium); }
.cp-history-file { color: var(--text-muted); }
.cp-report { display: flex; flex-direction: column; gap: var(--sp-1); padding: var(--sp-2); border: 1px solid var(--border); border-radius: var(--radius-sm); background: var(--bg2); font-size: var(--fs-xs); }
.cp-report-head { font-weight: var(--fw-semibold); color: var(--text); }
.cp-report-line { display: flex; align-items: flex-start; gap: var(--sp-1); color: var(--text-muted); line-height: var(--lh-normal); overflow-wrap: anywhere; }
.cp-report-line b { color: var(--text); font-weight: var(--fw-medium); }
.cp-report-line .mark { flex-shrink: 0; width: 12px; font-weight: var(--fw-bold); }
.cp-report-line.ok .mark { color: var(--accent-hover); }
.cp-report-line.ask .mark { color: var(--blue-hover); }
.cp-report-line.warn .mark { color: var(--warning-text); }
.cp-report-line.fail .mark { color: var(--danger-hover); }
.cp-report-status { color: var(--warning-text); }
.cp-report-status.ok { color: var(--accent-hover); }
.cp-send { display: flex; flex-direction: column; gap: 6px; padding: var(--sp-2); border: 1px solid var(--border); border-radius: var(--radius-sm); background: var(--bg2); }
.cp-start-note { margin: 0; font-size: var(--fs-xs); line-height: var(--lh-normal); color: var(--text-muted); }
.cp-field-label { font-size: var(--fs-xs); color: var(--text-faint); }
.cp-send-actions { display: flex; justify-content: flex-end; }
.cp-muted { margin: 0; font-size: var(--fs-sm); color: var(--text-muted); overflow-wrap: anywhere; }
.cp-files { display: flex; flex-direction: column; gap: var(--sp-2); }
.cp-foot { flex-shrink: 0; display: flex; flex-wrap: wrap; align-items: center; gap: 6px; padding: var(--sp-2); border-top: 1px solid var(--border); background: var(--bg2); }
.cp-foot-spacer { flex: 1; }
.cp-result { flex: 1; min-height: 0; overflow-y: auto; display: flex; flex-direction: column; align-items: center; justify-content: center; gap: var(--sp-3); padding: var(--sp-5) var(--sp-4); text-align: center; }
.cp-result .ic { width: 38px; height: 38px; border-radius: var(--radius-round); display: inline-flex; align-items: center; justify-content: center; font-size: var(--fs-lg); font-weight: var(--fw-bold); }
.cp-result.success .ic { background: var(--accent-soft); color: var(--accent-hover); }
.cp-result.aborted .ic { background: var(--warning-soft); color: var(--warning-text); }
.cp-result h3 { font-size: var(--fs-lg); font-weight: var(--fw-semibold); color: var(--text); }
.cp-result p { margin: 0; font-size: var(--fs-sm); color: var(--text-muted); line-height: var(--lh-normal); max-width: 300px; }
.cp-result .lines { display: flex; flex-direction: column; gap: 3px; padding: var(--sp-2); border: 1px solid var(--border); border-radius: var(--radius-sm); background: var(--bg2); font-size: var(--fs-xs); color: var(--text-muted); text-align: left; max-width: 100%; }
.cp-result .lines span::before { content: '✓ '; color: var(--accent-hover); }
.cp-result.aborted .lines span::before { content: '· '; color: var(--text-faint); }
.cp-result .report-list { display: flex; flex-direction: column; gap: var(--sp-1); padding: var(--sp-2); border: 1px solid var(--border); border-radius: var(--radius-sm); background: var(--bg2); text-align: left; width: 100%; max-width: 100%; max-height: 150px; overflow-y: auto; font-size: var(--fs-xs); color: var(--text-muted); }
.cp-result .report-head { font-weight: var(--fw-semibold); color: var(--text); }
.cp-result .report-item { overflow-wrap: anywhere; line-height: var(--lh-normal); }
.cp-result .report-item b { color: var(--text); font-weight: var(--fw-medium); }
</style>
