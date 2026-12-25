const test = require('node:test')
const assert = require('node:assert/strict')
const { parseHTML } = require('linkedom')
const { window } = parseHTML('<html><body></body></html>')
for (const key of ['window', 'document', 'HTMLElement', 'HTMLInputElement', 'HTMLTextAreaElement', 'SVGElement', 'Element', 'Node', 'Document', 'ShadowRoot']) global[key] = window[key]
Object.defineProperty(window.HTMLElement.prototype, Symbol.toStringTag, { value: 'HTMLElement' })
global.getComputedStyle = window.getComputedStyle = () => ({ transitionDelay: '0s', transitionDuration: '0s', animationDelay: '0s', animationDuration: '0s' })
global.requestAnimationFrame = callback => setTimeout(callback, 0)
global.cancelAnimationFrame = clearTimeout
global.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} }
global.localStorage = { getItem: () => null, setItem() {}, removeItem() {} }
window.HTMLElement.prototype.scrollIntoView = function () {}
window.HTMLElement.prototype.getBoundingClientRect = () => ({ left: 0, right: 300, top: 10, bottom: 30, width: 300, height: 20 })
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} })

const { createApp, defineComponent, h, nextTick, reactive } = require('vue')
const { createPinia } = require('pinia')
const { loader: createLoader } = require('./client-test-loader.cjs')
const clone = value => JSON.parse(JSON.stringify(value))
const flush = async (rounds = 6) => {
  for (let i = 0; i < rounds; i++) {
    await new Promise(resolve => setTimeout(resolve, 0))
    await nextTick()
  }
}
const dispatch = async (element, type, init = {}) => {
  element.dispatchEvent(new window.Event(type, { bubbles: true, cancelable: true, ...init }))
  await flush()
}
const buttons = (scope = document.body) => [...scope.querySelectorAll('button')]
const buttonWith = (text, scope = document.body) => {
  const found = buttons(scope).find(item => item.textContent.trim().includes(text))
  assert.ok(found, 'button containing: ' + text)
  return found
}
const exactButton = (text, scope = document.body) => {
  const found = buttons(scope).find(item => item.textContent.trim() === text)
  assert.ok(found, 'button: ' + text)
  return found
}
const mount = (Component, props = {}, { pinia, provide } = {}) => {
  const root = document.createElement('div')
  document.body.appendChild(root)
  const app = createApp({ render: () => h(Component, props) })
  const p = pinia ?? createPinia()
  app.use(p)
  provide?.(app)
  app.mount(root)
  return { root, pinia: p, unmount() { app.unmount(); root.remove() } }
}

const Null = defineComponent({ name: 'Null', render: () => null })
const TabsStub = defineComponent({
  name: 'TabsStub',
  props: { files: { type: Array, default: () => [] }, active: { type: String, default: null } },
  render() {
    return h('div', {
      'data-file-tabs': (this.files || []).map(file => file.path).join(','),
      'data-active-tab': this.active ?? '',
    })
  },
})
const ChangesStub = defineComponent({
  name: 'ChangesStub',
  props: { changes: { type: Array, default: () => [] } },
  emits: ['open'],
  render() {
    return h('div', { 'data-changes': '1' }, (this.changes || []).map(change =>
      h('button', { 'data-open-file': change.path, onClick: () => this.$emit('open', change) }, change.path)))
  },
})

const group = { id: 'group', name: 'Группа', kind: 'group', key: null, default_agent_id: null }
const projectA = { id: 'repo-a', name: 'Контракты', key: 'contracts', kind: 'project', group_id: 'group', default_agent_id: 'agent' }
const projectB = { id: 'repo-b', name: 'Клиент', key: 'client', kind: 'project', group_id: 'group', default_agent_id: 'agent' }

function makeRepo(project, child, workspace, overrides = {}) {
  return {
    id: 'mt-' + child,
    parent_task_id: 'parent',
    child_task_id: child,
    project_id: project.id,
    stage_order: 0,
    position: 0,
    approved: false,
    approved_at: null,
    stale: false,
    stale_reason: null,
    status: 'pending',
    child_task: {
      id: child, project_id: project.id, key: child.toUpperCase(), title: project.name, kind: 'task',
      status: 'in_progress', closed_at: null, branch_name: workspace?.branch ?? null, base_branch: workspace?.base_branch ?? 'main',
      external_key: null, auto_review: false, created_at: '',
    },
    workspace,
    upstream_deltas: [],
    ...overrides,
  }
}

function codeMocks(calls, data) {
  const codeApi = {
    repository: async projectId => clone(data.repository[projectId] ?? { branch: 'feature/work', head: 'abc1234', message: 'Work' }),
    changes: async projectId => clone(data.changes[projectId] ?? []),
    stats: async projectId => clone(data.stats[projectId] ?? {}),
    files: async projectId => clone(data.files[projectId] ?? []),
    tree: async () => [],
    file: async (projectId, path) => ({ path, kind: 'text', size: 4, content: 'file ' + path }),
    oldFile: async (projectId, path) => ({ path, kind: 'text', size: 0, content: '' }),
    imageUrl: () => '',
    search: async function* () {},
  }
  const codeReviewsApi = {
    current: async () => null,
    history: async () => [],
    detail: async () => null,
    remoteComparison: async () => ({ changes: [], stats: {}, base: 'HEAD', end: 'HEAD' }),
    baseChanges: async () => ({ changes: [], stats: {}, base: 'HEAD', end: 'HEAD' }),
    fileItems: async () => [],
    external: async () => ({ threads: [], discussion: '' }),
  }
  const gitApi = {
    repository: async projectId => ({ branch: data.repository[projectId]?.branch ?? 'feature/work', head: 'abc1234', upstream: null, ahead: 0, behind: 0, busyReason: '', operation: null, detached: false, detachedBranches: [] }),
    branches: async () => [{ name: 'feature/work', remote: false }],
    settings: async projectId => ({
      branch_prefixes: [], base_branch: data.settings[projectId]?.base_branch ?? 'main',
      include_description: false, finish_scenario: 'commits', mr_reviewers: [], mr_assignees: [],
      mr_squash: false, mr_remove_branch: false, git_agent_id: '', git_agent_model: '', git_agent_effort: '',
      auto_review: false, agent: null, workspace_copy_files: [], workspace_link_dirs: [], workspace_setup_command: '',
      workspace_ports: [], forbidden_patterns: [], commit_pattern: '', mr_description_prompt: '',
    }),
    coauthors: async () => [],
    refreshBranches: async () => [{ name: 'feature/work', remote: false }],
    operation: async (projectId, action) => { calls.push({ method: 'git', projectId, action }); return { operationId: 'op', output: '' } },
    checkMessage: async () => ({ message: '', violations: [], cleaned: '' }),
    generateMessage: async () => ({ title: '', body: '' }),
  }
  return { codeApi, codeReviewsApi, gitApi, codeEndpoints: {} }
}

function setupWorkCheck(initialRepos) {
  const calls = []
  let repos = clone(initialRepos)
  const app = {
    currentProject: clone(group), currentTask: null, codeScreenCount: 0,
    toast(message) { calls.push({ method: 'toast', message }) },
    confirm: async () => true,
  }
  const projectsStore = {
    members: groupId => groupId === group.id ? [projectA, projectB] : [],
    byId: id => [projectA, projectB].find(project => project.id === id) ?? null,
    agentFor: repo => repo?.default_agent_id ?? null,
  }
  const multitaskEndpoints = {
    repos: async input => { calls.push({ method: 'repos', input: clone(input) }); return clone(repos) },
    approve: async input => { calls.push({ method: 'approve', input: clone(input) }); return clone(repos.find(r => r.child_task_id === input.params.childTaskId)) },
    sync: async input => {
      calls.push({ method: 'sync', input: clone(input) })
      const current = repos.find(r => r.child_task_id === input.params.childTaskId)
      const updated = { ...clone(current), stale: false, stale_reason: null, status: current.approved ? 'approved' : 'pending', upstream_deltas: [] }
      repos = repos.map(r => r.child_task_id === updated.child_task_id ? updated : r)
      return { repo: clone(updated) }
    },
    close: async input => { calls.push({ method: 'close', input: clone(input) }); return { repo: clone(repos[0]), parent_task: { id: 'parent' } } },
  }
  const workApi = { closeCheck: async input => { calls.push({ method: 'closeCheck', input: clone(input) }); return { files: [], commits: [] } } }
  const tasksEndpoints = { checkTask: async () => ({ changes: [], workspace_id: null, reviewers: [], repository: null, review: null, items: [], messages: [], rounds: [], summary: null, file_views: [], other_reviews: [], running_other_reviews: [], agent_working: false, attention: 0, head_changed: false }) }
  const data = {
    repository: { 'repo-a': { branch: 'feature/a', head: 'aaaaaaa', message: 'A' }, 'repo-b': { branch: 'feature/b', head: 'bbbbbbb', message: 'B' } },
    changes: {
      'repo-a': [{ path: 'src/a.ts', status: 'M', indexStatus: ' ', worktreeStatus: 'M' }, { path: 'src/a2.ts', status: 'M', indexStatus: ' ', worktreeStatus: 'M' }],
      'repo-b': [{ path: 'src/b.ts', status: 'M', indexStatus: ' ', worktreeStatus: 'M' }],
    },
    stats: { 'repo-a': { 'src/a.ts': { added: 1, deleted: 0, binary: false } }, 'repo-b': {} },
    files: { 'repo-a': ['src/a.ts', 'src/a2.ts'], 'repo-b': ['src/b.ts'] },
    settings: {},
  }
  const code = codeMocks(calls, data)
  const mocks = {
    '@features/tasks/api': { multitaskEndpoints, workApi, tasksEndpoints, workspacesApi: { list: async () => [] }, preparationApi: {} },
    '@core/stores/app': { useAppStore: () => app },
    '@features/projects': { useProjectsStore: () => projectsStore },
    '@core/api/events': { onServerEvent: () => () => {} },
    '@core/composables/useCodeScreen': { useCodeScreen: () => {} },
    '@core/composables/useRemarkVisibility': { useRemarkVisibility: () => ({ visible: () => true, notice: () => null, reveal() {} }) },
    '@shared/code-viewer': { FileTree: Null, CodeView: Null, parseUnifiedDiff: () => [] },
    '@features/code/api': code,
    '@features/code/events': { subscribeCodeProject: () => () => {} },
    '@features/code/composables/useMentionDrag': { useMentionDrag: () => () => {} },
    '@features/code/navigation': { takeCodeOpen: () => null },
    '@features/code/stores/review-agent': { useReviewAgentStore: () => ({ work: null, session: null, sending: false, busy: false, stopping: false, planned: null, workChat: null, focusItem: null, permissions: [], setup: null, answerPermission() {}, stop() {}, send() {}, start() {} }) },
    '@features/code/stores/conflicts': { useConflictsStore: () => ({ operation: null, conflicted: [], mode: '', questions: [], state: null, start() {}, stop() {} }) },
    '@features/code/stores/external': { useExternalThreadsStore: () => ({ data: null, reset() {}, stop() {} }) },
    '@features/code/stores/links': { useCodeLinkStore: () => ({ peek: () => null, take: () => null }) },
    '@features/finish': { FinishPanel: Null, useFinishStore: () => ({ run: null, busy: false, error: '', load: async () => {}, start: async () => null, save: async () => null, saveMr: async () => null, action: async () => null }), finishStages: {} },
    '@features/agent-chat': { useChatStore: () => ({ sessions: [], put() {}, connect() {}, load: async () => {}, agentOptions: {} }), MessageMarkdown: Null, modelAndEffort: () => ({ models: [], efforts: [] }) },
    '@features/task-mr': { TaskMrPanel: Null },
    'vue-router': { useRoute: () => ({ query: {} }), useRouter: () => ({ push() {} }) },
    '../WorkChat.vue': { default: Null },
  }
  for (const name of ['BranchBar', 'CommitBox', 'BaseSwitcher', 'FileViewer', 'HistoryMenu', 'ItemComposer', 'ItemView', 'ExternalThreadCard', 'ExternalThreadsPanel', 'PaneRail', 'QuickOpen', 'ReviewBanners', 'ReviewPanel', 'SearchPanel', 'ConflictPanel']) {
    mocks['@features/code/components/' + name + '.vue'] = { default: Null }
  }
  mocks['@features/code/components/ChangesList.vue'] = { default: ChangesStub }
  mocks['@features/code/components/CodeFileTabs.vue'] = { default: TabsStub }
  const globals = { crypto: require('node:crypto').webcrypto, localStorage: global.localStorage, ResizeObserver: global.ResizeObserver }
  const load = createLoader(mocks, globals)
  const CodeTab = load('client/src/features/code/views/CodeTab.vue').default
  mocks['@features/code'] = { CodeTab, codeEndpoints: {} }
  const WorkCheck = load('client/src/features/tasks/components/WorkCheck.vue').default
  const MultitaskRepoSidebar = load('client/src/features/tasks/components/MultitaskRepoSidebar.vue').default
  const useCodeStore = load('client/src/features/code/stores/code.ts').useCodeStore
  const useSidePanelStore = load('client/src/features/code/stores/side-panel.ts').useSidePanelStore
  return { load, WorkCheck, MultitaskRepoSidebar, useCodeStore, useSidePanelStore, calls, app, data, setRepos: value => { repos = clone(value) } }
}

test('multitask check keeps independent open tabs per repository and shows stale upstream banner with sync actions', async () => {
  const workspaceA = { id: 'wa', project_id: 'repo-a', task_id: 'child-a', branch: 'feature/a', base_branch: 'main', path: '/a', port_slot: 0, status: 'ready', setup_done: 1, error: '', setup_log: '', created_at: '', removed_at: null }
  const workspaceB = { id: 'wb', project_id: 'repo-b', task_id: 'child-b', branch: 'feature/b', base_branch: 'main', path: '/b', port_slot: 0, status: 'ready', setup_done: 1, error: '', setup_log: '', created_at: '', removed_at: null }
  const repoA = makeRepo(projectA, 'child-a', workspaceA, { stage_order: 0, position: 0, approved: true, status: 'approved' })
  const repoB = makeRepo(projectB, 'child-b', workspaceB, { stage_order: 1, position: 0, approved: true, status: 'approved' })
  const ctx = setupWorkCheck([repoB, repoA])
  const task = { id: 'parent', project_id: 'group', key: 'MT-1', title: 'Multitask', kind: 'task', status: 'in_progress', closed_at: null, auto_review: false, branch_name: null, base_branch: null, external_key: null, created_at: '' }
  const view = mount(ctx.WorkCheck, { task, defaultAgentId: 'agent' })
  try {
    await flush(10)
    const cards = [...view.root.querySelectorAll('[data-multitask-repo]')]
    assert.deepEqual(cards.map(card => card.getAttribute('data-multitask-repo')), ['child-a', 'child-b'], 'repos are ordered by stage_order')
    assert.deepEqual([...view.root.querySelectorAll('[data-repo-stage]')].map(stage => stage.getAttribute('data-repo-stage')), ['0', '1'])

    assert.ok(view.root.querySelector('[data-file-tabs]'), 'first repository code screen is rendered')
    assert.equal(view.root.querySelector('[data-file-tabs]').getAttribute('data-active-tab'), 'src/a.ts')
    await dispatch(view.root.querySelector('[data-open-file="src/a2.ts"]'), 'click')
    assert.equal(view.root.querySelector('[data-file-tabs]').getAttribute('data-file-tabs'), 'src/a.ts,src/a2.ts')
    assert.equal(view.root.querySelector('[data-file-tabs]').getAttribute('data-active-tab'), 'src/a2.ts')

    // Switch to repository B: its own store and tab.
    await dispatch(view.root.querySelector('[data-multitask-repo="child-b"]'), 'click')
    await flush(10)
    assert.equal(view.root.querySelector('[data-file-tabs]').getAttribute('data-active-tab'), 'src/b.ts')
    assert.equal(view.root.querySelector('[data-file-tabs]').getAttribute('data-file-tabs'), 'src/b.ts')
    assert.equal(view.pinia._s.get('code')?.projectId ?? null, null, 'the main code store is not touched by multitask repositories')
    assert.ok(view.pinia._s.has('code:child-a') && view.pinia._s.has('code:child-b'), 'each repository has its own code store instance')
    const sidePanel = view.pinia._s.get('code-side-panel')
    assert.equal(sidePanel.mainPlace('repo-a', 'wa').active, 'src/a2.ts')
    assert.equal(sidePanel.mainPlace('repo-b', 'wb').active, 'src/b.ts')

    // Switch back to A: both tabs and the active file are restored from its own place.
    await dispatch(view.root.querySelector('[data-multitask-repo="child-a"]'), 'click')
    await flush(10)
    assert.equal(view.pinia._s.get('code:child-a').projectId, 'repo-a', 'repository A restores its isolated store')
    assert.equal(view.root.querySelector('[data-file-tabs]').getAttribute('data-file-tabs'), 'src/a.ts,src/a2.ts')
    assert.equal(view.root.querySelector('[data-file-tabs]').getAttribute('data-active-tab'), 'src/a2.ts')

    // Now make A stale and reload the screen: the banner lists upstream deltas and sync actions call the API.
    const staleA = makeRepo(projectA, 'child-a', workspaceA, {
      stage_order: 0, position: 0, approved: false, status: 'stale', stale: true,
      stale_reason: 'Upstream изменён: @schemas',
      upstream_deltas: [{ upstream_task_id: 'up-1', upstream_project_id: 'repo-s', upstream_key: 'schemas', files: ['contracts/api.d.ts'], stat: 'contracts/api.d.ts | +12 -3', diff: 'diff --git a/contracts/api.d.ts b/contracts/api.d.ts' }],
    })
    ctx.setRepos([staleA, repoB])
    view.unmount()
    document.body.innerHTML = ''
    const staleView = mount(ctx.WorkCheck, { task, defaultAgentId: 'agent' })
    try {
      await flush(10)
      const staleCard = staleView.root.querySelector('[data-multitask-repo="child-a"]')
      assert.equal(staleCard.getAttribute('data-repo-status'), 'stale')
      assert.equal(staleView.root.querySelector('[data-approve-repo="child-a"]').disabled, true, 'approve is blocked while stale')
      const finish = staleView.root.querySelector('[data-multitask-finish]')
      assert.equal(finish.disabled, true, 'common finish is disabled when an open repository is stale')
      const banner = staleView.root.querySelector('[data-stale-banner]')
      assert.ok(banner, 'stale banner is shown')
      assert.match(banner.textContent, /Upstream изменён/)
      assert.match(banner.textContent, /@schemas/)
      assert.match(banner.textContent, /contracts\/api\.d\.ts/)
      assert.match(banner.textContent, /\+12 -3/)
      await dispatch(buttonWith('Игнорировать', banner), 'click')
      const ignore = ctx.calls.filter(call => call.method === 'sync').at(-1)
      assert.deepEqual(ignore.input.params, { groupId: 'group', taskId: 'parent', childTaskId: 'child-a' })
      assert.deepEqual(ignore.input.body, { mode: 'ignore' })
    } finally { staleView.unmount(); document.body.innerHTML = '' }
    ctx.setRepos([staleA, repoB])
    const updateView = mount(ctx.WorkCheck, { task, defaultAgentId: 'agent' })
    try {
      await flush(10)
      const banner = updateView.root.querySelector('[data-stale-banner]')
      assert.ok(banner, 'stale banner is shown again')
      await dispatch(buttonWith("Актуализировать по diff'у", banner), 'click')
      const update = ctx.calls.filter(call => call.method === 'sync').at(-1)
      assert.deepEqual(update.input.params, { groupId: 'group', taskId: 'parent', childTaskId: 'child-a' })
      assert.deepEqual(update.input.body, { mode: 'update' })
    } finally { updateView.unmount(); document.body.innerHTML = '' }
  } finally { view.unmount(); document.body.innerHTML = '' }
})

test('multitask repo sidebar approves with force confirmation for open remarks, closes with close-check and gates common finish', async () => {
  const calls = []
  let confirmResult = true
  let rejectRemarks = true
  const reposState = reactive([
    makeRepo(projectA, 'child-a', { id: 'wa', project_id: 'repo-a', task_id: 'child-a', branch: 'feature/a', status: 'ready' }, { stage_order: 0, position: 0, approved: false, status: 'pending' }),
    makeRepo(projectB, 'child-b', { id: 'wb', project_id: 'repo-b', task_id: 'child-b', branch: 'feature/b', status: 'ready' }, { stage_order: 0, position: 1, approved: true, status: 'approved' }),
  ])
  const app = {
    toast(message) { calls.push({ method: 'toast', message }) },
    confirm: async (message, options) => { calls.push({ method: 'confirm', message, options }); return confirmResult },
  }
  const multitaskEndpoints = {
    approve: async input => {
      calls.push({ method: 'approve', input: clone(input) })
      if (rejectRemarks && !input.body.force) {
        const error = new Error('В репозитории есть открытые замечания; подтвердите одобрение')
        error.status = 409
        throw error
      }
      rejectRemarks = false
      const current = reposState.find(repo => repo.child_task_id === input.params.childTaskId)
      const updated = { ...clone(current), approved: true, status: 'approved', approved_at: '2026-12-22T00:00:00.000Z' }
      const index = reposState.findIndex(repo => repo.child_task_id === updated.child_task_id)
      reposState[index] = updated
      return clone(updated)
    },
    close: async input => {
      calls.push({ method: 'close', input: clone(input) })
      const current = reposState.find(repo => repo.child_task_id === input.params.childTaskId)
      const updated = { ...clone(current), status: 'closed', workspace: null, approved: false }
      const index = reposState.findIndex(repo => repo.child_task_id === updated.child_task_id)
      reposState[index] = updated
      return { repo: clone(updated), parent_task: { id: 'parent', status: 'in_progress' } }
    },
  }
  const workApi = {
    closeCheck: async input => {
      calls.push({ method: 'closeCheck', input: clone(input) })
      return { files: ['dirty.ts'], commits: ['abc123'] }
    },
  }
  const load = createLoader({
    '@features/tasks/api': { multitaskEndpoints, workApi, tasksEndpoints: {}, workspacesApi: {}, preparationApi: {} },
    '@core/stores/app': { useAppStore: () => app },
  }, { crypto: require('node:crypto').webcrypto, localStorage: global.localStorage, ResizeObserver: global.ResizeObserver })
  const Sidebar = load('client/src/features/tasks/components/MultitaskRepoSidebar.vue').default
  const emitted = []
  const props = reactive({
    groupId: 'group', taskId: 'parent', repos: reposState, selectedId: 'child-a', projects: [projectA, projectB],
    onSelect: id => emitted.push(['select', id]),
    'onRepo-updated': repo => emitted.push(['repo-updated', repo]),
    'onParent-updated': task => emitted.push(['parent-updated', task]),
    onFinish: () => emitted.push(['finish']),
  })
  const root = document.createElement('div')
  document.body.appendChild(root)
  const appInstance = createApp({ render: () => h(Sidebar, props) })
  appInstance.mount(root)
  try {
    assert.deepEqual([...root.querySelectorAll('[data-multitask-repo]')].map(node => node.getAttribute('data-multitask-repo')), ['child-a', 'child-b'])
    assert.equal(root.querySelector('[data-multitask-repo="child-a"]').getAttribute('data-repo-status'), 'pending')
    assert.equal(root.querySelector('[data-repo-stage="0"]').querySelectorAll('[data-multitask-repo]').length, 2, 'parallel repos share one stage group')
    assert.equal(root.querySelector('[data-multitask-finish]').disabled, true, 'finish waits for all open repos to be approved')

    await dispatch(root.querySelector('[data-approve-repo="child-a"]'), 'click')
    const approves = calls.filter(call => call.method === 'approve')
    assert.equal(approves.length, 2, 'open remarks request confirmation and retry with force')
    assert.deepEqual(approves[0].input, { params: { groupId: 'group', taskId: 'parent', childTaskId: 'child-a' }, body: { approved: true } })
    const confirmation = calls.find(call => call.method === 'confirm')
    assert.ok(confirmation, 'confirmation for open remarks')
    assert.match(confirmation.message, /открытые замечания/)
    assert.deepEqual(approves[1].input, { params: { groupId: 'group', taskId: 'parent', childTaskId: 'child-a' }, body: { approved: true, force: true } })
    assert.ok(emitted.some(([type, repo]) => type === 'repo-updated' && repo.child_task_id === 'child-a' && repo.approved))

    await flush()
    assert.equal(root.querySelector('[data-multitask-finish]').disabled, false, 'all open repos approved and fresh')
    await dispatch(root.querySelector('[data-multitask-finish]'), 'click')
    assert.ok(emitted.some(([type]) => type === 'finish'))

    // Per-repository close: close-check warns about dirty files and commits, then close gets discard: true.
    await dispatch(root.querySelector('[data-multitask-repo="child-b"] [data-close-repo]'), 'click')
    const check = calls.find(call => call.method === 'closeCheck')
    assert.deepEqual(check.input.params, { projectId: 'repo-b', taskId: 'child-b' })
    const closeConfirm = calls.filter(call => call.method === 'confirm').at(-1)
    assert.match(closeConfirm.message, /незакоммиченные изменения/)
    assert.match(closeConfirm.message, /не отправлены в origin/)
    const close = calls.find(call => call.method === 'close')
    assert.deepEqual(close.input, { params: { groupId: 'group', taskId: 'parent', childTaskId: 'child-b' }, body: { discard: true } })
    assert.ok(emitted.some(([type, repo]) => type === 'repo-updated' && repo.child_task_id === 'child-b' && repo.status === 'closed'))
    assert.ok(emitted.some(([type]) => type === 'parent-updated'))
  } finally {
    appInstance.unmount()
    root.remove()
    document.body.innerHTML = ''
  }
})

function setupFinishPanel(options = {}) {
  const calls = []
  const listeners = new Set()
  const app = { toast(message) { calls.push({ method: 'toast', message }) }, confirm: async () => true }
  const settingsByProject = {
    'repo-a': { finish_scenario: 'full', base_branch: 'main', include_description: true, branch_prefixes: [] },
    'repo-b': { finish_scenario: 'push', base_branch: 'develop', include_description: false, branch_prefixes: [] },
  }
  const branchesByProject = {
    'repo-a': [{ name: 'main', remote: true }, { name: 'develop', remote: true }],
    'repo-b': [{ name: 'develop', remote: true }],
  }
  const gitApi = {
    settings: async projectId => clone({ ...settingsByProject[projectId], mr_reviewers: [], mr_assignees: [], mr_squash: false, mr_remove_branch: false, git_agent_id: '', git_agent_model: '', git_agent_effort: '', auto_review: false, workspace_copy_files: [], workspace_link_dirs: [], workspace_setup_command: '', workspace_ports: [], forbidden_patterns: [], commit_pattern: '', mr_description_prompt: '', agent: null }),
    branches: async projectId => clone(branchesByProject[projectId] ?? []),
    coauthors: async () => [],
    repository: async projectId => clone(options.repositories?.[projectId] ?? { branch: 'feature/x', head: 'aaaa', upstream: null, ahead: 0, behind: 0, busyReason: '', operation: null, detached: false }),
    refreshBranches: async () => [],
    run: async () => ({}),
  }
  const codeApi = {
    changes: async projectId => clone(options.changes?.[projectId] ?? (projectId === 'repo-a' ? [{ path: 'src/a.ts', status: 'M' }] : [])),
  }
  const git = {
    branches: [], settings: null, coauthors: [], repository: null, projectId: '', error: '', writeBlocked: '', blocked: '',
    refreshBranches: async () => [], run: async () => ({}),
    ...(options.git ?? {}),
  }
  const finishStore = reactive({
    projectId: '', scope: '', runs: {}, error: '', busy: false,
    get run() { return this.runs[this.scope] ?? null },
    load: async () => {}, start: async input => { calls.push({ method: 'storeStart', input: clone(input) }); return null },
    save: async () => null, saveMr: async () => null, action: async () => null,
  })
  let activeRun = null
  let nextRun = null
  const activeFinish = {
    id: 'finish-b', project_id: 'repo-b', task_id: 'child-b', scenario: 'commits',
    options: { includeDescription: false, autoContinue: false }, base_head: 'base', branch: 'feature/b',
    snapshot_tree: 'tree', stage: 'confirmation', status: 'waiting',
    commits: [{ files: ['src/b.ts'], title: 'Change B', body: '', sha: 'sha-1' }],
    session_id: null, note: '', error: '', output: '', pushed: false, mr_url: null, mr_draft: null, hook_changes: [],
    created_at: '', updated_at: '',
  }
  const waitingRun = {
    id: 'run-1', parent_task_id: 'parent', status: 'waiting', cross_link_mrs: false, current_index: 1,
    items: [
      { child_task_id: 'child-a', project_id: 'repo-a', scenario: 'full', status: 'complete', finish_run_id: 'finish-a', finish_run: null, mr_url: 'https://host/mr/1', error: '' },
      { child_task_id: 'child-b', project_id: 'repo-b', scenario: 'push', status: 'waiting', finish_run_id: 'finish-b', finish_run: activeFinish, mr_url: null, error: 'Хук репозитория завершился ошибкой' },
    ],
    warnings: ['Не удалось обновить описание MR: https://host/mr/1 — timeout'],
    created_at: '', updated_at: '',
  }
  const multitaskFinishEndpoints = {
    get: async input => { calls.push({ method: 'get', input: clone(input) }); return activeRun ? clone(activeRun) : null },
    start: async input => {
      calls.push({ method: 'start', input: clone(input) })
      activeRun = nextRun ?? waitingRun
      return clone(activeRun)
    },
    continue: async input => {
      calls.push({ method: 'continue', input: clone(input) })
      activeRun = { ...waitingRun, status: 'running', warnings: waitingRun.warnings }
      return clone(activeRun)
    },
    cancel: async input => { calls.push({ method: 'cancel', input: clone(input) }); return clone(waitingRun) },
  }
  const tasksEndpoints = {
    getProjectsByProjectIdTasksByTaskId: async ({ params }) => ({
      id: params.taskId, project_id: params.projectId, key: 'TASK-1', title: 'Task', kind: 'task', status: 'open',
      closed_at: null, auto_review: false, created_at: '', finish_scenario: null, target_branch: null, base_branch: null,
      ...(options.tasks?.[params.taskId] ?? {}),
    }),
  }
  const api = {
    finishEndpoints: { getProjectsByProjectIdFinishTaskByTaskId: async () => null },
    multitaskFinishEndpoints,
    finishApi: { context: async () => ({ changes: [], diffs: {} }) },
  }
  const load = createLoader({
    '@features/code': { CommitDiff: Null, CoauthorsField: Null, GitAgentNote: Null, useGitStore: () => git, useGitContext: () => git, gitApi, codeApi },
    '@features/tasks': { tasksEndpoints },
    '@features/finish/api': api,
    '@features/finish/events': { onMultitaskFinishUpdated: handler => { listeners.add(handler); return () => listeners.delete(handler) } },
    '@features/finish/stores/finish': { useFinishStore: () => finishStore },
    '@core/stores/app': { useAppStore: () => app },
    '@core/api/events': { onServerEvent: () => () => {} },
  }, { crypto: require('node:crypto').webcrypto, localStorage: global.localStorage, ResizeObserver: global.ResizeObserver })
  const FinishPanel = load('client/src/features/finish/components/FinishPanel.vue').default
  return { FinishPanel, calls, app, multitaskFinishEndpoints, waitingRun, emitFinish: run => listeners.forEach(handler => handler({ type: 'multitask:finish_updated', projectId: 'group', taskId: 'parent', run })) }
}

test('multitask FinishPanel configures each repository, sends plans with cross_link_mrs, continues a paused chain and shows warnings', async () => {
  const ctx = setupFinishPanel()
  const projectC = { ...projectA, connection_id: null }
  const repoA = makeRepo(projectA, 'child-a', { id: 'wa', project_id: 'repo-a', task_id: 'child-a', branch: 'feature/a', status: 'ready' }, { stage_order: 0, position: 0, approved: true, status: 'approved' })
  const repoB = makeRepo(projectB, 'child-b', { id: 'wb', project_id: 'repo-b', task_id: 'child-b', branch: 'feature/b', base_branch: 'develop', status: 'ready' }, { stage_order: 1, position: 0, approved: true, status: 'approved' })
  const closedRepo = makeRepo(projectC, 'child-closed', null, { stage_order: 2, position: 0, approved: false, status: 'closed' })
  const multitask = {
    groupId: 'group', parentTaskId: 'parent', repos: [closedRepo, repoB, repoA], projects: [projectA, projectB, projectC], repo: repoA,
  }
  const view = mount(ctx.FinishPanel, {
    projectId: 'repo-a', workspaceId: 'wa', branch: 'feature/a', task: { id: 'child-a', key: 'CHILD-A' }, multitask,
  })
  try {
    await flush(10)
    const rows = [...view.root.querySelectorAll('[data-finish-repo]')]
    assert.deepEqual(rows.map(row => row.getAttribute('data-finish-repo')), ['child-a', 'child-b'], 'closed repositories are not in the chain configuration')

    const rowA = view.root.querySelector('[data-finish-repo="child-a"]')
    const rowB = view.root.querySelector('[data-finish-repo="child-b"]')
    assert.match(rowA.querySelector('[data-field="scenario"] button').textContent, /Полный цикл/, 'scenario is prefilled from project settings')
    assert.match(rowB.querySelector('[data-field="scenario"] button').textContent, /Пропустить/, 'zero changes default to skip')
    assert.equal(rowA.querySelector('input[aria-label="Целевая ветка МР"]').value, 'origin/main')
    assert.equal(rowB.querySelector('input[aria-label="Целевая ветка МР"]').value, 'origin/develop')
    const checksA = rowA.querySelectorAll('input[type="checkbox"]')
    assert.equal(checksA[0].hasAttribute('checked'), true, 'include_description is prefilled from settings')
    assert.equal(checksA[1].hasAttribute('checked'), true, 'auto_continue defaults to true')

    // Change repo A: commits, target develop, single commit, no auto-continue; repo B: push + auto-continue.
    await dispatch(rowA.querySelector('[data-field="scenario"] button'), 'click')
    await dispatch([...document.querySelectorAll('[role="option"]')].find(option => option.textContent.includes('Только коммиты')), 'click')
    const targetA = rowA.querySelector('input[aria-label="Целевая ветка МР"]')
    await dispatch(targetA, 'focus')
    await dispatch([...document.querySelectorAll('[role="option"]')].find(option => option.textContent.trim() === 'origin/develop'), 'click')
    await dispatch(rowA.querySelector('[data-field="commit_mode"] button'), 'click')
    await dispatch([...document.querySelectorAll('[role="option"]')].find(option => option.textContent.includes('Всё одним коммитом')), 'click')
    const inputA = rowA.querySelectorAll('input[type="checkbox"]')
    inputA[0].checked = false
    await dispatch(inputA[0], 'change')
    inputA[1].checked = false
    await dispatch(inputA[1], 'change')

    await dispatch(rowB.querySelector('[data-field="scenario"] button'), 'click')
    await dispatch([...document.querySelectorAll('[role="option"]')].find(option => option.textContent.includes('Коммиты и push')), 'click')

    const crossLink = view.root.querySelector('[data-cross-link-mrs]')
    assert.ok(crossLink, 'cross_link_mrs switch exists')
    crossLink.checked = false
    await dispatch(crossLink, 'change')

    await dispatch(buttonWith('Начать завершение', view.root), 'click')
    const startCall = ctx.calls.find(call => call.method === 'start')
    assert.ok(startCall, 'multitask finish start requested')
    assert.deepEqual(startCall.input.params, { groupId: 'group', taskId: 'parent' })
    assert.equal(startCall.input.body.cross_link_mrs, false)
    assert.deepEqual(startCall.input.body.repos, [
      { child_task_id: 'child-a', project_id: 'repo-a', scenario: 'commits', target_branch: 'develop', commit_mode: 'single', include_description: false, auto_continue: false },
      { child_task_id: 'child-b', project_id: 'repo-b', scenario: 'push', target_branch: 'develop', commit_mode: 'split', include_description: false, auto_continue: true },
    ])

    await flush(8)
    const chain = view.root.querySelector('[data-multitask-finish]')
    assert.ok(chain, 'chain progress is shown')
    assert.equal(chain.querySelector('[data-chain-progress]').textContent.trim(), '1 → 2')
    const items = [...chain.querySelectorAll('[data-chain-item]')]
    assert.deepEqual(items.map(item => [item.getAttribute('data-chain-item'), item.getAttribute('data-chain-status')]), [['child-a', 'complete'], ['child-b', 'waiting']])
    const pause = chain.querySelector('[data-chain-pause]')
    assert.ok(pause)
    assert.match(pause.textContent, /приостановлено/)
    assert.match(pause.textContent, /Клиент/)
    assert.match(pause.textContent, /Хук репозитория завершился ошибкой/)
    const warnings = chain.querySelector('[data-finish-warnings]')
    assert.ok(warnings)
    assert.match(warnings.textContent, /Не удалось обновить описание MR/)
    assert.match(warnings.textContent, /timeout/)
    const confirmation = view.root.querySelector('[aria-label="Заголовок коммита"]')
    assert.ok(confirmation, 'standard confirmation UI is embedded for the active repository')
    assert.equal(confirmation.value, 'Change B')
    assert.match(view.root.textContent, /Ждёт подтверждения/)

    await dispatch(buttonWith('Продолжить завершение', pause), 'click')
    const continuation = ctx.calls.find(call => call.method === 'continue')
    assert.ok(continuation, 'continue endpoint requested')
    assert.deepEqual(continuation.input.params, { groupId: 'group', taskId: 'parent', runId: 'run-1' })
    await flush()
    assert.equal(view.root.querySelector('[data-chain-pause]'), null, 'running chain no longer shows the pause block')
  } finally {
    view.unmount()
    document.body.innerHTML = ''
  }
})

test('multitask FinishPanel keeps push/full for clean branches with local commits and offers per-repo standard finish', async () => {
  const ctx = setupFinishPanel({
    changes: { 'repo-a': [], 'repo-b': [] },
    repositories: {
      'repo-a': { branch: 'feature/a', head: 'base-a', upstream: null, ahead: 0, behind: 0, busyReason: '', operation: null, detached: false },
      'repo-b': { branch: 'feature/b', head: 'commit-b', upstream: null, ahead: 0, behind: 0, busyReason: '', operation: null, detached: false },
    },
    tasks: {
      'child-a': { base_commit: 'base-a' },
      'child-b': { base_commit: 'base-b' },
    },
    git: {
      repository: { branch: 'feature/a', head: 'base-a', upstream: null, ahead: 0, behind: 0, busyReason: '', operation: null, detached: false },
      settings: {
        finish_scenario: 'full', include_description: false, base_branch: 'main', branch_prefixes: [],
        mr_reviewers: [], mr_assignees: [], mr_squash: false, mr_remove_branch: false,
        git_agent_id: '', git_agent_model: '', git_agent_effort: '', auto_review: false,
        workspace_copy_files: [], workspace_link_dirs: [], workspace_setup_command: '', workspace_ports: [],
        forbidden_patterns: [], commit_pattern: '', mr_description_prompt: '',
        agent: { agentId: 'agent', model: '', effort: '' },
      },
      branches: [{ name: 'main', remote: true }, { name: 'feature/a', remote: false }],
      coauthors: [],
    },
  })
  const repoA = makeRepo(projectA, 'child-a', { id: 'wa', project_id: 'repo-a', task_id: 'child-a', branch: 'feature/a', status: 'ready' }, { stage_order: 0, position: 0, approved: true, status: 'approved' })
  const repoB = makeRepo(projectB, 'child-b', { id: 'wb', project_id: 'repo-b', task_id: 'child-b', branch: 'feature/b', status: 'ready' }, { stage_order: 1, position: 0, approved: true, status: 'approved' })
  repoA.child_task.base_commit = 'base-a'
  repoB.child_task.base_commit = 'base-b'
  const multitask = {
    groupId: 'group', parentTaskId: 'parent', repos: [repoB, repoA], projects: [projectA, projectB], repo: repoA,
  }
  const view = mount(ctx.FinishPanel, {
    projectId: 'repo-a', workspaceId: 'wa', branch: 'feature/a', task: { id: 'child-a', key: 'CHILD-A' }, multitask,
  })
  try {
    await flush(12)
    const rowA = view.root.querySelector('[data-finish-repo="child-a"]')
    const rowB = view.root.querySelector('[data-finish-repo="child-b"]')
    assert.match(rowA.querySelector('[data-field="scenario"] button').textContent, /Пропустить/, 'clean branch without local commits may default to skip')
    assert.match(rowB.querySelector('[data-field="scenario"] button').textContent, /Коммиты и push/, 'clean branch with local commits must not default to skip')

    const repoForm = view.root.querySelector('[data-repo-finish-form="child-a"]')
    assert.ok(repoForm, 'selected repository has the standard single-work finish form')
    assert.match(repoForm.textContent, /Завершение репозитория/)
    const submit = buttonWith('Начать завершение репозитория', repoForm)
    assert.equal(submit.disabled, false, 'per-repo finish is enabled for an open selected repository')
    await dispatch(repoForm, 'submit')
    const started = ctx.calls.filter(call => call.method === 'storeStart').at(-1)
    assert.ok(started, 'standard finish started for the selected child repository')
    assert.equal(started.input.task_id, 'child-a')
  } finally {
    view.unmount()
    document.body.innerHTML = ''
  }
})
