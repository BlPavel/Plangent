<template>
  <div v-if="isGroup" class="repo-links">
    <div class="repo-links-head">
      <p class="repo-links-hint">
        Связка задаёт направление <code>upstream → target</code> внутри группы: какие файлы скопировать в target-worktree
        перед стартом, откуда взять окружение upstream и какие команды выполнить после его этапа и перед Finish.
      </p>
      <AppButton variant="primary" size="sm" :disabled="loading" data-action="add-link" @click="openCreate">+ Добавить связку</AppButton>
    </div>

    <div v-if="listError" class="repo-links-status">
      <p class="repo-links-error" role="alert">{{ listError }}</p>
      <AppButton variant="ghost" size="sm" @click="reload">Повторить</AppButton>
    </div>

    <div v-else class="repo-links-list">
      <div v-if="loading && !links.length" class="repo-links-loading">Загрузка...</div>
      <AppEmptyState v-else-if="!links.length" small>
        Связок пока нет. Нажмите «+ Добавить связку», чтобы создать первую.
      </AppEmptyState>
      <AppItemCard v-for="link in links" :key="link.id" :data-link-id="link.id">
        <template #title>
          <span data-link-title>{{ projectName(link.upstream_project_id) }} → {{ projectName(link.target_project_id) }}</span>
          <AppBadge v-if="link.copy_files.length">{{ link.copy_files.length }} {{ rulesWord(link.copy_files.length) }}</AppBadge>
        </template>
        <template #subtitle>
          <span class="link-hooks">{{ hookSummary(link) }}</span>
        </template>
        <template #actions>
          <AppButton variant="ghost" size="sm" data-action="edit" :disabled="busyIds.has(link.id)" @click="openEdit(link)">Изменить</AppButton>
          <AppButton variant="danger-ghost" size="sm" data-action="delete" :disabled="busyIds.has(link.id)" @click="remove(link)">Удалить</AppButton>
        </template>
      </AppItemCard>
    </div>

    <AppModal
      v-model="showModal"
      size="large"
      :title="editingId ? 'Изменить связку' : 'Новая связка'"
      confirm-label="Сохранить"
      @confirm="save"
    >
      <FormField v-model="form.upstream_project_id" label="Upstream-репозиторий" type="select" :disabled="saving">
        <option value="">— выбрать —</option>
        <option v-for="p in members" :key="p.id" :value="p.id">{{ p.name }}</option>
      </FormField>
      <FormField v-model="form.target_project_id" label="Target-репозиторий" type="select" :disabled="saving">
        <option value="">— выбрать —</option>
        <option v-for="p in members" :key="p.id" :value="p.id">{{ p.name }}</option>
      </FormField>

      <section class="copy-files">
        <div class="copy-files-head">
          <span class="copy-files-title">Правила копирования файлов (copy_files)</span>
          <AppButton variant="ghost" size="sm" data-action="add-rule" :disabled="saving" @click="addRule">+ Правило</AppButton>
        </div>
        <div v-for="(rule, index) in form.copy_files" :key="index" class="copy-rule" data-rule-row>
          <FormField v-model="rule.from" label="Откуда (from)" placeholder="contracts/*.d.ts" :disabled="saving" />
          <FormField v-model="rule.to" label="Куда (to)" placeholder="src/contracts/" :disabled="saving" />
          <div class="copy-rule-cleanup">
            <AppCheckbox
              :model-value="!!rule.cleanup"
              label="cleanup — временный файл, удалить перед Finish"
              :disabled="saving"
              @update:model-value="rule.cleanup = $event"
            />
          </div>
          <AppButton
            variant="danger-ghost"
            size="sm"
            data-action="remove-rule"
            title="Удалить правило"
            :disabled="saving"
            @click="removeRule(index)"
          >Убрать</AppButton>
        </div>
        <p v-if="!form.copy_files.length" class="copy-files-empty">Правил копирования пока нет.</p>
      </section>

      <FormField
        v-model="form.after_complete"
        label="after_complete"
        type="textarea"
        :rows="2"
        mono
        :disabled="saving"
        placeholder="Команда в upstream после завершения его этапа"
      />
      <FormField
        v-model="form.before_start"
        label="before_start"
        type="textarea"
        :rows="2"
        mono
        :disabled="saving"
        placeholder="Команда в target после подготовки и копирования файлов"
      />
      <FormField
        v-model="form.before_finish"
        label="before_finish"
        type="textarea"
        :rows="2"
        mono
        :disabled="saving"
        placeholder="Команда в target перед Finish"
      />

      <p v-if="formError" class="repo-links-error" role="alert">{{ formError }}</p>
    </AppModal>
  </div>
</template>

<script setup lang="ts">
import { computed, onMounted, ref, watch } from 'vue'
import type { GroupRepoLink, GroupRepoLinkCopyRule, GroupRepoLinkInput, Project } from '@contracts'
import { AppBadge, AppButton, AppCheckbox, AppEmptyState, AppItemCard, AppModal, FormField } from '@shared/ui'
import { errorText } from '@shared/utils/errorText'
import { repoLinksEndpoints } from '../api'
import { useProjectsStore } from '../stores/projects'

interface RepoLinkForm {
  upstream_project_id: string
  target_project_id: string
  copy_files: GroupRepoLinkCopyRule[]
  after_complete: string
  before_start: string
  before_finish: string
}

const props = defineProps<{ project: Project }>()
const projectsStore = useProjectsStore()

const isGroup = computed(() => props.project.kind === 'group')
const links = ref<GroupRepoLink[]>([])
const loading = ref(true)
const listError = ref('')
const busyIds = ref(new Set<string>())
const members = computed(() => isGroup.value ? projectsStore.members(props.project.id) : [])

const showModal = ref(false)
const editingId = ref<string | null>(null)
const saving = ref(false)
const formError = ref('')
const form = ref<RepoLinkForm>(emptyForm())

function emptyForm(): RepoLinkForm {
  return {
    upstream_project_id: '',
    target_project_id: '',
    copy_files: [],
    after_complete: '',
    before_start: '',
    before_finish: '',
  }
}

function projectName(id: string): string {
  const project = projectsStore.byId?.(id) ?? members.value.find(p => p.id === id)
  return project?.name ?? id
}

function rulesWord(count: number): string {
  const mod10 = count % 10, mod100 = count % 100
  if (mod10 === 1 && mod100 !== 11) return 'правило'
  if (mod10 >= 2 && mod10 <= 4 && (mod100 < 12 || mod100 > 14)) return 'правила'
  return 'правил'
}

function hookSummary(link: GroupRepoLink): string {
  const hooks = [
    link.after_complete ? 'after_complete' : '',
    link.before_start ? 'before_start' : '',
    link.before_finish ? 'before_finish' : '',
  ].filter(Boolean)
  return hooks.length ? `Хуки: ${hooks.join(', ')}` : 'Хуки не заданы'
}

let loadRevision = 0
async function reload() {
  if (!isGroup.value) { loading.value = false; return }
  const revision = ++loadRevision
  loading.value = true
  listError.value = ''
  try {
    const list = await repoLinksEndpoints.list({ params: { groupId: props.project.id } })
    if (revision === loadRevision) links.value = list
  } catch (error) {
    if (revision === loadRevision) {
      links.value = []
      listError.value = errorText(error)
    }
  } finally {
    if (revision === loadRevision) loading.value = false
  }
}

onMounted(() => { void reload() })
watch(() => [props.project.id, props.project.kind], () => {
  links.value = []
  void reload()
})

function openCreate() {
  editingId.value = null
  form.value = emptyForm()
  formError.value = ''
  showModal.value = true
}

function openEdit(link: GroupRepoLink) {
  editingId.value = link.id
  form.value = {
    upstream_project_id: link.upstream_project_id,
    target_project_id: link.target_project_id,
    copy_files: link.copy_files.map(rule => ({ from: rule.from, to: rule.to, cleanup: !!rule.cleanup })),
    after_complete: link.after_complete,
    before_start: link.before_start,
    before_finish: link.before_finish,
  }
  formError.value = ''
  showModal.value = true
}

function addRule() {
  form.value.copy_files.push({ from: '', to: '', cleanup: false })
}

function removeRule(index: number) {
  form.value.copy_files.splice(index, 1)
}

function buildInput(): GroupRepoLinkInput | null {
  const current = form.value
  if (!current.upstream_project_id || !current.target_project_id) {
    formError.value = 'Выберите upstream- и target-репозиторий'
    return null
  }
  if (current.upstream_project_id === current.target_project_id) {
    formError.value = 'Upstream и target должны быть разными репозиториями'
    return null
  }
  const copyFiles: GroupRepoLinkCopyRule[] = []
  for (const [index, rule] of current.copy_files.entries()) {
    const from = rule.from.trim(), to = rule.to.trim()
    if (!from && !to) continue
    if (!from || !to) {
      formError.value = `Правило ${index + 1}: укажите from и to`
      return null
    }
    copyFiles.push({ from, to, ...(rule.cleanup ? { cleanup: true } : {}) })
  }
  return {
    upstream_project_id: current.upstream_project_id,
    target_project_id: current.target_project_id,
    copy_files: copyFiles,
    after_complete: current.after_complete,
    before_start: current.before_start,
    before_finish: current.before_finish,
  }
}

async function save() {
  if (saving.value) return
  formError.value = ''
  const input = buildInput()
  if (!input) return
  saving.value = true
  try {
    if (editingId.value) {
      const updated = await repoLinksEndpoints.update({
        params: { groupId: props.project.id, linkId: editingId.value },
        body: input,
      })
      links.value = links.value.map(link => link.id === updated.id ? updated : link)
    } else {
      const created = await repoLinksEndpoints.create({
        params: { groupId: props.project.id },
        body: input,
      })
      links.value = [...links.value, created]
    }
    showModal.value = false
  } catch (error) {
    formError.value = errorText(error)
  } finally {
    saving.value = false
  }
}

async function remove(link: GroupRepoLink) {
  if (busyIds.value.has(link.id)) return
  busyIds.value.add(link.id)
  listError.value = ''
  try {
    await repoLinksEndpoints.remove({ params: { groupId: props.project.id, linkId: link.id } })
    links.value = links.value.filter(item => item.id !== link.id)
  } catch (error) {
    listError.value = errorText(error)
  } finally {
    busyIds.value.delete(link.id)
  }
}
</script>

<style scoped>
.repo-links { display: flex; flex-direction: column; gap: var(--sp-4); max-width: 760px; }
.repo-links-head { display: flex; align-items: flex-start; justify-content: space-between; gap: var(--sp-3); flex-wrap: wrap; }
.repo-links-hint { flex: 1 1 360px; margin: 0; font-size: var(--fs-sm); color: var(--text-muted); }
.repo-links-status { display: flex; flex-direction: column; align-items: flex-start; gap: var(--sp-2); }
.repo-links-error { margin: 0; font-size: var(--fs-sm); color: var(--danger-hover); }
.repo-links-list { display: flex; flex-direction: column; gap: var(--sp-2); }
.repo-links-loading { font-size: var(--fs-sm); color: var(--text-muted); }
.link-hooks { font-size: var(--fs-xs); color: var(--text-faint); }
.copy-files { display: flex; flex-direction: column; gap: var(--sp-2); }
.copy-files-head { display: flex; align-items: center; justify-content: space-between; gap: var(--sp-2); }
.copy-files-title { font-size: var(--fs-sm); font-weight: var(--fw-medium); color: var(--text-muted); }
.copy-files-empty { margin: 0; font-size: var(--fs-xs); color: var(--text-faint); }
.copy-rule { display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 1fr) auto; align-items: end; gap: var(--sp-2); padding: var(--sp-2); border: 1px solid var(--border); border-radius: var(--radius-sm); background: var(--bg); }
.copy-rule-cleanup { grid-column: 1 / -1; }
</style>
