const test = require('node:test')
const assert = require('node:assert/strict')
const { parseHTML } = require('linkedom')
const { window } = parseHTML('<html><body></body></html>')
for (const key of ['window', 'document', 'HTMLElement', 'HTMLInputElement', 'HTMLTextAreaElement', 'SVGElement', 'Element', 'Node', 'Document']) global[key] = window[key]
Object.defineProperty(window.HTMLElement.prototype, Symbol.toStringTag, { value: 'HTMLElement' })
global.getComputedStyle = window.getComputedStyle = () => ({ transitionDelay: '0s', transitionDuration: '0s', animationDelay: '0s', animationDuration: '0s' })
global.requestAnimationFrame = callback => setTimeout(callback, 0)
global.cancelAnimationFrame = clearTimeout
global.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} }
window.HTMLElement.prototype.getBoundingClientRect = () => ({ left: 0, right: 300, top: 10, bottom: 30, width: 300, height: 20 })
const { createApp, h, ref, nextTick } = require('vue')
const { createPinia, setActivePinia } = require('pinia')
const { loader } = require('./client-test-loader.cjs')

const flush = async (rounds = 4) => {
  for (let i = 0; i < rounds; i++) {
    await new Promise(resolve => setTimeout(resolve, 0))
    await nextTick()
  }
}
const clone = value => JSON.parse(JSON.stringify(value))
const button = (text, root = document) => {
  const found = [...root.querySelectorAll('button')].find(item => item.textContent.trim() === text)
  assert.ok(found, 'button: ' + text)
  return found
}

const check = (overrides = {}) => ({
  commandId: 'tests', label: 'npm test', exitCode: 0, passed: true, durationMs: 1200,
  summary: '120 passed', ...overrides,
})
const iteration = (number, overrides = {}) => ({
  id: 'it-' + number, number, kind: 'execute', directionId: 'd1', focus: 'Фокус ' + number,
  lens: 'bugs', strategy: 'stacking', baseSha: 'base', resultSha: null, altRef: null,
  sessionId: 'exec-' + number, status: 'accepted', fixAttempts: 0,
  summary: 'Резюме ' + number, tradeOffs: '', checks: [check()], sanityWarnings: [],
  decisionReason: '', createdAt: '2026-01-01T00:00:00.000Z', finishedAt: null,
  ...overrides,
})
const makeRun = (overrides = {}) => ({
  id: 'run-1', taskId: 'task-1', projectId: 'project-1', goal: 'Ускорить запросы',
  outputMode: 'code', constraints: '', extractedConstraints: '',
  checkCommands: [{ id: 'tests', label: 'npm test', command: 'npm test', kind: 'test', heavy: true, source: 'developer' }],
  baselineChecks: [{ ...check(), metrics: { speed: 10 } }],
  maxIterations: 5, maxFixAttempts: 3, maxNoProgress: 2, pauseAfterRecon: false,
  status: 'running', phase: 'executing', currentIteration: 1, noProgressCount: 0, pauseRequested: false,
  orchestratorSessionId: 'orch-1', baseCommit: 'base', activeCheckpointSha: null,
  finalSummary: null, stopReason: null, finalReviewSessionId: null, finalReviewSummary: null,
  directions: [{ id: 'd1', title: 'Валидация входов', scope: 'src/input.ts', status: 'pending', position: 0 }],
  iterations: [],
  findings: [],
  checkedAreas: [],
  createdAt: '2026-01-01T00:00:00.000Z', updatedAt: '2026-01-01T00:00:00.000Z',
  ...overrides,
})

function setup(overrides = {}) {
  setActivePinia(createPinia())
  const calls = []
  const eventHandlers = []
  let endpoints = {
    getRun: async ({ params }) => { calls.push({ method: 'getRun', params }); return clone(overrides.initialRun ?? makeRun()) },
    start: async ({ params }) => { calls.push({ method: 'start', params }); return clone(makeRun({ status: 'running', phase: 'reconnaissance', currentIteration: 0 })) },
    pause: async ({ params }) => { calls.push({ method: 'pause', params }); return clone(makeRun({ pauseRequested: true })) },
    resume: async ({ params }) => { calls.push({ method: 'resume', params }); return clone(makeRun({ status: 'running', phase: 'planning', currentIteration: 2 })) },
    stop: async ({ params, body }) => { calls.push({ method: 'stop', params, body }); return clone(makeRun({ status: 'finished', phase: 'done', stopReason: 'user_stop' })) },
    orchestratorChat: async ({ params }) => { calls.push({ method: 'orchestratorChat', params }); return { sessionId: 'orch-new' } },
    alternativeDiff: async ({ params }) => {
      calls.push({ method: 'alternativeDiff', params })
      return { files: [{ path: 'src/a.ts', additions: 2, deletions: 1, patch: '@@ -1,1 +1,2 @@\n-old\n+new\n+extra' }] }
    },
    switchAlternative: async () => null,
    createTaskFromFindings: async () => null,
    exportReport: async () => ({ markdown: '' }),
    ...overrides.endpoints,
  }
  const load = loader({
    '../api': { iterativeEndpoints: new Proxy({}, { get: (_target, key) => endpoints[key] }) },
    '../events': { onIterativeEvent: handler => { eventHandlers.push(handler); return () => {} } },
    '@core/api/events': { onServerEvent: () => () => {} },
    '@shared/code-viewer': {
      CodeView: { props: ['file', 'hunks', 'mode'], setup(props) { return () => h('div', { 'data-code-view': props.file.path }) } },
      parseUnifiedDiff: () => [],
    },
    '@shared/ui/AppModal.vue': {
      default: {
        props: ['modelValue', 'title'], emits: ['update:modelValue'],
        setup(props, { slots }) {
          return () => props.modelValue ? h('div', { 'data-test-modal': props.title }, [slots.default?.(), slots.actions?.()]) : null
        },
      },
    },
    '@features/agent-chat': {
      ChatView: { props: ['sessionId', 'workspaceId'], setup(props) { return () => h('div', { 'data-test-chat': props.sessionId, 'data-workspace': props.workspaceId ?? '' }) } },
    },
  })
  const storeModule = load('client/src/features/tasks/stores/iterative.ts')
  const Panel = load('client/src/features/tasks/components/IterativeExecutionPanel.vue').default
  return {
    load, calls, eventHandlers, endpoints: () => endpoints,
    setEndpoints: patch => { endpoints = { ...endpoints, ...patch } },
    store: () => storeModule.useIterativeStore(),
    mountPanel: (props = { task: { id: 'task-1', project_id: 'project-1' }, workspaceId: 'ws-1' }) => {
      const root = document.createElement('div')
      document.body.appendChild(root)
      const app = createApp({ render: () => h(Panel, props) })
      app.mount(root)
      return { root, unmount: () => { app.unmount(); root.remove() } }
    },
  }
}

test('IterativeExecutionPanel renders progress, phases, summary and dynamic iteration cards from iterative_updated', async () => {
  const ctx = setup()
  const store = ctx.store()
  store.applyRun(makeRun({
    currentIteration: 1, phase: 'executing',
    iterations: [iteration(1, { status: 'running', summary: 'Первая попытка' })],
  }))
  const view = ctx.mountPanel()
  try {
    await flush()
    assert.match(view.root.querySelector('[data-iterative-progress]').textContent, /Итерация 1 из 5/)
    assert.match(view.root.querySelector('[data-iterative-phase]').textContent, /Исполнитель/)
    assert.match(view.root.textContent, /Выполняется/)
    button('Пауза', view.root)
    button('Стоп', view.root)
    button('Оркестратор', view.root)
    assert.match(view.root.querySelector('[data-iteration-id="it-1"]').textContent, /В работе/)

    const updated = makeRun({
      currentIteration: 4, phase: 'repairing',
      directions: [
        { id: 'd1', title: 'Валидация входов', scope: 'src/input.ts', status: 'done', position: 0 },
        { id: 'd2', title: 'In-memory кэш', scope: 'src/cache.ts', status: 'dead_end', position: 1 },
        { id: 'd3', title: 'SQL-запросы', scope: 'src/db.ts', status: 'in_progress', position: 2 },
        { id: 'd4', title: 'Прочее', scope: 'src/other.ts', status: 'pending', position: 3 },
      ],
      iterations: [
        iteration(1, { status: 'accepted', summary: 'Исправлены два бага', decisionReason: 'Лучший результат', checks: [{ ...check(), metrics: { speed: 25 } }] }),
        iteration(2, { id: 'it-2', directionId: 'd2', status: 'alternative', altRef: 'refs/plangent/iterative/task-1/alt-2', effectSummary: '+15%', decisionReason: 'Упали тесты' }),
        iteration(3, { id: 'it-3', directionId: 'd2', status: 'reverted', decisionReason: 'Ремонт не помог' }),
        iteration(4, {
          id: 'it-4', directionId: 'd3', status: 'running', summary: 'Пробую индекс', checks: [],
          sanityWarnings: ['Тест отключён через .skip'], decisionReason: '',
        }),
      ],
      findings: [{ id: 'f1', title: 'Лишний запрос в БД', category: 'performance', severity: 'high', locations: [], description: '', recommendation: '', status: 'open', linkedTaskIds: [], createdAt: '2026-01-01T00:00:00.000Z' }],
    })
    ctx.eventHandlers[0]({ type: 'iterative_updated', taskId: 'task-1', projectId: 'project-1', run: updated })
    await flush()

    assert.match(view.root.querySelector('[data-iterative-progress]').textContent, /Итерация 4 из 5/)
    assert.match(view.root.querySelector('[data-iterative-phase]').textContent, /Ремонт/)
    assert.equal(view.root.querySelectorAll('[data-iteration-id]').length, 4)
    const card1 = view.root.querySelector('[data-iteration-id="it-1"]')
    const card2 = view.root.querySelector('[data-iteration-id="it-2"]')
    const card3 = view.root.querySelector('[data-iteration-id="it-3"]')
    const card4 = view.root.querySelector('[data-iteration-id="it-4"]')
    assert.match(card1.textContent, /Принято/)
    assert.match(card2.textContent, /Альтернатива/)
    assert.match(card3.textContent, /Откачено/)
    assert.match(card4.textContent, /В работе/)
    assert.match(card4.textContent, /Фокус 4/)
    assert.match(card4.textContent, /линза: bugs/)
    assert.match(card4.querySelector('[data-sanity-warnings]').textContent, /Тест отключён через .skip/)
    assert.match(card1.textContent, /Исправлены два бага/)
    assert.match(card1.querySelector('[data-check-command="tests"]').textContent, /npm test/)

    const directions = view.root.querySelectorAll('[data-direction-status]')
    assert.equal(directions.length, 4)
    assert.match(view.root.querySelector('[data-direction-status="done"]').textContent, /закрыто/)
    assert.match(view.root.querySelector('[data-direction-status="in_progress"]').textContent, /в работе/)
    assert.match(view.root.querySelector('[data-direction-status="pending"]').textContent, /в очереди/)
    assert.match(view.root.querySelector('[data-direction-status="dead_end"]').textContent, /тупик/)
    assert.match(view.root.querySelector('[data-metric-name="speed"]').textContent, /speed/)
    assert.match(view.root.querySelector('[data-metric-name="speed"]').textContent, /25/)
    assert.match(view.root.querySelector('[data-metric-name="speed"]').textContent, /база: 10/)
    assert.match(view.root.querySelector('[data-finding-id="f1"]').textContent, /Лишний запрос в БД/)
    assert.match(view.root.querySelector('[data-alternative-id="it-2"]').textContent, /\+\d+%|\+15%/)
    assert.equal(view.root.querySelectorAll('[data-decision-id]').length, 3)
    assert.match(view.root.querySelector('[data-decision-id="it-1"]').textContent, /Лучший результат/)
  } finally { view.unmount(); document.body.innerHTML = '' }
})

test('IterativeExecutionPanel switches Pause, Continue, Stop and Start controls by run status', async () => {
  const ctx = setup({ endpoints: { getRun: async () => makeRun({ status: 'idle', phase: 'reconnaissance', currentIteration: 0, pauseRequested: false }) } })
  const store = ctx.store()
  store.applyRun(makeRun({ status: 'running', phase: 'executing', currentIteration: 2, pauseRequested: false }))
  const view = ctx.mountPanel()
  try {
    await flush()
    button('Пауза', view.root).click()
    await flush()
    assert.deepEqual(clone(ctx.calls.find(call => call.method === 'pause')?.params), { projectId: 'project-1', taskId: 'task-1' })
    assert.match(view.root.textContent, /Пауза будет применена после завершения текущей итерации/)

    ctx.eventHandlers[0]({ type: 'iterative_updated', taskId: 'task-1', projectId: 'project-1', run: makeRun({ status: 'paused', phase: 'planning', currentIteration: 2 }) })
    await flush()
    assert.equal([...view.root.querySelectorAll('button')].some(item => item.textContent.trim() === 'Пауза'), false)
    button('Продолжить', view.root).click()
    await flush()
    assert.equal(ctx.calls.filter(call => call.method === 'resume').length, 1)

    ctx.eventHandlers[0]({ type: 'iterative_updated', taskId: 'task-1', projectId: 'project-1', run: makeRun({ status: 'running', phase: 'executing', currentIteration: 2 }) })
    await flush()
    button('Стоп', view.root).click()
    await flush()
    const stop = ctx.calls.find(call => call.method === 'stop')
    assert.deepEqual(clone(stop.params), { projectId: 'project-1', taskId: 'task-1' })
    assert.deepEqual(clone(stop.body), { finalize: true })

    ctx.eventHandlers[0]({ type: 'iterative_updated', taskId: 'task-1', projectId: 'project-1', run: makeRun({ status: 'idle', phase: 'reconnaissance', currentIteration: 0 }) })
    await flush()
    button('Запустить', view.root).click()
    await flush()
    assert.equal(ctx.calls.filter(call => call.method === 'start').length, 1)
  } finally { view.unmount(); document.body.innerHTML = '' }
})

test('IterativeExecutionPanel opens orchestrator and executor chats, shows diff and reacts to waiting_developer / paused_recon', async () => {
  const ctx = setup()
  const store = ctx.store()
  store.applyRun(makeRun({
    status: 'running', phase: 'executing',
    iterations: [
      iteration(1, { status: 'accepted', sessionId: 'exec-1' }),
      iteration(2, { id: 'it-2', status: 'alternative', altRef: 'refs/plangent/iterative/task-1/alt-2', sessionId: 'exec-2', effectSummary: '+10%' }),
    ],
  }))
  const view = ctx.mountPanel()
  try {
    await flush()
    assert.equal(view.root.querySelector('[data-test-chat]'), null)

    // Clicking the iteration card opens the executor chat.
    view.root.querySelector('[data-iteration-id="it-1"]').click()
    await flush()
    assert.equal(view.root.querySelector('[data-test-chat]').getAttribute('data-test-chat'), 'exec-1')
    assert.match(view.root.textContent, /Чат исполнителя #1/)
    button('← К итерациям', view.root).click()
    await flush()
    assert.equal(view.root.querySelector('[data-test-chat]'), null)

    // Orchestrator button opens the single orchestrator chat.
    button('Оркестратор', view.root).click()
    await flush()
    assert.equal(view.root.querySelector('[data-test-chat]').getAttribute('data-test-chat'), 'orch-1')
    button('← К итерациям', view.root).click()
    await flush()

    // Diff of a saved alternative is loaded by the store and rendered in the modal.
    const diffButton = [...view.root.querySelector('[data-iteration-id="it-2"]').querySelectorAll('button')].find(item => item.textContent.trim() === 'Diff')
    assert.ok(diffButton, 'diff button')
    diffButton.click()
    await flush()
    assert.deepEqual(clone(ctx.calls.find(call => call.method === 'alternativeDiff')?.params), { projectId: 'project-1', taskId: 'task-1', iterationId: 'it-2' })
    assert.ok(view.root.querySelector('[data-diff-file="src/a.ts"]'))
    assert.match(view.root.textContent, /\+extra/)
    button('Закрыть', view.root).click()
    await flush()

    // waiting_developer opens the orchestrator chat automatically and highlights the button.
    ctx.eventHandlers[0]({ type: 'iterative_updated', taskId: 'task-1', projectId: 'project-1', run: makeRun({ status: 'waiting_developer', phase: 'executing', orchestratorSessionId: 'orch-2', currentIteration: 2 }) })
    await flush()
    assert.equal(view.root.querySelector('[data-test-chat]').getAttribute('data-test-chat'), 'orch-2')
    assert.equal(view.root.querySelector('[data-orchestrator-attention="waiting_developer"]') !== null, true)
    assert.ok(view.root.querySelector('[data-orchestrator-chat="orch-2"]'))

    // paused_recon highlights the orchestrator button as well.
    button('← К итерациям', view.root).click()
    await flush()
    ctx.eventHandlers[0]({ type: 'iterative_updated', taskId: 'task-1', projectId: 'project-1', run: makeRun({ status: 'paused', phase: 'paused_recon', orchestratorSessionId: 'orch-2', currentIteration: 0 }) })
    await flush()
    assert.ok(view.root.querySelector('[data-orchestrator-attention="paused_recon"]'))
    assert.ok(view.root.querySelector('[data-iterative-paused-recon]'))
    assert.match(view.root.textContent, /Пауза после разведки/)
  } finally { view.unmount(); document.body.innerHTML = '' }
})

function setupTaskView() {
  setActivePinia(createPinia())
  const calls = []
  const eventHandlers = []
  const task = {
    id: 'task-1', project_id: 'project-1', key: 'IT-1', title: 'Итеративная', kind: 'iterative',
    status: 'open', closed_at: null, branch_name: 'feature/it', base_branch: 'main', external_key: null, created_at: '',
  }
  const run = makeRun({ taskId: 'task-1', projectId: 'project-1', status: 'running', phase: 'executing', currentIteration: 2, iterations: [iteration(1), iteration(2, { status: 'running' })] })
  const app = {
    currentProject: { id: 'project-1', kind: 'project', default_agent_id: 'agent-1' },
    currentTask: null, confirm: async () => true, toast() {},
  }
  const tasksEndpoints = {
    getQueue: async () => ({ taskId: 'task-1', projectId: 'project-1', status: 'idle', stageIndex: 0, pauseRequested: false, updatedAt: '', stages: [] }),
    saveQueue: async ({ body }) => body,
    deviations: async () => [],
    getProjectsByProjectIdTasksByTaskId: async () => clone(task),
    getProjectsByProjectIdTasksByTaskIdPlansLatest: async () => null,
    getProjectsByProjectIdTasksByTaskIdAnalysis: async () => [],
    patchProjectsByProjectIdTasksByTaskId: async () => clone(task),
  }
  const iterativeEndpoints = {
    getRun: async ({ params }) => { calls.push({ method: 'getRun', params }); return clone(run) },
    start: async () => clone(run), pause: async () => clone(run), resume: async () => clone(run),
    stop: async () => clone(run), orchestratorChat: async () => ({ sessionId: 'orch-new' }),
    alternativeDiff: async () => ({ files: [] }), switchAlternative: async () => clone(run),
    createTaskFromFindings: async () => null, exportReport: async () => ({ markdown: '' }),
  }
  const stub = () => ({ __esModule: true, default: { render: () => null } })
  const emptyLaunch = () => ({ error: ref(''), launching: ref(false), launch: async () => undefined })
  const workStore = { entries: [], load: async () => {} }
  const agentsStore = { agents: [], load: async () => {} }
  const projectsStore = { members: () => [], byId: () => null, agentFor: () => 'agent-1' }
  const chatStore = { sessions: [], agentOptions: {}, fetchAgentOptions: async () => {}, put() {} }
  const load = loader({
    '../api': {
      tasksEndpoints, iterativeEndpoints,
      workApi: { review: async () => ({}) },
      workspacesApi: { list: async () => [], recreate: async () => ({}) },
      preparationApi: { stages: async () => [], material: async () => null, mark: async () => [] },
    },
    '../components/AnalysisPanel.vue': stub(),
    '../components/PlanPanel.vue': stub(),
    '../components/MaterialPanel.vue': stub(),
    '../components/TaskGit.vue': stub(),
    '../components/WorkChat.vue': stub(),
    '../components/WorkCheck.vue': stub(),
    '../components/WorkStages.vue': stub(),
    '../components/WorkHeader.vue': stub(),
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
    '../events': { onIterativeEvent: handler => { eventHandlers.push(handler); return () => {} } },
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
      ChatView: { props: ['sessionId'], setup(props) { return () => h('div', { 'data-test-chat': props.sessionId }) } },
      modelAndEffort: () => ({ models: [], efforts: [] }),
    },
    '@features/code': { CodeTab: { render: () => null }, gitApi: { settings: async () => ({ auto_review: false }) }, codeApi: { changes: async () => [] } },
    '@shared/markdown': { DocumentLinksKey: Symbol('document-links') },
    '@shared/code-viewer': {
      CodeView: { props: ['file', 'hunks', 'mode'], setup(props) { return () => h('div', { 'data-code-view': props.file.path }) } },
      parseUnifiedDiff: () => [],
    },
    '@shared/ui/AppModal.vue': {
      default: {
        props: ['modelValue', 'title'], emits: ['update:modelValue'],
        setup(props, { slots }) {
          return () => props.modelValue ? h('div', { 'data-test-modal': props.title }, [slots.default?.(), slots.actions?.()]) : null
        },
      },
    },
    'vue-router': { useRoute: () => ({ params: { id: 'task-1' }, query: { tab: 'exec' } }), useRouter: () => ({ push: async () => {}, replace: async () => {} }) },
  })
  const TaskView = load('client/src/features/tasks/views/TaskView.vue').default
  return { TaskView, calls, eventHandlers, load }
}

test('TaskView mounts IterativeExecutionPanel on exec for iterative tasks and loads the run', async () => {
  const ctx = setupTaskView()
  const root = document.createElement('div')
  document.body.appendChild(root)
  const app = createApp({ render: () => h(ctx.TaskView) })
  app.mount(root)
  try {
    await flush(8)
    assert.deepEqual(clone(ctx.calls.find(call => call.method === 'getRun')?.params), { projectId: 'project-1', taskId: 'task-1' })
    assert.ok(root.querySelector('[data-iterative-panel]'))
    assert.equal(root.querySelector('[data-iterative-panel]').querySelectorAll('[data-iteration-id]').length, 2)
    assert.match(root.querySelector('[data-iterative-progress]').textContent, /Итерация 2 из 5/)
    assert.match(root.querySelector('[data-iterative-panel]').textContent, /Итерация 2 из 5/)
  } finally {
    app.unmount()
    root.remove()
    document.body.innerHTML = ''
  }
})
