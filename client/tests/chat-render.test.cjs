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
const { createApp, h, nextTick, onUpdated, reactive } = require('vue')
const { loader } = require('./client-test-loader.cjs')

const flush = async () => { await nextTick(); await nextTick() }

test('ChatView memoizes committed rows while an answer streams and a tool call updates', async () => {
  const snapshots = reactive({})
  const store = {
    snapshots, connect: async () => {}, load: async () => {},
    put() {}, remove: async () => {}, fetchLimits: async () => {}, fetchAgentOptions: async () => {},
  }
  const updates = []
  const Markdown = {
    name: 'MessageMarkdown',
    props: ['text', 'live', 'basePath'],
    setup(props) {
      onUpdated(() => updates.push(props.text))
      return () => h('div', { class: 'md-test' }, props.text)
    },
  }
  const Card = {
    name: 'ToolCallCard',
    props: ['call'],
    setup(props) {
      onUpdated(() => updates.push('card:' + props.call.toolCallId + ':' + props.call.status))
      return () => h('div', { class: 'card-test' }, props.call.status ?? '')
    },
  }
  const Empty = { props: ['text', 'live', 'sessionId', 'call', 'round', 'commands', 'busy', 'agentId', 'usage', 'projectId', 'workspaceId', 'draftKey'], setup: () => () => h('div') }
  const mocks = {
    '../api': { agentChatEndpoints: { postAgentSessionsByIdByAction: async () => {}, deleteAgentSessionsByIdQueueByPromptId: async () => {} } },
    '../stores/sessions': { useChatStore: () => store, statusLabel: status => status, statusTone: () => 'neutral' },
    '../utils/interview': { answersMessage: () => [], clarifiedQuestions: () => new Map(), sentAnswers: () => new Map() },
    '../utils/agent-options': { agentSelects: () => [] },
    '../utils/commands': { mergeCommands: () => [] },
    '@features/agents': { useAgentsStore: () => ({ agents: [] }), permissionPolicy: value => value },
    '@features/projects': { useProjectsStore: () => ({ byId: () => ({ kind: 'project' }) }) },
    '@shared/markdown': { MessageMarkdown: Markdown },
    '@shared/ui/AppButton.vue': { default: Empty },
    '@shared/ui/AppEmptyState.vue': { default: Empty },
    '@shared/ui/AppBadge.vue': { default: Empty },
    '@shared/ui/icons': { IconChevronRight: Empty, IconClose: Empty },
    './ChatComposer.vue': { default: { props: ['commands', 'busy'], setup: (_p, { expose }) => { expose({ setText() {}, focus() {} }); return () => h('div') } } },
    './ToolCallCard.vue': { default: Card },
    './InterviewCard.vue': { default: Empty },
    './UsageMeter.vue': { default: Empty },
    './AgentSettingsBar.vue': { default: Empty },
  }
  const ChatView = loader(mocks, { ResizeObserver: global.ResizeObserver })('client/src/features/agent-chat/components/ChatView.vue').default
  const snapshot = {
    session: { id: 'session', project_id: 'project', agent_id: 'agent', policy: 'ask', role: 'chat', status: 'thinking', title: 'Чат', reason: '', metadata: {}, model: '' },
    events: [
      { seq: 1, session_id: 'session', type: 'assistant', payload: { text: 'locked' } },
      { seq: 2, session_id: 'session', type: 'tool_call', payload: { toolCallId: 'c1', title: 'Read', status: 'pending' } },
      { seq: 3, session_id: 'session', type: 'tool_call', payload: { toolCallId: 'c2', title: 'Search', status: 'pending' } },
    ],
    permissions: [], queue: [], streaming: null, commands: [],
  }
  snapshots.session = snapshot
  const snap = snapshots.session
  const root = document.createElement('div')
  document.body.append(root)
  const app = createApp({ render: () => h(ChatView, { sessionId: 'session' }) })
  app.mount(root)
  try {
    await flush()
    assert.match(root.textContent, /locked/)
    updates.length = 0

    snap.streaming = { type: 'assistant', text: 'Let' }
    await flush()
    snap.streaming.text = 'Let me check'
    await flush()
    assert.deepEqual(updates, ['Let me check'], 'streaming repaints only its own markdown')

    updates.length = 0
    snap.events.push({ seq: 4, session_id: 'session', type: 'tool_call_update', payload: { toolCallId: 'c1', status: 'completed' } })
    await flush()
    assert.deepEqual(updates, ['card:c1:completed'], 'a tool update repaints only its tool card')

    updates.length = 0
    snap.streaming = null
    await flush()
    snap.events.push({ seq: 5, session_id: 'session', type: 'assistant', payload: { text: 'Final' } })
    await flush()
    assert.ok(root.textContent.includes('Final'))
    assert.deepEqual(updates, [], 'committed existing rows stay memoized when a message is appended')
  } finally {
    app.unmount(); root.remove()
  }
})

test('ChatView opens a long conversation on its latest page and reveals earlier rows on demand', async () => {
  const snapshots = reactive({})
  const store = {
    snapshots, connect: async () => {}, load: async () => {},
    put() {}, remove: async () => {}, fetchLimits: async () => {}, fetchAgentOptions: async () => {},
  }
  const Button = { inheritAttrs: false, props: ['disabled', 'variant', 'size', 'type', 'icon', 'block', 'start', 'pressed'], setup: (props, { attrs, slots }) => () => h('button', { ...attrs, disabled: props.disabled, onClick: attrs.onClick }, slots.default?.()) }
  const Empty = { props: ['text', 'live', 'sessionId', 'call', 'round', 'commands', 'busy', 'agentId', 'usage', 'projectId', 'workspaceId', 'draftKey'], setup: () => () => h('div') }
  const Markdown = { props: ['text', 'live', 'basePath'], setup: props => () => h('div', { class: 'md-test' }, props.text) }
  const mocks = {
    '../api': { agentChatEndpoints: { postAgentSessionsByIdByAction: async () => {}, deleteAgentSessionsByIdQueueByPromptId: async () => {} } },
    '../stores/sessions': { useChatStore: () => store, statusLabel: status => status, statusTone: () => 'neutral' },
    '../utils/interview': { answersMessage: () => [], clarifiedQuestions: () => new Map(), sentAnswers: () => new Map() },
    '../utils/agent-options': { agentSelects: () => [] },
    '../utils/commands': { mergeCommands: () => [] },
    '@features/agents': { useAgentsStore: () => ({ agents: [] }), permissionPolicy: value => value },
    '@features/projects': { useProjectsStore: () => ({ byId: () => ({ kind: 'project' }) }) },
    '@shared/markdown': { MessageMarkdown: Markdown },
    '@shared/ui/AppButton.vue': { default: Button },
    '@shared/ui/AppEmptyState.vue': { default: Empty },
    '@shared/ui/AppBadge.vue': { default: Empty },
    '@shared/ui/icons': { IconChevronRight: Empty, IconClose: Empty },
    './ChatComposer.vue': { default: { props: ['commands', 'busy'], setup: (_p, { expose }) => { expose({ setText() {}, focus() {} }); return () => h('div') } } },
    './ToolCallCard.vue': { default: Empty },
    './InterviewCard.vue': { default: Empty },
    './UsageMeter.vue': { default: Empty },
    './AgentSettingsBar.vue': { default: Empty },
  }
  const ChatView = loader(mocks, { ResizeObserver: global.ResizeObserver })('client/src/features/agent-chat/components/ChatView.vue').default
  snapshots.session = {
    session: { id: 'session', project_id: 'project', agent_id: 'agent', policy: 'ask', role: 'chat', status: 'ready', title: 'Чат', reason: '', metadata: {}, model: '' },
    events: Array.from({ length: 150 }, (_, index) => ({ seq: index + 1, session_id: 'session', type: 'assistant', payload: { text: 'm' + index } })),
    permissions: [], queue: [], streaming: null, commands: [],
  }
  const root = document.createElement('div')
  document.body.append(root)
  const app = createApp({ render: () => h(ChatView, { sessionId: 'session' }) })
  app.mount(root)
  try {
    await flush()
    assert.equal(root.querySelectorAll('.chat-row').length, 120)
    assert.equal(root.querySelector('.earlier button')?.textContent, 'Показать более ранние сообщения (30)')
    assert.ok(root.textContent.includes('m149'))
    root.querySelector('.earlier button').click()
    await flush()
    assert.equal(root.querySelectorAll('.chat-row').length, 150)
    assert.equal(root.querySelector('.earlier'), null)
    assert.ok(root.textContent.includes('m0'))
  } finally {
    app.unmount(); root.remove()
  }
})

test('ToolCallCard serializes raw output only when its body is opened', async () => {
  let stringified = 0
  const raw = { toJSON() { stringified += 1; return { ok: true } } }
  const Empty = { inheritAttrs: false, props: ['disabled', 'variant', 'size', 'icon', 'block', 'start', 'pressed'], setup: (props, { attrs, slots }) => () => h('button', { ...attrs, disabled: props.disabled, onClick: attrs.onClick }, slots.default?.()) }
  const ToolCallCard = loader({
    '@shared/ui/AppButton.vue': { default: Empty },
    '@shared/ui/icons': { IconChevronRight: Empty },
  }, {})('client/src/features/agent-chat/components/ToolCallCard.vue').default
  const root = document.createElement('div')
  document.body.append(root)
  const app = createApp({ render: () => h(ToolCallCard, { call: { toolCallId: 't', title: 'Run', status: 'completed', rawOutput: raw, content: [] } }) })
  app.mount(root)
  try {
    await flush()
    assert.equal(stringified, 0)
    root.querySelector('button').click()
    await flush()
    assert.equal(stringified, 1)
    assert.match(root.textContent, /"ok": true/)
  } finally {
    app.unmount(); root.remove()
  }
})
