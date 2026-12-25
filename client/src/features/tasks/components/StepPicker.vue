<template>
  <section class="picker">
    <header class="picker-head">
      <span class="section-label">Шаги плана</span>
      <template v-if="selected.length">
        <span class="picker-selected">Выбрано: {{ selected.length }}</span>
        <span class="spacer" />
        <AppButton v-if="selectedUndone.length" variant="subtle" size="xs" @click="setDone(true)">Отметить выполненным</AppButton>
        <AppButton v-if="selectedDone.length" variant="blue" size="xs" @click="setDone(false)">Вернуть в работу</AppButton>
        <AppButton variant="subtle" size="xs" @click="clear">Снять выбор</AppButton>
      </template>
      <template v-else>
        <span class="picker-progress">{{ doneCount }}/{{ steps.length }} выполнено</span>
        <span class="spacer" />
      </template>
    </header>

    <div class="steps">
      <template v-for="group in stepGroups" :key="isMultitask ? 'repo:' + group.key : 'all'">
        <div v-if="isMultitask" class="step-group-head" :data-repo-group="group.key">
          <code class="step-group-key">{{ group.key ? `@repo:${group.key}` : 'Без репозитория' }}</code>
          <span v-if="group.project" class="step-group-name">{{ group.project.name }}</span>
          <span class="step-group-count">{{ group.steps.length }}</span>
        </div>
        <div
          v-for="s in group.steps"
          :key="s.id ?? s.index"
          class="step"
          :class="{ done: s.done, selected: isSelected(s), queued: !s.done && stageOf(s) > 0 }"
          :style="!s.done && stageOf(s) ? { '--stage-color': stageColor(stageOf(s) - 1) } : undefined"
          :tabindex="s.id && !taskDone ? 0 : undefined"
          role="checkbox"
          :aria-checked="isSelected(s)"
          :aria-disabled="!s.id || taskDone"
          @click="toggle(s)"
          @keydown.enter.prevent="toggle(s)"
          @keydown.space.prevent="toggle(s)"
        >
          <span class="step-check" aria-hidden="true"><AppCheckbox :model-value="isSelected(s)" :disabled="!s.id || taskDone" tabindex="-1" /></span>
          <code v-if="s.id" class="step-id">{{ s.id }}</code>
          <span class="step-text">{{ s.text }}</span>
          <AppBadge tone="open" v-if="s.parallelGroup"  :title="`Метка плана @parallel:${s.parallelGroup}`">∥ {{ s.parallelGroup }}</AppBadge>
          <AppBadge tone="done" v-if="s.done" >✓ готово</AppBadge>
          <AppBadge v-else-if="stageOf(s)" >этап {{ stageOf(s) }}</AppBadge>
        </div>
      </template>
    </div>

    <div v-if="!taskDone" class="builder" :class="{ locked: !editable }">
      <div class="builder-head">
        <span class="builder-title">Добавить в очередь</span>
        <span class="builder-status">{{ builderStatus }}</span>
        <span class="spacer" />
        <AppButton
          v-if="editable && freeSteps.length"
          variant="subtle"
          size="xs"
          :disabled="!agentId"
          title="Добавить все невыполненные шаги с настройками ниже: каждый шаг — отдельный этап со своим агентом, по порядку плана. Шаги с одинаковой меткой @parallel встанут в один этап и пойдут параллельно"
          @click="addFromPlan"
        >Разложить весь план</AppButton>
      </div>
      <div class="builder-grid">
        <span class="builder-label">Агент</span>
        <div class="builder-controls">
          <AppSelect :popup-max-width="220" :model-value="agentId" :options="agentOptions" size="sm" :disabled="!editable" @update:model-value="chooseAgent" />
          <AppSelect :popup-max-width="220" v-if="modelChoices.length" v-model="model" :options="modelChoices" prefix="Модель" size="sm" :disabled="!editable" />
          <AppSelect :popup-max-width="220" v-if="effortChoices.length" v-model="effort" :options="effortChoices" prefix="Рассуждения" size="sm" :disabled="!editable" />
        </div>
        <span class="builder-label">Работа</span>
        <div class="builder-controls">
          <AppSelect :popup-max-width="220" v-model="mode" :options="MODE_OPTIONS" size="sm" :disabled="!editable" />
          <AppSelect :popup-max-width="220" v-model="policy" :options="POLICY_OPTIONS" size="sm" :disabled="!editable" heading="Опасные команды (rm -rf, git push --force и т. п.) всегда спрашиваются" />
        </div>
        <span class="builder-label">Куда</span>
        <div class="builder-controls">
          <AppSelect :popup-max-width="220" v-model="target" :options="targetOptions" size="sm" :disabled="!editable" heading="Шаги одного этапа выполняются параллельно" />
          <span class="spacer" />
          <AppButton variant="primary" size="sm" :disabled="!editable || !agentId || !addable.length" :title="addTitle" @click="add">
            Добавить{{ addable.length ? ` ${addable.length} ${stepsWord(addable.length)}` : '' }}
          </AppButton>
        </div>
      </div>
    </div>
  </section>
</template>

<script setup lang="ts">
import AppBadge from '@shared/ui/AppBadge.vue'
import AppCheckbox from '@shared/ui/AppCheckbox.vue'
import { tasksEndpoints } from '../api'

import { computed, inject, ref, watch } from 'vue'
import type { ExecutionPolicy, Plan, PlanStep, Project, QueueSessionMode } from '@contracts'
import { useAppStore } from '@core/stores/app'
import { useAgentsStore } from '@features/agents'
import { useChatStore, modelAndEffort } from '@features/agent-chat'
import AppButton from '@shared/ui/AppButton.vue'
import AppSelect from '@shared/ui/AppSelect.vue'
import { TaskQueueKey } from '../composables/useTaskQueue'
import { MODE_OPTIONS, POLICY_OPTIONS, isReviewStage, stageColor } from '../utils/queue-status'

const props = withDefaults(defineProps<{
  plan: Plan; projectId: string; taskId: string; taskDone: boolean; defaultAgentId?: string | null
  /** The project's effective queue execution agent settings (global → group → project). */
  queueAgent?: { agentId: string; model?: string; effort?: string } | null
  multitask?: boolean
  repos?: Project[]
}>(), { multitask: false, repos: () => [] })
const emit = defineEmits<{ planChanged: [plan: Plan] }>()

const app = useAppStore()
const queue = inject(TaskQueueKey)!
const agentsStore = useAgentsStore()
const chatStore = useChatStore()

const steps = computed(() => props.plan.steps)
const doneCount = computed(() => steps.value.filter(s => s.done).length)
const isMultitask = computed(() => props.multitask || props.repos.length > 0)
const repoByKey = computed(() => {
  const map = new Map<string, Project>()
  for (const repo of props.repos) if (repo.key) map.set(repo.key.toLowerCase(), repo)
  return map
})
function repoKeyOf(step: PlanStep): string {
  return (step.repoKey ?? '').replace(/^@repo:/i, '').trim()
}
function projectForStep(step: PlanStep): Project | undefined {
  const key = repoKeyOf(step).toLowerCase()
  return key ? repoByKey.value.get(key) : undefined
}
function projectIdForStep(step: PlanStep): string | undefined {
  return isMultitask.value ? projectForStep(step)?.id : undefined
}
const stepGroups = computed(() => {
  if (!isMultitask.value) return [{ key: '', project: null as Project | null, steps: steps.value }]
  const groups: { key: string; project: Project | null; steps: PlanStep[] }[] = []
  const byKey = new Map<string, (typeof groups)[number]>()
  for (const step of steps.value) {
    const key = repoKeyOf(step)
    const lookup = key.toLowerCase()
    let group = byKey.get(lookup)
    if (!group) {
      group = { key, project: projectForStep(step) ?? null, steps: [] }
      byKey.set(lookup, group)
      groups.push(group)
    }
    group.steps.push(step)
  }
  return groups
})
const editable = computed(() => !queue.frozen.value)
const freeSteps = computed(() => steps.value.filter(s => s.id && !s.done && !queue.assigned.value.has(s.id)
  && (!isMultitask.value || !!projectIdForStep(s))))

// ── Selection ──
const selectedIds = ref(new Set<string>())
const isSelected = (s: PlanStep) => !!s.id && selectedIds.value.has(s.id)
function toggle(s: PlanStep) {
  if (!s.id || props.taskDone) return
  const next = new Set(selectedIds.value)
  if (next.has(s.id)) next.delete(s.id); else next.add(s.id)
  selectedIds.value = next
}
function clear() { selectedIds.value = new Set() }
const selected = computed(() => steps.value.filter(isSelected))
const selectedDone = computed(() => selected.value.filter(s => s.done))
const selectedUndone = computed(() => selected.value.filter(s => !s.done))
const addable = computed(() => selectedUndone.value
  .filter(s => s.id && !queue.assigned.value.has(s.id) && (!isMultitask.value || !!projectIdForStep(s)))
  .map(s => s.id!))
// Steps disappear or get renumbered when the plan changes: drop stale selections.
watch(steps, list => {
  const ids = new Set(list.map(s => s.id))
  selectedIds.value = new Set([...selectedIds.value].filter(id => ids.has(id)))
})

function stageOf(s: PlanStep) {
  const i = queue.stages.value.findIndex(st => st.sessions.some(x => x.status !== 'complete' && x.points?.includes(s.id ?? '')))
  return i >= 0 ? i + 1 : 0
}

// ── New session settings ──
const agents = computed(() => agentsStore.agents)
const agentOptions = computed(() => agents.value.map(a => ({ value: a.id, label: a.name })))
const preferredAgentId = computed(() => props.queueAgent?.agentId || props.defaultAgentId || '')
const agentId = ref(preferredAgentId.value)
let agentChosen = false
watch(preferredAgentId, id => { if (!agentChosen && id) agentId.value = id })
function chooseAgent(id: string) { agentChosen = true; agentId.value = id }
watch(agents, list => { if (!agentId.value && list.length) agentId.value = list[0].id }, { immediate: true })
const agent = computed(() => agents.value.find(a => a.id === agentId.value))
const queueAgentPreset = computed(() => props.queueAgent && props.queueAgent.agentId === agentId.value ? props.queueAgent : null)
const modelOverride = ref<string | null>(null)
const effortOverride = ref<string | null>(null)
watch(agentId, id => {
  modelOverride.value = null
  effortOverride.value = null
  if (id && !chatStore.agentOptions[id]) void chatStore.fetchAgentOptions(id)
}, { immediate: true })
watch(() => props.taskId, () => {
  agentChosen = false
  if (preferredAgentId.value) agentId.value = preferredAgentId.value
  modelOverride.value = null
  effortOverride.value = null
})
const reported = computed(() => modelAndEffort(chatStore.agentOptions[agentId.value]))
const modelChoices = computed(() => reported.value.models)
const effortChoices = computed(() => reported.value.efforts)
const model = computed({ get: () => modelOverride.value ?? (queueAgentPreset.value?.model || agent.value?.model || ''), set: v => { modelOverride.value = v } })
const effort = computed({ get: () => effortOverride.value ?? (queueAgentPreset.value?.effort || agent.value?.reasoning_effort || ''), set: v => { effortOverride.value = v } })
const mode = ref<QueueSessionMode>('execute')
const policy = ref<ExecutionPolicy>('allow-all')
const target = ref('new')
const targetOptions = computed(() => [
  { value: 'new', label: 'Новым этапом', description: 'Выполнится после всех этапов очереди' },
  ...queue.stages.value.map((st, i) => ({
    value: st.id,
    label: `Параллельно с этапом ${i + 1}`,
    description: `Запустится одновременно с ${st.sessions.length > 1 ? 'шагами' : 'шагом'} этапа ${i + 1}`,
    disabled: st.sessions.every(s => s.status === 'complete') || isReviewStage(st),
  })),
])
watch(() => queue.stages.value.map(st => st.id).join(), () => {
  if (target.value !== 'new' && !queue.stages.value.some(st => st.id === target.value)) target.value = 'new'
})

const settings = () => ({
  agentId: agentId.value,
  queueMode: mode.value,
  permissionPolicy: policy.value,
  model: model.value || undefined,
  reasoningEffort: effort.value || undefined,
})

const skipped = computed(() => selected.value.length - addable.value.length)
const builderStatus = computed(() => {
  if (!editable.value) return 'Очередь выполняется — остановите её, чтобы добавить шаги'
  if (!selected.value.length) return 'Отметьте шаги в списке выше'
  if (!addable.value.length) return 'Выбранные шаги уже в очереди или готовы'
  return skipped.value ? `${skipped.value} из выбранных уже в очереди или готовы — их пропустим` : ''
})
const addTitle = computed(() => addable.value.length ? addable.value.join(', ') : builderStatus.value)

function stepsWord(n: number) {
  const tens = n % 100, ones = n % 10
  return tens >= 11 && tens <= 14 ? 'шагов' : ones === 1 ? 'шаг' : ones >= 2 && ones <= 4 ? 'шага' : 'шагов'
}

async function add() {
  if (!agentId.value || !addable.value.length) return
  const base = settings()
  if (!isMultitask.value) {
    await queue.addSessions([{ ...base, points: [...addable.value] }], target.value)
  } else {
    const groups = new Map<string, string[]>()
    for (const id of addable.value) {
      const step = steps.value.find(s => s.id === id)
      const projectId = step ? projectIdForStep(step) : undefined
      if (!projectId) continue
      const points = groups.get(projectId) ?? []
      points.push(id)
      groups.set(projectId, points)
    }
    const sessions = [...groups.entries()].map(([projectId, points]) => ({ ...base, projectId, points }))
    if (sessions.length) await queue.addSessions(sessions, target.value)
  }
  clear()
}
function addFromPlan() { void queue.addFromPlan(freeSteps.value, settings(), isMultitask.value ? projectIdForStep : undefined) }

async function setDone(done: boolean) {
  const list = done ? selectedUndone.value : selectedDone.value
  try {
    let plan = props.plan
    for (const step of list) {
      plan = await tasksEndpoints.patchProjectsByProjectIdTasksByTaskIdPlansByPlanIdStepByStepIndex({ params: { projectId: props.projectId, taskId: props.taskId, planId: plan.id, stepIndex: step.index }, body: { done } })
    }
    emit('planChanged', plan)
    clear()
  } catch (e) { app.toast(String(e), 'error') }
}
</script>

<style scoped>
.picker { flex: 1; min-height: 0; display: flex; flex-direction: column; gap: 8px; }
.picker-head { flex-shrink: 0; display: flex; flex-wrap: wrap; align-items: center; gap: 8px; min-height: var(--size-xs); }
.section-label { font-size: var(--fs-xs); font-weight: 600; color: var(--text-muted); text-transform: uppercase; letter-spacing: 0.5px; }
.picker-progress { font-size: var(--fs-sm); color: var(--text-faint); }
.spacer { flex: 1; }

.steps { flex: 1; min-height: 80px; overflow-y: auto; display: flex; flex-direction: column; gap: 2px; padding: 2px; }
.step-group-head { display: flex; align-items: center; gap: 6px; padding: 8px 4px 2px; font-size: var(--fs-xs); color: var(--text-muted); }
.step-group-head:first-child { padding-top: 2px; }
.step-group-key { font-family: var(--font-mono); color: var(--blue-hover); }
.step-group-name { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.step-group-count { margin-left: auto; color: var(--text-faint); }
.step { display: flex; align-items: center; line-height: var(--lh-normal); gap: 6px; font-size: var(--fs-md); padding: 6px 8px; border-radius: var(--radius-sm); border: 1px solid transparent; cursor: pointer; transition: background var(--motion-fast), border-color var(--motion-fast); }
.step:focus-visible { outline: 2px solid var(--blue); outline-offset: 1px; }
.step:hover { background: var(--bg3); }
/* Already in the queue: the stage's colour as a bar and a faint tint */
.step.queued { box-shadow: inset 3px 0 0 var(--stage-color); background: color-mix(in srgb, var(--stage-color) 7%, transparent); }
.step.queued:hover { background: color-mix(in srgb, var(--stage-color) 12%, transparent); }
.step.selected { border-color: var(--blue); background: var(--blue-soft); }
.step.done .step-text { color: var(--text-muted); text-decoration: line-through; text-decoration-color: var(--text-faint); }
.step-select { width: 16px; height: 16px; border: 1.5px solid var(--border-strong); border-radius: var(--radius-4); display: flex; align-items: center; justify-content: center; flex-shrink: 0; color: var(--on-accent); }
.step-select.on { background: var(--blue); border-color: var(--blue); }
.step-select svg { width: 12px; height: 12px; }
.step .step-check { pointer-events: none; flex-shrink: 0; }
.step-id { font-family: var(--font-mono); font-size: var(--fs-xs); color: var(--text-muted); flex-shrink: 0; min-width: 2ch; align-self: baseline; }
.step-text { flex: 1; min-width: 0; align-self: baseline; }
.step-tag { font-size: var(--fs-xs); padding: 1px 7px; border-radius: var(--radius-pill); white-space: nowrap; flex-shrink: 0; }
.step-tag.done { color: var(--accent-hover); background: var(--accent-soft); }
.step-tag.queued { color: var(--stage-color); border: 1px solid color-mix(in srgb, var(--stage-color) 45%, transparent); }
.step-tag.parallel { color: var(--blue-hover); background: var(--blue-soft); }

.picker-selected { font-size: var(--fs-sm); color: var(--blue-hover); font-weight: 600; }

.builder { flex-shrink: 0; display: flex; flex-direction: column; gap: 10px; padding: 10px 12px 12px; border: 1px solid var(--border); border-radius: var(--radius); background: var(--bg2); }
.builder-head { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; min-height: var(--size-xs); }
.builder-title { font-size: var(--fs-md); font-weight: 600; }
.builder-status { font-size: var(--fs-sm); color: var(--text-faint); min-width: 0; flex-basis: 100%; order: 1; line-height: 1.5; }
.builder-grid { display: grid; grid-template-columns: auto minmax(0, 1fr); align-items: center; gap: 8px 12px; }
.builder-label { font-size: var(--fs-xs); color: var(--text-muted); text-transform: uppercase; letter-spacing: 0.4px; }
.builder-controls { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; min-width: 0; }
</style>
