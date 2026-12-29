<template>
  <div v-if="multitaskMode" class="work-check-multitask" data-multitask-check>
    <MultitaskRepoSidebar
      v-if="!reposError || repos.length"
      :group-id="task.project_id"
      :task-id="task.id"
      :repos="repos"
      :projects="groupMembers"
      :selected-id="selectedChildTaskId"
      @select="selectRepo"
      @repo-updated="updateRepo"
      @finish="openFinish"
    />
    <section class="work-check-main">
      <div v-if="loadingRepos && !repos.length" class="work-check-loading" role="status">Загрузка репозиториев…</div>
      <div v-else-if="reposError" class="work-check-error" role="alert">
        <p>{{ reposError }}</p>
        <AppButton size="sm" @click="loadRepos">Повторить</AppButton>
      </div>
      <template v-else-if="selectedRepo">
        <CodeTab
          v-if="selectedRepo.workspace && selectedRepo.workspace.status !== 'removed'"
          :key="selectedRepo.child_task_id"
          :project-id="selectedRepo.project_id"
          :workspace-id="selectedRepo.workspace.id"
          :task="{ id: selectedRepo.child_task.id, key: selectedRepo.child_task.key, kind: selectedRepo.child_task.kind }"
          :default-agent-id="agentForRepo(selectedRepo.project_id)"
          work
          :multitask="{ groupId: task.project_id, parentTaskId: task.id, repos, repo: selectedRepo, projects: groupMembers }"
          :syncing="syncingId === selectedRepo.child_task_id"
          :open-finish="finishToken"
          @sync-repo="syncRepo"
          @close-work="emit('close')"
        />
        <AppEmptyState v-else title="Репозиторий закрыт" small>
          <template v-if="selectedRepo.child_task.branch_name">Ветка «{{ selectedRepo.child_task.branch_name }}» сохранена.</template>
          Рабочее место репозитория уже убрано.
        </AppEmptyState>
      </template>
      <AppEmptyState v-else title="В мультизадаче нет репозиториев" small>Запустите выполнение очереди, чтобы создать рабочие места репозиториев.</AppEmptyState>
    </section>
  </div>
  <div v-else class="work-check">
    <div v-if="showAlternatives" class="check-alternatives">
      <IterativeAlternativesTable :task="task" :run="iterativeRun" />
    </div>
    <header class="check-bar">
      <span class="check-summary">
        {{ data?.changes.length ?? 0 }} {{ plural(data?.changes.length ?? 0) }}
        <template v-if="rounds.length"> · ревью агентом: раунд {{ rounds.length }}<span v-if="reviewerWorking"> идёт…</span><span v-else> ✓</span></template>
      </span>
      <span class="check-spacer" />
      <AppButton size="sm" :disabled="busy || reviewerWorking || closed" @click="review">🤖 {{ data?.reviewers.length ? 'Ревью ещё раз' : 'Ревью агентом' }}</AppButton>
      <AppButton size="sm" :disabled="loading" @click="load">Обновить</AppButton>
      <AppButton variant="blue" size="sm" :disabled="closed" title="Рабочее место уберётся, ветка останется; закрытую работу можно открыть снова" @click="emit('close')">Закрыть работу</AppButton>
    </header>
    <p v-if="error" role="alert" class="check-error">{{ error }}</p>
    <div class="check-grid">
      <nav class="check-files" aria-label="Файлы работы">
        <p v-if="data && !data.changes.length" class="muted">Изменений для сравнения нет.</p>
        <div v-for="change in data?.changes ?? []" :key="change.file" class="file-row" :class="{ active: opened === change.file }">
          <AppButton variant="link" size="sm" :title="change.file" @click="openFile(change.file)">{{ change.file }}</AppButton>
        </div>
      </nav>
      <section class="check-diff">
        <p v-if="!opened" class="muted">Выберите файл слева.</p>
        <template v-else-if="file">
          <CodeView v-model:mode="mode" :file="file" :hunks="hunks" @select="selection = $event; note = ''" />
          <p v-if="selection" class="muted">{{ selection.path }}: {{ selection.startLine }}–{{ selection.endLine }}</p>
          <AppTextarea block v-model="note" placeholder="Замечание к выделенным строкам или файлу" aria-label="Замечание" />
          <AppButton size="sm" :disabled="busy || !note.trim() || closed" @click="addRemark">Добавить замечание</AppButton>
        </template>
      </section>
      <aside class="check-side">
        <AppTabs :model-value="side" :items="[{ value: 'remarks', label: 'Замечания', count: openRemarks || undefined }, { value: 'chat', label: 'Чат' }]" @update:model-value="side = $event as 'remarks' | 'chat'" />
        <div v-show="side === 'remarks'" class="side-body">
          <p v-if="reviewerWorking" class="muted">Агент проверяет изменения…</p>
          <p v-if="data && !rounds.length && !ownDrafts.length" class="muted">Замечаний пока нет. Добавьте своё к строке или запустите ревью агентом.</p>
          <details v-for="(round, index) in rounds" :key="round.id" :open="index === 0">
            <summary>🤖 Раунд {{ rounds.length - index }} · {{ reviewer(round.session_id)?.reason || 'Ревью' }}</summary>
            <article v-for="item in roundItems(round.id)" :key="item.id" class="remark">
              <MessageMarkdown :text="item.text" />
              <MessageMarkdown v-if="item.answer" :text="item.answer" />
              <small>{{ item.file }} {{ item.line_start || '' }} · {{ statusText(item.status) }}</small>
              <div v-if="item.status === 'draft'" class="remark-actions">
                <AppCheckbox :model-value="selected.includes(item.id)" @update:model-value="toggle(item.id)">Поправить</AppCheckbox>
                <AppButton size="sm" :disabled="busy" @click="reject(item)">Не надо</AppButton>
              </div>
              <template v-if="!['draft', 'sent', 'rejected'].includes(item.status)"><AppTextarea block v-model="replies[item.id]" aria-label="Ответ на замечание" /><AppButton size="sm" :disabled="busy || !replies[item.id]?.trim()" @click="reply(item)">Отправить ответ агенту</AppButton></template>
            </article>
          </details>
          <article v-for="item in ownDrafts" :key="item.id" class="remark own">
            <AppCheckbox v-if="item.status === 'draft'" :model-value="selected.includes(item.id)" @update:model-value="toggle(item.id)"><b>Вы</b> {{ item.file }}: {{ item.text }} · {{ statusText(item.status) }}</AppCheckbox>
            <span v-else><b>Вы</b> {{ item.file }}: {{ item.text }} · {{ statusText(item.status) }}</span>
            <MessageMarkdown v-if="item.answer" :text="item.answer" />
            <template v-if="!['draft', 'sent', 'rejected'].includes(item.status)"><AppTextarea block v-model="replies[item.id]" aria-label="Ответ на замечание" /><AppButton size="sm" :disabled="busy || !replies[item.id]?.trim()" @click="reply(item)">Отправить ответ агенту</AppButton></template>
          </article>
          <AppButton variant="primary" size="sm" :disabled="busy || reviewerWorking || !chosen.length || closed" @click="send">Отправить агенту ({{ chosen.length }})</AppButton>
        </div>
        <div v-show="side === 'chat'" class="side-body chat"><WorkChat :task="task" :default-agent-id="defaultAgentId" /></div>
      </aside>
    </div>
  </div>
</template>
<script setup lang="ts">
import { useCodeScreen } from '@core/composables/useCodeScreen'
import AppTextarea from '@shared/ui/AppTextarea.vue'
import { AppButton, AppCheckbox, AppEmptyState, AppTabs } from '@shared/ui'
import { useDraft } from '@core/composables/useDraft'
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import type { IterativeRun, MultitaskRepo, Project, Task } from '@contracts'
import { multitaskEndpoints, tasksEndpoints } from '../api'
import { codeEndpoints, CodeTab } from '@features/code'
import { useAppStore } from '@core/stores/app'
import { useProjectsStore } from '@features/projects'
import { onServerEvent } from '@core/api/events'
import { MessageMarkdown, useChatStore, type ChatSession } from '@features/agent-chat'
import { CodeView, parseUnifiedDiff, type ViewerFile, type LineSelection } from '@shared/code-viewer'
import type { CodeReviewItem } from '@features/code'
import { errorText } from '@shared/utils/errorText'
import WorkChat from './WorkChat.vue'
import MultitaskRepoSidebar from './MultitaskRepoSidebar.vue'
import IterativeAlternativesTable from './IterativeAlternativesTable.vue'
import { useIterativeStore } from '../stores/iterative'
useCodeScreen()

const props = defineProps<{ task: Task; defaultAgentId?: string | null; run?: IterativeRun | null }>()
const emit = defineEmits<{ close: [] }>()

let iterativeStoreInstance: ReturnType<typeof useIterativeStore> | null = null
const iterativeStore = () => iterativeStoreInstance ?? (iterativeStoreInstance = useIterativeStore())
const iterativeRun = computed<IterativeRun | null>(() => {
  if (props.task.kind !== 'iterative') return null
  if (props.run) return props.run
  return props.task.id ? iterativeStore().runFor(props.task.id) : null
})
const showAlternatives = computed(() => props.task.kind === 'iterative' && iterativeRun.value?.outputMode === 'code')
const appStore = useAppStore()
const projectsStore = useProjectsStore()
const isGroupTask = computed(() => appStore.currentProject?.kind === 'group')
const groupMembers = computed<Project[]>(() => isGroupTask.value ? projectsStore.members(props.task.project_id) : [])
const repos = ref<MultitaskRepo[]>([])
const selectedChildTaskId = ref<string | null>(null)
const loadingRepos = ref(false)
const reposError = ref('')
const syncingId = ref<string | null>(null)
const finishToken = ref(0)
let reposVersion = 0
const multitaskMode = computed(() => isGroupTask.value && (loadingRepos.value || repos.value.length > 0 || !!reposError.value))
const selectedRepo = computed(() => repos.value.find(repo => repo.child_task_id === selectedChildTaskId.value) ?? null)
type CheckData = import('@contracts').WorkCheck
const data = ref<CheckData>(), error = ref(''), busy = ref(false), loading = ref(false), selected = ref<string[]>([])
const opened = ref(''), file = ref<ViewerFile>(), selection = ref<LineSelection>(), note = useDraft(() => `task:${props.task.id}:check:note`, () => ''), mode = ref<'diff' | 'file'>('diff')
const chats = useChatStore()
const replies = ref<Record<string, string>>({})
const side = ref<'remarks' | 'chat'>('remarks')
const closed = computed(() => props.task.status === 'done')
const plural = (n: number) => n % 10 === 1 && n % 100 !== 11 ? 'файл' : [2, 3, 4].includes(n % 10) && ![12, 13, 14].includes(n % 100) ? 'файла' : 'файлов'
const statusText = (status: string) => ({ draft: 'ждёт решения', sent: 'отправлено агенту', rejected: 'не надо' } as Record<string, string>)[status] ?? status

const params = () => ({ projectId: props.task.project_id, taskId: props.task.id })
const query = () => ({ task: props.task.id, workspace: data.value?.workspace_id })
const reviewer = (id: string | null) => data.value?.reviewers.find(s => s.id === id)
const rounds = computed(() => [...(data.value?.rounds ?? [])].filter(r => reviewer(r.session_id)).reverse())
const reviewerWorking = computed(() => data.value?.reviewers.some(s => ['starting', 'thinking', 'waiting'].includes(s.status)) ?? false)
const taskItems = computed(() => data.value?.items.filter(i => i.origin_id === props.task.id) ?? [])
const ownDrafts = computed(() => taskItems.value.filter(i => i.author === 'developer'))
const openRemarks = computed(() => taskItems.value.filter(i => i.status === 'draft').length)
const chosen = computed(() => taskItems.value.filter(i => i.status === 'draft' && selected.value.includes(i.id)).map(i => i.id))
const roundItems = (id: string) => {
  const session = reviewer(data.value?.rounds.find(r => r.id === id)?.session_id ?? null)
  const ids = session?.metadata.task_review_items
  return taskItems.value.filter(i => Array.isArray(ids) ? ids.includes(i.id) : i.round_id === id)
}
const hunks = computed(() => parseUnifiedDiff(data.value?.changes.find(c => c.file === opened.value)?.diff ?? ''))
const toggle = (id: string) => { selected.value = selected.value.includes(id) ? selected.value.filter(i => i !== id) : [...selected.value, id] }
let version = 0
async function load() {
  const mine = ++version
  loading.value = true
  try {
    const result = await tasksEndpoints.checkTask({ params: params() })
    if (mine === version) { data.value = result; error.value = '' }
  } catch (cause) { if (mine === version) error.value = String(cause) }
  finally { if (mine === version) loading.value = false }
}
async function perform(action: () => Promise<unknown>) {
  busy.value = true; error.value = ''
  try { await action(); await load() } catch (cause) { error.value = String(cause) } finally { busy.value = false }
}
async function review() {
  await perform(async () => {
    const session = await tasksEndpoints.reviewTask({ params: params(), body: {} })
    chats.put(session)
  })
}
async function send() {
  await perform(async () => {
    const chat = await tasksEndpoints.sendCheck({ params: params(), body: { item_ids: chosen.value } })
    chats.put(chat); selected.value = []; side.value = 'chat'
  })
}
async function reply(item: CodeReviewItem) {
  await perform(async () => {
    await codeEndpoints.taskMessage({ params: { projectId: props.task.project_id, reviewId: item.review_id, itemId: item.id }, query: query(), body: { kind: 'text', text: replies.value[item.id] } })
    const chat = await tasksEndpoints.sendCheck({ params: params(), body: { item_ids: [item.id] } })
    chats.put(chat); replies.value[item.id] = ''
  })
}
async function reject(item: CodeReviewItem) {
  await perform(() => codeEndpoints.rejectTaskItem({ params: { projectId: props.task.project_id, reviewId: item.review_id, itemId: item.id }, query: query(), body: { resolution: 'reject' } }))
}
async function openFile(path: string) {
  opened.value = path; selection.value = undefined; file.value = undefined
  const target = props.task.id
  try {
    const result = await tasksEndpoints.checkFile({ params: params(), query: { file: path } })
    if (opened.value === path && props.task.id === target) file.value = result
  } catch (cause) { error.value = String(cause) }
}
async function addRemark() {
  await perform(async () => {
    const value = selection.value
    const result = await codeEndpoints.addTaskItem({ params: { projectId: props.task.project_id }, query: query(), body: {
      origin: 'task', origin_id: props.task.id, scope: value ? 'line' : 'file', file: opened.value,
      side: value?.side ?? 'new', line_start: value?.startLine, line_end: value?.endLine, kind: 'fix', text: note.value,
    } })
    selected.value.push(result.item.id); note.value = ''; selection.value = undefined
  })
}
function agentForRepo(projectId: string): string | null {
  const repo = groupMembers.value.find(member => member.id === projectId)
  return (repo ? projectsStore.agentFor?.(repo) : null) ?? repo?.default_agent_id ?? props.defaultAgentId ?? null
}
function applyRepos(list: MultitaskRepo[]) {
  const sorted = [...(list ?? [])].sort((a, b) => (a.stage_order ?? 0) - (b.stage_order ?? 0) || (a.position ?? 0) - (b.position ?? 0))
  repos.value = sorted
  if (!selectedChildTaskId.value || !sorted.some(repo => repo.child_task_id === selectedChildTaskId.value)) {
    const firstOpen = sorted.find(repo => (repo.status ?? 'pending') !== 'closed')
    selectedChildTaskId.value = firstOpen?.child_task_id ?? sorted[0]?.child_task_id ?? null
  }
}
function updateRepo(updated: MultitaskRepo) {
  if (!updated) return
  const index = repos.value.findIndex(repo => repo.child_task_id === updated.child_task_id)
  if (index < 0) repos.value = [...repos.value, updated]
  else repos.value = repos.value.map(repo => repo.child_task_id === updated.child_task_id ? updated : repo)
}
function selectRepo(childTaskId: string) { selectedChildTaskId.value = childTaskId }
function openFinish(childTaskId?: string) {
  const target = (childTaskId ? repos.value.find(repo => repo.child_task_id === childTaskId && (repo.status ?? 'pending') !== 'closed') : undefined)
    ?? repos.value.find(repo => repo.child_task_id === selectedChildTaskId.value && (repo.status ?? 'pending') !== 'closed')
    ?? repos.value.find(repo => (repo.status ?? 'pending') !== 'closed') ?? repos.value[0]
  if (target) selectedChildTaskId.value = target.child_task_id
  finishToken.value++
}
async function loadRepos() {
  if (!isGroupTask.value) return
  const mine = ++reposVersion
  loadingRepos.value = true; reposError.value = ''
  try {
    const list = await multitaskEndpoints.repos({ params: { groupId: props.task.project_id, taskId: props.task.id } })
    if (mine !== reposVersion) return
    applyRepos(list)
  } catch (cause) {
    if (mine === reposVersion) { repos.value = []; reposError.value = errorText(cause) }
  } finally {
    if (mine === reposVersion) loadingRepos.value = false
  }
}
async function syncRepo(mode: 'update' | 'ignore') {
  const repo = selectedRepo.value
  if (!repo || syncingId.value) return
  syncingId.value = repo.child_task_id
  try {
    const result = await multitaskEndpoints.sync({
      params: { groupId: props.task.project_id, taskId: props.task.id, childTaskId: repo.child_task_id },
      body: { mode },
    })
    if (result?.repo) updateRepo(result.repo)
  } catch (cause) {
    if (typeof appStore.toast === 'function') appStore.toast(errorText(cause), 'error')
  } finally {
    syncingId.value = null
  }
}
let timer: ReturnType<typeof setTimeout> | undefined
const stop = onServerEvent(event => {
  if (event.type === 'multitask:repos_updated' && event.taskId === props.task.id) {
    applyRepos((event as unknown as { repos: MultitaskRepo[] }).repos)
    return
  }
  if (!multitaskMode.value && (event.type === 'code_review_updated' || (event.type === 'agent_session' && (event as { session?: ChatSession }).session?.task_id === props.task.id))) {
    clearTimeout(timer); timer = setTimeout(() => void load(), 150)
  }
})
watch(multitaskMode, active => {
  if (!active && isGroupTask.value) {
    data.value = undefined; selected.value = []; opened.value = ''; file.value = undefined
    void load()
  }
})
onBeforeUnmount(() => { stop(); clearTimeout(timer); version++; reposVersion++ })
watch(() => props.task.id, () => {
  data.value = undefined; selected.value = []; opened.value = ''; file.value = undefined
  repos.value = []; selectedChildTaskId.value = null; reposError.value = ''; loadingRepos.value = false; syncingId.value = null; finishToken.value = 0
  if (isGroupTask.value) void loadRepos()
  else void load()
}, { immediate: true })
</script>
<style scoped>
.work-check-multitask { display: grid; grid-template-columns: 250px minmax(0, 1fr); height: 100%; min-height: 0; flex: 1; overflow: hidden; }
.work-check-main { min-width: 0; min-height: 0; display: flex; flex-direction: column; overflow: hidden; }
.work-check-loading { padding: 16px; font-size: var(--fs-md); color: var(--text-muted); }
.work-check-error { display: flex; flex-direction: column; align-items: flex-start; gap: 8px; padding: 16px; color: var(--danger-hover); font-size: var(--fs-md); }
.work-check-error p { margin: 0; }
.work-check { display: flex; flex-direction: column; height: 100%; min-height: 0; }
.check-bar { display: flex; align-items: center; gap: 8px; padding: 8px 16px; border-bottom: 1px solid var(--border); flex-shrink: 0; }
.check-summary { font-size: var(--fs-md); color: var(--text-muted); }
.check-spacer { flex: 1; }
.check-error { padding: 6px 16px; color: var(--danger-hover); }
.check-alternatives { flex-shrink: 0; max-height: 46%; overflow-y: auto; padding: var(--sp-3); border-bottom: 1px solid var(--border); }
.check-grid { flex: 1; min-height: 0; display: grid; grid-template-columns: minmax(180px, 1fr) minmax(0, 3fr) minmax(320px, 2fr); }
.check-files, .check-diff, .check-side { min-height: 0; overflow: auto; }
.check-files { padding: 8px; border-right: 1px solid var(--border); }
.check-diff { padding: 12px; }
.check-side { display: flex; flex-direction: column; border-left: 1px solid var(--border); overflow: hidden; }
.file-row { display: flex; align-items: center; gap: 4px; border-radius: var(--radius-sm); }
.file-row.active { background: var(--bg3); }
.side-body { flex: 1; min-height: 0; overflow: auto; padding: 8px; }
.side-body.chat { overflow: hidden; }
.remark, details { padding: 10px; margin: 8px 0; border: 1px solid var(--border); border-radius: var(--radius-sm); }
.remark-actions { display: flex; align-items: center; gap: 12px; margin-top: 6px; }
.muted { font-size: var(--fs-md); color: var(--text-muted); }
:deep(.code-view) { height: 400px; }
</style>
