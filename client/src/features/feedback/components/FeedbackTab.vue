<template>
  <div class="feedback-tab">
    <div class="feedback-main">
      <div v-if="!dashboard" class="feedback-state">
        <AppEmptyState v-if="dashboardError" title="Не удалось загрузить замечания">
          <p>{{ dashboardError }}</p>
          <template #actions>
            <AppButton size="sm" @click="retry">Повторить</AppButton>
          </template>
        </AppEmptyState>
        <AppEmptyState v-else title="Загрузка замечаний…" />
      </div>
      <div v-else class="feedback-scroll">
        <FeedbackControlPanel
          :scope="scope"
          :scope-id="scopeId"
          :dashboard="dashboard"
          :runs="runs"
          :settings="settings"
          :starting-kind="startingKind"
          :cancelling="cancelling"
          :error="actionError"
          @start="startRun"
          @cancel="cancelRun"
          @open-session="openFromRun"
          @new-cycle="openPassport"
        />
        <FeedbackComparisonPanel :dashboard="dashboard" @select-baseline="selectBaseline" />
      </div>
    </div>

    <FeedbackSessionDrawer
      v-if="drawer"
      :open="true"
      :mode="drawer.mode"
      :session-id="drawer.sessionId"
      :project-id="scopeId"
      @close="drawer = null"
    />

    <CyclePassportModal
      v-if="dashboard"
      v-model="showPassport"
      :cycle="dashboard.active_cycle"
      :busy="passportBusy"
      :error="passportError"
      :notice="passportNotice"
      @save="savePassport"
      @close-cycle="closeCycle"
    />
  </div>
</template>

<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import type { FeedbackAgentSelection, FeedbackRun, FeedbackRunKind, FeedbackScope } from '@contracts'
import AppButton from '@shared/ui/AppButton.vue'
import AppEmptyState from '@shared/ui/AppEmptyState.vue'
import { feedbackKey, useFeedbackStore, type PassportEntryInput, type StartFeedbackRunInput } from '../stores/feedback'
import FeedbackControlPanel from './FeedbackControlPanel.vue'
import FeedbackComparisonPanel from './FeedbackComparisonPanel.vue'
import CyclePassportModal from './CyclePassportModal.vue'
import FeedbackSessionDrawer from './FeedbackSessionDrawer.vue'

type DrawerMode = 'extract' | 'analyze'
interface DrawerState {
  mode: DrawerMode
  sessionId: string
}
interface StartRunPayload {
  kind: FeedbackRunKind
  extractor?: FeedbackAgentSelection
  analyzer?: FeedbackAgentSelection
}

const props = defineProps<{ scope: FeedbackScope; scopeId: string }>()

const feedback = useFeedbackStore()
const key = computed(() => feedbackKey(props.scope, props.scopeId))
const dashboard = computed(() => feedback.dashboardFor(props.scope, props.scopeId))
const runs = computed(() => feedback.runsFor(props.scope, props.scopeId))
const settings = computed(() => feedback.settingsFor(props.scope, props.scopeId))
const dashboardError = computed(() => feedback.dashboardErrors[key.value] ?? '')

const baselineCycleId = ref<string | undefined>(undefined)
const startingKind = ref<FeedbackRunKind | null>(null)
const cancelling = ref(false)
const actionError = ref('')
const drawer = ref<DrawerState | null>(null)
const pendingAnalyzeRunId = ref('')

const showPassport = ref(false)
const passportBusy = ref(false)
const passportError = ref('')
const passportNotice = ref('')

function errorMessage(cause: unknown): string {
  return cause instanceof Error ? cause.message : String(cause)
}

async function loadAll(scope: FeedbackScope, scopeId: string, baseline?: string) {
  await Promise.allSettled([
    feedback.loadDashboard(scope, scopeId, baseline),
    feedback.loadRuns(scope, scopeId),
    feedback.loadSettings(scope, scopeId),
  ])
}

function retry() {
  void loadAll(props.scope, props.scopeId, baselineCycleId.value)
}

watch([() => props.scope, () => props.scopeId], ([scope, scopeId]) => {
  baselineCycleId.value = undefined
  pendingAnalyzeRunId.value = ''
  startingKind.value = null
  cancelling.value = false
  actionError.value = ''
  drawer.value = null
  showPassport.value = false
  passportBusy.value = false
  passportError.value = ''
  passportNotice.value = ''
  void loadAll(scope, scopeId)
}, { immediate: true })

const pendingAnalyzeRun = computed<FeedbackRun | null>(() => {
  const id = pendingAnalyzeRunId.value
  if (!id) return null
  const fromRuns = runs.value.find(run => run.id === id)
  if (fromRuns) return fromRuns
  return dashboard.value?.latest_run?.id === id ? dashboard.value.latest_run : null
})

watch(() => pendingAnalyzeRun.value?.analyze_session_id, sessionId => {
  if (!pendingAnalyzeRunId.value || !sessionId) return
  pendingAnalyzeRunId.value = ''
  openDrawer('analyze', sessionId)
})

watch(() => pendingAnalyzeRun.value?.status, status => {
  if (!pendingAnalyzeRunId.value || !status || status === 'running') return
  if (!pendingAnalyzeRun.value?.analyze_session_id) pendingAnalyzeRunId.value = ''
})

function openDrawer(mode: DrawerMode, sessionId: string) {
  if (!sessionId) return
  drawer.value = { mode, sessionId }
}

function openFromRun(payload: { sessionId: string; mode: DrawerMode }) {
  openDrawer(payload.mode, payload.sessionId)
}

async function startRun(payload: StartRunPayload) {
  if (startingKind.value) return
  const scope = props.scope
  const scopeId = props.scopeId
  startingKind.value = payload.kind
  actionError.value = ''
  try {
    const input: StartFeedbackRunInput = { scope, scopeId, kind: payload.kind }
    if (payload.extractor) input.extractor = payload.extractor
    if (payload.analyzer) input.analyzer = payload.analyzer
    const run = await feedback.startRun(input)
    if (props.scope !== scope || props.scopeId !== scopeId) return
    if (payload.kind === 'analyze' || payload.kind === 'extract_and_analyze') {
      pendingAnalyzeRunId.value = run.id
    }
  } catch (cause) {
    if (props.scope === scope && props.scopeId === scopeId) actionError.value = errorMessage(cause)
  } finally {
    if (props.scope === scope && props.scopeId === scopeId) startingKind.value = null
  }
}

async function cancelRun(runId: string) {
  if (cancelling.value) return
  const scope = props.scope
  const scopeId = props.scopeId
  cancelling.value = true
  actionError.value = ''
  try {
    const run = await feedback.cancelRun(scope, scopeId, runId)
    if (pendingAnalyzeRunId.value === runId && !run.analyze_session_id && run.status !== 'running') {
      pendingAnalyzeRunId.value = ''
    }
  } catch (cause) {
    if (props.scope === scope && props.scopeId === scopeId) actionError.value = errorMessage(cause)
  } finally {
    if (props.scope === scope && props.scopeId === scopeId) cancelling.value = false
  }
}

async function selectBaseline(cycleId: string) {
  baselineCycleId.value = cycleId || undefined
  actionError.value = ''
  try {
    await feedback.loadDashboard(props.scope, props.scopeId, baselineCycleId.value)
  } catch (cause) {
    actionError.value = errorMessage(cause)
  }
}

function openPassport() {
  passportError.value = ''
  passportNotice.value = ''
  showPassport.value = true
}

async function savePassport(entries: PassportEntryInput[]) {
  const cycle = dashboard.value?.active_cycle
  if (!cycle) return
  passportBusy.value = true
  passportError.value = ''
  passportNotice.value = ''
  try {
    await feedback.updatePassport(cycle.id, entries)
    passportNotice.value = 'Паспорт сохранён'
  } catch (cause) {
    passportError.value = errorMessage(cause)
  } finally {
    passportBusy.value = false
  }
}

async function closeCycle(entries: PassportEntryInput[]) {
  const cycle = dashboard.value?.active_cycle
  if (!cycle) return
  const scope = props.scope
  const scopeId = props.scopeId
  passportBusy.value = true
  passportError.value = ''
  passportNotice.value = ''
  try {
    await feedback.closeCycle(cycle.id, entries)
    if (props.scope !== scope || props.scopeId !== scopeId) return
    showPassport.value = false
    baselineCycleId.value = undefined
    pendingAnalyzeRunId.value = ''
    await loadAll(scope, scopeId)
  } catch (cause) {
    if (props.scope === scope && props.scopeId === scopeId) passportError.value = errorMessage(cause)
  } finally {
    if (props.scope === scope && props.scopeId === scopeId) passportBusy.value = false
  }
}
</script>

<style scoped>
.feedback-tab {
  display: flex;
  height: 100%;
  min-height: 0;
  min-width: 0;
}
.feedback-main {
  flex: 1;
  min-width: 0;
  min-height: 0;
  display: flex;
  flex-direction: column;
  overflow: hidden;
}
.feedback-state { flex: 1; min-height: 0; display: flex; }
.feedback-scroll {
  flex: 1;
  min-height: 0;
  overflow-y: auto;
  padding: var(--sp-4) var(--sp-4) var(--sp-6);
  display: flex;
  flex-direction: column;
  gap: var(--sp-4);
  width: 100%;
  max-width: 1100px;
  box-sizing: border-box;
}
</style>
