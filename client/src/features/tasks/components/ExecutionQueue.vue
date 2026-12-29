<template>
  <section class="queue">
    <header class="queue-head">
      <div class="queue-heading">
        <span class="section-label">Очередь</span>
        <AppBadge dot  :tone="statusTone">{{ statusText }}</AppBadge>
        <span v-if="summary" class="queue-summary">{{ summary }}</span>
      </div>
      <div class="queue-controls">
        <AppButton v-if="currentOrchestratorChat" size="sm" variant="subtle" title="Чат оркестратора очереди" :data-orchestrator-chat="currentOrchestratorChat" @click="$emit('open-chat', currentOrchestratorChat)">Оркестратор</AppButton>
        <template v-if="status === 'running'">
          <AppButton
            size="sm"
            :variant="queue.queue.value?.pauseRequested ? 'blue' : 'ghost'"
            :title="queue.queue.value?.pauseRequested ? 'Очередь встанет на паузу, когда закончится текущий этап. Нажмите, чтобы отменить' : 'Поставить очередь на паузу, когда закончится текущий этап'"
            @click="queue.pauseAfterStage(!queue.queue.value?.pauseRequested)"
          >⏸ {{ queue.queue.value?.pauseRequested ? 'Пауза после этапа' : 'Пауза' }}</AppButton>
          <AppButton size="sm" variant="danger-ghost" @click="stop">■ Остановить</AppButton>
        </template>
        <template v-else-if="status === 'paused'">
          <AppButton size="sm" variant="primary" @click="queue.resume()">▶ Продолжить</AppButton>
          <AppButton size="sm" variant="danger-ghost" @click="stop">■ Остановить</AppButton>
        </template>
        <template v-else>
          <AppButton v-if="pendingCount && !taskDone" size="sm" variant="primary" @click="$emit('start')">
            ▶ {{ resumable ? 'Продолжить' : 'Запустить' }}
          </AppButton>
          <AppMenu v-if="stages.length || history.length" :items="queueMenu" title="Очередь" />
        </template>
      </div>
    </header>

    <div v-if="status === 'paused' && hookFailureKind" class="hook-failure" role="alert" :data-hook-failure="hookFailureKind">
      <div class="hook-failure-head">
        <AppBadge tone="warning">Хук {{ hookFailureKind }}</AppBadge>
        <span>Очередь остановлена: хук репозитория завершился ошибкой</span>
      </div>
      <p class="hook-failure-reason">{{ hookFailureText }}</p>
      <div class="hook-failure-actions">
        <AppButton size="xs" variant="primary" :disabled="hookBusy" @click="retryHook">Повторить</AppButton>
        <AppButton size="xs" variant="ghost" :disabled="hookBusy" @click="skipHook">Пропустить</AppButton>
      </div>
    </div>
    <div v-else-if="status === 'paused'" class="banner warn">
      Этап {{ (queue.queue.value?.stageIndex ?? 0) + 1 }} выполнен. Проверьте результат и продолжите очередь.
    </div>
    <div v-else-if="status === 'stopped' || status === 'failed'" class="banner">
      {{ queue.queue.value?.reason || 'Очередь остановлена' }}.
      <template v-if="pendingCount"> Невыполненные шаги запустятся снова, когда вы продолжите очередь.</template>
    </div>
    <div v-else-if="frozen" class="banner subtle">Очередь выполняется и не редактируется. Чтобы что-то поменять, остановите её.</div>

    <div class="orchestrator-config" data-orchestrator-config>
      <div class="orchestrator-head">
        <AppSwitch :model-value="orchestratorConfig.enabled" :disabled="!editable" @update:model-value="setOrchestratorEnabled">Оркестратор очереди</AppSwitch>
        <span class="orchestrator-hint">Все вопросы шагов и согласование отклонений идут через его чат</span>
      </div>
      <div class="orchestrator-controls">
        <AppSelect :popup-max-width="220" size="sm" :disabled="!editable" heading="Агент оркестратора очереди" :model-value="orchestratorConfig.agentId" :options="orchestratorAgentOptions" placeholder="Агент из настроек проекта" @update:model-value="setOrchestratorAgent" />
        <AppSelect v-if="orchestratorModels.length" :popup-max-width="220" size="sm" :disabled="!editable" prefix="Модель" :model-value="orchestratorConfig.model" :options="[{ value: '', label: 'По умолчанию агента' }, ...orchestratorModels]" @update:model-value="setOrchestratorModel" />
        <AppSelect v-if="orchestratorEfforts.length" :popup-max-width="220" size="sm" :disabled="!editable" prefix="Рассуждения" :model-value="orchestratorConfig.reasoningEffort" :options="[{ value: '', label: 'По умолчанию агента' }, ...orchestratorEfforts]" @update:model-value="setOrchestratorEffort" />
      </div>
    </div>

    <DeviationsPanel :plan-version="planVersion ?? null" :orchestrator-enabled="resolvedOrchestratorEnabled" :repos="repos" @open-chat="$emit('open-chat', $event)" />

    <div v-if="!stages.length" class="queue-empty">
      <template v-if="history.length">Предыдущая очередь выполнена — она в истории ниже. Добавьте шаги, чтобы собрать новую.</template>
      <template v-else>Выберите шаги плана и добавьте их в очередь. Шаги одного этапа выполняются параллельно, этапы — по порядку. Внизу очереди можно добавить финальное ревью изменений задачи.</template>
    </div>

    <div v-if="editable && pendingCount > 1" class="queue-hint">
      Чтобы шаги шли параллельно, перетащите карточку за ⠿ на другой этап или выберите этап в её меню ⋯. Между этапами — отдельный этап.
    </div>

    <div class="stages" :class="{ dragging: !!dragId }">
      <template v-for="(stage, i) in stages" :key="stage.id">
        <div
          v-if="dragId"
          class="gap-drop"
          :class="{ over: overGap === i }"
          @dragover.prevent="overGap = i; overStage = null"
          @dragleave="overGap = null"
          @drop.prevent="drop({ index: i })"
        >Отдельным этапом</div>
        <div
          class="stage"
          :style="{ '--stage-color': stageColor(i) }"
          :class="{ current: frozen && i === queue.queue.value?.stageIndex, finished: isFinished(stage), parallel: stage.sessions.length > 1, 'multi-repo': isParallelRepos(stage), over: overStage === stage.id, final: isReviewStage(stage) }"
          @dragover.prevent="dragId && !isReviewStage(stage) && (overStage = stage.id, overGap = null)"
          @dragleave.self="overStage = null"
          @drop.prevent="!isReviewStage(stage) && drop({ stageId: stage.id })"
        >
          <div class="stage-head">
            <span class="stage-num"><span class="stage-dot" />{{ isReviewStage(stage) ? 'Финал · ревью' : `Этап ${i + 1}` }}</span>
            <span v-if="reviewIterationLabel(stage)" class="stage-iteration" data-review-iteration>{{ reviewIterationLabel(stage) }}</span>
            <span v-if="stage.sessions.length > 1" class="stage-parallel" title="Шаги этого этапа выполняются одновременно">∥ параллельно · {{ stage.sessions.length }}</span>
            <span v-if="isParallelRepos(stage)" class="stage-repos" data-stage-repos>
              <AppBadge v-for="repo in stageRepos(stage)" :key="repo.id" tone="info" :title="repo.key ? '@' + repo.key : repo.name">{{ repo.name }}</AppBadge>
            </span>
            <span v-if="frozen && i === queue.queue.value?.stageIndex" class="stage-current">{{ status === 'paused' ? 'на паузе' : 'сейчас' }}</span>
            <span class="spacer" />
            <AppButton v-if="editable && isReviewStage(stage)" size="xs" variant="danger-ghost" title="Убрать финальное ревью из очереди" @click="queue.removeStage(stage.id)">Убрать ревью</AppButton>
            <AppButton
              v-if="editable && i < stages.length - 1"
              variant="subtle" size="xs" :pressed="stage.pauseAfter"
              :title="stage.pauseAfter ? 'Очередь остановится после этого этапа — нажмите, чтобы убрать' : 'Остановить очередь после этого этапа, чтобы проверить результат'"
              @click="queue.updateStage(stage.id, { pauseAfter: !stage.pauseAfter })"
            >⏸ пауза после</AppButton>
            <span v-else-if="stage.pauseAfter && i < stages.length - 1" class="pause-toggle on static">⏸ пауза после</span>
            <AppMenu v-if="editable && !isReviewStage(stage)" :items="stageMenu(stage)" size="xs" title="Этап" />
          </div>
          <div v-if="editable && stageHasReview(stage) && AutoFixConfigForm && loadedGitSettings" class="stage-auto-fix" data-stage-auto-fix @click.stop>
            <div class="stage-auto-fix-title">Автоисправление после ревью</div>
            <AutoFixConfigForm
              :model-value="stage.reviewAutoFix ?? null"
              :project-id="queue.queue.value?.projectId ?? app.currentProject?.id ?? ''"
              :default-agent-id="app.currentProject?.default_agent_id ?? null"
              :settings="loadedGitSettings"
              :disabled="!editable"
              @update:model-value="setReviewAutoFix(stage.id, $event)"
            />
          </div>
          <div class="stage-sessions">
            <QueueSessionItem
              v-for="s in stage.sessions"
              :key="s.id"
              :session="s"
              :stage="stage"
              :stage-number="i + 1"
              :state="stateOf(s)"
              :agents="agents"
              :steps="steps"
              :selected="selectedId === s.id"
              :editable="editable"
              :orchestrator-enabled="resolvedOrchestratorEnabled"
              :repo="repoOf(s)"
              :parallel-repo="isParallelRepos(stage)"
              @select="$emit('select', s.id)"
              @open="$emit('open', s.id)"
              @drag-start="dragId = $event"
              @drag-end="endDrag"
            />
          </div>
        </div>
      </template>
      <div
        v-if="dragId && stages.length"
        class="gap-drop"
        :class="{ over: overGap === stages.length }"
        @dragover.prevent="overGap = stages.length; overStage = null"
        @dragleave="overGap = null"
        @drop.prevent="drop({ index: stages.length })"
      >Отдельным этапом в конец</div>
      <div v-if="editable && !dragId" class="review-slot-text">
        <AppButton variant="subtle" size="sm" :disabled="!agents.length" :title="agents.length ? '' : 'Нет настроенных агентов'" @click="addReview">
          {{ hasReview ? '+ Добавить ревьюера' : '+ Ревью в конце очереди' }}
        </AppButton>
        <span v-if="!hasReview">Когда все шаги выполнятся, агент прочитает изменения задачи и оставит замечания черновиками в «Коде». Агента и модель можно выбрать после добавления.</span>
      </div>
    </div>

    <!-- Earlier runs: out of the way, but their agents' chats stay one click away -->
    <div v-if="history.length" class="history">
      <AppButton variant="subtle" size="sm" :aria-expanded="showHistory" @click="showHistory = !showHistory">
        <UIIconChevronRight :class="{ open: showHistory }" />
        Выполненные ранее · {{ history.length }} {{ runsWord(history.length) }}
      </AppButton>
      <div v-if="showHistory" class="history-runs">
        <div v-for="run in history" :key="run.id" class="history-run">
          <div class="history-date">
            <span>{{ formatDate(run.finishedAt) }}</span>
            <AppButton v-if="run.orchestratorSessionId" variant="link" size="xs" title="Чат оркестратора очереди этого запуска" :data-orchestrator-chat="run.orchestratorSessionId" @click="$emit('open-chat', run.orchestratorSessionId!)">Оркестратор</AppButton>
          </div>
          <template v-for="(stage, i) in run.stages" :key="stage.id">
            <QueueSessionItem
              v-for="s in stage.sessions"
              :key="s.id"
              class="history-session"
              :session="s"
              :stage="stage"
              :stage-number="i + 1"
              :state="stateOf(s)"
              :agents="agents"
              :steps="steps"
              :selected="selectedId === s.id"
              :editable="false"
              :orchestrator-enabled="resolvedOrchestratorEnabled"
              :repo="repoOf(s)"
              :parallel-repo="isParallelRepos(stage)"
              @select="$emit('select', s.id)"
              @open="$emit('open', s.id)"
            />
          </template>
        </div>
      </div>
    </div>
  </section>
</template>

<script setup lang="ts">
import AppBadge from '@shared/ui/AppBadge.vue'
import { IconChevronRight as UIIconChevronRight } from '@shared/ui/icons'
import { computed, inject, ref, watch } from 'vue'
import type { Agent, CodeReviewAutoFixConfig, OrchestratorQueueSession, PlanStep, Project, ProjectGitSettings, QueueOrchestratorConfig, QueueStage } from '@contracts'
import AppButton from '@shared/ui/AppButton.vue'
import AppMenu, { type MenuItem } from '@shared/ui/AppMenu.vue'
import AppSelect from '@shared/ui/AppSelect.vue'
import AppSwitch from '@shared/ui/AppSwitch.vue'
import { useAppStore } from '@core/stores/app'
import { useChatStore, modelAndEffort } from '@features/agent-chat'
import { AutoFixConfigForm } from '@features/code'
import { projectsEndpoints } from '@features/projects'
import { TaskQueueKey } from '../composables/useTaskQueue'
import { isReviewStage, orchestratorConfigFromSettings, queueStatusLabel, sessionState, stageColor } from '../utils/queue-status'
import QueueSessionItem from './QueueSessionItem.vue'
import DeviationsPanel from './DeviationsPanel.vue'

const props = withDefaults(defineProps<{
  agents: Agent[]
  steps: PlanStep[]
  selectedId: string | null
  taskDone: boolean
  planVersion?: number | null
  orchestratorDefaults?: QueueOrchestratorConfig | null
  orchestratorEnabled?: boolean
  /** The review agent from the project settings (global → group → project, then the default agent). */
  reviewAgentId?: string | null
  multitask?: boolean
  repos?: Project[]
}>(), { orchestratorEnabled: undefined, multitask: false, repos: () => [] })
defineEmits<{ select: [id: string]; open: [id: string]; 'open-chat': [id: string]; start: [] }>()

const queue = inject(TaskQueueKey)!
const app = useAppStore()
const chatStore = useChatStore()

const stages = computed(() => queue.stages.value)
const status = computed(() => queue.queue.value?.status ?? 'idle')
const frozen = computed(() => queue.frozen.value)
const editable = computed(() => !frozen.value && !props.taskDone)
const currentOrchestratorChat = computed(() => queue.queue.value?.orchestratorSessionId ?? null)

type RepoBadge = { id: string; name: string; key: string | null }
const repoById = computed(() => new Map(props.repos.map(repo => [repo.id, repo])))
function repoOf(session: OrchestratorQueueSession): RepoBadge | null {
  if (!session.projectId) return null
  const repo = repoById.value.get(session.projectId)
  return repo
    ? { id: repo.id, name: repo.name, key: repo.key }
    : { id: session.projectId, name: session.projectId, key: null }
}
function stageRepos(stage: QueueStage): RepoBadge[] {
  const seen = new Set<string>()
  const repos: RepoBadge[] = []
  for (const session of stage.sessions) {
    const repo = repoOf(session)
    if (repo && !seen.has(repo.id)) { seen.add(repo.id); repos.push(repo) }
  }
  return repos
}
const isParallelRepos = (stage: QueueStage) => stage.sessions.length > 1 && stageRepos(stage).length > 1

type HookFailureKind = 'before_start' | 'after_complete'
const hookFailureKind = computed<HookFailureKind | null>(() => {
  if (status.value !== 'paused') return null
  const reason = (queue.queue.value?.reason ?? '').trim()
  if (/after_complete/i.test(reason)) return 'after_complete'
  const stage = stages.value[queue.queue.value?.stageIndex ?? 0]
  if (stage?.sessions.some(session => session.status === 'waiting_for_developer')) return 'before_start'
  if (/before_start/i.test(reason)) return 'before_start'
  const waitingReason = queue.sessions.value
    .filter(session => session.status === 'waiting_for_developer')
    .map(session => session.reason ?? '')
    .join('\n')
  if (/after_complete/i.test(waitingReason)) return 'after_complete'
  if (/before_start/i.test(waitingReason)) return 'before_start'
  return null
})
const hookFailureText = computed(() => {
  if (!hookFailureKind.value) return ''
  const reason = (queue.queue.value?.reason ?? '').trim()
  if (reason) return reason
  return queue.sessions.value
    .filter(session => session.status === 'waiting_for_developer' && session.reason)
    .map(session => session.reason)
    .filter(Boolean)
    .join('\n')
})
const hookBusy = ref(false)
async function retryHook() {
  if (hookBusy.value) return
  hookBusy.value = true
  try { await queue.resume() } finally { hookBusy.value = false }
}
async function skipHook() {
  const kind = hookFailureKind.value
  if (hookBusy.value || !kind) return
  hookBusy.value = true
  try {
    const stage = stages.value[queue.queue.value?.stageIndex ?? 0]
    if (kind === 'before_start') {
      const ids = (stage?.sessions ?? []).filter(session => session.status === 'waiting_for_developer').map(session => session.id)
      for (const id of ids) await queue.sessionAction(id, 'skip')
    } else {
      const id = stage?.sessions[0]?.id ?? queue.sessions.value[0]?.id
      if (id) await queue.sessionAction(id, 'skip')
    }
  } finally { hookBusy.value = false }
}

// ── Queue orchestrator: settings prefilled from the project, editable before a run ──
const loadedDefaults = ref<QueueOrchestratorConfig | null>(null)
const loadedGitSettings = ref<Partial<ProjectGitSettings> | null>(null)
const orchestratorDefaults = computed(() => props.orchestratorDefaults ?? loadedDefaults.value)
const orchestratorConfig = computed(() => {
  const saved = queue.queue.value?.orchestrator
  const defaults = orchestratorDefaults.value
  const agentId = saved?.agentId ?? defaults?.agentId ?? ''
  // Project model/effort belong to the project's orchestrator agent; another agent inherits its own defaults.
  const inheritsDefaults = agentId === (defaults?.agentId ?? '')
  return {
    enabled: saved?.enabled ?? defaults?.enabled ?? false,
    agentId,
    model: saved?.model ?? (inheritsDefaults ? defaults?.model ?? '' : ''),
    reasoningEffort: saved?.reasoningEffort ?? (inheritsDefaults ? defaults?.reasoningEffort ?? '' : ''),
  }
})
const resolvedOrchestratorEnabled = computed(() => {
  if (props.orchestratorEnabled !== undefined) return props.orchestratorEnabled
  const saved = queue.queue.value?.orchestrator
  return saved ? saved.enabled : !!orchestratorDefaults.value?.enabled
})
const orchestratorAgentOptions = computed(() => props.agents.map(a => ({ value: a.id, label: a.name })))
const orchestratorChoices = computed(() => modelAndEffort(chatStore.agentOptions?.[orchestratorConfig.value.agentId]))
const orchestratorModels = computed(() => orchestratorChoices.value.models)
const orchestratorEfforts = computed(() => orchestratorChoices.value.efforts)
watch(() => orchestratorConfig.value.agentId, id => {
  if (id && !chatStore.agentOptions?.[id]) void chatStore.fetchAgentOptions(id)
}, { immediate: true })

let defaultsProject = ''
async function loadOrchestratorDefaults(id: string) {
  if (!id || defaultsProject === id) return
  defaultsProject = id
  loadedGitSettings.value = null
  const current = () => id === (queue.queue.value?.projectId ?? app.currentProject?.id)
  try {
    const data = await projectsEndpoints.gitSettings({ params: { id } })
    if (!current()) return
    const raw = data && typeof data === 'object' ? data as Record<string, unknown> : {}
    const values = ((raw.values && typeof raw.values === 'object' ? raw.values : raw) ?? {}) as Partial<ProjectGitSettings>
    loadedGitSettings.value = values
    if (props.orchestratorDefaults == null) loadedDefaults.value = orchestratorConfigFromSettings(values)
  } catch {
    if (current()) {
      if (!loadedGitSettings.value) loadedGitSettings.value = {}
      if (props.orchestratorDefaults == null) loadedDefaults.value = null
    }
  }
}
watch(() => [queue.queue.value?.projectId, app.currentProject?.id] as const, ([queueProject, currentProject]) => {
  const id = queueProject ?? currentProject
  if (id && defaultsProject !== id) void loadOrchestratorDefaults(id)
}, { immediate: true })
function stageHasReview(stage: QueueStage) {
  return stage.sessions.some(session => session.kind === 'review')
}
function reviewIterationLabel(stage: QueueStage) {
  const iterations = stage.sessions.filter(session => session.kind === 'review').map(session => session.reviewIteration ?? 1)
  if (!iterations.length) return ''
  const iteration = Math.max(1, ...iterations)
  const total = Math.max(iteration, stage.reviewAutoFix?.iterations ?? 1)
  if (iteration <= 1 && total <= 1) return ''
  return `Итерация ${iteration}/${total}`
}
function setReviewAutoFix(stageId: string, config: CodeReviewAutoFixConfig) {
  if (!editable.value) return
  const stage = stages.value.find(st => st.id === stageId)
  if (!stage) return
  if (stage.reviewAutoFix && JSON.stringify(stage.reviewAutoFix) === JSON.stringify(config)) return
  void queue.updateStage(stageId, { reviewAutoFix: config })
}

function saveOrchestrator(patch: Partial<{ enabled: boolean; agentId: string; model: string; reasoningEffort: string }>) {
  if (!editable.value) return
  const saved = queue.queue.value?.orchestrator
  const config: QueueOrchestratorConfig = {
    enabled: patch.enabled ?? saved?.enabled ?? orchestratorDefaults.value?.enabled ?? false,
  }
  const agentId = patch.agentId !== undefined ? patch.agentId : saved?.agentId
  if (agentId) config.agentId = agentId
  // Keep an explicit empty string: it means the agent's own default, while an omitted field inherits the project's.
  const model = 'model' in patch ? patch.model : saved?.model
  if (model !== undefined) config.model = model
  const reasoningEffort = 'reasoningEffort' in patch ? patch.reasoningEffort : saved?.reasoningEffort
  if (reasoningEffort !== undefined) config.reasoningEffort = reasoningEffort
  void queue.setOrchestratorConfig(config)
}
const setOrchestratorEnabled = (enabled: boolean) => saveOrchestrator({ enabled })
const setOrchestratorAgent = (agentId: string) => saveOrchestrator({ agentId, model: '', reasoningEffort: '' })
const setOrchestratorModel = (model: string) => saveOrchestrator({ model })
const setOrchestratorEffort = (reasoningEffort: string) => saveOrchestrator({ reasoningEffort })

const hasReview = computed(() => stages.value.some(stage => stage.sessions.some(session => session.kind === 'review')))
function addReview() {
  const agentId = props.reviewAgentId || app.currentProject?.default_agent_id || props.agents[0]?.id
  if (agentId) void queue.addSessions([{ kind: 'review', agentId, queueMode: 'execute', permissionPolicy: 'ask' }], 'new')
}

function chat(id?: string) { return id ? chatStore.sessions.find(c => c.id === id) : undefined }
function stateOf(s: OrchestratorQueueSession) { return sessionState(s, chat(s.sessionId)) }
const isFinished = (stage: QueueStage) => stage.sessions.every(s => s.status === 'complete')

const states = computed(() => queue.sessions.value.map(stateOf))
const doneCount = computed(() => queue.sessions.value.filter(s => s.status === 'complete').length)
const pendingCount = computed(() => queue.sessions.value.length - doneCount.value)
const summary = computed(() => {
  const running = states.value.filter(s => s.live && !s.attention).length
  const attention = states.value.filter(s => s.attention).length
  const waiting = queue.sessions.value.filter(s => s.status === 'queued' || s.status === 'stopped').length
  return [
    running && `${running} в работе`,
    attention && `${attention} ждёт вас`,
    waiting && `${waiting} в очереди`,
    doneCount.value && `${doneCount.value} готово`,
    queue.finishedDeviations?.value ? `новых отклонений: ${queue.finishedDeviations.value}` : '',
  ].filter(Boolean).join(' · ')
})
const statusText = computed(() => status.value === 'idle' && !stages.value.length ? 'Пусто' : queueStatusLabel(status.value))
const statusTone = computed(() => ({ running: 'open', paused: 'progress', finished: 'done', failed: 'danger' } as Record<string, string>)[status.value] ?? 'neutral')

async function stop() {
  const ok = await app.confirm('Работающие агенты будут остановлены. Выполненные шаги останутся выполненными, остальные можно будет запустить снова.', { title: 'Остановить очередь?', confirmLabel: 'Остановить' })
  if (ok) await queue.stop()
}

// "Продолжить" only picks up an interrupted run; anything else is a new run.
const resumable = computed(() => (status.value === 'stopped' || status.value === 'failed')
  && queue.sessions.value.some(s => s.status === 'stopped' || s.status === 'complete'))

const history = computed(() => queue.history.value)
const showHistory = ref(false)
function runsWord(n: number) {
  const tens = n % 100, ones = n % 10
  return tens >= 11 && tens <= 14 ? 'запусков' : ones === 1 ? 'запуск' : ones >= 2 && ones <= 4 ? 'запуска' : 'запусков'
}
const formatDate = (iso: string) => new Date(iso).toLocaleString('ru-RU', { day: 'numeric', month: 'long', hour: '2-digit', minute: '2-digit' })

const queueMenu = computed<MenuItem[]>(() => [
  ...(stages.value.length ? [
    { label: 'Убрать выполненные', hint: 'Убрать из очереди шаги, которые уже готовы', disabled: !doneCount.value, action: () => queue.clearFinished() },
    { label: 'Очистить очередь', danger: true, action: async () => {
      if (await app.confirm('Убрать из очереди все этапы? План и выполненные шаги не изменятся.', { title: 'Очистить очередь?', confirmLabel: 'Очистить' })) await queue.clearAll()
    } },
  ] : []),
  ...(history.value.length ? [{ label: 'Очистить историю', hint: 'Забыть предыдущие запуски. Чаты агентов останутся во вкладке агентов', action: () => queue.clearHistory() }] : []),
])

function stageMenu(stage: QueueStage): MenuItem[] {
  const others = stages.value.map((st, i) => ({ st, i })).filter(({ st }) => st.id !== stage.id && !isFinished(st) && !isReviewStage(st))
  return [
    ...(others.length ? [{ heading: 'Объединить с этапом' }] : []),
    ...others.map(({ st, i }) => ({
      label: `Этапом ${i + 1}`,
      hint: 'Шаги обоих этапов выполнятся одновременно, на месте этапа ' + (i + 1),
      action: () => queue.mergeStages(stage.id, st.id),
    })),
    ...(others.length ? [{ separator: true }] : []),
    { label: 'Удалить этап', danger: true, action: () => queue.removeStage(stage.id) },
  ]
}

// ── Drag & drop: onto a stage = run in parallel with it, onto a gap = its own stage ──
const dragId = ref<string | null>(null)
const overStage = ref<string | null>(null)
const overGap = ref<number | null>(null)
function endDrag() { dragId.value = null; overStage.value = null; overGap.value = null }
function drop(to: { stageId: string } | { index: number }) {
  const id = dragId.value
  endDrag()
  if (!id) return
  const from = stages.value.find(st => st.sessions.some(s => s.id === id))
  if ('stageId' in to && from?.id === to.stageId) return
  void queue.moveSession(id, to)
}
</script>

<style scoped>
.queue { display: flex; flex-direction: column; gap: 10px; }
.queue-head { display: flex; align-items: center; gap: 12px; flex-wrap: wrap; min-height: var(--size-sm); }
.queue-heading { display: flex; align-items: center; gap: 8px; flex: 1; min-width: 0; flex-wrap: wrap; }
.section-label { font-size: var(--fs-xs); font-weight: 600; color: var(--text-muted); text-transform: uppercase; letter-spacing: 0.5px; }
.queue-summary { font-size: var(--fs-sm); color: var(--text-muted); }
.queue-controls { display: flex; align-items: center; gap: 6px; }

.banner { font-size: var(--fs-sm); line-height: 1.45; padding: 8px 12px; border-radius: var(--radius-sm); border: 1px solid var(--border); background: var(--bg2); color: var(--text-muted); }
.banner.warn { border-color: var(--warning); background: var(--warning-soft); color: var(--warning-text); }
.banner.subtle { border-style: dashed; }
.hook-failure { display: flex; flex-direction: column; gap: 8px; padding: 10px 12px; border: 1px solid var(--warning); border-radius: var(--radius-sm); background: var(--warning-soft); color: var(--warning-text); }
.hook-failure-head { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; font-size: var(--fs-sm); }
.hook-failure-reason { margin: 0; font-size: var(--fs-sm); line-height: 1.5; white-space: pre-wrap; overflow-wrap: anywhere; color: var(--text); }
.hook-failure-actions { display: flex; flex-wrap: wrap; gap: 6px; }
.orchestrator-config { display: flex; flex-direction: column; gap: 6px; padding: 8px 10px; border: 1px dashed var(--border-strong); border-radius: var(--radius-sm); background: var(--bg2); }
.orchestrator-head { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
.orchestrator-hint { font-size: var(--fs-xs); color: var(--text-faint); }
.orchestrator-controls { display: flex; flex-wrap: wrap; gap: 6px; }
.queue-hint { font-size: var(--fs-sm); color: var(--text-faint); line-height: 1.45; margin-top: -2px; }
.queue-empty { font-size: var(--fs-md); color: var(--text-muted); padding: 16px; border: 1px dashed var(--border-strong); border-radius: var(--radius); text-align: center; line-height: 1.5; }

.stages { display: flex; flex-direction: column; gap: 8px; }
.stages.dragging { gap: 4px; }
.stage { display: flex; flex-direction: column; gap: 6px; padding: 8px; border: 1px solid var(--border); border-left: 3px solid var(--stage-color); border-radius: var(--radius); background: var(--bg); transition: border-color var(--motion-fast), background var(--motion-fast); }
.stage.current { border-color: var(--stage-color); box-shadow: 0 0 0 1px var(--stage-color); }
.stage.multi-repo { border-color: color-mix(in srgb, var(--blue-hover) 45%, var(--border)); }
.stage.finished { opacity: 0.75; }
.stage.final { border-style: dashed; border-left-style: solid; }
.review-slot { display: flex; align-items: center; gap: 12px; padding: 10px 12px; border: 1px dashed var(--border-strong); border-radius: var(--radius); background: none; color: var(--text-muted); font-family: inherit; text-align: left; cursor: pointer; transition: border-color var(--motion-fast), background var(--motion-fast); }
.review-slot:hover:not(:disabled) { border-color: var(--blue-hover); background: var(--blue-soft); color: var(--text); }
.review-slot:disabled { cursor: default; opacity: 0.6; }
.review-plus { font-size: var(--fs-xl); line-height: 1; color: var(--blue-hover); }
.review-slot-text { display: flex; flex-direction: column; gap: 2px; font-size: var(--fs-sm); line-height: 1.45; }
.review-slot-text strong { font-size: var(--fs-md); color: var(--text); }
.stage.over { border-color: var(--blue-hover); background: var(--blue-soft); }
.stage-head { display: flex; align-items: center; gap: 8px; padding: 0 2px; min-height: var(--size-xs); }
.stage-num { display: inline-flex; align-items: center; gap: 6px; font-size: var(--fs-xs); font-weight: 600; color: var(--stage-color); text-transform: uppercase; letter-spacing: 0.4px; }
.stage-dot { width: 8px; height: 8px; border-radius: var(--radius-xs); background: var(--stage-color); }
.stage-iteration { font-size: var(--fs-xs); color: var(--text-muted); white-space: nowrap; }
.stage-auto-fix { display: flex; flex-direction: column; gap: 6px; padding: 8px; border: 1px dashed var(--border-strong); border-radius: var(--radius-sm); background: var(--bg2); }
.stage-auto-fix-title { font-size: var(--fs-xs); font-weight: 600; color: var(--text-muted); text-transform: uppercase; letter-spacing: 0.4px; }

.history { display: flex; flex-direction: column; gap: 8px; padding-top: 4px; border-top: 1px solid var(--border); }
.history > button svg { width: 14px; height: 14px; transition: transform var(--motion-modal); }
.history > button svg.open { transform: rotate(90deg); }
.history-runs { display: flex; flex-direction: column; gap: 12px; }
.history-run { display: flex; flex-direction: column; gap: 4px; }
.history-date { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; font-size: var(--fs-xs); color: var(--text-faint); }
.history-session { opacity: 0.8; }
.stage-parallel { font-size: var(--fs-xs); color: var(--text-muted); }
.stage-repos { display: inline-flex; flex-wrap: wrap; align-items: center; gap: 4px; }
.stage-current { font-size: var(--fs-xs); color: var(--blue-hover); font-weight: 600; }
.spacer { flex: 1; }
.stage-sessions { display: flex; flex-direction: column; gap: 6px; }

.pause-toggle { font-size: var(--fs-xs); font-family: inherit; padding: 2px 8px; border-radius: var(--radius-pill); border: 1px dashed var(--border-strong); background: none; color: var(--text-faint); cursor: pointer; white-space: nowrap; }
.pause-toggle:hover { border-color: var(--warning); color: var(--warning-text); }
.pause-toggle.on { border-style: solid; border-color: var(--warning); color: var(--warning-text); background: var(--warning-soft); }
.pause-toggle.static { cursor: default; }

.gap-drop { font-size: var(--fs-xs); color: var(--text-faint); text-align: center; padding: 6px; border: 1px dashed var(--border-strong); border-radius: var(--radius-sm); }
.gap-drop.over { border-color: var(--blue-hover); color: var(--blue-hover); background: var(--blue-soft); }
</style>
