import { computed, onScopeDispose, ref, watch, type Ref } from 'vue'
import { onServerEvent } from '@core/api/events'
import { errorText } from '@shared/utils/errorText'
import { planReviewApi as api } from './api'
import type { Detail, Review, ReviewTarget } from './types'

export function usePlanReview(project: Ref<string>, task: Ref<string>, target: Ref<ReviewTarget> = ref('plan')) {
  const reviews = ref<Review[]>([]), detail = ref<Detail | null>(null), selected = ref('')
  const error = ref(''), busy = ref(false), closing = ref(new Set<string>())
  const overrides = new Map<string, { reviewId: string; remarkId: string; closed: boolean }>()
  let alive = true, generation = 0, request = 0
  const overrideKey = (reviewId: string, remarkId: string) => reviewId + '\u0000' + remarkId
  /** Keep a card's optimistic closure until a server response that already contains it arrives. */
  function withOverrides(value: Detail | null) {
    if (!value) return value
    for (const pending of overrides.values()) {
      if (pending.reviewId !== value.review.id) continue
      const remark = value.remarks.find(r => r.id === pending.remarkId)
      if (remark) remark.closed = pending.closed
    }
    return value
  }
  async function refresh() {
    const seq = ++request, gen = generation, p = project.value, t = task.value, kind = target.value
    if (!p || !t) return
    try {
      const rows = await api.list(p, t, kind)
      const id = rows.some(r => r.id === selected.value) ? selected.value : rows[0]?.id
      const value = id ? await api.detail(p, t, id) : null
      if (!alive || seq !== request || gen !== generation) return
      reviews.value = rows; selected.value = id || ''; detail.value = withOverrides(value)
    } catch (cause) { if (alive && seq === request && gen === generation) error.value = errorText(cause) }
  }
  async function run(operation: () => Promise<Detail>) {
    if (busy.value) return false
    const gen = generation
    busy.value = true; error.value = ''
    try {
      const value = await operation()
      if (!alive || gen !== generation) return false
      ++request; selected.value = value.review.id; detail.value = withOverrides(value)
      await refresh()
      return true
    } catch (cause) { if (alive && gen === generation) error.value = errorText(cause); return false }
    finally { if (alive && gen === generation) busy.value = false }
  }
  /** A card folds right away; the request only persists the change and rolls the card back if the server refuses it. */
  async function setClosed(reviewId: string, remarkId: string, closed: boolean) {
    const current = detail.value
    if (!current || current.review.id !== reviewId) return false
    const remark = current.remarks.find(r => r.id === remarkId)
    if (!remark || remark.closed === closed) return false
    const key = overrideKey(reviewId, remarkId)
    if (overrides.has(key)) return false
    const p = project.value, t = task.value, gen = generation, previous = remark.closed
    remark.closed = closed
    overrides.set(key, { reviewId, remarkId, closed })
    closing.value.add(remarkId)
    error.value = ''
    try {
      await api.close(p, t, reviewId, remarkId, closed)
      if (!alive || gen !== generation) return false
      overrides.delete(key)
      void refresh()
      return true
    } catch (cause) {
      if (!alive || gen !== generation) return false
      overrides.delete(key)
      const now = detail.value
      if (now?.review.id === reviewId) {
        const target = now.remarks.find(r => r.id === remarkId)
        if (target?.closed === closed) target.closed = previous
      }
      error.value = errorText(cause)
      return false
    } finally {
      if (alive && gen === generation) closing.value.delete(remarkId)
    }
  }
  const isClosing = (remarkId: string) => closing.value.has(remarkId)
  watch([project, task, target], () => {
    ++generation; ++request; reviews.value = []; detail.value = null; selected.value = ''; error.value = ''; busy.value = false
    closing.value.clear(); overrides.clear()
    void refresh()
  }, { immediate: true })
  watch(selected, () => { void refresh() })
  const stop = onServerEvent<{ type: string; taskId?: string }>(event => {
    if (event.type === 'events:connected' || (event.type === 'plan_review_updated' && event.taskId === task.value)) void refresh()
  })
  onScopeDispose(() => { alive = false; ++request; stop() })
  const counts = computed(() => {
    const result: Record<string, number> = {}
    for (const r of detail.value?.remarks ?? []) if (!r.closed && r.status === 'open') {
      for (const step of r.steps) if (!step.deleted) result[step.id] = (result[step.id] || 0) + 1
    }
    return result
  })
  return { reviews, detail, selected, error, busy, refresh, run, setClosed, isClosing, counts }
}

