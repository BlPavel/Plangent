<template>
  <section class="iterative-report" data-iterative-report>
    <template v-if="resolvedRun">
      <header class="report-head">
        <div class="report-heading">
          <span class="report-label">Отчёт по задаче</span>
          <AppBadge v-if="closed" tone="neutral" data-report-closed>Задача закрыта</AppBadge>
          <span v-if="resolvedRun.goal" class="report-goal" :title="resolvedRun.goal">{{ goalPreview }}</span>
        </div>
        <div class="report-actions">
          <AppSegmented :model-value="targetKind" :options="targetKindOptions" label="Тип задачи" @update:model-value="targetKind = $event as TargetKind" />
          <AppButton size="sm" variant="primary" :disabled="creating || !selectedIds.length" @click="createTask">Создать задачу из выбранного</AppButton>
          <AppButton size="sm" :disabled="exporting" @click="copyMarkdown">Копировать Markdown</AppButton>
        </div>
      </header>

      <div v-if="error" class="report-banner danger" role="alert" data-report-error>{{ error }}</div>

      <div class="report-scroll">
        <section class="report-card" data-report-summary>
          <h3 class="report-title">Общее резюме</h3>
          <MessageMarkdown v-if="summary" class="report-markdown" :text="summary" :smooth="false" />
          <p v-else class="report-muted">Итоговое резюме ещё не сформировано.</p>
        </section>

        <section class="report-card" data-report-findings>
          <div class="findings-head">
            <h3 class="report-title">Находки <span class="report-count">{{ findings.length }}</span></h3>
            <span class="report-muted">Отмечено: {{ selectedIds.length }}</span>
          </div>
          <p v-if="!findings.length" class="report-muted">Находок нет.</p>
          <div v-else class="finding-list">
            <article
              v-for="finding in findings"
              :key="finding.id"
              class="finding-card"
              :data-finding-id="finding.id"
              :data-finding-status="finding.status"
            >
              <div class="finding-check">
                <AppCheckbox
                  :model-value="selectedIds.includes(finding.id)"
                  :disabled="finding.status === 'dismissed'"
                  :aria-label="'Выбрать находку: ' + finding.title"
                  :data-finding-check="finding.id"
                  @update:model-value="toggleFinding(finding.id, $event)"
                />
              </div>
              <div class="finding-body">
                <div class="finding-head">
                  <span class="finding-title">{{ finding.title }}</span>
                  <AppBadge :tone="severityTone(finding.severity)" :data-finding-severity="finding.severity">{{ finding.severity }}</AppBadge>
                  <AppBadge v-if="finding.category" tone="neutral" data-finding-category>{{ finding.category }}</AppBadge>
                  <AppBadge :tone="findingStatusTone(finding.status)" data-finding-status-badge>{{ findingStatusLabel(finding.status) }}</AppBadge>
                </div>
                <div v-if="finding.linkedTaskIds?.length" class="finding-linked">
                  <AppBadge v-for="linkedId in finding.linkedTaskIds" :key="linkedId" tone="info" :data-linked-task-id="linkedId">Задача {{ linkedId }}</AppBadge>
                </div>
                <div v-if="finding.locations?.length" class="finding-locations">
                  <a
                    v-for="(location, index) in finding.locations"
                    :key="index"
                    class="location-link"
                    :href="locationHref(location)"
                    :title="'Открыть ' + formatLocation(location)"
                    :data-location-file="location.file"
                    :data-location-line="location.startLine ?? ''"
                    @click.prevent="emit('open-location', location)"
                  >{{ formatLocation(location) }}</a>
                </div>
                <p v-if="finding.description" class="finding-desc">{{ finding.description }}</p>
                <p v-if="finding.recommendation" class="finding-rec"><span class="finding-rec-label">Рекомендация:</span> {{ finding.recommendation }}</p>
              </div>
            </article>
          </div>
        </section>

        <details class="report-card report-checked" data-checked-areas>
          <summary>Проверено — проблем не найдено ({{ checkedAreas.length }})</summary>
          <p v-if="!checkedAreas.length" class="report-muted">Проверенные зоны не зафиксированы.</p>
          <ul v-else class="checked-list">
            <li v-for="area in checkedAreas" :key="area.id" :data-checked-area="area.id">
              <span class="checked-area">{{ area.area }}</span>
              <span v-if="area.note" class="report-muted"> — {{ area.note }}</span>
            </li>
          </ul>
        </details>

        <section class="report-card report-export" data-report-export>
          <label class="export-path">
            <span class="export-label">Путь для сохранения .md</span>
            <AppInput
              v-model="savePath"
              aria-label="Путь для сохранения .md"
              placeholder="docs/report.md"
              :disabled="exporting"
            />
          </label>
          <AppButton size="sm" :disabled="exporting" @click="saveMarkdown">Сохранить в .md</AppButton>
          <span v-if="savedPath" class="export-status" data-export-saved>Сохранено: {{ savedPath }}</span>
          <span v-if="createdTaskId" class="export-status" data-created-task>Создана задача: {{ createdTaskId }}</span>
        </section>
      </div>
    </template>

    <template v-else>
      <p v-if="loading" class="report-muted report-empty" data-report-loading>Загрузка отчёта…</p>
      <p v-else class="report-muted report-empty" data-report-empty>Отчёт ещё не сформирован.</p>
    </template>
  </section>
</template>

<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import type { FindingSeverity, IterativeCheckedArea, IterativeFinding, IterativeFindingLocation, IterativeRun, Task } from '@contracts'
import { MessageMarkdown } from '@shared/markdown'
import { AppSegmented } from '@shared/ui'
import AppBadge from '@shared/ui/AppBadge.vue'
import AppButton from '@shared/ui/AppButton.vue'
import AppCheckbox from '@shared/ui/AppCheckbox.vue'
import AppInput from '@shared/ui/AppInput.vue'
import { platform } from '@core/platform'
import { useAppStore } from '@core/stores/app'
import { useIterativeStore } from '../stores/iterative'

type TargetKind = 'task' | 'errand' | 'iterative'

const props = withDefaults(defineProps<{
  task?: (Pick<Task, 'id' | 'project_id'> & Partial<Pick<Task, 'key' | 'title' | 'status' | 'closed_at'>>) | null
  taskId?: string
  projectId?: string
  run?: IterativeRun | null
}>(), { task: null, taskId: '', projectId: '', run: null })

const emit = defineEmits<{ 'open-location': [location: IterativeFindingLocation] }>()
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
const loading = computed(() => !!resolvedTaskId.value && store.isLoading(resolvedTaskId.value))
const localError = ref('')
const error = computed(() => localError.value || (resolvedTaskId.value ? store.errorFor(resolvedTaskId.value) : ''))
const closed = computed(() => !!props.task?.closed_at || props.task?.status === 'done')

const summary = computed(() => (resolvedRun.value?.finalSummary ?? '').trim())
const findings = computed<IterativeFinding[]>(() => [...(resolvedRun.value?.findings ?? [])])
const checkedAreas = computed<IterativeCheckedArea[]>(() => [...(resolvedRun.value?.checkedAreas ?? [])])
const goalPreview = computed(() => {
  const goal = resolvedRun.value?.goal ?? ''
  return goal.length > 140 ? `${goal.slice(0, 140)}…` : goal
})

const targetKindOptions: { value: TargetKind; label: string }[] = [
  { value: 'task', label: 'Задача с планом' },
  { value: 'errand', label: 'Поручение' },
  { value: 'iterative', label: 'Итеративная задача' },
]
const targetKind = ref<TargetKind>('task')
const selectedIds = ref<string[]>([])
const creating = ref(false)
const exporting = ref(false)
const savePath = ref('')
const savedPath = ref('')
const createdTaskId = ref('')

watch(findings, list => {
  const available = new Set(list.filter(finding => finding.status !== 'dismissed').map(finding => finding.id))
  if (selectedIds.value.some(id => !available.has(id))) {
    selectedIds.value = selectedIds.value.filter(id => available.has(id))
  }
})

function toggleFinding(id: string, checked: boolean) {
  if (checked) {
    if (!selectedIds.value.includes(id)) selectedIds.value = [...selectedIds.value, id]
  } else {
    selectedIds.value = selectedIds.value.filter(item => item !== id)
  }
}

const SEVERITY_TONES: Record<FindingSeverity, string> = {
  critical: 'danger',
  high: 'danger',
  medium: 'warning',
  low: 'info',
  info: 'neutral',
}
const FINDING_STATUS_LABELS: Record<IterativeFinding['status'], string> = {
  open: 'Открыта',
  converted: 'Преобразована',
  dismissed: 'Отклонена',
}
const FINDING_STATUS_TONES: Record<IterativeFinding['status'], string> = {
  open: 'open',
  converted: 'done',
  dismissed: 'neutral',
}
function severityTone(severity: FindingSeverity): string {
  return SEVERITY_TONES[severity] ?? 'neutral'
}
function findingStatusLabel(status: IterativeFinding['status']): string {
  return FINDING_STATUS_LABELS[status] ?? status
}
function findingStatusTone(status: IterativeFinding['status']): string {
  return FINDING_STATUS_TONES[status] ?? 'neutral'
}

function formatLocation(location: IterativeFindingLocation): string {
  if (!location?.file) return ''
  const start = location.startLine
  const end = location.endLine
  if (start !== undefined && end !== undefined && end > start) return `${location.file}:${start}-${end}`
  if (start !== undefined) return `${location.file}:${start}`
  if (end !== undefined) return `${location.file}:${end}`
  return location.file
}
function locationHref(location: IterativeFindingLocation): string {
  const query = new URLSearchParams({ project: resolvedProjectId.value, tab: 'code', file: location.file })
  if (location.startLine !== undefined) query.set('line', String(location.startLine))
  return `/?${query.toString()}`
}

function errorMessage(cause: unknown): string {
  return (cause instanceof Error ? cause.message : String(cause)).replace(/^Error:\s*/, '')
}

async function createTask() {
  const pid = resolvedProjectId.value, tid = resolvedTaskId.value
  const ids = [...selectedIds.value]
  if (!pid || !tid || !ids.length || creating.value) return
  creating.value = true
  localError.value = ''
  createdTaskId.value = ''
  try {
    const result = await store.createTaskFromFindings(pid, tid, { findingIds: ids, targetKind: targetKind.value })
    if (!result) {
      localError.value = store.errorFor(tid) || 'Не удалось создать задачу из выбранных находок'
      return
    }
    selectedIds.value = []
    createdTaskId.value = result.task?.id ?? ''
    if (typeof appStore.toast === 'function') appStore.toast('Задача создана', 'success')
  } catch (cause) {
    localError.value = errorMessage(cause)
  } finally {
    creating.value = false
  }
}

function exportBody(extra: { targetPath?: string } = {}) {
  return {
    ...(selectedIds.value.length ? { findingIds: [...selectedIds.value] } : {}),
    ...extra,
  }
}

async function writeClipboard(text: string) {
  try {
    if (platform && typeof platform.setClipboardText === 'function') {
      await platform.setClipboardText(text)
      return
    }
  } catch { /* fall back to the browser clipboard below */ }
  if (typeof navigator !== 'undefined' && navigator.clipboard?.writeText) await navigator.clipboard.writeText(text)
}

async function copyMarkdown() {
  const pid = resolvedProjectId.value, tid = resolvedTaskId.value
  if (!pid || !tid || exporting.value) return
  exporting.value = true
  localError.value = ''
  try {
    const result = await store.exportReport(pid, tid, exportBody())
    if (!result) {
      localError.value = store.errorFor(tid) || 'Не удалось получить Markdown отчёта'
      return
    }
    await writeClipboard(result.markdown)
    if (typeof appStore.toast === 'function') appStore.toast('Markdown скопирован', 'success')
  } catch (cause) {
    localError.value = errorMessage(cause)
  } finally {
    exporting.value = false
  }
}

async function saveMarkdown() {
  const pid = resolvedProjectId.value, tid = resolvedTaskId.value
  const targetPath = savePath.value.trim()
  if (!pid || !tid || exporting.value) return
  localError.value = ''
  if (!targetPath) {
    localError.value = 'Укажите путь для сохранения .md'
    return
  }
  exporting.value = true
  savedPath.value = ''
  try {
    const result = await store.exportReport(pid, tid, exportBody({ targetPath }))
    if (!result) {
      localError.value = store.errorFor(tid) || 'Не удалось сохранить отчёт'
      return
    }
    savedPath.value = result.savedPath || targetPath
    if (typeof appStore.toast === 'function') appStore.toast(`Отчёт сохранён: ${savedPath.value}`, 'success')
  } catch (cause) {
    localError.value = errorMessage(cause)
  } finally {
    exporting.value = false
  }
}
</script>

<style scoped>
.iterative-report { display: flex; flex-direction: column; height: 100%; min-height: 0; min-width: 0; overflow: hidden; }
.report-head { display: flex; align-items: center; flex-wrap: wrap; gap: var(--sp-3); padding: var(--sp-3) var(--sp-5); border-bottom: 1px solid var(--border); flex-shrink: 0; }
.report-heading { display: flex; align-items: center; flex-wrap: wrap; gap: var(--sp-2); flex: 1; min-width: 0; }
.report-label { font-size: var(--fs-xs); font-weight: var(--fw-semibold); color: var(--text-muted); text-transform: uppercase; letter-spacing: 0.5px; }
.report-goal { min-width: 0; max-width: 460px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: var(--fs-sm); color: var(--text-faint); }
.report-actions { display: flex; align-items: center; flex-wrap: wrap; gap: 6px; }
.report-banner { font-size: var(--fs-sm); line-height: 1.45; padding: 8px 12px; border-radius: var(--radius-sm); border: 1px solid var(--border); background: var(--bg2); color: var(--text-muted); }
.report-banner.danger { border-color: var(--danger); background: var(--danger-soft); color: var(--danger-hover); }
.report-scroll { flex: 1; min-height: 0; overflow-y: auto; padding: var(--sp-4) var(--sp-5); display: flex; flex-direction: column; gap: var(--sp-3); }
.report-card { display: flex; flex-direction: column; gap: var(--sp-2); padding: var(--sp-3); border: 1px solid var(--border); border-radius: var(--radius); background: var(--bg); min-width: 0; }
.report-title { margin: 0; font-size: var(--fs-sm); font-weight: var(--fw-semibold); color: var(--text); }
.report-count { font-weight: var(--fw-normal); color: var(--text-muted); }
.report-muted { margin: 0; font-size: var(--fs-sm); color: var(--text-muted); }
.report-empty { padding: 16px; }
.report-markdown { min-width: 0; }
.findings-head { display: flex; align-items: center; justify-content: space-between; gap: var(--sp-2); flex-wrap: wrap; }
.finding-list { display: flex; flex-direction: column; gap: var(--sp-2); }
.finding-card { display: flex; align-items: flex-start; gap: var(--sp-2); padding: var(--sp-3); border: 1px solid var(--border); border-radius: var(--radius-sm); background: var(--bg2); }
.finding-check { flex-shrink: 0; padding-top: 2px; }
.finding-body { display: flex; flex-direction: column; gap: 6px; min-width: 0; flex: 1; }
.finding-head { display: flex; align-items: center; flex-wrap: wrap; gap: var(--sp-2); }
.finding-title { font-size: var(--fs-md); font-weight: var(--fw-semibold); color: var(--text); overflow-wrap: anywhere; }
.finding-linked { display: flex; flex-wrap: wrap; gap: 4px; }
.finding-locations { display: flex; flex-wrap: wrap; gap: var(--sp-2); }
.location-link { font-family: var(--font-mono); font-size: var(--fs-xs); color: var(--blue-hover); text-decoration: none; overflow-wrap: anywhere; }
.location-link:hover { text-decoration: underline; }
.finding-desc { margin: 0; font-size: var(--fs-sm); color: var(--text); white-space: pre-wrap; overflow-wrap: anywhere; }
.finding-rec { margin: 0; font-size: var(--fs-sm); color: var(--text-muted); white-space: pre-wrap; overflow-wrap: anywhere; }
.finding-rec-label { font-weight: var(--fw-semibold); color: var(--text); }
.report-checked summary { cursor: pointer; font-size: var(--fs-sm); font-weight: var(--fw-semibold); color: var(--text); }
.checked-list { margin: 0; padding-left: 18px; display: flex; flex-direction: column; gap: 4px; font-size: var(--fs-sm); color: var(--text); }
.checked-area { font-weight: var(--fw-medium); }
.report-export { flex-direction: row; align-items: flex-end; flex-wrap: wrap; gap: var(--sp-2); }
.export-path { display: flex; flex-direction: column; gap: var(--sp-1); min-width: 220px; flex: 1; }
.export-label { font-size: var(--fs-sm); font-weight: var(--fw-medium); color: var(--text-muted); }
.export-status { font-size: var(--fs-xs); color: var(--text-muted); overflow-wrap: anywhere; }
</style>
