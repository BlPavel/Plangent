<template>
  <section v-if="deviations.length" class="deviations" data-deviations-panel>
    <div class="dev-head">
      <AppButton variant="subtle" size="sm" :aria-expanded="expanded" @click="expanded = !expanded">
        <UIIconChevronRight :class="{ open: expanded }" />
        Отклонения от плана ({{ deviations.length }})
      </AppButton>
      <span class="spacer" />
      <AppButton v-if="openCount" variant="subtle" size="xs" :disabled="busy" title="Отметить принятыми отклонения прошлых версий плана" @click="acceptStale">Принять устаревшие</AppButton>
    </div>
    <div v-if="expanded" class="dev-body">
      <div class="dev-toolbar">
        <AppSegmented v-model="filter" :options="FILTERS" label="Отклонения от плана" />
        <span class="dev-count">Актуальных: {{ openCount }}</span>
      </div>
      <p v-if="!visible.length" class="dev-empty">{{ filter === 'open' ? 'Актуальных отклонений нет.' : 'Отклонений нет.' }}</p>
      <div v-for="d in visible" :key="d.id" class="dev-item" :data-deviation-id="d.id" :data-deviation-status="d.status">
        <AppItemCard nested compact :accent="accentOf(d)">
          <template #title>
            <AppBadge :tone="toneOf(d)">{{ STATUS_LABELS[d.status] }}</AppBadge>
            <AppBadge v-if="d.projectId" tone="info" :title="repoTitle(d.projectId)" :data-deviation-project="d.projectId">{{ repoLabel(d.projectId) }}</AppBadge>
            <span class="dev-source">{{ d.source === 'orchestrator' ? 'Оркестратор' : 'Исполнитель' }}</span>
            <code v-if="d.stepIds.length" class="dev-points">{{ pointsLabel(d.stepIds) }}</code>
          </template>
          <template #actions>
            <AppButton v-if="d.status === 'open'" variant="subtle" size="xs" :disabled="busy" @click="accept(d.id)">Принять</AppButton>
            <AppButton v-if="chatLink(d)" variant="link" size="xs" @click="emit('openChat', chatLink(d)!.id)">{{ chatLink(d)!.label }}</AppButton>
          </template>
          <div class="dev-summary">{{ d.summary }}</div>
          <div class="dev-reason">{{ d.reason }}</div>
          <div class="dev-meta">
            <span v-if="d.planVersion !== null" class="dev-plan" :class="{ old: isOld(d) }">
              План v{{ d.planVersion }}<template v-if="isOld(d)"> · прошлая версия</template>
            </span>
            <span>{{ formatDate(d.createdAt) }}</span>
          </div>
        </AppItemCard>
      </div>
    </div>
  </section>
</template>

<script setup lang="ts">
import AppBadge from '@shared/ui/AppBadge.vue'
import AppButton from '@shared/ui/AppButton.vue'
import AppItemCard from '@shared/ui/AppItemCard.vue'
import AppSegmented from '@shared/ui/AppSegmented.vue'
import { IconChevronRight as UIIconChevronRight } from '@shared/ui/icons'
import { computed, inject, ref } from 'vue'
import type { DeviationStatus, Project, TaskDeviation } from '@contracts'
import { TaskQueueKey } from '../composables/useTaskQueue'
import { pointsLabel } from '../utils/queue-status'

const props = withDefaults(defineProps<{ planVersion?: number | null; repos?: Project[] }>(), { planVersion: null, repos: () => [] })
const emit = defineEmits<{ openChat: [sessionId: string] }>()

const queue = inject(TaskQueueKey)!
const expanded = ref(true)
const filter = ref<string>('open')
const busy = ref(false)
const FILTERS = [{ value: 'open', label: 'Актуальные' }, { value: 'all', label: 'Все' }]
const STATUS_LABELS: Record<DeviationStatus, string> = { open: 'Актуально', acknowledged: 'Принято', superseded: 'Перекрыто' }
const STATUS_TONES: Record<DeviationStatus, string> = { open: 'warning', acknowledged: 'done', superseded: 'neutral' }

const deviations = computed(() => queue.deviations?.value ?? [])
const openCount = computed(() => deviations.value.filter(d => d.status === 'open').length)
const visible = computed(() => filter.value === 'open' ? deviations.value.filter(d => d.status === 'open') : deviations.value)

const toneOf = (d: TaskDeviation) => STATUS_TONES[d.status]
const accentOf = (d: TaskDeviation) => d.status === 'open' ? 'warning' : d.status === 'acknowledged' ? 'success' : 'muted'
const isOld = (d: TaskDeviation) => props.planVersion !== null && d.planVersion !== null && d.planVersion !== props.planVersion
function repoLabel(projectId: string): string {
  const repo = props.repos.find(item => item.id === projectId)
  return repo?.name ?? projectId
}
function repoTitle(projectId: string): string {
  const repo = props.repos.find(item => item.id === projectId)
  if (!repo) return 'Репозиторий: ' + projectId
  return 'Репозиторий: ' + repo.name + (repo.key ? ` (@${repo.key})` : '')
}

function chatLink(d: TaskDeviation): { id: string; label: string } | null {
  if (d.source === 'orchestrator') {
    if (d.orchestratorSessionId) return { id: d.orchestratorSessionId, label: 'Чат оркестратора' }
    if (d.stepSessionId) return { id: d.stepSessionId, label: 'Чат исполнителя' }
    return null
  }
  if (d.stepSessionId) return { id: d.stepSessionId, label: 'Чат исполнителя' }
  if (d.orchestratorSessionId) return { id: d.orchestratorSessionId, label: 'Чат оркестратора' }
  return null
}

async function accept(id: string) {
  if (busy.value) return
  busy.value = true
  try { await queue.acknowledgeDeviation(id) } finally { busy.value = false }
}
async function acceptStale() {
  if (busy.value) return
  busy.value = true
  try { await queue.acknowledgeStaleDeviations() } finally { busy.value = false }
}

const formatDate = (iso: string) => new Date(iso).toLocaleString('ru-RU', { day: 'numeric', month: 'long', hour: '2-digit', minute: '2-digit' })
</script>

<style scoped>
.deviations { display: flex; flex-direction: column; gap: 8px; padding: 8px; border: 1px solid var(--border); border-radius: var(--radius); background: var(--bg); }
.dev-head { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
.dev-head > button:first-child svg { width: 14px; height: 14px; transition: transform var(--motion-modal); }
.dev-head > button:first-child svg.open { transform: rotate(90deg); }
.dev-body { display: flex; flex-direction: column; gap: 8px; }
.dev-toolbar { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
.dev-count { font-size: var(--fs-xs); color: var(--text-muted); }
.dev-empty { font-size: var(--fs-sm); color: var(--text-muted); margin: 0; }
.dev-item { display: flex; flex-direction: column; }
.dev-source { font-size: var(--fs-sm); color: var(--text-muted); }
.dev-points { font-family: var(--font-mono); font-size: var(--fs-xs); color: var(--text-muted); }
.dev-summary { font-size: var(--fs-sm); color: var(--text); }
.dev-reason { font-size: var(--fs-sm); color: var(--text-muted); white-space: pre-wrap; }
.dev-meta { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; font-size: var(--fs-xs); color: var(--text-faint); }
.dev-plan { color: var(--text-muted); }
.dev-plan.old { color: var(--warning-text); }
.spacer { flex: 1; }
</style>
