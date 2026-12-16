import { onBeforeUpdate, onUpdated } from 'vue'

interface ScrollSnapshot {
  top: number
  range: number
}

function scrollRange(el: HTMLElement) {
  return Math.max(0, (el.scrollHeight || 0) - (el.clientHeight || 0))
}

/**
 * Keeps the reading position when a screen swaps its scroll container
 * (document view ↔ agent chat ↔ manual editor).
 * The position is carried over proportionally when both parts are scrollable;
 * otherwise the raw offset is kept.
 */
export function useScrollTransfer(
  mode: () => string,
  pane: (mode: string) => HTMLElement | null | undefined,
) {
  let rendered = mode()
  let snapshot: ScrollSnapshot | null = null

  onBeforeUpdate(() => {
    const el = pane(rendered)
    snapshot = el ? { top: el.scrollTop, range: scrollRange(el) } : null
  })

  onUpdated(() => {
    const next = mode()
    if (next !== rendered) {
      const el = pane(next)
      if (el && snapshot) {
        const range = scrollRange(el)
        el.scrollTop = snapshot.range > 0 && range > 0
          ? Math.round(snapshot.top / snapshot.range * range)
          : snapshot.top
      }
    }
    rendered = next
  })
}
