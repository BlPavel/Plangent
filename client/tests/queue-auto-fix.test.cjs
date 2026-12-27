const test = require('node:test')
const assert = require('node:assert/strict')
const { parseHTML } = require('linkedom')
const { window } = parseHTML('<html><body></body></html>')
for (const key of ['window', 'document', 'HTMLElement', 'SVGElement', 'Element', 'Node']) global[key] = window[key]
Object.defineProperty(window.HTMLElement.prototype, Symbol.toStringTag, { value: 'HTMLElement' })
global.getComputedStyle = window.getComputedStyle = () => ({ transitionDelay: '0s', transitionDuration: '0s', animationDelay: '0s', animationDuration: '0s' })
global.requestAnimationFrame = callback => setTimeout(callback, 0)
global.cancelAnimationFrame = clearTimeout
window.HTMLElement.prototype.scrollIntoView = function () {}
window.HTMLElement.prototype.getBoundingClientRect = () => ({ left: 0, right: 300, top: 10, bottom: 30, width: 300, height: 20 })
const { createApp, h, reactive, ref, nextTick } = require('vue')
const { webcrypto } = require('node:crypto')
const { loader } = require('./client-test-loader.cjs')

const flush = async (rounds = 3) => {
  for (let i = 0; i < rounds; i++) {
    await new Promise(resolve => setTimeout(resolve, 0))
    await nextTick()
  }
}
const clone = value => JSON.parse(JSON.stringify(value))

function setup(initialQueue, options = {}) {
  const calls = []
  let storedQueue = clone(initialQueue)
  const tasksEndpoints = {
    getQueue: async () => clone(storedQueue),
    saveQueue: async ({ params, body }) => {
      calls.push({ method: 'saveQueue', params, body: clone(body) })
      storedQueue = { ...storedQueue, ...clone(body) }
      return clone(storedQueue)
    },
    deviations: async () => [],
  }
  const app = {
    currentProject: { id: 'project', default_agent_id: 'agent' },
    currentTask: { id: 'task', key: 'TASK-1', status: 'in_progress' },
    toast() {}, confirm: async () => true,
  }
  const chatStore = {
    sessions: [],
    agentOptions: {},
    fetchAgentOptions: async id => { chatStore.agentOptions[id] = { models: [], efforts: [] } },
  }
  const Form = {
    props: ['modelValue', 'projectId', 'defaultAgentId', 'settings', 'disabled'],
    emits: ['update:modelValue'],
    setup(props, { emit }) {
      return () => h('div', {
        'data-test-auto-fix': '1',
        'data-current': JSON.stringify(props.modelValue ?? null),
        'data-settings': JSON.stringify(props.settings ?? null),
      }, [
        h('button', {
          type: 'button',
          onClick: () => emit('update:modelValue', clone(options.config ?? {})),
        }, 'save-review-auto-fix'),
      ])
    },
  }
  const mocks = {
    '../api': { tasksEndpoints },
    '@core/stores/app': { useAppStore: () => app },
    '@features/agent-chat': {
      useChatStore: () => chatStore,
      modelAndEffort: () => ({ models: [], efforts: [] }),
    },
    '@features/code': { AutoFixConfigForm: Form },
    '@features/projects': {
      projectsEndpoints: {
        gitSettings: async () => ({ values: options.settings ?? {} }),
      },
    },
    '@features/branch-review': { branchReviewEndpoints: { getProjectsByProjectIdBranchReviewSkills: async () => [] } },
    '@shared/markdown': { DocumentLinksKey: Symbol('document-links') },
    'vue-router': { useRouter: () => ({ push() {} }) },
  }
  const load = loader(mocks, { crypto: webcrypto })
  const queueModule = load('client/src/features/tasks/composables/useTaskQueue.ts')
  return { load, calls, queueModule, queue: () => queueModule.useTaskQueue(ref('project'), ref('task')) }
}

function mount(Component, props, key, queue, handlers = {}) {
  const root = document.createElement('div')
  document.body.appendChild(root)
  const app = createApp({ render: () => h(Component, { ...props, ...handlers }) })
  if (key && queue) app.provide(key, queue)
  app.mount(root)
  return { root, unmount: () => { app.unmount(); root.remove() } }
}

test('ExecutionQueue saves reviewAutoFix with policies and per-iteration picks, and marks repeated review stages', async () => {
  const config = {
    enabled: true, iterations: 2, target: 'new', session_mode: 'reuse',
    agent_id: 'fixer', model: 'model-a', effort: 'high', policy: 'ask',
    per_iteration: [
      { target: 'new', agent_id: 'fixer', policy: 'allow-edits' },
      { target: 'work', agent_id: 'other', policy: 'ask' },
    ],
  }
  const initial = {
    projectId: 'project', taskId: 'task', status: 'idle', stageIndex: 0, pauseRequested: false, updatedAt: '',
    stages: [
      {
        id: 'review-stage', pauseAfter: false,
        sessions: [{ id: 'rv1', kind: 'review', agentId: 'agent', queueMode: 'execute', permissionPolicy: 'ask', status: 'queued' }],
      },
      {
        id: 'repeat-stage', pauseAfter: false,
        reviewAutoFix: { enabled: true, iterations: 3, target: 'new', policy: 'ask' },
        sessions: [{ id: 'rv2', kind: 'review', reviewIteration: 2, agentId: 'agent', queueMode: 'execute', permissionPolicy: 'ask', status: 'queued' }],
      },
    ],
  }
  const ctx = setup(initial, {
    config,
    settings: { code_review_auto_fix: true, code_review_auto_fix_iterations: 3, fixer_agent_id: 'fixer' },
  })
  const queue = ctx.queue()
  queue.queue.value = clone(initial)
  const { TaskQueueKey } = ctx.queueModule
  const Queue = ctx.load('client/src/features/tasks/components/ExecutionQueue.vue').default
  const view = mount(Queue, {
    agents: [{ id: 'agent', name: 'Agent' }],
    steps: [], selectedId: null, taskDone: false, planVersion: 1,
    orchestratorDefaults: { enabled: false }, orchestratorEnabled: false,
  }, TaskQueueKey, queue)
  try {
    await flush()
    assert.equal(view.root.querySelectorAll('[data-stage-auto-fix]').length, 2)
    assert.match(view.root.querySelector('[data-stage-auto-fix]').textContent, /Автоисправление после ревью/)
    const form = view.root.querySelector('[data-test-auto-fix]')
    assert.ok(form)
    assert.match(form.getAttribute('data-settings'), /code_review_auto_fix/)
    assert.equal(view.root.querySelector('[data-review-iteration]').textContent.trim(), 'Итерация 2/3')
    assert.equal(ctx.calls.filter(call => call.method === 'saveQueue').length, 0)

    const save = [...view.root.querySelectorAll('button')].find(button => button.textContent.trim() === 'save-review-auto-fix')
    save.click()
    await flush()
    const saved = ctx.calls.filter(call => call.method === 'saveQueue').at(-1)
    assert.ok(saved)
    assert.deepEqual(saved.body.stages[0].reviewAutoFix, config)
    assert.equal(saved.body.stages[0].reviewAutoFix.policy, 'ask')
    assert.equal(saved.body.stages[0].reviewAutoFix.per_iteration[0].policy, 'allow-edits')
    assert.equal(saved.body.stages[0].reviewAutoFix.per_iteration[1].policy, 'ask')
    assert.equal(saved.body.stages[1].id, 'repeat-stage')
    assert.equal(saved.body.stages[1].reviewAutoFix.iterations, 3)
  } finally { view.unmount() }
})

test('QueueSessionItem renders review_fix steps with their statuses and opens the fixer chat', async () => {
  const initial = {
    projectId: 'project', taskId: 'task', status: 'running', stageIndex: 0, pauseRequested: false, updatedAt: '',
    stages: [{ id: 'fix-stage', pauseAfter: false, sessions: [] }],
  }
  const ctx = setup(initial)
  const queue = ctx.queue()
  queue.queue.value = clone(initial)
  const { TaskQueueKey } = ctx.queueModule
  const { sessionState } = ctx.load('client/src/features/tasks/utils/queue-status.ts')
  const Item = ctx.load('client/src/features/tasks/components/QueueSessionItem.vue').default
  const session = reactive({
    id: 'fix1', kind: 'review_fix', status: 'running', reviewIteration: 2,
    agentId: 'fixer-agent', queueMode: 'execute', permissionPolicy: 'ask', sessionId: 'fixer-chat',
  })
  const props = reactive({
    session,
    stage: { id: 'fix-stage', pauseAfter: false, sessions: [session] },
    stageNumber: 1,
    state: sessionState(session),
    agents: [{ id: 'fixer-agent', name: 'Fixer Agent' }],
    steps: [],
    selected: false,
    editable: false,
    orchestratorEnabled: false,
  })
  const selected = []
  const view = mount(Item, props, TaskQueueKey, queue, { onSelect: () => selected.push(true) })
  try {
    await flush()
    assert.match(view.root.textContent, /Fixer Agent/)
    assert.match(view.root.textContent, /Исправление ревью/)
    assert.match(view.root.textContent, /Исправляет замечания ревью · итерация 2/)
    const chat = [...view.root.querySelectorAll('button')].find(button => button.textContent.trim() === 'Чат исправителя')
    assert.ok(chat)
    chat.click()
    await flush()
    assert.deepEqual(selected, [true])

    for (const [status, label] of [
      ['running', 'Выполняется'],
      ['orchestrating', 'Оркестратор'],
      ['waiting_for_developer', 'Нужна помощь'],
      ['complete', 'Готово'],
      ['failed', 'Ошибка'],
    ]) {
      session.status = status
      session.reason = status === 'failed' ? 'Сбой исправителя' : undefined
      props.state = sessionState(session, status === 'running' ? { status: 'thinking' } : undefined)
      await flush()
      assert.match(view.root.textContent, /Исправление ревью/)
      assert.match(view.root.textContent, new RegExp(label))
      assert.equal(view.root.querySelector('.session').getAttribute('data-session-kind'), 'review_fix')
    }
  } finally { view.unmount() }
})
