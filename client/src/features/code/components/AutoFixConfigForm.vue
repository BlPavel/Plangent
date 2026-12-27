<template>
  <div class="afc" data-auto-fix-config>
    <div class="afc-head">
      <AppSwitch :model-value="config.enabled" :disabled="disabled" @update:model-value="setEnabled">Автоматически исправлять замечания ревью</AppSwitch>
      <small class="afc-hint">После ревью Plangent сам отправит новые замечания исправителю и повторит ревью, пока есть замечания или не закончатся итерации.</small>
    </div>

    <div class="afc-grid">
      <div class="afc-field">
        <span class="afc-label">Куда отправлять исправления</span>
        <AppSegmented :model-value="config.target" :options="targetOptions" label="Куда отправлять исправления" @update:model-value="setTarget" />
      </div>
      <div class="afc-field">
        <span class="afc-label">Число циклов «Ревью → Исправление»</span>
        <AppInput
          class="afc-iterations" type="number" min="1" max="10" step="1" size="sm"
          :model-value="String(config.iterations)" :disabled="disabled"
          aria-label="Число циклов «Ревью → Исправление»"
          @update:model-value="setIterations"
        />
      </div>
      <div class="afc-field">
        <span class="afc-label">Режим сессии</span>
        <AppSegmented :model-value="config.session_mode ?? 'reuse'" :options="sessionModeOptions" label="Режим сессии" @update:model-value="setSessionMode" />
        <small class="afc-hint">При «Новый агент» режим действует так же: один чат на все итерации или новый чат на каждую.</small>
      </div>
    </div>

    <div class="afc-fixer">
      <div class="afc-field">
        <span class="afc-label">Агент-исправитель</span>
        <AppSelect
          :model-value="config.agent_id ?? ''" :options="agentOptionsFor(config.agent_id)" :disabled="disabled"
          placeholder="Агент из настроек" label="Агент" block size="sm"
          @update:model-value="setBaseAgent"
        />
      </div>
      <div class="afc-field">
        <span class="afc-label">Модель</span>
        <AppSelect
          :model-value="config.model ?? ''" :options="modelOptionsFor(config.agent_id, config.model)" :disabled="disabled"
          placeholder="По умолчанию агента" label="Модель" block size="sm"
          @update:model-value="setBaseModel"
        />
      </div>
      <div class="afc-field">
        <span class="afc-label">Рассуждения</span>
        <AppSelect
          :model-value="config.effort ?? ''" :options="effortOptionsFor(config.agent_id, config.effort)" :disabled="disabled"
          placeholder="По умолчанию агента" label="Рассуждения" block size="sm"
          @update:model-value="setBaseEffort"
        />
      </div>
      <div class="afc-field">
        <span class="afc-label">Права</span>
        <AppSelect
          :model-value="config.policy ?? 'allow-all'" :options="policyOptions" :disabled="disabled"
          label="Права" block size="sm"
          @update:model-value="setBasePolicy"
        />
      </div>
    </div>

    <div v-if="config.iterations > 1" class="afc-per">
      <AppButton type="button" variant="link" size="xs" :aria-expanded="perIterationOpen" @click="togglePerIteration">Настроить по итерациям</AppButton>
      <div v-if="perIterationOpen" class="afc-per-list">
        <div v-for="(row, index) in perIterationRows" :key="index" class="afc-per-row" :data-iteration="index + 1">
          <div class="afc-per-title">Итерация {{ index + 1 }}</div>
          <div class="afc-per-fields">
            <div class="afc-field">
              <span class="afc-label">Куда отправлять</span>
              <AppSelect
                :model-value="row.target" :options="targetOptions" :disabled="disabled"
                :label="`Итерация ${index + 1}: куда отправлять`" block size="sm"
                @update:model-value="setPerIteration(index, { target: $event === 'new' ? 'new' : 'work' })"
              />
            </div>
            <div class="afc-field">
              <span class="afc-label">Агент</span>
              <AppSelect
                :model-value="row.agent_id ?? ''" :options="agentOptionsFor(row.agent_id)" :disabled="disabled"
                placeholder="Агент из настроек" :label="`Итерация ${index + 1}: агент`" block size="sm"
                @update:model-value="setPerIteration(index, { agent_id: $event, model: '', effort: '' })"
              />
            </div>
            <div class="afc-field">
              <span class="afc-label">Модель</span>
              <AppSelect
                :model-value="row.model ?? ''" :options="modelOptionsFor(row.agent_id, row.model)" :disabled="disabled"
                placeholder="По умолчанию агента" :label="`Итерация ${index + 1}: модель`" block size="sm"
                @update:model-value="setPerIteration(index, { model: $event })"
              />
            </div>
            <div class="afc-field">
              <span class="afc-label">Рассуждения</span>
              <AppSelect
                :model-value="row.effort ?? ''" :options="effortOptionsFor(row.agent_id, row.effort)" :disabled="disabled"
                placeholder="По умолчанию агента" :label="`Итерация ${index + 1}: рассуждения`" block size="sm"
                @update:model-value="setPerIteration(index, { effort: $event })"
              />
            </div>
            <div class="afc-field">
              <span class="afc-label">Права</span>
              <AppSelect
                :model-value="row.policy ?? config.policy ?? 'allow-all'" :options="policyOptions" :disabled="disabled"
                :label="`Итерация ${index + 1}: права`" block size="sm"
                @update:model-value="setPerIteration(index, { policy: $event as CodeFixerPick['policy'] })"
              />
            </div>
          </div>
        </div>
      </div>
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import type { Agent, CodeFixerPick, CodeReviewAutoFixConfig, ProjectGitSettings } from '@contracts'
import { useAgentsStore } from '@features/agents'
import { modelAndEffort, useChatStore } from '@features/agent-chat'
import AppButton from '@shared/ui/AppButton.vue'
import AppInput from '@shared/ui/AppInput.vue'
import AppSegmented from '@shared/ui/AppSegmented.vue'
import AppSelect from '@shared/ui/AppSelect.vue'
import AppSwitch from '@shared/ui/AppSwitch.vue'
import { gitApi } from '../api'

type AutoFixSettings = Partial<Pick<ProjectGitSettings,
  'code_review_auto_fix' | 'code_review_auto_fix_iterations' | 'code_review_auto_fix_target' |
  'fixer_agent_id' | 'fixer_agent_model' | 'fixer_agent_effort' | 'fixer_agent_policy' |
  'review_agent_id' | 'review_agent_model' | 'review_agent_effort'>>
type FixerPolicy = NonNullable<CodeFixerPick['policy']>
type SelectChoice = { value: string; label: string }

const FIXER_POLICIES: FixerPolicy[] = ['ask', 'allow-edits', 'allow-all']
const targetOptions: SelectChoice[] = [
  { value: 'work', label: 'Чат работы' },
  { value: 'new', label: 'Новый агент' },
]
const sessionModeOptions: SelectChoice[] = [
  { value: 'reuse', label: 'Один чат' },
  { value: 'fresh', label: 'Новый чат на итерацию' },
]
const policyOptions: SelectChoice[] = [
  { value: 'ask', label: 'Спрашивать' },
  { value: 'allow-edits', label: 'Разрешать правки' },
  { value: 'allow-all', label: 'Без вопросов' },
]

const props = withDefaults(defineProps<{
  projectId: string
  modelValue?: CodeReviewAutoFixConfig | null
  defaultAgentId?: string | null
  disabled?: boolean
  /** Effective settings, when the parent already has them; otherwise they are read for projectId. */
  settings?: AutoFixSettings | null
}>(), { modelValue: null, defaultAgentId: null, disabled: false, settings: null })
const emit = defineEmits<{ 'update:modelValue': [value: CodeReviewAutoFixConfig] }>()

function optionalStore<T>(factory: (() => T) | undefined): T | null {
  try { return typeof factory === 'function' ? factory() : null } catch { return null }
}
const agentsStore = optionalStore(typeof useAgentsStore === 'function' ? useAgentsStore : undefined)
const chats = optionalStore(typeof useChatStore === 'function' ? useChatStore : undefined)
const agents = computed<Agent[]>(() => {
  const list = (agentsStore as { agents?: Agent[] } | null)?.agents
  return Array.isArray(list) ? list : []
})

const validPolicy = (value: unknown): FixerPolicy | undefined =>
  typeof value === 'string' && FIXER_POLICIES.includes(value as FixerPolicy) ? value as FixerPolicy : undefined
const clampIterations = (value: unknown, fallback = 1): number => {
  const number = typeof value === 'number' ? value : Number(value)
  if (!Number.isFinite(number)) return fallback
  return Math.min(10, Math.max(1, Math.trunc(number)))
}
const clonePick = (pick: CodeFixerPick): CodeFixerPick => ({
  ...pick,
  ...(pick.config ? { config: { ...pick.config } } : {}),
})
const serializePick = (pick: Partial<CodeFixerPick> | null | undefined, fallbackTarget: CodeFixerPick['target'] = 'work'): CodeFixerPick => {
  const result: CodeFixerPick = { target: pick?.target === 'new' ? 'new' : pick?.target === 'work' ? 'work' : fallbackTarget }
  const agentId = typeof pick?.agent_id === 'string' ? pick.agent_id.trim() : ''
  if (agentId) result.agent_id = agentId
  const model = typeof pick?.model === 'string' ? pick.model.trim() : ''
  if (model) result.model = model
  const effort = typeof pick?.effort === 'string' ? pick.effort.trim() : ''
  if (effort) result.effort = effort
  const policy = validPolicy(pick?.policy)
  if (policy) result.policy = policy
  if (pick?.config && typeof pick.config === 'object' && !Array.isArray(pick.config)) {
    const entries = Object.entries(pick.config).filter((entry): entry is [string, string] => typeof entry[1] === 'string')
    if (entries.length) result.config = Object.fromEntries(entries)
  }
  return result
}
const normalizeConfig = (input?: Partial<CodeReviewAutoFixConfig> | null, defaults?: Partial<CodeReviewAutoFixConfig>): CodeReviewAutoFixConfig => {
  const merged: Record<string, unknown> = { ...(defaults ?? {}) }
  for (const [key, value] of Object.entries(input ?? {})) if (value !== undefined) merged[key] = value
  const target = merged.target === 'new' ? 'new' : 'work'
  const base = serializePick(merged as Partial<CodeFixerPick>, target)
  const result: CodeReviewAutoFixConfig = {
    ...base,
    enabled: typeof merged.enabled === 'boolean' ? merged.enabled : false,
    iterations: clampIterations(merged.iterations),
    session_mode: merged.session_mode === 'fresh' ? 'fresh' : 'reuse',
  }
  if (!result.policy && defaults?.policy) result.policy = defaults.policy
  if (Array.isArray(merged.per_iteration) && merged.per_iteration.length) {
    result.per_iteration = merged.per_iteration.map(item => serializePick(item as Partial<CodeFixerPick>, target))
  }
  return result
}
const emptyConfig = (): CodeReviewAutoFixConfig => normalizeConfig({ enabled: false, iterations: 1, target: 'work', session_mode: 'reuse', policy: 'allow-all' })

function settingsValues(raw: unknown): AutoFixSettings {
  if (!raw || typeof raw !== 'object') return {}
  const record = raw as Record<string, unknown>
  if (record.values && typeof record.values === 'object' && !Array.isArray(record.values)) return record.values as AutoFixSettings
  return record as AutoFixSettings
}
async function readSettings(projectId: string): Promise<AutoFixSettings> {
  if (props.settings) return settingsValues(props.settings)
  try {
    const api = gitApi as unknown as { settings?: (p: string) => Promise<unknown> } | undefined
    if (!api || typeof api.settings !== 'function') return {}
    return settingsValues(await api.settings(projectId))
  } catch { return {} }
}
function configFromSettings(values: AutoFixSettings): CodeReviewAutoFixConfig {
  const fixerId = typeof values.fixer_agent_id === 'string' ? values.fixer_agent_id.trim() : ''
  const reviewId = typeof values.review_agent_id === 'string' ? values.review_agent_id.trim() : ''
  const fallbackAgent = props.defaultAgentId?.trim() || agents.value.find(agent => agent.active !== false)?.id || ''
  const agentId = fixerId || reviewId || fallbackAgent
  const fromFixer = !!fixerId
  const model = fromFixer ? values.fixer_agent_model ?? '' : reviewId ? values.review_agent_model ?? '' : ''
  const effort = fromFixer ? values.fixer_agent_effort ?? '' : reviewId ? values.review_agent_effort ?? '' : ''
  const policy = validPolicy(values.fixer_agent_policy) ?? 'allow-all'
  return normalizeConfig({
    enabled: !!values.code_review_auto_fix,
    iterations: clampIterations(values.code_review_auto_fix_iterations),
    target: values.code_review_auto_fix_target === 'fixer' ? 'new' : 'work',
    session_mode: 'reuse',
    agent_id: agentId,
    model,
    effort,
    policy,
  })
}

const config = ref<CodeReviewAutoFixConfig>(emptyConfig())
const perIterationOpen = ref(false)
const touchedRows = new Set<number>()
let loadToken = 0
let lastPublished = ''

function publish() {
  const value = normalizeConfig(config.value)
  config.value = value
  const key = JSON.stringify(value)
  if (key === lastPublished) return
  lastPublished = key
  emit('update:modelValue', value)
}
watch(() => [props.projectId, props.settings] as const, async ([projectId], _old, onCleanup) => {
  const token = ++loadToken
  let stopped = false
  onCleanup(() => { stopped = true })
  perIterationOpen.value = false
  touchedRows.clear()
  const incoming = props.modelValue && typeof props.modelValue === 'object' && Object.keys(props.modelValue).length ? props.modelValue : null
  const normalizedIncoming = incoming ? normalizeConfig(incoming) : null
  const echo = !!lastPublished && !!normalizedIncoming && (JSON.stringify(normalizedIncoming) === lastPublished
    || JSON.stringify(normalizedIncoming) === JSON.stringify(normalizeConfig(config.value)))
  const provided = incoming && !echo ? incoming : null
  const values = await readSettings(projectId)
  if (stopped || token !== loadToken) return
  const defaults = configFromSettings(values)
  config.value = provided ? normalizeConfig(provided, defaults) : defaults
  lastPublished = ''
  publish()
}, { immediate: true })
watch(() => props.modelValue, value => {
  if (!value || typeof value !== 'object' || !Object.keys(value).length) return
  const next = normalizeConfig(value)
  if (JSON.stringify(next) === JSON.stringify(config.value)) return
  config.value = next
}, { deep: true })

function choicesFor(agentId?: string) {
  const source = (chats as { agentOptions?: Record<string, unknown> } | null)?.agentOptions?.[agentId ?? '']
  if (!source || typeof modelAndEffort !== 'function') return { models: [] as SelectChoice[], efforts: [] as SelectChoice[] }
  try {
    const result = modelAndEffort(source as never)
    return {
      models: (result?.models ?? []).map(option => ({ value: option.value, label: option.label })),
      efforts: (result?.efforts ?? []).map(option => ({ value: option.value, label: option.label })),
    }
  } catch { return { models: [] as SelectChoice[], efforts: [] as SelectChoice[] } }
}
function ensureOptions(agentId?: string) {
  const id = agentId?.trim()
  if (!id || !chats) return
  const store = chats as { agentOptions?: Record<string, unknown>; fetchAgentOptions?: (id: string) => Promise<unknown> }
  if (store.agentOptions?.[id] || typeof store.fetchAgentOptions !== 'function') return
  void Promise.resolve(store.fetchAgentOptions(id)).catch(() => undefined)
}
watch(() => config.value.agent_id, id => ensureOptions(id), { immediate: true })
function agentOptionsFor(agentId?: string): SelectChoice[] {
  const list = agents.value.filter(agent => agent.active !== false).map(agent => ({ value: agent.id, label: agent.name }))
  const id = agentId?.trim()
  if (id && !list.some(option => option.value === id)) list.unshift({ value: id, label: agents.value.find(agent => agent.id === id)?.name ?? id })
  return list
}
function withCurrent(options: SelectChoice[], current?: string): SelectChoice[] {
  const list = [...options]
  const value = current?.trim()
  if (value && !list.some(option => option.value === value)) list.unshift({ value, label: value })
  return list
}
function modelOptionsFor(agentId?: string, current?: string) { return withCurrent(choicesFor(agentId).models, current) }
function effortOptionsFor(agentId?: string, current?: string) { return withCurrent(choicesFor(agentId).efforts, current) }

function setEnabled(value: boolean) {
  config.value = { ...config.value, enabled: value }
  publish()
}
function setTarget(value: string) {
  const target: CodeFixerPick['target'] = value === 'new' ? 'new' : 'work'
  setBasePatch({ target })
}
function setSessionMode(value: string) {
  config.value = { ...config.value, session_mode: value === 'fresh' ? 'fresh' : 'reuse' }
  publish()
}
function setIterations(value: string) {
  if (value.trim() === '') return
  const iterations = clampIterations(value, config.value.iterations)
  const next: CodeReviewAutoFixConfig = { ...config.value, iterations }
  if (iterations <= 1) {
    delete next.per_iteration
    perIterationOpen.value = false
    touchedRows.clear()
  } else if (next.per_iteration) {
    const rows = next.per_iteration.slice(0, iterations)
    while (rows.length < iterations) rows.push(clonePick(serializePick(next)))
    next.per_iteration = rows
  }
  config.value = next
  publish()
}
function withPick(current: CodeReviewAutoFixConfig, pick: CodeFixerPick): CodeReviewAutoFixConfig {
  return {
    ...pick,
    enabled: current.enabled,
    iterations: current.iterations,
    session_mode: current.session_mode === 'fresh' ? 'fresh' : 'reuse',
    ...(current.per_iteration?.length ? { per_iteration: current.per_iteration } : {}),
  }
}
function updateUntouchedRows(base: CodeFixerPick) {
  if (!config.value.per_iteration?.length) return
  config.value = {
    ...config.value,
    per_iteration: config.value.per_iteration.map((row, index) => touchedRows.has(index) ? row : clonePick(base)),
  }
}
function setBasePatch(patch: Partial<CodeFixerPick>) {
  const previous = serializePick(config.value)
  const agentChanged = patch.agent_id !== undefined && patch.agent_id !== previous.agent_id
  const merged = serializePick({ ...previous, ...patch }, previous.target)
  // A new agent has its own model and effort choices.
  if (agentChanged) { delete merged.model; delete merged.effort }
  config.value = withPick(config.value, merged)
  if (agentChanged) ensureOptions(patch.agent_id)
  updateUntouchedRows(merged)
  publish()
}
function setBaseAgent(agentId: string) { setBasePatch({ agent_id: agentId }) }
function setBaseModel(model: string) { setBasePatch({ model }) }
function setBaseEffort(effort: string) { setBasePatch({ effort }) }
function setBasePolicy(policy: string) { setBasePatch({ policy: validPolicy(policy) ?? 'allow-all' }) }

const perIterationRows = computed(() => config.value.per_iteration ?? [])
function togglePerIteration() {
  if (perIterationOpen.value) { perIterationOpen.value = false; return }
  perIterationOpen.value = true
  if (!config.value.per_iteration?.length) {
    const base = serializePick(config.value)
    const rows = Array.from({ length: config.value.iterations }, () => clonePick(base))
    for (const row of rows) ensureOptions(row.agent_id)
    touchedRows.clear()
    config.value = { ...config.value, per_iteration: rows }
    publish()
  }
}
function setPerIteration(index: number, patch: Partial<CodeFixerPick>) {
  const rows = [...(config.value.per_iteration ?? [])]
  const previous = rows[index] ?? serializePick(config.value)
  let next: CodeFixerPick = { ...previous, ...patch }
  if (patch.agent_id !== undefined && patch.agent_id !== previous.agent_id) {
    delete next.model
    delete next.effort
    ensureOptions(patch.agent_id)
  }
  rows[index] = serializePick(next, config.value.target)
  touchedRows.add(index)
  config.value = { ...config.value, per_iteration: rows }
  publish()
}
</script>

<style scoped>
.afc { display: flex; flex-direction: column; gap: var(--sp-2); min-width: 0; }
.afc-head { display: flex; flex-direction: column; gap: var(--sp-1); }
.afc-hint { color: var(--text-faint); font-size: var(--fs-xs); line-height: 1.45; }
.afc-grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(170px, 1fr)); gap: var(--sp-2); align-items: start; }
.afc-fixer { display: grid; grid-template-columns: repeat(auto-fit, minmax(140px, 1fr)); gap: var(--sp-2); align-items: start; }
.afc-field { display: flex; flex-direction: column; gap: var(--sp-1); min-width: 0; }
.afc-label { color: var(--text-muted); font-size: var(--fs-xs); }
.afc-iterations { width: 96px; }
.afc-per { display: flex; flex-direction: column; gap: var(--sp-1); align-items: flex-start; }
.afc-per-list { display: flex; flex-direction: column; gap: var(--sp-2); width: 100%; }
.afc-per-row { display: flex; flex-direction: column; gap: var(--sp-1); padding: var(--sp-2); border: 1px solid var(--border); border-radius: var(--radius-sm); background: var(--bg2); }
.afc-per-title { color: var(--text); font-size: var(--fs-sm); font-weight: var(--fw-medium); }
.afc-per-fields { display: grid; grid-template-columns: repeat(auto-fit, minmax(140px, 1fr)); gap: var(--sp-2); align-items: start; }
</style>
