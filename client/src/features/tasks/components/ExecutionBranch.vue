<template>
  <section class="execution-branch" :class="{ multitask: isMultitask }" aria-label="Ветка выполнения">
    <template v-if="isMultitask">
      <header class="branch-heading">
        <h3>Ветки репозиториев</h3>
        <span class="branch-spacer" />
        <span v-if="queuedRepos.length" class="branch-fixed">{{ queuedRepos.length }} {{ repoWord(queuedRepos.length) }}</span>
      </header>
      <p v-if="!queuedRepos.length" class="branch-empty">Добавьте шаги в очередь — репозитории появятся здесь.</p>
      <div v-else class="branch-table" role="table" aria-label="Ветки репозиториев очереди">
        <div class="branch-row branch-row-head" role="row">
          <span role="columnheader">Репозиторий</span>
          <span role="columnheader" class="branch-col-branch">Ветка выполнения</span>
        </div>
        <div v-for="repo in queuedRepos" :key="repo.id" class="branch-row" role="row" :data-repo-branch="repo.id">
          <div class="branch-repo" role="cell">
            <code class="branch-repo-key" :title="repo.name">{{ repo.key ? '@' + repo.key : repo.name }}</code>
            <span class="branch-repo-name">{{ repo.name }}</span>
          </div>
          <div class="branch-choice" role="cell">
            <WhereToWork
              :model-value="placeOf(repo)"
              :project-id="repo.id"
              ordinary
              :taken="takenByProject[repo.id] ?? {}"
              @update:model-value="updatePlace(repo.id, $event)"
            />
            <span v-if="takenWarning(repo)" class="branch-warning" role="alert" data-branch-taken>{{ takenWarning(repo) }}</span>
          </div>
        </div>
      </div>
    </template>
    <template v-else>
      <header class="branch-heading">
        <h3>Ветка выполнения</h3>
        <span class="branch-spacer" />
        <WhereToWork v-if="configurable" :model-value="modelValue" :project-id="task.project_id" ordinary :taken="taken" @update:model-value="$emit('update:modelValue', $event)" />
        <ChangeWorkBranch v-else-if="workspace?.status === 'ready' && !task.closed_at && task.status !== 'done'" :task="task" :workspace="workspace" :taken="taken" :locked-reason="lockedReason" @changed="changed" />
        <template v-else>
          <code :title="branch">{{ branch }}</code>
          <span class="branch-fixed">{{ workspace?.status === 'failed' ? 'Ошибка подготовки' : 'Закреплена за задачей' }}</span>
        </template>
      </header>
    </template>
  </section>
</template>

<script setup lang="ts">
import { computed, inject, ref, watch } from 'vue'
import ChangeWorkBranch from './ChangeWorkBranch.vue'
import type { MultitaskBranchChoice, Project, Task, Workspace } from '@contracts'
import WhereToWork, { type WorkPlace } from './WhereToWork.vue'
import { useWorkStore } from '../stores/work'
import { workspacesApi } from '../api'
import { TaskQueueKey } from '../composables/useTaskQueue'
import { slug } from '@shared/utils/slug'

const props = withDefaults(defineProps<{
  task: Task
  modelValue: WorkPlace
  workspace?: Workspace | null
  configurable: boolean
  lockedReason?: string
  multitask?: boolean
  repos?: Project[]
}>(), { multitask: false, repos: () => [] })
const emit = defineEmits<{
  'update:modelValue': [value: WorkPlace]
  'update:repoBranches': [choices: MultitaskBranchChoice[]]
  changed: [task: Task]
}>()

const isMultitask = computed(() => props.multitask || props.repos.length > 0)
const queue = inject(TaskQueueKey, null)
const work = useWorkStore()

async function changed(value: { task: Task; workspace: Workspace }) {
  const entry = work.entries.find(e => e.task.id === value.task.id)
  if (entry) { entry.task = value.task; entry.workspace = value.workspace }
  emit('changed', value.task)
  await work.load()
}
const taken = computed(() => Object.fromEntries(work.entries.filter(e => e.task.project_id === props.task.project_id && e.task.id !== props.task.id && e.workspace && e.workspace.status !== 'removed' && !e.task.closed_at).map(e => [e.workspace!.branch, e.task.title || e.task.key])))
const branch = computed(() => props.workspace?.branch || props.task.branch_name || 'Текущая ветка проекта')

const queuedRepos = computed<Project[]>(() => {
  if (!isMultitask.value || !queue) return []
  const ids: string[] = []
  for (const stage of queue.stages.value ?? []) {
    for (const session of stage.sessions ?? []) {
      const projectId = session.projectId
      if (projectId && !ids.includes(projectId)) ids.push(projectId)
    }
  }
  return ids.map(id => props.repos.find(repo => repo.id === id)).filter((repo): repo is Project => !!repo)
})

const commonBranchName = computed(() => {
  const task = props.task
  if (task.branch_name?.trim()) return task.branch_name.trim()
  const prefix = props.repos.find(repo => repo.git_settings?.branch_prefixes?.length)?.git_settings?.branch_prefixes?.[0] || 'feature'
  const name = slug(task.external_key || task.title || task.key || 'task').slice(0, 80) || 'task'
  return `${prefix.replace(/\/+$/, '')}/${name}`
})

const places = ref<Record<string, WorkPlace>>({})
function defaultPlace(repo: Project): WorkPlace {
  return { place: 'new', branch_name: commonBranchName.value, base_branch: repo.git_settings?.base_branch ?? '', branch: '' }
}
function savedPlace(repo: Project): WorkPlace | null {
  const choice = (props.task.repo_branches ?? []).find(item => item.project_id === repo.id)
  if (!choice) return null
  const fallback = defaultPlace(repo)
  if (choice.place === 'existing') {
    return { place: 'existing', branch: (choice.branch ?? choice.branch_name ?? '').replace(/^origin\//, ''), branch_name: '', base_branch: choice.base_branch ?? '' }
  }
  return {
    place: 'new',
    branch_name: choice.branch_name ?? choice.branch ?? fallback.branch_name,
    base_branch: choice.base_branch ?? fallback.base_branch,
    branch: '',
  }
}
function placeOf(repo: Project): WorkPlace {
  return places.value[repo.id] ?? savedPlace(repo) ?? defaultPlace(repo)
}
function serializeChoices(): MultitaskBranchChoice[] {
  return queuedRepos.value.map(repo => {
    const place = placeOf(repo)
    if (place.place === 'existing') {
      return { project_id: repo.id, place: 'existing', branch: place.branch.trim().replace(/^origin\//, '') }
    }
    return {
      project_id: repo.id,
      place: 'new',
      branch_name: place.branch_name.trim(),
      base_branch: place.base_branch.trim().replace(/^origin\//, ''),
    }
  })
}
function emitChoices() {
  if (isMultitask.value) emit('update:repoBranches', serializeChoices())
}
function updatePlace(projectId: string, value: WorkPlace) {
  places.value = { ...places.value, [projectId]: value }
  emitChoices()
}
watch([queuedRepos, () => props.task.repo_branches], ([repos]) => {
  const next: Record<string, WorkPlace> = {}
  for (const repo of repos) {
    const current = places.value[repo.id]
    next[repo.id] = current
      ? { ...current, base_branch: current.base_branch || repo.git_settings?.base_branch || '' }
      : savedPlace(repo) ?? defaultPlace(repo)
  }
  places.value = next
  emitChoices()
}, { immediate: true })

const workspacesByProject = ref<Record<string, Workspace[]>>({})
let workspacesLoad = 0
async function loadWorkspaces(ids: string[]) {
  if (typeof workspacesApi?.list !== 'function') return
  const revision = ++workspacesLoad
  const results = await Promise.all(ids.map(async id => {
    try { return [id, await workspacesApi.list(id)] as const }
    catch { return [id, [] as Workspace[]] as const }
  }))
  if (revision !== workspacesLoad) return
  const next: Record<string, Workspace[]> = {}
  for (const [id, list] of results) next[id] = list ?? []
  workspacesByProject.value = next
}
watch(() => queuedRepos.value.map(repo => repo.id).join(','), () => {
  if (!isMultitask.value) return
  const ids = queuedRepos.value.map(repo => repo.id)
  if (ids.length) void loadWorkspaces(ids)
}, { immediate: true })

const takenByProject = computed<Record<string, Record<string, string>>>(() => {
  const result: Record<string, Record<string, string>> = {}
  for (const repo of queuedRepos.value) {
    const map: Record<string, string> = {}
    for (const entry of work.entries) {
      if (entry.task.project_id !== repo.id || entry.task.id === props.task.id) continue
      const workspace = entry.workspace
      if (!workspace || workspace.status === 'removed' || entry.task.closed_at) continue
      map[workspace.branch.replace(/^origin\//, '')] = entry.task.title || entry.task.key
    }
    for (const workspace of workspacesByProject.value[repo.id] ?? []) {
      if (!workspace || workspace.status === 'removed') continue
      const key = workspace.branch.replace(/^origin\//, '')
      if (map[key]) continue
      const owner = work.entries.find(entry => entry.task.id === workspace.task_id)?.task
      map[key] = owner?.title || owner?.key || 'другая работа'
    }
    result[repo.id] = map
  }
  return result
})
function selectedBranch(repo: Project): string {
  const place = placeOf(repo)
  return (place.place === 'existing' ? place.branch : place.branch_name).trim().replace(/^origin\//, '')
}
function takenWarning(repo: Project): string {
  const branch = selectedBranch(repo)
  if (!branch) return ''
  const owner = takenByProject.value[repo.id]?.[branch]
  return owner ? `Ветка ${branch} уже занята: ${owner}` : ''
}
function validateChoices(): string {
  const choices = serializeChoices()
  for (const choice of choices) {
    const missing = choice.place === 'existing' ? !choice.branch?.trim() : !choice.branch_name?.trim()
    if (!missing) continue
    const repo = queuedRepos.value.find(item => item.id === choice.project_id)
    return `Укажите ветку выполнения для ${repo?.name ?? choice.project_id}`
  }
  return ''
}
function repoWord(count: number): string {
  const mod10 = count % 10, mod100 = count % 100
  if (mod10 === 1 && mod100 !== 11) return 'репозиторий'
  if (mod10 >= 2 && mod10 <= 4 && (mod100 < 12 || mod100 > 14)) return 'репозитория'
  return 'репозиториев'
}
defineExpose({ choices: serializeChoices, validate: validateChoices })
</script>

<style scoped>
.execution-branch { margin-bottom: 12px; padding: 6px 10px; border: 1px solid var(--border); border-radius: var(--radius); background: var(--bg2); }
.branch-heading { display: flex; align-items: center; gap: 8px; min-width: 0; }
.branch-heading h3 { flex-shrink: 0; font-size: var(--fs-xs); font-weight: 500; color: var(--text-muted); }
.branch-spacer { flex: 1; }
.branch-heading code { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: var(--fs-sm); color: var(--text); }
.branch-fixed { flex-shrink: 0; font-size: var(--fs-xs); color: var(--text-muted); }
.execution-branch.multitask { display: flex; flex-direction: column; gap: 8px; }
.branch-empty { margin: 0; font-size: var(--fs-sm); color: var(--text-muted); }
.branch-table { display: flex; flex-direction: column; gap: 4px; }
.branch-row { display: grid; grid-template-columns: minmax(120px, 1fr) minmax(0, 2fr); align-items: center; gap: 10px; padding: 4px 0; }
.branch-row + .branch-row { border-top: 1px solid var(--border); padding-top: 6px; }
.branch-row-head { font-size: var(--fs-xs); color: var(--text-faint); text-transform: uppercase; letter-spacing: 0.4px; }
/* The branch trigger is a .btn-sm: 12px padding + 1px border, so its content starts 13px inside the column. */
.branch-col-branch { padding-inline-start: 13px; }
.branch-repo { display: flex; flex-direction: column; gap: 2px; min-width: 0; }
.branch-repo-key { font-family: var(--font-mono); font-size: var(--fs-xs); color: var(--blue-hover); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.branch-repo-name { font-size: var(--fs-sm); color: var(--text); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.branch-choice { display: flex; align-items: center; flex-wrap: wrap; gap: 6px; min-width: 0; }
.branch-warning { font-size: var(--fs-xs); color: var(--warning-text); }
</style>
