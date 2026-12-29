<template>
  <section class="iterative-panel" data-iterative-panel>
    <template v-if="run">
      <header class="iterative-head">
        <div class="iterative-heading">
          <span class="section-label">Итеративный цикл</span>
          <AppBadge dot :tone="statusTone" :pulse="status === 'running' || status === 'waiting_developer'">{{ statusLabel }}</AppBadge>
          <span class="iterative-progress" data-iterative-progress>{{ progressText }}</span>
          <span class="iterative-phase" data-iterative-phase>{{ phaseLabel }}</span>
          <span v-if="run.goal" class="iterative-goal" :title="run.goal">{{ goalPreview }}</span>
        </div>
        <div class="iterative-controls">
          <AppButton
            size="sm"
            :variant="orchestratorAttentionKind ? 'blue' : 'subtle'"
            :pressed="!!orchestratorAttentionKind"
            :disabled="orchestratorBusy"
            title="Чат оркестратора итеративного прогона"
            :data-orchestrator-chat="orchestratorSessionId"
            :data-orchestrator-attention="orchestratorAttentionKind || undefined"
            @click="openOrchestrator"
          >Оркестратор</AppButton>
          <AppBadge v-if="orchestratorAttentionKind === 'waiting_developer'" tone="warning">ждёт вас</AppBadge>
          <AppBadge v-else-if="orchestratorAttentionKind === 'paused_recon'" tone="warning">пауза после разведки</AppBadge>
          <template v-if="status === 'running'">
            <AppButton
              size="sm"
              :variant="run.pauseRequested ? 'blue' : 'ghost'"
              :pressed="run.pauseRequested"
              :disabled="acting || run.pauseRequested"
              :title="run.pauseRequested ? 'Текущая итерация завершится, затем прогон встанет на паузу' : 'Поставить прогон на паузу после текущей итерации'"
              @click="pauseRun"
            >Пауза</AppButton>
            <AppButton size="sm" variant="danger-ghost" :disabled="acting" title="Остановить прогон и перейти к результату" @click="stopRun">Стоп</AppButton>
          </template>
          <template v-else-if="status === 'paused'">
            <AppButton size="sm" variant="primary" :disabled="acting" title="Продолжить итеративный прогон" @click="resumeRun">Продолжить</AppButton>
            <AppButton size="sm" variant="danger-ghost" :disabled="acting" title="Остановить прогон и перейти к результату" @click="stopRun">Стоп</AppButton>
          </template>
          <template v-else-if="status === 'waiting_developer'">
            <AppButton size="sm" variant="danger-ghost" :disabled="acting" title="Остановить прогон и перейти к результату" @click="stopRun">Стоп</AppButton>
          </template>
          <template v-else-if="status === 'idle'">
            <AppButton size="sm" variant="primary" :disabled="acting" title="Запустить итеративный прогон" @click="startRun">Запустить</AppButton>
          </template>
        </div>
      </header>

      <template v-if="!activeSessionId">
        <div class="iterative-scroll">
          <div v-if="error" class="iterative-banner danger" role="alert">{{ error }}</div>
          <div v-if="diffError" class="iterative-banner danger" role="alert">{{ diffError }}</div>

          <div v-if="status === 'waiting_developer'" class="iterative-banner warn" data-iterative-waiting>
            Оркестратор ждёт вашего решения<span v-if="waiting?.message">: {{ waiting.message }}</span>. Ответьте в чате Оркестратора.
          </div>
          <div v-else-if="status === 'paused' && run.phase === 'paused_recon'" class="iterative-banner warn" data-iterative-paused-recon>
            Пауза после разведки: проверьте карту направлений и команды проверки в чате Оркестратора, затем нажмите «Продолжить».
          </div>
          <div v-else-if="status === 'paused'" class="iterative-banner warn">
            Прогон на паузе. Поправьте курс в чате Оркестратора и продолжите цикл.
          </div>
          <div v-else-if="status === 'running' && run.pauseRequested" class="iterative-banner subtle">
            Пауза будет применена после завершения текущей итерации.
          </div>
          <div v-else-if="status === 'stopped'" class="iterative-banner">
            {{ run.stopReason === 'user_stop' ? 'Прогон остановлен разработчиком.' : (run.stopReason || 'Прогон остановлен.') }}
          </div>
          <div v-else-if="status === 'failed'" class="iterative-banner danger" role="alert">
            {{ run.stopReason || 'Прогон завершился с ошибкой.' }}
          </div>
          <div v-else-if="status === 'finished'" class="iterative-banner subtle">
            {{ run.outputMode === 'report' ? 'Прогон завершён, отчёт готов.' : 'Прогон завершён.' }}
          </div>
          <div v-else-if="status === 'idle'" class="iterative-banner subtle">Прогон готов к запуску.</div>

          <IterativeSummaryPanel :run="run" />

          <div v-if="iterations.length" class="iterative-list" data-iterative-list>
            <IterativeIterationItem
              v-for="iteration in iterations"
              :key="iteration.id"
              :iteration="iteration"
              :direction="directionFor(iteration)"
              :selected="activeIterationId === iteration.id"
              :diff-loading="diffLoadingId === iteration.id"
              @select="openIteration"
              @open-diff="openDiff"
            />
          </div>
          <p v-else class="iterative-empty">Итераций пока нет. Оркестратор запустит первую после разведки.</p>
        </div>
      </template>

      <div v-else class="iterative-chat">
        <nav class="iterative-chat-nav" aria-label="Навигация чата">
          <AppButton size="sm" @click="closeChat">← К итерациям</AppButton>
          <span class="iterative-chat-title">{{ activeSessionTitle }}</span>
        </nav>
        <div class="iterative-chat-body">
          <ChatView class="iterative-chat-view" :key="activeSessionId" :session-id="activeSessionId" :workspace-id="workspaceId ?? null" />
        </div>
      </div>
    </template>

    <div v-else class="iterative-scroll">
      <p v-if="loading" class="iterative-empty">Загрузка итеративного прогона…</p>
      <p v-else-if="error" class="iterative-banner danger" role="alert">{{ error }}</p>
      <p v-else class="iterative-empty">Итеративный прогон не найден.</p>
    </div>

    <AppModal v-model="diffOpen" :title="diffTitle" size="large">
      <div v-if="!diffEntries.length" class="diff-empty">Изменений нет.</div>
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
  </section>
</template>

<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import type { IterativeIteration, IterativePhase, IterativeRun, IterativeRunStatus, Task } from '@contracts'
import AppBadge from '@shared/ui/AppBadge.vue'
import AppButton from '@shared/ui/AppButton.vue'
import AppModal from '@shared/ui/AppModal.vue'
import { CodeView, parseUnifiedDiff, type DiffHunk, type ViewerFile } from '@shared/code-viewer'
import { ChatView } from '@features/agent-chat'
import { useIterativeStore, type AlternativeDiffFile } from '../stores/iterative'
import IterativeSummaryPanel from './IterativeSummaryPanel.vue'
import IterativeIterationItem from './IterativeIterationItem.vue'

const props = withDefaults(defineProps<{
  task?: Pick<Task, 'id' | 'project_id'> | null
  taskId?: string
  projectId?: string
  workspaceId?: string | null
  run?: IterativeRun | null
}>(), { task: null, taskId: '', projectId: '', workspaceId: null, run: null })

const store = useIterativeStore()

const resolvedTaskId = computed(() => props.taskId || props.task?.id || props.run?.taskId || '')
const run = computed<IterativeRun | null>(() => props.run ?? (resolvedTaskId.value ? store.runFor(resolvedTaskId.value) : store.activeRun))
const effectiveTaskId = computed(() => resolvedTaskId.value || run.value?.taskId || '')
const effectiveProjectId = computed(() => props.projectId || props.task?.project_id || props.run?.projectId || run.value?.projectId || '')
const loading = computed(() => !!effectiveTaskId.value && store.isLoading(effectiveTaskId.value))
const error = computed(() => effectiveTaskId.value ? store.errorFor(effectiveTaskId.value) : '')
const waiting = computed(() => effectiveTaskId.value ? store.waitingFor(effectiveTaskId.value) : null)

const PHASE_LABELS: Record<IterativePhase, string> = {
  reconnaissance: 'Разведка',
  paused_recon: 'Пауза после разведки',
  planning: 'Оркестратор',
  executing: 'Исполнитель',
  checking: 'Автопроверка',
  repairing: 'Ремонт',
  deciding: 'Оркестратор',
  consolidating: 'Консолидация',
  reviewing: 'Ревью',
  done: 'Завершено',
}
const STATUS_LABELS: Record<IterativeRunStatus, string> = {
  idle: 'Готова к запуску',
  running: 'Выполняется',
  paused: 'На паузе',
  waiting_developer: 'Ждёт разработчика',
  finished: 'Завершено',
  stopped: 'Остановлено',
  failed: 'Ошибка',
}
const STATUS_TONES: Record<IterativeRunStatus, string> = {
  idle: 'neutral',
  running: 'open',
  paused: 'progress',
  waiting_developer: 'warning',
  finished: 'done',
  stopped: 'neutral',
  failed: 'danger',
}

const status = computed<IterativeRunStatus>(() => run.value?.status ?? 'idle')
const statusLabel = computed(() => STATUS_LABELS[status.value] ?? status.value)
const statusTone = computed(() => STATUS_TONES[status.value] ?? 'neutral')
const phaseLabel = computed(() => run.value ? PHASE_LABELS[run.value.phase] ?? run.value.phase : '')
const progressText = computed(() => {
  const value = run.value
  if (!value) return ''
  const current = Math.min(Math.max(value.currentIteration, 0), value.maxIterations)
  return `Итерация ${current} из ${value.maxIterations}`
})
const goalPreview = computed(() => {
  const goal = run.value?.goal ?? ''
  return goal.length > 140 ? `${goal.slice(0, 140)}…` : goal
})
const iterations = computed(() => [...(run.value?.iterations ?? [])].sort((a, b) => a.number - b.number))
const directionMap = computed(() => new Map((run.value?.directions ?? []).map(direction => [direction.id, direction])))
function directionFor(iteration: IterativeIteration) {
  return iteration.directionId ? directionMap.value.get(iteration.directionId) ?? null : null
}
const orchestratorSessionId = computed(() => run.value?.orchestratorSessionId || waiting.value?.orchestratorSessionId || '')
const orchestratorAttentionKind = computed<'waiting_developer' | 'paused_recon' | ''>(() => {
  if (run.value?.status === 'waiting_developer') return 'waiting_developer'
  if (run.value?.phase === 'paused_recon') return 'paused_recon'
  return ''
})

const acting = ref(false)
const orchestratorBusy = ref(false)
const activeSessionId = ref<string | null>(null)
const activeSessionTitle = ref('')
const activeIterationId = ref<string | null>(null)

function targetIds(): { projectId: string; taskId: string } | null {
  return effectiveProjectId.value && effectiveTaskId.value
    ? { projectId: effectiveProjectId.value, taskId: effectiveTaskId.value }
    : null
}
async function withActing(call: () => Promise<unknown>) {
  if (acting.value) return
  acting.value = true
  try { await call() } finally { acting.value = false }
}
function startRun() {
  const ids = targetIds()
  if (ids) void withActing(() => store.start(ids.projectId, ids.taskId))
}
function pauseRun() {
  const value = run.value
  if (!value || value.pauseRequested) return
  const ids = targetIds()
  if (ids) void withActing(() => store.pause(ids.projectId, ids.taskId))
}
function resumeRun() {
  const ids = targetIds()
  if (ids) void withActing(() => store.resume(ids.projectId, ids.taskId))
}
function stopRun() {
  const ids = targetIds()
  if (ids) void withActing(() => store.stop(ids.projectId, ids.taskId, true))
}

function openSession(sessionId: string, title: string) {
  activeSessionId.value = sessionId
  activeSessionTitle.value = title
}
function closeChat() {
  activeSessionId.value = null
  activeSessionTitle.value = ''
  activeIterationId.value = null
}
async function openOrchestrator() {
  const existing = orchestratorSessionId.value
  if (existing) { openSession(existing, 'Оркестратор'); return }
  if (orchestratorBusy.value) return
  const ids = targetIds()
  if (!ids) return
  orchestratorBusy.value = true
  try {
    const sessionId = await store.openOrchestratorChat(ids.projectId, ids.taskId)
    if (sessionId) openSession(sessionId, 'Оркестратор')
  } finally { orchestratorBusy.value = false }
}
function openIteration(iteration: IterativeIteration) {
  if (!iteration.sessionId) return
  activeIterationId.value = iteration.id
  openSession(iteration.sessionId, `Чат исполнителя #${iteration.number}`)
}

let autoOpenedKey = ''
watch(
  () => [run.value?.id, run.value?.status, orchestratorSessionId.value] as const,
  ([runId, currentStatus, sessionId]) => {
    if (!runId || currentStatus !== 'waiting_developer') {
      if (run.value?.status !== 'waiting_developer') autoOpenedKey = ''
      return
    }
    if (autoOpenedKey === runId) return
    autoOpenedKey = runId
    if (sessionId) openSession(sessionId, 'Оркестратор')
    else void openOrchestrator()
  },
  { immediate: true },
)

const diffOpen = ref(false)
const diffIteration = ref<IterativeIteration | null>(null)
const diffFiles = ref<AlternativeDiffFile[]>([])
const diffLoadingId = ref<string | null>(null)
const diffError = ref('')
const diffMode = ref<'diff' | 'file'>('diff')
const diffTitle = computed(() => diffIteration.value ? `Diff итерации #${diffIteration.value.number}` : 'Diff')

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
  const ids = targetIds()
  if (!ids || diffLoadingId.value) return
  diffLoadingId.value = iteration.id
  diffError.value = ''
  try {
    const files = await store.loadAlternativeDiff(ids.projectId, ids.taskId, iteration.id)
    if (files === null) {
      diffError.value = store.errorFor(ids.taskId) || 'Не удалось загрузить diff'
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
.iterative-panel { display: flex; flex-direction: column; height: 100%; min-height: 0; min-width: 0; overflow: hidden; }
.iterative-head { display: flex; align-items: center; flex-wrap: wrap; gap: var(--sp-3); padding: var(--sp-3) var(--sp-5); border-bottom: 1px solid var(--border); flex-shrink: 0; }
.iterative-heading { display: flex; align-items: center; flex-wrap: wrap; gap: var(--sp-2); flex: 1; min-width: 0; }
.section-label { font-size: var(--fs-xs); font-weight: var(--fw-semibold); color: var(--text-muted); text-transform: uppercase; letter-spacing: 0.5px; }
.iterative-progress { font-size: var(--fs-sm); font-weight: var(--fw-medium); color: var(--text); white-space: nowrap; }
.iterative-phase { font-size: var(--fs-sm); color: var(--text-muted); white-space: nowrap; }
.iterative-goal { min-width: 0; max-width: 420px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: var(--fs-sm); color: var(--text-faint); }
.iterative-controls { display: flex; align-items: center; flex-wrap: wrap; gap: 6px; }
.iterative-scroll { flex: 1; min-height: 0; overflow-y: auto; padding: var(--sp-4) var(--sp-5); display: flex; flex-direction: column; gap: var(--sp-3); }
.iterative-banner { font-size: var(--fs-sm); line-height: 1.45; padding: 8px 12px; border-radius: var(--radius-sm); border: 1px solid var(--border); background: var(--bg2); color: var(--text-muted); }
.iterative-banner.warn { border-color: var(--warning); background: var(--warning-soft); color: var(--warning-text); }
.iterative-banner.danger { border-color: var(--danger); background: var(--danger-soft); color: var(--danger-hover); }
.iterative-banner.subtle { border-style: dashed; }
.iterative-empty { margin: 0; font-size: var(--fs-md); color: var(--text-muted); padding: 16px; border: 1px dashed var(--border-strong); border-radius: var(--radius); text-align: center; line-height: 1.5; }
.iterative-list { display: flex; flex-direction: column; gap: var(--sp-2); }

.iterative-chat { flex: 1; min-height: 0; display: flex; flex-direction: column; overflow: hidden; }
.iterative-chat-nav { display: flex; align-items: center; gap: var(--sp-3); padding: 10px 14px; border-bottom: 1px solid var(--border); background: var(--bg2); flex-shrink: 0; }
.iterative-chat-title { font-size: var(--fs-sm); color: var(--text-muted); }
.iterative-chat-body { flex: 1; min-height: 0; overflow: hidden; display: flex; flex-direction: column; }
.iterative-chat-view { flex: 1; min-height: 0; }

.diff-empty { font-size: var(--fs-sm); color: var(--text-muted); }
.diff-file { display: flex; flex-direction: column; gap: var(--sp-2); }
.diff-file-head { display: flex; align-items: center; flex-wrap: wrap; gap: var(--sp-2); }
.diff-path { font-family: var(--font-mono); font-size: var(--fs-sm); color: var(--text); }
.diff-stats { font-family: var(--font-mono); font-size: var(--fs-xs); color: var(--text-muted); }
.diff-view { border: 1px solid var(--border); border-radius: var(--radius-sm); overflow: hidden; }
.diff-patch { margin: 0; padding: var(--sp-2); overflow-x: auto; font-family: var(--font-mono); font-size: var(--fs-xs); line-height: var(--lh-normal); color: var(--text-muted); background: var(--bg); border: 1px solid var(--border); border-radius: var(--radius-sm); }
</style>
