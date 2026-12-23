<template>
  <div class="ct">
    <header class="ct-head">
      <AppButton variant="link" size="xs" v-if="task && !work" type="button"  @click="emit('back')">← Задача-{{ task.key }}</AppButton>
      <template v-if="store.repository">
        <span v-if="store.head" class="ct-head-commit" :title="store.repository.message ?? ''">
          HEAD <code>{{ store.head.slice(0, 7) }}</code><template v-if="store.repository.message"> «{{ store.repository.message }}»</template>
        </span>
        <span class="ct-sep">·</span>
        <span class="ct-total">{{ store.changes.length }} {{ plural(store.changes.length) }} <span class="plus">+{{ totals.added }}</span> <span class="minus">−{{ totals.deleted }}</span></span>
      </template>
      <span v-else-if="store.loading || !loaded" class="ct-muted">Загрузка…</span>
      <span v-else class="ct-muted" title="Просмотр файлов и поиск работают, изменения и ревью строк недоступны">Папка не под git — урезанный режим</span>
      <template v-if="store.review">
        <span class="ct-sep">·</span>
        <span class="ct-review" :class="{ readonly: reviewReadOnly }">Ревью #{{ store.review.number }}<template v-if="rounds"> · раунд {{ rounds }}</template><template v-if="drafts"> · {{ drafts }} {{ draftWord }}</template></span>
      </template>
      <span class="ct-spacer" />
      <span v-if="store.watchError" class="ct-warn" :title="store.watchError">авто-обновление недоступно</span>
      <slot name="actions" />
      <AppButton variant="subtle" size="sm" icon :disabled="store.loading" title="Обновить: статус, дерево и открытый файл" :aria-busy="store.loading" aria-label="Обновить" @click="store.refresh()">⟳</AppButton>
      <HistoryMenu :history="store.history" :opened-id="store.openedReviewId" @open="store.loadHistory()" @select="store.openReview($event)" @remove="removeHistoryItem" />
    </header>
    <div v-if="multitask?.repo?.stale" class="ct-stale" data-stale-banner role="status">
      <div class="ct-stale-head">
        <AppBadge tone="warning">Upstream изменён</AppBadge>
        <span class="ct-stale-reason">{{ multitask.repo.stale_reason || 'Исходный репозиторий изменился после старта' }}</span>
        <span class="ct-spacer" />
        <AppButton size="xs" variant="blue" :disabled="!!syncing" data-sync-update @click="emit('sync-repo', 'update')">Актуализировать по diff'у</AppButton>
        <AppButton size="xs" variant="ghost" :disabled="!!syncing" data-sync-ignore @click="emit('sync-repo', 'ignore')">Игнорировать</AppButton>
      </div>
      <div v-if="upstreamDeltas.length" class="ct-stale-deltas">
        <div v-for="delta in upstreamDeltas" :key="delta.upstream_task_id" class="ct-stale-delta" data-upstream-delta :data-upstream-key="delta.upstream_key">
          <div class="ct-delta-title">@{{ delta.upstream_key }}<template v-if="delta.files.length"> · {{ delta.files.length }} {{ delta.files.length === 1 ? 'файл' : delta.files.length >= 2 && delta.files.length <= 4 && (delta.files.length % 100 < 12 || delta.files.length % 100 > 14) ? 'файла' : 'файлов' }}</template></div>
          <div v-if="delta.files.length" class="ct-delta-files">{{ delta.files.join(', ') }}</div>
          <pre v-if="delta.stat" class="ct-delta-stat">{{ delta.stat }}</pre>
          <details v-if="delta.diff" class="ct-delta-diff"><summary>Diff</summary><pre>{{ delta.diff }}</pre></details>
        </div>
      </div>
      <p v-else-if="multitask.repo.upstream_deltas === undefined || !multitask.repo.upstream_deltas.length" class="ct-stale-reason">Изменения upstream не загружены</p>
    </div>
    <div v-if="conflicts.operation" class="ct-op" role="status">
      <span class="ct-op-text">{{ operationTitle(conflicts.operation) }} · {{ conflicts.conflicted.length ? 'конфликтов: ' + conflicts.conflicted.length : 'конфликтов нет' }}<template v-if="conflicts.mode === 'working'"> · агент работает</template><template v-else-if="conflicts.mode === 'answer'"> · агент ждёт ответа</template></span>
      <AppButton variant="ghost" size="xs" type="button" @click="showRight('conflicts')">Конфликты</AppButton>
    </div>
    <ReviewBanners :isolated="work" @open-items="openFirstUnresolved" />
    <AppErrorNotice :message="store.error" @dismiss="store.error = null">
    <AppButton variant="link" size="xs" type="button" @click="store.refresh()">Повторить</AppButton>
    </AppErrorNotice>

    <div class="ct-body" :style="{ gridTemplateColumns: `${leftCollapsed ? RAIL : leftWidth}px 0 minmax(0, 1fr) 0 ${rightCollapsed ? RAIL : rightWidth}px` }">
      <PaneRail
        v-if="leftCollapsed" side="left" shortcut="Ctrl+B" @expand="leftCollapsed = false" @pick="selectLeft($event as LeftTab)"
        :items="leftTabs.map(t => ({ id: t.id, label: t.label, icon: t.id, count: t.count }))"
      />
      <aside v-show="!leftCollapsed" class="ct-left">
        <div class="ct-tabs">
          <AppTabs shrink :model-value="leftTab" :items="leftTabs.map(t => ({ value: t.id, label: t.label, count: t.count || undefined }))" label="Левая панель" @update:model-value="selectLeft($event as LeftTab)" />
          <AppButton variant="subtle" size="xs" icon title="Свернуть панель (Ctrl+B)" aria-label="Свернуть левую панель" @click="leftCollapsed = true">«</AppButton>
        </div>
        <div v-show="leftTab === 'changes'" class="ct-pane">
          <BaseSwitcher />
          <ChangesList
            :changes="store.shownChanges" :stats="store.shownStats" :selected="store.selectedPath" :empty-text="emptyText"
            :stageable="stageable" :stage-disabled="git.blocked" @toggle-stage="toggleStage" @stage-many="stageMany" @discard="discardChange" @open="openChange"
          >
            <template #empty>
              <span>{{ emptyText }}</span>
              <AppButton variant="ghost" size="xs" v-if="stageable && git.baseRef" type="button"  :title="'Все изменения ветки относительно ' + git.baseRef" @click="store.setBase('remote', git.baseRef)">Diff ветки</AppButton>
            </template>
            <template #badges="{ change }">
                            <span v-if="fileCounts[change.path]" class="ct-file-notes" :title="`Замечаний: ${fileCounts[change.path]}`">💬{{ fileCounts[change.path] }}</span>
            </template>
          </ChangesList>
        </div>
        <template v-if="leftTab === 'changes'">
          <BranchBar v-if="git.repository" :key="'branch' + projectId" :task="task" />
          <CommitBox v-if="!store.openedReviewId && (!!store.repository || !loaded)" :key="projectId" :task-id="task?.id" />
        </template>
        <div v-show="leftTab === 'files'" class="ct-pane">
          <FileTree draggable @drag-path="dragMention"
            ref="tree" :trees="store.trees" :selected="store.selectedPath" :show-ignored="store.includeIgnored" :marks="fileCounts"
            @load="store.loadTree($event)" @select="open($event, 'file')" @update:show-ignored="store.setIncludeIgnored($event)"
          />
        </div>
        <div v-show="leftTab === 'search'" class="ct-pane">
          <SearchPanel ref="search" @open="openFound" />
        </div>
      </aside>
      <div class="ct-resizer" :class="{ off: leftCollapsed }" role="separator" aria-orientation="vertical" aria-label="Ширина левой панели" title="Потяните, чтобы изменить ширину; двойной клик — сбросить" tabindex="0" @pointerdown="startResize($event, 'left')" @dblclick="leftWidth = 300" @keydown="resizeKey($event, 'left')" />

      <main class="ct-center">
        <CodeFileTabs
          v-if="fileState.files.length"
          :key="sidePlaceKey(projectId, workspaceId ?? null)"
          :files="fileState.files"
          :active="fileState.active"
          :statuses="fileStatuses"
          :stats="store.shownStats"
          @select="activate"
          @close="closeFile"
          @close-all="closeAllFiles"
          @close-others="closeOtherFiles"
          @show-in-tree="showInTree($event, true)"
          @show-mode="open"
        />
        <FileViewer
          class="ct-viewer"
          ref="viewer" v-model:mode="mode" :project-id="projectId"
          :markers="markers.new" :old-markers="markers.old" :widget-lines="widgets.new" :old-widget-lines="widgets.old"
          @select="onSelect" @marker-click="onMarker"
        >
          <template #header="{ path }">
            <AppButton variant="link" size="xs" type="button"  title="Показать файл в дереве" @click="showInTree(path)">Показать в дереве</AppButton>
            <AppButton variant="link" size="xs" v-if="!reviewReadOnly" type="button"  title="Замечание ко всему файлу" @click="composing = { scope: 'file' }">💬<template v-if="fileNotes.length"> {{ fileNotes.length }}</template></AppButton>
            <span v-else-if="fileNotes.length" class="ct-muted">💬 {{ fileNotes.length }}</span>
          </template>
          <template #notes="{ path }">
            <div v-if="fileNotes.length || composing?.scope === 'file'" class="ct-notes">
              <AppClosedItemNotice v-for="item in fileNotes" :key="item.id" :notice="visibility.notice(item.id, item.closed)" @reveal="visibility.reveal(item.id)">
                <ItemView :item="item" :read-only="reviewReadOnly" @open-ref="openRef" @show-change="showChange" />
              </AppClosedItemNotice>
              <ItemComposer v-if="composing?.scope === 'file'" :where="path" :busy="draftBusy" :error="draftError" @save="saveDraft" @cancel="cancelCompose" />
            </div>
          </template>
          <template #widget="{ line, side }">
            <div class="ct-widget">
              <AppClosedItemNotice v-for="t in externalAt(line, side)" :key="'external:' + t.id" :notice="visibility.notice('external:' + t.id, t.resolved)" @reveal="visibility.reveal('external:' + t.id)">
                <ExternalThreadCard :thread="t" :can-discuss="canDiscuss" @discuss="discussExternal" />
              </AppClosedItemNotice>
              <AppClosedItemNotice v-for="item in itemsAt(line, side)" :key="item.id" :notice="visibility.notice(item.id, item.closed)" @reveal="visibility.reveal(item.id)">
                <ItemView :item="item" embedded :read-only="reviewReadOnly" @open-ref="openRef" @show-change="showChange" />
              </AppClosedItemNotice>
              <ItemComposer
                v-if="composing?.scope === 'line' && composing.side === side && composing.end === line" :where="composeWhere"
                :busy="draftBusy" :error="draftError" @save="saveDraft" @cancel="cancelCompose"
              />
            </div>
          </template>
        </FileViewer>
      </main>
      <div class="ct-resizer" :class="{ off: rightCollapsed }" role="separator" aria-orientation="vertical" aria-label="Ширина правой панели" title="Потяните, чтобы изменить ширину; двойной клик — сбросить" tabindex="0" @pointerdown="startResize($event, 'right')" @dblclick="rightWidth = 380" @keydown="resizeKey($event, 'right')" />

      <PaneRail v-if="rightCollapsed" side="right" shortcut="Ctrl+Alt+B" :items="rightRail" @expand="rightCollapsed = false" @pick="showRight($event as RightTab)" />
      <aside v-show="!rightCollapsed" class="ct-right">
        <div class="ct-tabs">
          <AppTabs shrink :model-value="rightTab" :items="rightTabs.map(t => ({ value: t.id, label: t.label, count: t.count || undefined, tone: t.warning && t.count ? 'warning' : undefined, title: t.hint }))" label="Правая панель" @update:model-value="rightTab = $event as RightTab" />
          <AppButton variant="subtle" size="xs" icon title="Свернуть панель (Ctrl+Alt+B)" aria-label="Свернуть правую панель" @click="rightCollapsed = true">»</AppButton>
        </div>
        <div v-if="rightTab === 'conflicts'" class="ct-pane">
          <ConflictPanel :project-id="projectId" :default-agent-id="defaultAgentId" @open="path => open(path, 'diff')" />
        </div>
        <template v-if="rightTab === 'remarks'">
          <!-- A work ends with its МР: the MR's discussions belong to «Код», not to the work's Проверка. -->
          <ExternalThreadsPanel v-if="!work" :can-discuss="canDiscuss" @goto="gotoExternal" @discuss="discussExternal" />
          <div class="ct-pane">
            <ReviewPanel :project-id="projectId" :origin="origin" :default-agent-id="defaultAgentId" :agent-review="agentReview" @goto="goto" @open-ref="openRef" @show-change="showChange" />
          </div>
        </template>
        <!-- Kept mounted: the finish run reports its progress (and the tab's badge) while another tab is open.
             In a work it stays mounted even if the folder lost its .git after a partial close, so «Закрыть работу» remains available. -->
        <div v-if="store.repository || work" v-show="rightTab === 'finish'" class="ct-scroll">
          <FinishPanel :key="projectId + (task?.id || '') + (work ? workspaceId ?? '' : '')" :project-id="projectId" :task="task" :workspace-id="work ? workspaceId ?? undefined : undefined" :blocked="finishBlocked || git.writeBlocked" :branch="store.branch" :closable="work && !finishBlocked && !multitask" :multitask="finishMultitask" @attention="showRight('finish')" @close="emit('close-work')" />
        </div>
        <div v-else-if="rightTab === 'finish'" class="ct-scroll ct-empty-tab">
          <p class="ct-muted">Папка не под git — завершение недоступно.</p>
        </div>
        <div v-if="store.repository && rightTab === 'mr'" class="ct-scroll">
          <TaskMrPanel :key="projectId + (task?.id || '')" :project-id="projectId" :task-id="task?.id" stacked />
        </div>
        <div v-else-if="rightTab === 'mr'" class="ct-scroll ct-empty-tab">
          <p class="ct-muted">Папка не под git — МР недоступны.</p>
        </div>
      </aside>
    </div>

    <QuickOpen v-if="quickOpen" :files="store.files" @pick="path => { quickOpen = false; open(path, 'file') }" @close="quickOpen = false" />
  </div>
</template>

<script setup lang="ts">
import { useMentionDrag } from '../composables/useMentionDrag'
import { useRemarkVisibility } from '@core/composables/useRemarkVisibility'
import AppErrorNotice from '@shared/ui/AppErrorNotice.vue'
import AppClosedItemNotice from '@shared/ui/AppClosedItemNotice.vue'
import { takeCodeOpen } from '../navigation'
import { useCodeScreen } from '@core/composables/useCodeScreen'
import AppButton from '@shared/ui/AppButton.vue'
import AppTabs from '@shared/ui/AppTabs.vue'
import AppBadge from '@shared/ui/AppBadge.vue'
import { useDraftsStore } from '@core/stores/drafts'
import { useDraft } from '@core/composables/useDraft'
import { FinishPanel } from '@features/finish'
import { useChatStore } from '@features/agent-chat'
import { TaskMrPanel } from '@features/task-mr'
import { useFinishStore, finishStages as stages } from '@features/finish'
import { useRoute } from 'vue-router'
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { FileTree, type CodeSide, type FindOptions, type LineMarker, type LineSelection } from '@shared/code-viewer'
import { useAppStore } from '@core/stores/app'
import { codeReviewsApi } from '../api'
import { useCodeStore } from '../stores/code'
import { provideCodeStores } from '../stores/context'
import { useReviewAgentStore } from '../stores/review-agent'
import { threadState } from '../utils/thread'
import type { CodeReviewItem, GitChange, ReviewHistory } from '../types'
import type { MultitaskRepo, Project } from '@contracts'
import { useGitStore } from '../stores/git'
import BranchBar from '../components/BranchBar.vue'
import CommitBox from '../components/CommitBox.vue'
import BaseSwitcher from '../components/BaseSwitcher.vue'
import ChangesList from '../components/ChangesList.vue'
import FileViewer from '../components/FileViewer.vue'
import CodeFileTabs from '../components/CodeFileTabs.vue'
import { sidePlaceKey, useSidePanelStore } from '../stores/side-panel'
import { useCodeLinkStore } from '../stores/links'
import HistoryMenu from '../components/HistoryMenu.vue'
import ItemComposer from '../components/ItemComposer.vue'
import ItemView from '../components/ItemView.vue'
import ExternalThreadCard from '../components/ExternalThreadCard.vue'
import ExternalThreadsPanel from '../components/ExternalThreadsPanel.vue'
import { useExternalThreadsStore } from '../stores/external'
import type { ExternalThread, WorkAgentReview } from '../types'
import PaneRail from '../components/PaneRail.vue'
import QuickOpen from '../components/QuickOpen.vue'
import ReviewBanners from '../components/ReviewBanners.vue'
import ReviewPanel from '../components/ReviewPanel.vue'
import SearchPanel from '../components/SearchPanel.vue'
import ConflictPanel from '../components/ConflictPanel.vue'
import { useConflictsStore } from '../stores/conflicts'
import { operationTitle } from '../utils/operation'

useCodeScreen()

const props = defineProps<{
  projectId: string
  /** Workspace the screen shows (the one being viewed); null — the main place. */
  workspaceId?: string | null
  /** The task the screen was opened from: shows the «← Задача-N» crumb and files the review under it. */
  task?: { id: string; key: string; kind?: 'task' | 'errand' } | null
  /** Agent preselected when sending a round: the task's agent, else the project's. */
  defaultAgentId?: string | null
  /** Проверка inside a work's page: the work's folder is finished in place, remarks go to the work's chat. */
  work?: boolean
  /** Why finishing is unavailable (a closed work); shown instead of the start button. */
  finishBlocked?: string
  /** The agent review of a work, shown above the remarks as in «Код». */
  agentReview?: WorkAgentReview | null
  /** Multitask repository context: isolated code/git stores, stale banner and chain finish. */
  multitask?: {
    groupId: string
    parentTaskId: string
    repos: MultitaskRepo[]
    repo: MultitaskRepo
    projects?: Project[]
  } | null
  syncing?: boolean
  /** Monotonic counter: a changed positive value opens the finish tab. */
  openFinish?: number
}>()
const emit = defineEmits<{ back: []; 'close-work': []; 'sync-repo': [mode: 'update' | 'ignore'] }>()

const instanceKey = props.multitask?.repo?.child_task_id ?? 'main'
const git = useGitStore(instanceKey)
const store = useCodeStore(instanceKey)
provideCodeStores(store, git)
const external = useExternalThreadsStore()
watch(() => [props.projectId, props.workspaceId] as const, ([id]) => external.reset(id, props.workspaceId ?? undefined), { immediate: true })
const pathsOf = (list: GitChange[]) => list.flatMap(c => [c.path, ...(c.originalPath ? [c.originalPath] : [])])
async function stageMany(list: GitChange[], stage: boolean) { try { await git.run(stage ? 'stage' : 'unstage', { paths: pathsOf(list) }); await store.refresh() } catch { /* git error displayed in the branch bar */ } }
const toggleStage = (change: GitChange) => stageMany([change], change.status === 'U' || ['.', ' ', '?'].includes(change.indexStatus))
async function discardChange(list: GitChange[]) {
  const isNew = list.every(c => c.status === '?' || c.status === 'A'), what = list.length === 1 ? list[0].path : `${list.length} файлов`
  const message = isNew ? `Удалить новые файлы (${what})? Это нельзя отменить.` : `Отменить все изменения: ${what}? Они будут потеряны безвозвратно.`
  if (!(await app.confirm(message, { confirmLabel: isNew ? 'Удалить' : 'Отменить изменения', danger: true }))) return
  try { await git.run('discard', { paths: pathsOf(list) }); await store.refresh() } catch { /* git error displayed in the branch bar */ }
}
/** Ticks «к коммиту» only make sense for the folder against HEAD. */
const stageable = computed(() => !!store.repository && store.effectiveBase === 'head' && !store.openedReviewId)
const dragMention = useMentionDrag(store)
const app = useAppStore()
const links = useCodeLinkStore()
const viewer = ref<InstanceType<typeof FileViewer>>()
const tree = ref<InstanceType<typeof FileTree>>()
const search = ref<InstanceType<typeof SearchPanel>>()
type LeftTab = 'changes' | 'files' | 'search'
const leftTab = ref<LeftTab>('changes')
const agent = useReviewAgentStore(instanceKey)
// In a work the remarks go to the work's own chat unless another agent is chosen.
watch(() => [props.work, props.task?.id, props.task?.kind, props.workspaceId], () => {
  agent.work = props.work && props.task ? { projectId: props.projectId, taskId: props.task.id, workspaceId: props.workspaceId ?? undefined, kind: props.task.kind } : null
}, { immediate: true })
const fileTabs = useSidePanelStore()
const fileState = computed(() => fileTabs.mainPlace(props.projectId, props.workspaceId ?? null))
const activeFile = computed(() => fileState.value.files.find(file => file.path === fileState.value.active))
const mode = computed({
  get: () => activeFile.value?.mode ?? 'diff',
  set: (value: 'diff' | 'file') => { if (activeFile.value) activeFile.value.mode = value },
})
const fileStatuses = computed(() => Object.fromEntries(store.shownChanges.map(change => [change.path, change.status])))
const ready = ref(false)
let opening = 0
const quickOpen = ref(false)
const loaded = ref(false)
const upstreamDeltas = computed(() => props.multitask?.repo?.upstream_deltas ?? [])
const finishMultitask = computed(() => props.multitask ? {
  groupId: props.multitask.groupId,
  parentTaskId: props.multitask.parentTaskId,
  repos: props.multitask.repos,
  repo: props.multitask.repo,
  projects: props.multitask.projects,
} : null)

// --- panel widths (view-local, remembered between visits) -------------------
const clampWidth = (value: number) => Math.min(640, Math.max(220, Math.round(value)))
const stored = (key: string, fallback: number) => clampWidth(Number(localStorage.getItem(key)) || fallback)
const leftWidth = ref(stored('code.leftWidth', 300))
const rightWidth = ref(stored('code.rightWidth', 380))
watch(leftWidth, value => localStorage.setItem('code.leftWidth', String(value)))
watch(rightWidth, value => localStorage.setItem('code.rightWidth', String(value)))
// A collapsed side panel becomes a rail of icons; the code gets the width.
const RAIL = 40
const leftCollapsed = ref(localStorage.getItem('code.leftCollapsed') === '1')
const rightCollapsed = ref(localStorage.getItem('code.rightCollapsed') === '1')
watch(leftCollapsed, value => localStorage.setItem('code.leftCollapsed', value ? '1' : '0'))
watch(rightCollapsed, value => localStorage.setItem('code.rightCollapsed', value ? '1' : '0'))
function startResize(event: PointerEvent, side: 'left' | 'right') {
  const startX = event.clientX
  const start = side === 'left' ? leftWidth.value : rightWidth.value
  const move = (e: PointerEvent) => {
    const next = clampWidth(start + (side === 'left' ? e.clientX - startX : startX - e.clientX))
    if (side === 'left') leftWidth.value = next
    else rightWidth.value = next
  }
  const stop = () => { window.removeEventListener('pointermove', move); window.removeEventListener('pointerup', stop); document.body.style.userSelect = '' }
  document.body.style.userSelect = 'none'
  window.addEventListener('pointermove', move)
  window.addEventListener('pointerup', stop)
}
function resizeKey(event: KeyboardEvent, side: 'left' | 'right') {
  if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return
  event.preventDefault()
  const delta = (event.key === 'ArrowRight') === (side === 'left') ? 16 : -16
  if (side === 'left') leftWidth.value = clampWidth(leftWidth.value + delta)
  else rightWidth.value = clampWidth(rightWidth.value + delta)
}

const totals = computed(() => {
  let added = 0
  let deleted = 0
  for (const change of store.changes) { added += store.stats[change.path]?.added ?? 0; deleted += store.stats[change.path]?.deleted ?? 0 }
  return { added, deleted }
})
const plural = (n: number) => (n % 10 === 1 && n % 100 !== 11 ? 'файл' : n % 10 >= 2 && n % 10 <= 4 && (n % 100 < 12 || n % 100 > 14) ? 'файла' : 'файлов')
const leftTabs = computed(() => [
  { id: 'changes' as const, label: 'Изменения', count: store.shownChanges.length },
  { id: 'files' as const, label: 'Файлы', count: 0 },
  { id: 'search' as const, label: 'Поиск', count: 0 },
])
const emptyText = computed(() => {
  if (!store.repository) return 'Папка не под git — изменений нет'
  if (store.effectiveBase === 'review') return 'В ревью не вошло ни одного файла'
  if (store.effectiveBase === 'remote') return `Нет отличий от ${store.remoteRef}`
  if (store.effectiveBase === 'agent') return 'После последнего раунда агент ничего не менял'
  return 'Нет изменений для коммита'
})
async function removeHistoryItem(item: ReviewHistory) {
  if (!(await app.confirm(`Удалить ревью #${item.number} вместе с его чатами с агентом? Это нельзя отменить.`, { confirmLabel: 'Удалить', danger: true }))) return
  try { await store.removeReview(item.id) } catch (cause) { app.toast(cause instanceof Error ? cause.message : 'Не удалось удалить', 'error') }
}
function openFirstUnresolved() {
  const item = store.items.find(i => !i.closed && ['done', 'answered', 'needs_decision'].includes(i.status)) ?? store.items.find(i => !i.closed)
  if (item?.file) goto(item)
}

// --- review comments -------------------------------------------------------
type Compose = { scope: 'file' } | { scope: 'line'; side: CodeSide; start: number; end: number }
const composing = useDraft<Compose | null>(() => `code-review:${store.review?.id ?? store.projectId}:compose-location`, () => null)
const draftBusy = ref(false)
const draftError = ref('')
const origin = computed(() => (props.task ? { type: 'task' as const, id: props.task.id } : { type: 'project' as const, id: props.projectId }))
const reviewReadOnly = computed(() => store.readOnly || (!!store.openedReviewId && store.openedReview?.review.status !== 'open'))
const rounds = computed(() => store.openedReview?.rounds.length ?? store.current?.summary?.rounds ?? 0)
const drafts = computed(() => store.items.filter(i => i.status === 'draft').length)
const draftWord = computed(() => (drafts.value % 10 === 1 && drafts.value % 100 !== 11 ? 'черновик' : drafts.value % 10 >= 2 && drafts.value % 10 <= 4 && (drafts.value % 100 < 12 || drafts.value % 100 > 14) ? 'черновика' : 'черновиков'))

const fileCounts = computed(() => {
  const counts: Record<string, number> = {}
  for (const item of store.items) if (item.file && visibility.visible(item.id, item.closed)) counts[item.file] = (counts[item.file] ?? 0) + 1
  return counts
})
const shownDiffBase = computed(() => store.effectiveBase === 'head' ? store.head : store.diffEnds?.base)
const locatedItems = computed(() => store.items.filter(item => {
  if (item.file !== store.selectedPath || item.outdated) return false
  if (item.side !== 'old') return true
  // Items without a saved base are relocated against HEAD by the server.
  return shownDiffBase.value != null && (item.comparison_base ?? store.head) === shownDiffBase.value
}))
const locatedExternal = computed(() => (external.data?.threads ?? []).filter(t => t.path === store.selectedPath))
const visibility = useRemarkVisibility(() => `${store.projectId}:${store.workspaceId}:${store.review?.id}:${store.selectedPath}`, () => [
  ...locatedItems.value.map(item => ({ id: item.id, closed: item.closed })),
  ...locatedExternal.value.map(t => ({ id: 'external:' + t.id, closed: t.resolved })),
])
const currentItems = computed(() => locatedItems.value.filter(item => visibility.visible(item.id, item.closed)))
const fileNotes = computed(() => currentItems.value.filter(item => item.scope === 'file'))
const endLine = (item: CodeReviewItem) => item.line_end ?? item.line_start ?? 0
// Colleagues' threads of the branch's MR, shown on their lines beside the review items.
const externalHere = computed(() => locatedExternal.value.filter(t => visibility.visible('external:' + t.id, t.resolved)))
const externalAt = (line: number, side: CodeSide) => externalHere.value.filter(t => t.line === line && t.side === side)
const markers = computed(() => {
  const result: Record<CodeSide, LineMarker[]> = { new: [], old: [] }
  for (const item of currentItems.value) {
    if (item.scope !== 'line' || item.line_start == null) continue
    const list = result[item.side]
    const found = list.find(m => m.line === item.line_start)
    if (found) found.count = (found.count ?? 1) + 1
    else list.push({ line: item.line_start, count: 1, title: 'Замечания к строке' })
  }
  for (const t of externalHere.value) {
    if (t.line == null) continue
    const found = result[t.side].find(m => m.line === t.line)
    if (found) found.count = (found.count ?? 1) + 1
    else result[t.side].push({ line: t.line, count: 1, title: 'Комментарий из МР' })
  }
  return result
})
const widgets = computed(() => {
  const result: Record<CodeSide, Set<number>> = { new: new Set(), old: new Set() }
  for (const item of currentItems.value) if (item.scope === 'line') result[item.side].add(endLine(item))
  for (const t of externalHere.value) if (t.line != null) result[t.side].add(t.line)
  const c = composing.value
  if (c?.scope === 'line') result[c.side].add(c.end)
  return { new: [...result.new], old: [...result.old] }
})
const itemsAt = (line: number, side: CodeSide) => currentItems.value.filter(item => item.scope === 'line' && item.side === side && endLine(item) === line)
const composeWhere = computed(() => {
  const c = composing.value
  if (c?.scope !== 'line') return ''
  return `${store.selectedPath}:${c.start}${c.end !== c.start ? '–' + c.end : ''}${c.side === 'old' ? ' (удалённые строки)' : ''}`
})

function cancelCompose() { composing.value = null; draftError.value = ''; viewer.value?.clearSelection() }
watch(shownDiffBase, () => {
  if (!draftBusy.value && composing.value?.scope === 'line' && composing.value.side === 'old') cancelCompose()
})
function onSelect(selection: LineSelection) {
  if (reviewReadOnly.value) { viewer.value?.clearSelection(); return }
  if (!store.repository) { viewer.value?.clearSelection(); app.toast('Замечания к строкам доступны только в git-репозитории', 'error'); return }
  composing.value = { scope: 'line', side: selection.side, start: selection.startLine, end: selection.endLine }
}
function onMarker(line: number, side: CodeSide) {
  if (!reviewReadOnly.value && store.repository) composing.value = { scope: 'line', side, start: line, end: line }
}
async function saveDraft(value: { kind: 'fix' | 'question'; text: string; refs: string[] }) {
  const c = composing.value
  const file = store.selectedPath
  if (!c || !file) return
  const owner = store.review?.id ?? store.projectId, where = composeWhere.value
  draftBusy.value = true; draftError.value = ''
  try {
    const comparison = c.scope === 'line' && c.side === 'old' && shownDiffBase.value
      ? { comparison_base: shownDiffBase.value }
      : store.effectiveBase === 'remote' ? { comparison_ref: store.remoteRef } : {}
    await store.addDraft(c.scope === 'file'
      ? { scope: 'file', file, ...value }
      : { scope: 'line', file, side: c.side, line_start: c.start, line_end: c.end, ...value, ...comparison }, origin.value.type, origin.value.id)
    useDraftsStore().clearPrefix(`code-review:${owner}:composer:${where}:`)
    useDraftsStore().clearPrefix(`code-review:${owner}:composer:${file}:`)
    cancelCompose()
  } catch (cause) { draftError.value = cause instanceof Error ? cause.message : 'Не удалось сохранить'; app.toast(draftError.value, 'error') }
  finally { draftBusy.value = false }
}

// The server re-anchors the lines of a file by their snippet when it is opened; a moved anchor reloads the review.
let anchoring = 0
async function reanchor() {
  const review = store.review
  const path = store.selectedPath
  if (!review || !path || !store.file) return
  const turn = ++anchoring
  const change = store.changes.find(c => c.path === path)
  const sides: CodeSide[] = change && ['M', 'D', 'R'].includes(change.status) ? ['new', 'old'] : ['new']
  try {
    const key = (i: CodeReviewItem) => `${i.line_start}:${i.line_end}:${i.outdated}`
    const before = new Map(store.items.map(i => [i.id, key(i)]))
    const moved = (await Promise.all(sides.map(side => codeReviewsApi.fileItems(props.projectId, review.id, path, side, undefined, store.workspaceId)))).flat()
    if (turn === anchoring && moved.some(i => before.get(i.id) !== key(i))) await store.refresh()
  } catch { /* anchors stay as stored */ }
}
watch([() => store.selectedPath, () => store.file, () => store.review?.id], () => { void reanchor() })
watch(() => store.selectedPath, () => { composing.value = null })

// --- navigation ------------------------------------------------------------
async function selectLeft(tab: LeftTab) {
  leftCollapsed.value = false
  leftTab.value = tab
  if (tab === 'files') { await nextTick(); if (store.selectedPath) tree.value?.reveal(store.selectedPath) }
  if (tab === 'search') { await nextTick(); search.value?.focus() }
}

/** Opens a file; `line` scrolls to it once the content is on screen, `search` also highlights the query there. */
async function open(path: string, as: 'diff' | 'file', line?: number, side: CodeSide = 'new', search?: FindOptions): Promise<boolean> {
  const mine = opening
  fileTabs.open(fileState.value, path, as)
  if (!(await activate(path))) return false
  if (mine !== opening || store.selectedPath !== path) return false
  if (line) {
    // The viewer mounts one tick after the file arrives.
    await nextTick(); await nextTick()
    if (search) await viewer.value?.openFind?.(search, line)
    else {
      viewer.value?.clearFind?.()
      await viewer.value?.scrollToLine(line, side)
    }
  } else viewer.value?.clearFind?.()
  return true
}
/** Selecting a tab preserves its own file/diff mode. Missing files leave their neighbour active. */
async function activate(path: string) {
  const mine = opening
  fileState.value.active = path
  if (store.selectedPath !== path) await store.selectFile(path)
  if (mine !== opening || store.selectedPath !== path || fileState.value.active !== path) return false
  if (!store.file && !store.shownChanges.some(change => change.path === path)) { await closeFile(path); return false }
  return true
}
async function closeFile(path: string) {
  const wasActive = fileState.value.active === path
  fileTabs.close(fileState.value, path)
  if (!wasActive) return
  if (fileState.value.active) await activate(fileState.value.active)
  else await store.selectFile(null)
}
async function closeAllFiles() {
  fileTabs.closeAll(fileState.value)
  await store.selectFile(null)
}
async function closeOtherFiles(path: string) {
  fileTabs.closeOthers(fileState.value, path)
  await activate(path)
}
// Refresh closes a file that disappeared; restarting the store must preserve remembered tabs.
watch(() => store.selectedPath, path => {
  if (ready.value && path === null && fileState.value.active) void closeFile(fileState.value.active)
})
const openChange = (change: GitChange) => open(change.path, 'diff')

async function showInTree(path: string, select = false) {
  if (select && store.selectedPath !== path) void activate(path)
  leftCollapsed.value = false
  leftTab.value = 'files'
  await nextTick()
  tree.value?.reveal(path)
}
async function goto(item: CodeReviewItem) {
  if (!item.file) return
  const changed = store.changes.some(c => c.path === item.file)
  const as = item.side === 'old' || (changed && store.selectedPath !== item.file) ? 'diff' : store.selectedPath === item.file ? mode.value : 'file'
  await open(item.file, as)
  if (store.selectedPath !== item.file) return
  if (item.side === 'old' && !locatedItems.value.some(candidate => candidate.id === item.id)) return
  visibility.reveal(item.id)
  await nextTick()
  if (item.scope === 'line' && item.line_start) await viewer.value?.scrollToLine(item.line_start, item.side)
}
async function gotoExternal(t: ExternalThread) {
  if (!t.path) return
  const changed = store.changes.some(c => c.path === t.path)
  await open(t.path, t.side === 'old' || changed ? 'diff' : 'file')
  if (store.selectedPath !== t.path) return
  visibility.reveal('external:' + t.id)
  await nextTick()
  if (t.line) await viewer.value?.scrollToLine(t.line, t.side)
}
/** «Разобрать с агентом»: the colleague's comment becomes an ordinary review item, discussed in its thread. */
const canDiscuss = computed(() => !!store.repository && !reviewReadOnly.value)
async function discussExternal(t: ExternalThread) {
  const quote = t.notes.map(n => '> **' + n.author + ':** ' + n.body.replace(/\r?\n/g, '\n> ')).join('\n>\n')
  const text = 'Комментарий из МР:\n\n' + quote + '\n\nРазберись, прав ли коллега.'
  try {
    await store.addDraft(t.path && t.line != null && store.changes.some(c => c.path === t.path)
      ? { scope: 'line', file: t.path, side: t.side, line_start: t.line, line_end: t.line, kind: 'question', text, refs: [] }
      : { scope: 'general', kind: 'question', text, refs: [] }, origin.value.type, origin.value.id)
    app.toast('Комментарий добавлен в замечания', 'success')
  } catch (cause) { app.toast(cause instanceof Error ? cause.message : 'Не удалось добавить пункт', 'error') }
}
// --- right panel: the review and its agent ---------------------------------------
const attention = computed(() => store.items.filter(item => threadState(item, store.messages) === 'waiting').length)
const chats = useChatStore()
/** Latest session of each review role: an agent waiting for the developer or failed. */
const reviewAgentsAttention = computed(() => {
  const ids = new Set(store.rounds.map(round => round.session_id).filter((id): id is string => !!id))
  const seen = new Set<string>()
  let count = 0
  const sessions = (chats.sessions ?? []).filter(session => ids.has(session.id)).sort((a, b) => (b.created_at ?? '').localeCompare(a.created_at ?? ''))
  for (const session of sessions) {
    if (seen.has(session.role)) continue
    seen.add(session.role)
    if (session.status === 'waiting' || session.status === 'error') count++
  }
  return count
})
const remarksAttention = computed(() => attention.value + reviewAgentsAttention.value)
// --- right panel tabs: the review, «Завершение работ» and the branch's MR ----------
type RightTab = 'remarks' | 'finish' | 'mr' | 'conflicts'
const route = useRoute()
const finish = useFinishStore()
const finishStages = stages
const rightTab = ref<RightTab>(route.query.finish === '1' ? 'finish' : 'remarks')
const finishDone = computed(() => !!finish.run && ['complete', 'cancelled'].includes(finish.run.status))
const finishAttention = computed(() => !!finish.run && ['waiting', 'error'].includes(finish.run.status))
function showRight(tab: RightTab) { rightCollapsed.value = false; rightTab.value = tab }
watch(() => route.query.finish, value => { if (value === '1') showRight('finish') })
watch(() => props.openFinish, value => { if (value) showRight('finish') }, { immediate: true })
// --- the developer's merge/rebase: its conflicts and the agent resolving them ----------
const conflicts = useConflictsStore()
const conflictAttention = computed(() => conflicts.mode === 'answer' ? conflicts.questions.length : 0)
watch(() => conflicts.operation, operation => { if (!operation && rightTab.value === 'conflicts') rightTab.value = 'remarks' })
const rightTabs = computed(() => [
  ...(conflicts.operation ? [{ id: 'conflicts' as const, label: 'Конфликты', count: conflictAttention.value || conflicts.conflicted.length, warning: !!conflictAttention.value, hint: conflictAttention.value ? `Агент ждёт ответа: ${conflictAttention.value}` : 'Конфликтных файлов' }] : []),
  { id: 'remarks' as const, label: 'Замечания', count: remarksAttention.value || store.items.length, warning: !!remarksAttention.value, hint: remarksAttention.value ? `Ждут вашего ответа: ${remarksAttention.value}` : '' },
  { id: 'finish' as const, label: 'Завершение', count: finishAttention.value ? 1 : 0, warning: true, hint: finishAttention.value ? 'Ждёт вашего решения' : finish.run && !finishDone.value ? 'Идёт завершение · ' + (finishStages[finish.run.stage] || finish.run.stage) : 'Коммиты, push и МР' },
  { id: 'mr' as const, label: 'МР', count: 0, warning: false, hint: '' },
])
const rightRail = computed(() => [
  ...(conflicts.operation ? [{ id: 'conflicts', label: 'Конфликты', icon: 'conflicts' as const, count: conflictAttention.value || conflicts.conflicted.length, tone: conflictAttention.value ? 'warning' as const : undefined, dot: conflicts.state?.session?.status }] : []),
  { id: 'remarks', label: 'Замечания', icon: 'remarks' as const, count: remarksAttention.value || store.items.length, tone: remarksAttention.value ? 'warning' as const : undefined, dot: agent.session?.status },
  { id: 'finish', label: 'Завершение работ', icon: 'finish' as const, count: finishAttention.value ? 1 : 0, tone: 'warning' as const },
  { id: 'mr', label: 'МР', icon: 'mr' as const },
])
/** «Посмотреть правку»: the agent's changes of that round, opened at the file it named. */
async function showChange(roundId: string, file?: string) {
  await store.setBase('agent', roundId)
  const target = file && store.shownChanges.some(c => c.path === file) ? file : store.shownChanges[0]?.path
  leftCollapsed.value = false
  leftTab.value = 'changes'
  if (target) await open(target, 'diff')
}
/** A search hit: a line opens the file there and keeps the query highlighted; a file found by name opens like in the changes list. */
const openFound = (path: string, line?: number, search?: FindOptions) =>
  open(path, line || !store.changes.some(c => c.path === path) ? 'file' : 'diff', line, 'new', search)

function openRef(ref: string) {
  if (store.files.includes(ref)) void open(ref, 'file')
  else void showInTree(ref)
}

function onKey(event: KeyboardEvent) {
  if (!(event.ctrlKey || event.metaKey)) return
  const key = event.code || `Key${event.key.toUpperCase()}`
  // Ctrl+B / Ctrl+Alt+B toggle the side panels, as in VS Code; `code` works in any keyboard layout.
  if (key === 'KeyB' && !event.shiftKey) {
    event.preventDefault()
    if (event.altKey) rightCollapsed.value = !rightCollapsed.value
    else leftCollapsed.value = !leftCollapsed.value
    return
  }
  if (event.altKey) return
  if (key === 'KeyP' && !event.shiftKey) { event.preventDefault(); quickOpen.value = true }
  else if (key === 'KeyF' && event.shiftKey) {
    event.preventDefault()
    const selected = window.getSelection()?.toString().split('\n')[0]
    void selectLeft('search').then(() => search.value?.focus(selected))
  } else if (key === 'KeyF') {
    // The screen owns Ctrl+F: the browser find would not see the virtualised lines anyway.
    event.preventDefault()
    void viewer.value?.openFind()
  }
}

async function begin(projectId: string) {
  const mine = ++opening
  ready.value = false
  loaded.value = false
  await store.start(projectId, props.workspaceId ?? undefined, { quick: true })
  if (mine !== opening) return
  loaded.value = true
  const firstVisit = !fileState.value.initialized
  fileState.value.initialized = true
  // «Открыть в Коде» of the side panel adds or activates a tab, with its line and comparison.
  const asked = takeCodeOpen(projectId, props.workspaceId ?? null)
  if (asked) {
    if (asked.base !== 'head') await store.setBase(asked.base, asked.round)
    if (mine !== opening) return
    if (asked.path) { await open(asked.path, asked.mode, asked.line ?? undefined); if (mine === opening) ready.value = true; return }
  }
  const remembered = fileState.value.active
  if (remembered) await activate(remembered)
  else if (firstVisit) {
    const first = [...store.changes].sort((a, b) => a.path.localeCompare(b.path))[0]
    if (first) await open(first.path, 'diff')
  }
  if (mine === opening) {
    ready.value = true
  }
}

onMounted(() => { window.addEventListener('keydown', onKey) })
onBeforeUnmount(() => { opening++; ready.value = false; window.removeEventListener('keydown', onKey); store.stop(); git.stop(); conflicts.stop(); if (props.work) agent.work = null })
watch(() => [props.projectId, props.workspaceId] as const, ([id]) => { void begin(id) }, { immediate: true })
// Start the folder reads before the auxiliary Git metadata and conflict probe, so
// changes and the commit area do not wait behind them for connections.
watch(() => [props.projectId, props.workspaceId] as const, ([id]) => { void git.start(id, props.workspaceId ?? undefined) }, { immediate: true })
watch(() => [props.projectId, props.workspaceId] as const, ([id]) => { void conflicts.start(id, props.workspaceId ?? undefined) }, { immediate: true })

// A file link from Markdown opens here when this screen already owns the place (side code is unavailable).
const linkRequest = computed(() => links.peek(props.projectId, props.workspaceId ?? null))
async function consumeLink() {
  if (!ready.value) return
  const pending = linkRequest.value
  if (!pending) return
  const request = links.take(props.projectId, props.workspaceId ?? null, pending.id)
  if (!request) return
  if (!(await open(request.path, request.mode, request.line ?? undefined))) app.toast(`Файл не найден: ${request.path}`, 'error')
}
watch([ready, linkRequest], () => { if (ready.value && linkRequest.value) void consumeLink() }, { immediate: true, flush: 'sync' })
</script>

<style scoped>
.ct { --diff-add: var(--syntax-added); --diff-del: var(--danger-hover); --diff-mod: var(--blue-hover); display: flex; flex-direction: column; flex: 1; min-height: 0; min-width: 0; background: var(--bg); }
.ct-head { display: flex; align-items: center; gap: 8px; flex-shrink: 0; min-height: 38px; padding: 4px 14px; border-bottom: 1px solid var(--border); font-size: var(--fs-md); }
.ct-crumb { padding: 2px 8px; font: inherit; font-size: var(--fs-sm); color: var(--blue-hover); background: none; border: none; cursor: pointer; }
.ct-crumb:hover { text-decoration: underline; }
.ct-head-commit { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--text-muted); }
.ct-head-commit code { font-size: var(--fs-sm); }
.ct-sep { color: var(--text-faint); }
.ct-total { white-space: nowrap; color: var(--text-muted); }
.ct-review { white-space: nowrap; color: var(--blue-hover); font-weight: 500; }
.ct-review.readonly { color: var(--warning-text); }
.ct-muted { color: var(--text-muted); font-size: var(--fs-sm); }
.ct-warn { font-size: var(--fs-sm); color: var(--warning-text); }
.ct-spacer { flex: 1; }
.ct-refresh { width: 26px; height: 24px; font-size: var(--fs-lg); line-height: 1; color: var(--text-muted); background: none; border: 1px solid var(--border-strong); border-radius: var(--radius-sm); cursor: pointer; }
.ct-refresh:hover:not(:disabled) { color: var(--text); background: var(--bg3); }
.ct-refresh:disabled { cursor: progress; }
.ct-crumb:focus-visible, .ct-refresh:focus-visible, .ct-tab:focus-visible, .ct-link:focus-visible { outline: 2px solid var(--blue); outline-offset: 1px; border-radius: var(--radius-sm); }
.ct-refresh.spinning { animation: ct-spin 0.9s linear infinite; }
@keyframes ct-spin { to { transform: rotate(360deg); } }
.ct-op { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; flex-shrink: 0; padding: 6px 14px; font-size: var(--fs-sm); border-bottom: 1px solid var(--border); background: var(--warning-bg, var(--bg2)); box-shadow: inset 3px 0 0 var(--warning); }
.ct-stale { display: flex; flex-direction: column; gap: 8px; flex-shrink: 0; padding: 8px 14px; font-size: var(--fs-sm); border-bottom: 1px solid var(--border); background: var(--warning-soft); box-shadow: inset 3px 0 0 var(--warning); }
.ct-stale-head { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; }
.ct-stale-reason { min-width: 0; flex: 1 1 180px; color: var(--text); }
.ct-stale-deltas { display: flex; flex-direction: column; gap: 6px; }
.ct-stale-delta { display: flex; flex-direction: column; gap: 3px; padding: 6px 8px; border: 1px solid var(--border); border-radius: var(--radius-sm); background: var(--bg); }
.ct-delta-title { font-weight: 600; color: var(--text); }
.ct-delta-files { color: var(--text-muted); overflow-wrap: anywhere; }
.ct-delta-stat { margin: 0; white-space: pre-wrap; overflow-wrap: anywhere; font-family: var(--font-mono); font-size: var(--fs-xs); color: var(--text-muted); }
.ct-delta-diff summary { cursor: pointer; color: var(--blue-hover); }
.ct-delta-diff pre { margin: 4px 0 0; max-height: 160px; overflow: auto; white-space: pre-wrap; overflow-wrap: anywhere; font-family: var(--font-mono); font-size: var(--fs-xs); color: var(--text-muted); }
.ct-op-text { flex: 1 1 320px; min-width: 0; color: var(--text); }
.ct-link { padding: 0 6px; font: inherit; font-size: var(--fs-sm); color: var(--blue-hover); background: none; border: none; cursor: pointer; white-space: nowrap; }
.ct-link:hover { text-decoration: underline; }
.ct-body { flex: 1; min-height: 0; display: grid; grid-template-columns: 300px 0 minmax(0, 1fr) 0 380px; }
.ct-resizer { position: relative; z-index: var(--z-local-raised); width: 0; cursor: col-resize; outline: none; }
.ct-resizer::before { content: ''; position: absolute; top: 0; bottom: 0; left: -3px; width: 6px; opacity: 0.6; transition: background var(--motion-fast); }
.ct-resizer:hover::before, .ct-resizer:focus-visible::before { background: var(--blue); }
.ct-left { display: flex; flex-direction: column; min-width: 0; min-height: 0; border-right: 1px solid var(--border); background: var(--bg); }
.ct-tabs { display: flex; flex-shrink: 0; align-items: center; gap: 4px; padding-right: 4px; border-bottom: 1px solid var(--border); }
/* The tabs take the row, the collapse button sits at its end on the tabs' centre line; the bar draws the line itself. */
.ct-tabs > :first-child { flex: 1; min-width: 0; border-bottom: 0; }
.ct-tab { flex: 1; padding: 7px 4px; font: inherit; font-size: var(--fs-sm); font-weight: 500; color: var(--text-muted); background: none; border: none; border-bottom: 2px solid transparent; margin-bottom: -1px; cursor: pointer; white-space: nowrap; }
.ct-tab:hover { color: var(--text); }
.ct-tab.active { color: var(--text); border-bottom-color: var(--blue); }
/* The remark count of a file: smaller than a shared badge so it does not outweigh the file name. */
.ct-file-notes { display: inline-flex; align-items: center; gap: 2px; height: 16px; padding: 0 5px; font-size: var(--fs-xs); font-weight: var(--fw-medium); line-height: var(--lh-tight); white-space: nowrap; border-radius: var(--radius-pill); background: var(--bg3); color: var(--text-muted); }
.ct-count.warning { background: var(--warning-text); color: var(--bg); }
.ct-collapse { flex-shrink: 0; width: 28px; font: inherit; font-size: var(--fs-md); color: var(--text-faint); background: none; border: none; cursor: pointer; }
.ct-collapse:hover { color: var(--text); }
.ct-collapse:focus-visible { outline: 2px solid var(--blue); outline-offset: -2px; }
.ct-resizer.off { pointer-events: none; }
.ct-count { margin-left: 5px; padding: 0 5px; font-size: var(--fs-xs); font-weight: 600; border-radius: var(--radius-pill); background: var(--bg3); color: var(--text-muted); }
.ct-pane { flex: 1; min-height: 0; display: flex; flex-direction: column; }
.ct-scroll { flex: 1; min-height: 0; overflow-y: auto; }
.ct-empty-tab { padding: 14px; }
/* The last block fills the pane; toolbars above it (comparison switch) keep their height. */
.ct-pane > * { flex-shrink: 0; }
.ct-pane > :last-child { flex: 1; min-height: 0; }
.ct-center { display: flex; flex-direction: column; min-width: 0; min-height: 0; padding-bottom: var(--sp-2); }
.ct-viewer { flex: 1; }
.ct-right { display: flex; flex-direction: column; min-height: 0; min-width: 0; border-left: 1px solid var(--border); background: var(--bg); }
.ct-notes { display: flex; flex-direction: column; gap: 6px; flex-shrink: 0; max-height: 40%; overflow-y: auto; padding: 8px 12px; border-bottom: 1px solid var(--border); background: var(--bg2); }
.ct-widget { display: flex; flex-direction: column; gap: 4px; }
.ct-badge { flex-shrink: 0; font-size: var(--fs-xs); color: var(--text-muted); }
.plus { color: var(--diff-add); }
.minus { color: var(--diff-del); }
</style>
