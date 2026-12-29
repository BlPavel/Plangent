<template>
  <section class="ar" aria-label="Проверка кода агентом">
    <div v-if="setup" class="ar-form">
      <AppSelect v-model="mode" :options="modes" label="Область ревью" block size="sm" :disabled="starting" />
      <BranchSelect v-if="mode === 'branch'" v-model="refName" :options="branchOptions" label="Ветка для сравнения" placeholder="Выберите ветку" small :disabled="starting" />
      <p class="ar-note">{{ mode === 'task' ? 'Всё, что изменилось с начала работы, вместе с закоммиченным.' : mode === 'worktree' ? 'Staged, unstaged и новые файлы относительно HEAD.' : 'От общей базы с выбранной веткой, включая незакоммиченные изменения.' }}</p>
      <div class="ar-reviewer">
        <div class="ar-reviewer-head">
          <span class="ar-reviewer-title">Ревьюер 1</span>
        </div>
        <ReviewAgentBar label="Агент проверки" :project-id="projectId" :preferred="work?.preferred" :fallback-agent-id="defaultAgentId" read-only :disabled="starting" @change="pick = $event" />
        <AppSelect v-model="skillId" :options="skillOptions" label="Скилл ревью" block size="sm" :disabled="starting" />
        <label class="ar-reviewer-context">
          <span>Контекст ревьюера</span>
          <AppTextarea v-model="context" block rows="3" size="sm" spellcheck="false" :disabled="starting" placeholder="Что знать агенту и на что обратить внимание. Например: это первый шаг миграции, особенно посмотри обработку ошибок" />
        </label>
      </div>
      <AdditionalReviewers :key="setupKey" :project-id="projectId" :preferred="work?.preferred" :fallback-agent-id="defaultAgentId" :default-skill="defaultSkill" :skill-options="skillOptions" :disabled="starting" :context-enabled="!!work" :initial="initialAdditional" @change="additional = $event" />
      <AutoFixConfigForm v-model="autoFix" :project-id="projectId" :default-agent-id="defaultAgentId" :settings="formSettings" :disabled="starting" />
      <p v-if="preview" class="ar-note">{{ mode === 'branch' ? 'Относительно ' + refLabel : 'Относительно HEAD' }} · {{ preview.files.length }} {{ fileWord(preview.files.length) }} · база {{ preview.base.slice(0, 8) }}</p>
      <p v-else-if="previewing" class="ar-note">Собираю область проверки…</p>
      <div class="ar-row">
        <AppButton size="xs" variant="ghost" :disabled="starting" @click="setup = false">Отмена</AppButton>
        <AppButton size="xs" variant="blue" :disabled="starting || !pick || additional.some(r => !r.agent_id) || code.agentWorking || (mode !== 'task' && (previewing || !preview?.files.length))" @click="start">{{ starting ? 'Запуск…' : 'Начать проверку' }}</AppButton>
      </div>
    </div>
    <!-- After the start the settings are gone: who reviews, what they do now, their full log on demand (as in the merge request review). -->
    <template v-else>
      <div v-if="autoFixState" class="ar-auto-fix" role="status" :data-phase="autoFixState.phase" data-auto-fix-progress>
        <span class="ar-auto-fix-text">{{ autoFixText }}</span>
        <span v-if="autoFixState.reason" class="ar-auto-fix-reason">{{ autoFixState.reason }}</span>
        <span class="ar-spacer" />
        <AppButton v-if="autoFixActive" size="xs" variant="ghost" :disabled="stopping" @click="stop">{{ stopping ? 'Останавливаю…' : 'Остановить' }}</AppButton>
      </div>
      <ReviewAgentControls v-if="shown" :session="shown" :agent-name="shownAgentName" :range-label="shownRangeLabel"
        :skill="shownSkill" :status="shownStatus" :running="running" :stopping="stopping" :journal="journal" :pending="!!pending" @stop="stop" @update:journal="emit('update:journal', $event)" />
      <div v-if="!pending && (reports.length > 1 || (!running && canStart))" class="ar-row">
        <AppSelect v-if="reports.length > 1" :model-value="selected?.id ?? ''" @update:model-value="selectedId = $event" :options="reports.map(s => ({ value: s.id, label: reportAgent(s), description: reportSkill(s) + ' · ' + statusLabel(s.status) }))" label="Ревьюеры" title="Выбрать журнал ревьюера" variant="subtle" size="sm" />
        <span class="ar-spacer" />
        <AppButton v-if="!running && canStart" size="sm" :disabled="starting || code.agentWorking" @click="openSetup">🤖 {{ selected ? 'Ревью ещё раз' : 'Ревью агентом' }}</AppButton>
      </div>
    </template>
    <AppErrorNotice v-if="error" :message="error" @dismiss="error = ''" />
    <AppErrorNotice v-else :key="selected?.id" :message="queueError" />
  </section>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import type { CodeReviewAutoFixConfig, CodeReviewAutoFixState, CodeReviewLaunch, CodeReviewPreview, CodeReviewerChoice, ProjectGitSettings } from '@contracts'
import { AdditionalReviewers, ReviewAgentBar, ReviewAgentControls, statusLabel, useChatStore, type ChatSession, type ReviewAgentPick } from '@features/agent-chat'
import { useAgentsStore } from '@features/agents'
import { branchReviewEndpoints } from '@features/branch-review'
import AppErrorNotice from '@shared/ui/AppErrorNotice.vue'
import AppButton from '@shared/ui/AppButton.vue'
import AppSelect from '@shared/ui/AppSelect.vue'
import AppTextarea from '@shared/ui/AppTextarea.vue'
import BranchSelect from '@shared/ui/BranchSelect.vue'
import { codeEndpoints } from '../api'
import { useCodeContext, useGitContext } from '../stores/context'
import type { WorkAgentReview } from '../types'
import AutoFixConfigForm from './AutoFixConfigForm.vue'

const props = defineProps<{ projectId: string; defaultAgentId?: string | null; /** A work's Проверка: the work launches the review. */ work?: WorkAgentReview | null; /** Session whose log replaces the remarks list ('' — none). */ journal: string }>()
const emit = defineEmits<{ 'update:journal': [sessionId: string] }>()
const code = useCodeContext(), git = useGitContext(), chats = useChatStore(), agents = useAgentsStore()
const setup = ref(false), starting = ref(false), stopping = ref(false), error = ref('')
/** The launch is being prepared: its card is already closed and the agent works until the real session arrives. */
const pending = ref<{ session: ChatSession; skill: string; rangeLabel: string } | null>(null)
let launchToken = 0
const canStart = computed(() => !!code.repository && !code.readOnly && !code.openedReviewId)
const reportAgent = (session?: ChatSession) => agents.agents.find(a => a.id === session?.agent_id)?.name || 'Агент'
const reportSkill = (session: ChatSession) => (session.metadata.task_review_skill as { title: string } | null | undefined)?.title ?? 'Без скилла'
const mode = ref<'task' | 'worktree' | 'branch'>(props.work ? 'task' : 'worktree'), refName = ref(''), skillId = ref(''), context = ref('')
const autoFix = ref<CodeReviewAutoFixConfig | null>(null)
const formSettings = computed(() => (git.settings as unknown as Partial<ProjectGitSettings> | null) ?? null)
const pick = ref<ReviewAgentPick | null>(null), preview = ref<CodeReviewPreview | null>(null), previewing = ref(false)
const skills = ref<{ id: string; title: string; origin?: string; is_default?: boolean }[]>([]), selectedId = ref('')
const modes = [...(props.work ? [{ value: 'task', label: 'Всё по работе' }] : []), { value: 'worktree', label: 'Текущие изменения' }, { value: 'branch', label: 'Относительно ветки…' }]
const branchOptions = computed(() => git.branches.map(b => ({ value: b.ref, label: b.name })))
const refLabel = computed(() => branchOptions.value.find(b => b.value === refName.value)?.label ?? refName.value)
const fileWord = (n: number) => n % 10 === 1 && n % 100 !== 11 ? 'файл' : n % 10 >= 2 && n % 10 <= 4 && (n % 100 < 12 || n % 100 > 14) ? 'файла' : 'файлов'
const defaultSkill = computed(() => skills.value.find(s => s.is_default)?.id ?? '')
const additional = ref<CodeReviewerChoice[]>([])
const setupKey = ref(0)
const savedReviewers = computed(() => props.work?.reviewers ?? [])
const initialAdditional = computed(() => savedReviewers.value.slice(1).map(row => ({ ...row })))
function openSetup() {
  const saved = savedReviewers.value, first = saved[0]
  setupKey.value++
  autoFix.value = null
  skillId.value = first?.skill_id !== undefined ? first.skill_id : defaultSkill.value
  additional.value = saved.slice(1).map(row => ({ ...row }))
  if (props.work) context.value = first?.context ?? props.work.context ?? ''
  setup.value = true
}
const originLabels: Record<string, string> = { direct: 'проект', group: 'группа', global: 'везде' }
const skillOptions = computed(() => [{ value: '', label: 'Без скилла' },
  ...skills.value.map(s => ({ value: s.id, label: s.origin ? `${s.title} · ${originLabels[s.origin] ?? s.origin}` : s.title }))])
const reports = computed(() => [...new Set(code.rounds.map(round => round.session_id))].reverse().flatMap(id => {
  const session = chats.sessions.find(s => s.id === id && s.role === 'task-reviewer')
  return session ? [session] : []
}))
const working = (session: ChatSession) => ['starting', 'thinking', 'waiting'].includes(session.status)
const selected = computed(() => reports.value.find(s => s.id === selectedId.value) ?? reports.value.find(working) ?? reports.value[0])
const shown = computed<ChatSession | null>(() => pending.value?.session ?? selected.value ?? null)
const shownAgentName = computed(() => reportAgent(shown.value ?? undefined))
const shownSkill = computed(() => pending.value ? pending.value.skill : shown.value ? reportSkill(shown.value) : '')
const autoFixState = computed<CodeReviewAutoFixState | null>(() => (code as { autoFix?: CodeReviewAutoFixState | null; current?: { auto_fix?: CodeReviewAutoFixState | null } | null }).autoFix
  ?? code.current?.auto_fix ?? null)
const autoFixActive = computed(() => ['reviewing', 'fixing'].includes(autoFixState.value?.phase ?? ''))
const autoFixText = computed(() => {
  const state = autoFixState.value
  if (!state) return ''
  const prefix = `Итерация ${state.iteration} из ${state.max_iterations} · `
  switch (state.phase) {
    case 'reviewing': return prefix + 'Ревью'
    case 'fixing': return prefix + 'Исправляет агент…'
    case 'needs_decision': return prefix + 'Нужно решение разработчика'
    case 'stopped': return prefix + 'Остановлено'
    case 'error': return prefix + 'Ошибка'
    case 'done': return prefix + 'Готово'
    default: return prefix + state.phase
  }
})
const rangeLabel = computed(() => {
  const range = selected.value?.metadata.code_review_range as { mode?: string; ref?: string } | undefined
  return range ? (range.mode === 'task' ? 'Всё по работе' : range.mode === 'branch' ? 'Относительно ' + range.ref?.replace(/^refs\/(heads|remotes)\//, '') : 'Текущие изменения') : 'Проверка задачи'
})
const shownRangeLabel = computed(() => pending.value ? pending.value.rangeLabel : rangeLabel.value)
const shownStatus = computed(() => {
  const session = shown.value
  return !session ? '' : working(session) ? 'Агент проверяет код…' : statusLabel(session.status)
})
const queueError = computed(() => shown.value?.metadata.review_queue_error as string | undefined)
const running = computed(() => !!pending.value || reports.value.some(working) || autoFixActive.value)
function range(): CodeReviewLaunch { return { mode: mode.value === 'task' ? 'worktree' : mode.value, ...(mode.value === 'branch' ? { ref: refName.value } : {}) } }
watch(() => props.projectId, async (id, _old, cleanup) => {
  let stale = false
  cleanup(() => { stale = true })
  ++launchToken; pending.value = null; stopping.value = false
  setup.value = false; starting.value = false; preview.value = null; selectedId.value = ''; error.value = ''; emit('update:journal', '')
  autoFix.value = null
  refName.value = ''; mode.value = props.work ? 'task' : 'worktree'; skillId.value = ''; skills.value = []; context.value = ''
  try {
    const value = await branchReviewEndpoints.getProjectsByProjectIdBranchReviewSkills({ params: { projectId: id } })
    if (!stale) { skills.value = value; skillId.value = value.find(s => s.is_default)?.id ?? '' }
  } catch (cause) { if (!stale) error.value = String(cause) }
}, { immediate: true })
watch([setup, mode, refName, () => code.workspaceId, () => code.repository, () => code.changes], async (_value, _old, cleanup) => {
  let stale = false
  cleanup(() => { stale = true })
  preview.value = null; previewing.value = false
  if (!setup.value || mode.value === 'task') return
  if (mode.value === 'branch' && !refName.value) { refName.value = git.branches.find(b => b.name === git.baseRef)?.ref ?? ''; if (!refName.value) return }
  previewing.value = true; error.value = ''
  try {
    const value = await codeEndpoints.previewAgentReview({ params: { projectId: props.projectId }, body: range(), query: { workspace: code.workspaceId } })
    if (!stale) preview.value = value
  } catch (cause) { if (!stale) error.value = String(cause) }
  finally { if (!stale) previewing.value = false }
})
async function start() {
  if (!pick.value || starting.value || additional.value.some(r => !r.agent_id)) return
  const following = additional.value.length ? { additional_reviewers: additional.value } : {}
  const autoFixBody = autoFix.value ? { auto_fix: autoFix.value } : {}
  const picked = pick.value
  const projectId = props.projectId, workspace = code.workspaceId
  const modeValue = mode.value, refValue = refName.value, skillValue = skillId.value, contextValue = context.value
  const token = ++launchToken
  const live = () => token === launchToken && projectId === props.projectId && workspace === code.workspaceId
  starting.value = true; error.value = ''
  selectedId.value = ''
  // The form folds at once: the agent card says it works while the launch is still being prepared.
  pending.value = {
    session: {
      id: 'pending-review', project_id: projectId, task_id: null, agent_id: picked.agent_id, model: picked.model ?? '',
      title: '', status: 'starting', reason: '', policy: 'read-only', role: 'task-reviewer', metadata: { usage: null },
    },
    skill: skills.value.find(s => s.id === skillValue)?.title ?? 'Без скилла',
    rangeLabel: modeValue === 'task' ? 'Всё по работе' : modeValue === 'branch'
      ? 'Относительно ' + (branchOptions.value.find(b => b.value === refValue)?.label ?? refValue) : 'Текущие изменения',
  }
  setup.value = false
  try {
    if (props.work) {
      const ok = await props.work.run({ ...following, ...autoFixBody, mode: modeValue, ...(modeValue === 'branch' ? { ref: refValue } : {}),
        agent_id: picked.agent_id, model: picked.model, effort: picked.effort, config: picked.config, skill_id: skillValue,
        ...(contextValue.trim() ? { context: contextValue.trim() } : {}) })
      if (!live()) return
      if (!ok) { pending.value = null; setup.value = true; return }
      context.value = ''
      await code.refresh()
      if (!live()) return
      pending.value = null
      return
    }
    const session = await codeEndpoints.startAgentReview({ params: { projectId }, query: { workspace }, body: {
      ...range(), ...following, ...autoFixBody, agent_id: picked.agent_id, model: picked.model, effort: picked.effort,
      config: picked.config, skill_id: skillValue, context: contextValue,
    } })
    if (!live()) return
    chats.put(session)
    context.value = ''
    await code.refresh()
    if (!live()) return
    pending.value = null
  } catch (cause) {
    if (!live()) return
    pending.value = null
    setup.value = true
    error.value = String(cause)
  } finally {
    if (token === launchToken) starting.value = false
  }
}
async function stop() {
  const reviewId = code.review?.id ?? autoFixState.value?.review_id ?? code.current?.review?.id
  if (!reviewId || stopping.value) return
  stopping.value = true
  try { await code.stopAgent(reviewId) }
  catch (cause) { error.value = String(cause) }
  finally { stopping.value = false }
}
onBeforeUnmount(() => { ++launchToken; pending.value = null })
</script>

<style scoped>
.ar { display: flex; flex-direction: column; gap: var(--sp-2); padding: var(--sp-2) var(--sp-3); border-bottom: 1px solid var(--border); font-size: var(--fs-sm); flex-shrink: 0; }
.ar-row { display: flex; align-items: center; flex-wrap: wrap; gap: var(--sp-2); }
.ar-form { display: flex; flex-direction: column; gap: var(--sp-2); }
.ar-reviewer { display: flex; flex-direction: column; gap: 6px; padding: 6px 8px; border: 1px solid var(--border); border-radius: var(--radius-sm); background: var(--bg2); }
.ar-reviewer-head { display: flex; align-items: center; gap: var(--sp-2); min-width: 0; }
.ar-reviewer-title { flex: 1; min-width: 0; color: var(--text-muted); font-size: var(--fs-xs); font-weight: var(--fw-semibold); }
.ar-reviewer-context { display: flex; flex-direction: column; gap: var(--sp-1); color: var(--text-muted); font-size: var(--fs-xs); }
.ar-note { color: var(--text-muted); font-size: var(--fs-xs); overflow-wrap: anywhere; }
.ar-spacer { flex: 1; }
.ar-auto-fix { display: flex; align-items: center; flex-wrap: wrap; gap: var(--sp-2); padding: var(--sp-2); border: 1px solid var(--border); border-radius: var(--radius-sm); background: var(--bg2); }
.ar-auto-fix-text { font-size: var(--fs-sm); color: var(--text); }
.ar-auto-fix-reason { min-width: 0; flex-basis: 100%; color: var(--text-muted); font-size: var(--fs-xs); overflow-wrap: anywhere; }
</style>
