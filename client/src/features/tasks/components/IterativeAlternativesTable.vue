<template>
  <section v-if="resolvedRun" class="iterative-alternatives" data-iterative-alternatives>
    <div v-if="error" class="alt-error" role="alert" data-alternatives-error>{{ error }}</div>

    <section class="alt-card" data-final-summary>
      <h3 class="alt-title">Итоговая сводка</h3>
      <MessageMarkdown v-if="finalSummary" class="alt-markdown" :text="finalSummary" :smooth="false" />
      <p v-else class="alt-muted">Итоговая сводка ещё не сформирована.</p>

      <div v-if="hasActiveMetrics" class="effect-table" data-effect-comparison>
        <div class="effect-row effect-head">
          <span>Метрика</span>
          <span>До</span>
          <span />
          <span>После</span>
          <span />
        </div>
        <div v-for="row in effectRows" :key="row.name" class="effect-row" :data-effect-metric="row.name">
          <span class="effect-name">{{ row.label ? row.label + ' · ' : '' }}{{ row.name }}</span>
          <code data-effect-before>{{ formatMetric(row.before) }}</code>
          <span class="effect-arrow" aria-hidden="true">→</span>
          <code :class="{ improved: row.tone === 'improved', worse: row.tone === 'worse' }" data-effect-after>{{ formatMetric(row.after) }}</code>
          <span v-if="row.delta" class="effect-delta" :class="row.tone">{{ row.delta }}</span>
        </div>
      </div>
      <p v-else class="alt-muted" data-effect-empty>Замер активного чекпоинта отсутствует: метрики ещё не собраны.</p>

      <div v-if="tradeOffs.length" class="alt-tradeoffs" data-final-tradeoffs>
        <span class="alt-label">Компромиссы и риски</span>
        <ul class="tradeoffs-list">
          <li v-for="(item, index) in tradeOffs" :key="index">{{ item }}</li>
        </ul>
      </div>
    </section>

    <section class="alt-card" data-final-review>
      <h3 class="alt-title">Заключение финального ревьюера</h3>
      <MessageMarkdown v-if="resolvedRun.finalReviewSummary" class="alt-markdown" :text="resolvedRun.finalReviewSummary" :smooth="false" />
      <p v-else class="alt-muted">Заключение финального ревьюера ещё не готово.</p>
      <div v-if="reviewSessionId" class="alt-review-chat">
        <AppButton
          size="sm"
          variant="link"
          :data-final-review-chat="reviewSessionId"
          title="Открыть чат финального ревьюера"
          @click="openReviewChat"
        >Чат финального ревьюера</AppButton>
      </div>
    </section>

    <section class="alt-card" data-alternatives-table>
      <h3 class="alt-title">Альтернативы</h3>
      <p v-if="!alternatives.length" class="alt-muted">Жизнеспособных альтернатив нет.</p>
      <div v-else class="alt-table-wrap">
        <table class="alt-table">
          <thead>
            <tr>
              <th>Идея</th>
              <th>Эффект</th>
              <th>Плюсы</th>
              <th>Минусы / риски</th>
              <th>Почему не выбрана</th>
              <th>Действия</th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="iteration in alternatives" :key="iteration.id" :data-alternative-id="iteration.id">
              <td data-col="focus">
                <span class="alt-number">#{{ iteration.number }}</span>
                <span class="alt-focus">{{ iteration.focus || 'Без фокуса' }}</span>
                <span v-if="iteration.lens" class="alt-lens">линза: {{ iteration.lens }}</span>
              </td>
              <td data-col="effect">{{ effectText(iteration) }}</td>
              <td data-col="pros">{{ iteration.pros || '—' }}</td>
              <td data-col="cons">{{ consText(iteration) }}</td>
              <td data-col="reason">{{ iteration.decisionReason || '—' }}</td>
              <td class="alt-actions">
                <AppButton
                  size="xs"
                  variant="subtle"
                  :disabled="diffLoadingId === iteration.id"
                  title="Посмотреть diff итерации"
                  @click="openDiff(iteration)"
                >{{ diffLoadingId === iteration.id ? 'Загрузка…' : 'Посмотреть diff' }}</AppButton>
                <AppButton
                  size="xs"
                  variant="subtle"
                  :disabled="switchingId === iteration.id"
                  title="Переключить рабочую ветку на этот вариант"
                  @click="switchTo(iteration)"
                >{{ switchingId === iteration.id ? 'Переключение…' : 'Переключиться на этот вариант' }}</AppButton>
              </td>
            </tr>
          </tbody>
        </table>
      </div>
    </section>

    <details class="alt-card alt-dead-ends" data-dead-ends>
      <summary>Тупики ({{ reverted.length }})</summary>
      <p v-if="!reverted.length" class="alt-muted">Тупиков не было.</p>
      <ul v-else class="dead-list">
        <li v-for="iteration in reverted" :key="iteration.id" :data-dead-end-id="iteration.id">
          <span class="alt-number">#{{ iteration.number }}</span>
          <span class="alt-focus">{{ iteration.focus || 'Без фокуса' }}</span>
          <span v-if="iteration.decisionReason" class="alt-muted"> — {{ iteration.decisionReason }}</span>
        </li>
      </ul>
    </details>

    <AppModal v-model="diffOpen" :title="diffTitle" size="large">
      <div v-if="diffError" class="alt-error" role="alert">{{ diffError }}</div>
      <div v-if="!diffEntries.length && !diffError" class="alt-muted">Изменений нет.</div>
      <div v-for="entry in diffEntries" :key="entry.file.path" class="diff-file" :data-diff-file="entry.file.path">
        <div class="diff-file-head">
          <code class="diff-path">{{ entry.file.path }}</code>
          <span class="diff-stats">+{{ entry.file.additions }} −{{ entry.file.deletions }}</span>
        </div>
        <div v-if="entry.hunks.length" class="diff-view">
          <CodeView v-model:mode="diffMode" :file="entry.viewer" :hunks="entry.hunks" />
        </div>
        <pre v-else class="diff-patch">{{ entry.file.patch }}</pre>
      </div>
      <template #actions>
        <AppButton size="sm" @click="diffOpen = false">Закрыть</AppButton>
      </template>
    </AppModal>

    <AppModal v-model="chatOpen" :title="chatTitle" size="large">
      <div v-if="reviewSessionId" class="alt-chat-body">
        <ChatView :key="reviewSessionId" :session-id="reviewSessionId" />
      </div>
      <template #actions>
        <AppButton size="sm" @click="chatOpen = false">Закрыть</AppButton>
      </template>
    </AppModal>
  </section>
</template>

<script setup lang="ts">
import { computed, ref } from 'vue'
import type { IterativeCheckResult, IterativeIteration, IterativeRun, Task } from '@contracts'
import { MessageMarkdown } from '@shared/markdown'
import AppButton from '@shared/ui/AppButton.vue'
import AppModal from '@shared/ui/AppModal.vue'
import { CodeView, parseUnifiedDiff, type DiffHunk, type ViewerFile } from '@shared/code-viewer'
import { ChatView } from '@features/agent-chat'
import { useAppStore } from '@core/stores/app'
import { useIterativeStore, type AlternativeDiffFile } from '../stores/iterative'

const props = withDefaults(defineProps<{
  task?: Pick<Task, 'id' | 'project_id'> | null
  taskId?: string
  projectId?: string
  run?: IterativeRun | null
}>(), { task: null, taskId: '', projectId: '', run: null })

const emit = defineEmits<{ 'open-chat': [sessionId: string] }>()
const store = useIterativeStore()
const appStore = useAppStore()

const baseTaskId = computed(() => props.task?.id || props.taskId || props.run?.taskId || '')
const storeRun = computed(() => baseTaskId.value ? store.runFor(baseTaskId.value) : null)
const resolvedRun = computed<IterativeRun | null>(() => {
  const local = props.run
  const stored = storeRun.value
  if (!local) return stored ?? null
  if (!stored) return local
  return (stored.updatedAt ?? '') >= (local.updatedAt ?? '') ? stored : local
})
const resolvedTaskId = computed(() => baseTaskId.value || resolvedRun.value?.taskId || '')
const resolvedProjectId = computed(() => props.task?.project_id || props.projectId || resolvedRun.value?.projectId || '')

const error = computed(() => resolvedTaskId.value ? store.errorFor(resolvedTaskId.value) : '')
const finalSummary = computed(() => (resolvedRun.value?.finalSummary ?? '').trim())
const reviewSessionId = computed(() => resolvedRun.value?.finalReviewSessionId ?? '')

const iterations = computed(() => [...(resolvedRun.value?.iterations ?? [])].sort((a, b) => a.number - b.number))
const alternatives = computed(() => iterations.value.filter(iteration => iteration.status === 'alternative'))
const reverted = computed(() => iterations.value.filter(iteration => iteration.status === 'reverted'))

const tradeOffs = computed(() => [...new Set(iterations.value
  .filter(iteration => iteration.status === 'accepted')
  .map(iteration => (iteration.tradeOffs ?? '').trim())
  .filter(Boolean))])

interface EffectRow {
  name: string
  label?: string
  before?: number
  after?: number
  tone: 'improved' | 'worse' | 'same' | ''
  delta: string
}

function collectMetrics(checks: readonly IterativeCheckResult[] | undefined): {
  values: Map<string, number>
  labels: Map<string, string>
  directions: Map<string, 'higher_is_better' | 'lower_is_better'>
} {
  const values = new Map<string, number>()
  const labels = new Map<string, string>()
  const directions = new Map<string, 'higher_is_better' | 'lower_is_better'>()
  for (const check of checks ?? []) {
    if (check.metricDirection) {
      for (const name of Object.keys(check.metrics ?? {})) directions.set(name, check.metricDirection)
    }
    for (const [name, value] of Object.entries(check.metrics ?? {})) {
      if (typeof value !== 'number' || !Number.isFinite(value)) continue
      values.set(name, value)
      if (check.label) labels.set(name, check.label)
    }
  }
  return { values, labels, directions }
}

const activeCheckpoint = computed<IterativeIteration | null>(() => {
  const current = resolvedRun.value
  if (!current) return null
  const accepted = [...(current.iterations ?? [])]
    .filter(iteration => iteration.status === 'accepted')
    .sort((a, b) => b.number - a.number)
  const activeSha = current.activeCheckpointSha ?? null
  if (activeSha) {
    return accepted.find(iteration => iteration.resultSha === activeSha) ?? null
  }
  return accepted[0] ?? null
})
const activeChecks = computed(() => activeCheckpoint.value?.checks ?? [])
const activeAfter = computed(() => collectMetrics(activeChecks.value))
const hasActiveMetrics = computed(() => activeAfter.value.values.size > 0)

const effectRows = computed<EffectRow[]>(() => {
  const current = resolvedRun.value
  if (!current) return []
  const baseline = collectMetrics(current.baselineChecks)
  const after = activeAfter.value
  const names = [...new Set([...baseline.values.keys(), ...after.values.keys()])]
  return names.map(name => {
    const before = baseline.values.get(name)
    const value = after.values.get(name)
    const direction = after.directions.get(name) ?? baseline.directions.get(name) ?? 'higher_is_better'
    let tone: EffectRow['tone'] = ''
    let delta = ''
    if (before !== undefined && value !== undefined) {
      if (value === before) tone = 'same'
      else {
        const better = direction === 'lower_is_better' ? value < before : value > before
        tone = better ? 'improved' : 'worse'
        const diff = value - before
        const sign = diff > 0 ? '+' : ''
        const pct = before !== 0 ? ` (${sign}${Math.round((diff / Math.abs(before)) * 1000) / 10}%)` : ''
        delta = `${sign}${Math.round(diff * 1000) / 1000}${pct}`
      }
    }
    const label = after.labels.get(name) ?? baseline.labels.get(name)
    return { name, ...(label ? { label } : {}), ...(before !== undefined ? { before } : {}), ...(value !== undefined ? { after: value } : {}), tone, delta }
  })
})

function formatMetric(value: number | undefined): string {
  if (value === undefined) return '—'
  return Number.isInteger(value) ? String(value) : String(Math.round(value * 1000) / 1000)
}

function effectText(iteration: IterativeIteration): string {
  const parts: string[] = []
  if (iteration.effectSummary) parts.push(iteration.effectSummary)
  for (const check of iteration.checks ?? []) {
    for (const [name, value] of Object.entries(check.metrics ?? {})) {
      if (typeof value === 'number' && Number.isFinite(value)) parts.push(`${name}=${formatMetric(value)}`)
    }
  }
  return parts.length ? parts.join(' · ') : '—'
}

function consText(iteration: IterativeIteration): string {
  const parts = [iteration.cons, iteration.tradeOffs].map(value => (value ?? '').trim()).filter(Boolean)
  return parts.length ? [...new Set(parts)].join(' · ') : '—'
}

const chatOpen = ref(false)
const chatTitle = computed(() => 'Чат финального ревьюера')
function openReviewChat() {
  if (!reviewSessionId.value) return
  chatOpen.value = true
  emit('open-chat', reviewSessionId.value)
}

const switchingId = ref<string | null>(null)
async function switchTo(iteration: IterativeIteration) {
  const pid = resolvedProjectId.value, tid = resolvedTaskId.value
  if (!pid || !tid || switchingId.value) return
  const confirmed = typeof appStore.confirm === 'function'
    ? await appStore.confirm(`Переключиться на вариант «${iteration.focus || '#' + iteration.number}»? Текущий вариант будет сохранён как альтернатива.`, { confirmLabel: 'Переключиться', danger: false })
    : true
  if (!confirmed) return
  switchingId.value = iteration.id
  try {
    const updated = await store.switchAlternative(pid, tid, iteration.id)
    if (updated) appStore.toast?.('Ветка переключена на выбранную альтернативу', 'success')
  } finally {
    switchingId.value = null
  }
}

const diffOpen = ref(false)
const diffIteration = ref<IterativeIteration | null>(null)
const diffFiles = ref<AlternativeDiffFile[]>([])
const diffLoadingId = ref<string | null>(null)
const diffError = ref('')
const diffMode = ref<'diff' | 'file'>('diff')
const diffTitle = computed(() => diffIteration.value ? `Diff альтернативы #${diffIteration.value.number}` : 'Diff альтернативы')

interface DiffEntry {
  file: AlternativeDiffFile
  hunks: DiffHunk[]
  viewer: ViewerFile
}
const diffEntries = computed<DiffEntry[]>(() => diffFiles.value.map(file => {
  const hunks = parseUnifiedDiff(file.patch ?? '')
  const content = contentFromHunks(hunks)
  return {
    file,
    hunks,
    viewer: { path: file.path, kind: 'text', size: content.length, content },
  }
}))

function contentFromHunks(hunks: DiffHunk[]): string {
  const lines: string[] = []
  for (const hunk of hunks) {
    while (lines.length < Math.max(0, hunk.newStart - 1)) lines.push('')
    for (const line of hunk.lines) {
      if (line.type === '+' || line.type === ' ') lines.push(line.text)
    }
  }
  return lines.join('\n')
}

async function openDiff(iteration: IterativeIteration) {
  const pid = resolvedProjectId.value, tid = resolvedTaskId.value
  if (!pid || !tid || diffLoadingId.value) return
  diffLoadingId.value = iteration.id
  diffError.value = ''
  try {
    const files = await store.loadAlternativeDiff(pid, tid, iteration.id)
    if (files === null) {
      diffError.value = store.errorFor(tid) || 'Не удалось загрузить diff'
      diffIteration.value = iteration
      diffFiles.value = []
      diffOpen.value = true
      return
    }
    diffIteration.value = iteration
    diffFiles.value = files
    diffMode.value = 'diff'
    diffOpen.value = true
  } finally {
    diffLoadingId.value = null
  }
}
</script>

<style scoped>
.iterative-alternatives { display: flex; flex-direction: column; gap: var(--sp-3); min-width: 0; }
.alt-card { display: flex; flex-direction: column; gap: var(--sp-2); padding: var(--sp-3); border: 1px solid var(--border); border-radius: var(--radius); background: var(--bg); min-width: 0; }
.alt-title { margin: 0; font-size: var(--fs-sm); font-weight: var(--fw-semibold); color: var(--text); }
.alt-markdown { min-width: 0; }
.alt-muted { margin: 0; font-size: var(--fs-sm); color: var(--text-muted); }
.alt-label { font-size: var(--fs-xs); font-weight: var(--fw-semibold); color: var(--text-muted); text-transform: uppercase; letter-spacing: 0.5px; }
.alt-error { padding: var(--sp-2) var(--sp-3); border: 1px solid var(--danger); border-radius: var(--radius-sm); background: var(--danger-soft); color: var(--danger-hover); font-size: var(--fs-sm); }
.effect-table { display: flex; flex-direction: column; gap: 4px; }
.effect-row { display: grid; grid-template-columns: minmax(120px, 1fr) auto 18px auto minmax(52px, auto); align-items: center; gap: var(--sp-2); font-size: var(--fs-sm); }
.effect-head { font-size: var(--fs-xs); color: var(--text-muted); text-transform: uppercase; letter-spacing: 0.4px; }
.effect-name { color: var(--text-muted); overflow-wrap: anywhere; }
.effect-row code { font-family: var(--font-mono); font-size: var(--fs-sm); color: var(--text); }
.effect-row code.improved { color: var(--accent-hover); }
.effect-row code.worse { color: var(--danger-hover); }
.effect-arrow { color: var(--text-faint); text-align: center; }
.effect-delta { font-family: var(--font-mono); font-size: var(--fs-xs); color: var(--text-muted); }
.effect-delta.improved { color: var(--accent-hover); }
.effect-delta.worse { color: var(--danger-hover); }
.alt-tradeoffs { display: flex; flex-direction: column; gap: 4px; }
.tradeoffs-list, .dead-list { margin: 0; padding-left: 18px; display: flex; flex-direction: column; gap: 4px; font-size: var(--fs-sm); color: var(--text); }
.alt-review-chat { display: flex; }
.alt-table-wrap { overflow-x: auto; }
.alt-table { width: 100%; border-collapse: collapse; font-size: var(--fs-sm); }
.alt-table th, .alt-table td { padding: 6px 8px; border: 1px solid var(--border); text-align: left; vertical-align: top; overflow-wrap: anywhere; }
.alt-table th { background: var(--bg2); color: var(--text-muted); font-weight: var(--fw-semibold); white-space: nowrap; }
.alt-number { font-family: var(--font-mono); font-size: var(--fs-xs); color: var(--text-muted); margin-right: 6px; }
.alt-focus { color: var(--text); }
.alt-lens { display: block; margin-top: 2px; font-size: var(--fs-xs); color: var(--text-faint); }
.alt-actions { display: flex; flex-wrap: wrap; gap: 4px; }
.alt-dead-ends summary { cursor: pointer; font-size: var(--fs-sm); font-weight: var(--fw-semibold); color: var(--text); }
.diff-file { display: flex; flex-direction: column; gap: var(--sp-2); }
.diff-file-head { display: flex; align-items: center; flex-wrap: wrap; gap: var(--sp-2); }
.diff-path { font-family: var(--font-mono); font-size: var(--fs-sm); color: var(--text); }
.diff-stats { font-family: var(--font-mono); font-size: var(--fs-xs); color: var(--text-muted); }
.diff-view { border: 1px solid var(--border); border-radius: var(--radius-sm); overflow: hidden; }
.diff-patch { margin: 0; padding: var(--sp-2); overflow-x: auto; font-family: var(--font-mono); font-size: var(--fs-xs); line-height: var(--lh-normal); color: var(--text-muted); background: var(--bg); border: 1px solid var(--border); border-radius: var(--radius-sm); }
.alt-chat-body { display: flex; flex-direction: column; min-height: 420px; max-height: 65vh; overflow: hidden; }
</style>
