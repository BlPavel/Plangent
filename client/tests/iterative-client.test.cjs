const test = require('node:test')
const assert = require('node:assert/strict')
const { parseHTML } = require('linkedom')
const { window } = parseHTML('<html><body></body></html>')
for (const key of ['window', 'document', 'HTMLElement', 'HTMLInputElement', 'HTMLTextAreaElement', 'SVGElement', 'Element', 'Node', 'Document']) global[key] = window[key]
const { createApp, h, ref, nextTick, onMounted } = require('vue')
const { createPinia, setActivePinia } = require('pinia')
const { loader } = require('./client-test-loader.cjs')
const flush = async (rounds = 4) => {
  for (let i = 0; i < rounds; i++) {
    await new Promise(resolve => setTimeout(resolve, 0))
    await nextTick()
  }
}

const run = (taskId, projectId, patch = {}) => ({
  id: `run-${taskId}`,
  taskId,
  projectId,
  goal: 'Goal',
  outputMode: 'code',
  constraints: '',
  checkCommands: [],
  maxIterations: 5,
  maxFixAttempts: 3,
  maxNoProgress: 2,
  pauseAfterRecon: false,
  status: 'running',
  phase: 'executing',
  currentIteration: 1,
  noProgressCount: 0,
  pauseRequested: false,
  orchestratorSessionId: null,
  baseCommit: 'base',
  activeCheckpointSha: null,
  finalSummary: null,
  stopReason: null,
  directions: [],
  iterations: [],
  findings: [],
  checkedAreas: [],
  createdAt: '2026-01-01T00:00:00.000Z',
  updatedAt: '2026-01-01T00:00:00.000Z',
  ...patch,
})

test('iterative endpoints bind all 11 contract keys and creation route', async () => {
  const calls = []
  const load = loader({}, {
    fetch: async (url, input) => {
      calls.push({ url, ...input })
      return { ok: true, status: 200, json: async () => ({ files: [] }) }
    },
  })
  const { iterativeEndpoints, workApi } = load('client/src/features/tasks/api.ts')
  await iterativeEndpoints.createTask({ params: { projectId: 'p' }, body: { goal: 'G', max_iterations: 5 } })
  await iterativeEndpoints.getRun({ params: { projectId: 'p', taskId: 't' } })
  await iterativeEndpoints.start({ params: { projectId: 'p', taskId: 't' } })
  await iterativeEndpoints.pause({ params: { projectId: 'p', taskId: 't' } })
  await iterativeEndpoints.resume({ params: { projectId: 'p', taskId: 't' } })
  await iterativeEndpoints.stop({ params: { projectId: 'p', taskId: 't' }, body: { finalize: false } })
  await iterativeEndpoints.orchestratorChat({ params: { projectId: 'p', taskId: 't' } })
  await iterativeEndpoints.alternativeDiff({ params: { projectId: 'p', taskId: 't', iterationId: 'i 1' } })
  await iterativeEndpoints.switchAlternative({ params: { projectId: 'p', taskId: 't', iterationId: 'i1' } })
  await iterativeEndpoints.createTaskFromFindings({ params: { projectId: 'p', taskId: 't' }, body: { findingIds: ['f1'], targetKind: 'task' } })
  await iterativeEndpoints.exportReport({ params: { projectId: 'p', taskId: 't' }, body: {} })
  await workApi.iterativeTask('p', { goal: 'G', max_iterations: 5 })
  assert.deepEqual(calls.map(call => `${call.method} ${call.url}`), [
    'POST /api/projects/p/iterative-tasks',
    'GET /api/projects/p/tasks/t/iterative',
    'POST /api/projects/p/tasks/t/iterative/start',
    'POST /api/projects/p/tasks/t/iterative/pause',
    'POST /api/projects/p/tasks/t/iterative/resume',
    'POST /api/projects/p/tasks/t/iterative/stop',
    'POST /api/projects/p/tasks/t/iterative/orchestrator-chat',
    'GET /api/projects/p/tasks/t/iterative/alternatives/i%201/diff',
    'POST /api/projects/p/tasks/t/iterative/alternatives/i1/switch',
    'POST /api/projects/p/tasks/t/iterative/report/create-task',
    'POST /api/projects/p/tasks/t/iterative/report/export',
    'POST /api/projects/p/iterative-tasks',
  ])
  assert.deepEqual(JSON.parse(calls[0].body), { goal: 'G', max_iterations: 5 })
  assert.equal(calls[1].body, undefined)
  assert.deepEqual(JSON.parse(calls[5].body), { finalize: false })
  assert.deepEqual(JSON.parse(calls[9].body), { findingIds: ['f1'], targetKind: 'task' })
})

test('iterative store applies iterative_updated, reloads on reconnect and ignores stale responses after switching tasks', async () => {
  setActivePinia(createPinia())
  const eventHandlers = [], serverHandlers = []
  let getRun = async () => null
  const iterativeEndpoints = {
    getRun: input => getRun(input),
    start: async () => run('t1', 'p', { status: 'running', updatedAt: '2026-01-01T00:00:02.000Z' }),
    pause: async () => run('t1', 'p', { status: 'paused', phase: 'planning', updatedAt: '2026-01-01T00:00:03.000Z' }),
    resume: async () => null,
    stop: async () => null,
    orchestratorChat: async () => ({ sessionId: 'chat-1' }),
    alternativeDiff: async () => ({ files: [{ path: 'a.ts', additions: 1, deletions: 0, patch: '+a' }] }),
    switchAlternative: async () => null,
    createTaskFromFindings: async () => null,
    exportReport: async () => ({ markdown: '# Report' }),
  }
  const load = loader({
    '@core/api/events': { onServerEvent: handler => { serverHandlers.push(handler); return () => {} } },
    '../events': { onIterativeEvent: handler => { eventHandlers.push(handler); return () => {} } },
    '../api': { iterativeEndpoints },
  })
  const { useIterativeStore } = load('client/src/features/tasks/stores/iterative.ts')
  const store = useIterativeStore()
  await flush()
  assert.equal(eventHandlers.length, 1)
  assert.equal(serverHandlers.length, 1)

  // WebSocket snapshot updates the cache immediately.
  const pushed = run('t1', 'p', { status: 'running', phase: 'executing', currentIteration: 2, updatedAt: '2026-01-01T00:00:05.000Z' })
  eventHandlers[0]({ type: 'iterative_updated', taskId: 't1', projectId: 'p', run: pushed })
  assert.equal(store.runsByTaskId.t1.updatedAt, pushed.updatedAt)
  assert.equal(store.runsByTaskId.t1.currentIteration, 2)

  // Reconnect reloads the known run snapshot from the server.
  const fresh = run('t1', 'p', { status: 'paused', phase: 'paused_recon', updatedAt: '2026-01-01T00:00:06.000Z' })
  const requested = []
  getRun = async ({ params }) => { requested.push(params); return fresh }
  serverHandlers[0]({ type: 'events:connected' })
  await flush()
  assert.deepEqual(JSON.parse(JSON.stringify(requested)), [{ projectId: 'p', taskId: 't1' }])
  assert.equal(store.runsByTaskId.t1.status, 'paused')
  assert.equal(store.runsByTaskId.t1.updatedAt, fresh.updatedAt)

  // Switching tasks: a late response for the previous task must not become the active run.
  let resolveA, resolveB
  getRun = ({ params }) => new Promise(resolve => { if (params.taskId === 'a') resolveA = resolve; else resolveB = resolve })
  const loadA = store.loadRun('p', 'a')
  const loadB = store.loadRun('p', 'b')
  assert.equal(store.activeTaskId, 'b')
  assert.equal(store.isLoading('a'), true)
  assert.equal(store.isLoading('b'), true)
  const runB = run('b', 'p', { currentIteration: 4 })
  resolveB(runB)
  await loadB
  assert.equal(store.activeRun.taskId, 'b')
  assert.equal(store.isLoading('b'), false)
  const runA = run('a', 'p', { currentIteration: 9 })
  resolveA(runA)
  await loadA
  assert.equal(store.activeRun.taskId, 'b')
  assert.equal(store.runsByTaskId.a, undefined, 'late snapshot of the previous task is discarded')
  assert.equal(store.isLoading('a'), false)

  // Same task, two overlapping loads: only the latest request wins.
  let resolveFirst, resolveSecond
  getRun = () => new Promise(resolve => { if (!resolveFirst) resolveFirst = resolve; else resolveSecond = resolve })
  const first = store.loadRun('p', 'c')
  const second = store.loadRun('p', 'c')
  const newer = run('c', 'p', { currentIteration: 6 })
  const older = run('c', 'p', { currentIteration: 1 })
  resolveSecond(newer)
  await second
  resolveFirst(older)
  await first
  assert.equal(store.runsByTaskId.c.currentIteration, 6)

  // Events supersede an in-flight load: the older response cannot roll back a newer snapshot.
  let resolveLoad
  getRun = () => new Promise(resolve => { resolveLoad = resolve })
  const loading = store.loadRun('p', 'd')
  const eventRun = run('d', 'p', { currentIteration: 7, updatedAt: '2026-01-01T00:00:08.000Z' })
  eventHandlers[0]({ type: 'iterative_updated', taskId: 'd', projectId: 'p', run: eventRun })
  resolveLoad(run('d', 'p', { currentIteration: 2, updatedAt: '2026-01-01T00:00:01.000Z' }))
  await loading
  assert.equal(store.runsByTaskId.d.currentIteration, 7)

  // Lifecycle actions keep the snapshot in sync and other actions return their values.
  const started = await store.start('p', 't1')
  assert.equal(started.status, 'running')
  assert.equal(store.runsByTaskId.t1.updatedAt, '2026-01-01T00:00:02.000Z')
  const paused = await store.pause('p', 't1')
  assert.equal(paused.status, 'paused')
  assert.equal(await store.openOrchestratorChat('p', 't1'), 'chat-1')
  assert.equal(store.runsByTaskId.t1.orchestratorSessionId, 'chat-1')
  assert.deepEqual(JSON.parse(JSON.stringify(await store.loadAlternativeDiff('p', 't1', 'i1'))), [{ path: 'a.ts', additions: 1, deletions: 0, patch: '+a' }])
  assert.deepEqual(JSON.parse(JSON.stringify(await store.exportReport('p', 't1'))), { markdown: '# Report' })
})

test('work-state helpers describe iterative tasks with execution and check/report stages', async () => {
  const load = loader({})
  const { workStagesOf, workStageIndex, workTab } = load('client/src/features/tasks/utils/work-state.ts')
  const { computeWorkState } = load('server/core/work/state.ts')
  assert.deepEqual(JSON.parse(JSON.stringify(workStagesOf({ kind: 'iterative' }))), [{ tab: 'exec', label: 'Выполнение' }, { tab: 'check', label: 'Проверка' }])
  assert.deepEqual(JSON.parse(JSON.stringify(workStagesOf({ kind: 'iterative' }, 'report'))), [{ tab: 'exec', label: 'Выполнение' }, { tab: 'check', label: 'Отчёт' }])
  assert.equal(workStagesOf({ kind: 'task' }).length, 6)
  assert.equal(workStagesOf({ kind: 'errand' })[0].tab, 'chat')

  const task = { kind: 'iterative', status: 'open' }
  assert.equal(workStageIndex(task, null), 0)
  const running = computeWorkState({ task, iterativeRun: run('t', 'p', { status: 'running', phase: 'executing' }) })
  assert.equal(running.stage, 'execution')
  assert.equal(workStageIndex(task, running), 0)
  assert.equal(workTab(running, 'iterative'), 'exec')
  const finished = computeWorkState({ task, iterativeRun: run('t', 'p', { status: 'finished', phase: 'done' }) })
  assert.equal(finished.stage, 'check')
  assert.equal(workStageIndex(task, finished), 1)
  assert.equal(workTab(finished, 'iterative'), 'check')
  assert.equal(workStageIndex(task, { stage: 'done' }), 2)
  assert.equal(workTab({ stage: 'done', action: 'reopen' }, 'iterative'), 'check')
  const closedReport = computeWorkState({ task: { ...task, closed_at: 'now' }, iterativeRun: run('t', 'p', { status: 'finished', outputMode: 'report' }) })
  assert.equal(workTab(closedReport, 'iterative'), 'check')
})

const Empty = { render: () => null }
const Button = { inheritAttrs: false, setup(_, { attrs, slots }) { return () => h('button', attrs, slots.default?.()) } }
const Input = { inheritAttrs: false, props: ['modelValue'], emits: ['update:modelValue'],
  setup(props, { emit, attrs }) { return () => h('input', { ...attrs, value: props.modelValue, onInput: event => emit('update:modelValue', event.target.value) }) } }
const Textarea = { inheritAttrs: false, props: ['modelValue'], emits: ['update:modelValue'], expose: ['element', 'focus', 'select'],
  setup(props, { emit, attrs, expose }) {
    const element = ref()
    expose({ element, focus: () => element.value?.focus(), select: () => element.value?.select?.() })
    return () => h('textarea', { ...attrs, ref: element, value: props.modelValue, onInput: event => emit('update:modelValue', event.target.value) })
  } }
const Segmented = { props: ['modelValue', 'options', 'label'], emits: ['update:modelValue'],
  setup(props, { emit }) { return () => h('select', {
    'aria-label': props.label,
    onChange: event => {
      const value = [...event.target.querySelectorAll('option')].find(option => option.selected)?.getAttribute('value') ?? event.target.value
      emit('update:modelValue', value)
    },
  }, (props.options ?? []).map(option => h('option', { value: option.value, selected: option.value === props.modelValue }, option.label))) } }
const Switch = { inheritAttrs: false, props: ['modelValue', 'disabled'], emits: ['update:modelValue'],
  setup(props, { emit, attrs, slots }) { return () => h('label', [
    h('input', { ...attrs, type: 'checkbox', role: 'switch', checked: !!props.modelValue, disabled: props.disabled, onChange: event => emit('update:modelValue', event.target.checked) }),
    h('span', slots.default?.()),
  ]) } }
const Where = { props: ['modelValue', 'baseOnly', 'projectId', 'ordinary', 'taken', 'disabled'], emits: ['update:modelValue'],
  setup(props, { emit, expose }) {
    onMounted(() => emit('update:modelValue', props.baseOnly
      ? { ...props.modelValue, base_branch: 'release' }
      : { ...props.modelValue, place: 'new', branch_name: 'feature/iter', base_branch: 'main' }))
    expose({ invalid: false, openPicker() {} })
    return () => h('div', { class: 'where-mock', 'data-base-only': String(!!props.baseOnly) })
  } }

function mountNewWork(captured) {
  const events = []
  const load = loader({
    '@core/composables/useDraft': { useDraft: (_key, init) => ref(init()) },
    '@shared/ui': { AppSegmented: Segmented, AppSwitch: Switch },
    '@shared/ui/AppInput.vue': { default: Input },
    '@shared/ui/AppTextarea.vue': { default: Textarea },
    '@shared/ui/AppSelect.vue': { default: Empty },
    '@shared/ui/AppButton.vue': { default: Button },
    '@shared/ui/FormField.vue': { default: Empty },
    '@features/agent-chat': {
      AgentSettingsBar: Empty, ReviewAgentBar: Empty, SuggestMenu: Empty,
      useMentionFiles: () => ({ suggestions: ref([]), loading: ref(false), search() {}, clear() {} }),
      useAgentLaunchOptions: () => ({ resolvedSelects: ref([]), state: ref(''), launch: () => ({}), pick() {}, retry() {} }),
    },
    '@features/branch-review': { branchReviewEndpoints: { getProjectsByProjectIdBranchReviewSkills: async () => [] } },
    '@features/code': { gitApi: { settings: async () => ({ auto_review: false }) } },
    '../api': { workApi: {
      iterativeTask: async (projectId, body) => { captured.projectId = projectId; captured.body = body; return { task: { id: 'task', kind: 'iterative' }, run: run('task', projectId) } },
      errand: async () => ({ task: { id: 'task' } }), planTask: async () => ({ task: { id: 'task' } }),
    } },
    '../stores/work': { useWorkStore: () => ({ entries: [] }) },
    './WhereToWork.vue': { default: Where },
  }, { localStorage: { getItem: key => key === 'work.newKind' ? 'iterative' : null, setItem() {} } })
  const Component = load('client/src/features/tasks/components/NewWork.vue').default
  const root = document.createElement('div'); document.body.append(root)
  const app = createApp({ render: () => h(Component, {
    project: { id: 'project', kind: 'project' }, members: [], agents: [{ id: 'agent', name: 'Исполнитель', active: true }], defaultAgentId: 'agent',
    onCreated: (...args) => events.push(args),
  }) })
  app.mount(root)
  return { root, events, unmount() { app.unmount(); root.remove() } }
}
const setValue = async (input, value, type = 'input') => {
  input.value = value
  input.dispatchEvent(new window.Event(type, { bubbles: true }))
  await flush()
}
const toggle = async root => {
  const button = [...root.querySelectorAll('button')].find(item => item.textContent.includes('Настройки'))
  assert.ok(button, 'settings toggle')
  button.click(); await flush()
}

test('NewWork sends an iterative code task with explicit check commands and options', async () => {
  const captured = {}
  const view = mountNewWork(captured)
  try {
    await flush()
    await setValue(view.root.querySelector('input[aria-label="Номер задачи"]'), 'IT-1')
    await setValue(view.root.querySelector('input[aria-label="Описание"]'), 'Ускорение')
    await setValue(view.root.querySelector('textarea[aria-label="Цель задачи"]'), 'Ускорить запросы @src/api.ts')
    await toggle(view.root)
    await setValue(view.root.querySelector('textarea[aria-label="Ограничения и противовесы"]'), 'Не менять публичный API')
    await setValue(view.root.querySelector('textarea[aria-label="Команды проверки"]'), 'npm test\nnpm run bench\n')
    await setValue(view.root.querySelector('input[aria-label="Попыток ремонта"]'), '2')
    const pause = view.root.querySelector('input[role="switch"]')
    pause.checked = true
    pause.dispatchEvent(new window.Event('change', { bubbles: true })); await flush()
    const submit = [...view.root.querySelectorAll('button')].find(button => button.getAttribute('type') === 'submit')
    assert.equal(submit.disabled, false)
    view.root.querySelector('form').dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }))
    await flush()
    assert.equal(captured.projectId, 'project')
    assert.deepEqual(JSON.parse(JSON.stringify(captured.body)), {
      title: 'Ускорение', external_key: 'IT-1',
      goal: 'Ускорить запросы @src/api.ts',
      max_iterations: 5,
      output_mode: 'code',
      constraints: 'Не менять публичный API',
      check_commands: ['npm test', 'npm run bench'],
      max_fix_attempts: 2,
      pause_after_recon: true,
      place: 'new', branch_name: 'feature/iter', base_branch: 'main',
    })
    assert.deepEqual(view.events.map(([task, tab]) => [task.id, tab]), [['task', 'exec']])
  } finally { view.unmount() }
})

test('NewWork omits empty check_commands and unset options for an iterative code task', async () => {
  const captured = {}
  const view = mountNewWork(captured)
  try {
    await flush()
    await setValue(view.root.querySelector('textarea[aria-label="Цель задачи"]'), 'Починить баг в @src/app.ts')
    await setValue(view.root.querySelector('input[aria-label="Лимит итераций"]'), '7')
    const submit = [...view.root.querySelectorAll('button')].find(button => button.getAttribute('type') === 'submit')
    assert.equal(submit.disabled, false)
    view.root.querySelector('form').dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }))
    await flush()
    const body = JSON.parse(JSON.stringify(captured.body))
    assert.deepEqual(body, {
      title: '', external_key: '',
      goal: 'Починить баг в @src/app.ts',
      max_iterations: 7,
      output_mode: 'code',
      pause_after_recon: false,
      place: 'new', branch_name: 'feature/iter', base_branch: 'main',
    })
    assert.equal('check_commands' in body, false)
    assert.equal('constraints' in body, false)
    assert.equal('max_fix_attempts' in body, false)
    assert.equal('max_no_progress' in body, false)
  } finally { view.unmount() }
})

test('NewWork sends an iterative report task with only the base branch and hides check commands', async () => {
  const captured = {}
  const view = mountNewWork(captured)
  try {
    await flush()
    await setValue(view.root.querySelector('textarea[aria-label="Цель задачи"]'), 'Проверить производительность @src/api.ts')
    await toggle(view.root)
    const mode = view.root.querySelector('select[aria-label="Формат результата"]')
    assert.ok(mode, 'output mode selector')
    mode.querySelector('option[value="report"]').selected = true
    mode.dispatchEvent(new window.Event('change', { bubbles: true })); await flush()
    assert.equal(view.root.querySelector('textarea[aria-label="Команды проверки"]'), null)
    assert.equal(view.root.querySelector('.where-mock').getAttribute('data-base-only'), 'true')
    const submit = [...view.root.querySelectorAll('button')].find(button => button.getAttribute('type') === 'submit')
    assert.equal(submit.disabled, false)
    view.root.querySelector('form').dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }))
    await flush()
    const body = JSON.parse(JSON.stringify(captured.body))
    assert.deepEqual(body, {
      title: '', external_key: '',
      goal: 'Проверить производительность @src/api.ts',
      max_iterations: 5,
      output_mode: 'report',
      pause_after_recon: false,
      base_branch: 'main',
    })
    assert.equal('check_commands' in body, false)
    assert.equal('place' in body, false)
    assert.equal('branch_name' in body, false)
    assert.equal('branch' in body, false)
    assert.deepEqual(view.events.map(([task, tab]) => [task.id, tab]), [['task', 'exec']])
  } finally { view.unmount() }
})

test('WorkStages lets an iterative task enter execution without a plan and waits for the run before check', async () => {
  const load = loader({
    '@shared/ui': {
      AppTabs: { props: ['modelValue', 'items', 'label'], emits: ['update:modelValue'],
        setup(props, { emit }) { return () => h('div', { role: 'tablist' }, (props.items ?? []).map(item =>
          h('button', { role: 'tab', 'aria-disabled': item.disabled ? 'true' : undefined, title: item.title, onClick: () => emit('update:modelValue', item.value) }, item.label))) } },
      AppCount: Empty,
    },
    '@shared/ui/AppButton.vue': { default: Button },
    '@shared/ui/StageMark.vue': { default: { props: ['state', 'live', 'attention', 'label'], setup(props) { return () => h('span', { class: 'stage-mark', 'data-state': props.state }) } } },
  })
  const { default: WorkStages } = load('client/src/features/tasks/components/WorkStages.vue')
  const { computeWorkState } = load('server/core/work/state.ts')
  const { workStagesOf } = load('client/src/features/tasks/utils/work-state.ts')
  const task = { kind: 'iterative', status: 'open' }
  const props = ref({
    task, state: computeWorkState({ task, iterativeRun: run('t', 'p', { status: 'running', phase: 'executing' }) }),
    hasPlan: false, active: 'exec', tabs: workStagesOf(task).map(s => ({ id: s.tab, label: s.label })), stages: [], outputMode: 'code',
  })
  const events = []
  const root = document.createElement('div'); document.body.append(root)
  const app = createApp({ setup() { return () => h(WorkStages, { ...props.value, onSelect: value => events.push(value) }) } })
  app.mount(root)
  try {
    await flush()
    const tabs = [...root.querySelectorAll('[role="tab"]')]
    assert.equal(tabs[0].hasAttribute('aria-disabled'), false, 'execution has no plan prerequisite')
    assert.equal(tabs[1].getAttribute('aria-disabled'), 'true')
    assert.match(tabs[1].title, /Проверка откроется после завершения/)
    assert.match(root.textContent, /Агент работает/)
    props.value = {
      ...props.value,
      state: computeWorkState({ task, iterativeRun: run('t', 'p', { status: 'finished', phase: 'done' }) }),
      tabs: workStagesOf(task, 'report').map(s => ({ id: s.tab, label: s.label })),
    }
    await flush()
    const finishedTabs = [...root.querySelectorAll('[role="tab"]')]
    assert.equal(finishedTabs[1].hasAttribute('aria-disabled'), false)
    assert.match(root.textContent, /Отчёт/)
    finishedTabs[1].click(); await flush()
    assert.deepEqual(events.at(-1), 'check')
  } finally { app.unmount(); root.remove() }
})
