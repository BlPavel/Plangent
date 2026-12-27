<template>
  <div ref="root" class="settings-layout" :class="{ split: !!$slots.panel, resized: !!$slots.panel && panelWidth !== null, resizing }" :style="panelStyle">
    <aside class="settings-layout-nav"><slot name="nav" /></aside>
    <div class="settings-layout-main">
      <div v-if="$slots.header" class="settings-layout-header"><slot name="header" /></div>
      <slot />
    </div>
    <template v-if="$slots.panel">
      <div
        class="settings-layout-resizer" role="separator" aria-orientation="vertical" aria-label="Ширина панели"
        title="Потяните, чтобы изменить ширину; двойной клик — сбросить" tabindex="0"
        @pointerdown="startResize" @dblclick="resetPanelWidth" @keydown="resizeKey"
      />
      <div class="settings-layout-panel"><slot name="panel" /></div>
    </template>
  </div>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, ref } from 'vue'

/**
 * A settings-like screen: the navigation on the left, the page (its header and body) in the middle
 * and an optional panel on the right, such as the chat with an agent. The page's body scrolls itself.
 * The divider before the panel drags its width; the chosen width is remembered between visits.
 * When the screen narrows, the navigation and then the page give way to the panel.
 */
const STORAGE_KEY = 'settings.panelWidth'
const PANEL_MIN = 280
const PANEL_MAX_MAIN = 360
const MAIN_MIN = 320
const PANEL_STEP = 16
const PANEL_FALLBACK = 420

function readPanelWidth(): number | null {
  try {
    const saved = Number(localStorage.getItem(STORAGE_KEY))
    return Number.isFinite(saved) && saved > 0 ? Math.round(saved) : null
  } catch { return null }
}
function persistPanelWidth(value: number | null) {
  try {
    if (value === null) localStorage.removeItem(STORAGE_KEY)
    else localStorage.setItem(STORAGE_KEY, String(value))
  } catch { /* storage unavailable */ }
}

const root = ref<HTMLElement>()
const panelWidth = ref<number | null>(readPanelWidth())
const resizing = ref(false)
const panelStyle = computed<Record<string, string> | undefined>(() => panelWidth.value === null ? undefined : { '--settings-panel-width': `${panelWidth.value}px` })
const panelElement = () => root.value?.querySelector<HTMLElement>('.settings-layout-panel')
const currentPanelWidth = () => panelWidth.value ?? Math.max(PANEL_MIN, Math.round(panelElement()?.getBoundingClientRect().width ?? PANEL_FALLBACK))

/** The page keeps at least its minimum width; above 1080px the navigation stays beside it. */
function maxPanelWidth() {
  const layout = root.value
  const width = layout?.clientWidth ?? 0
  if (!layout || !width) return Number.POSITIVE_INFINITY
  const nav = layout.querySelector<HTMLElement>('.settings-layout-nav')
  const style = nav && typeof getComputedStyle === 'function' ? getComputedStyle(nav) : null
  const navVisible = !!nav && (style ? style.display !== 'none' : width > 1080)
  const reserved = navVisible ? (nav.offsetWidth || 260) + PANEL_MAX_MAIN : MAIN_MIN
  return Math.max(PANEL_MIN, width - reserved)
}
function setPanelWidth(value: number) {
  const next = Math.max(PANEL_MIN, Math.min(maxPanelWidth(), Math.round(value)))
  panelWidth.value = next
  persistPanelWidth(next)
}
function resetPanelWidth() {
  panelWidth.value = null
  persistPanelWidth(null)
}
function resizeKey(event: KeyboardEvent) {
  if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return
  event.preventDefault()
  setPanelWidth(currentPanelWidth() + (event.key === 'ArrowLeft' ? PANEL_STEP : -PANEL_STEP))
}

let stopDrag: (() => void) | undefined
function startResize(event: PointerEvent) {
  if (event.pointerType === 'mouse' && event.button !== 0) return
  event.preventDefault()
  const startX = event.clientX
  const startWidth = currentPanelWidth()
  resizing.value = true
  document.body.style.userSelect = 'none'
  const move = (e: PointerEvent) => setPanelWidth(startWidth + startX - e.clientX)
  const stop = () => {
    resizing.value = false
    document.body.style.userSelect = ''
    window.removeEventListener('pointermove', move)
    window.removeEventListener('pointerup', stop)
    window.removeEventListener('pointercancel', stop)
    stopDrag = undefined
  }
  stopDrag = stop
  window.addEventListener('pointermove', move)
  window.addEventListener('pointerup', stop)
  window.addEventListener('pointercancel', stop)
}
onBeforeUnmount(() => stopDrag?.())
</script>

<style scoped>
.settings-layout { display: flex; flex: 1; min-height: 0; min-width: 0; container-type: inline-size; }
.settings-layout.resizing { cursor: col-resize; }
/* Like the chat list: the page background, set apart from the details by a border. */
.settings-layout-nav { flex: 0 0 260px; overflow-y: auto; padding: var(--sp-5) var(--sp-2) var(--sp-2); border-right: 1px solid var(--border); }
.settings-layout-main { flex: 1; min-width: 0; min-height: 0; display: flex; flex-direction: column; }
.settings-layout-header { flex-shrink: 0; padding: var(--sp-5) var(--sp-6) 0; }
.split .settings-layout-main { flex: 0 1 46%; min-width: 360px; }
.settings-layout-panel { flex: 1 1 54%; min-width: 420px; min-height: 0; display: flex; flex-direction: column; border-left: 1px solid var(--border); }
.settings-layout-resizer { position: relative; z-index: var(--z-local-raised); flex: 0 0 auto; width: 0; cursor: col-resize; outline: none; }
.settings-layout-resizer::before { content: ''; position: absolute; top: 0; bottom: 0; left: -3px; width: 6px; opacity: 0.6; transition: background var(--motion-fast); }
.settings-layout-resizer:hover::before, .settings-layout-resizer:focus-visible::before { background: var(--blue); }
.settings-layout.resized .settings-layout-main { flex: 1 1 0; }
.settings-layout.resized .settings-layout-panel { flex: 0 0 var(--settings-panel-width); min-width: 0; max-width: calc(100% - 320px); }

@container (min-width: 1081px) {
  .settings-layout.resized .settings-layout-panel { max-width: calc(100% - 620px); }
}
@container (max-width: 1080px) {
  .settings-layout-nav { flex-basis: 200px; }
  .split .settings-layout-nav { display: none; }
  .split .settings-layout-main { min-width: 320px; }
  .settings-layout-panel { min-width: 340px; }
}
@container (max-width: 720px) {
  .split .settings-layout-main { display: none; }
  .settings-layout-resizer { display: none; }
  .settings-layout-panel { min-width: 0; border-left: 0; }
  .settings-layout.resized .settings-layout-panel { flex: 1 1 auto; max-width: none; }
}
</style>
