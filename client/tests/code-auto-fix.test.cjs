const test = require('node:test')
const assert = require('node:assert/strict')
const { parseHTML } = require('linkedom')
const { window } = parseHTML('<html><body></body></html>')
for (const key of ['window', 'document', 'HTMLElement', 'SVGElement', 'Element', 'Node']) global[key] = window[key]
const { createApp, h, reactive, ref, nextTick } = require('vue')
const { createPinia, setActivePinia } = require('pinia')
const { loader } = require('./client-test-loader.cjs')

const flush = async () => { await nextTick(); await new Promise(resolve => setTimeout(resolve, 0)); await nextTick() }
const button = (root, label) => { const result = [...root.querySelectorAll('button')].find(item => item.textContent.trim() === label); assert.ok(result, label); return result }
const plain = value => JSON.parse(JSON.stringify(value))

function stubs() {
  const Button = { inheritAttrs: false, setup(_, { attrs, slots }) { return () => h('button', attrs, slots.default?.()) } }
  const Input = { inheritAttrs: false, props: ['modelValue', 'label'], emits: ['update:modelValue'],
    setup(props, { emit, attrs }) { return () => h('input', { ...attrs, 'aria-label': props.label ?? attrs['aria-label'], value: props.modelValue ?? '', onInput: event => emit('update:modelValue', event.target.value) }) } }
  const Switch = { inheritAttrs: false, props: ['modelValue', 'label'], emits: ['update:modelValue'],
    setup(props, { emit, slots }) { return () => h('label', [h('input', { type: 'checkbox', checked: props.modelValue, onChange: event => emit('update:modelValue', event.target.checked) }), slots.default?.()]) } }
  const Segmented = { props: ['modelValue', 'options', 'label'], emits: ['update:modelValue'],
    setup(props, { emit }) { return () => h('div', { role: 'group', 'aria-label': props.label }, (props.options ?? []).map(option => h('button', { type: 'button', 'data-value': option.value, onClick: () => emit('update:modelValue', option.value) }, option.label))) } }
  const Select = { props: ['modelValue', 'options', 'label'], emits: ['update:modelValue'],
    setup(props, { emit }) { return () => h('select', { 'aria-label': props.label, 'data-model': String(props.modelValue), onChange: event => emit('update:modelValue', event.target.value) },
      (props.options ?? []).map(option => h('option', { value: option.value, selected: option.value === props.modelValue }, option.label))) } }
  return { Button, Input, Switch, Segmented, Select }
}

test('auto-fix form initializes from Git settings and emits a complete payload', async () => {
  const emitted = []
  const { Button, Input, Switch, Segmented, Select } = stubs()
  const load = loader({
    '@shared/ui/AppButton.vue': { default: Button },
    '@shared/ui/AppInput.vue': { default: Input },
    '@shared/ui/AppSwitch.vue': { default: Switch },
    '@shared/ui/AppSegmented.vue': { default: Segmented },
    '@shared/ui/AppSelect.vue': { default: Select },
    '@features/agents': { useAgentsStore: () => ({ agents: [{ id: 'fixer', name: 'Фиксер', active: true }, { id: 'other', name: 'Другой', active: true }] }) },
    '@features/agent-chat': {
      useChatStore: () => reactive({ agentOptions: {}, fetchAgentOptions: async () => undefined }),
      modelAndEffort: () => ({ models: [{ value: 'model-a', label: 'Model A' }], efforts: [{ value: 'high', label: 'High' }] }),
    },
    '../api': { gitApi: { settings: async () => ({
      code_review_auto_fix: true,
      code_review_auto_fix_iterations: 3,
      code_review_auto_fix_target: 'fixer',
      fixer_agent_id: 'fixer',
      fixer_agent_model: 'model-a',
      fixer_agent_effort: 'high',
      fixer_agent_policy: 'allow-edits',
    }) } },
  })
  const Component = load('client/src/features/code/components/AutoFixConfigForm.vue').default
  const state = reactive({ value: null })
  const root = document.createElement('div'); document.body.append(root)
  const app = createApp({ render: () => h(Component, {
    projectId: 'project', modelValue: state.value,
    'onUpdate:modelValue': value => { state.value = value; emitted.push(plain(value)) },
  }) })
  app.mount(root)
  try {
    await flush()
    const toggle = root.querySelector('input[type="checkbox"]')
    assert.ok(toggle.checked === true || toggle.getAttribute('checked') !== null)
    assert.equal(root.querySelector('input[type="number"]').value, '3')
    assert.ok(button(root, 'Новый агент'))
    assert.equal(root.querySelector('[aria-label="Агент"]')?.getAttribute('data-model'), 'fixer')
    assert.equal(root.querySelector('[aria-label="Модель"]')?.getAttribute('data-model'), 'model-a')
    assert.equal(root.querySelector('[aria-label="Рассуждения"]')?.getAttribute('data-model'), 'high')
    assert.equal(root.querySelector('[aria-label="Права"]')?.getAttribute('data-model'), 'allow-edits')
    assert.deepEqual(emitted.at(-1), {
      target: 'new', agent_id: 'fixer', model: 'model-a', effort: 'high', policy: 'allow-edits',
      enabled: true, iterations: 3, session_mode: 'reuse',
    })

    const iterations = root.querySelector('input[type="number"]')
    iterations.value = '2'; iterations.dispatchEvent(new window.Event('input')); await flush()
    assert.equal(emitted.at(-1).iterations, 2)
    button(root, 'Настроить по итерациям').click(); await flush()
    assert.equal(root.querySelectorAll('.afc-per-row').length, 2)
    assert.equal(emitted.at(-1).per_iteration.length, 2)
    assert.deepEqual(emitted.at(-1).per_iteration[0], { target: 'new', agent_id: 'fixer', model: 'model-a', effort: 'high', policy: 'allow-edits' })

    const mode = root.querySelector('[aria-label="Режим сессии"]')
    mode.querySelector('[data-value="fresh"]').click(); await flush()
    assert.equal(emitted.at(-1).session_mode, 'fresh')
    assert.equal(emitted.at(-1).target, 'new')

    const policy = root.querySelector('[aria-label="Права"]')
    policy.querySelector('[value="ask"]').selected = true
    policy.value = 'ask'
    policy.dispatchEvent(new window.Event('change')); await flush()
    assert.equal(emitted.at(-1).policy, 'ask')
    assert.equal(emitted.at(-1).per_iteration[0].policy, 'ask')

    const rowTarget = root.querySelector('[aria-label="Итерация 2: куда отправлять"]')
    rowTarget.querySelector('[value="work"]').selected = true
    rowTarget.value = 'work'
    rowTarget.dispatchEvent(new window.Event('change')); await flush()
    assert.equal(emitted.at(-1).per_iteration[1].target, 'work')
    assert.equal(emitted.at(-1).per_iteration[0].target, 'new')
  } finally { app.unmount(); root.remove() }
})

test('NewWork sends review_auto_fix built from effective Git settings', async () => {
  const captured = {}
  const { Button, Input, Switch, Segmented, Select } = stubs()
  const Textarea = { inheritAttrs: false, props: ['modelValue'], emits: ['update:modelValue'],
    setup(props, { emit }) { return () => h('textarea', { value: props.modelValue, onInput: event => emit('update:modelValue', event.target.value) }) } }
  const Empty = { render: () => null }
  const Picker = { emits: ['change'], setup(_, { emit }) { emit('change', { agent_id: 'reviewer', model: '', effort: '', config: {} }); return () => h('div', 'reviewer') } }
  const settings = {
    auto_review: true,
    code_review_auto_fix: true,
    code_review_auto_fix_iterations: 2,
    code_review_auto_fix_target: 'fixer',
    fixer_agent_id: 'fixer', fixer_agent_model: 'model-a', fixer_agent_effort: 'high', fixer_agent_policy: 'ask',
  }
  const mocks = {
    '@core/composables/useDraft': { useDraft: (_key, init) => ref(init()) },
    '@shared/ui': { AppSegmented: Segmented, AppSwitch: Switch },
    '@shared/ui/AppInput.vue': { default: Input }, '@shared/ui/AppTextarea.vue': { default: Textarea },
    '@shared/ui/AppSelect.vue': { default: Select }, '@shared/ui/AppButton.vue': { default: Button },
    '@shared/ui/FormField.vue': { default: Empty },
    '@features/agent-chat': {
      AgentSettingsBar: Empty, ReviewAgentBar: Picker, SuggestMenu: Empty,
      useMentionFiles: () => ({ suggestions: ref([]), loading: ref(false), search() {}, clear() {} }),
      useAgentLaunchOptions: () => ({ resolvedSelects: ref([]), state: ref(''), launch: () => ({ model: '', mode: '', config: {} }), pick() {}, retry() {} }),
      useChatStore: () => reactive({ agentOptions: {}, fetchAgentOptions: async () => undefined }),
      modelAndEffort: () => ({ models: [{ value: 'model-a', label: 'Model A' }], efforts: [{ value: 'high', label: 'High' }] }),
    },
    '@features/agents': { useAgentsStore: () => ({ agents: [{ id: 'fixer', name: 'Фиксер', active: true }, { id: 'reviewer', name: 'Ревьюер', active: true }] }) },
    '@features/branch-review': { branchReviewEndpoints: { getProjectsByProjectIdBranchReviewSkills: async () => [] } },
    '../api': { workApi: { errand: async (projectId, body) => { captured.projectId = projectId; captured.body = body; return { task: { id: 'task' } } } },
      gitApi: { settings: async () => settings }, codeEndpoints: {} },
    '../stores/work': { useWorkStore: () => ({ entries: [] }) },
    './WhereToWork.vue': { default: { props: ['modelValue'], setup() { return () => h('div', 'where') } } },
  }
  const load = loader(mocks, { localStorage: { getItem: () => null, setItem() {} } })
  const AutoFixConfigForm = load('client/src/features/code/components/AutoFixConfigForm.vue').default
  mocks['@features/code'] = { gitApi: { settings: async () => settings }, AutoFixConfigForm }
  const Component = load('client/src/features/tasks/components/NewWork.vue').default
  const root = document.createElement('div'); document.body.append(root)
  const app = createApp(Component, {
    project: { id: 'project', kind: 'project' }, members: [], agents: [{ id: 'agent', name: 'Исполнитель', active: true }], defaultAgentId: 'agent',
  })
  app.mount(root)
  try {
    await flush(); await flush()
    const title = root.querySelector('input[aria-label="Описание"]')
    title.value = 'Сделать'; title.dispatchEvent(new window.Event('input', { bubbles: true })); await flush()
    assert.match(root.textContent, /Автоматически исправлять замечания ревью/)
    root.querySelector('form').dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }))
    await flush()
    assert.deepEqual(plain(captured.body.review_auto_fix), {
      target: 'new', agent_id: 'fixer', model: 'model-a', effort: 'high', policy: 'ask',
      enabled: true, iterations: 2, session_mode: 'reuse',
    })
  } finally { app.unmount(); root.remove() }
})

test('code store keeps auto_fix from current and code_review_updated events', async () => {
  setActivePinia(createPinia())
  const handlers = new Set()
  const events = {
    onServerEvent(handler) { handlers.add(handler); return () => handlers.delete(handler) },
    subscribeCodeProject() { return () => {} },
  }
  const initial = { review_id: 'review', iteration: 1, max_iterations: 2, phase: 'reviewing' }
  const updated = { review_id: 'review', iteration: 2, max_iterations: 2, phase: 'fixing', fixer_session_id: 'fixer' }
  const snapshot = { repository: { head: 'head', branch: 'main' }, review: { id: 'review', status: 'open' }, auto_fix: initial,
    items: [], messages: [], rounds: [], file_views: [], other_reviews: [], running_other_reviews: [], agent_working: false, head_changed: false }
  const codeApi = { repository: async () => snapshot.repository, changes: async () => [], stats: async () => ({}), files: async () => [], tree: async () => [] }
  const codeReviewsApi = { current: async () => snapshot }
  const { useCodeStore } = loader({
    '@core/api/events': events, '../events': events,
    '../api': { codeApi, codeReviewsApi },
  })('client/src/features/code/stores/code.ts')
  const store = useCodeStore()
  try {
    await store.start('p')
    assert.deepEqual(plain(store.autoFix), initial)
    assert.equal(store.current.auto_fix.phase, 'reviewing')
    for (const handler of handlers) handler({ type: 'code_review_updated', projectId: 'p', reviewId: 'review', autoFix: updated })
    assert.deepEqual(plain(store.autoFix), updated)
    assert.equal(store.current.auto_fix.phase, 'fixing')
    for (const handler of handlers) handler({ type: 'code_review_updated', projectId: 'p', reviewId: 'other', autoFix: { ...updated, phase: 'error' } })
    assert.equal(store.autoFix.phase, 'fixing', 'other reviews do not replace the current cycle state')
  } finally { store.stop() }
})

test('AgentReview shows the auto-fix cycle, passes auto_fix on start and stops the whole cycle', async () => {
  const started = [], stopped = []
  const { Button, Input, Switch, Segmented, Select } = stubs()
  const code = reactive({ readOnly: false, openedReviewId: null, workspaceId: 'workspace', repository: { head: 'head' }, changes: [],
    rounds: [], review: null, agentWorking: false, autoFix: null, current: null, refresh: async () => {},
    stopAgent: async id => { stopped.push(id) } })
  const git = reactive({ branches: [], baseRef: '', settings: null })
  const chats = reactive({ sessions: [], put() {} })
  const AgentBar = { emits: ['change'], setup(_, { emit }) { emit('change', { agent_id: 'reviewer', model: 'model', effort: 'high', config: {}, policy: 'allow-edits' }); return () => h('div', 'reviewer') } }
  const Form = { props: ['modelValue', 'projectId'], emits: ['update:modelValue'], setup(_, { emit }) {
    return () => h('button', { type: 'button', onClick: () => emit('update:modelValue', {
      enabled: true, iterations: 2, target: 'new', session_mode: 'reuse', agent_id: 'fixer', policy: 'ask',
    }) }, 'set-auto-fix')
  } }
  const load = loader({
    '@shared/ui/AppButton.vue': { default: Button }, '@shared/ui/AppSelect.vue': { default: Select },
    '@shared/ui/AppTextarea.vue': { default: { props: ['modelValue'], emits: ['update:modelValue'], setup: props => () => h('textarea', { value: props.modelValue }) } },
    '@shared/ui/AppSwitch.vue': { default: Switch }, '@shared/ui/AppSegmented.vue': { default: Segmented }, '@shared/ui/AppInput.vue': { default: Input },
    '@features/agent-chat': { AdditionalReviewers: { emits: ['change'], setup: () => () => h('div') }, ReviewAgentBar: AgentBar,
      ReviewAgentControls: { render: () => null }, useChatStore: () => chats, statusLabel: status => status },
    '@features/agents': { useAgentsStore: () => ({ agents: [{ id: 'reviewer', name: 'Ревьюер' }, { id: 'fixer', name: 'Фиксер' }] }) },
    '@features/branch-review': { branchReviewEndpoints: { getProjectsByProjectIdBranchReviewSkills: async () => [] } },
    '../stores/context': { useCodeContext: () => code, useGitContext: () => git },
    '../api': { codeEndpoints: {
      previewAgentReview: async () => ({ base: '123456789', files: ['a.ts'], branch: 'feature' }),
      startAgentReview: async input => { started.push(plain(input)); return { id: 'session', agent_id: 'reviewer', role: 'task-reviewer', status: 'thinking', metadata: { task_review_items: [] }, reason: '' } },
    } },
    './AutoFixConfigForm.vue': { default: Form },
  })
  const Component = load('client/src/features/code/components/AgentReview.vue').default
  const root = document.createElement('div'); document.body.append(root)
  const app = createApp(Component, { projectId: 'project', journal: '' }); app.mount(root)
  try {
    await flush()
    button(root, '🤖 Ревью агентом').click(); await flush()
    button(root, 'set-auto-fix').click(); await flush()
    button(root, 'Начать проверку').click(); await flush()
    assert.equal(started.length, 1)
    assert.deepEqual(plain(started[0].body.auto_fix), { enabled: true, iterations: 2, target: 'new', session_mode: 'reuse', agent_id: 'fixer', policy: 'ask' })

    code.review = { id: 'review' }
    code.autoFix = { review_id: 'review', iteration: 1, max_iterations: 2, phase: 'reviewing' }
    await flush()
    assert.match(root.textContent, /Итерация 1 из 2 · Ревью/)
    code.autoFix = { review_id: 'review', iteration: 1, max_iterations: 2, phase: 'fixing', fixer_session_id: 'fixer' }
    await flush()
    assert.match(root.textContent, /Итерация 1 из 2 · Исправляет агент…/)
    assert.equal(root.querySelector('[data-auto-fix-progress]').getAttribute('data-phase'), 'fixing')
    button(root, 'Остановить').click(); await flush()
    assert.deepEqual(stopped, ['review'])
    code.autoFix = { review_id: 'review', iteration: 2, max_iterations: 2, phase: 'needs_decision', reason: 'Есть спорные замечания' }
    await flush()
    assert.match(root.textContent, /Нужно решение/)
    assert.match(root.textContent, /Есть спорные замечания/)
    code.autoFix = { review_id: 'review', iteration: 2, max_iterations: 2, phase: 'error', reason: 'Сбой' }
    await flush()
    assert.match(root.textContent, /Ошибка/)
    assert.equal(root.querySelector('[data-auto-fix-progress]').getAttribute('data-phase'), 'error')
    code.autoFix = { review_id: 'review', iteration: 2, max_iterations: 2, phase: 'stopped' }
    await flush()
    assert.match(root.textContent, /Остановлено/)
  } finally { app.unmount(); root.remove() }
})
