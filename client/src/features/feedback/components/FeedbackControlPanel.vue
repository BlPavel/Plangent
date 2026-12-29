<template>
  <section class="feedback-panel" :aria-label="scope === 'group' ? 'Управление замечаниями группы' : 'Управление замечаниями проекта'">
    <div class="panel-head">
      <div class="cycle-summary">
        <h2 class="panel-title">Цикл {{ dashboard.active_cycle.cycle_number }}</h2>
        <span class="panel-meta" :title="dashboard.active_cycle.started_at">начат {{ formatDate(dashboard.active_cycle.started_at) }}</span>
      </div>
      <div class="counters">
        <span class="counter">Задач: <strong>{{ dashboard.active_metrics.tasks_count }}</strong></span>
        <span class="counter">Не разобрано: <strong>{{ dashboard.unprocessed_raw_count }}</strong></span>
        <span class="counter">Карточек: <strong>{{ dashboard.active_metrics.remarks_total }}</strong></span>
      </div>
    </div>

    <div class="pickers">
      <div class="picker" role="group" aria-label="Модель для разбора">
        <span class="picker-title">Разбор</span>
        <AppSelect :model-value="state.extractor.agentId" :options="agentOptions" prefix="Агент" size="sm" :popup-max-width="220" @update:model-value="setAgent('extractor', $event)" />
        <AppSelect v-if="state.extractor.agentId && (extractorOptions.models.length || state.extractor.model)" :model-value="state.extractor.model" :options="modelOptions('extractor')" prefix="Модель" size="sm" :popup-max-width="240" @update:model-value="state.extractor.model = $event" />
        <AppSelect v-if="state.extractor.agentId && (extractorOptions.efforts.length || state.extractor.effort)" :model-value="state.extractor.effort" :options="effortOptions('extractor')" prefix="Рассуждения" size="sm" :popup-max-width="240" @update:model-value="state.extractor.effort = $event" />
      </div>
      <div class="picker" role="group" aria-label="Модель для анализа">
        <span class="picker-title">Анализ</span>
        <AppSelect :model-value="state.analyzer.agentId" :options="agentOptions" prefix="Агент" size="sm" :popup-max-width="220" @update:model-value="setAgent('analyzer', $event)" />
        <AppSelect v-if="state.analyzer.agentId && (analyzerOptions.models.length || state.analyzer.model)" :model-value="state.analyzer.model" :options="modelOptions('analyzer')" prefix="Модель" size="sm" :popup-max-width="240" @update:model-value="state.analyzer.model = $event" />
        <AppSelect v-if="state.analyzer.agentId && (analyzerOptions.efforts.length || state.analyzer.effort)" :model-value="state.analyzer.effort" :options="effortOptions('analyzer')" prefix="Рассуждения" size="sm" :popup-max-width="240" @update:model-value="state.analyzer.effort = $event" />
      </div>
    </div>
    <p v-if="!agents.agents.length" class="hint">Нет доступных агентов — добавьте агента в настройках.</p>

    <div class="actions">
      <AppButton variant="primary" size="sm" data-feedback-start="extract" :disabled="controlsDisabled" :title="startHint" @click="start('extract')">{{ startingKind === 'extract' ? 'Запуск…' : 'Разобрать' }}</AppButton>
      <AppButton variant="blue" size="sm" data-feedback-start="analyze" :disabled="controlsDisabled" :title="startHint" @click="start('analyze')">{{ startingKind === 'analyze' ? 'Запуск…' : 'Проанализировать' }}</AppButton>
      <AppButton variant="ghost" size="sm" data-feedback-start="extract_and_analyze" :disabled="controlsDisabled" :title="startHint" @click="start('extract_and_analyze')">{{ startingKind === 'extract_and_analyze' ? 'Запуск…' : 'Разобрать и проанализировать' }}</AppButton>
    </div>

    <div class="status-row">
      <div v-if="activeRun" class="active-run" role="status" data-feedback-active-run>
        <AppBadge tone="progress" dot pulse>Идёт {{ kindLabel(activeRun.kind).toLowerCase() }}</AppBadge>
        <AppButton size="xs" variant="danger-ghost" data-feedback-cancel :disabled="cancelling" @click="$emit('cancel', activeRun.id)">{{ cancelling ? 'Отмена…' : 'Отменить' }}</AppButton>
      </div>
      <span class="spacer" />
      <AppButton size="sm" variant="ghost" data-feedback-new-cycle :disabled="!!activeRun || startingKind !== null" :title="activeRun ? 'Дождитесь завершения запуска или отмените его' : 'Закрыть текущий цикл и открыть следующий'" @click="$emit('new-cycle')">Начать новый цикл</AppButton>
    </div>

    <p v-if="error" class="error" role="alert">{{ error }}</p>

    <div v-if="latestRun" class="latest-run" data-feedback-latest>
      <span class="latest-label">Последний запуск:</span>
      <span>{{ kindLabel(latestRun.kind) }} · {{ runStatusLabel(latestRun.status) }}</span>
      <span>обработано {{ latestRun.raw_processed }}, карточек {{ latestRun.cards_created }}, шум {{ latestRun.noise_filtered }}</span>
      <span v-if="latestRun.error" class="run-error">{{ latestRun.error }}</span>
    </div>

    <div v-if="orderedRuns.length" class="run-history">
      <div class="history-title">История запусков</div>
      <AppItemCard v-for="run in orderedRuns" :key="run.id" compact nested class="run-card" :data-run-id="run.id">
        <template #title>
          <span>{{ kindLabel(run.kind) }}</span>
          <AppBadge :tone="runStatusTone(run.status)" dot>{{ runStatusLabel(run.status) }}</AppBadge>
        </template>
        <template v-if="run.extract_session_id || run.analyze_session_id" #actions>
          <AppButton v-if="run.extract_session_id" size="xs" variant="ghost" data-feedback-open="extract" @click="$emit('open-session', { sessionId: run.extract_session_id, mode: 'extract', run })">Журнал разбора</AppButton>
          <AppButton v-if="run.analyze_session_id" size="xs" variant="ghost" data-feedback-open="analyze" @click="$emit('open-session', { sessionId: run.analyze_session_id, mode: 'analyze', run })">Чат анализа</AppButton>
        </template>
        <div class="run-meta">
          <span :title="run.created_at">{{ formatDate(run.created_at) }}</span>
          <span>Обработано: {{ run.raw_processed }}</span>
          <span>Карточек: {{ run.cards_created }}</span>
          <span>Шум: {{ run.noise_filtered }}</span>
        </div>
        <div v-if="run.error" class="run-error" role="alert">{{ run.error }}</div>
      </AppItemCard>
    </div>
  </section>
</template>

<script setup lang="ts">
import { computed, reactive, watch } from 'vue'
import type {
  FeedbackAgentSelection,
  FeedbackDashboard,
  FeedbackRun,
  FeedbackRunKind,
  FeedbackRunStatus,
  FeedbackScope,
  FeedbackSettingsState,
} from '@contracts'
import AppBadge from '@shared/ui/AppBadge.vue'
import AppButton from '@shared/ui/AppButton.vue'
import AppItemCard from '@shared/ui/AppItemCard.vue'
import AppSelect from '@shared/ui/AppSelect.vue'
import { useAgentsStore } from '@features/agents'
import { useChatStore, modelAndEffort } from '@features/agent-chat'

type FeedbackRole = 'extractor' | 'analyzer'
interface RoleState {
  agentId: string
  model: string
  effort: string
}

const props = withDefaults(defineProps<{
  scope: FeedbackScope
  scopeId: string
  dashboard: FeedbackDashboard
  runs: FeedbackRun[]
  settings: FeedbackSettingsState | null
  startingKind?: FeedbackRunKind | null
  cancelling?: boolean
  error?: string
}>(), { startingKind: null, cancelling: false, error: '' })

const emit = defineEmits<{
  start: [payload: { kind: FeedbackRunKind; extractor?: FeedbackAgentSelection; analyzer?: FeedbackAgentSelection }]
  cancel: [runId: string]
  'open-session': [payload: { sessionId: string; mode: 'extract' | 'analyze'; run: FeedbackRun }]
  'new-cycle': []
}>()

const agents = useAgentsStore()
const chat = useChatStore()
if (!agents.agents.length) void agents.load()

const state = reactive<Record<FeedbackRole, RoleState>>({
  extractor: { agentId: '', model: '', effort: '' },
  analyzer: { agentId: '', model: '', effort: '' },
})

function configuredSelection(role: FeedbackRole): FeedbackAgentSelection | null | undefined {
  return role === 'extractor' ? props.settings?.values.extractor_agent : props.settings?.values.analyzer_agent
}

function seedRole(role: FeedbackRole) {
  const configured = configuredSelection(role)
  state[role].agentId = configured?.agent_id ?? ''
  state[role].model = configured?.model ?? ''
  state[role].effort = configured?.effort ?? ''
}

function seed() {
  seedRole('extractor')
  seedRole('analyzer')
}

watch(() => props.settings, seed, { immediate: true })
watch(() => [props.scope, props.scopeId], seed)

function setAgent(role: FeedbackRole, agentId: string) {
  state[role].agentId = agentId
  state[role].model = ''
  state[role].effort = ''
}

const agentOptions = computed(() => {
  const options: { value: string; label: string }[] = [{ value: '', label: 'По умолчанию' }]
  for (const agent of agents.agents) options.push({ value: agent.id, label: agent.name })
  for (const role of ['extractor', 'analyzer'] as const) {
    const id = state[role].agentId
    if (id && !options.some(option => option.value === id)) options.push({ value: id, label: id })
  }
  return options
})

function ensureOptions(agentId: string) {
  if (!agentId || chat.agentOptions?.[agentId]) return
  void chat.fetchAgentOptions?.(agentId)?.catch?.(() => {})
}
watch(() => state.extractor.agentId, ensureOptions, { immediate: true })
watch(() => state.analyzer.agentId, ensureOptions, { immediate: true })

const extractorOptions = computed(() => modelAndEffort(chat.agentOptions?.[state.extractor.agentId]))
const analyzerOptions = computed(() => modelAndEffort(chat.agentOptions?.[state.analyzer.agentId]))

function modelOptions(role: FeedbackRole) {
  const source = role === 'extractor' ? extractorOptions.value : analyzerOptions.value
  const options = [{ value: '', label: 'По умолчанию агента' }, ...source.models]
  const current = state[role].model
  if (current && !options.some(option => option.value === current)) options.push({ value: current, label: current })
  return options
}

function effortOptions(role: FeedbackRole) {
  const source = role === 'extractor' ? extractorOptions.value : analyzerOptions.value
  const options = [{ value: '', label: 'По умолчанию агента' }, ...source.efforts]
  const current = state[role].effort
  if (current && !options.some(option => option.value === current)) options.push({ value: current, label: current })
  return options
}

function selection(role: FeedbackRole): FeedbackAgentSelection | undefined {
  const current = state[role]
  if (!current.agentId) return undefined
  const result: FeedbackAgentSelection = { agent_id: current.agentId }
  if (current.model.trim()) result.model = current.model.trim()
  if (current.effort.trim()) result.effort = current.effort.trim()
  return result
}

const allRuns = computed<FeedbackRun[]>(() => {
  const byId = new Map<string, FeedbackRun>()
  if (props.dashboard.latest_run) byId.set(props.dashboard.latest_run.id, props.dashboard.latest_run)
  for (const run of props.runs) byId.set(run.id, run)
  return [...byId.values()].sort((a, b) => b.created_at.localeCompare(a.created_at))
})
const orderedRuns = computed(() => allRuns.value)
const latestRun = computed(() => allRuns.value[0] ?? null)
const activeRun = computed(() => allRuns.value.find(run => run.status === 'running') ?? null)
const controlsDisabled = computed(() => props.startingKind !== null || !!activeRun.value)
const startHint = computed(() => activeRun.value
  ? 'Дождитесь завершения текущего запуска или отмените его'
  : 'Запустить обработку замечаний для активного цикла')

const KIND_LABEL: Record<FeedbackRunKind, string> = {
  extract: 'Разбор',
  analyze: 'Анализ',
  extract_and_analyze: 'Разбор и анализ',
}
const STATUS_LABEL: Record<FeedbackRunStatus, string> = {
  running: 'Выполняется',
  completed: 'Завершён',
  failed: 'Ошибка',
  cancelled: 'Отменён',
}
function kindLabel(kind: FeedbackRunKind): string { return KIND_LABEL[kind] ?? kind }
function runStatusLabel(status: FeedbackRunStatus): string { return STATUS_LABEL[status] ?? status }
function runStatusTone(status: FeedbackRunStatus): string {
  return ({ running: 'progress', completed: 'done', failed: 'danger', cancelled: 'neutral' } as Record<FeedbackRunStatus, string>)[status] ?? 'neutral'
}

function formatDate(value: string): string {
  const date = new Date(value)
  if (Number.isNaN(date.getTime())) return value
  return date.toLocaleString('ru-RU', { day: '2-digit', month: '2-digit', year: 'numeric', hour: '2-digit', minute: '2-digit' })
}

function start(kind: FeedbackRunKind) {
  if (controlsDisabled.value) return
  const payload: { kind: FeedbackRunKind; extractor?: FeedbackAgentSelection; analyzer?: FeedbackAgentSelection } = { kind }
  if (kind === 'extract' || kind === 'extract_and_analyze') {
    const extractor = selection('extractor')
    if (extractor) payload.extractor = extractor
  }
  if (kind === 'analyze' || kind === 'extract_and_analyze') {
    const analyzer = selection('analyzer')
    if (analyzer) payload.analyzer = analyzer
  }
  emit('start', payload)
}
</script>

<style scoped>
.feedback-panel {
  display: flex;
  flex-direction: column;
  gap: var(--sp-3);
  padding: var(--sp-4);
  background: var(--bg2);
  border: 1px solid var(--border);
  border-radius: var(--radius);
  min-width: 0;
}
.panel-head { display: flex; align-items: flex-start; justify-content: space-between; gap: var(--sp-3); flex-wrap: wrap; }
.cycle-summary { display: flex; align-items: baseline; gap: var(--sp-2); flex-wrap: wrap; }
.panel-title { font-size: var(--fs-lg); font-weight: var(--fw-semibold); }
.panel-meta { font-size: var(--fs-sm); color: var(--text-muted); }
.counters { display: flex; align-items: center; gap: var(--sp-3); flex-wrap: wrap; font-size: var(--fs-sm); color: var(--text-muted); }
.counter strong { color: var(--text); font-weight: var(--fw-semibold); }
.pickers { display: flex; flex-wrap: wrap; gap: var(--sp-4); }
.picker { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; }
.picker-title { font-size: var(--fs-sm); font-weight: var(--fw-medium); color: var(--text-muted); }
.hint { font-size: var(--fs-sm); color: var(--text-faint); }
.actions { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; }
.status-row { display: flex; align-items: center; gap: var(--sp-2); flex-wrap: wrap; }
.spacer { flex: 1; }
.active-run { display: flex; align-items: center; gap: var(--sp-2); flex-wrap: wrap; }
.error { font-size: var(--fs-sm); color: var(--danger-hover); overflow-wrap: anywhere; }
.latest-run { display: flex; flex-wrap: wrap; align-items: baseline; gap: var(--sp-2); font-size: var(--fs-sm); color: var(--text-muted); padding: var(--sp-2) var(--sp-3); background: var(--bg); border: 1px solid var(--border); border-radius: var(--radius-sm); }
.latest-label { font-weight: var(--fw-medium); color: var(--text); }
.run-history { display: flex; flex-direction: column; gap: var(--sp-2); }
.history-title { font-size: var(--fs-sm); font-weight: var(--fw-semibold); color: var(--text-muted); }
.run-card { min-width: 0; }
.run-meta { display: flex; flex-wrap: wrap; gap: var(--sp-3); font-size: var(--fs-xs); color: var(--text-muted); }
.run-error { font-size: var(--fs-sm); color: var(--danger-hover); overflow-wrap: anywhere; }
</style>
