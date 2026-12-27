<template>
  <form class="nw" @submit.prevent="submit">
    <div class="nw-head">
      <AppSegmented :model-value="effectiveKind" :options="kindOptions" label="Что создать" @update:model-value="kind = $event as 'errand' | 'task'" />
      <span class="nw-hint">{{ isGroupTask ? '📋 Задача с планом для группы. Поручения — для проектов группы.' : effectiveKind === 'errand' ? 'Сразу к делу, без анализа и плана. Подробности напишете агенту в чате.' : 'Анализ, план и очередь шагов.' }}</span>
    </div>
    <div class="nw-box">
      <div class="nw-fields">
        <AppInput v-model="number" class="nw-number" mono placeholder="Номер задачи" aria-label="Номер задачи" maxlength="100" :disabled="busy" />
        <AppInput
          v-model="title" class="nw-title" block aria-label="Описание" maxlength="300" :disabled="busy"
          :placeholder="effectiveKind === 'errand' ? 'Что нужно сделать? Например: поправить вёрстку в профиле' : 'Описание задачи'"
        />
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
          <WhereToWork v-else ref="where" v-model="place" :project-id="targetProject.id" ordinary :taken="takenFor(targetProject.id)" />
          <AppSwitch v-if="effectiveKind === 'errand'" v-model="review" :title="review ? 'После выполнения агент-ревьюер проверит изменения' : 'Без автоматического ревью агентом'">Ревью</AppSwitch>
          <AppButton type="submit" variant="blue" size="sm" :disabled="!canSubmit">{{ busy ? 'Создаю…' : effectiveKind === 'errand' ? '⚡ Поручить' : 'Создать задачу' }}</AppButton>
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
import { computed, ref, watch } from 'vue'
import type { Agent, CodeReviewerChoice, ErrandReviewer, MultitaskBranchChoice, Project, Task } from '@contracts'
import { AgentSettingsBar, ReviewAgentBar, useAgentLaunchOptions, type ReviewAgentPick } from '@features/agent-chat'
import { branchReviewEndpoints } from '@features/branch-review'
import { gitApi } from '@features/code'
import AppButton from '@shared/ui/AppButton.vue'
import AppSelect from '@shared/ui/AppSelect.vue'
import FormField from '@shared/ui/FormField.vue'
import { workApi } from '../api'
import { useWorkStore } from '../stores/work'
import WhereToWork, { type WorkPlace } from './WhereToWork.vue'
import GroupBranchesModal from './GroupBranchesModal.vue'

const props = defineProps<{ project: Project; members: Project[]; agents: Agent[]; defaultAgentId?: string | null }>()
const emit = defineEmits<{ created: [task: Task, tab: string] }>()
const work = useWorkStore()
const isGroup = computed(() => props.project.kind === 'group')
const kind = ref<'errand' | 'task'>(localStorage.getItem('work.newKind') === 'task' ? 'task' : 'errand')
watch(kind, value => localStorage.setItem('work.newKind', value))
const number = useDraft(() => `project:${props.project.id}:new-work:number`, () => ''), title = useDraft(() => `project:${props.project.id}:new-work:title`, () => ''), owner = useDraft(() => `project:${props.project.id}:new-work:owner`, () => ''), busy = ref(false), error = ref('')
const groupRepos = computed(() => props.members.filter(member => member.kind === 'project'))
const ownerProject = computed(() => isGroup.value && owner.value ? props.members.find(member => member.id === owner.value) ?? null : null)
const targetProject = computed<Project>(() => ownerProject.value ?? props.project)
const isGroupTask = computed(() => targetProject.value.kind === 'group')
/** The group itself has only task plans; errands are created for a project of the group. */
const errandAvailable = computed(() => !isGroup.value || groupRepos.value.length > 0)
const effectiveKind = computed<'errand' | 'task'>(() => kind.value === 'errand' && errandAvailable.value ? 'errand' : 'task')
const kindOptions = computed(() => [
  { value: 'errand', label: '⚡ Поручение', ...(!errandAvailable.value ? { disabled: true, title: 'В группе нет проектов' } : {}) },
  { value: 'task', label: '📋 Задача с планом' },
])
watch([kind, () => props.project.id, () => props.members.map(member => member.id).join(',')], () => {
  if (!isGroup.value || kind.value !== 'errand' || ownerProject.value) return
  const first = groupRepos.value[0]
  if (first) owner.value = first.id
}, { immediate: true })
const targetDefaultAgentId = computed(() => targetProject.value.kind === 'project' ? targetProject.value.default_agent_id ?? props.defaultAgentId : props.defaultAgentId)

// Errand: who does it and how — chosen every time, starting from the project's agent and its own settings.
const agentId = ref(''), policy = ref('allow-all'), review = ref(false)
type ReviewerRow = { id: number; choice: CodeReviewerChoice; skillTouched: boolean }
const reviewers = ref<ReviewerRow[]>([])
let nextReviewerId = 0
const reviewSkills = ref<{ id: string; title: string; origin?: string; is_default?: boolean }[]>([])
const originLabels: Record<string, string> = { direct: 'проект', group: 'группа', global: 'везде' }
const defaultSkill = computed(() => reviewSkills.value.find(s => s.is_default)?.id ?? '')
const skillOptions = computed(() => [{ value: '', label: 'Без скилла' },
  ...reviewSkills.value.map(s => ({ value: s.id, label: s.origin ? `${s.title} · ${originLabels[s.origin] ?? s.origin}` : s.title }))])
const reviewConfigured = computed(() => effectiveKind.value === 'errand' && review.value && !isGroupTask.value)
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
  reviewers.value = []
  reviewSkills.value = []
  if (isGroupTask.value) return
  try {
    const settings = await gitApi.settings(id)
    if (!stale && id === targetProject.value.id) review.value = !!settings.auto_review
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
  if (visible) addReviewer()
}, { immediate: true })

const placeReady = computed(() => isGroupTask.value || !where.value?.invalid)
const reviewReady = computed(() => !reviewConfigured.value || (reviewers.value.length > 0 && reviewers.value.every(row => !!row.choice.agent_id)))
const canSubmit = computed(() => !busy.value && !!(number.value.trim() || title.value.trim()) && placeReady.value && reviewReady.value
  && (effectiveKind.value === 'task' || !!agentId.value))

function errandReviewers(): ErrandReviewer[] {
  return reviewers.value.map(row => ({
    agent_id: row.choice.agent_id ?? '', model: row.choice.model ?? '', effort: row.choice.effort ?? '', skill_id: row.choice.skill_id ?? '',
    ...(row.choice.config && Object.keys(row.choice.config).length ? { config: row.choice.config } : {}),
    ...(row.choice.context?.trim() ? { context: row.choice.context.trim().slice(0, 20000) } : {}),
  }))
}

async function submit() {
  if (busy.value) return
  if (!number.value.trim() && !title.value.trim()) {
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
    return
  }
  busy.value = true; error.value = ''
  try {
    const p = place.value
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
        ...(first ? { review_agent: { agent_id: first.agent_id, model: first.model ?? '', effort: first.effort ?? '' }, review_reviewers: chosen } : {}),
        agent_id: agentId.value, policy: policy.value, ...launch() })
      emit('created', task, 'chat')
    } else {
      const { task } = await workApi.planTask(targetProject.value.id, common)
      emit('created', task, 'analysis')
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
