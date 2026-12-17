import { onBeforeUnmount, onMounted, watch, type Ref } from 'vue'

type Mermaid = typeof import('mermaid').default
interface Rendered {
  source: string
  svg: string
}
let loaded: Promise<Mermaid> | undefined
let counter = 0

/** The library is loaded when the first diagram appears, not with the app. */
const load = () => loaded ??= import('mermaid').then(module => module.default)
const css = (name: string) => {
  try { return getComputedStyle(document.documentElement).getPropertyValue(name).trim() } catch { return '' }
}

function initialize(mermaid: Mermaid) {
  mermaid.initialize({
    startOnLoad: false, securityLevel: 'strict', theme: 'base',
    themeVariables: {
      background: css('--bg'), primaryColor: css('--bg3'), primaryTextColor: css('--text'),
      primaryBorderColor: css('--border-strong'), lineColor: css('--text-muted'),
      secondaryColor: css('--bg2'), tertiaryColor: css('--bg2'), fontFamily: css('--font-sans'),
    },
  })
}
function errorMessage(error: unknown) {
  return 'Ошибка схемы Mermaid: ' + (error instanceof Error ? error.message : String(error)).split('\n')[0]
}
function showError(block: HTMLElement, error: unknown) {
  block.querySelector('.mermaid-error')?.remove()
  const note = document.createElement('p')
  note.className = 'mermaid-error'
  note.setAttribute('role', 'alert')
  note.textContent = errorMessage(error)
  block.append(note)
}

// Re-rendering Markdown replaces every block, including the diagram nodes. A short pause
// keeps half-typed Mermaid source from being rendered on every keystroke.
const RENDER_DELAY_MS = 180
/** Replaces mermaid blocks inside `host` with diagrams after every render, and redraws them when the theme changes. */
export function useMermaid(host: Ref<HTMLElement | undefined>, source: () => string, ready: () => boolean = () => true) {
  let observer: MutationObserver | undefined
  let generation = 0
  let timer: ReturnType<typeof setTimeout> | undefined
  let lastRendered: Array<Rendered | undefined> = []
  const desired = new WeakMap<HTMLElement, string>()
  const rendered = new WeakMap<HTMLElement, string>()
  const failed = new WeakMap<HTMLElement, string>()

  const blocksOf = (el: HTMLElement) => Array.from(el.querySelectorAll<HTMLElement>('.mermaid-block'))
  function applySvg(block: HTMLElement, svg: string, renderedSource: string, state: 'done' | 'stale') {
    block.dataset.mermaid = state
    block.dataset.source = renderedSource
    block.innerHTML = svg
    rendered.set(block, renderedSource)
  }
  function remember(block: HTMLElement, renderedSource: string, svg: string) {
    const el = host.value
    if (!el) return
    const blocks = blocksOf(el)
    const index = blocks.indexOf(block)
    if (index < 0) return
    while (lastRendered.length < blocks.length) lastRendered.push(undefined)
    lastRendered.length = blocks.length
    lastRendered[index] = { source: renderedSource, svg }
  }
  function needsRender(block: HTMLElement) {
    const want = desired.get(block) ?? ''
    if (!want) return false
    if (rendered.get(block) === want && block.dataset.mermaid === 'done') return false
    return failed.get(block) !== want
  }

  /**
   * Runs synchronously after Vue replaced the host HTML: unchanged diagrams come back from
   * the last render, an edited diagram keeps showing its previous version until the new one
   * is ready. This prevents the preview from collapsing to raw Mermaid source while typing.
   */
  function hydrate() {
    const el = host.value
    if (!el) return
    const blocks = blocksOf(el)
    const previous = lastRendered
    const next: Array<Rendered | undefined> = new Array(blocks.length)
    blocks.forEach((block, index) => {
      const code = block.querySelector('pre code')
      if (!code) {
        const src = desired.get(block) ?? block.dataset.source ?? ''
        desired.set(block, src)
        next[index] = previous[index]
        return
      }
      const src = code.textContent ?? ''
      desired.set(block, src)
      const byIndex = previous[index]
      if (byIndex?.source === src) {
        applySvg(block, byIndex.svg, src, 'done')
        next[index] = byIndex
        return
      }
      const same = previous.find(item => item?.source === src)
      if (same) {
        applySvg(block, same.svg, src, 'done')
        next[index] = same
        return
      }
      if (byIndex) {
        applySvg(block, byIndex.svg, byIndex.source, 'stale')
        desired.set(block, src)
        next[index] = byIndex
        return
      }
      block.dataset.mermaid = ''
      next[index] = undefined
    })
    lastRendered = next
  }

  async function drawPending(force = false) {
    const el = host.value
    if (!el || !ready()) return
    const pending = blocksOf(el).filter(block => force ? !!desired.get(block) : needsRender(block))
    if (!pending.length) return
    const mine = ++generation
    const mermaid = await load().catch(() => undefined)
    if (!mermaid || mine !== generation) return
    initialize(mermaid)
    watchTheme()
    for (const block of pending) {
      if (mine !== generation) return
      if (!block.isConnected) continue
      const src = desired.get(block) ?? ''
      if (!src) continue
      if (!force && !needsRender(block)) continue
      const renderId = 'mermaid-' + ++counter
      try {
        const { svg } = await mermaid.render(renderId, src)
        if (mine !== generation || !block.isConnected || (desired.get(block) ?? '') !== src) continue
        failed.delete(block)
        applySvg(block, svg, src, 'done')
        remember(block, src, svg)
      } catch (error) {
        if (mine !== generation || !block.isConnected || (desired.get(block) ?? '') !== src) continue
        document.getElementById('d' + renderId)?.remove()
        failed.set(block, src)
        if (block.querySelector('svg')) {
          // Keep the last good diagram visible; the note explains why it did not change.
          block.dataset.mermaid = 'stale'
        } else {
          block.dataset.mermaid = 'error'
          rendered.delete(block)
        }
        showError(block, error)
      }
    }
  }

  function refresh(delay: number) {
    if (timer) { clearTimeout(timer); timer = undefined }
    generation++
    hydrate()
    const el = host.value
    if (!el || !ready()) return
    if (!blocksOf(el).some(needsRender)) return
    timer = setTimeout(() => {
      timer = undefined
      void drawPending()
    }, delay)
  }

  // Only a document with a diagram follows the theme.
  function watchTheme() {
    if (observer || typeof MutationObserver === 'undefined') return
    observer = new MutationObserver(() => {
      const el = host.value
      if (!el) return
      for (const block of blocksOf(el)) {
        const src = desired.get(block) ?? block.dataset.source ?? ''
        if (!src) continue
        desired.set(block, src)
        failed.delete(block)
        if (block.querySelector('svg')) {
          rendered.delete(block)
          block.dataset.mermaid = 'stale'
        }
      }
      refresh(60)
    })
    observer.observe(document.documentElement, { attributes: true, attributeFilter: ['class', 'style', 'data-theme'] })
  }

  watch(source, () => refresh(RENDER_DELAY_MS), { flush: 'post' })
  watch(ready, now => { if (now) refresh(80); else if (timer) { clearTimeout(timer); timer = undefined } })
  onMounted(() => refresh(0))
  onBeforeUnmount(() => {
    generation++
    if (timer) clearTimeout(timer)
    observer?.disconnect()
    observer = undefined
  })
}
