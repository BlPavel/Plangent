<template>
  <div class="work-list">
    <NewWork :key="project.id" :project="project" :members="members" :agents="agents" :default-agent-id="defaultAgentId" @created="onCreated" />
    <div class="work-toolbar">
      <AppSegmented v-if="!isGroup" :model-value="kind" :options="kinds.map(k => ({ value: k.id, label: `${k.label} (${k.count})` }))" label="Фильтр по виду" @update:model-value="kind = $event as typeof kind" />
      <FormField v-if="isGroup" v-model="owner" type="select" size="sm" class="work-owner">
        <option value="">Все проекты</option>
        <option value="group">Только группа</option>
        <option v-for="m in members" :key="m.id" :value="m.id">📁 {{ m.name }}</option>
      </FormField>
      <span class="work-search"><AppInput v-model="search" size="sm" block placeholder="Номер или описание…" aria-label="Поиск" /></span>
    </div>

    <div class="work-groups">
      <p v-if="work.error" role="alert" class="work-error">{{ work.error }}</p>
      <div v-else-if="!entries.length && !work.loading" class="work-empty"><AppEmptyState title="Пока ничего нет" :description="isGroup ? 'Создайте задачу с планом — её можно вести по нескольким репозиториям группы.' : 'Поручите что-нибудь агенту или создайте задачу.'" /></div>
      <AppEmptyState v-else-if="!shown.length" small>Под фильтр ничего не подходит.</AppEmptyState>
      <section v-for="g in groups" :key="g.id" class="work-group">
        <h3 :class="{ clickable: g.id === 'done', attention: g.id === 'attention' }" @click="g.id === 'done' && (doneOpen = !doneOpen)">
          <span v-if="g.id === 'done'" class="caret">{{ doneOpen ? '▾' : '▸' }}</span>{{ g.title }} <span class="work-group-count">· {{ g.items.length }}</span>
        </h3>
        <template v-if="g.id !== 'done' || doneOpen">
          <AppItemCard
            v-for="e in g.items" :key="e.task.id" class="work-row" compact :interactive="!blocked(e)"
            :accent="workTone(e.state) === 'danger' ? 'danger' : e.state.group === 'attention' ? 'warning' : undefined"
            @click="open(e)"
          >
            <template #lead>
              <span class="work-kind" :class="e.task.kind" :title="e.task.kind === 'errand' ? 'Поручение' : 'Задача с планом'">{{ e.task.kind === 'errand' ? '⚡' : '📋' }}</span>
            </template>
            <template #title>
              <div class="work-line">
                <code v-if="e.task.external_key" class="work-number">{{ e.task.external_key }}</code>
                <span class="work-title">{{ e.task.title || (e.task.external_key ? '' : '—') }}</span>
                <AppBadge v-if="isGroup" :tone="e.task.project_id === project.id ? 'open' : 'neutral'">{{ e.task.project_id === project.id ? 'группа' : ownerName(e.task.project_id) }}</AppBadge>
              </div>
            </template>
            <template #subtitle>
              <div class="work-meta">
                <span v-if="isRemoving(e.task.id)" class="work-state" role="status"><i class="work-spin" />Удаляется…</span>
                <span v-else-if="closingEntry(e)" class="work-state" role="status"><i class="work-spin" />Закрывается…</span>
                <span v-else class="work-state" :class="{ live: e.state.agentWorking, 'is-attention': e.state.group === 'attention', 'is-failed': workTone(e.state) === 'danger' }">{{ workStatusText(e, draftStages(e)) }}</span>
                <span v-if="branchOf(e)" class="work-branch" :title="'Ветка: ' + branchOf(e)">⎇ {{ branchOf(e) }}</span>
                <span v-if="inMainFolder(e)" class="work-main-folder" title="Работа идёт в основной папке проекта">основная папка</span>
                <span v-if="e.task.kind !== 'errand' && e.state.counts.steps">шаги {{ e.state.counts.completed }}/{{ e.state.counts.steps }}</span>
                <span v-if="e.state.counts.remarks && e.state.group !== 'done'" class="work-remarks">💬 замечаний: {{ e.state.counts.remarks }}</span>
              </div>
            </template>
            <template #actions>
              <div class="work-stage" :title="stageTitle(e)">
                <span class="work-bars"><i v-for="(b, i) in bars(e)" :key="i" :class="b" /></span>
                <span class="work-stage-name">{{ stageName(e) }}</span>
              </div>
              <div class="work-actions">
                <template v-if="e.state.group !== 'done'">
                  <AppButton :variant="e.state.group === 'attention' ? 'primary' : 'subtle'" size="sm" :disabled="blocked(e)" @click.stop="open(e)">{{ actionLabel(e) }}</AppButton>
                </template>
                <template v-else>
                  <AppButton v-if="e.state.action === 'errand' && !isGroup" variant="subtle" size="sm" :disabled="blocked(e)" @click.stop="startFollowUp(e.task)">Поручение по этой</AppButton>
                  <AppButton v-else variant="subtle" size="sm" :disabled="blocked(e)" @click.stop="reopen(e.task)">Открыть снова</AppButton>
                </template>
                <span class="work-menu" @click.stop><AppMenu :items="rowMenu(e)" size="sm" title="Действия с работой" /></span>
              </div>
            </template>
          </AppItemCard>
        </template>
      </section>
    </div>

    <AppModal :model-value="!!editing" :title="editing?.kind === 'errand' ? 'Редактировать поручение' : 'Редактировать задачу'" :confirm-label="saving ? 'Сохранение…' : 'Сохранить'" @update:model-value="closeEditor" @confirm="saveEdit">
      <form ref="editForm" class="work-edit" @submit.prevent="saveEdit" @keydown.esc.stop="closeEditor">
        <FormField v-model="numberDraft" label="Номер задачи" placeholder="PROJ-123" maxlength="100" :disabled="saving" />
        <FormField v-model="titleDraft" label="Описание" placeholder="Что нужно сделать" maxlength="300" :disabled="saving" />
        <p v-if="editError" class="work-error" role="alert">{{ editError }}</p>
        <AppButton type="submit" hidden />
      </form>
    </AppModal>
    <AppModal :model-value="!!followUp" title="Поручение по этой работе" confirm-label="Поручить" @update:model-value="followUp = null" @confirm="submitFollowUp">
      <FormField v-model="followText" label="Что нужно сделать" placeholder="Что поправить после влития МР?" />
    </AppModal>
  </div>
</template>

<script setup lang="ts">
import AppInput from '@shared/ui/AppInput.vue'
import { AppBadge, AppEmptyState, AppItemCard, AppSegmented } from '@shared/ui'
import { tasksEndpoints } from '../api'

import { computed, nextTick, ref, watch } from 'vue'
import { useRouter } from 'vue-router'
import type { Agent, Project, Task, WorkEntry } from '@contracts'
import { useAppStore } from '@core/stores/app'
import AppButton from '@shared/ui/AppButton.vue'
import AppModal from '@shared/ui/AppModal.vue'
import AppMenu, { type MenuItem } from '@shared/ui/AppMenu.vue'
import FormField from '@shared/ui/FormField.vue'
import NewWork from './NewWork.vue'
import { useWorkStore } from '../stores/work'
import { useDraftsStore } from '@core/stores/drafts'
import { preparationStagesWithDrafts } from '../utils/preparation-drafts'
import { isClosing, isRemoving, useWorkActions } from '../composables/useWorkActions'
import { workGroups, workStageIndex, workStagesOf, workStatusText, workTab, workTone } from '../utils/work-state'

const props = defineProps<{ project: Project; members: Project[]; agents: Agent[]; defaultAgentId?: string | null; ownerName: (projectId: string) => string }>()
const emit = defineEmits<{ open: [Task, string]; changed: [] }>()
const router = useRouter(), app = useAppStore(), work = useWorkStore(), actions = useWorkActions()
const draftsStore = useDraftsStore()
const isGroup = computed(() => props.project.kind === 'group')
const kind = ref<'all' | 'task' | 'errand'>('all'), owner = ref(''), search = ref(''), doneOpen = ref(false)

const ids = computed(() => [props.project.id, ...(isGroup.value ? props.members.map(m => m.id) : [])])
watch(ids, value => void work.load(value), { immediate: true })

/** A group has only tasks with a plan: errands of its projects are not shown here. */
const entries = computed(() => isGroup.value ? work.entries.filter(e => e.task.kind !== 'errand') : work.entries)
const matching = computed(() => {
  const q = search.value.trim().toLowerCase()
  return entries.value.filter(e =>
    (!owner.value || (owner.value === 'group' ? e.task.project_id === props.project.id : e.task.project_id === owner.value)) &&
    (!q || (e.task.title ?? '').toLowerCase().includes(q) || (e.task.external_key ?? '').toLowerCase().includes(q)))
})
const kinds = computed(() => [
  { id: 'all' as const, label: 'Все', count: matching.value.length },
  { id: 'task' as const, label: 'Задачи', count: matching.value.filter(e => e.task.kind === 'task').length },
  { id: 'errand' as const, label: '⚡ Поручения', count: matching.value.filter(e => e.task.kind === 'errand').length },
])
const shown = computed(() => isGroup.value ? matching.value : matching.value.filter(e => kind.value === 'all' || e.task.kind === kind.value))
const groups = computed(() => workGroups
  .map(g => ({ ...g, items: shown.value.filter(e => e.state.group === g.id) }))
  .filter(g => g.items.length))

const branchOf = (e: WorkEntry) => e.workspace?.branch ?? e.task.branch_name ?? ''
const inMainFolder = (e: WorkEntry) => !isGroup.value && !e.workspace && !!e.task.base_commit && e.state.group !== 'done'
const draftStages = (e: WorkEntry) => preparationStagesWithDrafts(e.task.id, draftsStore.drafts)
const stageIndex = (e: WorkEntry) => workStageIndex(e.task, e.state, e.stages, draftStages(e))
/** The stage the work is on now; a task during preparation — the one its stage strip marks as current. */
const currentStage = (e: WorkEntry) => workStagesOf(e.task)[Math.min(stageIndex(e), workStagesOf(e.task).length - 1)]
const preparing = (e: WorkEntry) => e.task.kind === 'task' && e.state.stage === 'plan' && e.state.group === 'preparation'
const stageName = (e: WorkEntry) => e.state.group === 'done' ? 'Готово' : currentStage(e)?.label ?? ''
const actionLabel = (e: WorkEntry) => preparing(e) ? currentStage(e)!.label + ' →' : e.state.actionLabel
const stageTitle = (e: WorkEntry) => workStagesOf(e.task).map(s => s.label).join(' → ')
function bars(e: WorkEntry) {
  const current = stageIndex(e), tone = e.state.group === 'attention' ? 'attention' : 'current'
  return workStagesOf(e.task).map(({ tab }, i) => {
    if (i === current) return tone
    const summary = e.stages?.find(stage => stage.stage === tab)
    if (summary?.status === 'skipped') return 'skipped'
    return (summary ? summary.status === 'ready' : i < current && e.state.stage !== 'plan') ? 'passed' : ''
  })
}
const closingEntry = (e: WorkEntry) => isClosing(e.task.id) && !e.task.closed_at
const blocked = (e: WorkEntry) => isRemoving(e.task.id) || closingEntry(e)
function open(e: WorkEntry) { if (blocked(e)) return; emit('open', e.task, e.task.kind === 'task' && e.state.stage === 'plan' ? currentStage(e)!.tab : workTab(e.state, e.task.kind)) }
function onCreated(task: Task, tab: string) {
  void work.load(); emit('changed')
  emit('open', task, tab)
}

async function reopen(task: Task) { if (await actions.reopen(task)) { await work.load(); emit('changed') } }
async function remove(task: Task) { if (await actions.remove(task)) { await work.load(); emit('changed') } }
function rowMenu(e: WorkEntry): MenuItem[] {
  const task = e.task
  return [
    { label: 'Редактировать', hint: 'Номер задачи и описание', disabled: blocked(e), action: () => void edit(task) },
    { separator: true },
    { label: 'Удалить', hint: 'Без возможности восстановления', danger: true, disabled: blocked(e), action: () => void remove(task) },
  ]
}
const editing = ref<Task | null>(null), saving = ref(false), editError = ref('')
const numberDraft = ref(''), titleDraft = ref(''), editForm = ref<HTMLFormElement>()
async function edit(task: Task) {
  editing.value = task; numberDraft.value = task.external_key ?? ''; titleDraft.value = task.title ?? ''; editError.value = ''
  await nextTick()
  const input = editForm.value?.querySelector<HTMLInputElement>('input')
  input?.focus(); input?.select()
}
function closeEditor() { if (!saving.value) editing.value = null }
async function saveEdit() {
  const task = editing.value
  if (!task || saving.value) return
  const title = titleDraft.value.trim(), number = numberDraft.value.trim()
  if (!title && !number) { editError.value = 'Укажите номер задачи или описание'; return }
  saving.value = true; editError.value = ''
  try {
    const updated = await tasksEndpoints.patchProjectsByProjectIdTasksByTaskId({ params: { projectId: task.project_id, taskId: task.id }, body: { title, external_key: number || null } })
    if (app.currentTask?.id === updated.id) app.currentTask = updated
    editing.value = null
    await work.load(); emit('changed')
    app.toast('Сохранено', 'success')
  } catch (cause) { editError.value = cause instanceof Error ? cause.message : String(cause) }
  finally { saving.value = false }
}
const followUp = ref<Task | null>(null), followText = ref('')
function startFollowUp(task: Task) { followUp.value = task; followText.value = '' }
async function submitFollowUp() {
  const task = followUp.value
  if (!task) return
  const result = await actions.errandFrom(task, followText.value, props.defaultAgentId)
  if (!result) return
  followUp.value = null
  await work.load(); emit('changed')
  app.toast('Поручение запущено', 'success')
  router.push('/task/' + result.task.id)
}
</script>

<style scoped>
.work-list { display: flex; flex-direction: column; height: 100%; min-height: 0; }
.work-toolbar { display: flex; gap: 10px; align-items: center; flex-wrap: wrap; padding: var(--sp-4) var(--page-inset, 16px) 0; }
.work-owner { width: 190px; }
.work-search { margin-left: auto; flex: 0 0 220px; }
.work-groups { display: flex; flex-direction: column; flex: 1; overflow: auto; padding: 0 var(--page-inset, 16px) 16px; }
.work-empty { display: grid; flex: 1; min-height: 0; }
.work-error { color: var(--danger-hover); }
.work-group h3 { margin: 14px 0 6px; font-size: var(--fs-sm); font-weight: 600; letter-spacing: 0.04em; text-transform: uppercase; color: var(--text-muted); }
.work-group h3.attention { color: var(--warning-text); }
.work-group h3.clickable { cursor: pointer; }
.work-group-count { color: var(--text-faint); }
.caret { margin-right: 6px; }
.work-row { margin-bottom: 4px; }
.work-kind { width: 24px; height: 24px; display: grid; place-items: center; border-radius: var(--radius-sm); font-size: var(--fs-sm); }
.work-kind.errand { background: var(--warning-soft); }
.work-kind.task { background: var(--blue-soft); }
.work-line { display: flex; align-items: center; flex: 1 1 100%; gap: 8px; min-width: 0; }
.work-number { flex-shrink: 0; font-size: var(--fs-sm); color: var(--text-muted); }
.work-title { min-width: 0; font-weight: 500; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.work-meta { display: flex; align-items: center; gap: 10px; min-width: 0; font-size: var(--fs-sm); color: var(--text-faint); white-space: nowrap; overflow: hidden; }
.work-spin { display: inline-block; width: 10px; height: 10px; margin-right: 6px; border: 2px solid var(--border-strong); border-top-color: var(--blue-hover); border-radius: var(--radius-round); vertical-align: -1px; animation: work-spin 0.8s linear infinite; }
@keyframes work-spin { to { transform: rotate(360deg); } }
.work-state { color: var(--text-muted); overflow: hidden; text-overflow: ellipsis; }
.work-state.is-attention { color: var(--warning-text); }
.work-state.is-failed { color: var(--danger-hover); }
.work-state.live { color: var(--blue-hover); }
.work-state.live::before { content: ''; display: inline-block; width: 6px; height: 6px; margin-right: 6px; border-radius: var(--radius-round); background: currentColor; vertical-align: 1px; animation: work-pulse 1.4s ease-in-out infinite; }
@keyframes work-pulse { 50% { opacity: 0.3; } }
.work-branch { max-width: 280px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-family: var(--font-mono); color: var(--text-muted); }
.work-main-folder { color: var(--warning-text); }
.work-stage { display: flex; flex-direction: column; align-items: flex-end; gap: 4px; min-width: 120px; margin-right: var(--sp-4); }
.work-bars { display: flex; gap: 3px; }
.work-bars i { width: 16px; height: 4px; border-radius: var(--radius-xs); background: var(--border-strong); }
.work-bars i.passed { background: var(--accent-hover); }
.work-bars i.skipped { background: var(--text-faint); }
.work-bars i.current { background: var(--blue-hover); }
.work-bars i.attention { background: var(--warning); }
.work-stage-name { font-size: var(--fs-sm); color: var(--text-muted); }
.work-actions { display: flex; align-items: center; justify-content: flex-end; gap: 4px; min-width: 130px; }
.work-menu { display: inline-flex; }
@media (max-width: 760px) {
  .work-search { flex: 1 1 100%; margin-left: 0; }
  .work-owner { width: 100%; }
  .work-stage { display: none; }
  .work-actions { min-width: 0; }
}
.work-edit { display: flex; flex-direction: column; gap: 12px; }
</style>
