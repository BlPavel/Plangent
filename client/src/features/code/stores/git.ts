import { ref, computed } from 'vue'
import { defineStore } from 'pinia'
import { onServerEvent } from '@core/api/events'
import { gitApi } from '../api'
import type { GitTracking, GitBranch, GitPreferences, Coauthor } from '../git-types'

export const useGitStore = (instance = 'main') => defineStore(instance === 'main' ? 'code-git' : 'code-git:' + instance, () => {
  const projectId = ref(''), workspaceId = ref<string | undefined>(), repository = ref<GitTracking | null>(null), branches = ref<GitBranch[]>([])
  const settings = ref<GitPreferences | null>(null), coauthors = ref<Coauthor[]>([])
  /** lastAction lets each panel show the result of its own operation (commit — in the commit panel, the rest — in the header). */
  const operationId = ref(''), output = ref(''), error = ref(''), lastAction = ref('')
  const blocked = computed(() => operationId.value ? 'Выполняется git-операция' : repository.value?.busyReason ?? '')
  /** While the developer's merge/rebase goes on, staging still works (it marks a conflict resolved); committing, switching, pull and push wait. */
  const operationBlock = computed(() => {
    const kind = repository.value?.operation?.kind
    return kind ? `Идёт ${kind}: завершите или отмените его в своём git-клиенте` : ''
  })
  const writeBlocked = computed(() => blocked.value || operationBlock.value)
  /** What «Diff ветки» compares with: origin/<base branch from the settings>, else origin/main or origin/master. */
  const baseRef = computed(() => {
    const remote = branches.value.filter(b => b.remote).map(b => b.name)
    const wanted = settings.value?.base_branch ? 'origin/' + settings.value.base_branch.replace(/^origin\//, '') : ''
    return [wanted, 'origin/main', 'origin/master'].find(name => name && remote.includes(name)) ?? (wanted || remote[0] || '')
  })
  let unsubscribe: (() => void) | undefined
  let timer: ReturnType<typeof setTimeout> | undefined
  let generation = 0

  async function refresh(prioritize = false) {
    const p = projectId.value, w = workspaceId.value, token = ++generation
    if (!p) return
    const current = () => token === generation && p === projectId.value && w === workspaceId.value
    const repositoryRequest = gitApi.repository(p, w).then(info => { if (current()) repository.value = info })
    const metadata = () => Promise.all([
      Promise.all([gitApi.branches(p, w), gitApi.settings(p, w)]).then(([refs, prefs]) => {
        if (current()) { branches.value = refs; settings.value = prefs }
      }),
      gitApi.coauthors(p, w).then(authors => { if (current()) coauthors.value = authors }),
    ])
    try {
      if (!prioritize) { await Promise.all([repositoryRequest, metadata()]); return }
      // The branch bar and commit area need only the tracking state: let it
      // arrive first instead of competing with chooseable branches and coauthors.
      await repositoryRequest
      if (current()) await metadata()
    } catch (cause) { if (current()) error.value = String(cause) }
  }
  /** Events of other projects (and file changes of another folder) do not reload this store; an event without a project still does. */
  function concerns(event: { type: string; projectId?: string; workspaceId?: string; session?: { project_id?: string } }): boolean {
    const project = event.type === 'agent_session' ? event.session?.project_id : event.projectId
    if (project !== undefined && project !== projectId.value) return false
    return event.type !== 'code:changed' || (event.workspaceId ?? undefined) === workspaceId.value
  }
  /** The store follows one (project, workspace) pair, so «Проверка» of a work and «Код» of the project do not overwrite each other. */
  async function start(p: string, workspace?: string) {
    stop()
    projectId.value = p; workspaceId.value = workspace; repository.value = null; branches.value = []; settings.value = null
    coauthors.value = []; error.value = ''; output.value = ''; operationId.value = ''; lastAction.value = ''
    unsubscribe = onServerEvent<{
      type: string; projectId?: string; project_id?: string; workspaceId?: string; operationId?: string; output?: string; session?: { project_id?: string }
    }>(event => {
      if (event.type === 'git:progress' && event.project_id === projectId.value && event.operationId === operationId.value)
        output.value = (output.value + (event.output ?? '')).slice(-1000000)
      if (event.type === 'events:connected' || (['code:changed', 'finish:changed', 'agent_session', 'queue_updated'].includes(event.type) && concerns(event))) {
        clearTimeout(timer)
        timer = setTimeout(() => void refresh(), 200)
      }
    })
    await refresh(true)
  }
  async function refreshBranches() {
    const p = projectId.value
    const w = workspaceId.value
    const refs = await gitApi.refreshBranches(p, w)
    if (p === projectId.value && w === workspaceId.value) branches.value = refs
    return refs
  }
  function stop() { unsubscribe?.(); unsubscribe = undefined; clearTimeout(timer); generation++; projectId.value = ''; workspaceId.value = undefined }
  async function run(action: string, input: object = {}) {
    const reason = ['stage', 'unstage', 'fetch'].includes(action) ? blocked.value : writeBlocked.value
    if (reason) throw new Error(reason)
    const p = projectId.value, current = crypto.randomUUID()
    operationId.value = current; lastAction.value = action; output.value = ''; error.value = ''
    try {
      const result = await gitApi.operation(p, action, { ...input, operationId: current }, workspaceId.value)
      if (p === projectId.value && current === operationId.value && result) output.value ||= typeof result.output === 'string' ? result.output : result.output == null ? '' : JSON.stringify(result.output)
      return result
    } catch (cause) {
      if (p === projectId.value && current === operationId.value) {
        const failure = cause as Error & { output?: string }
        error.value = failure.message; if (!output.value) output.value = failure.output ?? ''
      }
      throw cause
    } finally {
      if (p === projectId.value && current === operationId.value) { operationId.value = ''; await refresh() }
    }
  }
  async function cancel() {
    if (operationId.value) await gitApi.operation(projectId.value, 'cancel', { operationId: operationId.value }, workspaceId.value)
  }
  /** Hides the result of the finished operation. */
  function dismiss() { if (!operationId.value) { error.value = ''; output.value = ''; lastAction.value = '' } }
  return { projectId, workspaceId, repository, branches, settings, coauthors, operationId, output, error, lastAction, blocked, operationBlock, writeBlocked, baseRef, start, stop, refresh, refreshBranches, run, cancel, dismiss }
})()
