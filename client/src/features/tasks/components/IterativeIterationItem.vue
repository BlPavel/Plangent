<template>
  <AppItemCard
    :interactive="!!iteration.sessionId"
    :selected="selected"
    :accent="accent"
    :data-iteration-id="iteration.id"
    :data-iteration-number="iteration.number"
    :data-iteration-status="iteration.status"
    @click="select"
  >
    <template #title>
      <span class="iteration-num">#{{ iteration.number }}</span>
      <span class="iteration-focus">{{ iteration.focus || (iteration.kind === 'consolidate' ? 'Консолидация' : 'Без фокуса') }}</span>
      <AppBadge v-if="iteration.kind === 'consolidate'" tone="info">Консолидация</AppBadge>
      <AppBadge v-if="iteration.lens" tone="neutral">линза: {{ iteration.lens }}</AppBadge>
      <AppBadge dot :tone="statusTone" :pulse="isActive">{{ statusLabel }}</AppBadge>
    </template>

    <template v-if="direction || iteration.strategy" #subtitle>
      <span v-if="direction">Направление: {{ direction.title }}</span>
      <span v-if="direction && iteration.strategy" class="subtitle-sep"> · </span>
      <span v-if="iteration.strategy">Стратегия: {{ strategyLabel }}</span>
    </template>

    <template #actions>
      <AppButton v-if="iteration.sessionId" size="xs" variant="subtle" title="Открыть чат исполнителя" @click.stop="select">Чат</AppButton>
      <AppButton v-if="iteration.altRef" size="xs" variant="subtle" :disabled="diffLoading" title="Посмотреть diff итерации" @click.stop="openDiff">{{ diffLoading ? 'Загрузка…' : 'Diff' }}</AppButton>
    </template>

    <div v-if="iteration.summary" class="iteration-summary">{{ iteration.summary }}</div>
    <div v-if="iteration.effectSummary" class="iteration-effect">Эффект: {{ iteration.effectSummary }}</div>
    <div v-if="iteration.tradeOffs" class="iteration-tradeoffs">Компромиссы: {{ iteration.tradeOffs }}</div>
    <div v-if="iteration.decisionReason && iteration.status !== 'accepted'" class="iteration-decision">Решение: {{ iteration.decisionReason }}</div>

    <div v-if="warnings.length" class="iteration-warnings" role="alert" data-sanity-warnings>
      <div class="warnings-title">Предупреждения проверки</div>
      <ul class="warnings-list">
        <li v-for="(warning, index) in warnings" :key="index">{{ warning }}</li>
      </ul>
    </div>

    <div v-if="checks.length" class="iteration-checks" data-iteration-checks>
      <div class="checks-title">Проверки</div>
      <ul class="check-list">
        <li
          v-for="(check, index) in checks"
          :key="check.commandId + ':' + index"
          class="check-row"
          :data-check-command="check.commandId"
          :data-check-passed="String(check.passed)"
        >
          <AppBadge :tone="check.passed ? 'done' : 'danger'">{{ check.passed ? '✓' : '✗' }}</AppBadge>
          <span class="check-label">{{ check.label || check.commandId }}</span>
          <span v-if="check.summary" class="check-summary">{{ check.summary }}</span>
          <span v-if="check.durationMs" class="check-meta">{{ formatDuration(check.durationMs) }}</span>
          <span v-if="check.exitCode !== null && check.exitCode !== undefined" class="check-meta">код {{ check.exitCode }}</span>
          <span v-for="[name, value] in Object.entries(check.metrics ?? {})" :key="name" class="check-metric">{{ name }}={{ value }}</span>
        </li>
      </ul>
    </div>

    <div v-if="iteration.fixAttempts" class="iteration-meta">Попыток ремонта: {{ iteration.fixAttempts }}</div>
  </AppItemCard>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import type { IterativeDirection, IterativeIteration, IterativeIterationStatus, IterativeStrategy } from '@contracts'
import AppBadge from '@shared/ui/AppBadge.vue'
import AppButton from '@shared/ui/AppButton.vue'
import AppItemCard from '@shared/ui/AppItemCard.vue'

const props = withDefaults(defineProps<{
  iteration: IterativeIteration
  direction?: Pick<IterativeDirection, 'title'> | null
  selected?: boolean
  diffLoading?: boolean
}>(), { direction: null, selected: false, diffLoading: false })
const emit = defineEmits<{ select: [iteration: IterativeIteration]; 'open-diff': [iteration: IterativeIteration] }>()

const STATUS_LABELS: Record<IterativeIterationStatus, string> = {
  running: 'В работе',
  checking: 'Проверка',
  repairing: 'Ремонт',
  deciding: 'Решение',
  accepted: 'Принято',
  alternative: 'Альтернатива',
  reverted: 'Откачено',
  failed: 'Ошибка',
}
const STATUS_TONES: Record<IterativeIterationStatus, string> = {
  running: 'open',
  checking: 'progress',
  repairing: 'warning',
  deciding: 'progress',
  accepted: 'done',
  alternative: 'info',
  reverted: 'neutral',
  failed: 'danger',
}
const STRATEGY_LABELS: Record<IterativeStrategy, string> = {
  stacking: 'поверх лучшего',
  branching: 'отдельная ветка',
  synthesis: 'синтез',
}
const ACTIVE_STATUSES = new Set<IterativeIterationStatus>(['running', 'checking', 'repairing', 'deciding'])

const statusLabel = computed(() => STATUS_LABELS[props.iteration.status] ?? props.iteration.status)
const statusTone = computed(() => STATUS_TONES[props.iteration.status] ?? 'neutral')
const isActive = computed(() => ACTIVE_STATUSES.has(props.iteration.status))
const strategyLabel = computed(() => props.iteration.strategy ? STRATEGY_LABELS[props.iteration.strategy] ?? props.iteration.strategy : '')
const checks = computed(() => props.iteration.checks ?? [])
const warnings = computed(() => props.iteration.sanityWarnings ?? [])
const accent = computed(() => {
  if (props.iteration.status === 'accepted') return 'success'
  if (props.iteration.status === 'failed') return 'danger'
  if (isActive.value) return 'blue'
  if (props.iteration.status === 'alternative') return 'warning'
  return 'muted'
})

function formatDuration(ms: number): string {
  if (!Number.isFinite(ms)) return ''
  return ms < 1000 ? `${Math.round(ms)} мс` : `${(ms / 1000).toFixed(1)} с`
}
function select() {
  if (!props.iteration.sessionId) return
  emit('select', props.iteration)
}
function openDiff() {
  emit('open-diff', props.iteration)
}
</script>

<style scoped>
.iteration-num { font-family: var(--font-mono); font-size: var(--fs-sm); color: var(--text-muted); }
.iteration-focus { min-width: 0; overflow-wrap: anywhere; }
.subtitle-sep { color: var(--text-faint); }
.iteration-summary { font-size: var(--fs-sm); color: var(--text); white-space: pre-wrap; overflow-wrap: anywhere; }
.iteration-effect, .iteration-tradeoffs, .iteration-decision { font-size: var(--fs-sm); color: var(--text-muted); white-space: pre-wrap; overflow-wrap: anywhere; }
.iteration-warnings { display: flex; flex-direction: column; gap: var(--sp-1); padding: var(--sp-2); border: 1px solid var(--warning); border-radius: var(--radius-sm); background: var(--warning-soft); color: var(--warning-text); }
.warnings-title { font-size: var(--fs-xs); font-weight: var(--fw-semibold); }
.warnings-list { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 2px; }
.warnings-list li { font-size: var(--fs-sm); line-height: var(--lh-normal); overflow-wrap: anywhere; }
.iteration-checks { display: flex; flex-direction: column; gap: var(--sp-1); }
.checks-title { font-size: var(--fs-xs); font-weight: var(--fw-semibold); color: var(--text-muted); }
.check-list { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: var(--sp-1); }
.check-row { display: flex; align-items: center; flex-wrap: wrap; gap: var(--sp-2); font-size: var(--fs-sm); }
.check-label { color: var(--text); }
.check-summary { color: var(--text-muted); overflow-wrap: anywhere; }
.check-meta { font-size: var(--fs-xs); color: var(--text-faint); }
.check-metric { font-family: var(--font-mono); font-size: var(--fs-xs); color: var(--text-muted); }
.iteration-meta { font-size: var(--fs-xs); color: var(--text-faint); }
</style>
