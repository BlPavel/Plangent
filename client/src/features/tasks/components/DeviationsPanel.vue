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
            <AppBadge :tone="toneOf(d)">{{ STATUS_LABELS[d.status] || d.status }}</AppBadge>
            <AppBadge v-if="d.projectId" tone="info" :title="repoTitle(d.projectId)" :data-deviation-project="d.projectId">{{ repoLabel(d.projectId) }}</AppBadge>
            <span class="dev-source">{{ d.source === 'orchestrator' ? 'Оркестратор' : 'Исполнитель' }}</span>
            <AppBadge v-if="d.humanDecision || d.decidedBy === 'developer'" tone="info">Решение разработчика</AppBadge>
            <span v-else-if="d.decidedBy && d.decidedBy !== d.source" class="dev-source">решение: {{ DECIDER_LABELS[d.decidedBy] }}</span>
            <code v-if="d.stepIds.length" class="dev-points">{{ pointsLabel(d.stepIds) }}</code>
          </template>
          <template #actions>
            <AppButton v-if="d.status === 'open'" variant="subtle" size="xs" :disabled="busy" @click="accept(d.id)">Принять</AppButton>
            <AppButton v-if="d.status !== 'superseded'" variant="subtle" size="xs" :disabled="busy" @click="discuss(d)">{{ threadOpenId === d.id ? 'Свернуть' : 'Обсудить' }}</AppButton>
            <AppButton v-if="d.status === 'open' || d.status === 'acknowledged'" variant="subtle" size="xs" :disabled="busy" @click="openDispute(d.id)">Не согласен</AppButton>
          </template>
          <div class="dev-summary">{{ d.summary }}</div>
          <div class="dev-reason">{{ d.reason }}</div>
          <div v-if="d.disputeComment" class="dev-note">Что переделать: {{ d.disputeComment }}</div>
          <div v-if="fixProgress(d)" class="dev-note">{{ fixProgress(d) }}</div>
          <div v-if="d.resolution" class="dev-note">{{ resolutionLabel(d) }}</div>
          <div v-if="d.messages?.length" class="dev-thread">
            <div v-for="m in d.messages" :key="m.id" class="dev-thread-item">
              <span class="dev-thread-author">Разработчик</span>
              <span>{{ m.text }}</span>
            </div>
          </div>
          <div v-if="disputingId === d.id" class="dev-form">
            <AppTextarea v-model="disputeText" size="sm" autosize placeholder="Что переделать? Можно оставить пустым — переделать без отклонения" />
            <div class="dev-form-actions">
              <AppButton variant="primary" size="xs" :disabled="busy" @click="submitDispute(d.id)">Отправить</AppButton>
              <AppButton variant="ghost" size="xs" :disabled="busy" @click="cancelDispute">Отмена</AppButton>
            </div>
          </div>
          <div v-if="threadOpenId === d.id" class="dev-form">
            <AppTextarea v-model="threadText" size="sm" autosize placeholder="Написать по отклонению…" />
            <div class="dev-form-actions">
              <AppButton variant="primary" size="xs" :disabled="busy || !threadText.trim()" @click="submitThread(d.id)">Добавить</AppButton>
              <AppButton variant="ghost" size="xs" :disabled="busy" @click="threadOpenId = null">Закрыть</AppButton>
            </div>
          </div>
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
import AppTextarea from '@shared/ui/AppTextarea.vue'
import { IconChevronRight as UIIconChevronRight } from '@shared/ui/icons'
import { computed, inject, ref } from 'vue'
import type { DeviationDecider, DeviationStatus, Project, TaskDeviation } from '@contracts'
import { TaskQueueKey } from '../composables/useTaskQueue'
import { pointsLabel } from '../utils/queue-status'

const props = withDefaults(defineProps<{ planVersion?: number | null; orchestratorEnabled?: boolean; repos?: Project[] }>(), { planVersion: null, orchestratorEnabled: false, repos: () => [] })
const emit = defineEmits<{ openChat: [sessionId: string] }>()

const queue = inject(TaskQueueKey)!
const expanded = ref(true)
const filter = ref<string>('open')
const busy = ref(false)
const disputingId = ref<string | null>(null)
const disputeText = ref('')
const threadOpenId = ref<string | null>(null)
const threadText = ref('')
const FILTERS = [{ value: 'open', label: 'Актуальные' }, { value: 'all', label: 'Все' }]
const STATUS_LABELS: Record<DeviationStatus, string> = { open: 'Актуально', acknowledged: 'Принято', superseded: 'Снято', disputed: 'Не согласен' }
const STATUS_TONES: Record<DeviationStatus, string> = { open: 'warning', acknowledged: 'done', superseded: 'neutral', disputed: 'danger' }
const DECIDER_LABELS: Record<DeviationDecider, string> = { orchestrator: 'Оркестратор', executor: 'Исполнитель', developer: 'Разработчик' }

const deviations = computed(() => queue.deviations?.value ?? [])
const queueStatus = computed(() => queue.queue?.value?.status ?? 'idle')
const unfinished = computed(() => ['running', 'paused', 'stopped', 'failed'].includes(queueStatus.value))
const activeStatuses = new Set(['open', 'disputed'])
const openCount = computed(() => deviations.value.filter(d => activeStatuses.has(d.status)).length)
const visible = computed(() => filter.value === 'open' ? deviations.value.filter(d => activeStatuses.has(d.status)) : deviations.value)

const toneOf = (d: TaskDeviation) => STATUS_TONES[d.status] ?? 'neutral'
const accentOf = (d: TaskDeviation) => d.status === 'open' ? 'warning'
  : d.status === 'disputed' ? 'danger'
    : d.status === 'acknowledged' ? 'success' : 'muted'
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

function fixProgress(d: TaskDeviation): string {
  if (d.fixState === 'needs_human') return 'Нужно решение человека'
  if (d.status === 'superseded' || !unfinished.value) return ''
  const activeRun = queueStatus.value === 'running' || queueStatus.value === 'paused'
  if (d.fixState === 'requested') {
    if (activeRun) return props.orchestratorEnabled ? 'Передано оркестратору' : 'Передано исполнителю'
    return props.orchestratorEnabled ? 'Передано оркестратору' : 'Ждёт возобновления очереди'
  }
  if (d.fixState === 'assigned') return 'В работе у агента'
  if (d.fixState === 'fixed') return 'Исправлено'
  return ''
}

function resolutionLabel(d: TaskDeviation): string {
  const who = d.resolvedBy === 'plan' ? 'По плану' : d.resolvedBy === 'executor' ? 'Исполнитель' : d.resolvedBy === 'developer' ? 'Разработчик' : d.resolvedBy === 'orchestrator' ? 'Оркестратор' : ''
  return (who ? who + ': ' : '') + (d.resolution ?? '')
}

async function discuss(d: TaskDeviation) {
  if (threadOpenId.value === d.id) { threadOpenId.value = null; return }
  if (busy.value) return
  if (unfinished.value && props.orchestratorEnabled && typeof queue.ensureOrchestratorChat === 'function') {
    busy.value = true
    try {
      const result = await queue.ensureOrchestratorChat()
      if (result?.sessionId) { threadOpenId.value = null; emit('openChat', result.sessionId); return }
    } finally { busy.value = false }
  }
  if (unfinished.value) {
    const id = d.source === 'orchestrator'
      ? (d.orchestratorSessionId ?? d.stepSessionId)
      : (d.stepSessionId ?? d.orchestratorSessionId)
    if (id) { threadOpenId.value = null; emit('openChat', id); return }
  }
  threadText.value = ''
  threadOpenId.value = d.id
}

function openDispute(id: string) {
  disputingId.value = disputingId.value === id ? null : id
  disputeText.value = ''
  if (disputingId.value) threadOpenId.value = null
}

function cancelDispute() {
  disputingId.value = null
  disputeText.value = ''
}

async function submitDispute(id: string) {
  if (busy.value || typeof queue.disputeDeviation !== 'function') return
  busy.value = true
  try {
    await queue.disputeDeviation(id, disputeText.value)
    disputingId.value = null
    disputeText.value = ''
  } finally { busy.value = false }
}

async function submitThread(id: string) {
  const text = threadText.value.trim()
  if (busy.value || !text || typeof queue.addDeviationMessage !== 'function') return
  busy.value = true
  try {
    await queue.addDeviationMessage(id, text)
    threadText.value = ''
  } finally { busy.value = false }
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
.dev-note { font-size: var(--fs-sm); color: var(--text); white-space: pre-wrap; }
.dev-thread { display: flex; flex-direction: column; gap: 4px; margin-top: 4px; }
.dev-thread-item { display: flex; gap: 6px; flex-wrap: wrap; font-size: var(--fs-sm); color: var(--text-muted); }
.dev-thread-author { color: var(--text-faint); }
.dev-form { display: flex; flex-direction: column; gap: 6px; margin-top: 6px; }
.dev-form-actions { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
.dev-meta { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; font-size: var(--fs-xs); color: var(--text-faint); }
.dev-plan { color: var(--text-muted); }
.dev-plan.old { color: var(--warning-text); }
.spacer { flex: 1; }
</style>
