<template>
  <form class="nw" @submit.prevent="submit">
    <div class="nw-head">
      <AppSegmented :model-value="effectiveKind" :options="kindOptions" label="Что создать" @update:model-value="kind = $event as WorkKind" />
      <span class="nw-hint">{{ headerHint }}</span>
    </div>
    <div class="nw-box">
      <div class="nw-fields">
        <AppInput v-model="number" class="nw-number" mono placeholder="Номер задачи" aria-label="Номер задачи" maxlength="100" :disabled="busy" />
        <AppInput
          v-model="title" class="nw-title" block aria-label="Описание" maxlength="300" :disabled="busy"
          :placeholder="titlePlaceholder"
        />
      </div>
      <div v-if="effectiveKind === 'iterative'" class="nw-iterative">
        <div class="nw-goal">
          <SuggestMenu
            v-if="mention" :anchor="goalAnchor" title="Файлы, документы и отчёты" :loading="mentionLoading"
            empty="Ничего не найдено" :items="mentionItems" :active="mentionActive"
            @hover="mentionActive = $event" @pick="pickMention" @dismiss="dismissMention"
          />
          <AppTextarea
            ref="goalComponent" v-model="goal" block rows="3" aria-label="Цель задачи" :disabled="busy"
            placeholder="Цель задачи: что сделать и какого результата достичь. @ — файл, документ или отчёт"
            @input="updateMention" @click="updateMention" @keyup="mentionKeyup" @keydown="goalKeydown" @blur="dismissMention"
          />
        </div>
        <div class="nw-iterative-row">
          <label class="nw-field">
            <span>Лимит итераций</span>
            <AppInput v-model="maxIterations" class="nw-max-iterations" mono placeholder="5" aria-label="Лимит итераций" inputmode="numeric" :disabled="busy" />
          </label>
          <AppButton type="button" variant="link" size="xs" :aria-expanded="optionsOpen" @click="optionsOpen = !optionsOpen">{{ optionsOpen ? '▾' : '▸' }} Настройки</AppButton>
        </div>
        <div v-if="optionsOpen" class="nw-iterative-options">
          <div class="nw-field">
            <span>Формат результата</span>
            <AppSegmented :model-value="outputMode" :options="outputModeOptions" label="Формат результата" @update:model-value="outputMode = $event as IterativeOutputMode" />
          </div>
          <label class="nw-field">
            <span>Ограничения и противовесы</span>
            <AppTextarea v-model="constraints" block rows="2" aria-label="Ограничения и противовесы" placeholder="Чего нельзя ухудшать или трогать (необязательно)" :disabled="busy" />
          </label>
          <label v-if="outputMode === 'code'" class="nw-field">
            <span>Команды проверки</span>
            <AppTextarea v-model="checkCommands" block rows="2" aria-label="Команды проверки" placeholder="Явные команды — по одной на строку (необязательно)" :disabled="busy" />
            <span class="nw-field-hint">Приоритет: явные команды → проектные проверки → подбор на Фазе 0.</span>
          </label>
          <label class="nw-field">
            <span>Попыток внутреннего ремонта</span>
            <AppInput v-model="maxFixAttempts" class="nw-max-fix" mono placeholder="3" aria-label="Попыток ремонта" inputmode="numeric" :disabled="busy" />
          </label>
          <AppSwitch v-model="pauseAfterRecon" :disabled="busy">Пауза после разведки (Фаза 0)</AppSwitch>
        </div>
      </div>
      <div class="nw-bar">
        <FormField v-if="isGroup && members.length" v-model="owner" type="select" size="sm" class="nw-owner" aria-label="Где">
          <option v-if="effectiveKind !== 'errand'" value="">🗂️ Вся группа</option>
          <option v-for="m in members" :key="m.id" :value="m.id">📁 {{ m.name }}</option>
        </FormField>
        <template v-if="effectiveKind === 'errand'">
          <AppSelect v-model="agentId" :options="agentList" size="sm" variant="subtle" heading="Агент, который выполнит поручение" placeholder="Агент" />
          <AgentSettingsBar class="nw-settings" placement="bottom" :policy="policy" :selects="resolvedSelects" @policy="policy = $event" @change="pick">
            <span v-if="optionsState === 'loading'" class="nw-note">Загружаю модели агента…</span>
            <span v-else-if="optionsState" class="nw-note" :title="optionsState">Нет настроек агента · <AppButton variant="link" size="xs" @click="retry">повторить</AppButton></span>
          </AgentSettingsBar>
        </template>
        <!-- The branch is chosen the same way for an errand and a task with a plan; a task chooses its review when the execution starts. -->
        <div class="nw-send">
          <AppButton v-if="isGroupTask" variant="subtle" size="sm" data-group-branches @click="openGroupBranches(false)">{{ groupBranchesLabel }}</AppButton>
          <WhereToWork v-else ref="where" v-model="place" :project-id="targetProject.id" ordinary :taken="takenFor(targetProject.id)" :base-only="effectiveKind === 'iterative' && outputMode === 'report'" />
          <AppSwitch v-if="effectiveKind === 'errand'" v-model="review" :title="review ? 'После выполнения агент-ревьюер проверит изменения' : 'Без автоматического ревью агентом'">Ревью</AppSwitch>
          <AppButton type="submit" variant="blue" size="sm" :disabled="!canSubmit">{{ submitLabel }}</AppButton>
        </div>
      </div>
      <div v-if="reviewConfigured" class="nw-reviewers">
        <div class="nw-review-head">
          <span class="nw-review-title">Ревью после выполнения</span>
          <AppButton type="button" size="xs" variant="link" :disabled="busy" @click="addReviewer">+ Добавить ревьюера</AppButton>
        </div>
        <div v-for="(row, index) in reviewers" :key="row.id" class="nw-reviewer">
          <div class="nw-reviewer-head">
            <ReviewAgentBar class="nw-reviewer-agent" label="Агент проверки" read-only :project-id="targetProject.id" :fallback-agent-id="targetDefaultAgentId" :disabled="busy" @change="setReviewerAgent(row, $event)" />
            <AppButton v-if="reviewers.length > 1" type="button" variant="danger-ghost" size="xs" icon :disabled="busy" title="Убрать ревьюера" :aria-label="'Убрать ревьюера ' + (index + 1)" @click="removeReviewer(row.id)"><IconTrash /></AppButton>
          </div>
          <div class="nw-reviewer-fields">
            <AppSelect class="nw-reviewer-skill" :model-value="row.choice.skill_id ?? ''" :options="skillOptions" label="Скилл ревью" heading="Скилл ревью" :popup-max-width="220" block size="sm" :disabled="busy" @update:model-value="setReviewerSkill(row, $event)" />
            <AppTextarea class="nw-reviewer-context" :model-value="row.choice.context ?? ''" aria-label="Что знать агенту" block rows="2" size="sm" autosize spellcheck="false" :disabled="busy" maxlength="20000"
              placeholder="Что знать агенту и на что обратить внимание" @update:model-value="setReviewerContext(row, $event)" />
          </div>
        </div>
        <AutoFixConfigForm v-if="AutoFixConfigForm" v-model="reviewAutoFix" :project-id="targetProject.id" :default-agent-id="targetDefaultAgentId" :settings="projectSettings" :disabled="busy" />
        <p class="nw-review-hint">Проверят изменения после выполнения; замечания появятся черновиками в «Проверке».</p>
      </div>
    </div>
    <p v-if="error" class="nw-error" role="alert">{{ error }}</p>
    <GroupBranchesModal
      v-model="groupBranchesOpen"
      :repos="groupRepos"
      :initial="groupRepoBranches"
      :confirm-label="submitAfterBranches ? 'Создать задачу' : 'Применить'"
      @confirm="applyGroupBranches"
    />
  </form>
</template>
<script setup lang="ts">
import AppInput from '@shared/ui/AppInput.vue'
import AppTextarea from '@shared/ui/AppTextarea.vue'
import { AppSegmented, AppSwitch } from '@shared/ui'
import { IconTrash } from '@shared/ui/icons'

import { useDraft } from '@core/composables/useDraft'
import { computed, nextTick, ref, watch } from 'vue'
import type { Agent, CodeReviewAutoFixConfig, CodeReviewerChoice, ErrandReviewer, IterativeOutputMode, IterativeTaskInput, MultitaskBranchChoice, Project, ProjectGitSettings, Task } from '@contracts'
import { AgentSettingsBar, ReviewAgentBar, SuggestMenu, useAgentLaunchOptions, useMentionFiles, type ReviewAgentPick, type SuggestItem } from '@features/agent-chat'
import { branchReviewEndpoints } from '@features/branch-review'
import { AutoFixConfigForm, gitApi } from '@features/code'
import AppButton from '@shared/ui/AppButton.vue'
import AppSelect from '@shared/ui/AppSelect.vue'
import FormField from '@shared/ui/FormField.vue'
import { workApi } from '../api'
import { useWorkStore } from '../stores/work'
import WhereToWork, { type WorkPlace } from './WhereToWork.vue'
import GroupBranchesModal from './GroupBranchesModal.vue'

type WorkKind = 'errand' | 'task' | 'iterative'
const props = defineProps<{ project: Project; members: Project[]; agents: Agent[]; defaultAgentId?: string | null }>()
const emit = defineEmits<{ created: [task: Task, tab: string] }>()
const work = useWorkStore()
const isGroup = computed(() => props.project.kind === 'group')
const savedKind: WorkKind = localStorage.getItem('work.newKind') === 'task' ? 'task' : localStorage.getItem('work.newKind') === 'iterative' ? 'iterative' : 'errand'
const kind = ref<WorkKind>(savedKind)
watch(kind, value => localStorage.setItem('work.newKind', value))
const headerHint = computed(() => effectiveKind.value === 'errand' ? 'Сразу к делу, без анализа и плана. Подробности напишете агенту в чате.'
  : effectiveKind.value === 'iterative' ? 'Цель и лимит итераций: агент сам ведёт цикл, проверки и выбирает лучший вариант.'
  : isGroupTask.value ? '📋 Задача с планом для группы. Поручения — для проектов группы.'
  : 'Анализ, план и очередь шагов.')
const titlePlaceholder = computed(() => effectiveKind.value === 'errand' ? 'Что нужно сделать? Например: поправить вёрстку в профиле'
  : effectiveKind.value === 'iterative' ? 'Описание задачи (необязательно)' : 'Описание задачи')
const submitLabel = computed(() => busy.value ? 'Создаю…'
  : effectiveKind.value === 'errand' ? '⚡ Поручить'
  : effectiveKind.value === 'iterative' ? 'Создать итеративную задачу' : 'Создать задачу')
const number = useDraft(() => `project:${props.project.id}:new-work:number`, () => ''), title = useDraft(() => `project:${props.project.id}:new-work:title`, () => ''), owner = useDraft(() => `project:${props.project.id}:new-work:owner`, () => ''), busy = ref(false), error = ref('')
const groupRepos = computed(() => props.members.filter(member => member.kind === 'project'))
const ownerProject = computed(() => isGroup.value && owner.value ? props.members.find(member => member.id === owner.value) ?? null : null)
const targetProject = computed<Project>(() => ownerProject.value ?? props.project)
const isGroupTask = computed(() => targetProject.value.kind === 'group')
/** The group itself has only task plans; errands are created for a project of the group. */
const errandAvailable = computed(() => !isGroup.value || groupRepos.value.length > 0)
const effectiveKind = computed<WorkKind>(() => {
  if (kind.value === 'errand' && !errandAvailable.value) return 'task'
  if (kind.value === 'iterative' && isGroup.value) return 'task'
  return kind.value
})
const kindOptions = computed(() => [
  { value: 'errand', label: '⚡ Поручение', ...(!errandAvailable.value ? { disabled: true, title: 'В группе нет проектов' } : {}) },
  { value: 'task', label: '📋 Задача с планом' },
  ...(!isGroup.value ? [{ value: 'iterative', label: '🔁 Итеративная задача' }] : []),
])
watch([kind, () => props.project.id, () => props.members.map(member => member.id).join(',')], () => {
  if (!isGroup.value || kind.value !== 'errand' || ownerProject.value) return
  const first = groupRepos.value[0]
  if (first) owner.value = first.id
}, { immediate: true })
const targetDefaultAgentId = computed(() => targetProject.value.kind === 'project' ? targetProject.value.default_agent_id ?? props.defaultAgentId : props.defaultAgentId)

// Iterative task: goal with @ mentions, iteration budget and optional settings.
const goal = ref(''), maxIterations = ref('5'), optionsOpen = ref(false), outputMode = ref<IterativeOutputMode>('code')
const constraints = ref(''), checkCommands = ref(''), maxFixAttempts = ref(''), pauseAfterRecon = ref(false)
const outputModeOptions = [{ value: 'code', label: 'Изменения в коде' }, { value: 'report', label: 'Только исследование / отчёт' }]
function parseInteger(value: string, min: number, max: number): number | null {
  const text = value.trim()
  if (!/^\d+$/.test(text)) return null
  const parsed = Number(text)
  return Number.isInteger(parsed) && parsed >= min && parsed <= max ? parsed : null
}
const maxIterationsValue = computed(() => parseInteger(maxIterations.value, 1, 1000))
/** undefined — use the server default; null — invalid input. */
const maxFixAttemptsValue = computed<number | undefined | null>(() => maxFixAttempts.value.trim() ? parseInteger(maxFixAttempts.value, 0, 50) : undefined)
const goalComponent = ref<InstanceType<typeof AppTextarea>>()
const goalAnchor = computed(() => goalComponent.value?.element)
const { suggestions: mentionItems, loading: mentionLoading, search: searchMentions, clear: clearMentions } = useMentionFiles(() => props.project.id)
const mention = ref<{ start: number; end: number; query: string } | null>(null)
const mentionActive = ref(0)
function dismissMention() { mention.value = null; clearMentions() }
watch(mentionItems, () => { mentionActive.value = 0 })
watch(effectiveKind, value => { if (value !== 'iterative') dismissMention() })
function updateMention() {
  const element = goalAnchor.value
  if (element && element.selectionStart !== element.selectionEnd) { dismissMention(); return }
  const caret = element?.selectionStart ?? goal.value.length
  const match = /(?:^|\s)@([^\s@]*)$/.exec(goal.value.slice(0, caret))
  const previous = mention.value
  mention.value = match ? { start: caret - match[1].length - 1, end: caret, query: match[1] } : null
  if (!mention.value) clearMentions()
  else if (!previous || previous.query !== mention.value.query) searchMentions(mention.value.query)
}
function mentionKeyup(event: KeyboardEvent) { if (['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(event.key)) updateMention() }
function pickMention(item: SuggestItem, commit = false) {
  const current = mention.value
  if (!current) return
  const drill = item.dir && !commit
  const value = '@' + item.value + (drill ? '' : ' ')
  goal.value = goal.value.slice(0, current.start) + value + goal.value.slice(current.end)
  dismissMention()
  const caret = current.start + value.length
  void nextTick(() => {
    goalAnchor.value?.focus()
    goalAnchor.value?.setSelectionRange?.(caret, caret)
    if (drill) updateMention()
  })
}
function goalKeydown(event: KeyboardEvent) {
  if (event.isComposing) return
  if (!mention.value) return
  const count = mentionItems.value.length
  if (event.key === 'ArrowDown' && count) { event.preventDefault(); mentionActive.value = (mentionActive.value + 1) % count; return }
  if (event.key === 'ArrowUp' && count) { event.preventDefault(); mentionActive.value = (mentionActive.value - 1 + count) % count; return }
  if ((event.key === 'Enter' || event.key === 'Tab') && !event.shiftKey && count) { event.preventDefault(); pickMention(mentionItems.value[mentionActive.value], event.key === 'Tab'); return }
  if (event.key === 'Escape') { event.preventDefault(); dismissMention() }
}

// Errand: who does it and how — chosen every time, starting from the project's agent and its own settings.
const agentId = ref(''), policy = ref('allow-all'), review = ref(false)
const reviewAutoFix = ref<CodeReviewAutoFixConfig | null>(null)
const projectSettings = ref<Partial<ProjectGitSettings> | null>(null)
type ReviewerRow = { id: number; choice: CodeReviewerChoice; skillTouched: boolean }
const reviewers = ref<ReviewerRow[]>([])
let nextReviewerId = 0
const reviewSkills = ref<{ id: string; title: string; origin?: string; is_default?: boolean }[]>([])
const originLabels: Record<string, string> = { direct: 'проект', group: 'группа', global: 'везде' }
const defaultSkill = computed(() => reviewSkills.value.find(s => s.is_default)?.id ?? '')
const skillOptions = computed(() => [{ value: '', label: 'Без скилла' },
  ...reviewSkills.value.map(s => ({ value: s.id, label: s.origin ? `${s.title} · ${originLabels[s.origin] ?? s.origin}` : s.title }))])
const reviewConfigured = computed(() => effectiveKind.value === 'errand' && review.value && !isGroupTask.value)
function defaultAutoFix(settings: Partial<ProjectGitSettings>): CodeReviewAutoFixConfig {
  const fixerId = typeof settings.fixer_agent_id === 'string' ? settings.fixer_agent_id.trim() : ''
  const reviewId = typeof settings.review_agent_id === 'string' ? settings.review_agent_id.trim() : ''
  const policy = settings.fixer_agent_policy === 'ask' || settings.fixer_agent_policy === 'allow-edits' || settings.fixer_agent_policy === 'allow-all'
    ? settings.fixer_agent_policy : 'allow-all'
  const rawIterations = Number(settings.code_review_auto_fix_iterations)
  const iterations = Number.isFinite(rawIterations) ? Math.min(10, Math.max(1, Math.trunc(rawIterations))) : 1
  const agentId = fixerId || reviewId || targetDefaultAgentId.value?.trim() || ''
  const model = fixerId ? settings.fixer_agent_model ?? '' : reviewId ? settings.review_agent_model ?? '' : ''
  const effort = fixerId ? settings.fixer_agent_effort ?? '' : reviewId ? settings.review_agent_effort ?? '' : ''
  return {
    enabled: !!settings.code_review_auto_fix, iterations,
    target: settings.code_review_auto_fix_target === 'fixer' ? 'new' : 'work', session_mode: 'reuse', policy,
    ...(agentId ? { agent_id: agentId } : {}), ...(model ? { model } : {}), ...(effort ? { effort } : {}),
  }
}
function addReviewer() {
  reviewers.value.push({ id: nextReviewerId++, choice: { skill_id: defaultSkill.value }, skillTouched: false })
}
function removeReviewer(id: number) { reviewers.value = reviewers.value.filter(row => row.id !== id) }
function setReviewerAgent(row: ReviewerRow, { agent_id, model, effort, config }: ReviewAgentPick) {
  row.choice = { ...row.choice, agent_id, model, effort, config }
}
function setReviewerSkill(row: ReviewerRow, skill_id: string) {
  row.skillTouched = true
  row.choice = { ...row.choice, skill_id }
}
function setReviewerContext(row: ReviewerRow, context: string) {
  row.choice = { ...row.choice, context }
}
const agentList = computed(() => props.agents.filter(a => a.active).map(a => ({ value: a.id, label: a.name })))
const fallbackAgent = () => {
  const preferred = targetDefaultAgentId.value
  return preferred && agentList.value.some(a => a.value === preferred) ? preferred : agentList.value[0]?.value ?? ''
}
watch(() => [props.project.id, owner.value], () => { agentId.value = fallbackAgent() }, { immediate: true })
watch(() => agentList.value.length, () => { if (!agentList.value.some(a => a.value === agentId.value)) agentId.value = fallbackAgent() })
const { resolvedSelects, state: optionsState, launch, pick, retry } = useAgentLaunchOptions(agentId)
const place = ref<WorkPlace>({ place: 'new', branch_name: '', base_branch: '', branch: '' })
const where = ref<InstanceType<typeof WhereToWork>>()
const groupBranchesOpen = ref(false)
const groupRepoBranches = ref<MultitaskBranchChoice[]>([])
const groupBranchesConfirmed = ref(false)
const submitAfterBranches = ref(false)
const groupBranchesLabel = computed(() => 'Ветки репозиториев' + (groupBranchesConfirmed.value && groupRepoBranches.value.length ? ` · ${groupRepoBranches.value.length}` : ''))
function openGroupBranches(afterSubmit = false) {
  submitAfterBranches.value = afterSubmit
  groupBranchesOpen.value = true
}
function applyGroupBranches(choices: MultitaskBranchChoice[]) {
  groupRepoBranches.value = choices
  groupBranchesConfirmed.value = true
  if (submitAfterBranches.value) {
    submitAfterBranches.value = false
    void submit()
  }
}
function takenFor(projectId: string): Record<string, string> {
  return Object.fromEntries(work.entries.filter(e => e.task.project_id === projectId && e.workspace && e.workspace.status !== 'removed' && !e.task.closed_at)
    .map(e => [e.workspace!.branch.replace(/^origin\//, ''), e.task.title || e.task.external_key || e.task.key]))
}
watch(() => props.project.id, () => {
  groupBranchesOpen.value = false
  groupRepoBranches.value = []
  groupBranchesConfirmed.value = false
  submitAfterBranches.value = false
}, { immediate: true })
// «Ревью» and its skills come from the project the work is created in (a member project or the ordinary project).
watch(() => targetProject.value.id, async (id, _old, cleanup) => {
  let stale = false
  cleanup(() => { stale = true })
  place.value = { place: 'new', branch_name: '', base_branch: '', branch: '' }
  review.value = false
  reviewAutoFix.value = null
  projectSettings.value = null
  reviewers.value = []
  reviewSkills.value = []
  if (isGroupTask.value) return
  try {
    const settings = await gitApi.settings(id)
    if (!stale && id === targetProject.value.id) {
      projectSettings.value = settings as unknown as Partial<ProjectGitSettings>
      review.value = !!settings.auto_review
    }
  } catch { /* keep off */ }
  try {
    const value = await branchReviewEndpoints.getProjectsByProjectIdBranchReviewSkills({ params: { projectId: id } })
    if (!stale && id === targetProject.value.id && !isGroupTask.value) reviewSkills.value = value
  } catch { /* the review can run without a skill */ }
}, { immediate: true })
watch(defaultSkill, skill => {
  if (!skill) return
  for (const row of reviewers.value) if (!row.skillTouched && !row.choice.skill_id) row.choice.skill_id = skill
})
// Each reviewer owns its skill and context; closing the review block (or switching the work kind) clears the roster.
watch(reviewConfigured, visible => {
  reviewers.value = []
  if (!visible) reviewAutoFix.value = null
  else if (!reviewAutoFix.value && projectSettings.value) reviewAutoFix.value = defaultAutoFix(projectSettings.value)
  if (visible) addReviewer()
}, { immediate: true })

const placeReady = computed(() => isGroupTask.value || !where.value?.invalid)
const reviewReady = computed(() => !reviewConfigured.value || (reviewers.value.length > 0 && reviewers.value.every(row => !!row.choice.agent_id)))
const canSubmit = computed(() => {
  if (busy.value || !placeReady.value) return false
  if (effectiveKind.value === 'iterative') return !!goal.value.trim() && maxIterationsValue.value !== null && maxFixAttemptsValue.value !== null
  const hasTitle = !!(number.value.trim() || title.value.trim())
  return hasTitle && reviewReady.value && (effectiveKind.value === 'task' || !!agentId.value)
})

function errandReviewers(): ErrandReviewer[] {
  return reviewers.value.map(row => ({
    agent_id: row.choice.agent_id ?? '', model: row.choice.model ?? '', effort: row.choice.effort ?? '', skill_id: row.choice.skill_id ?? '',
    ...(row.choice.config && Object.keys(row.choice.config).length ? { config: row.choice.config } : {}),
    ...(row.choice.context?.trim() ? { context: row.choice.context.trim().slice(0, 20000) } : {}),
  }))
}

function iterativeInput(p: WorkPlace): IterativeTaskInput {
  const commands = checkCommands.value.split(/\r?\n/).map(line => line.trim()).filter(Boolean)
  const constraintsText = constraints.value.trim()
  const baseBranch = p.base_branch.trim()
  const input: IterativeTaskInput = {
    title: title.value.trim(), external_key: number.value.trim(),
    goal: goal.value.trim(),
    max_iterations: maxIterationsValue.value!,
    output_mode: outputMode.value,
    ...(constraintsText ? { constraints: constraintsText } : {}),
    ...(outputMode.value === 'code' && commands.length ? { check_commands: commands } : {}),
    ...(typeof maxFixAttemptsValue.value === 'number' ? { max_fix_attempts: maxFixAttemptsValue.value } : {}),
    pause_after_recon: pauseAfterRecon.value,
  }
  // A report only needs a base branch: the server creates a lightweight read-only slice without a task branch.
  if (outputMode.value === 'report') return baseBranch ? { ...input, base_branch: baseBranch } : input
  if (p.place === 'new') {
    const branchName = p.branch_name.trim()
    return { ...input, place: 'new', ...(branchName ? { branch_name: branchName } : {}), ...(baseBranch ? { base_branch: baseBranch } : {}) }
  }
  const branch = p.branch.trim()
  return { ...input, place: 'existing', ...(branch ? { branch } : {}), ...(baseBranch ? { base_branch: baseBranch } : {}) }
}

async function submit() {
  if (busy.value) return
  if (effectiveKind.value !== 'iterative' && !number.value.trim() && !title.value.trim()) {
    if (!placeReady.value) where.value?.openPicker()
    error.value = 'Укажите номер задачи или описание'
    return
  }
  if (isGroupTask.value && !groupBranchesConfirmed.value) {
    openGroupBranches(true)
    return
  }
  if (!canSubmit.value) {
    if (!placeReady.value) where.value?.openPicker()
    else if (effectiveKind.value === 'iterative') {
      if (!goal.value.trim()) error.value = 'Укажите цель итеративной задачи'
      else if (maxIterationsValue.value === null) error.value = 'Лимит итераций — целое число от 1 до 1000'
      else error.value = 'Число попыток ремонта — целое число от 0 до 50'
    }
    return
  }
  busy.value = true; error.value = ''
  try {
    const p = place.value
    if (effectiveKind.value === 'iterative') {
      const { task } = await workApi.iterativeTask(props.project.id, iterativeInput(p))
      emit('created', task, 'exec')
      goal.value = ''; constraints.value = ''; checkCommands.value = ''; maxFixAttempts.value = ''
      dismissMention()
    } else {
      const common = {
        title: title.value.trim(), external_key: number.value.trim(),
        ...(isGroupTask.value
          ? { repo_branches: groupRepoBranches.value.map(choice => ({ ...choice })) }
          : p.place === 'new'
            ? { place: 'new' as const, branch_name: p.branch_name, base_branch: p.base_branch }
            : { place: 'existing' as const, branch: p.branch, base_branch: p.base_branch }),
      }
      if (effectiveKind.value === 'errand') {
        const chosen = reviewConfigured.value ? errandReviewers() : []
        const first = chosen[0]
        const { task } = await workApi.errand(targetProject.value.id, { ...common, auto_review: review.value,
          ...(reviewConfigured.value && reviewAutoFix.value ? { review_auto_fix: reviewAutoFix.value } : {}),
          ...(first ? { review_agent: { agent_id: first.agent_id, model: first.model ?? '', effort: first.effort ?? '' }, review_reviewers: chosen } : {}),
          agent_id: agentId.value, policy: policy.value, ...launch() })
        emit('created', task, 'chat')
      } else {
        const { task } = await workApi.planTask(targetProject.value.id, common)
        emit('created', task, 'analysis')
      }
    }
    number.value = ''; title.value = ''
    if (!isGroupTask.value) place.value = { ...place.value, branch_name: '', branch: '' }
    if (isGroupTask.value) { groupRepoBranches.value = []; groupBranchesConfirmed.value = false }
  } catch (cause) { error.value = (cause instanceof Error ? cause.message : String(cause)).replace(/^Error:\s*/, '') }
  finally { busy.value = false }
}
</script>
<style scoped>
.nw { padding: var(--sp-3) var(--page-inset, var(--sp-4)); border-bottom: 1px solid var(--border); }
.nw-head { display: flex; align-items: center; flex-wrap: wrap; gap: 10px; margin-bottom: 8px; }
.nw-hint { min-width: 0; font-size: var(--fs-sm); color: var(--text-faint); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.nw-box { display: flex; flex-direction: column; gap: var(--sp-2); }
.nw-fields { display: flex; gap: var(--sp-2); }
.nw-number { flex: 0 0 150px; }
.nw-title { flex: 1; }
.nw-iterative { display: flex; flex-direction: column; gap: var(--sp-2); }
.nw-goal { position: relative; }
.nw-iterative-row { display: flex; align-items: flex-end; flex-wrap: wrap; gap: var(--sp-3); }
.nw-max-iterations { width: 120px; }
.nw-max-fix { width: 100px; }
.nw-field { display: flex; flex-direction: column; align-items: flex-start; gap: 4px; font-size: var(--fs-sm); color: var(--text-muted); }
.nw-field-hint { font-size: var(--fs-xs); color: var(--text-faint); }
.nw-iterative-options { display: flex; flex-direction: column; align-items: flex-start; gap: var(--sp-2); padding: var(--sp-2); border: 1px solid var(--border); border-radius: var(--radius-sm); background: var(--bg2); }
.nw-bar { display: flex; align-items: center; flex-wrap: wrap; gap: var(--sp-2); }
/* Two classes: the settings bar's own top padding (for under a composer) would otherwise win and lower it against the agent select. */
.nw-bar > .nw-settings { padding: 0; }
.nw-send { display: flex; align-items: center; flex-wrap: wrap; gap: var(--sp-2); margin-left: auto; }
.nw-reviewers { display: flex; flex-direction: column; gap: var(--sp-2); padding-top: var(--sp-1); }
.nw-review-head { display: flex; align-items: center; gap: var(--sp-2); }
.nw-review-title { flex: 1; min-width: 0; color: var(--text-muted); font-size: var(--fs-sm); }
.nw-reviewer { display: flex; flex-direction: column; gap: 6px; padding: 6px 8px; border: 1px solid var(--border); border-radius: var(--radius-sm); background: var(--bg2); }
.nw-reviewer-head { display: flex; align-items: flex-start; gap: var(--sp-2); min-width: 0; }
.nw-reviewer-agent { flex: 1; min-width: 0; }
.nw-reviewer-head > button { flex-shrink: 0; }
.nw-reviewer-fields { display: grid; grid-template-columns: minmax(130px, 170px) minmax(0, 1fr); gap: var(--sp-2); align-items: start; }
.nw-reviewer-skill, .nw-reviewer-context { min-width: 0; }
.nw-review-hint { color: var(--text-faint); font-size: var(--fs-xs); }
.nw-note { min-width: 0; overflow: hidden; text-overflow: ellipsis; font-size: var(--fs-sm); color: var(--text-faint); padding: 0 6px; white-space: nowrap; }
.nw-owner { width: 200px; }
@media (max-width: 760px) {
  .nw-hint { display: none; }
  .nw-fields { flex-wrap: wrap; }
  .nw-number { flex: 1 1 100%; }
  .nw-send { width: 100%; justify-content: flex-end; }
  .nw-reviewer-fields { grid-template-columns: 1fr; }
}
.nw-error { margin-top: 6px; font-size: var(--fs-sm); color: var(--danger-hover); white-space: pre-wrap; }
</style>
