<template>
  <section class="feedback-panel" aria-label="Сравнение циклов Было → Стало">
    <div class="panel-head">
      <div class="head-text">
        <h2 class="panel-title">Было → Стало</h2>
        <p v-if="comparison" class="panel-subtitle">
          Цикл {{ comparison.baseline_cycle_number }} (было) → цикл {{ dashboard.active_cycle.cycle_number }} (стало)
        </p>
        <p v-else class="panel-subtitle">Сравнение появится после закрытия первого цикла.</p>
      </div>
      <AppSegmented
        v-if="baselineOptions.length > 1"
        :model-value="selectedBaselineId"
        :options="baselineOptions"
        label="Базовый цикл"
        @update:model-value="$emit('select-baseline', $event)"
      />
    </div>

    <template v-if="comparison">
      <div v-if="comparison.sample_status === 'low_data'" class="banner warning" role="status" data-feedback-warning="low-data">
        Мало данных: в текущем цикле {{ comparison.after.tasks_count }} из {{ comparison.min_sample_tasks }} нужных задач — оценки предварительные.
      </div>
      <div v-if="comparison.model_changed" class="banner warning" role="status" data-feedback-warning="model-changed">
        Модель изменилась: {{ modelList(comparison.models_before) }} → {{ modelList(comparison.models_after) }}. На результат может влиять смена модели.
      </div>

      <div class="metrics" data-feedback-metrics>
        <div class="metric-row">
          <span class="metric-label">Замечаний на задачу</span>
          <span class="metric-value"><span class="before">{{ formatNumber(comparison.before.remarks_per_task) }}</span> → <span class="after">{{ formatNumber(comparison.after.remarks_per_task) }}</span></span>
          <span class="metric-detail">{{ comparison.before.remarks_total }} / {{ comparison.before.tasks_count }} задач → {{ comparison.after.remarks_total }} / {{ comparison.after.tasks_count }} задач</span>
        </div>
        <div class="metric-row">
          <span class="metric-label">Доля критических</span>
          <span class="metric-value">{{ formatPercent(comparison.before.critical_share) }} → {{ formatPercent(comparison.after.critical_share) }}</span>
          <span class="metric-detail">{{ comparison.before.critical_count }} → {{ comparison.after.critical_count }}</span>
        </div>
        <div v-for="stage in STAGES" :key="stage.key" class="metric-row">
          <span class="metric-label">{{ stage.label }}</span>
          <span class="metric-value">{{ stageCount('before', stage.key) }} → {{ stageCount('after', stage.key) }}</span>
        </div>
        <div class="metric-row">
          <span class="metric-label">GitLab</span>
          <span class="metric-value">{{ comparison.before.gitlab_count }} → {{ comparison.after.gitlab_count }}</span>
        </div>
      </div>

      <div class="section">
        <h3 class="section-title">Проверка правок цикла {{ comparison.baseline_cycle_number }}</h3>
        <p v-if="!comparison.passport_effects.length" class="empty-note">В паспорте базового цикла нет правок.</p>
        <div v-else class="effects">
          <AppItemCard
            v-for="row in comparison.passport_effects"
            :key="row.entry.id"
            compact
            nested
            class="effect-card"
            :data-effect-status="row.status"
          >
            <template #title>
              <span>{{ row.entry.summary || row.entry.target_ref }}</span>
              <AppBadge :tone="effectTone(row.status)" dot>{{ effectLabel(row.status) }}</AppBadge>
            </template>
            <div class="effect-meta">
              <span class="effect-kind">{{ entryKindLabel(row.entry.target_kind) }} · {{ row.entry.target_ref }}</span>
              <span>{{ formatPercent(row.before_rate) }} → {{ formatPercent(row.after_rate) }} задач с категорией ({{ row.before_count }} → {{ row.after_count }})</span>
            </div>
            <div v-if="row.entry.target_categories.length" class="chips">
              <AppBadge v-for="category in row.entry.target_categories" :key="category">{{ category }}</AppBadge>
            </div>
          </AppItemCard>
        </div>
      </div>

      <div class="section">
        <h3 class="section-title">Регрессии</h3>
        <p v-if="!comparison.regressions.length" class="empty-note">Регрессий не обнаружено.</p>
        <div v-else class="effects" data-feedback-regressions>
          <AppItemCard
            v-for="row in comparison.regressions"
            :key="row.category"
            compact
            nested
            accent="danger"
            class="effect-card"
            :data-regression-category="row.category"
          >
            <template #title>
              <span>{{ row.category }}</span>
            </template>
            <div class="effect-meta">
              <span>{{ formatNumber(row.before_per_task) }} → {{ formatNumber(row.after_per_task) }} на задачу</span>
              <span>{{ row.before_count }} → {{ row.after_count }} замечаний</span>
            </div>
          </AppItemCard>
        </div>
      </div>
    </template>

    <div class="section">
      <h3 class="section-title">Внешние рекомендации</h3>
      <p v-if="!recommendations.length" class="empty-note">Внешних рекомендаций пока нет.</p>
      <div v-else class="effects" data-feedback-recommendations>
        <AppItemCard v-for="rec in recommendations" :key="rec.id" compact nested class="effect-card">
          <template #title>
            <span>{{ rec.title }}</span>
            <AppBadge>{{ recommendationKindLabel(rec.kind) }}</AppBadge>
          </template>
          <div class="recommendation-detail">{{ rec.detail }}</div>
          <div v-if="rec.categories.length" class="chips">
            <AppBadge v-for="category in rec.categories" :key="category">{{ category }}</AppBadge>
          </div>
        </AppItemCard>
      </div>
    </div>

    <div class="section">
      <h3 class="section-title">История циклов</h3>
      <p v-if="!pastCycles.length" class="empty-note">Закрытых циклов пока нет.</p>
      <div v-else class="effects" data-feedback-history>
        <AppItemCard
          v-for="cycle in pastCycles"
          :key="cycle.id"
          compact
          nested
          class="effect-card"
          :data-cycle-number="cycle.cycle_number"
        >
          <template #title>
            <span>Цикл {{ cycle.cycle_number }}</span>
            <AppBadge>Закрыт</AppBadge>
          </template>
          <div class="effect-meta">
            <span>{{ formatDate(cycle.started_at) }} → {{ formatDate(cycle.closed_at) }}</span>
            <span v-if="cycle.summary">Задач: {{ cycle.summary.tasks_count }} · замечаний: {{ cycle.summary.remarks_total }} · на задачу: {{ formatNumber(cycle.summary.remarks_per_task) }}</span>
            <span v-else>Итог не рассчитан</span>
          </div>
        </AppItemCard>
      </div>
    </div>
  </section>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import type {
  CyclePassportEntry,
  CycleRecommendation,
  FeedbackComparison,
  FeedbackDashboard,
  FeedbackEffectStatus,
  FeedbackStage,
} from '@contracts'
import AppBadge from '@shared/ui/AppBadge.vue'
import AppItemCard from '@shared/ui/AppItemCard.vue'
import AppSegmented from '@shared/ui/AppSegmented.vue'

const props = defineProps<{ dashboard: FeedbackDashboard }>()
defineEmits<{ 'select-baseline': [cycleId: string] }>()

const STAGES: { key: FeedbackStage; label: string }[] = [
  { key: 'architecture', label: 'Архитектура' },
  { key: 'planning', label: 'Планирование' },
  { key: 'implementation', label: 'Реализация' },
  { key: 'review', label: 'Ревью' },
  { key: 'qa', label: 'QA' },
]

const comparison = computed<FeedbackComparison | null>(() => props.dashboard.comparison)
const comparable = computed(() => props.dashboard.comparable_cycles.slice(0, 2))
const baselineOptions = computed(() => comparable.value.map(cycle => ({
  value: cycle.id,
  label: `Цикл ${cycle.cycle_number}`,
})))
const selectedBaselineId = computed(() => comparison.value?.baseline_cycle_id ?? comparable.value[0]?.id ?? '')
const recommendations = computed<CycleRecommendation[]>(() => props.dashboard.active_cycle.recommendations ?? [])
const pastCycles = computed(() => props.dashboard.history
  .filter(cycle => cycle.status === 'closed')
  .sort((a, b) => b.cycle_number - a.cycle_number))

function stageCount(side: 'before' | 'after', stage: FeedbackStage): number {
  return comparison.value?.[side].by_stage[stage] ?? 0
}

const EFFECT_LABEL: Record<FeedbackEffectStatus, string> = {
  improved: 'Улучшилось',
  low_data: 'Мало данных',
  no_effect: 'Без эффекта',
  regression: 'Регрессия',
}
function effectLabel(status: FeedbackEffectStatus): string { return EFFECT_LABEL[status] ?? status }
function effectTone(status: FeedbackEffectStatus): string {
  return ({ improved: 'done', low_data: 'warning', no_effect: 'warning', regression: 'danger' } as Record<FeedbackEffectStatus, string>)[status] ?? 'neutral'
}

const ENTRY_KIND_LABEL: Record<CyclePassportEntry['target_kind'], string> = {
  instruction: 'Инструкция',
  skill: 'Скилл',
  external: 'Внешняя правка',
}
function entryKindLabel(kind: CyclePassportEntry['target_kind']): string { return ENTRY_KIND_LABEL[kind] ?? kind }

const RECOMMENDATION_KIND_LABEL: Record<CycleRecommendation['kind'], string> = {
  linter: 'Линтер',
  ci: 'CI',
  process: 'Процесс',
  tooling: 'Инструменты',
}
function recommendationKindLabel(kind: CycleRecommendation['kind']): string { return RECOMMENDATION_KIND_LABEL[kind] ?? kind }

function formatNumber(value: number): string {
  return Number.isFinite(value) ? value.toFixed(2) : '—'
}
function formatPercent(value: number): string {
  return Number.isFinite(value) ? `${Math.round(value * 100)}%` : '—'
}
function modelList(models: string[]): string {
  return models.length ? models.join(', ') : 'не указана'
}
function formatDate(value: string | null): string {
  if (!value) return '—'
  const date = new Date(value)
  if (Number.isNaN(date.getTime())) return value
  return date.toLocaleString('ru-RU', { day: '2-digit', month: '2-digit', year: 'numeric', hour: '2-digit', minute: '2-digit' })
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
.head-text { display: flex; flex-direction: column; gap: 2px; min-width: 0; }
.panel-title { font-size: var(--fs-lg); font-weight: var(--fw-semibold); }
.panel-subtitle { font-size: var(--fs-sm); color: var(--text-muted); }
.banner { padding: var(--sp-2) var(--sp-3); border-radius: var(--radius-sm); font-size: var(--fs-sm); line-height: 1.45; }
.banner.warning { background: var(--warning-soft); color: var(--warning-text); border: 1px solid var(--warning-outline-soft); }
.metrics { display: flex; flex-direction: column; gap: 6px; padding: var(--sp-3); background: var(--bg); border: 1px solid var(--border); border-radius: var(--radius-sm); }
.metric-row { display: flex; align-items: baseline; gap: var(--sp-3); flex-wrap: wrap; font-size: var(--fs-sm); }
.metric-label { flex: 0 0 170px; color: var(--text-muted); }
.metric-value { font-weight: var(--fw-semibold); font-family: var(--font-mono); white-space: nowrap; }
.metric-detail { font-size: var(--fs-xs); color: var(--text-faint); }
.section { display: flex; flex-direction: column; gap: var(--sp-2); }
.section-title { font-size: var(--fs-sm); font-weight: var(--fw-semibold); color: var(--text-muted); }
.empty-note { font-size: var(--fs-sm); color: var(--text-faint); }
.effects { display: flex; flex-direction: column; gap: var(--sp-2); }
.effect-card { min-width: 0; }
.effect-meta { display: flex; flex-wrap: wrap; gap: var(--sp-3); font-size: var(--fs-xs); color: var(--text-muted); }
.effect-kind { color: var(--text); }
.chips { display: flex; flex-wrap: wrap; gap: 4px; }
.recommendation-detail { font-size: var(--fs-sm); line-height: 1.45; color: var(--text-muted); white-space: pre-wrap; overflow-wrap: anywhere; }
</style>
