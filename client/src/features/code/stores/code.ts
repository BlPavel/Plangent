import { computed, onScopeDispose, ref, shallowRef, type Ref } from 'vue'
import { useDraftsStore } from '@core/stores/drafts'
import { defineStore } from 'pinia'
import { onServerEvent } from '@core/api/events'
import { subscribeCodeProject } from '../events'
import { codeApi, codeReviewsApi } from '../api'
import { countUnresolved, screenState } from '../utils/screen-state'
import { deleteTreeLevel, readTreeCache, writeTreeLevel } from '../utils/tree-cache'
import type { CodeFile, TreeEntry, RepositoryInfo, GitChange, LineStat, CurrentReview, ReviewDetail, ReviewHistory, ReviewDraft, DraftPatch, DiffOptions, SearchOptions, SearchEvent, BaseChanges, CodeReviewItem, ExternalThreads, CodeReviewAutoFixState } from '../types'

export type CompareBase = 'head' | 'agent' | 'review' | 'remote'
/** «Продолжить» on the commit banner is remembered per review until HEAD moves again. */
const continued = new Map<string, string | null>()
type Match = Extract<SearchEvent, { type: 'match' }>
/** Batches streamed search matches so the list re-renders a few times a second, not per match. */
const MATCH_FLUSH_MS = 50

/**
 * Watcher refreshes re-read everything; equal data keeps the current object, so the viewer does
 * not re-highlight the open file and dependants do not reload for nothing.
 */
function assign<T>(target: Ref<T>, value: T) {
  if (target.value === value || JSON.stringify(target.value) === JSON.stringify(value)) return
  target.value = value
}

export const useCodeStore = (instance = 'main') => defineStore(instance === 'main' ? 'code' : 'code:' + instance, () => {
  const projectId = ref<string | null>(null)
  /** The work's folder the screen shows; undefined — the project's main folder. */
  const workspaceId = ref<string | undefined>(undefined)
  const repository = ref<RepositoryInfo | null>(null)
  const changes = ref<GitChange[]>([])
  const stats = ref<Record<string, LineStat>>({})
  // Large and replaced as a whole: no deep reactivity over every entry.
  const trees = shallowRef<Record<string, TreeEntry[]>>({})
  const files = shallowRef<string[]>([])
  const includeIgnored = ref(false)
  const selectedPath = ref<string | null>(null)
  const file = ref<CodeFile | null>(null)
  const current = ref<(CurrentReview & { auto_fix?: CodeReviewAutoFixState | null }) | null>(null)
  /** State of the active or last auto-fix cycle of the current review. */
  const autoFix = ref<CodeReviewAutoFixState | null>(null)
  const openedReviewId = ref<string | null>(null)
  const openedReview = ref<ReviewDetail | null>(null)
  const history = ref<ReviewHistory[]>([])
  const base = ref<CompareBase>('head')
  const remoteRef = ref('')
  const baseRound = ref<string | null>(null)
  const baseData = ref<BaseChanges | null>(null)
  const externalMr = ref<ExternalThreads['mr']>(null)
  const continuedHead = ref<string | null>(null)
  const dismissedOtherReviews = ref(new Set<string>())
  const loading = ref(false)
  const error = ref<string | null>(null)
  const watchError = ref<string | null>(null)
  const matches = shallowRef<Match[]>([])
  const searchSummary = ref<Extract<SearchEvent, { type: 'done' }> | null>(null)
  const searching = ref(false)
  const searchError = ref<string | null>(null)
  const requests = new Map<string, AbortController>()
  const treeLoads = new Map<string, Promise<void>>()
  let generation = 0
  let lifecycle = 0
  let historyLoaded = false
  let stopEvents: (() => void) | undefined
  let stopWatch: (() => void) | undefined
  let timer: ReturnType<typeof setTimeout> | undefined
  let runningRefresh: Promise<void> | null = null
  let pendingRefresh: Promise<void> | null = null
  let pendingForeground = false
  let initialSubscribe = false
  let reconnected = false
  const readyWaiters = new Set<() => void>()

  const head = computed(() => repository.value?.head ?? null)
  const branch = computed(() => repository.value?.branch ?? null)
  const review = computed(() => openedReview.value?.review ?? current.value?.review ?? null)
  const items = computed(() => openedReview.value?.items ?? current.value?.items ?? [])
  const messages = computed(() => openedReview.value?.messages ?? current.value?.messages ?? [])
  const rounds = computed(() => openedReview.value?.rounds ?? current.value?.rounds ?? [])
  const readOnly = computed(() => openedReview.value?.read_only ?? false)

  // --- screen state, derived once from the server data --------------------------
  const screen = computed(() => screenState({ changes: changes.value.length, current: current.value, opened: openedReview.value }))
  const unresolved = computed(() => countUnresolved(items.value))
  /** The review of the branch the developer is on (not an opened historical one). */
  const liveReview = computed(() => current.value?.review ?? null)
  const agentWorking = computed(() => current.value?.agent_working ?? false)
  /** Comparison actually in effect: a historical review is only ever seen as «everything that entered it». */
  const effectiveBase = computed<CompareBase>(() => {
    if (openedReviewId.value) return 'review'
    if (base.value === 'agent') return liveReview.value && rounds.value.length ? 'agent' : 'head'
    if (base.value === 'review') return liveReview.value ? 'review' : 'head'
    if (base.value === 'remote' && remoteRef.value) return 'remote'
    return 'head'
  })
  const baseReviewId = computed(() => openedReviewId.value ?? liveReview.value?.id ?? null)
  const shownChanges = computed(() => (effectiveBase.value === 'head' ? changes.value : baseData.value?.changes ?? []))
  const shownStats = computed(() => (effectiveBase.value === 'head' ? stats.value : baseData.value?.stats ?? {}))
  /** Endpoints for the per-file diff when the comparison is not «against HEAD». */
  const diffEnds = computed(() => (effectiveBase.value === 'head' || !baseData.value ? null : { base: baseData.value.base, end: baseData.value.end }))
  /** The commit banner is offered once per HEAD: «Продолжить» silences it until the next commit. */
  const commitBannerShown = computed(() => screen.value === 'all-committed' || (screen.value === 'committed' && continuedHead.value !== head.value))
  /** An unfinished review of another branch (paused): the header offers it read-only. */
  const otherReview = computed(() => {
    const other = current.value?.other_reviews.find(candidate => candidate.status === 'open' && !dismissedOtherReviews.value.has(candidate.id))
    return other ? { review: other, items: history.value.find(entry => entry.id === other.id)?.items ?? null } : null
  })
  function dismissOtherReview() {
    const id = otherReview.value?.review.id
    if (id) dismissedOtherReviews.value.add(id)
  }
  const runningElsewhere = computed(() => current.value?.running_other_reviews ?? [])

  // Per-resource cancellation prevents stale responses after navigation or overlapping refreshes.
  async function read<T>(key: string, fetch: (p: string, signal: AbortSignal) => Promise<T>, commit: (value: T) => void) {
    const p = projectId.value
    if (!p) return
    requests.get(key)?.abort()
    const controller = new AbortController()
    requests.set(key, controller)
    try {
      const value = await fetch(p, controller.signal)
      if (!controller.signal.aborted && projectId.value === p) commit(value)
    } catch (cause) {
      if (!controller.signal.aborted) throw cause
    } finally { if (requests.get(key) === controller) requests.delete(key) }
  }
  /** A directory removed from disk (by the developer or an agent) is not a refresh error. */
  function dropTree(path: string) {
    const prefix = path + '/'
    const next = { ...trees.value }
    let changed = false
    for (const key of Object.keys(next)) if (key === path || key.startsWith(prefix)) { delete next[key]; changed = true }
    if (changed) trees.value = next
    if (projectId.value) deleteTreeLevel(projectId.value, workspaceId.value, includeIgnored.value, path)
  }
  const isNotFound = (cause: unknown) => (cause as { status?: unknown } | null)?.status === 404
    || /not found/i.test(cause instanceof Error ? cause.message : String(cause))
  function loadTree(path = ''): Promise<void> {
    const pending = treeLoads.get(path)
    if (pending) return pending
    const task = read('tree:' + path, async (p, signal) => {
      try { return await codeApi.tree(p, path, includeIgnored.value, signal, workspaceId.value) }
      catch (cause) {
        if (path && !signal.aborted && isNotFound(cause)) return null
        throw cause
      }
    }, value => {
      if (value === null) { dropTree(path); return }
      if (JSON.stringify(trees.value[path]) !== JSON.stringify(value)) trees.value = { ...trees.value, [path]: value }
      if (projectId.value) writeTreeLevel(projectId.value, workspaceId.value, includeIgnored.value, path, value)
    })
    treeLoads.set(path, task)
    const clear = () => { if (treeLoads.get(path) === task) treeLoads.delete(path) }
    void task.then(clear, clear)
    return task
  }
  /** The selected file is gone from disk (deleted by the developer or the agent): not an error. */
  let fileMissing = false
  const loadFile = (path: string) => read('file', async (p, signal) => {
    fileMissing = false
    try { return await codeApi.file(p, path, signal, workspaceId.value) }
    catch (cause) {
      if (!signal.aborted && selectedPath.value === path) file.value = null
      if (/not found/i.test(String((cause as Error)?.message ?? cause))) { fileMissing = true; return null }
      throw cause
    }
  }, value => { assign(file, value) })
  async function selectFile(path: string | null) {
    selectedPath.value = path; file.value = null
    requests.get('file')?.abort()
    if (path !== null) await loadFile(path)
  }
  async function openReview(id: string | null) {
    openedReviewId.value = id; openedReview.value = null; baseData.value = null
    requests.get('detail')?.abort(); requests.get('base')?.abort()
    if (id) await read('detail', (p, signal) => codeReviewsApi.detail(p, id, signal, workspaceId.value), value => { openedReview.value = value })
    else base.value = 'head'
    await loadBase().catch(cause => { error.value = cause instanceof Error ? cause.message : String(cause) })
  }
  const loadBase = () => {
    const id = baseReviewId.value
    const kind = effectiveBase.value
    if (kind === 'remote') return read('base', (p, signal) => codeReviewsApi.remoteComparison(p, remoteRef.value, signal, workspaceId.value), value => { assign(baseData, value) })
    if (kind === 'head' || !id) { baseData.value = null; return Promise.resolve() }
    return read('base', (p, signal) => codeReviewsApi.baseChanges(p, id, kind, kind === 'agent' ? baseRound.value ?? undefined : undefined, signal, workspaceId.value), value => { assign(baseData, value) })
  }
  async function setBase(value: CompareBase, round: string | null = null) {
    base.value = value; if (value === 'remote') remoteRef.value = round ?? remoteRef.value; baseRound.value = round; baseData.value = null
    requests.get('base')?.abort()
    try { await loadBase() } catch (cause) { error.value = cause instanceof Error ? cause.message : String(cause) }
  }
  function continueReview() {
    continuedHead.value = head.value
    if (liveReview.value) continued.set(liveReview.value.id, head.value)
  }
  const loadHistory = () => {
    historyLoaded = true
    return read('history', (p, signal) => codeReviewsApi.history(p, signal, workspaceId.value), value => { assign(history, value) })
  }
  async function performRefresh(foreground: boolean, onCritical?: (jobs: Promise<unknown>) => void) {
    if (!projectId.value) return
    const revision = ++generation
    if (foreground) loading.value = true
    error.value = null
    const paths = new Set(['', ...Object.keys(trees.value)])
    const repositoryJob = read('repository', (p, s) => codeApi.repository(p, s, workspaceId.value), value => { assign(repository, value) })
    const changesJob = read('changes', (p, s) => codeApi.changes(p, s, workspaceId.value), value => { assign(changes, value) })
    const currentJob = read('current', (p, s) => codeReviewsApi.current(p, s, workspaceId.value), value => {
      assign(current, value)
      if ('auto_fix' in value) setAutoFix(value.auto_fix ?? null)
    })
    const jobs: Promise<unknown>[] = [
      repositoryJob,
      changesJob,
      currentJob,
      read('stats', (p, s) => codeApi.stats(p, s, workspaceId.value), value => { assign(stats, value) }),
      read('files', (p, s) => codeApi.files(p, includeIgnored.value, s, workspaceId.value), value => { assign(files, value) }),
      ...[...paths].map(loadTree),
    ]
    // The screen can open its first file and commit box once the folder state,
    // changes and current review are known; statistics, file index and trees arrive behind.
    onCritical?.(Promise.allSettled([repositoryJob, changesJob, currentJob]))
    if (selectedPath.value !== null) {
      const path = selectedPath.value
      jobs.push(loadFile(path))
    }
    if (openedReviewId.value) {
      const id = openedReviewId.value
      jobs.push(read('detail', (p, s) => codeReviewsApi.detail(p, id, s, workspaceId.value), value => { assign(openedReview, value) }))
    }
    if (historyLoaded) jobs.push(loadHistory())
    const results = await Promise.allSettled(jobs)
    if (revision !== generation) return
    // The comparison depends on the review and its rounds that were just re-read; a finished review drops it.
    if (!openedReviewId.value && base.value !== 'head' && effectiveBase.value === 'head') base.value = 'head'
    const followUps: Promise<void>[] = [loadBase()]
    if (current.value?.other_reviews.length && !historyLoaded) followUps.push(loadHistory())
    results.push(...await Promise.allSettled(followUps))
    if (revision !== generation) return
    // A deleted file stays open while its deletion shows in the changes; once nothing is left to show, it closes.
    const gone = selectedPath.value
    if (gone !== null && fileMissing && !shownChanges.value.some(change => change.path === gone)) { selectedPath.value = null; fileMissing = false }
    continuedHead.value = liveReview.value ? continued.get(liveReview.value.id) ?? null : null
    if (foreground) loading.value = false
    const failed = results.find(result => result.status === 'rejected')
    if (failed?.status === 'rejected') error.value = failed.reason instanceof Error ? failed.reason.message : String(failed.reason)
  }
  function queueRefresh(foreground: boolean): Promise<void> {
    const active = runningRefresh
    if (foreground) { loading.value = true; pendingForeground = true }
    if (!pendingRefresh) {
      const token = lifecycle
      pendingRefresh = (active ?? Promise.resolve()).catch(() => {}).then(() => {
        if (lifecycle !== token) return
        const nextForeground = pendingForeground
        pendingRefresh = null; pendingForeground = false
        return runRefresh(nextForeground)
      })
    }
    return pendingRefresh
  }
  function launchRefresh(foreground: boolean, onCritical?: (jobs: Promise<unknown>) => void): Promise<void> {
    if (!projectId.value) return Promise.resolve()
    const run = performRefresh(foreground, onCritical).finally(() => { if (runningRefresh === run) runningRefresh = null })
    runningRefresh = run
    return run
  }
  function runRefresh(foreground: boolean): Promise<void> {
    if (!projectId.value) return Promise.resolve()
    if (runningRefresh) return queueRefresh(foreground)
    return launchRefresh(foreground)
  }
  function setAutoFix(value: CodeReviewAutoFixState | null) {
    if (JSON.stringify(autoFix.value) === JSON.stringify(value)) return
    autoFix.value = value
  }
  function refresh(): Promise<void> { return runRefresh(true) }
  function scheduleRefresh() {
    clearTimeout(timer)
    timer = setTimeout(() => { timer = undefined; void runRefresh(false) }, 100)
  }
  function stop() {
    generation++; lifecycle++; historyLoaded = false; clearTimeout(timer)
    for (const resolve of readyWaiters) resolve()
    readyWaiters.clear()
    stopWatch?.(); stopWatch = undefined
    stopEvents?.(); stopEvents = undefined
    for (const controller of requests.values()) controller.abort()
    requests.clear(); treeLoads.clear()
    runningRefresh = null; pendingRefresh = null; pendingForeground = false
    initialSubscribe = false; reconnected = false
    projectId.value = null; workspaceId.value = undefined; loading.value = false; searching.value = false
    repository.value = null; changes.value = []; stats.value = {}; trees.value = {}; files.value = []
    selectedPath.value = null; file.value = null; current.value = null; autoFix.value = null
    openedReviewId.value = null; openedReview.value = null; history.value = []
    base.value = 'head'; remoteRef.value = ''; baseRound.value = null; baseData.value = null; continuedHead.value = null
    externalMr.value = null
    matches.value = []; searchSummary.value = null; error.value = null; watchError.value = null; searchError.value = null
  }
  async function start(p: string, workspace?: string, options: { quick?: boolean } = {}) {
    stop(); projectId.value = p; workspaceId.value = workspace
    initialSubscribe = true; reconnected = false
    trees.value = readTreeCache(p, workspace, includeIgnored.value)
    stopEvents = onServerEvent<{ type: string; projectId?: string; workspaceId?: string; error?: string; reviewId?: string; autoFix?: CodeReviewAutoFixState | null; session?: { project_id: string; role: string } }>(event => {
      if (event.type === 'events:disconnected') { watchError.value = 'Connection lost; reconnecting'; reconnected = true; return }
      if (event.type === 'events:connected') return
      // Session lifecycle events carry the project inside session, rather than at the top level.
      const reviewSessionChanged = event.type === 'agent_session' && ['code-fixer', 'task-reviewer'].includes(event.session?.role ?? '')
      const eventProject = reviewSessionChanged ? event.session?.project_id : event.projectId
      if (eventProject !== projectId.value) return
      // Another folder of the same project (a work's own folder or the main one) changed: not ours.
      if (event.type === 'code:changed' && (event.workspaceId ?? undefined) !== workspaceId.value) return
      if (event.type === 'code:error') { watchError.value = event.error ?? 'Cannot watch project'; return }
      if (event.type === 'code:subscribed') {
        watchError.value = null
        const isInitial = initialSubscribe && !reconnected
        initialSubscribe = false; reconnected = false
        if (isInitial) return
        scheduleRefresh(); return
      }
      if (event.type === 'code_review_updated' && 'autoFix' in event) {
        const currentReview = current.value?.review?.id
        if (!event.reviewId || !currentReview || event.reviewId === currentReview) {
          const state = event.autoFix ?? null
          setAutoFix(state)
          if (current.value) current.value = { ...current.value, auto_fix: state }
        }
      }
      if (reviewSessionChanged || ['code:changed', 'code_review_updated', 'code_review_needs_decision'].includes(event.type)) scheduleRefresh()
    })
    stopWatch = subscribeCodeProject(p, workspace)
    if (!options.quick) { await refresh(); return }
    await new Promise<void>(resolve => {
      let done = false
      const finish = () => { if (done) return; done = true; readyWaiters.delete(finish); resolve() }
      readyWaiters.add(finish)
      const run = launchRefresh(true, critical => {
        void critical.then(finish, finish)
      })
      void run.catch(finish)
    })
  }
  async function setIncludeIgnored(value: boolean) {
    includeIgnored.value = value
    if (projectId.value) trees.value = readTreeCache(projectId.value, workspaceId.value, value)
    await refresh()
  }
  function cancelSearch() {
    requests.get('search')?.abort(); requests.delete('search'); searching.value = false
  }
  function clearSearch() {
    cancelSearch(); matches.value = []; searchSummary.value = null; searchError.value = null
  }
  async function search(options: SearchOptions) {
    cancelSearch(); matches.value = []; searchSummary.value = null; searchError.value = null
    const p = projectId.value
    if (!p) return
    const controller = new AbortController()
    requests.set('search', controller); searching.value = true
    let pending: Match[] = []
    let flushTimer: ReturnType<typeof setTimeout> | undefined
    const current = () => !controller.signal.aborted && projectId.value === p
    const flush = () => {
      clearTimeout(flushTimer); flushTimer = undefined
      if (pending.length && current()) matches.value = matches.value.concat(pending)
      pending = []
    }
    try {
      for await (const event of codeApi.search(p, options, controller.signal, workspaceId.value)) {
        if (!current()) return
        if (event.type === 'match') { pending.push(event); flushTimer ??= setTimeout(flush, MATCH_FLUSH_MS) }
        else { flush(); searchSummary.value = event }
      }
      if (!controller.signal.aborted && !searchSummary.value) throw new Error('Search stream ended before completion')
    } catch (cause) {
      if (!controller.signal.aborted) searchError.value = cause instanceof Error ? cause.message : String(cause)
    } finally {
      flush()
      if (requests.get('search') === controller) { requests.delete('search'); searching.value = false }
    }
  }
  async function mutate<T>(action: (p: string) => Promise<T>): Promise<T> {
    const p = projectId.value
    if (!p) throw new Error('No project selected')
    const active = lifecycle
    const result = await action(p)
    if (projectId.value === p && lifecycle === active) await refresh()
    return result
  }
  /** Puts an item returned by a mutation into a loaded snapshot at once; the refresh reconciles the rest. */
  function rememberItem(snapshot: { items: CodeReviewItem[] }, item: CodeReviewItem, add: boolean) {
    const index = snapshot.items.findIndex(existing => existing.id === item.id)
    if (index >= 0) snapshot.items[index] = item
    else if (add) snapshot.items.push(item)
  }
  async function addDraft(data: ReviewDraft, origin: 'project' | 'task' = 'project', originId?: string) {
    const p = projectId.value
    if (!p) throw new Error('No project selected')
    const active = lifecycle
    const result = await codeReviewsApi.addDraft(p, data, origin, originId ?? p, workspaceId.value)
    if (projectId.value !== p || lifecycle !== active) return result
    const { review, item } = result
    if (current.value && (current.value.review?.id === review.id || !current.value.review)) {
      if (!current.value.review) current.value.review = review
      rememberItem(current.value, item, true)
    }
    if (openedReview.value?.review.id === review.id) rememberItem(openedReview.value, item, true)
    void refresh()
    return result
  }
  async function updateDraft(r: string, i: string, data: DraftPatch) {
    const p = projectId.value
    if (!p) throw new Error('No project selected')
    const active = lifecycle
    const result = await codeReviewsApi.updateDraft(p, r, i, data, workspaceId.value)
    if (projectId.value !== p || lifecycle !== active) return result
    if (result) for (const snapshot of [current.value, openedReview.value]) {
      if (snapshot?.review?.id === result.review_id) rememberItem(snapshot, result, false)
    }
    void refresh()
    return result
  }
  const removeItem = (r: string, i: string) => mutate(async p => { const result = await codeReviewsApi.removeItem(p, r, i, workspaceId.value); useDraftsStore().clearPrefix(`code-review:${r}:item:${i}:`); useDraftsStore().clearPrefix(`code-review:${r}:composer:item-edit:${i}:`); return result })
  const makeGeneral = (r: string, i: string) => mutate(p => codeReviewsApi.makeGeneral(p, r, i, workspaceId.value))
  async function addMessage(reviewId: string, itemId: string, data: { kind: 'text' | 'implement'; text: string; choice?: number }) {
    const p = projectId.value
    if (!p) throw new Error('No project selected')
    const active = lifecycle
    const result = await codeReviewsApi.addMessage(p, reviewId, itemId, data, workspaceId.value)
    if (lifecycle !== active) return result

    const { item, ...message } = result
    if (!item) {
      await refresh()
      return result
    }
    for (const snapshot of [current.value, openedReview.value]) {
      if (snapshot?.review?.id !== reviewId || snapshot.messages.some(existing => existing.id === message.id)) continue
      const index = snapshot.items.findIndex(existing => existing.id === itemId)
      if (index === -1) continue
      if (snapshot.items[index].updated_at <= item.updated_at) snapshot.items[index] = item
      snapshot.messages.push(message)
    }
    void refresh()
    return result
  }
  const removeMessage = (r: string, i: string, m: string) => mutate(p => codeReviewsApi.removeMessage(p, r, i, m, workspaceId.value))
  const closeItem = (r: string, i: string, resolution: 'accept' | 'answered' | 'reject' | 'reopen') => mutate(p => codeReviewsApi.closeItem(p, r, i, resolution, workspaceId.value))
  function putItem(item: CodeReviewItem) {
    for (const snapshot of [current.value, openedReview.value]) {
      if (snapshot?.review?.id === item.review_id) rememberItem(snapshot, item, false)
    }
  }
  async function importExternal() {
    const p = projectId.value
    if (!p) throw new Error('No project selected')
    const active = lifecycle
    const result = await codeReviewsApi.importExternal(p, workspaceId.value)
    if (projectId.value !== p || lifecycle !== active) return result
    externalMr.value = result.mr
    await refresh()
    return result
  }
  async function updateExternalReply(r: string, i: string, draft: string | null) {
    const p = projectId.value
    if (!p) throw new Error('No project selected')
    const active = lifecycle
    const result = await codeReviewsApi.updateExternalReply(p, r, i, draft, workspaceId.value)
    if (projectId.value !== p || lifecycle !== active) return result
    putItem(result)
    return result
  }
  async function sendExternalReply(r: string, i: string, body: string, resolve: boolean) {
    const p = projectId.value
    if (!p) throw new Error('No project selected')
    const active = lifecycle
    const result = await codeReviewsApi.sendExternalReply(p, r, i, body, resolve, workspaceId.value)
    if (projectId.value !== p || lifecycle !== active) return result
    putItem(result)
    void refresh()
    return result
  }
  async function sendExternalReplies(r: string, items: { item_id: string; body: string; resolve?: boolean }[]) {
    const p = projectId.value
    if (!p) throw new Error('No project selected')
    const active = lifecycle
    const result = await codeReviewsApi.sendExternalReplies(p, r, items, workspaceId.value)
    if (projectId.value !== p || lifecycle !== active) return result
    for (const entry of result.results) if (entry.ok && entry.item) putItem(entry.item)
    void refresh()
    return result
  }
  const sendRound = (r: string, sessionId: string, note?: string, itemIds?: string[]) => mutate(p => codeReviewsApi.sendRound(p, r, sessionId, note, itemIds, workspaceId.value))
  /** Stops the review's agent; threads it left without a reply return to the queue. */
  const stopAgent = (r: string) => mutate(p => codeReviewsApi.stop(p, r, workspaceId.value))
  const finish = (r: string, mode: 'require_resolved' | 'carry' | 'close' = 'require_resolved') => mutate(p => codeReviewsApi.finish(p, r, mode, workspaceId.value))
  const removeReview = (r: string) => mutate(async p => {
    const active = lifecycle
    await codeReviewsApi.removeReview(p, r, workspaceId.value)
    useDraftsStore().clearPrefix(`code-review:${r}:`)
    if (lifecycle === active && openedReviewId.value === r) await openReview(null)
  })
  function diff(path: string, options: DiffOptions = {}, signal?: AbortSignal) {
    if (!projectId.value) throw new Error('No project selected')
    return codeApi.diff(projectId.value, path, options, signal, workspaceId.value)
  }
  onScopeDispose(stop)
  return { instance, projectId, workspaceId, repository, head, branch, changes, stats, trees, files, includeIgnored, selectedPath, file, current, autoFix, openedReviewId, openedReview, review, items, rounds, readOnly, history, loading, error, watchError,
    base, remoteRef, baseRound, baseData, externalMr, screen, unresolved, liveReview, agentWorking, effectiveBase, shownChanges, shownStats, diffEnds, commitBannerShown, otherReview, dismissOtherReview, runningElsewhere, setBase, continueReview,
    matches, searchSummary, searching, searchError, start, stop, refresh, loadTree, selectFile, openReview, loadHistory, setIncludeIgnored, search, cancelSearch, clearSearch, diff,
    messages, addDraft, updateDraft, removeItem, makeGeneral, addMessage, removeMessage, closeItem, sendRound, stopAgent, finish, removeReview,
    importExternal, updateExternalReply, sendExternalReply, sendExternalReplies }
})()
