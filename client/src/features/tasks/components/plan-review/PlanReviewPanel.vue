<template>
  <aside class="review-panel">
    <header class="toolbar">
      <strong>{{ L.title }}</strong>
      <span class="spacer" />
      <AppButton v-if="canLaunch && state.reviews.value.length" size="sm" variant="ghost" :pressed="setupOpen" :disabled="launchBlocked" :title="launchBlocked ? 'Ревьюер ещё работает' : 'Настроить и запустить новый раунд ревью'" @click="setupOpen = !setupOpen; journal = ''">Новый раунд</AppButton>
      <AppButton size="sm" variant="ghost" icon title="Скрыть панель ревью" aria-label="Скрыть панель ревью" @click="$emit('close')">✕</AppButton>
    </header>
    <p v-if="locked" class="muted">{{ L.frozen }}</p>
    <section v-if="canLaunch && setupOpen" class="setup">
      <div class="setup-grid">
        <span class="setup-label">Агент</span>
        <AgentPicker :key="setupKey" v-model="choice" :default-agent-id="defaultAgentId" />
        <span class="setup-label">Скилл</span>
        <AppSelect v-if="skills.length" v-model="skill" :options="skills.map(s => ({ value: s.id, label: s.title + ' · ' + origins[s.origin] }))" :label="L.skill" :popup-max-width="220" size="sm" />
        <span v-else class="muted">Нет скиллов проекта: только общие проверки из настроек</span>
        <span class="setup-label">Пожелание</span>
        <div class="wish">
          <ChatComposer ref="wishField" field :project-id="projectId" :workspace-id="workspaceId" :draft-key="`task:${taskId}:review:${target}:wish`" placeholder="Необязательно: на что обратить внимание, что не проверять.  @ — файл проекта" @error="state.error.value = $event" />
        </div>
        <span class="setup-label">Автоисправление</span>
        <div class="setup-controls setup-auto-fix">
          <AppSwitch v-model="autoFixEnabled">Автоисправление замечаний</AppSwitch>
          <AppSegmented :model-value="autoFixTarget" :options="autoFixTargetOptions" label="Получатель автоисправления" @update:model-value="autoFixTarget = $event === 'new' ? 'new' : 'author'" />
        </div>
      </div>
      <p v-if="unfinishedText" class="warn">{{ unfinishedText }}</p>
      <div class="setup-actions">
        <AppButton size="sm" variant="blue" :disabled="state.busy.value || launchBlocked || !choice.agent_id" @click="launch">{{ state.reviews.value.length ? 'Запустить новый раунд' : 'Запустить ревью' }}</AppButton>
      </div>
    </section>
    <div v-if="state.error.value" class="error-box" role="alert">
      <span>{{ state.error.value }}</span>
      <AppButton size="xs" variant="ghost" @click="state.refresh">Повторить загрузку</AppButton>
    </div>
    <ReviewAgentControls v-if="pendingReview" :session="pendingReview" :agent-name="pendingAgentName" :skill="pendingSkill"
      status="Ревью выполняется…" :running="true" :stopping="false" :journal="''" pending />
    <template v-if="detail && !pendingReview">
      <label v-if="state.reviews.value.length > 1">Раунд
        <AppSelect v-model="state.selected.value" :options="state.reviews.value.map((r, i) => ({ value: r.id, label: 'Раунд ' + r.round + (i === 0 ? ' · последний' : '') }))" label="Раунд ревью" :popup-max-width="220" size="sm" />
      </label>
      <ReviewAgentControls v-if="reviewerChat" v-model:journal="journal" :session="reviewerChat" :agent-name="reviewerName"
        :skill="reviewerSkill" :status="reviewerAnswering ? 'Ревьюер отвечает в карточках…' : phaseText"
        :running="stopAvailable" :stopping="stopping" @stop="stopReviewer" />
      <div v-else-if="autoFixRecipientActive" class="setup-controls">
        <p class="phase phase-running" role="status"><span class="phase-dot" />Идёт автоисправление замечаний…</p>
        <AppButton size="xs" variant="ghost" :disabled="stopping" @click="stopReviewer">{{ stopping ? 'Останавливаю…' : 'Остановить' }}</AppButton>
      </div>
      <p v-else class="phase" :class="'phase-' + phase" role="status"><span class="phase-dot" />{{ phaseText }}</p>
      <ChatView v-if="journal && journal === reviewerChat?.id" :key="journal" :session-id="journal" class="review-journal" />
      <template v-else>
        <p v-if="phase === 'stalled' || phase === 'failed'" role="status" class="warn">{{ stalledText }}</p>
        <p v-if="!isLatest" class="warn">Это не последний раунд: решения здесь уже не уходят {{ L.recipient }}. Вернитесь к последнему раунду.</p>
        <p v-if="summaryLine" class="counts">{{ summaryLine }}</p>
        <p v-if="nextStep" class="next" role="status">{{ nextStep }}</p>
        <h3>Сводка</h3>
        <MessageMarkdown v-if="detail.review.overview" :text="detail.review.overview" />
        <p v-else class="muted">Сводка появится после ответа ревьюера.</p>
        <template v-if="target === 'plan'">
          <h3>Покрытие материалов</h3>
          <p class="muted">Как план выглядел на момент ревью: {{ detail.review.coverage.length ? 'что из требований покрыто шагами.' : 'ревьюер ещё не сохранил таблицу.' }}</p>
          <div class="table-wrap">
            <table>
              <thead><tr><th>Статус</th><th>Источник</th><th>Требование</th><th>Шаги</th><th>Замечание</th></tr></thead>
              <tbody><tr v-for="(row, index) in detail.review.coverage" :key="index">
                <td :title="coverageLabels[row.status]" :aria-label="coverageLabels[row.status]">{{ coverageIcons[row.status] }}</td><td>{{ row.criterion ? 'QA ' + row.criterion : 'Анализ' }}</td><td>{{ row.requirement }}</td>
                <td>{{ row.steps.join(', ') || '—' }}</td>
                <td><AppButton variant="link" size="md" v-if="row.remark_id" type="button"  @click="focusCard(row.remark_id)">→ замечание {{ cardNumber(row.remark_id) }}</AppButton></td>
              </tr></tbody>
            </table>
          </div>
          <p v-if="detail.review.coverage.length" class="muted">Таблица — справка: здесь ничего не нажимается. Решения принимаются в карточках ниже.</p>
        </template>
        <header class="toolbar">
          <h3>Замечания ({{ detail.remarks.length }})</h3>
          <div class="toolbar-actions">
            <AppButton v-if="!readonly && countOf('discussing')" size="sm" :variant="askCount ? 'blue' : 'ghost'" :disabled="locked || state.busy.value || !askCount || reviewerWorking || !isLatest" :title="askCount ? (reviewerWorking ? 'Ревьюер ещё отвечает: дождитесь конца хода' : 'Ваши сообщения в обсуждаемых карточках уйдут ревьюеру одной пачкой') : 'Нажмите «Обсудить» в карточке и напишите ревьюеру'" @click="ask">
              Отправить ревьюеру{{ askCount ? ` (${askCount})` : '' }}
            </AppButton>
            <AppButton v-if="!readonly" size="sm" :variant="canSend ? 'blue' : 'ghost'" :disabled="locked || state.busy.value || !canSend || !isLatest" :title="sendHint" @click="openSend">
              Отправить {{ L.recipient }} ({{ acceptedCount }})
            </AppButton>
          </div>
        </header>
        <AppClosedItemsToggle v-model="visibility.preference.showClosed" :hidden-count="visibility.hiddenCount.value" />
        <p v-if="activityText" class="activity" role="status"><span class="phase-dot" />{{ activityText }}</p>
        <p v-else-if="reportChat" class="report-link" role="status">{{ L.recipientNom }} вносил изменения. Отчёт о том, что и как исправлено, он пишет в своём чате, там же можно задать вопрос или попросить поправить.
          <AppButton variant="link" size="md" type="button"  @click="$emit('openPlanner', reportChat)">Открыть {{ L.recipientChat }}</AppButton></p>
        <AppClosedItemNotice v-for="remark in activeRemarks" :key="remark.id" :notice="visibility.notice(remark.id, isClosed(remark))" @reveal="visibility.reveal(remark.id)">
        <RemarkCard :task-id="taskId"
          :ref="el => setCard(remark.id, el)"
          :remark="remark" :target="target" :number="cardNumber(remark.id)" :readonly="locked" :discussable="!readonly" :busy="state.busy.value || state.isClosing(remark.id)" :selected="focused === remark.id" :planner="plannerState(remark)" :reviewer-working="reviewerWorking"
          @highlight="$emit('highlight', $event)" @open-planner="remark.planner_session_id && $emit('openPlanner', remark.planner_session_id)" @edit="(text, suggestion) => state.run(() => api.edit(projectId, taskId, detail!.review.id, remark.id, text, suggestion))"
          @decision="(status, comment) => state.run(() => api.decision(projectId, taskId, detail!.review.id, remark.id, status, comment))"
          @close="closed => closeRemark(remark, closed)"
        />
        </AppClosedItemNotice>
      </template>
    </template>
    <p v-if="detail && !pendingReview && !journal && !detail.remarks.length" class="muted">{{ phase === 'running' ? 'Замечаний пока нет: ревьюер ещё работает.' : phase === 'done' ? 'Ревьюер не нашёл замечаний.' : 'Замечаний пока нет.' }}</p>
    <AppModal v-model="sendOpen" size="small" :title="'Отправить ' + L.recipient" confirm-label="Отправить" @confirm="send">
      <p class="muted">Принятых карточек: {{ acceptedCount }}. {{ L.recipientNom }} исправит {{ L.subject }}.</p>
      <AppSelect v-model="recipient" :options="recipientOptions" label="Кому отправить принятые карточки" block :popup-max-width="360" />
      <AgentPicker v-if="sendOpen && recipient === NEW_RECIPIENT" v-model="authorChoice" :default-agent-id="defaultAgentId" />
    </AppModal>
  </aside>
</template>
<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, ref, toRef, watch, type ComponentPublicInstance } from 'vue'
import { useRemarkVisibility } from '@core/composables/useRemarkVisibility'
import AppClosedItemsToggle from '@shared/ui/AppClosedItemsToggle.vue'
import AppClosedItemNotice from '@shared/ui/AppClosedItemNotice.vue'
import { useAgentsStore } from '@features/agents'
import { agentChatEndpoints, useChatStore, ChatComposer, ChatView, ReviewAgentControls, type ChatSession } from '@features/agent-chat'
import { projectsEndpoints } from '@features/projects'
import { errorText } from '@shared/utils/errorText'
import AppButton from '@shared/ui/AppButton.vue'
import AppSegmented from '@shared/ui/AppSegmented.vue'
import AppSelect from '@shared/ui/AppSelect.vue'
import AppSwitch from '@shared/ui/AppSwitch.vue'
import AppModal from '@shared/ui/AppModal.vue'
import { MessageMarkdown } from '@shared/markdown'
import { planReviewApi as api } from '../../plan-review/api'
import { usePlanReview } from '../../plan-review/usePlanReview'
import type { Launch, Remark, ReviewTarget, Skill } from '../../plan-review/types'
import { reviewLabels } from '../../plan-review/labels'
import AgentPicker from './AgentPicker.vue'
import RemarkCard from './RemarkCard.vue'
const props = withDefaults(defineProps<{ projectId: string; workspaceId?: string | null; taskId: string; target?: ReviewTarget; defaultAgentId?: string | null; locked: boolean; readonly: boolean }>(), { target: 'plan' })
const emit = defineEmits<{ highlight: [ids: string[]]; counts: [counts: Record<string, number>]; attention: [count: number]; close: []; openPlanner: [sessionId: string] }>()
const target = toRef(props, 'target')
const L = computed(() => reviewLabels[props.target])
const state = usePlanReview(toRef(props, 'projectId'), toRef(props, 'taskId'), target)
const detail = state.detail, agents = useAgentsStore(), chats = useChatStore()
const isClosed = (remark: Remark) => !!remark.closed
const visibility = useRemarkVisibility(() => `${props.projectId}:${props.taskId}:${props.target}:${detail.value?.review.id}`, () => (detail.value?.remarks ?? []).map(r => ({ id: r.id, closed: isClosed(r) })))
const activeRemarks = computed(() => (detail.value?.remarks ?? []).filter(r => visibility.visible(r.id, isClosed(r))))
const openRemarks = computed(() => (detail.value?.remarks ?? []).filter(r => !isClosed(r)))
watch(state.counts, counts => emit('counts', counts), { immediate: true })
const wishField = ref<InstanceType<typeof ChatComposer>>(), skill = ref(''), skills = ref<Skill[]>([])
/** The launch is being prepared: its card is already closed and the reviewer works until the real session arrives. */
const pendingReview = ref<ChatSession | null>(null)
let launchToken = 0
const pendingAgentName = computed(() => agents.agents.find(a => a.id === pendingReview.value?.agent_id)?.name || 'Агент')
const pendingSkill = computed(() => skills.value.find(s => s.id === skill.value)?.title ?? '')
const origins = { direct: 'проект', group: 'группа', global: 'везде' }
const choice = ref<Launch>({ agent_id: '' })
const countOf = (status: string) => openRemarks.value.filter(r => r.status === status).length
const closedCount = computed(() => (detail.value?.remarks ?? []).filter(r => isClosed(r)).length)
const acceptedCount = computed(() => countOf('accepted'))
// Cards that wait for the developer: no decision yet, being discussed with the reviewer, or the planner has answered.
const undecided = computed(() => countOf('open') + countOf('discussing') + countOf('answered'))
watch(undecided, n => emit('attention', props.readonly ? 0 : n), { immediate: true })
// Comments under «Обсудить» pile up in their cards and leave for the reviewer in one batch, like replies in the code review.
// What is happening right now, next to the buttons that started it: sending, the reviewer answering, the planner fixing the plan.
const sending = ref('')
const plannerWorking = computed(() => openRemarks.value.some(r => plannerState(r) === 'working'))
const activityText = computed(() => sending.value
  || (plannerWorking.value ? `${L.value.recipientNom} исправляет ${L.value.subject} по принятым карточкам…` : '')
  || (reviewerAnswering.value && phase.value === 'done' ? 'Ревьюер отвечает в карточках…' : ''))
// The planner's report is written in its chat; the panel points there once cards have gone to it.
const reportChat = computed(() => detail.value?.remarks.filter(r => ['sent', 'applied', 'answered'].includes(r.status) && r.planner_session_id).at(-1)?.planner_session_id || '')
const askCount = computed(() => openRemarks.value.filter(r => r.status === 'discussing' && r.messages.some(m => m.author === 'developer' && !m.sent)).length)
async function ask() {
  if (props.locked || props.readonly || !askCount.value) return
  sending.value = 'Отправляю сообщения ревьюеру…'
  try { await state.run(() => api.discuss(props.projectId, props.taskId, detail.value!.review.id)) } finally { sending.value = '' }
}
function closeRemark(remark: Remark, closed: boolean) {
  if (!detail.value) return
  void state.setClosed(detail.value.review.id, remark.id, closed)
}
// The planner gets the accepted cards once every card has a decision.
const canSend = computed(() => !!acceptedCount.value && !undecided.value)
const sendHint = computed(() => undecided.value ? `Сначала решите по всем карточкам: осталось ${undecided.value}` : acceptedCount.value ? `Принятые карточки уйдут ${L.value.recipient}: он исправит ${L.value.subject}` : 'Принятых карточек нет')
const isLatest = computed(() => !detail.value || detail.value.review.id === state.reviews.value[0]?.id)
// The reviewer is live while its chat works. An «open» review whose chat has stopped will never be completed by itself.
const reviewerChat = computed(() => chats.sessions.find(s => s.id === detail.value?.review.session_id))
const reviewerSessionId = computed(() => reviewerChat.value?.id ?? detail.value?.review.session_id ?? '')
const journal = ref(''), stoppingSession = ref('')
const stopping = computed(() => !!stoppingSession.value && stoppingSession.value === reviewerSessionId.value)
const isWorking = (status?: string) => ['starting', 'thinking', 'waiting'].includes(status ?? '')
watch(() => reviewerChat.value?.id, () => { journal.value = '' })
async function stopReviewer() {
  const id = reviewerSessionId.value
  if (!id || stoppingSession.value) return
  stoppingSession.value = id
  state.error.value = ''
  try {
    const result = await agentChatEndpoints.postAgentSessionsByIdByAction({ params: { id, action: 'cancel' }, body: {} })
    if ('session' in result) chats.put(result.session)
  } catch (cause) {
    if (reviewerSessionId.value === id) state.error.value = errorText(cause)
  } finally { stoppingSession.value = '' }
}
const reviewerDown = computed(() => detail.value?.review.status === 'open' && !isWorking(reviewerChat.value?.status))
const stalled = ref(false)
let stalledTimer: ReturnType<typeof setTimeout> | undefined
// A fresh review's chat may not be in the store yet: it counts as stalled only if it stays so.
watch(reviewerDown, down => { clearTimeout(stalledTimer); if (down) stalledTimer = setTimeout(() => { stalled.value = true }, 4000); else stalled.value = false }, { immediate: true })
onBeforeUnmount(() => clearTimeout(stalledTimer))
const phase = computed(() => {
  const status = detail.value?.review.status
  return !status ? 'none' : status === 'failed' ? 'failed' : status === 'completed' ? 'done' :
    reviewerChat.value?.metadata.review_stopped && !reviewerWorking.value ? 'stopped' : stalled.value && reviewerDown.value ? 'stalled' : 'running'
})
// Cards under discussion wait for the reviewer's chat to answer.
const reviewerWorking = computed(() => isWorking(reviewerChat.value?.status))
const autoFixRecipientId = computed(() => {
  const meta = reviewerChat.value?.metadata as Record<string, unknown> | undefined
  const direct = meta?.plan_review_auto_fix_recipient_session_id
  if (typeof direct === 'string' && direct) return direct
  const reviewerId = reviewerSessionId.value
  if (!reviewerId) return ''
  return chats.sessions.find(session => (session.metadata as Record<string, unknown> | undefined)?.plan_review_auto_fix_recipient_session_id === reviewerId)?.id ?? ''
})
const autoFixRecipientActive = computed(() => Boolean(autoFixRecipientId.value))
const stopAvailable = computed(() => reviewerWorking.value || autoFixRecipientActive.value)
const launchBlocked = computed(() => !!pendingReview.value || phase.value === 'running' || !!stoppingSession.value || autoFixRecipientActive.value || plannerWorking.value || state.reviews.value.some(review =>
  chats.sessions.some(session => session.id === review.session_id && isWorking(session.status))))
// Completing the report precedes the end of its agent turn. Only sent discussion messages mean an answer is pending.
const reviewerAnswering = computed(() => reviewerWorking.value && !!detail.value?.remarks.some(r =>
  r.status === 'discussing' && r.messages.at(-1)?.author === 'developer' && !!r.messages.at(-1)?.sent))
const phaseText = computed(() => ({ none: '', running: 'Ревью выполняется…', stopped: 'Ревью остановлено', stalled: 'Ревьюер остановился', failed: 'Ревью не удалось', done: 'Ревью завершено' })[phase.value])
const stalledText = computed(() => {
  const why = reviewerChat.value?.status === 'error' ? 'Агент завершился с ошибкой' + (reviewerChat.value.reason ? ': ' + reviewerChat.value.reason : '') + '. ' : ''
  return phase.value === 'failed'
    ? why + 'Ревьюер не запустился. Проверьте агента в настройках и запустите ревью ещё раз.'
    : why + 'Ревьюер остановился, не сохранив итог (приложение закрывали или агент прервался). Готовые карточки можно разобрать, а ревью запустить ещё раз.'
})
const summaryLine = computed(() => {
  const parts: [string, number][] = [['Без решения', countOf('open')], ['Принято', countOf('accepted')], ['С ревьюером', countOf('discussing')],
    ['Отправлено', countOf('sent')], [`${L.value.recipientNom} ответил`, countOf('answered')], [`Учтено ${L.value.subjectIn}`, countOf('applied')], ['Закрыто', closedCount.value]]
  return parts.filter(([, n]) => n).map(([label, n]) => label + ' ' + n).join(' · ')
})
// One line telling what to do next, from the state of the cards.
const nextStep = computed(() => {
  if (!detail.value || !detail.value.remarks.length) return ''
  if (props.locked) return 'Очередь выполняется. Решения можно будет принимать, когда она закончится или будет остановлена.'
  if (props.readonly) return openRemarks.value.length ? 'Работа завершена. Оставшиеся карточки можно принять или закрыть; отправка на доработку недоступна.' : ''
  if (countOf('answered')) return `${L.value.recipientNom} ответил. Прочитайте ответы и решите по карточкам: принять, закрыть или обсудить с ревьюером.`
  if (askCount.value) return 'Ваши сообщения ждут отправки. Нажмите «Отправить ревьюеру»: он ответит в карточках.'
  if (countOf('discussing')) return `Есть карточки в обсуждении с ревьюером. Когда он ответит, примите или отклоните их — тогда ${L.value.recipient} можно будет отправить принятые.`
  if (countOf('open')) return `Решите по каждой карточке: «Принять» — исправить ${L.value.subject}, «Обсудить» — спросить ревьюера, «Отклонить» — не согласен.`
  if (acceptedCount.value) return `По всем карточкам есть решения. Нажмите «Отправить ${L.value.recipient}»: он исправит ${L.value.subject} по принятым.`
  if (countOf('sent')) return `${L.value.recipientNom} работает над отправленными карточками. Ответы и правки появятся здесь.`
  if (countOf('applied')) return 'Проверьте правки и закройте учтённые карточки — или верните в доработку, если нужно поправить ещё.'
  return props.target === 'plan' ? 'Все замечания разобраны. Можно запускать очередь на вкладке «Выполнение» или проверить план ещё раз.'
    : 'Все замечания разобраны. Можно отметить раздел готовым или проверить документ ещё раз.'
})
const unfinishedText = computed(() => {
  if (!detail.value || !isLatest.value) return ''
  const parts = [undecided.value && 'без решения: ' + undecided.value, acceptedCount.value && 'не отправлено ' + L.value.recipient + ': ' + acceptedCount.value].filter(Boolean)
  return parts.length ? 'В текущем раунде осталось ' + parts.join(', ') + '. Новый раунд откроется отдельно: ревьюер увидит ваши решения как историю, но ' + L.value.recipient + ' они не уйдут.' : ''
})
function plannerState(remark: Remark) {
  if (remark.status !== 'sent' || !remark.planner_session_id) return ''
  const chat = chats.sessions.find(s => s.id === remark.planner_session_id)
  return !chat ? 'missing' : chat.status === 'waiting' ? 'waiting' : ['starting', 'thinking'].includes(chat.status) ? 'working' : 'idle'
}
const reviewerName = computed(() => {
  const session = chats.sessions.find(s => s.id === detail.value?.review.session_id)
  return agents.agents.find(a => a.id === session?.agent_id)?.name || 'Ревьюер'
})
const reviewerSkill = computed(() => skills.value.find(s => s.id === detail.value?.review.skill_id)?.title ?? '')
const coverageIcons = { covered: '✅', missing: '❌', partial: '⚠' }
const coverageLabels = { covered: 'Покрыто', missing: 'Не покрыто', partial: 'Частично' }
// Identifiers of a document (D…/Q…) are looked up like the steps of a plan.
function focusStep(id: string) {
  const remark = detail.value?.remarks.find(r => !r.closed && r.status === 'open' && r.steps.some(s => !s.deleted && s.id === id))
  if (remark) focusCard(remark.id)
}
defineExpose({ focusStep })
const focused = ref(''), cards = new Map<string, Element>()
function setCard(id: string, el: Element | ComponentPublicInstance | null) {
  if (el) cards.set(id, '$el' in el ? el.$el : el)
  else cards.delete(id)
}
function cardNumber(id: string) { return (detail.value?.remarks.findIndex(r => r.id === id) ?? -1) + 1 }
async function focusCard(id: string) {
  const remark = detail.value?.remarks.find(r => r.id === id)
  visibility.reveal(id)
  focused.value = id
  await nextTick()
  cards.get(id)?.scrollIntoView({ block: 'nearest', behavior: 'smooth' })
  if (remark) emit('highlight', remark.steps.filter(s => !s.deleted).map(s => s.id))
}
// The settings sit in the panel, open until the first review exists and then behind «Новый раунд».
// They start from the previous round's agent, else from the project's review agent settings.
// What to check comes from the review instruction (Settings, project «Инструкции»).
const setupReady = ref(false), setupKey = ref(0), setupOpen = ref(true)
const autoFixEnabled = ref(false), autoFixTarget = ref<'author' | 'new'>('author')
const autoFixTargetOptions = [
  { value: 'author', label: 'Чат автора' },
  { value: 'new', label: 'Новый агент' },
]
let setupLoadToken = 0
const canLaunch = computed(() => !props.readonly && !props.locked && setupReady.value)
watch(() => state.reviews.value.length, (n, old) => { if (!old && n) setupOpen.value = false }, { immediate: true })
async function loadReviewDefaults(token: number, hadSession: boolean) {
  const projectId = props.projectId, target = props.target
  try {
    const response = await projectsEndpoints.gitSettings({ params: { id: projectId } })
    if (token !== setupLoadToken) return
    const raw = response && typeof response === 'object' ? response as Record<string, unknown> : {}
    const values = ((raw.values && typeof raw.values === 'object' ? raw.values : raw) ?? {}) as Record<string, unknown>
    const fixKey = { plan: 'plan_review_auto_fix', architecture: 'architecture_review_auto_fix', qa: 'qa_review_auto_fix' }[target]
    autoFixEnabled.value = Boolean(values[fixKey])
    if (!hadSession) {
      const configured = typeof values.review_agent_id === 'string' ? values.review_agent_id.trim() : ''
      const agentId = configured || props.defaultAgentId || ''
      const model = typeof values.review_agent_model === 'string' ? values.review_agent_model.trim() : ''
      const effort = typeof values.review_agent_effort === 'string' ? values.review_agent_effort.trim() : ''
      choice.value = { agent_id: agentId, ...(model ? { model } : {}), ...(effort ? { reasoning_effort: effort } : {}) }
      setupKey.value++
    }
  } catch { /* keep the default agent */ }
}
function loadSetup() {
  const token = ++setupLoadToken
  const session = chats.sessions.find(s => s.id === state.reviews.value[0]?.session_id)
  const hadSession = !!session
  choice.value = session ? { agent_id: session.agent_id, model: session.model, reasoning_effort: String(session.metadata.reasoningEffort || '') } : { agent_id: props.defaultAgentId || '' }
  autoFixEnabled.value = false
  autoFixTarget.value = 'author'
  setupKey.value++; setupReady.value = true
  void loadReviewDefaults(token, hadSession)
  void loadSkills(props.projectId, props.taskId)
}
// Project, group and global skills; the previous round's one stays chosen, else the first (as the server does).
async function loadSkills(p: string, t: string) {
  try {
    const value = await api.skills(p, t, props.target)
    if (p !== props.projectId || t !== props.taskId) return
    skills.value = value
    skill.value = value.find(s => s.id === state.reviews.value[0]?.skill_id)?.id || value[0]?.id || ''
  } catch { skills.value = []; skill.value = '' }
}
watch(() => [props.projectId, props.taskId, props.target, state.reviews.value[0]?.id], loadSetup, { immediate: true })
async function launch() {
  if (props.locked || props.readonly || launchBlocked.value || state.busy.value || !choice.value.agent_id) return
  // The wish is the text (its @path mentions are read by the reviewer in the project) and the attached text files.
  const blocks = wishField.value?.content() ?? []
  const composer = wishField.value
  const wish = blocks.flatMap(b => b.type === 'text' ? [b.text] : []).join('\n')
  const attachments = blocks.flatMap(b => b.type === 'resource' && 'text' in b.resource ? [{ name: decodeURIComponent(b.resource.uri.replace(/^file:\/+/, '')), content: b.resource.text }] : [])
  const picked = { ...choice.value }, skillValue = skill.value
  const projectId = props.projectId, taskId = props.taskId, targetValue = props.target
  const token = ++launchToken
  const live = () => token === launchToken && projectId === props.projectId && taskId === props.taskId && targetValue === props.target
  pendingReview.value = {
    id: 'pending-plan-review', project_id: projectId, task_id: taskId, agent_id: picked.agent_id, model: picked.model ?? '',
    title: '', status: 'starting', reason: '', policy: 'read-only', role: 'plan-reviewer',
    metadata: { reasoningEffort: picked.reasoning_effort },
  }
  setupOpen.value = false
  let ok = false
  try {
    ok = await state.run(() => api.launch(projectId, taskId, {
      ...picked, ...(skillValue ? { skill_id: skillValue } : {}), wish, ...(attachments.length ? { attachments } : {}),
      auto_fix: { enabled: autoFixEnabled.value, target: autoFixTarget.value },
    }, targetValue))
  } finally {
    if (token === launchToken) {
      pendingReview.value = null
      if (!ok && live()) setupOpen.value = true
    }
  }
  if (ok && live()) composer?.clear()
}
// No dialog: the planner that wrote the plan continues if it is free, otherwise a new one starts with the default agent.
// Sending asks who gets the cards: a free chat of the author (the one that wrote the document is preselected) or a new agent.
const NEW_RECIPIENT = 'new'
const sendOpen = ref(false)
const recipients = ref<{ id: string; title: string; available: boolean; busy: boolean }[]>([]), recipient = ref(NEW_RECIPIENT), authorChoice = ref<Launch>({ agent_id: '' })
// Chats are named as in the chat tabs: the entity and the number among the task's chats of this kind, oldest first.
const chatNames = computed(() => {
  const own = chats.sessions.filter(s => s.task_id === props.taskId && (props.target === 'plan' ? s.role === 'planner' : s.role === 'material-author' && s.metadata?.material_type === props.target))
    .sort((a, b) => (a.created_at ?? '').localeCompare(b.created_at ?? ''))
  const label = { plan: 'План', architecture: 'Архитектура', qa: 'QA' }[props.target]
  return new Map(own.map((s, i) => [s.id, `${label} ${i + 1}`]))
})
const recipientOptions = computed(() => [
  ...recipients.value.map(s => ({ value: s.id, label: chatNames.value.get(s.id) ?? s.title, description: s.available ? '' : s.busy ? 'отвечает сейчас' : 'нельзя продолжить', disabled: !s.available })),
  { value: NEW_RECIPIENT, label: 'Новый агент' },
])
async function openSend() {
  if (!detail.value || props.locked || props.readonly || state.busy.value || !canSend.value) return
  try {
    const found = await api.recipients(props.projectId, props.taskId, props.target)
    recipients.value = found.sessions
    recipient.value = found.default_session_id ?? found.sessions.find(s => s.available)?.id ?? NEW_RECIPIENT
  } catch { recipients.value = []; recipient.value = NEW_RECIPIENT }
  sendOpen.value = true
}
async function send() {
  if (!detail.value || props.locked || props.readonly || state.busy.value || !canSend.value) return
  const fresh = recipient.value === NEW_RECIPIENT
  if (fresh && !authorChoice.value.agent_id) { state.error.value = 'Выберите агента, которому отправить карточки'; sendOpen.value = false; return }
  const input = fresh ? { ...authorChoice.value, session_id: null } : { session_id: recipient.value }
  sendOpen.value = false
  sending.value = `Отправляю карточки ${L.value.recipient}…`
  try { await state.run(() => api.send(props.projectId, props.taskId, detail.value!.review.id, input)) } finally { sending.value = '' }
}
watch(() => [props.projectId, props.taskId, props.target], () => { ++launchToken; pendingReview.value = null; sendOpen.value = false; focused.value = ''; emit('highlight', []) })
watch(state.selected, () => { focused.value = ''; emit('highlight', []) })
</script>
<style scoped>
.review-panel { flex: 0 0 44%; min-width: 0; overflow-y: auto; padding: 16px; border-left: 1px solid var(--border); display: flex; flex-direction: column; gap: 12px; font-size: var(--fs-md); }
.review-journal { flex: 1; min-height: 0; }
.toolbar { display: flex; align-items: center; justify-content: space-between; gap: 8px; flex-wrap: wrap; }
h3, p { margin: 0; } h3 { font-size: var(--fs-md); }
.muted { color: var(--text-muted); }
.warn { color: var(--warning-text); }
.counts { color: var(--text-muted); font-size: var(--fs-sm); }
.next { padding: 8px 10px; border: 1px solid var(--border); border-radius: var(--radius-sm); background: var(--bg2); }
.spacer { flex: 1; }
.error-box { display: flex; align-items: center; justify-content: space-between; gap: 12px; padding: 8px 12px; border: 1px solid var(--danger); border-radius: var(--radius-sm); background: var(--danger-soft); color: var(--danger-hover); }
.activity { display: flex; align-items: center; gap: 8px; padding: 8px 12px; border-radius: var(--radius-sm); font-weight: 600; background: var(--warning-soft); color: var(--warning-text); }
.activity .phase-dot { animation: phase-pulse 1.2s ease-in-out infinite; }
.report-link { padding: 8px 12px; border-radius: var(--radius-sm); background: var(--accent-soft); color: var(--accent-hover); }
.report-link .link { margin-left: 4px; }
.toolbar-actions { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; margin-left: auto; }
.phase { display: flex; align-items: center; gap: 8px; padding: 8px 12px; border-radius: var(--radius-sm); font-weight: 600; background: var(--bg3); color: var(--text-muted); }
.phase-dot { width: 8px; height: 8px; border-radius: var(--radius-round); background: currentColor; flex-shrink: 0; }
.phase-running { background: var(--warning-soft); color: var(--warning-text); }
.phase-running .phase-dot { animation: phase-pulse 1.2s ease-in-out infinite; }
.phase-done { background: var(--accent-soft); color: var(--accent-hover); }
.phase-failed, .phase-stalled { background: var(--danger-soft); color: var(--danger-hover); }
@keyframes phase-pulse { 0%, 100% { opacity: 1; } 50% { opacity: 0.3; } }
.toolbar .on { background: var(--bg-hover); }
.setup { display: flex; flex-direction: column; gap: 10px; padding: 10px 12px 12px; border: 1px solid var(--border); border-radius: var(--radius); background: var(--bg2); flex-shrink: 0; }
.setup-grid { display: grid; grid-template-columns: auto minmax(0, 1fr); align-items: center; gap: 8px 12px; }
.setup-label:last-of-type { align-self: start; padding-top: 8px; }
.setup-label { font-size: var(--fs-xs); color: var(--text-muted); text-transform: uppercase; letter-spacing: 0.4px; }
.setup-controls { display: flex; align-items: center; gap: 6px; min-width: 0; }
.setup-auto-fix { flex-wrap: wrap; gap: 8px; }
.setup-actions { display: flex; justify-content: flex-end; }
.table-wrap { overflow-x: auto; flex-shrink: 0; }
table { border-collapse: collapse; width: 100%; font-size: var(--fs-sm); }
td, th { padding: 6px; border-bottom: 1px solid var(--border); text-align: left; vertical-align: top; overflow-wrap: anywhere; }
.link { border: 0; background: none; color: var(--blue-hover); cursor: pointer; }
label { display: flex; flex-direction: column; gap: 6px; }
@media (max-width: 900px) { .review-panel { flex-basis: 50%; } }
</style>

