<template>
  <div class="code-view" :class="{ 'diff-mode': effectiveMode === 'diff', 'fit-content': fitContent }" :style="{ '--digits': gutter.digits, '--cols': gutter.columns }">
    <div class="cv-header">
      <!-- eslint-disable-next-line vue/no-v-html -- bundled icon set, not user input -->
      <span class="cv-icon" v-html="iconSvg(fileIconName(file.path.split('/').pop() ?? ''))" />
      <span class="cv-path" :title="file.path"><template v-if="originalPath && originalPath !== file.path"><span class="cv-rename">R</span> {{ originalPath }} → </template>{{ file.path }}</span>
      <template v-if="hasDiff">
        <span class="cv-stats" title="Добавлено / удалено строк"><span class="cv-plus">+{{ stats.added }}</span> <span class="cv-minus">−{{ stats.deleted }}</span></span>
        <span v-if="blockRows.length" class="cv-nav">
          <AppButton size="xs" variant="subtle" type="button" title="Предыдущее изменение" @click="step(-1)">↑</AppButton>
          <span class="cv-nav-count">{{ currentBlock >= 0 ? currentBlock + 1 : '–' }}/{{ blockRows.length }}</span>
          <AppButton size="xs" variant="subtle" type="button" title="Следующее изменение" @click="step(1)">↓</AppButton>
        </span>
        <AppCheckbox v-if="effectiveMode === 'diff' && ignoreWhitespace !== undefined" :model-value="!!ignoreWhitespace" title="Игнорировать пробелы и переводы строк" @update:model-value="ignoreWhitespace = $event">без пробелов</AppCheckbox>
        <AppButton size="xs" variant="subtle" v-if="effectiveMode === 'diff' && hasFolds" type="button" class="cv-link" @click="expandAll = !expandAll">{{ expandAll ? 'Свернуть' : 'Развернуть всё' }}</AppButton>
        <AppSegmented v-model="mode" :options="[{value:'diff',label:'Diff'},{value:'file',label:'Файл'}]" label="Режим просмотра" />
      </template>
      <AppSegmented v-if="isMarkdown && effectiveMode === 'file'" v-model="markdownMode" :options="[{value:'preview',label:'Превью'},{value:'source',label:'Исходник'}]" label="Режим markdown" />
      <slot name="header" :path="file.path" />
    </div>

    <div v-if="findOpen && canFind" class="cv-find" role="search">
      <AppInput
        size="sm"
        ref="findInput" v-model="findText" class="cv-find-input" :invalid="!!findError" placeholder="Найти в файле" spellcheck="false"
        :title="findError" @keydown.enter.prevent="stepFind($event.shiftKey ? -1 : 1)" @keydown.esc.prevent="closeFind"
      />
      <AppButton size="xs" variant="subtle" type="button" class="cv-find-opt" :pressed="findCase" title="Учитывать регистр" @click="findCase = !findCase">Aa</AppButton>
      <AppButton size="xs" variant="subtle" type="button" class="cv-find-opt" :pressed="findWord" title="Слово целиком" @click="findWord = !findWord">ab</AppButton>
      <AppButton size="xs" variant="subtle" type="button" class="cv-find-opt" :pressed="findRegex" title="Регулярное выражение" @click="findRegex = !findRegex">.*</AppButton>
      <span class="cv-find-count">{{ !findText ? '' : findError ? 'ошибка' : hits.length ? `${activeHit + 1} из ${hits.length}` : 'нет совпадений' }}</span>
      <AppButton size="xs" variant="subtle" type="button" class="cv-find-opt" title="Предыдущее (Shift+Enter)" :disabled="!hits.length" @click="stepFind(-1)">↑</AppButton>
      <AppButton size="xs" variant="subtle" type="button" class="cv-find-opt" title="Следующее (Enter)" :disabled="!hits.length" @click="stepFind(1)">↓</AppButton>
      <AppButton size="xs" variant="subtle" type="button" class="cv-find-opt" title="Закрыть (Esc)" @click="closeFind"><IconClose /></AppButton>
    </div>

    <slot name="notes" :path="file.path" />

    <div v-if="file.kind === 'image'" class="cv-note cv-image">
      <img v-if="imageSrc" :src="imageSrc" :alt="file.path" />
      <span v-else>Превью недоступно</span>
    </div>
    <div v-else-if="file.kind === 'binary'" class="cv-note">Бинарный файл ({{ formatSize(file.size) }})</div>
    <div v-else-if="file.kind === 'too-large'" class="cv-note">Файл слишком большой ({{ formatSize(file.size) }}), просмотр отключён</div>
    <div v-else-if="isMarkdown && effectiveMode === 'file' && markdownMode === 'preview'" class="cv-preview">
      <MessageMarkdown :key="file.path" :text="file.content ?? ''" :smooth="false" :base-path="file.path" />
    </div>
    <div v-else-if="effectiveMode === 'diff' && !rows.length" class="cv-note">Изменений нет</div>
    <div v-else ref="scroller" class="cv-scroll" :style="fitContent ? { height: totalHeight + scrollbarHeight + FIT_CONTENT_PADDING * 2 + 4 + 'px', paddingBlock: FIT_CONTENT_PADDING + 'px' } : undefined" @scroll.passive="onScroll">
      <div class="cv-body" :style="{ height: totalHeight + 'px' }">
        <div class="cv-window" :style="{ transform: `translateY(${windowTop}px)` }">
          <template v-for="index in visible" :key="index">
            <div v-if="rows[index].kind === 'fold'" class="cv-line cv-fold">
              <span class="cv-gutter" />
              <AppButton size="xs" variant="subtle" type="button" class="cv-fold-button" @click="expandFold(foldStart(rows[index]))">⋯ Показать {{ foldCount(rows[index]) }} {{ plural(foldCount(rows[index])) }}</AppButton>
            </div>
            <div v-else class="cv-line" :class="lineClass(rows[index])" :data-line="lineOf(rows[index])" :data-side="sideOf(rows[index])">
              <span class="cv-gutter" :class="stripeClass(rows[index])" @mousedown.prevent="startSelect(rows[index], $event)" @mouseenter="extendSelect(rows[index])">
                <AppButton
                  size="xs" variant="subtle"
                  v-if="markerFor(rows[index])"
                  type="button"
                  class="cv-marker"
                  :title="markerFor(rows[index])?.title ?? 'Замечания к строке'"
                  @mousedown.stop
                  @click.stop="emit('marker-click', lineOf(rows[index]), sideOf(rows[index]))"
                >💬<sup v-if="(markerFor(rows[index])?.count ?? 0) > 1">{{ markerFor(rows[index])?.count }}</sup></AppButton>
                <span v-if="gutter.old" class="cv-number cv-old">{{ oldNumber(rows[index]) }}</span>
                <span v-if="gutter.new" class="cv-number">{{ newNumber(rows[index]) }}</span>
              </span>
              <span v-if="effectiveMode === 'diff'" class="cv-sign">{{ signOf(rows[index]) }}</span>
              <!-- eslint-disable-next-line vue/no-v-html -- highlight.js output is escaped -->
              <code class="cv-text hljs" v-html="htmlOf(rows[index], index) || ' '" />
            </div>
            <div v-if="widgetRowSet.has(index)" :ref="el => watchWidget(el as HTMLElement | null, widgetKey(rows[index]))" class="cv-widget">
              <slot name="widget" :line="lineOf(rows[index])" :side="sideOf(rows[index])" :path="file.path" />
            </div>
          </template>
        </div>
      </div>
    </div>
  </div>
</template>

<script setup lang="ts">
import AppButton from '@shared/ui/AppButton.vue'
import AppInput from '@shared/ui/AppInput.vue'
import AppCheckbox from '@shared/ui/AppCheckbox.vue'
import AppSegmented from '@shared/ui/AppSegmented.vue'
import { IconClose } from '@shared/ui/icons'
import { computed, nextTick, onBeforeUnmount, onMounted, reactive, ref, watch } from 'vue'
import { MessageMarkdown } from '@shared/markdown'
import { changeBlocks, diffRows, diffStats, fileRows, stripes, type DiffHunk, type DiffRow } from './diff-model'
import { fileIconName, iconSvg } from './file-icons'
import { findInLine, findPattern, markHtml, type FindOptions, type TextRange } from './find'
import { highlightLines } from './highlight'
import type { CodeSide, LineMarker, LineSelection, ViewerFile } from './types'

const LINE_HEIGHT = 20
const FIT_CONTENT_PADDING = 2
const OVERSCAN = 20
const WIDGET_ESTIMATE = 96

const props = withDefaults(defineProps<{
  file: ViewerFile
  /** Size to content, including scrollbars, within the consumer's maximum height. */
  fitContent?: boolean
  /** URL for image files. */
  imageSrc?: string
  /** Which version of the file is shown in "file" mode; reported back in `select`. */
  side?: CodeSide
  /** Hunks of the file against the chosen base; enables the Diff mode and the margin stripes. */
  hunks?: DiffHunk[]
  /** Pre-rename path, shown as `R old → new`. */
  originalPath?: string
  markers?: LineMarker[]
  /** Markers on removed lines (Diff mode), keyed by old line. */
  oldMarkers?: LineMarker[]
  /** New-side lines that get a `widget` slot rendered under them. */
  widgetLines?: number[]
  /** Old-side lines of removed rows that get a `widget` slot. */
  oldWidgetLines?: number[]
}>(), { side: 'new', imageSrc: undefined, hunks: undefined, originalPath: undefined, markers: () => [], oldMarkers: () => [], widgetLines: () => [], oldWidgetLines: () => [] })
const emit = defineEmits<{
  select: [selection: LineSelection]
  'marker-click': [line: number, side: CodeSide]
}>()
defineSlots<{
  header?(props: { path: string }): unknown
  widget?(props: { line: number; side: CodeSide; path: string }): unknown
  /** Full-width area between the header and the content, e.g. file-level comments. */
  notes?(props: { path: string }): unknown
}>()
const mode = defineModel<'diff' | 'file'>('mode', { default: 'file' })
/** A boolean from the consumer shows the "ignore whitespace" checkbox; the consumer refetches the hunks. */
const ignoreWhitespace = defineModel<boolean | undefined>('ignoreWhitespace', { default: undefined })

const scroller = ref<HTMLElement>()
const markdownMode = ref<'preview' | 'source'>('preview')
const scrollTop = ref(0)
const viewHeight = ref(600)
const scrollbarHeight = ref(0)
const widgetHeights = reactive(new Map<string, number>())
const expanded = reactive(new Set<number>())
const expandAll = ref(false)
const currentBlock = ref(-1)

const hasDiff = computed(() => props.file.kind === 'text' && props.hunks !== undefined)
const effectiveMode = computed(() => (hasDiff.value ? mode.value : 'file'))
const isMarkdown = computed(() => props.file.kind === 'text' && /\.(md|markdown|mdx)$/i.test(props.file.path))
const content = computed(() => props.file.content ?? '')
const lineHtml = computed(() => (props.file.kind === 'text' && content.value !== '' ? highlightLines(props.file.path, content.value) : []))
const lineCount = computed(() => lineHtml.value.length)
const hunkList = computed(() => props.hunks ?? [])
const stats = computed(() => diffStats(hunkList.value))
const stripeAt = computed(() => (hasDiff.value && effectiveMode.value === 'file' ? stripes(hunkList.value, lineCount.value) : new Map()))
const rows = computed<DiffRow[]>(() => {
  if (props.file.kind !== 'text') return []
  return effectiveMode.value === 'diff'
    ? diffRows(hunkList.value, lineCount.value, { expanded, expandAll: expandAll.value })
    : fileRows(lineCount.value)
})
/** Width of the line numbers; a diff shows only the sides it has (a new file has no old numbers). */
const gutter = computed(() => {
  const diff = effectiveMode.value === 'diff'
  const old = diff && rows.value.some(row => row.kind === 'deleted' || (row.kind === 'context' && row.oldLine !== undefined))
  const fresh = !diff || rows.value.some(row => row.kind === 'added' || row.kind === 'context')
  const last = Math.max(lineCount.value, ...hunkList.value.map(hunk => hunk.oldStart + hunk.oldLines))
  return { old, new: fresh, digits: Math.max(2, String(last).length), columns: Number(old) + Number(fresh) }
})
const hasFolds = computed(() => expandAll.value || expanded.size > 0 || rows.value.some(row => row.kind === 'fold'))

/** Row index of the first row of every change block, in order. */
const blockRows = computed<number[]>(() => {
  if (!hasDiff.value) return []
  if (effectiveMode.value === 'file') return changeBlocks(hunkList.value).map(block => Math.max(0, Math.min(lineCount.value - 1, block.newLine - 1)))
  const result: number[] = []
  const changed = (row?: DiffRow) => row?.kind === 'added' || row?.kind === 'deleted'
  rows.value.forEach((row, index) => { if (changed(row) && !changed(rows.value[index - 1])) result.push(index) })
  return result
})

const sideOf = (row: DiffRow): CodeSide => (row.kind === 'deleted' ? 'old' : 'new')
const lineOf = (row: DiffRow): number => (row.kind === 'deleted' ? row.oldLine : row.kind === 'fold' ? row.start : row.newLine)
const foldStart = (row: DiffRow) => (row.kind === 'fold' ? row.start : 0)
const foldCount = (row: DiffRow) => (row.kind === 'fold' ? row.count : 0)
const oldNumber = (row: DiffRow) => (row.kind === 'deleted' ? row.oldLine : row.kind === 'context' ? row.oldLine ?? '' : '')
const newNumber = (row: DiffRow) => (row.kind === 'added' || row.kind === 'context' ? row.newLine : '')
const signOf = (row: DiffRow) => (row.kind === 'added' ? '+' : row.kind === 'deleted' ? '−' : '')
const plural = (n: number) => (n % 10 === 1 && n % 100 !== 11 ? 'строку' : n % 10 >= 2 && n % 10 <= 4 && (n % 100 < 12 || n % 100 > 14) ? 'строки' : 'строк')
const widgetKey = (row: DiffRow) => sideOf(row) + ':' + lineOf(row)
const lineClass = (row: DiffRow) => ({ selected: isSelected(row), added: row.kind === 'added', deleted: row.kind === 'deleted' })
const stripeClass = (row: DiffRow) => (row.kind === 'context' && effectiveMode.value === 'file' ? 'stripe-' + (stripeAt.value.get(row.newLine) ?? 'none') : '')

const markerAt = computed(() => new Map(props.markers.map(m => [m.line, m])))
const oldMarkerAt = computed(() => new Map(props.oldMarkers.map(m => [m.line, m])))
const markerFor = (row: DiffRow) => (row.kind === 'deleted' ? oldMarkerAt.value.get(row.oldLine) : row.kind === 'fold' ? undefined : markerAt.value.get(row.newLine))

const deletedHtml = new Map<string, string>()
function plainHtml(row: DiffRow): string {
  if (row.kind === 'fold') return ''
  if (row.kind !== 'deleted') return lineHtml.value[row.newLine - 1]
  let html = deletedHtml.get(row.text)
  if (html === undefined) { html = highlightLines(props.file.path, row.text)[0] ?? ''; deletedHtml.set(row.text, html) }
  return html
}
function htmlOf(row: DiffRow, index: number): string {
  const html = plainHtml(row)
  const found = rowHits.value.get(index)
  return found ? markHtml(html, found.ranges, found.current) : html
}

// In-file search (Ctrl+F): matches over the rows on screen, i.e. new lines and removed lines of the Diff.
const findOpen = ref(false)
const findText = ref('')
const findCase = ref(false)
const findWord = ref(false)
const findRegex = ref(false)
const findInput = ref<InstanceType<typeof AppInput>>()
const activeHit = ref(0)
const canFind = computed(() => props.file.kind === 'text' && !(isMarkdown.value && effectiveMode.value === 'file' && markdownMode.value === 'preview'))
const finder = computed(() => findPattern({ query: findText.value, caseSensitive: findCase.value, wholeWord: findWord.value, regex: findRegex.value }))
const findError = computed(() => finder.value.error)
const rawLines = computed(() => {
  const lines = content.value.split('\n').map(line => line.replace(/\r$/, ''))
  if (lines.length > 1 && lines[lines.length - 1] === '') lines.pop()
  return lines
})
const rowText = (row: DiffRow) => (row.kind === 'fold' ? '' : row.kind === 'deleted' ? row.text : rawLines.value[row.newLine - 1] ?? '')
const hits = computed<{ row: number; range: TextRange }[]>(() => {
  const pattern = findOpen.value && canFind.value ? finder.value.pattern : null
  if (!pattern) return []
  const result: { row: number; range: TextRange }[] = []
  rows.value.forEach((row, index) => {
    if (row.kind === 'fold') return
    for (const range of findInLine(rowText(row), pattern)) result.push({ row: index, range })
  })
  return result
})
const rowHits = computed(() => {
  const map = new Map<number, { ranges: TextRange[]; current: number }>()
  hits.value.forEach((hit, n) => {
    const entry = map.get(hit.row) ?? { ranges: [], current: -1 }
    if (n === activeHit.value) entry.current = entry.ranges.length
    entry.ranges.push(hit.range)
    map.set(hit.row, entry)
  })
  return map
})
let revealTurn = 0
function revealHit() {
  const hit = hits.value[activeHit.value]
  if (!hit) return
  scrollToRow(hit.row)
  const turn = ++revealTurn
  void nextTick(() => { if (turn === revealTurn) revealHitHorizontally() })
}
/** Long lines are scrolled sideways only when the current mark is outside the visible area. */
function revealHitHorizontally() {
  const el = scroller.value
  if (!el) return
  const mark = el.querySelector<HTMLElement>('mark.cv-hit-current')
  if (!mark) return
  const box = el.getBoundingClientRect?.()
  const markBox = mark.getBoundingClientRect?.()
  if (!box || !markBox || !box.width || !markBox.width) return
  const gutter = el.querySelector<HTMLElement>('.cv-line .cv-gutter')?.getBoundingClientRect?.().width ?? 0
  const left = box.left + gutter + 8
  const right = box.right - 8
  if (markBox.left >= left && markBox.right <= right) return
  const center = left + (right - left) / 2
  el.scrollLeft = Math.max(0, el.scrollLeft + markBox.left + markBox.width / 2 - center)
}
function stepFind(direction: 1 | -1) {
  if (!hits.value.length) return
  activeHit.value = (activeHit.value + direction + hits.value.length) % hits.value.length
  revealHit()
}
function hitOnLine(line: number): number {
  return hits.value.findIndex(hit => {
    const row = rows.value[hit.row]
    return !!row && row.kind !== 'fold' && row.kind !== 'deleted' && row.newLine === line
  })
}
/** Makes the first match on `line` current, expanding the fold or picking the nearest match when needed. */
async function selectHitOnLine(line: number): Promise<boolean> {
  let index = hitOnLine(line)
  if (index < 0) {
    const fold = rows.value.find(row => row.kind === 'fold' && line >= row.start && line < row.start + row.count)
    if (fold?.kind === 'fold') {
      expanded.add(fold.start)
      await nextTick()
      index = hitOnLine(line)
    }
  }
  if (index < 0) {
    let closest = -1, distance = Infinity
    hits.value.forEach((hit, n) => {
      const row = rows.value[hit.row]
      if (!row || row.kind === 'fold') return
      const delta = Math.abs(lineOf(row) - line)
      if (delta < distance) { distance = delta; closest = n }
    })
    index = closest
  }
  if (index < 0) return false
  activeHit.value = index
  revealHit()
  return true
}
/** Opens the in-file bar; with options (e.g. a project-search hit) prefills the query and jumps to `line`. */
async function openFind(options?: FindOptions, line?: number) {
  if (options && isMarkdown.value && effectiveMode.value === 'file' && markdownMode.value === 'preview') {
    markdownMode.value = 'source'
    await nextTick()
  }
  if (!canFind.value) return
  findOpen.value = true
  if (options) {
    findText.value = options.query
    findCase.value = !!options.caseSensitive
    findWord.value = !!options.wholeWord
    findRegex.value = !!options.regex
    await nextTick()
    if (line !== undefined) {
      const found = await selectHitOnLine(line)
      if (!found) await scrollToLine(line)
    }
  } else await nextTick()
  findInput.value?.focus(); findInput.value?.select()
}
function closeFind() { findOpen.value = false }
function clearFind() {
  findOpen.value = false
  findText.value = ''
  findCase.value = false
  findWord.value = false
  findRegex.value = false
  activeHit.value = 0
}
// A new query or option restarts from the first match; content refreshes keep the position when possible.
watch([findText, findCase, findWord, findRegex, mode], () => { activeHit.value = 0; void nextTick(revealHit) })
watch(hits, list => { if (activeHit.value >= list.length) activeHit.value = 0 })

const widgetSet = computed(() => new Set([...props.widgetLines.map(l => 'new:' + l), ...props.oldWidgetLines.map(l => 'old:' + l)]))
/** Indexes of the rows that carry a widget underneath. */
const widgetOrder = computed(() => {
  // One per line: a line number met twice (odd hunks) must not repeat its comments.
  const result: number[] = [], seen = new Set<string>()
  if (widgetSet.value.size) rows.value.forEach((row, index) => {
    if (row.kind === 'fold') return
    const key = widgetKey(row)
    if (widgetSet.value.has(key) && !seen.has(key)) { seen.add(key); result.push(index) }
  })
  return result
})
const widgetRowSet = computed(() => new Set(widgetOrder.value))
const widgetHeightAt = (index: number) => widgetHeights.get(widgetKey(rows.value[index])) ?? WIDGET_ESTIMATE

const totalHeight = computed(() => rows.value.length * LINE_HEIGHT + widgetOrder.value.reduce((sum, i) => sum + widgetHeightAt(i), 0))

/** Index of the row under the vertical offset `y`, accounting for widgets above it. */
function indexAt(y: number): number {
  let extra = 0
  for (const row of widgetOrder.value) {
    const start = (row + 1) * LINE_HEIGHT + extra
    const height = widgetHeightAt(row)
    if (y < start) break
    if (y < start + height) return row
    extra += height
  }
  return Math.floor((y - extra) / LINE_HEIGHT)
}
const firstIndex = computed(() => Math.max(0, Math.min(rows.value.length - 1, indexAt(scrollTop.value) - OVERSCAN)))
const lastIndex = computed(() => Math.min(rows.value.length - 1, indexAt(scrollTop.value + viewHeight.value) + OVERSCAN))
const visible = computed(() => {
  const result: number[] = []
  for (let i = firstIndex.value; i <= lastIndex.value; i++) result.push(i)
  return result
})
const windowTop = computed(() => offsetOfIndex(firstIndex.value))

function offsetOfIndex(index: number): number {
  let top = index * LINE_HEIGHT
  for (const row of widgetOrder.value) if (row < index) top += widgetHeightAt(row)
  return top
}

function onScroll() { scrollTop.value = scroller.value?.scrollTop ?? 0 }

function measureViewport() {
  const el = scroller.value
  if (!el) return
  viewHeight.value = el.clientHeight
  // The horizontal scrollbar occupies space outside clientHeight.
  // Include it in the requested height so every content row stays visible.
  scrollbarHeight.value = el.offsetHeight - el.clientHeight
}

let resizeScroller: ResizeObserver | undefined
let resizeWidgets: ResizeObserver | undefined
const watched = new Map<HTMLElement, string>()
onMounted(() => {
  resizeWidgets = new ResizeObserver(entries => {
    for (const entry of entries) {
      const key = watched.get(entry.target as HTMLElement)
      if (key !== undefined) widgetHeights.set(key, Math.round(entry.target.getBoundingClientRect().height))
    }
  })
  resizeScroller = new ResizeObserver(measureViewport)
  if (scroller.value) resizeScroller.observe(scroller.value)
})
onBeforeUnmount(() => { resizeScroller?.disconnect(); resizeWidgets?.disconnect() })
// The scroller is replaced when switching between preview and source.
watch(scroller, (el, old) => {
  if (old) resizeScroller?.unobserve(old)
  if (el) { resizeScroller?.observe(el); measureViewport(); scrollTop.value = el.scrollTop }
})

function watchWidget(el: HTMLElement | null, key: string) {
  if (!el || watched.get(el) === key) return
  watched.set(el, key)
  resizeWidgets?.observe(el)
  widgetHeights.set(key, Math.round(el.getBoundingClientRect().height))
}

// Selection by gutter: click, shift-click or drag, within one side.
const selection = ref<{ side: CodeSide; anchor: number; head: number } | null>(null)
let dragging = false
const selectionSide = (row: DiffRow): CodeSide => (effectiveMode.value === 'file' ? props.side : sideOf(row))
function isSelected(row: DiffRow): boolean {
  const current = selection.value
  if (!current || row.kind === 'fold' || selectionSide(row) !== current.side) return false
  const line = lineOf(row)
  return line >= Math.min(current.anchor, current.head) && line <= Math.max(current.anchor, current.head)
}
function startSelect(row: DiffRow, event: MouseEvent) {
  if (row.kind === 'fold') return
  const line = lineOf(row)
  const side = selectionSide(row)
  const anchor = event.shiftKey && selection.value?.side === side ? selection.value.anchor : line
  selection.value = { side, anchor, head: line }
  dragging = true
  window.addEventListener('mouseup', finishSelect, { once: true })
}
function extendSelect(row: DiffRow) {
  if (!dragging || !selection.value || row.kind === 'fold') return
  if (selectionSide(row) === selection.value.side) selection.value = { ...selection.value, head: lineOf(row) }
}
function finishSelect() {
  dragging = false
  const current = selection.value
  if (!current) return
  emit('select', { path: props.file.path, side: current.side, startLine: Math.min(current.anchor, current.head), endLine: Math.max(current.anchor, current.head) })
}
function clearSelection() { selection.value = null }

function expandFold(start: number) { expanded.add(start) }

function scrollToRow(index: number) {
  if (!scroller.value) return
  scroller.value.scrollTop = Math.max(0, offsetOfIndex(Math.max(0, Math.min(rows.value.length - 1, index))) - viewHeight.value / 3)
  onScroll()
}

async function scrollToLine(line: number, side: CodeSide = 'new') {
  // Line notes live in the source; the rendered preview has no lines to attach them to.
  if (isMarkdown.value && effectiveMode.value === 'file' && markdownMode.value === 'preview') { markdownMode.value = 'source'; await nextTick() }
  const find = () => rows.value.findIndex(row => row.kind !== 'fold' && lineOf(row) === line && (effectiveMode.value === 'file' || sideOf(row) === side))
  let index = find()
  if (index < 0) {
    const fold = rows.value.find(row => row.kind === 'fold' && line >= row.start && line < row.start + row.count)
    if (fold?.kind === 'fold') { expanded.add(fold.start); await nextTick(); index = find() }
  }
  if (index >= 0) scrollToRow(index)
}

function step(direction: 1 | -1) {
  const total = blockRows.value.length
  if (!total) return
  const next = currentBlock.value < 0 ? (direction === 1 ? 0 : total - 1) : (currentBlock.value + direction + total) % total
  currentBlock.value = next
  scrollToRow(blockRows.value[next])
}

watch(() => props.file.path, () => {
  selection.value = null
  widgetHeights.clear()
  watched.clear()
  expanded.clear()
  expandAll.value = false
  currentBlock.value = -1
  activeHit.value = 0
  scrollTop.value = 0
  if (scroller.value) scroller.value.scrollTop = 0
})
watch(() => props.hunks, () => { currentBlock.value = -1; expanded.clear() })
watch(() => props.file.content, () => deletedHtml.clear())
watch(mode, () => { currentBlock.value = -1; scrollTop.value = 0; if (scroller.value) scroller.value.scrollTop = 0 })

function formatSize(bytes: number): string {
  if (bytes < 1024) return bytes + ' Б'
  if (bytes < 1024 * 1024) return (bytes / 1024).toFixed(1) + ' КБ'
  return (bytes / 1024 / 1024).toFixed(1) + ' МБ'
}

defineExpose({ scrollToLine, clearSelection, step, openFind, clearFind })
</script>

<style scoped>
.code-view {
  --hl-text: var(--text); --hl-keyword: var(--syntax-keyword); --hl-title: var(--syntax-title); --hl-attr: var(--syntax-number); --hl-string: var(--syntax-string);
  --hl-comment: var(--text-muted); --hl-built-in: var(--syntax-variable); --hl-name: var(--syntax-tag); --hl-meta: var(--syntax-number); --hl-addition: var(--syntax-addition); --hl-deletion: var(--syntax-deletion);
  /* Changed lines: a tinted line, a stronger tint under the numbers and a coloured edge, as in GitHub. */
  --cv-add: var(--syntax-added); --cv-add-line: var(--syntax-added-soft); --cv-add-gutter: var(--syntax-added-strong);
  --cv-del: var(--danger-hover); --cv-del-line: var(--syntax-deleted-soft); --cv-del-gutter: var(--syntax-deleted-strong);
  /* Marker slot, then one column per number side; `ch` resolves in the monospace gutter. */
  --gutter: calc(18px + var(--cols, 1) * (var(--digits, 3) * 1ch + 8px) + 6px);
  display: flex; flex-direction: column; min-width: 0; min-height: 0; height: 100%; background: var(--bg);
}
:global(:root[data-theme='light']) .code-view {
  --hl-text: var(--syntax-light-text); --hl-keyword: var(--syntax-light-keyword); --hl-title: var(--syntax-light-title); --hl-attr: var(--syntax-light-number); --hl-string: var(--syntax-light-string);
  --hl-comment: var(--syntax-light-comment); --hl-built-in: var(--syntax-light-variable); --hl-name: var(--syntax-light-tag); --hl-meta: var(--syntax-light-number); --hl-addition: var(--syntax-light-tag); --hl-deletion: var(--syntax-light-deletion);
  --cv-add: var(--syntax-light-added); --cv-add-line: var(--syntax-light-added-soft); --cv-add-gutter: var(--syntax-light-added-strong);
  --cv-del: var(--syntax-light-keyword); --cv-del-line: var(--syntax-light-deleted-soft); --cv-del-gutter: var(--syntax-light-deleted-strong);
}
.cv-header { display: flex; flex-wrap: nowrap; min-width: 0; align-items: center; gap: 8px; flex-shrink: 0; min-height: 34px; padding: 4px 12px; border-bottom: 1px solid var(--border); background: var(--bg2); }
.cv-icon { display: inline-flex; flex-shrink: 0; }
.cv-icon :deep(svg) { width: 16px; height: 16px; }
.cv-path { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: var(--fs-md); color: var(--text); }
.cv-note { flex: 1; display: flex; align-items: center; justify-content: center; padding: 24px; color: var(--text-muted); font-size: var(--fs-md); }
.cv-image { overflow: auto; background: repeating-conic-gradient(var(--bg2) 0% 25%, var(--bg) 0% 50%) 0 / 16px 16px; }
.cv-image img { max-width: 100%; max-height: 100%; object-fit: contain; }
.cv-preview { flex: 1; min-height: 0; overflow: auto; padding: 16px 24px; }
.cv-scroll { flex: 1; min-height: 0; overflow: auto; container-type: inline-size; font-family: var(--font-mono); font-size: var(--fs-md); }
.code-view.fit-content { height: auto; }
.code-view.fit-content .cv-scroll { flex: 0 1 auto; }
.cv-body { position: relative; min-width: 100%; }
.cv-window { position: absolute; top: 0; left: 0; min-width: 100%; width: max-content; }
.cv-line { display: flex; height: 20px; line-height: var(--lh-code); }
.cv-line.selected { background: var(--blue-soft); }
.cv-line.added { background: var(--cv-add-line); }
.cv-line.deleted { background: var(--cv-del-line); }
.cv-line.added.selected, .cv-line.deleted.selected { background: var(--blue-soft); }
/* The gutter is sticky over scrolled code, so its tint is laid over an opaque background. */
.cv-line.added .cv-gutter { background: linear-gradient(var(--cv-add-gutter), var(--cv-add-gutter)), var(--bg); box-shadow: inset 3px 0 0 var(--cv-add); color: var(--text); }
.cv-line.deleted .cv-gutter { background: linear-gradient(var(--cv-del-gutter), var(--cv-del-gutter)), var(--bg); box-shadow: inset 3px 0 0 var(--cv-del); color: var(--text); }
.cv-line.added .cv-sign { color: var(--cv-add); font-weight: var(--fw-bold); }
.cv-line.deleted .cv-sign { color: var(--cv-del); font-weight: var(--fw-bold); }
.cv-fold { background: var(--bg2); }
.cv-sign { flex-shrink: 0; width: 14px; text-align: center; color: var(--text-muted); user-select: none; }
.cv-old { color: var(--text-faint); }
.cv-stats { font-size: var(--fs-sm); white-space: nowrap; }
.cv-plus { color: var(--diff-add, var(--syntax-added)); }
.cv-minus { color: var(--diff-del, var(--danger-hover)); }
.cv-rename { display: inline-block; padding: 0 4px; border-radius: var(--radius-xs); background: var(--bg3); color: var(--text-muted); font-size: var(--fs-xs); }
.cv-nav { display: inline-flex; align-items: center; gap: 4px; font-size: var(--fs-sm); color: var(--text-muted); }
.stripe-added { box-shadow: inset 3px 0 0 var(--diff-add, var(--syntax-added)); }
.stripe-modified { box-shadow: inset 3px 0 0 var(--diff-mod, var(--blue-hover)); }
.stripe-deleted { position: relative; }
.stripe-deleted::before { content: ''; position: absolute; left: 0; top: 0; border-left: 6px solid var(--diff-del, var(--danger-hover)); border-top: 4px solid transparent; border-bottom: 4px solid transparent; }
.cv-find { display: flex; align-items: center; gap: 4px; flex-shrink: 0; padding: 4px 12px; border-bottom: 1px solid var(--border); background: var(--bg2); }
.cv-find-input { flex: 1; min-width: 0; }
.cv-find-input { flex: 1; min-width: 0; }
.cv-find-count { min-width: 70px; font-size: var(--fs-sm); color: var(--text-muted); white-space: nowrap; }
.cv-text :deep(mark.cv-hit) { color: inherit; background: var(--highlight); border-radius: var(--radius-xs); }
.cv-text :deep(mark.cv-hit-current) { background: var(--highlight-active); outline: 1px solid var(--highlight-outline); }
.cv-line:hover .cv-number { color: var(--text); }
.cv-gutter {
  position: sticky; left: 0; z-index: var(--z-content); display: flex; align-items: center; justify-content: flex-end; gap: 2px;
  box-sizing: border-box; flex-shrink: 0; width: var(--gutter); padding-right: 6px; background: var(--bg); color: var(--text-faint); cursor: pointer; user-select: none;
}
.cv-line.selected .cv-gutter { background: var(--bg2); }
.cv-number { flex-shrink: 0; width: calc(var(--digits, 3) * 1ch); margin-left: 8px; text-align: right; }
.cv-marker sup { font-size: var(--fs-xs); color: var(--text-muted); }
.cv-text { flex: 1; padding: 0 16px 0 8px; white-space: pre; background: none; color: var(--hl-text); font-family: inherit; font-size: inherit; }
/* Comments under a line start at the left edge: they belong to the review, not to the code's indentation. */
.cv-widget { position: sticky; left: 0; box-sizing: border-box; width: min(760px, 100cqw); padding: 4px 12px 4px 8px; font-family: var(--font-sans); white-space: normal; }
.cv-text :deep(.hljs-keyword), .cv-text :deep(.hljs-doctag), .cv-text :deep(.hljs-template-tag), .cv-text :deep(.hljs-template-variable), .cv-text :deep(.hljs-type) { color: var(--hl-keyword); }
.cv-text :deep(.hljs-title) { color: var(--hl-title); }
.cv-text :deep(.hljs-attr), .cv-text :deep(.hljs-attribute), .cv-text :deep(.hljs-literal), .cv-text :deep(.hljs-number), .cv-text :deep(.hljs-operator),
.cv-text :deep(.hljs-variable), .cv-text :deep(.hljs-selector-attr), .cv-text :deep(.hljs-selector-class), .cv-text :deep(.hljs-selector-id) { color: var(--hl-attr); }
.cv-text :deep(.hljs-string), .cv-text :deep(.hljs-regexp) { color: var(--hl-string); }
.cv-text :deep(.hljs-comment), .cv-text :deep(.hljs-quote) { color: var(--hl-comment); }
.cv-text :deep(.hljs-built_in), .cv-text :deep(.hljs-symbol), .cv-text :deep(.hljs-bullet) { color: var(--hl-built-in); }
.cv-text :deep(.hljs-name), .cv-text :deep(.hljs-tag), .cv-text :deep(.hljs-selector-tag) { color: var(--hl-name); }
.cv-text :deep(.hljs-meta) { color: var(--hl-meta); }
.cv-text :deep(.hljs-addition) { color: var(--hl-addition); }
.cv-text :deep(.hljs-deletion) { color: var(--hl-deletion); }
</style>
