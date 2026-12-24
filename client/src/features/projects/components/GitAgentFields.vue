<template>
  <div class="git-agent">
    <div v-if="kind === 'orchestrator'" class="ga-enabled">
      <div class="ga-head">
        <AppSwitch :model-value="enabled" @update:model-value="setEnabled">Включать оркестратора для новых очередей</AppSwitch>
        <AppButton v-if="enabledOwn" variant="link" size="xs" :title="enabledResetTitle" @click="resetEnabled">сбросить</AppButton>
      </div>
      <small v-if="!enabledOwn" class="ga-hint">Сейчас: {{ enabled ? 'включён' : 'выключен' }} {{ enabledSourceText }}.</small>
    </div>
    <div class="ga-head">
      <span class="ga-label">{{ label }}</span>
      <AppButton v-if="ownAny" variant="link" size="xs" :title="'Вернуть ' + inheritedName" @click="reset">сбросить</AppButton>
    </div>
    <div class="ga-row">
      <AppSelect :model-value="agentId" :options="agentOptions" :popup-max-width="220" size="sm" @update:model-value="setAgent" />
      <AppSelect v-if="agentId && models.length" :model-value="model" :options="[{ value: '', label: 'По умолчанию агента' }, ...models]" prefix="Модель" :popup-max-width="220" size="sm" @update:model-value="set('model', $event)" />
      <AppSelect v-if="agentId && efforts.length" :model-value="effort" :options="[{ value: '', label: 'По умолчанию агента' }, ...efforts]" prefix="Рассуждения" :popup-max-width="220" size="sm" @update:model-value="set('effort', $event)" />
      <AppSelect v-if="kind === 'fixer'" :model-value="policy" :options="policyOptions" :heading="POLICY_HEADING" prefix="Разрешения" :popup-max-width="220" size="sm" @update:model-value="setPolicy" />
    </div>
    <small class="ga-hint">
      <template v-if="kind === 'review'">Разбирает МР и ветки на вкладке «Ревью», а также поручения и задачи: пишет сводку и черновики замечаний, отвечает на вопросы по коду. Работает только на чтение: файлы и git он не меняет.</template>
      <template v-else-if="kind === 'fixer'">Выполняет ваши замечания во вкладке «Код»: правит файлы и запускает команды. «Разрешения» — что ему можно без вопросов (опасные команды спрашиваются всегда). git он не меняет. Если агент не выбран, используется агент для ревью.</template>
      <template v-else-if="kind === 'conflict'">Разрешает конфликты merge и rebase, запущенных вручную или с агентом. Может править конфликтные и связанные с ними файлы в рабочей копии; применять решения, продолжать и отменять операцию разрешает Plangent по режиму ниже. Здесь нужна модель посильнее.</template>
      <template v-else-if="kind === 'queue'">Выполняет шаги, добавленные в очередь: правит файлы и запускает команды. Подставляется в блок «Добавить в очередь», а модель и рассуждения можно поменять на шаге. Если агент не выбран, используется агент по умолчанию проекта.</template>
      <template v-else-if="kind === 'orchestrator'">Подключается к шагам выполнения очереди, только когда у исполнителя возникла проблема: проверяет факты в режиме чтения, разбирает типовые сбои, фиксирует отклонения от плана, а серьёзные вопросы эскалирует вам. Без оркестратора любой такой сбой сразу переходит к вам.</template>
      <template v-else>Пишет сообщения коммитов («✨»), разбивает изменения в «Завершении работ» и готовит описание МР. Работает только на чтение: файлы и git он не меняет, коммиты делает Plangent.</template>
      <template v-if="!ownAgent"> Сейчас: {{ inheritedName }}.</template>
    </small>
  </div>
</template>

<script setup lang="ts">
import { computed, watch } from 'vue'
import type { ProjectGitSettings } from '@contracts'
import AppSelect from '@shared/ui/AppSelect.vue'
import AppButton from '@shared/ui/AppButton.vue'
import AppSwitch from '@shared/ui/AppSwitch.vue'
import { useAgentsStore } from '@features/agents'
import { useChatStore, modelAndEffort, POLICIES, POLICY_HEADING } from '@features/agent-chat'

/** The git agent of a project, group or the whole app; empty agent — the level below decides (in the end the project's own agent). */
const props = withDefaults(defineProps<{ modelValue: ProjectGitSettings; inherited: ProjectGitSettings; source?: string; enabledSource?: string; fallback: string; kind?: 'git' | 'review' | 'fixer' | 'conflict' | 'queue' | 'orchestrator' }>(), { kind: 'git', source: undefined, enabledSource: undefined })
const emit = defineEmits<{ 'update:modelValue': [value: ProjectGitSettings] }>()
const agents = useAgentsStore(), chat = useChatStore()
if (!agents.agents.length) void agents.load()

const AGENT_KEYS = {
  git: { id: 'git_agent_id', model: 'git_agent_model', effort: 'git_agent_effort' },
  review: { id: 'review_agent_id', model: 'review_agent_model', effort: 'review_agent_effort' },
  fixer: { id: 'fixer_agent_id', model: 'fixer_agent_model', effort: 'fixer_agent_effort' },
  conflict: { id: 'conflict_agent_id', model: 'conflict_agent_model', effort: 'conflict_agent_effort' },
  queue: { id: 'queue_agent_id', model: 'queue_agent_model', effort: 'queue_agent_effort' },
  orchestrator: { id: 'orchestrator_agent_id', model: 'orchestrator_agent_model', effort: 'orchestrator_agent_effort' },
} as const
const keys = computed(() => AGENT_KEYS[props.kind])
const roleKeys = computed(() => props.kind === 'fixer'
  ? ['fixer_agent_id', 'fixer_agent_model', 'fixer_agent_effort', 'fixer_agent_policy'] as const
  : [keys.value.id, keys.value.model, keys.value.effort] as const)
const ownAgent = computed(() => Object.hasOwn(props.modelValue, keys.value.id))
const ownAny = computed(() => roleKeys.value.some(key => Object.hasOwn(props.modelValue, key)))
const pick = (key: 'id' | 'model' | 'effort') => (ownAgent.value ? props.modelValue[keys.value[key]] : props.inherited[keys.value[key]]) ?? ''
const agentId = computed(() => pick('id'))
const model = computed(() => pick('model'))
const effort = computed(() => pick('effort'))
const label = computed(() => props.kind === 'review' ? 'Агент для ревью' : props.kind === 'fixer' ? 'Агент для правок' : props.kind === 'conflict' ? 'Агент для конфликтов' : props.kind === 'queue' ? 'Агент для выполнения в очереди' : props.kind === 'orchestrator' ? 'Агент оркестратора очереди' : 'Агент для коммитов и МР')
const nameOf = (id?: string) => agents.agents.find(a => a.id === id)?.name ?? id
const inheritedName = computed(() => {
  const id = props.inherited[keys.value.id]
  if (!id) return props.fallback
  const where = props.source === 'group' ? 'из группы' : 'из глобальных настроек'
  return [nameOf(id), props.inherited[keys.value.model], props.inherited[keys.value.effort]].filter(Boolean).join(' · ') + ' (' + where + ')'
})
/** Whether the orchestrator is on by default for new queues: the own value, else the inherited one. */
const enabledOwn = computed(() => Object.hasOwn(props.modelValue, 'orchestrator_enabled'))
const enabled = computed(() => Boolean(props.modelValue.orchestrator_enabled ?? props.inherited.orchestrator_enabled))
const enabledOrigin = computed(() => props.enabledSource ?? props.source)
const enabledSourceText = computed(() => enabledOrigin.value === 'group' ? 'из группы' : enabledOrigin.value === 'global' ? 'из глобальных настроек' : 'по умолчанию')
const enabledResetTitle = computed(() => 'Вернуть ' + (enabledOrigin.value === 'group' ? 'значение группы' : enabledOrigin.value === 'global' ? 'глобальное значение' : 'значение по умолчанию'))
/** What the fixer may do in the Код tab without asking; the empty value is the built-in choice. */
const policy = computed(() => (Object.hasOwn(props.modelValue, 'fixer_agent_policy') ? props.modelValue.fixer_agent_policy : props.inherited.fixer_agent_policy) ?? '')
const policyOptions = [{ value: '', label: 'По умолчанию: разрешать правки' }, ...POLICIES.filter(o => o.value !== 'read-only')]
const agentOptions = computed(() => [{ value: '', label: props.fallback }, ...agents.agents.map(a => ({ value: a.id, label: a.name }))])
watch(agentId, id => { if (id && !chat.agentOptions[id]) void chat.fetchAgentOptions(id) }, { immediate: true })
const reported = computed(() => modelAndEffort(chat.agentOptions[agentId.value]))
const models = computed(() => reported.value.models)
const efforts = computed(() => reported.value.efforts)

/** The three values travel together: a model belongs to the agent it was picked for. */
function setAgent(id: string) { emit('update:modelValue', { ...props.modelValue, [keys.value.id]: id, [keys.value.model]: '', [keys.value.effort]: '' }) }
function set(key: 'model' | 'effort', value: string) {
  emit('update:modelValue', { ...props.modelValue, [keys.value.id]: agentId.value, [keys.value.model]: model.value, [keys.value.effort]: effort.value, [keys.value[key]]: value })
}
function setPolicy(value: string) {
  emit('update:modelValue', { ...props.modelValue, fixer_agent_policy: value })
}
function setEnabled(value: boolean) { emit('update:modelValue', { ...props.modelValue, orchestrator_enabled: value }) }
function resetEnabled() {
  const next = { ...props.modelValue }
  delete next.orchestrator_enabled
  emit('update:modelValue', next)
}
function reset() {
  emit('update:modelValue', Object.fromEntries(Object.entries(props.modelValue).filter(([key]) => !key.startsWith(props.kind + '_agent_'))))
}
</script>

<style scoped>
.git-agent { display: flex; flex-direction: column; gap: 6px; }
.ga-enabled { display: flex; flex-direction: column; gap: 2px; }
.ga-head { display: flex; align-items: center; gap: 8px; min-height: 18px; }
.ga-label { font-size: var(--fs-md); font-weight: 500; color: var(--text); }
.ga-row { display: flex; flex-wrap: wrap; gap: 6px; }
.ga-hint { font-size: var(--fs-xs); line-height: 1.45; color: var(--text-faint); }
</style>
