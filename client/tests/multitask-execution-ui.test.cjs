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
window.HTMLElement.prototype.scrollIntoView = function () {}
window.HTMLElement.prototype.getBoundingClientRect = () => ({ left: 0, right: 300, top: 10, bottom: 30, width: 300, height: 20 })

const { createApp, h, ref, nextTick } = require('vue')
const { webcrypto } = require('node:crypto')
const { loader: createLoader } = require('./client-test-loader.cjs')
const loader = (mocks, globals = {}) => createLoader(mocks, { crypto: webcrypto, ...globals })
const clone = value => JSON.parse(JSON.stringify(value))
const flush = async (rounds = 5) => {
  for (let i = 0; i < rounds; i++) {
    await new Promise(resolve => setTimeout(resolve, 0))
    await nextTick()
  }
}
const dispatch = async (element, type, init = {}) => {
  element.dispatchEvent(new window.Event(type, { bubbles: true, ...init }))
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
const mount = (Component, props, provide) => {
  const root = document.createElement('div')
  document.body.appendChild(root)
  const app = createApp({ render: () => h(Component, props) })
  provide?.(app)
  app.mount(root)
  return { root, unmount() { app.unmount(); root.remove() } }
}

const group = { id: 'group', name: 'Group', kind: 'group', key: null }
const repoA = { id: 'repo-a', name: 'Repo A', key: 'repo-a', kind: 'project', group_id: 'group', git_settings: { base_branch: 'main' } }
const repoB = { id: 'repo-b', name: 'Repo B', key: 'repo-b', kind: 'project', group_id: 'group', git_settings: { base_branch: 'develop' } }
const repoC = { id: 'repo-c', name: 'Repo C', key: 'repo-c', kind: 'project', group_id: 'group', git_settings: { base_branch: 'main' } }
const plan = {
  id: 'plan', content: '', task_id: 'task', version: 1, author: 'developer', created_at: '', updated_at: '', session_id: null,
  steps: [
    { id: 'p1', index: 0, text: 'A first', done: false, repoKey: 'repo-a', parallelGroup: 'pair' },
    { id: 'p2', index: 1, text: 'B first', done: false, repoKey: 'repo-b', parallelGroup: 'pair' },
    { id: 'p3', index: 2, text: 'A second', done: false, repoKey: 'repo-a' },
    { id: 'p4', index: 3, text: 'B second', done: false, repoKey: 'repo-b' },
  ],
}

function setupStepPicker() {
  const calls = []
  const queueValue = { taskId: 'task', projectId: 'group', status: 'idle', stages: [], stageIndex: 0, pauseRequested: false, updatedAt: '' }
  let storedQueue = clone(queueValue)
  const tasksEndpoints = {
    getQueue: async () => clone(storedQueue),
    saveQueue: async ({ params, body }) => {
      calls.push({ method: 'saveQueue', params, body: clone(body) })
      storedQueue = { ...storedQueue, ...clone(body), stages: clone(body.stages) }
      return clone(storedQueue)
    },
    deviations: async () => [],
    patchProjectsByProjectIdTasksByTaskIdPlansByPlanIdStepByStepIndex: async () => plan,
  }
  const app = {
    currentProject: group,
    toast() {},
    confirm: async () => true,
  }
  const agentsStore = { agents: [{ id: 'agent-1', name: 'Executor' }] }
  const chatStore = { agentOptions: { 'agent-1': {} }, fetchAgentOptions: async () => {} }
  const load = loader({
    '../api': { tasksEndpoints, workApi: {}, workspacesApi: { list: async () => [] } },
    '@core/stores/app': { useAppStore: () => app },
    '@features/agents': { useAgentsStore: () => agentsStore },
    '@features/agent-chat': { useChatStore: () => chatStore, modelAndEffort: () => ({ models: [], efforts: [] }) },
    'vue-router': { useRouter: () => ({ push() {} }) },
    '@features/projects': { projectsEndpoints: { gitSettings: async () => ({ values: {} }) } },
    '@features/code': { gitApi: {}, codeApi: {} },
  })
  const queueModule = load('client/src/features/tasks/composables/useTaskQueue.ts')
  const queue = queueModule.useTaskQueue(ref('group'), ref('task'))
  queue.queue.value = clone(queueValue)
  const StepPicker = load('client/src/features/tasks/components/StepPicker.vue').default
  return { load, queue, calls, StepPicker, TaskQueueKey: queueModule.TaskQueueKey }
}

test('StepPicker groups plan steps by @repo and adds multitask sessions with projectId', async () => {
  const ctx = setupStepPicker()
  const view = mount(ctx.StepPicker, {
    plan, projectId: 'group', taskId: 'task', taskDone: false, defaultAgentId: 'agent-1', multitask: true, repos: [repoA, repoB],
  }, app => app.provide(ctx.TaskQueueKey, ctx.queue))
  try {
    await flush()
    const groups = [...view.root.querySelectorAll('[data-repo-group]')]
    assert.equal(groups.length, 2)
    assert.match(groups[0].textContent, /@repo:repo-a/)
    assert.match(groups[0].textContent, /Repo A/)
    assert.match(groups[1].textContent, /@repo:repo-b/)
    assert.match(groups[1].textContent, /Repo B/)
    const rowTexts = [...view.root.querySelectorAll('[role=checkbox] .step-text')].map(item => item.textContent)
    assert.deepEqual(rowTexts, ['A first', 'A second', 'B first', 'B second'], 'steps are grouped by repository')

    await dispatch(buttonWith('Разложить весь план', view.root), 'click')
    const saved = ctx.calls.filter(call => call.method === 'saveQueue').at(-1)
    assert.ok(saved, 'queue was saved')
    const stages = saved.body.stages
    assert.equal(stages.length, 3)
    assert.deepEqual(stages[0].sessions.map(session => ({ projectId: session.projectId, points: session.points })), [
      { projectId: 'repo-a', points: ['p1'] },
      { projectId: 'repo-b', points: ['p2'] },
    ], '@parallel groups parallel sessions of different repositories into one stage')
    assert.deepEqual(stages[1].sessions.map(session => ({ projectId: session.projectId, points: session.points })), [{ projectId: 'repo-a', points: ['p3'] }])
    assert.deepEqual(stages[2].sessions.map(session => ({ projectId: session.projectId, points: session.points })), [{ projectId: 'repo-b', points: ['p4'] }])
  } finally { view.unmount(); document.body.innerHTML = '' }

  const manual = setupStepPicker()
  const manualView = mount(manual.StepPicker, {
    plan, projectId: 'group', taskId: 'task', taskDone: false, defaultAgentId: 'agent-1', multitask: true, repos: [repoA, repoB],
  }, app => app.provide(manual.TaskQueueKey, manual.queue))
  try {
    await flush()
    const rows = [...manualView.root.querySelectorAll('[role=checkbox]')]
    for (const text of ['A first', 'B first', 'A second']) {
      const row = rows.find(item => item.textContent.includes(text))
      assert.ok(row, 'step ' + text)
      await dispatch(row, 'click')
    }
    await dispatch(buttonWith('Добавить 3', manualView.root), 'click')
    const saved = manual.calls.filter(call => call.method === 'saveQueue').at(-1)
    assert.ok(saved, 'queue was saved')
    assert.equal(saved.body.stages.length, 1)
    assert.deepEqual(saved.body.stages[0].sessions.map(session => ({ projectId: session.projectId, points: session.points })), [
      { projectId: 'repo-a', points: ['p1', 'p3'] },
      { projectId: 'repo-b', points: ['p2'] },
    ], 'manual add splits mixed repository selection into separate sessions')
  } finally { manualView.unmount(); document.body.innerHTML = '' }
})

function setupBranch() {
  const gitCalls = []
  const workspacesByProject = { 'repo-a': [], 'repo-b': [] }
  const branchesByProject = {
    'repo-a': [
      { name: 'main', remote: false },
      { name: 'feature/existing-a', remote: false },
    ],
    'repo-b': [
      { name: 'develop', remote: false },
      { name: 'origin/develop', remote: true },
      { name: 'origin/main', remote: true },
    ],
  }
  const settingsByProject = {
    'repo-a': { branch_prefixes: [], base_branch: 'main' },
    'repo-b': { branch_prefixes: [], base_branch: 'develop' },
  }
  const gitApi = {
    branches: async id => { gitCalls.push(['branches', id]); return clone(branchesByProject[id] ?? []) },
    refreshBranches: async id => clone(branchesByProject[id] ?? []),
    settings: async id => clone(settingsByProject[id] ?? { branch_prefixes: [], base_branch: 'main' }),
    repository: async () => ({ branch: 'main' }),
  }
  const codeApi = { changes: async () => [] }
  const workspacesApi = { list: async id => clone(workspacesByProject[id] ?? []) }
  const workStore = {
    entries: [{
      task: { id: 'other', project_id: 'repo-a', key: 'OTHER-1', title: 'Занятая работа', closed_at: null },
      workspace: { id: 'w-other', branch: 'feature/multitask', status: 'ready' },
    }],
  }
  const app = { toast() {}, confirm: async () => true, currentProject: group }
  const load = loader({
    '../api': { workspacesApi, workApi: {}, tasksEndpoints: { getQueue: async () => null, saveQueue: async () => null, deviations: async () => [] } },
    '../stores/work': { useWorkStore: () => workStore },
    '@features/code': { gitApi, codeApi },
    '@core/stores/app': { useAppStore: () => app },
    '@features/projects': { projectsEndpoints: { gitSettings: async () => ({ values: {} }) } },
    'vue-router': { useRouter: () => ({ push() {} }) },
  })
  const queueModule = load('client/src/features/tasks/composables/useTaskQueue.ts')
  const ExecutionBranch = load('client/src/features/tasks/components/ExecutionBranch.vue').default
  return { load, ExecutionBranch, TaskQueueKey: queueModule.TaskQueueKey, gitCalls }
}

test('ExecutionBranch shows queued repositories with per-repo prefills, taken warnings and explicit overrides', async () => {
  const ctx = setupBranch()
  const emitted = []
  const stages = ref([
    { id: 'stage-1', pauseAfter: false, sessions: [
      { id: 'sess-a', projectId: 'repo-a' },
      { id: 'sess-b', projectId: 'repo-b' },
    ] },
  ])
  const task = { id: 'task', project_id: 'group', key: 'TASK-1', title: 'Multitask', kind: 'task', status: 'open', closed_at: null, branch_name: null }
  const root = document.createElement('div')
  document.body.appendChild(root)
  const app = createApp({ render: () => h(ctx.ExecutionBranch, {
    task, modelValue: { place: 'new', branch_name: '', base_branch: '', branch: '' }, configurable: false, multitask: true,
    repos: [repoA, repoB, repoC], 'onUpdate:repoBranches': value => emitted.push(clone(value)),
  }) })
  app.provide(ctx.TaskQueueKey, { stages })
  app.mount(root)
  try {
    await flush()
    const rows = [...root.querySelectorAll('[data-repo-branch]')]
    assert.deepEqual(rows.map(row => row.getAttribute('data-repo-branch')), ['repo-a', 'repo-b'], 'only repositories present in the queue are listed')
    assert.match(rows[0].textContent, /@repo-a/)
    assert.match(rows[0].textContent, /Repo A/)
    assert.match(rows[1].textContent, /@repo-b/)
    assert.doesNotMatch(root.textContent, /Repo C/)
    assert.deepEqual(emitted.at(-1), [
      { project_id: 'repo-a', place: 'new', branch_name: 'feature/multitask', base_branch: 'main' },
      { project_id: 'repo-b', place: 'new', branch_name: 'feature/multitask', base_branch: 'develop' },
    ])
    const busy = rows[0].querySelector('[data-branch-taken]')
    assert.ok(busy)
    assert.match(busy.textContent, /feature\/multitask уже занята: Занятая работа/)
    assert.equal(rows[1].querySelector('[data-branch-taken]'), null, 'taken is checked per repository')

    // Repo A switches to an existing branch.
    await dispatch(rows[0].querySelector('button[aria-haspopup="dialog"]'), 'click')
    await dispatch(buttonWith('Использовать существующую'), 'click')
    const existing = document.querySelector('input[aria-label="Существующая ветка"]')
    assert.ok(existing, 'existing branch combobox')
    await dispatch(existing, 'focus')
    const existingOption = [...document.querySelectorAll('[role="option"]')].find(item => item.textContent.includes('feature/existing-a'))
    assert.ok(existingOption)
    await dispatch(existingOption, 'click')
    await dispatch(rows[0].querySelector('button[aria-haspopup="dialog"]'), 'click')
    await flush()
    let choices = emitted.at(-1)
    assert.deepEqual(choices[0], { project_id: 'repo-a', place: 'existing', branch: 'feature/existing-a' })
    assert.equal(choices[1].place, 'new')

    // Repo B overrides its new branch name and base branch.
    await dispatch(rows[1].querySelector('button[aria-haspopup="dialog"]'), 'click')
    const branchName = document.querySelector('input[aria-label="Имя новой ветки"]')
    assert.ok(branchName, 'new branch name input')
    branchName.value = 'feature/custom-b'
    await dispatch(branchName, 'input')
    const base = document.querySelector('input[aria-label="Базовая ветка"]')
    assert.ok(base, 'base branch combobox')
    await dispatch(base, 'focus')
    const baseOption = [...document.querySelectorAll('[role="option"]')].find(item => item.textContent === 'origin/main')
    assert.ok(baseOption, 'remote base branch option')
    await dispatch(baseOption, 'click')
    choices = emitted.at(-1)
    assert.deepEqual(choices, [
      { project_id: 'repo-a', place: 'existing', branch: 'feature/existing-a' },
      { project_id: 'repo-b', place: 'new', branch_name: 'feature/custom-b', base_branch: 'main' },
    ])
    await dispatch(document, 'keydown', { key: 'Escape' })
  } finally {
    app.unmount()
    root.remove()
    document.body.innerHTML = ''
  }
})

function setupQueue() {
  const calls = []
  const deviation = {
    id: 'dev-1', taskId: 'task', projectId: 'repo-b', stepIds: ['p2'], planVersion: 1, source: 'executor',
    summary: 'Отклонение B', reason: 'Причина B', status: 'open', createdAt: '2026-12-22T00:00:00.000Z', updatedAt: '2026-12-22T00:00:00.000Z',
  }
  const initialQueue = {
    taskId: 'task', projectId: 'group', status: 'idle', stageIndex: 0, pauseRequested: false, updatedAt: '',
    stages: [
      { id: 'stage-1', pauseAfter: false, sessions: [
        { id: 'sess-a', kind: 'steps', projectId: 'repo-a', points: ['p1'], agentId: 'agent', queueMode: 'execute', permissionPolicy: 'ask', status: 'queued' },
        { id: 'sess-b', kind: 'steps', projectId: 'repo-b', points: ['p2'], agentId: 'agent', queueMode: 'execute', permissionPolicy: 'ask', status: 'queued' },
      ] },
      { id: 'stage-2', pauseAfter: false, sessions: [
        { id: 'sess-c', kind: 'steps', projectId: 'repo-c', points: ['p3'], agentId: 'agent', queueMode: 'execute', permissionPolicy: 'ask', status: 'queued' },
      ] },
    ],
  }
  let storedQueue = clone(initialQueue)
  const tasksEndpoints = {
    getQueue: async () => clone(storedQueue),
    saveQueue: async ({ params, body }) => { calls.push({ method: 'saveQueue', params, body: clone(body) }); storedQueue = { ...storedQueue, ...clone(body) }; return clone(storedQueue) },
    deviations: async () => [clone(deviation)],
    resume: async ({ params }) => { calls.push({ method: 'resume', params }); storedQueue = { ...storedQueue, status: 'running', reason: undefined }; return clone(storedQueue) },
    skip: async ({ params }) => { calls.push({ method: 'skip', params }); return clone(storedQueue) },
  }
  const app = {
    currentProject: { id: 'group', kind: 'group', default_agent_id: 'agent' },
    currentTask: { id: 'task', key: 'TASK-1' },
    toast() {},
    confirm: async () => true,
  }
  const chatStore = { sessions: [], agentOptions: {}, fetchAgentOptions: async id => { chatStore.agentOptions[id] = { models: [], efforts: [] } } }
  const load = loader({
    '../api': { tasksEndpoints, workApi: {}, workspacesApi: { list: async () => [] } },
    '@core/stores/app': { useAppStore: () => app },
    '@features/agent-chat': { useChatStore: () => chatStore, modelAndEffort: () => ({ models: [], efforts: [] }) },
    '@features/code': { AutoFixConfigForm: { render: () => null } },
    '@features/projects': { projectsEndpoints: { gitSettings: async () => ({ values: {} }) } },
    '@features/branch-review': { branchReviewEndpoints: { getProjectsByProjectIdBranchReviewSkills: async () => [] } },
    'vue-router': { useRouter: () => ({ push() {} }) },
  })
  const queueModule = load('client/src/features/tasks/composables/useTaskQueue.ts')
  const queue = queueModule.useTaskQueue(ref('group'), ref('task'))
  queue.queue.value = clone(initialQueue)
  queue.deviations.value = [clone(deviation)]
  const ExecutionQueue = load('client/src/features/tasks/components/ExecutionQueue.vue').default
  return { load, queue, calls, initialQueue, ExecutionQueue, TaskQueueKey: queueModule.TaskQueueKey }
}

test('ExecutionQueue renders repo badges, parallel repo stages, deviations repo badges and hook failure actions', async () => {
  const ctx = setupQueue()
  const view = mount(ctx.ExecutionQueue, {
    agents: [{ id: 'agent', name: 'Agent' }],
    steps: [
      { id: 'p1', index: 0, text: 'A', done: false, repoKey: 'repo-a' },
      { id: 'p2', index: 1, text: 'B', done: false, repoKey: 'repo-b' },
      { id: 'p3', index: 2, text: 'C', done: false, repoKey: 'repo-c' },
    ],
    selectedId: null, taskDone: false, planVersion: 1, orchestratorDefaults: { enabled: false }, orchestratorEnabled: false,
    multitask: true, repos: [repoA, repoB, repoC],
  }, app => app.provide(ctx.TaskQueueKey, ctx.queue))
  try {
    await flush()
    const sessions = [...view.root.querySelectorAll('.session')]
    assert.equal(sessions.length, 3)
    const badges = sessions.map(session => session.querySelector('[data-session-repo]'))
    assert.ok(badges.every(Boolean))
    assert.match(badges[0].textContent, /Repo A/)
    assert.match(badges[0].textContent, /@repo-a/)
    assert.match(badges[1].textContent, /Repo B/)
    assert.match(badges[2].textContent, /Repo C/)

    const stages = [...view.root.querySelectorAll('.stage')]
    assert.ok(stages[0].classList.contains('multi-repo'))
    assert.equal(stages[1].classList.contains('multi-repo'), false)
    const stageRepos = [...stages[0].querySelectorAll('[data-stage-repos] [class*="app-badge"]')].map(item => item.textContent.trim())
    assert.deepEqual(stageRepos, ['Repo A', 'Repo B'])
    assert.ok(sessions[0].classList.contains('parallel-repo'))
    assert.ok(sessions[1].classList.contains('parallel-repo'))
    assert.equal(sessions[2].classList.contains('parallel-repo'), false)

    const devRepo = view.root.querySelector('[data-deviation-project="repo-b"]')
    assert.ok(devRepo)
    assert.match(devRepo.textContent, /Repo B/)
    assert.match(view.root.querySelector('[data-deviation-id="dev-1"]').textContent, /Отклонение B/)

    ctx.queue.queue.value = {
      ...clone(ctx.initialQueue),
      status: 'paused',
      reason: 'before_start hook failed: exit code 7\nhook-failure-output',
      stages: [
        {
          ...clone(ctx.initialQueue.stages[0]),
          sessions: ctx.initialQueue.stages[0].sessions.map(session => ({
            ...clone(session), status: 'waiting_for_developer', reason: 'before_start hook failed: exit code 7\nhook-failure-output',
          })),
        },
        clone(ctx.initialQueue.stages[1]),
      ],
    }
    await flush()
    const before = view.root.querySelector('[data-hook-failure="before_start"]')
    assert.ok(before, 'before_start hook failure banner')
    assert.match(before.textContent, /before_start/)
    assert.match(before.textContent, /exit code 7/)
    assert.match(before.textContent, /hook-failure-output/)
    assert.ok(exactButton('Повторить', before))
    assert.ok(exactButton('Пропустить', before))

    await dispatch(exactButton('Повторить', before), 'click')
    assert.ok(ctx.calls.some(call => call.method === 'resume'), 'retry resumes the paused queue')

    ctx.queue.queue.value = {
      ...clone(ctx.initialQueue),
      status: 'paused',
      reason: 'after_complete hook failed: exit code 9\nafter-hook-output',
      stages: [
        {
          ...clone(ctx.initialQueue.stages[0]),
          sessions: ctx.initialQueue.stages[0].sessions.map(session => ({ ...clone(session), status: 'complete' })),
        },
      ],
    }
    await flush()
    const after = view.root.querySelector('[data-hook-failure="after_complete"]')
    assert.ok(after, 'after_complete hook failure banner')
    assert.match(after.textContent, /after_complete/)
    assert.match(after.textContent, /exit code 9/)
    assert.match(after.textContent, /after-hook-output/)
    await dispatch(exactButton('Пропустить', after), 'click')
    const skipped = ctx.calls.find(call => call.method === 'skip')
    assert.ok(skipped, 'skip calls the session skip endpoint')
    assert.equal(skipped.params.sessionId, 'sess-a')
  } finally { view.unmount(); document.body.innerHTML = '' }
})

function setupTaskView() {
  const calls = []
  const agents = [{ id: 'agent-1', name: 'Executor' }]
  const task = {
    id: 'task', project_id: 'group', key: 'TASK-1', title: 'Multitask', kind: 'task', status: 'open',
    closed_at: null, auto_review: false, branch_name: null, base_branch: null, external_key: null, created_at: '',
  }
  const planObj = {
    id: 'plan', task_id: 'task', version: 1, author: 'developer', session_id: null, created_at: '', updated_at: '',
    content: '# Plan\n- [ ] (p1) A @repo:repo-a\n- [ ] (p2) B @repo:repo-b',
    steps: [
      { id: 'p1', index: 0, text: 'A', done: false, repoKey: 'repo-a' },
      { id: 'p2', index: 1, text: 'B', done: false, repoKey: 'repo-b' },
    ],
  }
  const initialQueue = {
    taskId: 'task', projectId: 'group', status: 'idle', stageIndex: 0, pauseRequested: false, updatedAt: '',
    stages: [{
      id: 'stage-1', pauseAfter: false, sessions: [
        { id: 'sess-a', kind: 'steps', projectId: 'repo-a', points: ['p1'], agentId: 'agent-1', queueMode: 'execute', permissionPolicy: 'ask', status: 'queued' },
        { id: 'sess-b', kind: 'steps', projectId: 'repo-b', points: ['p2'], agentId: 'agent-1', queueMode: 'execute', permissionPolicy: 'ask', status: 'queued' },
      ],
    }],
  }
  let storedQueue = clone(initialQueue)
  const tasksEndpoints = {
    getQueue: async () => clone(storedQueue),
    saveQueue: async ({ body }) => { storedQueue = { ...storedQueue, ...clone(body) }; return clone(storedQueue) },
    start: async ({ params, body }) => {
      calls.push({ method: 'start', params, body: clone(body) })
      storedQueue = { ...storedQueue, status: 'running' }
      return clone(storedQueue)
    },
    deviations: async () => [],
    getProjectsByProjectIdTasksByTaskId: async () => clone(task),
    getProjectsByProjectIdTasksByTaskIdPlansLatest: async () => clone(planObj),
    getProjectsByProjectIdTasksByTaskIdAnalysis: async () => [],
    patchProjectsByProjectIdTasksByTaskId: async () => clone(task),
    patchProjectsByProjectIdTasksByTaskIdPlansByPlanIdStepByStepIndex: async () => clone(planObj),
  }
  const branchesByProject = {
    'repo-a': [{ name: 'main', remote: false }, { name: 'feature/existing-a', remote: false }],
    'repo-b': [{ name: 'develop', remote: false }, { name: 'origin/develop', remote: true }, { name: 'origin/main', remote: true }],
  }
  const settingsByProject = {
    'repo-a': { branch_prefixes: [], base_branch: 'main' },
    'repo-b': { branch_prefixes: [], base_branch: 'develop' },
  }
  const gitApi = {
    branches: async id => clone(branchesByProject[id] ?? []),
    refreshBranches: async id => clone(branchesByProject[id] ?? []),
    settings: async id => clone(settingsByProject[id] ?? { branch_prefixes: [], base_branch: 'main' }),
    repository: async () => ({ branch: 'main' }),
  }
  const app = {
    currentProject: clone(group), currentTask: null,
    toast(message) { calls.push({ method: 'toast', message }) },
    confirm: async () => true,
  }
  const projectsStore = {
    members: id => id === 'group' ? [repoA, repoB, repoC] : [],
    byId: id => [repoA, repoB, repoC].find(repo => repo.id === id) ?? null,
    agentFor: () => 'agent-1',
  }
  const workStore = { entries: [], load: async () => {} }
  const agentsStore = { agents, load: async () => {} }
  const chatStore = { sessions: [], agentOptions: { 'agent-1': {} }, fetchAgentOptions: async () => {}, put() {} }
  const route = { params: { id: 'task' }, query: { tab: 'exec' } }
  const router = { push: async () => {}, replace: async () => {} }
  const stub = () => ({ __esModule: true, default: { render: () => null } })
  const emptyLaunch = () => ({ error: ref(''), launching: ref(false), launch: async () => undefined })
  const load = loader({
    '../api': {
      tasksEndpoints,
      workApi: { review: async () => ({}) },
      workspacesApi: { list: async () => [], recreate: async () => ({}) },
      preparationApi: { stages: async () => [], material: async () => null },
    },
    '../components/AnalysisPanel.vue': stub(),
    '../components/PlanPanel.vue': stub(),
    '../components/MaterialPanel.vue': stub(),
    '../components/TaskGit.vue': stub(),
    '../components/WorkChat.vue': stub(),
    '../components/WorkCheck.vue': stub(),
    '../components/WorkStages.vue': stub(),
    '../components/StepDetailPanel.vue': stub(),
    '../composables/useAgentChatLaunch': { useAgentChatLaunch: emptyLaunch },
    '../composables/useWorkActions': {
      useWorkActions: () => ({
        close: async () => undefined, reopen: async () => undefined, addPlan: async () => undefined,
        cancel: async () => undefined, remove: async () => false, errandFrom: async () => undefined,
        attempt: async () => undefined, guarded: async () => undefined,
      }),
      isClosing: () => false, isRemoving: () => false,
    },
    '../composables/analysisNavigation': { AnalysisNavigationKey: Symbol('analysis-navigation') },
    '../utils/document-target': { resolveDocumentTarget: () => null },
    '../utils/preparation-drafts': { planDraftKey: (...parts) => parts.join(':'), preparationStagesWithDrafts: () => [] },
    '../stores/taskSession': { useTaskSessionStore: () => ({ load: () => undefined, save() {}, clear() {} }) },
    '../stores/work': { useWorkStore: () => workStore },
    '@core/composables/useDraft': {
      useDocumentDraft: () => ({ active: ref(false), text: ref(''), stale: ref(false), start() {}, reload() {}, cancel() {} }),
    },
    '@core/stores/drafts': { useDraftsStore: () => ({ drafts: [] }) },
    '@core/stores/app': { useAppStore: () => app },
    '@core/api/events': { onServerEvent: () => () => {} },
    '@core/platform': { platform: { requestNotifications() {} } },
    '@features/agents': { useAgentsStore: () => agentsStore },
    '@features/projects': {
      projectsEndpoints: { gitSettings: async () => ({ values: {} }) },
      useProjectsStore: () => projectsStore,
      useReviewAgentChoice: () => ({ choice: ref(null), loaded: ref(true) }),
    },
    '@features/agent-chat': {
      agentChatEndpoints: { postAgentSessionsByIdByAction: async () => ({}) },
      useChatStore: () => chatStore,
      useComposerReveal: () => {},
      ChatView: { render: () => null },
      modelAndEffort: () => ({ models: [], efforts: [] }),
    },
    '@features/code': { CodeTab: { render: () => null }, gitApi, codeApi: { changes: async () => [] } },
    '@shared/markdown': { DocumentLinksKey: Symbol('document-links') },
    'vue-router': { useRoute: () => route, useRouter: () => router },
  })
  const TaskView = load('client/src/features/tasks/views/TaskView.vue').default
  return { TaskView, calls }
}

test('TaskView multitask execution passes overridden repo_branches on start and shows involved repos in header', async () => {
  const ctx = setupTaskView()
  const root = document.createElement('div')
  document.body.appendChild(root)
  const app = createApp({ render: () => h(ctx.TaskView) })
  app.mount(root)
  try {
    await flush(8)
    assert.equal(root.querySelectorAll('[data-repo-branch]').length, 2)
    const headerRepos = root.querySelector('[data-work-repos]')
    assert.ok(headerRepos, 'header shows involved repositories')
    assert.match(headerRepos.textContent, /Repo A/)
    assert.match(headerRepos.textContent, /Repo B/)
    assert.doesNotMatch(headerRepos.textContent, /Repo C/)

    const rowA = root.querySelector('[data-repo-branch="repo-a"]')
    const rowB = root.querySelector('[data-repo-branch="repo-b"]')
    assert.ok(rowA && rowB)

    await dispatch(rowA.querySelector('button[aria-haspopup="dialog"]'), 'click')
    await dispatch(buttonWith('Использовать существующую'), 'click')
    const existing = document.querySelector('input[aria-label="Существующая ветка"]')
    assert.ok(existing)
    await dispatch(existing, 'focus')
    const existingOption = [...document.querySelectorAll('[role="option"]')].find(item => item.textContent.includes('feature/existing-a'))
    assert.ok(existingOption)
    await dispatch(existingOption, 'click')
    await dispatch(rowA.querySelector('button[aria-haspopup="dialog"]'), 'click')
    await flush()

    await dispatch(rowB.querySelector('button[aria-haspopup="dialog"]'), 'click')
    const branchName = document.querySelector('input[aria-label="Имя новой ветки"]')
    assert.ok(branchName)
    branchName.value = 'feature/custom-b'
    await dispatch(branchName, 'input')
    const base = document.querySelector('input[aria-label="Базовая ветка"]')
    assert.ok(base)
    await dispatch(base, 'focus')
    const baseOption = [...document.querySelectorAll('[role="option"]')].find(item => item.textContent === 'origin/main')
    assert.ok(baseOption)
    await dispatch(baseOption, 'click')
    await dispatch(document, 'keydown', { key: 'Escape' })
    await flush()

    await dispatch(buttonWith('Запустить', root), 'click')
    await flush(6)
    const started = ctx.calls.find(call => call.method === 'start')
    assert.ok(started, 'queue start was requested')
    assert.deepEqual(clone(started.params), { projectId: 'group', taskId: 'task' })
    assert.deepEqual(clone(started.body.repo_branches), [
      { project_id: 'repo-a', place: 'existing', branch: 'feature/existing-a' },
      { project_id: 'repo-b', place: 'new', branch_name: 'feature/custom-b', base_branch: 'main' },
    ])
    assert.equal(started.body.place, undefined, 'multitask start does not send a single-task place')
  } finally {
    app.unmount()
    root.remove()
    document.body.innerHTML = ''
  }
})
