const test = require('node:test')
const assert = require('node:assert/strict')
const { parseHTML } = require('linkedom')
const { window } = parseHTML('<html><body></body></html>')
for (const key of ['window', 'document', 'HTMLElement', 'SVGElement', 'Element', 'Node']) global[key] = window[key]
Object.defineProperty(window.HTMLElement.prototype, Symbol.toStringTag, { value: 'HTMLElement' })
global.getComputedStyle = window.getComputedStyle = () => ({ transitionDelay: '0s', transitionDuration: '0s', animationDelay: '0s', animationDuration: '0s' })
global.requestAnimationFrame = callback => setTimeout(callback, 0)
global.cancelAnimationFrame = clearTimeout
global.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} }
window.HTMLElement.prototype.getBoundingClientRect = () => ({ left: 0, right: 300, top: 10, bottom: 30, width: 300, height: 20 })
const { createApp, h, ref, reactive, nextTick } = require('vue')
const { webcrypto } = require('node:crypto')
const { loader } = require('./client-test-loader.cjs')

const flush = async (rounds = 2) => {
  for (let i = 0; i < rounds; i++) {
    await new Promise(resolve => setTimeout(resolve, 0))
    await nextTick()
  }
}
const button = (text, root = document) => {
  const found = [...root.querySelectorAll('button')].find(item => item.textContent.trim() === text)
  assert.ok(found, 'button: ' + text)
  return found
}
const clone = value => JSON.parse(JSON.stringify(value))
const queueValue = (overrides = {}) => ({
  projectId: 'project', taskId: 'task', status: 'idle', stageIndex: 0, pauseRequested: false, updatedAt: '',
  stages: [{
    id: 'stage', pauseAfter: false,
    sessions: [{ id: 'step', kind: 'steps', points: ['p1'], agentId: 'agent', queueMode: 'execute', permissionPolicy: 'ask', status: 'waiting_for_developer', reason: 'Нужна помощь' }],
  }],
  ...overrides,
})

function setup(initial = {}) {
  const calls = []
  const projectsCalls = []
  let storedQueue = clone(initial.queue ?? queueValue())
  let devs = clone(initial.deviations ?? [])
  const tasksEndpoints = {
    getQueue: async ({ params }) => { calls.push({ method: 'getQueue', params }); return clone(storedQueue) },
    saveQueue: async ({ params, body }) => {
      calls.push({ method: 'saveQueue', params, body: clone(body) })
      storedQueue = { ...storedQueue, ...clone(body) }
      return clone(storedQueue)
    },
    deviations: async ({ params }) => { calls.push({ method: 'deviations', params }); return clone(devs) },
    orchestrate: async ({ params }) => {
      calls.push({ method: 'orchestrate', params })
      storedQueue = clone(storedQueue)
      storedQueue.stages[0].sessions[0].status = 'orchestrating'
      return clone(storedQueue)
    },
    acknowledgeDeviation: async ({ params }) => {
      calls.push({ method: 'acknowledgeDeviation', params })
      const current = devs.find(item => item.id === params.deviationId)
      const updated = { ...current, status: 'acknowledged' }
      devs = devs.map(item => item.id === updated.id ? updated : item)
      return clone(updated)
    },
    disputeDeviation: async ({ params, body }) => {
      calls.push({ method: 'disputeDeviation', params, body })
      const current = devs.find(item => item.id === params.deviationId)
      const updated = { ...current, status: 'disputed', fixState: 'requested', ...(body?.comment ? { disputeComment: body.comment } : {}) }
      devs = devs.map(item => item.id === updated.id ? updated : item)
      return clone(updated)
    },
    deviationMessage: async ({ params, body }) => {
      calls.push({ method: 'deviationMessage', params, body })
      const current = devs.find(item => item.id === params.deviationId)
      const messages = [...(current.messages ?? []), { id: 'm' + ((current.messages?.length ?? 0) + 1), deviationId: current.id, author: 'developer', text: body.text, createdAt: '2026-12-15T11:00:00.000Z' }]
      const updated = { ...current, messages }
      devs = devs.map(item => item.id === updated.id ? updated : item)
      return clone(updated)
    },
    orchestratorChat: async ({ params }) => {
      calls.push({ method: 'orchestratorChat', params })
      storedQueue = { ...storedQueue, orchestratorSessionId: storedQueue.orchestratorSessionId ?? 'orch-current' }
      return { sessionId: storedQueue.orchestratorSessionId }
    },
    acknowledgeStaleDeviations: async ({ params, body }) => {
      calls.push({ method: 'acknowledgeStaleDeviations', params, body })
      let updated = 0
      devs = devs.map(item => {
        if (item.status === 'open' && item.planVersion !== null && item.planVersion < initial.currentPlanVersion) {
          updated++
          return { ...item, status: 'acknowledged' }
        }
        return item
      })
      return { updated }
    },
  }
  const app = {
    currentProject: { id: 'project', default_agent_id: 'agent' },
    currentTask: { id: 'task', key: 'TASK-1', status: 'in_progress' },
    toast() {}, confirm: async () => true,
  }
  const chatStore = {
    sessions: [], agentOptions: {},
    fetchAgentOptions: async id => { chatStore.agentOptions[id] = { models: [], efforts: [] } },
  }
  const load = loader({
    '../api': { tasksEndpoints },
    '@core/stores/app': { useAppStore: () => app },
    '@features/agent-chat': {
      useChatStore: () => chatStore,
      modelAndEffort: () => ({ models: [], efforts: [] }),
      ChatView: { props: ['sessionId'], setup: () => () => h('div', { 'data-test-chat': '1' }) },
    },
    '@features/projects': {
      projectsEndpoints: {
        gitSettings: async ({ params }) => {
          projectsCalls.push(params)
          return { values: { orchestrator_enabled: true, orchestrator_agent_id: 'agent', orchestrator_agent_model: 'model-a', orchestrator_agent_effort: 'high' } }
        },
      },
    },
    '@features/code': { AutoFixConfigForm: { render: () => null } },
    '@features/branch-review': { branchReviewEndpoints: { getProjectsByProjectIdBranchReviewSkills: async () => [] } },
    '@shared/markdown': { DocumentLinksKey: Symbol('document-links') },
    'vue-router': { useRouter: () => ({ push() {} }) },
  }, { crypto: webcrypto })
  const queueModule = load('client/src/features/tasks/composables/useTaskQueue.ts')
  return {
    load, calls, projectsCalls, tasksEndpoints, app, chatStore, queueModule,
    queue: () => queueModule.useTaskQueue(ref('project'), ref('task')),
    setDevs: list => { devs = clone(list) },
  }
}

function mount(Component, props, key, queue, handlers = {}) {
  const root = document.createElement('div')
  document.body.appendChild(root)
  const app = createApp({ render: () => h(Component, { ...props, ...handlers }) })
  if (key && queue) app.provide(key, queue)
  app.mount(root)
  return { root, unmount: () => { app.unmount(); root.remove() } }
}

const deviation = (overrides = {}) => ({
  id: 'd1', taskId: 'task', stepIds: ['p1'], planVersion: 1, source: 'executor',
  stepSessionId: 'exec-chat', summary: 'Пропущен несвязанный тест', reason: 'Тест не относится к задаче',
  status: 'open', createdAt: '2026-12-15T10:00:00.000Z', updatedAt: '2026-12-15T10:00:00.000Z',
  ...overrides,
})

test('orchestrating steps are shown as the orchestrator, not as waiting for help', () => {
  const load = loader()
  const { sessionState } = load('client/src/features/tasks/utils/queue-status.ts')
  const state = sessionState({ status: 'orchestrating', kind: 'steps', points: ['p1'] }, { status: 'waiting', reason: 'Нужно помочь' })
  assert.equal(state.label, 'Оркестратор')
  assert.equal(state.tone, 'open')
  assert.equal(state.attention, false)
  assert.equal(state.live, true)
})

test('task queue loads deviations, applies deviation events and calls orchestrator endpoints', async () => {
  const initial = [
    deviation({ id: 'd1' }),
    deviation({ id: 'd2', status: 'acknowledged', planVersion: 2 }),
  ]
  const ctx = setup({ deviations: initial, currentPlanVersion: 2 })
  const queue = ctx.queue()
  await queue.load()
  assert.equal(queue.deviations.value.length, 2)
  assert.ok(ctx.calls.some(call => call.method === 'deviations' && call.params.taskId === 'task'))

  queue.applyEvent({ type: 'deviations_updated', taskId: 'task', deviations: [deviation({ id: 'fresh', summary: 'Свежее' })] })
  assert.deepEqual(queue.deviations.value.map(item => item.id), ['fresh'])
  queue.applyEvent({ type: 'deviations_updated', taskId: 'other-task', deviations: [] })
  assert.deepEqual(queue.deviations.value.map(item => item.id), ['fresh'])
  queue.applyEvent({ type: 'queue_finished', taskId: 'task', failed: 0, deviations: 2 })
  assert.equal(queue.finishedDeviations.value, 2)

  const config = { enabled: true, agentId: 'agent', model: 'model-a', reasoningEffort: 'high' }
  await queue.setOrchestratorConfig(config)
  assert.deepEqual(queue.queue.value.orchestrator, config)
  assert.ok(ctx.calls.some(call => call.method === 'saveQueue' && call.body.orchestrator?.reasoningEffort === 'high'))

  ctx.calls.length = 0
  await queue.updateStage('stage', { pauseAfter: true })
  const save = ctx.calls.find(call => call.method === 'saveQueue')
  assert.ok(save)
  assert.deepEqual(save.body.orchestrator, config)

  await queue.reorchestrate('step')
  assert.ok(ctx.calls.some(call => call.method === 'orchestrate' && call.params.sessionId === 'step'))
  assert.equal(queue.queue.value.stages[0].sessions[0].status, 'orchestrating')

  ctx.setDevs([deviation({ id: 'd1' }), deviation({ id: 'd2', status: 'acknowledged' })])
  queue.deviations.value = [deviation({ id: 'd1' }), deviation({ id: 'd2', status: 'acknowledged' })]
  const acknowledged = await queue.acknowledgeDeviation('d1')
  assert.equal(acknowledged.status, 'acknowledged')
  assert.equal(queue.deviations.value.find(item => item.id === 'd1').status, 'acknowledged')
  assert.ok(ctx.calls.some(call => call.method === 'acknowledgeDeviation' && call.params.deviationId === 'd1'))

  ctx.setDevs([deviation({ id: 'old' }), deviation({ id: 'new', planVersion: 2 })])
  await queue.acknowledgeStaleDeviations()
  assert.ok(ctx.calls.some(call => call.method === 'acknowledgeStaleDeviations'))
  assert.equal(queue.deviations.value.find(item => item.id === 'old').status, 'acknowledged')
  assert.equal(queue.deviations.value.find(item => item.id === 'new').status, 'open')
})

test('DeviationsPanel filters current/all deviations, links chats and acknowledges records', async () => {
  const ctx = setup({ currentPlanVersion: 2 })
  const { TaskQueueKey } = ctx.load('client/src/features/tasks/composables/useTaskQueue.ts')
  const Panel = ctx.load('client/src/features/tasks/components/DeviationsPanel.vue').default
  const queue = ctx.queue()
  queue.queue.value = queueValue({ status: 'running' })
  queue.deviations.value = [
    deviation({ id: 'd1', planVersion: 1, stepSessionId: 'exec-chat', orchestratorSessionId: undefined }),
    deviation({ id: 'd2', planVersion: 2, source: 'orchestrator', stepSessionId: undefined, orchestratorSessionId: 'orch-chat', summary: 'Перезапущен шаг', status: 'acknowledged' }),
    deviation({ id: 'd3', planVersion: 1, source: 'orchestrator', stepSessionId: undefined, orchestratorSessionId: 'orch-chat', summary: 'Старое решение' }),
  ]
  ctx.setDevs(queue.deviations.value)
  const emitted = []
  const view = mount(Panel, { planVersion: 2, orchestratorEnabled: false }, TaskQueueKey, queue, { onOpenChat: (...args) => emitted.push(args) })
  try {
    await flush()
    assert.match(view.root.textContent, /Отклонения от плана \(3\)/)
    assert.equal(view.root.querySelectorAll('[data-deviation-status="open"]').length, 2)
    assert.equal(view.root.querySelector('[data-deviation-id="d2"]'), null)
    assert.match(view.root.querySelector('[data-deviation-id="d3"]').textContent, /прошлая версия/)
    assert.equal(view.root.querySelectorAll('[data-deviation-status="acknowledged"]').length, 0)

    button('Все', view.root).click()
    await flush()
    assert.equal(view.root.querySelectorAll('[data-deviation-id]').length, 3)
    assert.ok(view.root.querySelector('[data-deviation-id="d2"]'))
    assert.match(view.root.querySelector('[data-deviation-id="d2"]').textContent, /Принято/)

    const discuss = id => [...view.root.querySelector(`[data-deviation-id="${id}"]`).querySelectorAll('button')].find(item => item.textContent.trim() === 'Обсудить')
    discuss('d1').click()
    await flush()
    discuss('d3').click()
    await flush()
    assert.deepEqual(emitted, [['exec-chat'], ['orch-chat']])

    const accept = [...view.root.querySelector('[data-deviation-id="d1"]').querySelectorAll('button')].find(item => item.textContent.trim() === 'Принять')
    assert.ok(accept)
    accept.click()
    await flush()
    assert.ok(ctx.calls.some(call => call.method === 'acknowledgeDeviation' && call.params.deviationId === 'd1'))
    assert.equal(queue.deviations.value.find(item => item.id === 'd1').status, 'acknowledged')

    // «Не согласен» asks what to redo (or sends empty) and marks the deviation disputed.
    button('Актуальные', view.root).click()
    await flush()
    const disagree = [...view.root.querySelector('[data-deviation-id="d3"]').querySelectorAll('button')].find(item => item.textContent.trim() === 'Не согласен')
    assert.ok(disagree)
    disagree.click()
    await flush()
    const disputeArea = view.root.querySelector('[data-deviation-id="d3"] textarea')
    assert.ok(disputeArea)
    disputeArea.value = 'Сделай без обходного пути'
    disputeArea.dispatchEvent(new window.Event('input'))
    await flush()
    button('Отправить', view.root).click()
    await flush()
    const disputeCall = ctx.calls.find(call => call.method === 'disputeDeviation')
    assert.ok(disputeCall)
    assert.equal(disputeCall.params.deviationId, 'd3')
    assert.equal(disputeCall.body.comment, 'Сделай без обходного пути')
    assert.equal(queue.deviations.value.find(item => item.id === 'd3').status, 'disputed')
    assert.match(view.root.querySelector('[data-deviation-id="d3"]').textContent, /Что переделать: Сделай без обходного пути/)
    assert.match(view.root.querySelector('[data-deviation-id="d3"]').textContent, /Передано исполнителю/)

    button('Принять устаревшие', view.root).click()
    await flush()
    assert.ok(ctx.calls.some(call => call.method === 'acknowledgeStaleDeviations'))

    // With the orchestrator enabled the discuss action opens (and creates) the orchestrator chat.
    const orchCtx = setup({ currentPlanVersion: 2 })
    const orchQueueModule = orchCtx.load('client/src/features/tasks/composables/useTaskQueue.ts')
    const OrchPanel = orchCtx.load('client/src/features/tasks/components/DeviationsPanel.vue').default
    const orchQueue = orchQueueModule.useTaskQueue(ref('project'), ref('task'))
    orchQueue.queue.value = queueValue({ status: 'paused' })
    orchQueue.deviations.value = [deviation({ id: 'd1', status: 'open' })]
    orchCtx.setDevs(orchQueue.deviations.value)
    const orchEmitted = []
    const orchView = mount(OrchPanel, { planVersion: 2, orchestratorEnabled: true }, orchQueueModule.TaskQueueKey, orchQueue, { onOpenChat: (...args) => orchEmitted.push(args) })
    try {
      await flush()
      const openChatButton = [...orchView.root.querySelectorAll('button')].find(item => item.textContent.trim() === 'Обсудить')
      assert.ok(openChatButton)
      openChatButton.click()
      await flush()
      assert.ok(orchCtx.calls.some(call => call.method === 'orchestratorChat' && call.params.taskId === 'task'))
      assert.deepEqual(orchEmitted, [['orch-current']])
    } finally { orchView.unmount() }

    // A finished queue turns discuss into a plain thread of notes attached to the card.
    const threadCtx = setup({ currentPlanVersion: 2 })
    const threadModule = threadCtx.load('client/src/features/tasks/composables/useTaskQueue.ts')
    const ThreadPanel = threadCtx.load('client/src/features/tasks/components/DeviationsPanel.vue').default
    const threadQueue = threadModule.useTaskQueue(ref('project'), ref('task'))
    threadQueue.queue.value = queueValue({ status: 'finished' })
    threadQueue.deviations.value = [deviation({ id: 'd1', status: 'open' })]
    threadCtx.setDevs(threadQueue.deviations.value)
    const threadView = mount(ThreadPanel, { planVersion: 2, orchestratorEnabled: true }, threadModule.TaskQueueKey, threadQueue)
    try {
      await flush()
      const discussButton = [...threadView.root.querySelectorAll('button')].find(item => item.textContent.trim() === 'Обсудить')
      discussButton.click()
      await flush()
      const area = threadView.root.querySelector('[data-deviation-id="d1"] textarea')
      assert.ok(area)
      area.value = 'Почему так вышло?'
      area.dispatchEvent(new window.Event('input'))
      await flush()
      button('Добавить', threadView.root).click()
      await flush()
      const messageCall = threadCtx.calls.find(call => call.method === 'deviationMessage')
      assert.ok(messageCall)
      assert.equal(messageCall.body.text, 'Почему так вышло?')
      assert.match(threadView.root.querySelector('[data-deviation-id="d1"]').textContent, /Почему так вышло\?/)
    } finally { threadView.unmount() }
  } finally { view.unmount() }
})

test('ExecutionQueue prefills orchestrator settings, opens orchestrator chats and reorchestrates steps', async () => {
  const queue = setup().queue()
  queue.queue.value = queueValue({
    orchestratorSessionId: 'orch-current',
    history: [{ id: 'old-run', finishedAt: '2026-12-14T10:00:00.000Z', stages: [], orchestratorSessionId: 'orch-history' }],
  })
  queue.deviations.value = [deviation()]
  const ctx = setup({ queue: queue.queue.value, deviations: queue.deviations.value })
  const { TaskQueueKey } = ctx.load('client/src/features/tasks/composables/useTaskQueue.ts')
  const Queue = ctx.load('client/src/features/tasks/components/ExecutionQueue.vue').default
  const Detail = ctx.load('client/src/features/tasks/components/StepDetailPanel.vue').default
  const liveQueue = ctx.queue()
  liveQueue.queue.value = queue.queue.value
  liveQueue.deviations.value = queue.deviations.value

  const emitted = []
  const openChat = (...args) => emitted.push(args)
  const view = mount(Queue, {
    agents: [{ id: 'agent', name: 'Agent' }],
    steps: [{ id: 'p1', text: 'Implement', done: false }],
    selectedId: null, taskDone: false, planVersion: 1,
  }, TaskQueueKey, liveQueue, { onOpenChat: openChat, 'onOpen-chat': openChat })
  let detail
  try {
    await flush(3)
    assert.equal(ctx.projectsCalls[0].id, 'project')
    const configBlock = view.root.querySelector('[data-orchestrator-config]')
    assert.ok(configBlock)
    assert.match(configBlock.textContent, /Оркестратор очереди/)
    assert.match(configBlock.textContent, /Agent/)
    assert.match(view.root.textContent, /отклонений: 1/)

    const currentChat = view.root.querySelector('[data-orchestrator-chat="orch-current"]')
    assert.ok(currentChat)
    assert.equal(currentChat.textContent.trim(), 'Оркестратор')
    currentChat.click()
    await flush()

    button('Выполненные ранее · 1 запуск', view.root).click()
    await flush()
    const historyChat = view.root.querySelector('[data-orchestrator-chat="orch-history"]')
    assert.ok(historyChat)
    assert.match(view.root.querySelector('.history-run').textContent, /Оркестратор/)
    historyChat.click()
    assert.deepEqual(emitted, [['orch-current'], ['orch-history']])

    const reorchestrate = button('Разобрать оркестратором', view.root)
    reorchestrate.click()
    await flush()
    assert.ok(ctx.calls.some(call => call.method === 'orchestrate' && call.params.sessionId === 'step'))
    assert.match(view.root.textContent, /Оркестратор/)
    assert.doesNotMatch(view.root.textContent, /Нужна помощь/)

    const detailEmitted = []
    const session = liveQueue.queue.value.stages[0].sessions[0]
    session.status = 'waiting_for_developer'
    detail = mount(Detail, {
      workspaceId: null, session, stageNumber: 1,
      agents: [{ id: 'agent', name: 'Agent' }], steps: [{ id: 'p1', text: 'Implement', done: false }],
      orchestratorEnabled: true,
    }, TaskQueueKey, liveQueue, { onOpenChat: (...args) => detailEmitted.push(args), 'onOpen-chat': (...args) => detailEmitted.push(args) })
    await flush()
    assert.match(detail.root.textContent, /отклонений: 1/)
    button('Разобрать оркестратором', detail.root).click()
    await flush()
    assert.equal(ctx.calls.filter(call => call.method === 'orchestrate').length, 2)
    session.status = 'orchestrating'
    await flush()
    assert.match(detail.root.textContent, /Оркестратор/)
    assert.doesNotMatch(detail.root.textContent, /Нужна помощь/)
    detailEmitted.length = 0
    button('Оркестратор', detail.root).click()
    await flush()
    assert.deepEqual(detailEmitted, [['orch-current']])

    liveQueue.finishedDeviations.value = 2
    await flush()
    assert.match(view.root.textContent, /новых отклонений: 2/)
  } finally {
    detail?.unmount()
    view.unmount()
  }
  // The item shows the same re-orchestration button when mounted on its own.
  const single = setup().queue()
  single.queue.value = queueValue()
  single.deviations.value = [deviation()]
  const singleCtx = setup({ queue: single.queue.value, deviations: single.deviations.value })
  const SingleKey = singleCtx.load('client/src/features/tasks/composables/useTaskQueue.ts').TaskQueueKey
  const SingleItem = singleCtx.load('client/src/features/tasks/components/QueueSessionItem.vue').default
  const singleQueue = singleCtx.queue()
  singleQueue.queue.value = single.queue.value
  singleQueue.deviations.value = single.deviations.value
  const item = mount(SingleItem, {
    session: singleQueue.queue.value.stages[0].sessions[0], stage: singleQueue.queue.value.stages[0], stageNumber: 1,
    state: { label: 'Нужна помощь', tone: 'progress', detail: 'Нужна помощь', attention: true, live: true },
    agents: [{ id: 'agent', name: 'Agent' }], steps: [{ id: 'p1', text: 'Implement', done: false }],
    selected: false, editable: false, orchestratorEnabled: true,
  }, SingleKey, singleQueue)
  try {
    await flush()
    button('Разобрать оркестратором', item.root).click()
    await flush()
    assert.ok(singleCtx.calls.some(call => call.method === 'orchestrate' && call.params.sessionId === 'step'))
  } finally { item.unmount() }
})

test('ExecutionQueue adds the closing review with the review agent from the settings', async () => {
  const ctx = setup()
  const queue = ctx.queue()
  queue.queue.value = queueValue({ stages: [] })
  const { TaskQueueKey } = ctx.load('client/src/features/tasks/composables/useTaskQueue.ts')
  const Queue = ctx.load('client/src/features/tasks/components/ExecutionQueue.vue').default
  const view = mount(Queue, {
    agents: [{ id: 'default-agent', name: 'Default' }, { id: 'review-agent', name: 'Reviewer' }],
    steps: [], selectedId: null, taskDone: false, planVersion: 1, reviewAgentId: 'review-agent',
  }, TaskQueueKey, queue)
  try {
    await flush()
    button('+ Ревью в конце очереди', view.root).click()
    await flush()
    const saved = ctx.calls.filter(call => call.method === 'saveQueue').at(-1)
    assert.ok(saved)
    assert.equal(saved.body.stages[0].sessions[0].kind, 'review')
    assert.equal(saved.body.stages[0].sessions[0].agentId, 'review-agent')
  } finally { view.unmount() }
})

test('ChatView offers the agent list in queue-orchestrator chats only where switching is allowed', async () => {
  const snapshots = reactive({})
  const agents = [
    { id: 'agent', name: 'Agent A', active: true },
    { id: 'agent2', name: 'Agent B', active: true },
    { id: 'hidden', name: 'Hidden', active: false },
  ]
  const store = {
    snapshots, connect: async () => {}, load: async () => {},
    put() {}, remove: async () => {}, fetchLimits: async () => {}, fetchAgentOptions: async () => {},
  }
  const empty = { props: ['text', 'live', 'sessionId', 'call', 'round', 'commands', 'busy', 'agentId', 'usage'], setup: () => () => h('div') }
  const SettingsBar = {
    name: 'AgentSettingsBar',
    props: ['policy', 'selects', 'locked', 'busy', 'agents', 'agent'],
    setup(props) {
      return () => h('div', {
        'data-test-settings': '1',
        'data-agents': props.agents ? props.agents.map(item => item.value).join(',') : 'none',
        'data-agent': props.agent ?? '',
      })
    },
  }
  const Composer = {
    props: ['commands', 'busy'], setup(_props, { expose }) { expose({ setText() {}, focus() {} }); return () => h('div') },
  }
  const mocks = {
    '../api': { agentChatEndpoints: { postAgentSessionsByIdByAction: async () => {}, deleteAgentSessionsByIdQueueByPromptId: async () => {} } },
    '../stores/sessions': { useChatStore: () => store, statusLabel: status => status, statusTone: () => 'neutral' },
    '../utils/interview': { answersMessage: () => [], clarifiedQuestions: () => new Map(), sentAnswers: () => new Map() },
    '../utils/agent-options': { agentSelects: () => [] },
    '../utils/commands': { mergeCommands: () => [] },
    '@features/agents': { useAgentsStore: () => ({ agents }), permissionPolicy: value => value },
    '@features/projects': { useProjectsStore: () => ({ byId: () => ({ kind: 'project' }) }) },
    '@shared/markdown': { MessageMarkdown: empty },
    '@shared/ui/AppButton.vue': { default: empty },
    '@shared/ui/AppEmptyState.vue': { default: empty },
    '@shared/ui/AppBadge.vue': { default: empty },
    '@shared/ui/icons': { IconChevronRight: empty, IconClose: empty },
    './ChatComposer.vue': { default: Composer },
    './ToolCallCard.vue': { default: empty },
    './InterviewCard.vue': { default: empty },
    './UsageMeter.vue': { default: empty },
    './AgentSettingsBar.vue': { default: SettingsBar },
  }
  const ChatView = loader(mocks, { ResizeObserver: global.ResizeObserver })('client/src/features/agent-chat/components/ChatView.vue').default
  const snapshotFor = (id, role) => ({
    session: {
      id, project_id: 'project', agent_id: 'agent', policy: 'read-only', role, status: 'ready', title: 'Чат', reason: '',
      metadata: {}, model: '',
    },
    events: [], permissions: [], queue: [], streaming: null, commands: [],
  })
  snapshots['orch'] = snapshotFor('orch', 'queue-orchestrator')
  snapshots['task'] = snapshotFor('task', 'task-chat')

  const orchestrated = mount(ChatView, { sessionId: 'orch' })
  try {
    await flush()
    const settings = orchestrated.root.querySelector('[data-test-settings]')
    assert.ok(settings)
    assert.equal(settings.getAttribute('data-agents'), 'agent,agent2')
  } finally { orchestrated.unmount() }

  const taskChat = mount(ChatView, { sessionId: 'task' })
  try {
    await flush()
    const settings = taskChat.root.querySelector('[data-test-settings]')
    assert.ok(settings)
    assert.equal(settings.getAttribute('data-agents'), 'none')
  } finally { taskChat.unmount() }
})

test('ChatView keeps picked model, plan and reasoning visible until the new session reports its own options', async () => {
  const snapshots = reactive({})
  const agentOptions = reactive({ agent: {
    modes: { currentModeId: 'default', availableModes: [{ id: 'default', name: 'Default' }, { id: 'plan', name: 'Plan' }] },
    configOptions: [
      { id: 'model', category: 'model', type: 'select', currentValue: 'probe-model', options: [{ value: 'probe-model', name: 'Probe Model' }, { value: 'chosen-model', name: 'Chosen Model' }] },
      { id: 'effort', category: 'thought_level', type: 'select', currentValue: 'low', options: [{ value: 'low', name: 'Low' }, { value: 'high', name: 'High' }] },
      { id: 'collaboration', category: 'collaboration_mode', type: 'select', currentValue: 'default', options: [{ value: 'default', name: 'Default' }, { value: 'plan', name: 'Plan' }] },
    ],
  } })
  const store = {
    snapshots, agentOptions, connect: async () => {}, load: async () => {},
    put() {}, remove: async () => {}, fetchLimits: async () => {}, fetchAgentOptions: async () => {},
  }
  const empty = { props: ['text', 'live', 'sessionId', 'call', 'round', 'commands', 'busy', 'agentId', 'usage'], setup: () => () => h('div') }
  let seen = []
  const SettingsBar = {
    name: 'AgentSettingsBar',
    props: ['policy', 'selects', 'locked', 'busy', 'agents', 'agent'],
    setup(props) { return () => { seen = props.selects; return h('div', { 'data-test-settings': '1' }) } },
  }
  const Composer = {
    props: ['commands', 'busy'], setup(_props, { expose }) { expose({ setText() {}, focus() {} }); return () => h('div') },
  }
  const mocks = {
    '../api': { agentChatEndpoints: { postAgentSessionsByIdByAction: async () => {}, deleteAgentSessionsByIdQueueByPromptId: async () => {} } },
    '../stores/sessions': { useChatStore: () => store, statusLabel: status => status, statusTone: () => 'neutral' },
    '../utils/interview': { answersMessage: () => [], clarifiedQuestions: () => new Map(), sentAnswers: () => new Map() },
    '../utils/commands': { mergeCommands: () => [] },
    '@features/agents': { useAgentsStore: () => ({ agents: [{ id: 'agent', name: 'Agent', active: true }] }), permissionPolicy: value => value },
    '@features/projects': { useProjectsStore: () => ({ byId: () => ({ kind: 'project' }) }) },
    '@shared/markdown': { MessageMarkdown: empty },
    '@shared/ui/AppButton.vue': { default: empty },
    '@shared/ui/AppEmptyState.vue': { default: empty },
    '@shared/ui/AppBadge.vue': { default: empty },
    '@shared/ui/icons': { IconChevronRight: empty, IconClose: empty },
    './ChatComposer.vue': { default: Composer },
    './ToolCallCard.vue': { default: empty },
    './InterviewCard.vue': { default: empty },
    './UsageMeter.vue': { default: empty },
    './AgentSettingsBar.vue': { default: SettingsBar },
  }
  const ChatView = loader(mocks, { ResizeObserver: global.ResizeObserver })('client/src/features/agent-chat/components/ChatView.vue').default
  const snapshot = {
    session: {
      id: 'new', project_id: 'project', agent_id: 'agent', policy: 'ask', role: 'chat', status: 'starting', title: 'Чат', reason: '', model: 'chosen-model',
      metadata: { preferredMode: 'plan', preferredConfig: { effort: 'high', collaboration: 'plan' } },
    },
    events: [], permissions: [], queue: [], streaming: null, commands: [],
  }
  snapshots.new = snapshot
  const picked = () => Object.fromEntries(seen.map(select => [select.kind === 'model' ? 'model' : select.category, select.current]))
  const view = mount(ChatView, { sessionId: 'new' })
  try {
    await flush()
    assert.deepEqual(picked(), { model: 'chosen-model', mode: 'plan', thought_level: 'high', collaboration_mode: 'plan' })
    const mode = seen.find(select => select.kind === 'mode')
    assert.ok(mode.options.some(option => option.value === '' && option.label === 'Автоматически'))
    // The agent may report its defaults before the chosen preferences are applied.
    snapshots.new.session.metadata = {
      preferredMode: 'plan', preferredConfig: { effort: 'high', collaboration: 'plan' },
      modes: { currentModeId: 'default', availableModes: [{ id: 'default', name: 'Default' }, { id: 'plan', name: 'Plan' }] },
      configOptions: [
        { id: 'model', category: 'model', type: 'select', currentValue: 'chosen-model', options: [{ value: 'chosen-model', name: 'Chosen Model' }] },
        { id: 'effort', category: 'thought_level', type: 'select', currentValue: 'low', options: [{ value: 'low', name: 'Low' }, { value: 'high', name: 'High' }] },
        { id: 'collaboration', category: 'collaboration_mode', type: 'select', currentValue: 'default', options: [{ value: 'default', name: 'Default' }, { value: 'plan', name: 'Plan' }] },
      ],
    }
    await flush()
    assert.deepEqual(picked(), { model: 'chosen-model', mode: 'plan', thought_level: 'high', collaboration_mode: 'plan' })
    assert.equal(seen.find(select => select.kind === 'mode').options.some(option => option.value === ''), false, 'reported options replace the cached ones')
    // Once the chat has messages, the values reported by the session win.
    snapshots.new.events.push({ seq: 1, session_id: 'new', type: 'user', payload: { text: 'Привет' } })
    snapshots.new.session.metadata = {
      ...snapshots.new.session.metadata,
      preferredMode: 'plan',
      modes: { currentModeId: 'default', availableModes: [{ id: 'default', name: 'Default' }, { id: 'plan', name: 'Plan' }] },
      configOptions: snapshots.new.session.metadata.configOptions.map(option => option.id === 'effort' ? { ...option, currentValue: 'low' } : option),
    }
    await flush()
    assert.deepEqual(picked(), { model: 'chosen-model', mode: 'default', thought_level: 'low', collaboration_mode: 'default' })
  } finally { view.unmount() }
})
