<template>
  <section class="feedback-settings" :data-feedback-settings-scope="scope">
    <div v-if="!state" class="load-state">
      <p v-if="loading" class="field-hint" role="status">Загрузка настроек…</p>
      <template v-else>
        <p class="error" role="alert">{{ loadError || 'Не удалось загрузить настройки «Замечания».' }}</p>
        <AppButton variant="ghost" size="sm" @click="reload">Повторить</AppButton>
      </template>
    </div>

    <template v-else>
      <p v-if="error" class="error" role="alert" data-feedback-settings-error>{{ error }}</p>

      <!-- Capture toggle -->
      <div class="setting-field">
        <div class="field-head">
          <span class="field-label">Сбор замечаний</span>
          <AppBadge :tone="sourceTone('capture_enabled')" :data-feedback-source="sourceOf('capture_enabled')">{{ sourceText(sourceOf('capture_enabled')) }}</AppBadge>
          <AppButton
            v-if="isOwn('capture_enabled')"
            variant="link"
            size="xs"
            title="Сбросить значение этого уровня"
            data-feedback-reset="capture_enabled"
            :disabled="saving"
            @click="resetField('capture_enabled')"
          >сбросить</AppButton>
        </div>
        <AppSwitch
          :model-value="Boolean(state.values.capture_enabled)"
          :disabled="saving"
          :aria-label="'Сбор замечаний'"
          @update:model-value="setCaptureEnabled"
        >Собирать замечания из рабочих чатов, ревью и GitLab</AppSwitch>
        <small class="field-hint">Пассивно сохраняет реплики разработчика, замечания ревью и треды GitLab в локальную базу. Отключение останавливает запись новых сигналов, уже собранные данные остаются.</small>
        <small v-if="!isOwn('capture_enabled')" class="field-hint">Сейчас: {{ state.values.capture_enabled ? 'включён' : 'выключен' }} ({{ sourceText(sourceOf('capture_enabled')) }}).</small>
      </div>

      <!-- Extractor agent -->
      <div class="setting-field" role="group" aria-label="Агент для разбора">
        <div class="field-head">
          <span class="field-label">Агент для разбора</span>
          <AppBadge :tone="sourceTone('extractor_agent')" :data-feedback-source="sourceOf('extractor_agent')">{{ sourceText(sourceOf('extractor_agent')) }}</AppBadge>
          <AppButton
            v-if="isOwn('extractor_agent')"
            variant="link"
            size="xs"
            title="Сбросить значение этого уровня"
            data-feedback-reset="extractor_agent"
            :disabled="saving"
            @click="resetField('extractor_agent')"
          >сбросить</AppButton>
        </div>
        <div class="agent-row">
          <AppSelect
            :model-value="extractorAgentId"
            :options="agentOptions"
            prefix="Агент"
            label="Агент для разбора"
            size="sm"
            :popup-max-width="220"
            :disabled="saving"
            @update:model-value="setAgentSelection('extractor_agent', $event)"
          />
          <AppSelect
            v-if="extractorAgentId && (extractorReported.models.length || extractorSelection?.model)"
            :model-value="extractorSelection?.model ?? ''"
            :options="modelOptions('extractor_agent')"
            prefix="Модель"
            label="Модель для разбора"
            size="sm"
            :popup-max-width="240"
            :disabled="saving"
            @update:model-value="setAgentPart('extractor_agent', 'model', $event)"
          />
          <AppSelect
            v-if="extractorAgentId && (extractorReported.efforts.length || extractorSelection?.effort)"
            :model-value="extractorSelection?.effort ?? ''"
            :options="effortOptions('extractor_agent')"
            prefix="Рассуждения"
            label="Глубина рассуждений для разбора"
            size="sm"
            :popup-max-width="240"
            :disabled="saving"
            @update:model-value="setAgentPart('extractor_agent', 'effort', $event)"
          />
        </div>
        <small class="field-hint">Лёгкая модель разбирает сырые сигналы в карточки замечаний. Если агент не выбран, используется агент по умолчанию проекта или первый активный.</small>
        <small v-if="!isOwn('extractor_agent')" class="field-hint">Сейчас: {{ selectionText('extractor_agent') }} ({{ sourceText(sourceOf('extractor_agent')) }}).</small>
        <small v-else-if="!extractorSelection" class="field-hint">Явно не задан — будет выбран агент по умолчанию проекта.</small>
      </div>

      <!-- Analyzer agent -->
      <div class="setting-field" role="group" aria-label="Агент для анализа">
        <div class="field-head">
          <span class="field-label">Агент для анализа</span>
          <AppBadge :tone="sourceTone('analyzer_agent')" :data-feedback-source="sourceOf('analyzer_agent')">{{ sourceText(sourceOf('analyzer_agent')) }}</AppBadge>
          <AppButton
            v-if="isOwn('analyzer_agent')"
            variant="link"
            size="xs"
            title="Сбросить значение этого уровня"
            data-feedback-reset="analyzer_agent"
            :disabled="saving"
            @click="resetField('analyzer_agent')"
          >сбросить</AppButton>
        </div>
        <div class="agent-row">
          <AppSelect
            :model-value="analyzerAgentId"
            :options="agentOptions"
            prefix="Агент"
            label="Агент для анализа"
            size="sm"
            :popup-max-width="220"
            :disabled="saving"
            @update:model-value="setAgentSelection('analyzer_agent', $event)"
          />
          <AppSelect
            v-if="analyzerAgentId && (analyzerReported.models.length || analyzerSelection?.model)"
            :model-value="analyzerSelection?.model ?? ''"
            :options="modelOptions('analyzer_agent')"
            prefix="Модель"
            label="Модель для анализа"
            size="sm"
            :popup-max-width="240"
            :disabled="saving"
            @update:model-value="setAgentPart('analyzer_agent', 'model', $event)"
          />
          <AppSelect
            v-if="analyzerAgentId && (analyzerReported.efforts.length || analyzerSelection?.effort)"
            :model-value="analyzerSelection?.effort ?? ''"
            :options="effortOptions('analyzer_agent')"
            prefix="Рассуждения"
            label="Глубина рассуждений для анализа"
            size="sm"
            :popup-max-width="240"
            :disabled="saving"
            @update:model-value="setAgentPart('analyzer_agent', 'effort', $event)"
          />
        </div>
        <small class="field-hint">Тяжёлая модель разбирает сводку цикла, сравнивает «Было → Стало» и предлагает правки инструкций и скиллов.</small>
        <small v-if="!isOwn('analyzer_agent')" class="field-hint">Сейчас: {{ selectionText('analyzer_agent') }} ({{ sourceText(sourceOf('analyzer_agent')) }}).</small>
        <small v-else-if="!analyzerSelection" class="field-hint">Явно не задан — будет выбран агент по умолчанию проекта.</small>
      </div>

      <!-- Thresholds -->
      <div class="numeric-grid">
        <div class="setting-field">
          <div class="form-field">
            <label :for="minSampleId">Минимальное число задач в цикле</label>
            <AppInput
              :id="minSampleId"
              :model-value="minSampleInput"
              type="number"
              min="1"
              step="1"
              size="sm"
              :invalid="minSampleInvalid"
              @update:model-value="onMinSampleInput"
              @change="flushNumericNow"
            />
            <span class="field-hint">Если в цикле меньше задач, статусы сравнения получают пометку «Мало данных».</span>
          </div>
          <div class="field-meta">
            <AppBadge :tone="sourceTone('min_sample_tasks')" :data-feedback-source="sourceOf('min_sample_tasks')">{{ sourceText(sourceOf('min_sample_tasks')) }}</AppBadge>
            <AppButton
              v-if="isOwn('min_sample_tasks')"
              variant="link"
              size="xs"
              title="Сбросить значение этого уровня"
              data-feedback-reset="min_sample_tasks"
              :disabled="saving"
              @click="resetField('min_sample_tasks')"
            >сбросить</AppButton>
          </div>
          <small v-if="minSampleInvalid" class="error">Введите целое число не меньше 1.</small>
        </div>

        <div class="setting-field">
          <div class="form-field">
            <label :for="rawBufferId">Хранить разобранное сырьё, дней</label>
            <AppInput
              :id="rawBufferId"
              :model-value="rawBufferInput"
              type="number"
              min="0"
              step="1"
              size="sm"
              :invalid="rawBufferInvalid"
              @update:model-value="onRawBufferInput"
              @change="flushNumericNow"
            />
            <span class="field-hint">0 — удалять обработанные сырые записи сразу после разбора.</span>
          </div>
          <div class="field-meta">
            <AppBadge :tone="sourceTone('raw_buffer_days')" :data-feedback-source="sourceOf('raw_buffer_days')">{{ sourceText(sourceOf('raw_buffer_days')) }}</AppBadge>
            <AppButton
              v-if="isOwn('raw_buffer_days')"
              variant="link"
              size="xs"
              title="Сбросить значение этого уровня"
              data-feedback-reset="raw_buffer_days"
              :disabled="saving"
              @click="resetField('raw_buffer_days')"
            >сбросить</AppButton>
          </div>
          <small v-if="rawBufferInvalid" class="error">Введите целое число не меньше 0.</small>
        </div>
      </div>

      <div class="settings-foot">
        <SaveStatus :state="status" />
      </div>
    </template>
  </section>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import type {
  FeedbackAgentSelection,
  FeedbackSettings,
  FeedbackSettingsState,
  SettingsChangedEvent,
} from '@contracts'
import AppBadge from '@shared/ui/AppBadge.vue'
import AppButton from '@shared/ui/AppButton.vue'
import AppInput from '@shared/ui/AppInput.vue'
import AppSelect from '@shared/ui/AppSelect.vue'
import AppSwitch from '@shared/ui/AppSwitch.vue'
import SaveStatus, { type SaveState } from '@shared/ui/SaveStatus.vue'
import { errorText } from '@shared/utils/errorText'
import { useAppStore } from '@core/stores/app'
import { useAgentsStore } from '@features/agents'
import { useChatStore, modelAndEffort } from '@features/agent-chat'
import { onSettingsChanged } from '@features/settings'
import { useProjectsStore } from '@features/projects'
import { useFeedbackStore, feedbackSettingsKey } from '../stores/feedback'

type SettingsScope = 'global' | 'group' | 'project'
type SettingKey = keyof FeedbackSettings
type AgentKey = 'extractor_agent' | 'analyzer_agent'
type AgentPart = 'model' | 'effort'

const props = defineProps<{
  scope: SettingsScope
  scopeId?: string
}>()

const app = useAppStore()
const feedback = useFeedbackStore()
const agents = useAgentsStore()
const projects = useProjectsStore()
const chat = useChatStore()

if (!agents.agents.length) void agents.load()

const key = computed(() => feedbackSettingsKey(props.scope, props.scopeId))
const state = computed<FeedbackSettingsState | null>(() => feedback.settingsFor(props.scope, props.scopeId))
const loading = computed(() => feedback.settingsLoading[key.value] ?? false)
const loadError = computed(() => feedback.settingsErrors[key.value] ?? '')

const error = ref('')
const pendingSaves = ref(0)
const saved = ref(false)
const timerPending = ref(false)
const minSampleInput = ref('')
const rawBufferInput = ref('')
const minSampleId = computed(() => `feedback-min-sample-tasks-${props.scope}${props.scopeId ? '-' + props.scopeId : ''}`)
const rawBufferId = computed(() => `feedback-raw-buffer-days-${props.scope}${props.scopeId ? '-' + props.scopeId : ''}`)

let minDirty = false
let rawDirty = false
let numericTimer: ReturnType<typeof setTimeout> | undefined

const saving = computed(() => pendingSaves.value > 0)
const status = computed<SaveState>(() => {
  if (pendingSaves.value > 0) return 'saving'
  if (timerPending.value) return 'pending'
  return saved.value ? 'saved' : 'idle'
})

const minSampleInvalid = computed(() => {
  const value = parseIntegerInput(minSampleInput.value)
  return value === null || value < 1
})
const rawBufferInvalid = computed(() => {
  const value = parseIntegerInput(rawBufferInput.value)
  return value === null || value < 0
})

const extractorSelection = computed<FeedbackAgentSelection | null>(() => state.value?.values.extractor_agent ?? null)
const analyzerSelection = computed<FeedbackAgentSelection | null>(() => state.value?.values.analyzer_agent ?? null)
const extractorAgentId = computed(() => extractorSelection.value?.agent_id ?? '')
const analyzerAgentId = computed(() => analyzerSelection.value?.agent_id ?? '')
const extractorReported = computed(() => modelAndEffort(chat.agentOptions?.[extractorAgentId.value]))
const analyzerReported = computed(() => modelAndEffort(chat.agentOptions?.[analyzerAgentId.value]))

const agentOptions = computed(() => {
  const options: { value: string; label: string }[] = [{ value: '', label: 'По умолчанию' }]
  for (const agent of agents.agents) options.push({ value: agent.id, label: agent.name })
  for (const agentKey of ['extractor_agent', 'analyzer_agent'] as const) {
    const id = selectionFor(agentKey)?.agent_id
    if (id && !options.some(option => option.value === id)) options.push({ value: id, label: id })
  }
  return options
})

function parseIntegerInput(raw: string): number | null {
  const trimmed = raw.trim()
  if (!/^-?\d+$/.test(trimmed)) return null
  const value = Number(trimmed)
  return Number.isSafeInteger(value) ? value : null
}

async function load(): Promise<void> {
  try {
    await feedback.loadSettings({ scope: props.scope, scopeId: props.scopeId })
  } catch {
    // The error is exposed from the store as loadError.
  }
}

function reload(): void {
  void load()
}

function cancelNumericTimer(): void {
  if (numericTimer !== undefined) {
    clearTimeout(numericTimer)
    numericTimer = undefined
  }
  timerPending.value = false
}

function scheduleNumericSave(): void {
  if (numericTimer !== undefined) clearTimeout(numericTimer)
  timerPending.value = true
  numericTimer = setTimeout(() => {
    numericTimer = undefined
    void flushNumeric()
  }, 600)
}

async function flushNumeric(): Promise<void> {
  cancelNumericTimer()
  const current = state.value
  if (!current) return
  const patch: Partial<FeedbackSettings> = {}
  if (minDirty) {
    const value = parseIntegerInput(minSampleInput.value)
    if (value === null || value < 1) {
      // Leave the dirty input for the user to correct; the inline error explains the limit.
    } else if (value === current.values.min_sample_tasks) {
      minDirty = false
      minSampleInput.value = String(current.values.min_sample_tasks)
    } else {
      patch.min_sample_tasks = value
    }
  }
  if (rawDirty) {
    const value = parseIntegerInput(rawBufferInput.value)
    if (value === null || value < 0) {
      // Leave the dirty input for the user to correct; the inline error explains the limit.
    } else if (value === current.values.raw_buffer_days) {
      rawDirty = false
      rawBufferInput.value = String(current.values.raw_buffer_days)
    } else {
      patch.raw_buffer_days = value
    }
  }
  if (Object.keys(patch).length === 0) return
  const result = await applySave({ settings: patch })
  if (!result) return
  if (minDirty && parseIntegerInput(minSampleInput.value) === result.values.min_sample_tasks) {
    minDirty = false
    minSampleInput.value = String(result.values.min_sample_tasks)
  }
  if (rawDirty && parseIntegerInput(rawBufferInput.value) === result.values.raw_buffer_days) {
    rawDirty = false
    rawBufferInput.value = String(result.values.raw_buffer_days)
  }
}

async function applySave(payload: {
  settings?: Partial<FeedbackSettings>
  reset?: SettingKey[]
}): Promise<FeedbackSettingsState | null> {
  const scope = props.scope
  const scopeId = props.scopeId
  error.value = ''
  pendingSaves.value += 1
  try {
    const result = await feedback.saveSettings({ scope, scopeId, ...payload })
    if (props.scope === scope && props.scopeId === scopeId) {
      saved.value = true
      return result
    }
    return null
  } catch (cause) {
    if (props.scope === scope && props.scopeId === scopeId) {
      saved.value = false
      error.value = errorText(cause)
      app.toast(error.value, 'error')
    }
    return null
  } finally {
    if (props.scope === scope && props.scopeId === scopeId) {
      pendingSaves.value = Math.max(0, pendingSaves.value - 1)
    }
  }
}

function flushNumericNow(): void {
  if (timerPending.value || minDirty || rawDirty) void flushNumeric()
}

function onMinSampleInput(value: string): void {
  minSampleInput.value = value
  minDirty = true
  saved.value = false
  error.value = ''
  scheduleNumericSave()
}

function onRawBufferInput(value: string): void {
  rawBufferInput.value = value
  rawDirty = true
  saved.value = false
  error.value = ''
  scheduleNumericSave()
}

function sourceOf(setting: SettingKey): FeedbackSettingsState['sources'][SettingKey] {
  return state.value?.sources[setting] ?? 'default'
}

function isOwn(setting: SettingKey): boolean {
  return sourceOf(setting) === 'own'
}

function sourceTone(setting: SettingKey): string {
  return isOwn(setting) ? 'info' : 'neutral'
}

function sourceText(source: FeedbackSettingsState['sources'][SettingKey]): string {
  return source === 'own'
    ? 'задано здесь'
    : source === 'group'
      ? 'из группы'
      : source === 'global'
        ? 'из глобальных настроек'
        : 'по умолчанию'
}

function agentName(id: string): string {
  return agents.agents.find(agent => agent.id === id)?.name ?? id
}

function selectionFor(agentKey: AgentKey): FeedbackAgentSelection | null {
  return state.value?.values[agentKey] ?? null
}

function selectionText(agentKey: AgentKey): string {
  const selection = selectionFor(agentKey)
  if (!selection) return 'не задан'
  return [agentName(selection.agent_id), selection.model, selection.effort].filter(Boolean).join(' · ')
}

function agentSelectionPatch(agentKey: AgentKey, value: FeedbackAgentSelection | null): Partial<FeedbackSettings> {
  return agentKey === 'extractor_agent' ? { extractor_agent: value } : { analyzer_agent: value }
}

function setCaptureEnabled(value: boolean): void {
  void applySave({ settings: { capture_enabled: value } })
}

function setAgentSelection(agentKey: AgentKey, agentId: string): void {
  const value: FeedbackAgentSelection | null = agentId ? { agent_id: agentId } : null
  void applySave({ settings: agentSelectionPatch(agentKey, value) })
}

function setAgentPart(agentKey: AgentKey, part: AgentPart, value: string): void {
  const selection = selectionFor(agentKey)
  if (!selection?.agent_id) return
  const next: FeedbackAgentSelection = { agent_id: selection.agent_id }
  const model = part === 'model' ? value.trim() : (selection.model ?? '').trim()
  const effort = part === 'effort' ? value.trim() : (selection.effort ?? '').trim()
  if (model) next.model = model
  if (effort) next.effort = effort
  void applySave({ settings: agentSelectionPatch(agentKey, next) })
}

function resetField(setting: SettingKey): void {
  if (!state.value) return
  if (setting === 'min_sample_tasks') {
    minDirty = false
    minSampleInput.value = String(state.value.values.min_sample_tasks)
  } else if (setting === 'raw_buffer_days') {
    rawDirty = false
    rawBufferInput.value = String(state.value.values.raw_buffer_days)
  }
  if (!minDirty && !rawDirty) cancelNumericTimer()
  void applySave({ reset: [setting] })
}

function modelOptions(agentKey: AgentKey): { value: string; label: string }[] {
  const selection = selectionFor(agentKey)
  const reported = modelAndEffort(chat.agentOptions?.[selection?.agent_id ?? ''])
  const options = [{ value: '', label: 'По умолчанию агента' }, ...reported.models]
  const current = selection?.model
  if (current && !options.some(option => option.value === current)) options.push({ value: current, label: current })
  return options
}

function effortOptions(agentKey: AgentKey): { value: string; label: string }[] {
  const selection = selectionFor(agentKey)
  const reported = modelAndEffort(chat.agentOptions?.[selection?.agent_id ?? ''])
  const options = [{ value: '', label: 'По умолчанию агента' }, ...reported.efforts]
  const current = selection?.effort
  if (current && !options.some(option => option.value === current)) options.push({ value: current, label: current })
  return options
}

function ensureOptions(agentId: string): void {
  if (!agentId || chat.agentOptions?.[agentId]) return
  void chat.fetchAgentOptions?.(agentId)?.catch?.(() => {})
}

watch(extractorAgentId, ensureOptions, { immediate: true })
watch(analyzerAgentId, ensureOptions, { immediate: true })

watch(() => [props.scope, props.scopeId], () => {
  cancelNumericTimer()
  minDirty = false
  rawDirty = false
  saved.value = false
  pendingSaves.value = 0
  error.value = ''
  minSampleInput.value = ''
  rawBufferInput.value = ''
  void load()
}, { immediate: true })

watch(state, value => {
  if (!value) return
  if (!minDirty) {
    minSampleInput.value = String(value.values.min_sample_tasks)
  } else if (parseIntegerInput(minSampleInput.value) === value.values.min_sample_tasks) {
    minDirty = false
    minSampleInput.value = String(value.values.min_sample_tasks)
  }
  if (!rawDirty) {
    rawBufferInput.value = String(value.values.raw_buffer_days)
  } else if (parseIntegerInput(rawBufferInput.value) === value.values.raw_buffer_days) {
    rawDirty = false
    rawBufferInput.value = String(value.values.raw_buffer_days)
  }
}, { immediate: true })

function matchesChangedScope(event: SettingsChangedEvent): boolean {
  if (!event.areas.includes('feedback')) return false
  if (event.scope === 'global') return true
  if (props.scope === 'global') return false
  if (event.scope === props.scope) return event.targetId === props.scopeId
  if (props.scope === 'project' && event.scope === 'group') {
    const project = projects.byId(props.scopeId)
    if (!project) return true
    return project.group_id === event.targetId
  }
  return false
}

const stopSettings = onSettingsChanged(event => {
  if (!matchesChangedScope(event)) return
  if (pendingSaves.value > 0) return
  void load()
})
onBeforeUnmount(() => {
  stopSettings()
  if (timerPending.value) void flushNumeric()
})
</script>

<style scoped>
.feedback-settings {
  display: flex;
  flex-direction: column;
  gap: var(--sp-4);
  max-width: 720px;
  min-width: 0;
}
.setting-field {
  display: flex;
  flex-direction: column;
  gap: 6px;
  min-width: 0;
}
.form-field {
  display: flex;
  flex-direction: column;
  gap: var(--sp-1);
  min-width: 0;
}
.form-field label {
  font-size: var(--fs-sm);
  font-weight: var(--fw-medium);
  color: var(--text-muted);
}
.field-head {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: var(--sp-2);
  min-height: 18px;
}
.field-label {
  font-size: var(--fs-md);
  font-weight: var(--fw-medium);
  color: var(--text);
}
.field-hint {
  font-size: var(--fs-xs);
  line-height: 1.45;
  color: var(--text-faint);
}
.field-meta {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: var(--sp-2);
  min-height: 18px;
}
.agent-row {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 6px;
}
.numeric-grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(240px, 1fr));
  gap: var(--sp-4);
}
.load-state {
  display: flex;
  flex-direction: column;
  align-items: flex-start;
  gap: var(--sp-2);
}
.error {
  font-size: var(--fs-sm);
  color: var(--danger-hover);
  overflow-wrap: anywhere;
}
.settings-foot {
  display: flex;
  justify-content: flex-end;
  min-height: 18px;
}
</style>
