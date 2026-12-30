<template>
  <div v-if="project" class="git-panel">
    <template v-if="section === 'agent'">
      <GitAgentFields
        :model-value="gitSettings" :inherited="inherited" :source="inheritedSources.git_agent_id"
        :fallback="project.kind === 'group' ? 'Агент по умолчанию каждого проекта' : 'Агент по умолчанию'" @update:model-value="change"
      />
      <GitAgentFields
        kind="conflict" :model-value="gitSettings" :inherited="inherited" :source="inheritedSources.conflict_agent_id"
        fallback="Как агент для коммитов" @update:model-value="change"
      />
      <ConflictBehaviorFields
        :model-value="gitSettings" :inherited="inherited" :source="inheritedSources.conflict_mode"
        :auto-source="inheritedSources.conflict_auto_start" @update:model-value="change"
      />
    </template>
    <template v-else-if="section === 'review-agent'">
      <GitAgentFields
        kind="review" :model-value="gitSettings" :inherited="inherited" :source="inheritedSources.review_agent_id"
        :fallback="project.kind === 'group' ? 'Агент по умолчанию каждого проекта' : 'Агент по умолчанию'" @update:model-value="change"
      />
      <GitAgentFields
        kind="fixer" :model-value="gitSettings" :inherited="inherited" :source="inheritedSources.fixer_agent_id"
        fallback="Как агент для ревью" @update:model-value="change"
      />
      <GitSettingsFields
        :model-value="gitSettings" section="review" :inherited="inherited" :sources="inheritedSources" :group="project.kind === 'group'" @update:model-value="change"
      />
      <CodeReviewAutoFixFields
        :model-value="gitSettings" :inherited="inherited" :sources="inheritedSources" @update:model-value="change"
      />
    </template>
    <template v-else-if="prepTarget">
      <PreparationReviewBehaviorFields
        :target="prepTarget" :model-value="gitSettings" :inherited="inherited" :sources="inheritedSources" @update:model-value="change"
      />
    </template>
    <template v-else-if="section === 'queue'">
      <h3 class="settings-section">Выполнение шагов</h3>
      <GitAgentFields
        kind="queue" :model-value="gitSettings" :inherited="inherited"
        :source="inheritedSources.queue_agent_id"
        :fallback="project.kind === 'group' ? 'Агент по умолчанию каждого проекта' : 'Агент по умолчанию'" @update:model-value="change"
      />
      <h3 class="settings-section">Оркестратор очереди</h3>
      <GitAgentFields
        kind="orchestrator" :model-value="gitSettings" :inherited="inherited"
        :source="inheritedSources.orchestrator_agent_id" :enabled-source="inheritedSources.orchestrator_enabled"
        :fallback="project.kind === 'group' ? 'Агент по умолчанию каждого проекта' : 'Агент по умолчанию'" @update:model-value="change"
      />
    </template>
    <div v-else-if="section === 'review-skills'" class="review-default">
      <div class="review-default-row">
        <span>Скилл по умолчанию</span>
        <AppSelect class="review-default-select" label="Скилл по умолчанию" size="sm" block :popup-min-width="180" :popup-max-width="240" :model-value="defaultSkill"
          :options="skillOptions" @update:model-value="change({ ...gitSettings, review_skill_id: $event })" />
      </div>
      <span class="review-default-hint">Подставляется при открытии формы ревью.</span>
    </div>
    <GitSettingsFields
      v-else-if="section === 'branches' || section === 'mr' || section === 'workspace-files' || section === 'workspace-setup'"
      :model-value="gitSettings" :section="section" :branches="branchNames" :members="members" :members-note="membersNote"
      :inherited="inherited" :sources="inheritedSources" :group="project.kind === 'group'" @update:model-value="change"
    />
    <p v-if="error" role="alert" class="git-error">{{ error }}</p>
    <SaveStatus :state="saveState" />
  </div>
</template>

<script setup lang="ts">
import { branchReviewEndpoints } from '@features/branch-review'
import { onSettingsChanged } from '@features/settings'
import { onServerEvent } from '@core/api/events'
import AppSelect from '@shared/ui/AppSelect.vue'
import { codeEndpoints } from '@features/code'
import { projectsEndpoints } from '../api'

import { computed, onBeforeUnmount, ref, watch } from 'vue'
import type { ProjectGitSettings } from '@contracts'
import { useAppStore } from '@core/stores/app'
import SaveStatus, { type SaveState } from '@shared/ui/SaveStatus.vue'
import { errorText } from '@shared/utils/errorText'
import { useProjectsStore } from '../stores/projects'
import GitSettingsFields from './GitSettingsFields.vue'
import GitAgentFields from './GitAgentFields.vue'
import ConflictBehaviorFields from './ConflictBehaviorFields.vue'
import CodeReviewAutoFixFields from './CodeReviewAutoFixFields.vue'
import PreparationReviewBehaviorFields from './PreparationReviewBehaviorFields.vue'

type Section = 'review-skills' | 'branches' | 'mr' | 'agent' | 'review-agent' | 'queue' | 'workspace-files' | 'workspace-setup' | 'plan-review' | 'architecture-review' | 'qa-review'
const PREP_TARGETS: Partial<Record<Section, 'plan' | 'architecture' | 'qa'>> = {
  'plan-review': 'plan',
  'architecture-review': 'architecture',
  'qa-review': 'qa',
}
/** One page of the project or group settings kept in the git settings: git agents, the review and fixer agents, workspace, branches, merge requests or the queue. Saves as you edit. */
const props = defineProps<{ projectId: string; section: Section }>()
const prepTarget = computed(() => PREP_TARGETS[props.section])
const app = useAppStore(), projects = useProjectsStore()
const project = computed(() => projects.byId(props.projectId))

const gitSettings = ref<ProjectGitSettings>({})
const inherited = ref<ProjectGitSettings>({}), inheritedSources = ref<Record<string, string>>({})
const error = ref('')
const branchNames = ref<string[]>([])
const members = ref<{ value: string; login: string; name: string }[]>([]), membersNote = ref('')
const saveState = ref<SaveState>('idle')
const reviewSkills = ref<{ id: string; title: string }[]>([])
const skillOptions = computed(() => [{ value: '', label: 'Не задан' }, ...reviewSkills.value.map(s => ({ value: s.id, label: s.title }))])
const defaultSkill = computed(() => reviewSkills.value.find(s => s.id === gitSettings.value.review_skill_id)?.id ?? '')
let skillRequest = 0
// Typing in a text field saves after a pause; a click saves at once. A pending save is flushed on leaving.
let timer: ReturnType<typeof setTimeout> | undefined, pending: (() => Promise<void>) | undefined
function hasPendingEdits(): boolean {
  return timer !== undefined || pending !== undefined || saveState.value === 'saving'
}
async function loadReviewSkills() {
  const request = ++skillRequest, id = props.projectId
  if (props.section !== 'review-skills') return
  try {
    const skills = await branchReviewEndpoints.getProjectsByProjectIdBranchReviewSkills({ params: { projectId: id } })
    if (request === skillRequest) reviewSkills.value = skills
  } catch (cause) { if (request === skillRequest) error.value = errorText(cause) }
}
watch(() => [props.projectId, props.section], () => { reviewSkills.value = []; void loadReviewSkills() }, { immediate: true })
onBeforeUnmount(onServerEvent(event => { if (event.type === 'library_changed') void loadReviewSkills() }))

type LegacyGitSettings = ProjectGitSettings & { review_agent_policy?: string }
/** Older projects kept the fixer permissions in `review_agent_policy`; show them in the fixer field. */
function normalizeSettings(raw: ProjectGitSettings | undefined): ProjectGitSettings {
  const next = { ...raw } as LegacyGitSettings
  if (next.review_agent_policy !== undefined) {
    if (next.fixer_agent_policy === undefined) next.fixer_agent_policy = next.review_agent_policy
    delete next.review_agent_policy
  }
  return next
}
watch(() => props.projectId, () => {
  if (!hasPendingEdits()) gitSettings.value = normalizeSettings(project.value?.git_settings)
}, { immediate: true })
watch(() => project.value?.git_settings, value => {
  if (!hasPendingEdits()) gitSettings.value = normalizeSettings(value)
}, { deep: true })
watch(() => project.value?.group_id, () => { void loadInheritedSettings() })

let inheritedRequest = 0
async function loadInheritedSettings(): Promise<boolean> {
  const p = project.value
  const projectId = props.projectId
  if (!p || props.section === 'review-skills') return false
  const request = ++inheritedRequest
  try {
    const group = p.group_id
    const data = await (group ? projectsEndpoints.gitSettings({ params: { id: group } }) : projectsEndpoints.getProjectsGitDefaults({ params: {} }))
    if (p.id !== projectId || request !== inheritedRequest) return false
    inherited.value = data.values
    // The group's own values come back from its endpoint as «project».
    inheritedSources.value = Object.fromEntries(Object.entries(data.sources).map(([key, source]) => [key, source === 'project' ? 'group' : source]))
    return true
  } catch (cause) {
    if (p.id === projectId && request === inheritedRequest) error.value = errorText(cause)
    return false
  }
}

watch(() => [props.projectId, props.section], async () => {
  const p = project.value
  error.value = ''
  if (!p || props.section === 'review-skills') return
  if (!await loadInheritedSettings() || p.id !== props.projectId) return
  try {
    // Only a project has a repository to list branches from.
    if (props.section === 'branches' && p.kind === 'project') {
      const list = await codeEndpoints.getProjectsByProjectIdGitBranches({ params: { projectId: p.id }, query: {} })
      if (p.id === props.projectId) branchNames.value = [...new Set(list.map(b => b.name))]
    }
    // Reviewers are picked from the people the code host knows for this repository; without a host they are typed.
    if (props.section === 'mr' && p.kind === 'project') {
      try {
        const list = await projectsEndpoints.getProjectsByIdHostMembers({ params: { id: p.id } })
        if (p.id === props.projectId) { members.value = list; membersNote.value = '' }
      } catch (cause) { if (p.id === props.projectId) { members.value = []; membersNote.value = 'Список участников недоступен (' + errorText(cause) + ') — выбрать людей можно только при рабочем подключении к хостингу.' } }
    }
  } catch (cause) { if (p.id === props.projectId) error.value = errorText(cause) }
}, { immediate: true })

const stopSettings = onSettingsChanged(event => {
  if (!event.areas.some(area => area === 'git_settings' || area === 'roles' || area === 'queue')) return
  const p = project.value
  if (!p) return
  const ownScope = p.kind === 'group' ? 'group' : 'project'
  const ownChanged = event.scope === ownScope && event.targetId === p.id
  const inheritedChanged = event.scope === 'global'
    || (p.kind === 'project' && !!p.group_id && event.scope === 'group' && event.targetId === p.group_id)
  if (ownChanged && !hasPendingEdits()) {
    gitSettings.value = normalizeSettings(project.value?.git_settings)
  }
  if (inheritedChanged) void loadInheritedSettings()
})
function change(value: ProjectGitSettings) {
  gitSettings.value = value
  const id = props.projectId
  pending = () => save(id, value)
  clearTimeout(timer)
  saveState.value = 'pending'
  timer = setTimeout(flush, 600)
}
function flush() { clearTimeout(timer); const run = pending; pending = undefined; return run?.() }
async function save(id: string, value: ProjectGitSettings) {
  saveState.value = 'saving'
  try { await projects.update(id, { git_settings: value }); saveState.value = 'saved' }
  catch (e) { saveState.value = 'idle'; app.toast(errorText(e), 'error') }
}
onBeforeUnmount(() => { stopSettings(); void flush() })
</script>

<style scoped>
.git-panel { display: flex; flex-direction: column; gap: 12px; max-width: 720px; }
.settings-section { margin: 12px 0 0; font-size: var(--fs-xs); font-weight: 600; text-transform: uppercase; letter-spacing: 0.05em; color: var(--text-muted); }
.settings-section:first-child { margin-top: 0; }
.git-error { font-size: var(--fs-sm); color: var(--danger-hover); }
.review-default { display: flex; flex-direction: column; gap: var(--sp-1); }
.review-default-row { display: flex; align-items: center; flex-wrap: wrap; gap: var(--sp-2); font-size: var(--fs-sm); }
.review-default-select { max-width: min(180px, 100%); }
.review-default-hint { font-size: var(--fs-xs); color: var(--text-faint); }
</style>
