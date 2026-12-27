<template>
  <AppModal
    :model-value="modelValue"
    title="Ветки репозиториев"
    size="large"
    @update:model-value="$emit('update:modelValue', $event)"
  >
    <p v-if="!repos.length" class="gb-empty">В группе нет репозиториев.</p>
    <div v-else class="gb-list">
      <AppItemCard v-for="repo in repos" :key="repo.id" compact :selected="expanded === repo.id" :data-group-repo-branch="repo.id">
        <template #title>
          <span class="gb-title">
            <code v-if="repo.key" class="gb-key">@{{ repo.key }}</code>
            <span>{{ repo.name }}</span>
          </span>
        </template>
        <template #subtitle>
          <div v-if="repo.description?.trim()" class="gb-description" :title="repo.description">{{ repo.description }}</div>
          <div class="gb-branch"><IconGitBranch class="gb-icon" /><code>{{ summary(repo) }}</code></div>
        </template>
        <template #actions>
          <AppButton variant="subtle" size="sm" :aria-label="`${expanded === repo.id ? 'Свернуть' : 'Изменить ветку'} — ${repo.name}`" :aria-expanded="expanded === repo.id" @click="toggle(repo.id)">
            {{ expanded === repo.id ? 'Свернуть' : 'Изменить' }}
          </AppButton>
        </template>
        <div v-if="expanded === repo.id" class="gb-editor">
          <p v-if="error" class="gb-error" role="alert">{{ error }}</p>
          <p v-if="pending.has(repo.id)" class="gb-empty" role="status">Определяем ветку…</p>
          <WhereToWork
            v-else
            inline
            ordinary
            :model-value="placeOf(repo)"
            :project-id="repo.id"
            :taken="takenFor(repo.id)"
            @update:model-value="setPlace(repo.id, $event)"
          />
        </div>
      </AppItemCard>
    </div>
    <template #actions>
      <AppButton variant="ghost" @click="$emit('update:modelValue', false)">Отмена</AppButton>
      <AppButton variant="primary" :disabled="!repos.length || pending.size > 0" @click="confirm">{{ confirmLabel }}</AppButton>
    </template>
  </AppModal>
</template>

<script setup lang="ts">
import { ref, watch } from 'vue'
import type { MultitaskBranchChoice, Project } from '@contracts'
import AppModal from '@shared/ui/AppModal.vue'
import AppItemCard from '@shared/ui/AppItemCard.vue'
import AppButton from '@shared/ui/AppButton.vue'
import { IconGitBranch } from '@shared/ui/icons'
import { gitApi } from '@features/code'
import WhereToWork, { type WorkPlace } from './WhereToWork.vue'
import { useWorkStore } from '../stores/work'

const props = withDefaults(defineProps<{
  modelValue: boolean
  repos: Project[]
  initial?: MultitaskBranchChoice[]
  confirmLabel?: string
}>(), { initial: () => [], confirmLabel: 'Применить' })
const emit = defineEmits<{
  'update:modelValue': [value: boolean]
  confirm: [choices: MultitaskBranchChoice[]]
}>()
const work = useWorkStore()
const places = ref<Record<string, WorkPlace>>({})
const expanded = ref<string | null>(null)
const error = ref('')
const pending = ref(new Set<string>())
let loadGeneration = 0

function defaultPlace(repo: Project): WorkPlace {
  const base = repo.git_settings?.base_branch?.trim() ?? ''
  return { place: 'existing', branch_name: '', base_branch: base, branch: base.replace(/^origin\//, '') }
}
function fromChoice(repo: Project, choice: MultitaskBranchChoice): WorkPlace {
  if (choice.place === 'existing') {
    return { place: 'existing', branch: (choice.branch ?? choice.branch_name ?? '').replace(/^origin\//, ''), branch_name: '', base_branch: choice.base_branch ?? '' }
  }
  return {
    place: 'new',
    branch_name: choice.branch_name ?? choice.branch ?? '',
    base_branch: choice.base_branch ?? repo.git_settings?.base_branch ?? '',
    branch: '',
  }
}
async function loadDefaultBranch(repo: Project, generation: number) {
  const settings = await gitApi.settings(repo.id).catch(() => null)
  let base = settings?.base_branch?.trim() ?? ''
  if (!base) {
    const info = await gitApi.repository(repo.id, '').catch(() => null)
    if (!info?.detached) base = info?.branch?.trim() ?? ''
  }
  if (generation !== loadGeneration) return
  places.value[repo.id] = { ...places.value[repo.id], base_branch: base, branch: base.replace(/^origin\//, '') }
  pending.value.delete(repo.id)
}
function placeOf(repo: Project): WorkPlace {
  return places.value[repo.id] ?? defaultPlace(repo)
}
function setPlace(projectId: string, value: WorkPlace) {
  places.value = { ...places.value, [projectId]: value }
  error.value = ''
}
function reset() {
  const generation = ++loadGeneration
  pending.value = new Set()
  const next: Record<string, WorkPlace> = {}
  for (const repo of props.repos) {
    const choice = props.initial.find(item => item.project_id === repo.id)
    next[repo.id] = choice ? fromChoice(repo, choice) : defaultPlace(repo)
    if (!choice && !next[repo.id].branch) pending.value.add(repo.id)
  }
  places.value = next
  expanded.value = null
  error.value = ''
  for (const repo of props.repos) if (pending.value.has(repo.id)) void loadDefaultBranch(repo, generation)
}
function toggle(projectId: string) {
  expanded.value = expanded.value === projectId ? null : projectId
  error.value = ''
}
function summary(repo: Project): string {
  if (pending.value.has(repo.id)) return 'Определяем ветку…'
  const place = placeOf(repo)
  if (place.place === 'existing') return place.branch.trim() || 'выберите ветку'
  return `${place.branch_name.trim() || 'новая ветка'} от ${place.base_branch.trim() || 'базовой'}`
}
function takenFor(projectId: string): Record<string, string> {
  const result: Record<string, string> = {}
  for (const entry of work.entries) {
    if (entry.task.project_id !== projectId) continue
    const workspace = entry.workspace
    if (!workspace || workspace.status === 'removed' || entry.task.closed_at) continue
    result[workspace.branch.replace(/^origin\//, '')] = entry.task.title || entry.task.external_key || entry.task.key
  }
  return result
}
function serialize(): MultitaskBranchChoice[] {
  return props.repos.map(repo => {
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
function confirm() {
  if (!props.repos.length || pending.value.size) return
  for (const repo of props.repos) {
    const place = placeOf(repo)
    if (place.place === 'new' && (!place.branch_name.trim() || place.branch_name.trim().endsWith('/'))) {
      error.value = `Укажите имя новой ветки для ${repo.name}`
      expanded.value = repo.id
      return
    }
    if (place.place === 'existing') {
      const branch = place.branch.trim()
      const owner = takenFor(repo.id)[branch]
      if (!branch || owner) {
        error.value = owner ? `Ветка ${branch} уже используется в задаче «${owner}».` : `Выберите существующую ветку для ${repo.name}`
        expanded.value = repo.id
        return
      }
    }
  }
  error.value = ''
  emit('confirm', serialize())
  emit('update:modelValue', false)
}

watch(() => props.modelValue, open => {
  if (open) reset()
  else loadGeneration++
}, { immediate: true })
</script>

<style scoped>
.gb-empty { margin: 0; font-size: var(--fs-sm); color: var(--text-muted); }
.gb-list { display: flex; flex-direction: column; gap: var(--sp-2); }
.gb-title { display: flex; flex-wrap: wrap; align-items: baseline; gap: 0 var(--sp-2); min-width: 0; }
.gb-key { font-family: var(--font-mono); font-size: var(--fs-xs); color: var(--blue-hover); }
.gb-description { display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden; font-size: var(--fs-xs); }
.gb-branch { display: flex; align-items: baseline; gap: var(--sp-1); margin-top: var(--sp-1); color: var(--text); }
.gb-branch code { font-family: var(--font-mono); overflow-wrap: anywhere; }
.gb-icon { width: 1em; height: 1em; flex-shrink: 0; align-self: center; color: var(--blue-hover); }
.gb-editor { margin-top: var(--sp-2); border-top: 1px solid var(--border); padding-top: var(--sp-2); }
.gb-error { margin: 0; font-size: var(--fs-sm); color: var(--danger-hover); }
</style>
