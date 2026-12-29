<template>
  <section class="iterative-summary" data-iterative-summary>
    <div class="summary-head">
      <span class="summary-label">Сводка прогона</span>
      <AppBadge tone="done">Принято: {{ acceptedCount }}</AppBadge>
      <AppBadge v-if="alternativeIterations.length" tone="info">Альтернативы: {{ alternativeIterations.length }}</AppBadge>
      <AppBadge v-if="revertedCount" tone="neutral">Откачено: {{ revertedCount }}</AppBadge>
    </div>
    <div class="summary-grid">
      <div class="summary-block directions-block">
        <h3 class="summary-title">Карта направлений</h3>
        <p v-if="!directions.length" class="summary-empty">Направления появятся после разведки.</p>
        <ul v-else class="direction-list">
          <li v-for="direction in directions" :key="direction.id" class="direction" :data-direction-id="direction.id" :data-direction-status="direction.status">
            <span class="direction-icon" aria-hidden="true">{{ directionIcon(direction.status) }}</span>
            <div class="direction-main">
              <div class="direction-head">
                <span class="direction-title">{{ direction.title }}</span>
                <AppBadge :tone="directionTone(direction.status)">{{ directionLabel(direction.status) }}</AppBadge>
              </div>
              <span v-if="direction.lens" class="direction-meta">линза: {{ direction.lens }}</span>
              <span v-if="direction.scope" class="direction-meta">{{ direction.scope }}</span>
              <span v-if="direction.notes" class="direction-meta">{{ direction.notes }}</span>
            </div>
          </li>
        </ul>
      </div>

      <div class="summary-block">
        <h3 class="summary-title">Ключевые метрики</h3>
        <p v-if="!metricRows.length" class="summary-empty">Метрик пока нет.</p>
        <ul v-else class="metric-list">
          <li v-for="metric in metricRows" :key="metric.name" class="metric" :data-metric-name="metric.name">
            <span class="metric-name">{{ metric.label ? metric.label + ' · ' : '' }}{{ metric.name }}</span>
            <code class="metric-value">{{ metric.value }}</code>
            <span v-if="metric.baseline !== undefined && metric.baseline !== metric.value" class="metric-base">база: {{ metric.baseline }}</span>
          </li>
        </ul>

        <template v-if="findings.length">
          <h3 class="summary-title findings-title">Находки <span class="summary-count">{{ findings.length }}</span></h3>
          <ul class="finding-list">
            <li v-for="finding in visibleFindings" :key="finding.id" class="finding" :data-finding-id="finding.id">
              <AppBadge :tone="findingTone(finding.severity)">{{ finding.severity }}</AppBadge>
              <span class="finding-title">{{ finding.title }}</span>
            </li>
            <li v-if="findings.length > visibleFindings.length" class="summary-more">и ещё {{ findings.length - visibleFindings.length }}</li>
          </ul>
        </template>
      </div>

      <div v-if="alternativeIterations.length" class="summary-block">
        <h3 class="summary-title">Сохранённые альтернативы</h3>
        <ul class="decision-list">
          <li v-for="iteration in alternativeIterations" :key="iteration.id" class="decision" :data-alternative-id="iteration.id">
            <span class="decision-number">#{{ iteration.number }}</span>
            <span class="decision-text">{{ iteration.focus }}</span>
            <span v-if="iteration.effectSummary" class="decision-reason">{{ iteration.effectSummary }}</span>
            <span v-if="iteration.decisionReason" class="decision-muted">{{ iteration.decisionReason }}</span>
          </li>
        </ul>
      </div>

      <div class="summary-block">
        <h3 class="summary-title">Решения Оркестратора</h3>
        <p v-if="!decisions.length" class="summary-empty">Решений пока нет.</p>
        <ul v-else class="decision-list">
          <li v-for="iteration in decisions" :key="iteration.id" class="decision" :data-decision-id="iteration.id" :data-decision-status="iteration.status">
            <span class="decision-number">#{{ iteration.number }}</span>
            <AppBadge :tone="decisionTone(iteration.status)">{{ decisionLabel(iteration.status) }}</AppBadge>
            <span v-if="iteration.decisionReason" class="decision-reason">{{ iteration.decisionReason }}</span>
          </li>
        </ul>
      </div>
    </div>
  </section>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import type { FindingSeverity, IterativeDirectionStatus, IterativeIteration, IterativeIterationStatus, IterativeRun } from '@contracts'
import AppBadge from '@shared/ui/AppBadge.vue'

const props = defineProps<{ run: IterativeRun }>()

interface MetricRow {
  name: string
  value: number
  label?: string
  baseline?: number
}

const DIRECTION_LABELS: Record<IterativeDirectionStatus, string> = {
  done: 'закрыто',
  in_progress: 'в работе',
  pending: 'в очереди',
  dead_end: 'тупик',
}
const DIRECTION_ICONS: Record<IterativeDirectionStatus, string> = {
  done: '✅',
  in_progress: '🔄',
  pending: '⏳',
  dead_end: '🚫',
}
const DIRECTION_TONES: Record<IterativeDirectionStatus, string> = {
  done: 'done',
  in_progress: 'open',
  pending: 'neutral',
  dead_end: 'danger',
}

const SEVERITY_TONES: Record<FindingSeverity, string> = {
  critical: 'danger',
  high: 'danger',
  medium: 'warning',
  low: 'info',
  info: 'neutral',
}

const DECISION_LABELS: Partial<Record<IterativeIterationStatus, string>> = {
  accepted: 'Принято',
  alternative: 'Альтернатива',
  reverted: 'Откачено',
  failed: 'Ошибка',
}
const DECISION_TONES: Partial<Record<IterativeIterationStatus, string>> = {
  accepted: 'done',
  alternative: 'info',
  reverted: 'neutral',
  failed: 'danger',
}

const directions = computed(() => [...(props.run.directions ?? [])].sort((a, b) => a.position - b.position))
const iterations = computed(() => [...(props.run.iterations ?? [])].sort((a, b) => a.number - b.number))
const findings = computed(() => props.run.findings ?? [])
const visibleFindings = computed(() => findings.value.slice(0, 5))
const acceptedCount = computed(() => iterations.value.filter(iteration => iteration.status === 'accepted').length)
const revertedCount = computed(() => iterations.value.filter(iteration => iteration.status === 'reverted').length)
const alternativeIterations = computed(() => iterations.value.filter(iteration => iteration.status === 'alternative' || !!iteration.altRef))
const decisions = computed(() => iterations.value.filter(iteration =>
  ['accepted', 'alternative', 'reverted'].includes(iteration.status)
  || (iteration.status === 'failed' && !!iteration.decisionReason)))

const metricRows = computed<MetricRow[]>(() => {
  const baseline = new Map<string, number>()
  const latest = new Map<string, { value: number; label?: string }>()
  const collect = (checks: IterativeIteration['checks'] | undefined, map: Map<string, { value: number; label?: string }>) => {
    for (const check of checks ?? []) {
      for (const [name, value] of Object.entries(check.metrics ?? {})) {
        if (typeof value !== 'number' || !Number.isFinite(value)) continue
        map.set(name, { value, label: check.label || undefined })
      }
    }
  }
  for (const check of props.run.baselineChecks ?? []) {
    for (const [name, value] of Object.entries(check.metrics ?? {})) {
      if (typeof value === 'number' && Number.isFinite(value)) baseline.set(name, value)
    }
  }
  for (const iteration of iterations.value) collect(iteration.checks, latest)
  const names = new Set<string>([...baseline.keys(), ...latest.keys()])
  return [...names].map(name => {
    const current = latest.get(name)
    const base = baseline.get(name)
    return {
      name,
      value: current ? current.value : base!,
      ...(current?.label ? { label: current.label } : {}),
      ...(base !== undefined ? { baseline: base } : {}),
    }
  })
})

function directionLabel(status: IterativeDirectionStatus): string {
  return DIRECTION_LABELS[status] ?? status
}
function directionIcon(status: IterativeDirectionStatus): string {
  return DIRECTION_ICONS[status] ?? '⏳'
}
function directionTone(status: IterativeDirectionStatus): string {
  return DIRECTION_TONES[status] ?? 'neutral'
}
function findingTone(severity: FindingSeverity): string {
  return SEVERITY_TONES[severity] ?? 'neutral'
}
function decisionLabel(status: IterativeIterationStatus): string {
  return DECISION_LABELS[status] ?? status
}
function decisionTone(status: IterativeIterationStatus): string {
  return DECISION_TONES[status] ?? 'neutral'
}
</script>

<style scoped>
.iterative-summary { display: flex; flex-direction: column; gap: var(--sp-3); padding: var(--sp-3); border: 1px solid var(--border); border-radius: var(--radius); background: var(--bg); }
.summary-head { display: flex; align-items: center; flex-wrap: wrap; gap: var(--sp-2); }
.summary-label { font-size: var(--fs-xs); font-weight: var(--fw-semibold); color: var(--text-muted); text-transform: uppercase; letter-spacing: 0.5px; }
.summary-grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(260px, 1fr)); gap: var(--sp-3); align-items: start; }
.summary-block { display: flex; flex-direction: column; gap: var(--sp-2); min-width: 0; }
.summary-title { margin: 0; font-size: var(--fs-sm); font-weight: var(--fw-semibold); color: var(--text); }
.findings-title { margin-top: var(--sp-2); }
.summary-count { font-weight: var(--fw-normal); color: var(--text-muted); }
.summary-empty { margin: 0; font-size: var(--fs-sm); color: var(--text-muted); }
.direction-list, .metric-list, .finding-list, .decision-list { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: var(--sp-2); }
.direction { display: flex; align-items: flex-start; gap: var(--sp-2); font-size: var(--fs-sm); }
.direction-icon { flex-shrink: 0; line-height: var(--lh-normal); }
.direction-main { display: flex; flex-direction: column; gap: 2px; min-width: 0; }
.direction-head { display: flex; align-items: center; flex-wrap: wrap; gap: var(--sp-2); }
.direction-title { font-weight: var(--fw-medium); color: var(--text); }
.direction-meta { font-size: var(--fs-xs); color: var(--text-muted); overflow-wrap: anywhere; }
.metric { display: flex; align-items: baseline; flex-wrap: wrap; gap: var(--sp-2); font-size: var(--fs-sm); }
.metric-name { color: var(--text-muted); }
.metric-value { font-family: var(--font-mono); font-size: var(--fs-sm); color: var(--text); }
.metric-base { font-size: var(--fs-xs); color: var(--text-faint); }
.finding { display: flex; align-items: center; gap: var(--sp-2); font-size: var(--fs-sm); }
.finding-title { color: var(--text); overflow-wrap: anywhere; }
.summary-more { font-size: var(--fs-xs); color: var(--text-muted); }
.decision { display: flex; align-items: center; flex-wrap: wrap; gap: var(--sp-2); font-size: var(--fs-sm); }
.decision-number { font-family: var(--font-mono); font-size: var(--fs-xs); color: var(--text-muted); }
.decision-text { color: var(--text); }
.decision-reason { color: var(--text-muted); overflow-wrap: anywhere; }
.decision-muted { font-size: var(--fs-xs); color: var(--text-faint); overflow-wrap: anywhere; }
</style>
