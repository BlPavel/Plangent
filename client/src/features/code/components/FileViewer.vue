<template>
  <div class="fv">
    <div v-if="!path" class="fv-empty">
      <div class="fv-empty-title">Файл не выбран</div>
      <div class="fv-empty-text">Выберите файл слева. <kbd>Ctrl</kbd>+<kbd>P</kbd> — перейти к файлу, <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>F</kbd> — поиск по проекту.</div>
    </div>
    <div v-else-if="!viewerFile" class="fv-empty">
      <AppErrorNotice v-if="loadError" :message="loadError" @dismiss="loadError = ''" />
      <span v-else>{{ loadError === '' ? 'Файл недоступен' : 'Загрузка…' }}</span>
    </div>
    <CodeView
      v-else
      ref="view" v-model:mode="mode" v-model:ignore-whitespace="ignoreWhitespace"
      :file="viewerFile" :side="'new'" :hunks="hunks" :original-path="change?.originalPath"
      :image-src="viewerFile.kind === 'image' ? codeApi.imageUrl(projectId, viewerFile.path, store.workspaceId) + '&v=' + store.file?.size : undefined"
      :markers="markers" :old-markers="oldMarkers" :widget-lines="widgetLines" :old-widget-lines="oldWidgetLines"
      @select="emit('select', $event)" @marker-click="(line, side) => emit('marker-click', line, side)"
    >
      <template #header="{ path: headerPath }"><slot name="header" :path="headerPath" :change="change" /></template>
      <template #widget="slotProps"><slot name="widget" v-bind="slotProps" /></template>
      <template #notes="{ path: notesPath }"><slot name="notes" :path="notesPath" /></template>
    </CodeView>
  </div>
</template>

<script setup lang="ts">
import { computed, nextTick, ref, watch } from 'vue'
import AppErrorNotice from '@shared/ui/AppErrorNotice.vue'
import { CodeView, parseUnifiedDiff, type CodeSide, type DiffHunk, type FindOptions, type LineMarker, type LineSelection, type ViewerFile } from '@shared/code-viewer'
import { codeApi } from '../api'
import { useCodeContext } from '../stores/context'

const props = withDefaults(defineProps<{
  projectId: string
  markers?: LineMarker[]
  oldMarkers?: LineMarker[]
  widgetLines?: number[]
  oldWidgetLines?: number[]
}>(), { markers: () => [], oldMarkers: () => [], widgetLines: () => [], oldWidgetLines: () => [] })
const emit = defineEmits<{ select: [selection: LineSelection]; 'marker-click': [line: number, side: CodeSide] }>()
defineSlots<{
  header?(props: { path: string; change?: { originalPath?: string; status: string } }): unknown
  widget?(props: { line: number; side: CodeSide; path: string }): unknown
  notes?(props: { path: string }): unknown
}>()
const mode = defineModel<'diff' | 'file'>('mode', { default: 'file' })

const store = useCodeContext()
const view = ref<InstanceType<typeof CodeView>>()
const hunks = ref<DiffHunk[] | undefined>()
const loadError = ref<string | null>(null)
const ignoreWhitespace = ref(false)

const path = computed(() => store.selectedPath)
const change = computed(() => store.shownChanges.find(c => c.path === path.value))

// «Всё, что вошло в ревью» shows the file as it was at the end of the review, not as it is on disk now.
const atEnd = ref<{ path: string; end: string; content: string } | null>(null)
let endRequest: AbortController | undefined
async function loadAtEnd() {
  endRequest?.abort()
  const target = path.value
  const end = store.diffEnds?.end
  if (!['review', 'remote'].includes(store.effectiveBase) || !target || !end) { atEnd.value = null; return }
  if (atEnd.value?.path === target && atEnd.value.end === end) return
  const mine = endRequest = new AbortController()
  try {
    const { content } = await codeApi.oldFile(props.projectId, target, end, mine.signal, store.workspaceId)
    if (!mine.signal.aborted) atEnd.value = { path: target, end, content }
  } catch {
    // Absent at the end of the review (deleted): the Diff shows the removed lines against an empty file.
    if (!mine.signal.aborted) atEnd.value = { path: target, end, content: '' }
  }
}
watch([path, () => store.effectiveBase, () => store.diffEnds?.end], () => { void loadAtEnd() }, { immediate: true })

/** A deleted file is gone from disk; it is shown as an empty file with the removed lines in the Diff. */
const viewerFile = computed<ViewerFile | null>(() => {
  if (['review', 'remote'].includes(store.effectiveBase) && path.value) {
    if (store.shownStats[path.value]?.binary) return { path: path.value, size: 0, kind: 'binary' }
    const found = atEnd.value
    return found && found.path === path.value && found.end === store.diffEnds?.end ? { path: path.value, size: found.content.length, kind: 'text', content: found.content } : null
  }
  if (store.file && store.file.path === path.value) return store.file
  if (path.value && change.value?.status === 'D') return { path: path.value, size: 0, kind: 'text', content: '' }
  return null
})

let controller: AbortController | undefined
async function loadDiff() {
  controller?.abort()
  const target = path.value
  const current = change.value
  if (!target || !current) { hunks.value = undefined; return }
  const mine = controller = new AbortController()
  try {
    const ends = store.diffEnds
    const { diff } = await store.diff(target, { originalPath: current.originalPath, ignoreWhitespace: ignoreWhitespace.value, ...(ends ?? {}) }, mine.signal)
    if (!mine.signal.aborted) hunks.value = parseUnifiedDiff(diff)
  } catch {
    // The file stays viewable without its diff; a failed refresh keeps the last hunks.
    if (!mine.signal.aborted && !hunks.value) hunks.value = undefined
  }
}
// Removed rows only belong to the file and base that produced them.
const diffBase = computed(() => store.effectiveBase === 'head' ? store.head : store.diffEnds?.base)
watch([path, diffBase], () => { hunks.value = undefined; loadError.value = null })
// The store keeps `file` while its content is unchanged, so a refresh alone does not refetch the
// diff; a commit moves HEAD, and the line counts catch the rest (e.g. a file without content).
const lineStat = computed(() => { const stat = path.value ? store.shownStats[path.value] : undefined; return stat ? `${stat.added}:${stat.deleted}` : '' })
watch([path, () => change.value?.status, () => change.value?.originalPath, () => store.file, () => store.head, lineStat, () => store.diffEnds?.base, () => store.diffEnds?.end, ignoreWhitespace], () => { void loadDiff() }, { immediate: true })
watch(() => store.error, error => { loadError.value = error })

async function scrollToLine(line: number, side: CodeSide = 'new') {
  await nextTick()
  await view.value?.scrollToLine(line, side)
}
defineExpose({
  scrollToLine,
  openFind: (options?: FindOptions, line?: number) => view.value?.openFind?.(options, line),
  clearFind: () => view.value?.clearFind?.(),
  clearSelection: () => view.value?.clearSelection(),
})
</script>

<style scoped>
.fv { height: 100%; min-width: 0; min-height: 0; display: flex; flex-direction: column; }
.fv > :deep(.code-view) { flex: 1; }
.fv-empty { margin: auto; max-width: 360px; padding: 24px; text-align: center; font-size: var(--fs-md); color: var(--text-muted); }
.fv-empty-title { margin-bottom: 6px; font-size: var(--fs-lg); font-weight: 600; color: var(--text); }
kbd { font-family: inherit; font-size: var(--fs-xs); padding: 0 4px; border: 1px solid var(--border-strong); border-radius: var(--radius-4); background: var(--bg3); }
</style>
