const test = require('node:test')
const assert = require('node:assert/strict')
const { parseHTML } = require('linkedom')
const { window } = parseHTML('<html><body></body></html>')
for (const key of ['window', 'document', 'HTMLElement', 'SVGElement', 'Element', 'Node']) global[key] = window[key]
const { createApp, h, reactive, ref, computed, nextTick } = require('vue')
const { loader } = require('./client-test-loader.cjs')

const Button = { inheritAttrs: false, setup(_, { attrs, slots }) { return () => h('button', attrs, slots.default?.()) } }
const Select = { props: ['modelValue', 'options', 'label', 'disabled'], emits: ['update:modelValue'],
  setup(props, { emit }) { return () => h('select', { 'aria-label': props.label, disabled: props.disabled,
    onChange: event => emit('update:modelValue', event.target.value) }, props.options.map(option => h('option', { value: option.value, selected: props.modelValue === option.value }, option.label))) } }
const Empty = { render: () => null }
const flush = async () => { await nextTick(); await new Promise(resolve => setTimeout(resolve, 0)); await nextTick() }
const button = (root, label) => { const result = [...root.querySelectorAll('button')].find(b => b.textContent === label); assert.ok(result, label); return result }
const hasButton = (root, label) => [...root.querySelectorAll('button')].some(b => b.textContent === label)

const ReviewAgentControls = loader({
  '@shared/ui/AppButton.vue': { default: Button }, './UsageMeter.vue': { default: Empty },
})('client/src/features/agent-chat/components/ReviewAgentControls.vue').default

function agentReviewMocks({ code, chats, git, pick, run, skills = [{ id: 'skill', title: 'Skill', origin: 'direct' }] }) {
  return {
    '@shared/ui/AppButton.vue': { default: Button }, '@shared/ui/AppSelect.vue': { default: Select }, '@shared/ui/BranchSelect.vue': { default: Select },
    '@shared/ui/AppTextarea.vue': { default: { props: ['modelValue'], emits: ['update:modelValue'], setup(props, { emit }) { return () => h('textarea', { value: props.modelValue, onInput: event => emit('update:modelValue', event.target.value) }) } } },
    '@shared/markdown': { MessageMarkdown: { props: ['text'], setup: props => () => h('div', props.text) } },
    '@features/agent-chat': {
      AdditionalReviewers: { setup: () => () => null },
      ReviewAgentBar: { emits: ['change'], setup(_, { emit }) { emit('change', pick); return () => h('div', 'Read-only reviewer') } },
      ReviewAgentControls, useChatStore: () => chats, statusLabel: status => 'status:' + status,
    },
    '@features/agents': { useAgentsStore: () => ({ agents: [{ id: 'reviewer', name: 'Ревьюер' }, { id: 'other', name: 'Другой' }] }) },
    '@features/branch-review': { branchReviewEndpoints: { getProjectsByProjectIdBranchReviewSkills: async () => skills } },
    '../stores/context': { useCodeContext: () => code, useGitContext: () => git },
    '../api': { codeEndpoints: { previewAgentReview: async () => ({ base: '123456789', files: ['a.ts'], branch: 'feature' }), startAgentReview: run } },
  }
}

test('task review collapses its card at once and shows the working agent while preparing', async () => {
  let finish
  const launch = new Promise(resolve => { finish = resolve })
  const runs = []
  const code = reactive({ readOnly: false, openedReviewId: null, workspaceId: 'workspace', repository: { head: 'head' }, changes: [],
    rounds: [], review: null, agentWorking: false, refresh: async () => {}, stopAgent: async () => {} })
  const git = reactive({ branches: [], baseRef: '' })
  const chats = reactive({ sessions: [], put(session) { const index = this.sessions.findIndex(s => s.id === session.id); if (index >= 0) this.sessions[index] = session; else this.sessions.push(session) } })
  const pick = { agent_id: 'reviewer', model: 'model', effort: 'high', config: {} }
  const load = loader(agentReviewMocks({ code, chats, git, pick, run: async () => null }))
  const Component = load('client/src/features/code/components/AgentReview.vue').default
  const work = {
    preferred: { agent_id: 'reviewer', model: 'model', effort: 'high' },
    reviewers: [{ agent_id: 'reviewer', model: 'model', effort: 'high', skill_id: 'skill', context: '' }],
    context: '',
    run: body => {
      runs.push(body)
      return launch.then(ok => {
        if (!ok) return false
        chats.put({ id: 'session', project_id: 'project', task_id: 'task', agent_id: 'reviewer', model: 'model', title: '', status: 'starting',
          reason: '', policy: 'read-only', role: 'task-reviewer', metadata: { task_review_skill: { title: 'Skill' }, code_review_range: { mode: 'task' } } })
        code.rounds.push({ id: 'round', session_id: 'session' })
        return true
      })
    },
  }
  const root = document.createElement('div'); document.body.append(root)
  const journal = ref('')
  const app = createApp({ render: () => h(Component, { projectId: 'project', defaultAgentId: 'agent', work, journal: journal.value, 'onUpdate:journal': value => { journal.value = value } }) })
  app.mount(root)
  try {
    await flush()
    button(root, '🤖 Ревью агентом').click(); await flush()
    assert.match(root.textContent, /Read-only reviewer/)
    button(root, 'Начать проверку').click(); await flush()
    assert.doesNotMatch(root.textContent, /Read-only reviewer/, 'the setup card collapses immediately')
    assert.match(root.textContent, /Ревьюер/)
    assert.match(root.textContent, /Skill/)
    assert.match(root.textContent, /Агент проверяет код…/)
    assert.equal(hasButton(root, 'Остановить'), false, 'no stop before a real session exists')
    assert.equal(hasButton(root, 'Журнал'), false)
    assert.equal(runs.length, 1)
    assert.equal(runs[0].mode, 'task')
    assert.equal(runs[0].agent_id, 'reviewer')
    assert.equal(runs[0].skill_id, 'skill')
    finish(true); await flush(); await flush()
    assert.match(root.textContent, /Агент проверяет код…/)
    assert.doesNotMatch(root.textContent, /Подключается/, 'preparing a real session still reads as active work')
    assert.ok(hasButton(root, 'Остановить'))
    assert.ok(hasButton(root, 'Журнал'))
  } finally { app.unmount(); root.remove() }
})

test('a failed task review launch reopens the card', async () => {
  let finish
  const launch = new Promise(resolve => { finish = resolve })
  const code = reactive({ readOnly: false, openedReviewId: null, workspaceId: 'workspace', repository: { head: 'head' }, changes: [],
    rounds: [], review: null, agentWorking: false, refresh: async () => {}, stopAgent: async () => {} })
  const git = reactive({ branches: [], baseRef: '' })
  const chats = reactive({ sessions: [], put() {} })
  const pick = { agent_id: 'reviewer', model: 'model', effort: 'high', config: {} }
  const load = loader(agentReviewMocks({ code, chats, git, pick, run: async () => null }))
  const Component = load('client/src/features/code/components/AgentReview.vue').default
  const work = {
    preferred: { agent_id: 'reviewer', model: 'model', effort: 'high' },
    reviewers: [{ agent_id: 'reviewer', model: 'model', effort: 'high', skill_id: 'skill', context: '' }],
    context: '',
    run: () => launch,
  }
  const root = document.createElement('div'); document.body.append(root)
  const app = createApp({ render: () => h(Component, { projectId: 'project', defaultAgentId: 'agent', work, journal: '' }) })
  app.mount(root)
  try {
    await flush()
    button(root, '🤖 Ревью агентом').click(); await flush()
    button(root, 'Начать проверку').click(); await flush()
    assert.doesNotMatch(root.textContent, /Read-only reviewer/)
    finish(false); await flush()
    assert.match(root.textContent, /Read-only reviewer/, 'the form comes back after a refused launch')
    assert.ok(hasButton(root, 'Начать проверку'))
  } finally { app.unmount(); root.remove() }
})

function planReviewHarness({ launch }) {
  const calls = []
  const state = {
    reviews: ref([]), detail: ref(null), selected: ref(''), error: ref(''), busy: ref(false),
    refresh: async () => {}, setClosed: async () => {}, isClosing: () => false,
    counts: computed(() => ({})),
    async run(operation) {
      if (this.busy.value) return false
      this.busy.value = true; this.error.value = ''
      try { this.detail.value = await operation(); return true }
      catch (cause) { this.error.value = cause instanceof Error ? cause.message : String(cause); return false }
      finally { this.busy.value = false }
    },
  }
  const api = {
    list: async () => state.reviews.value,
    detail: async () => state.detail.value,
    skills: async () => [{ id: 'skill', title: 'Skill', origin: 'direct' }],
    launch: async (...args) => { calls.push(args); return launch() },
    recipients: async () => ({ sessions: [] }),
    decision: async () => state.detail.value, close: async () => state.detail.value, edit: async () => state.detail.value,
    discuss: async () => state.detail.value, message: async () => state.detail.value, send: async () => state.detail.value,
  }
  const chats = reactive({ sessions: [], put() {} })
  const load = loader({
    '@shared/ui/AppButton.vue': { default: Button }, '@shared/ui/AppSelect.vue': { default: Select }, '@shared/ui/AppModal.vue': { default: Empty },
    '@shared/ui/AppClosedItemsToggle.vue': { default: Empty }, '@shared/ui/AppClosedItemNotice.vue': { default: Empty },
    '@shared/markdown': { MessageMarkdown: { props: ['text'], setup: props => () => h('div', props.text) } },
    '@shared/utils/errorText': { errorText: cause => cause instanceof Error ? cause.message : String(cause) },
    '@core/composables/useRemarkVisibility': { useRemarkVisibility: () => ({ preference: reactive({ showClosed: false }), hiddenCount: ref(0), visible: () => true, reveal() {}, notice: () => '' }) },
    '@features/agents': { useAgentsStore: () => ({ agents: [{ id: 'agent', name: 'Test Agent' }] }) },
    '@features/agent-chat': {
      agentChatEndpoints: {}, useChatStore: () => chats, ChatView: Empty,
      ChatComposer: { setup(_, { expose }) { expose({ content: () => [], clear() {} }); return () => null } },
      ReviewAgentControls,
    },
    '../../plan-review/usePlanReview': { usePlanReview: () => state },
    '../../plan-review/api': { planReviewApi: api },
    './RemarkCard.vue': { default: Empty }, './AgentPicker.vue': { default: Empty },
  })
  const Panel = load('client/src/features/tasks/components/plan-review/PlanReviewPanel.vue').default
  const root = document.createElement('div'); document.body.append(root)
  const app = createApp({ render: () => h(Panel, { projectId: 'p', taskId: 't', defaultAgentId: 'agent', locked: false, readonly: false }) })
  app.mount(root)
  return { root, app, state, calls }
}

test('plan review collapses its setup card and shows the working reviewer while preparing', async () => {
  let finish
  const launch = new Promise(resolve => { finish = resolve })
  const { root, app, calls } = planReviewHarness({ launch: () => launch })
  try {
    await flush()
    button(root, 'Запустить ревью').click(); await flush()
    assert.equal(root.querySelector('.setup'), null, 'the setup card is gone at once')
    assert.equal(hasButton(root, 'Запустить ревью'), false)
    assert.match(root.textContent, /Test Agent/)
    assert.match(root.textContent, /Skill/)
    assert.match(root.textContent, /Ревью выполняется…/)
    assert.equal(hasButton(root, 'Остановить'), false)
    assert.equal(hasButton(root, 'Журнал'), false)
    assert.equal(calls.length, 1)
    assert.equal(calls[0][2].agent_id, 'agent')
    assert.equal(calls[0][2].skill_id, 'skill')
    finish({ review: { id: 'r1', round: 1, status: 'open', session_id: null, plan_version: 1, skill_id: 'skill', overview: '', coverage: [] }, remarks: [] })
    await flush(); await flush()
    assert.equal(root.querySelector('.setup'), null, 'a finished launch keeps the card closed')
    assert.ok(root.querySelector('.phase'), 'the real review phase takes over')
  } finally { app.unmount(); root.remove() }
})

test('a failed plan review launch reopens its setup card', async () => {
  const { root, app, state } = planReviewHarness({ launch: async () => { throw new Error('Нет изменений для ревью') } })
  try {
    await flush()
    button(root, 'Запустить ревью').click(); await flush()
    assert.equal(root.querySelector('.setup') !== null, true, 'the card returns after a refused launch')
    assert.match(root.textContent, /Нет изменений для ревью/)
    assert.ok(hasButton(root, 'Запустить ревью'))
    assert.equal(state.busy.value, false)
  } finally { app.unmount(); root.remove() }
})
