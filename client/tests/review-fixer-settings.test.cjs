const { test } = require('node:test')
const assert = require('node:assert/strict')
const { parseHTML } = require('linkedom')
const { window } = parseHTML('<html><body></body></html>')
for (const key of ['window', 'document', 'HTMLElement', 'SVGElement', 'Element', 'Node']) global[key] = window[key]
Object.defineProperty(window.HTMLElement.prototype, Symbol.toStringTag, { value: 'HTMLElement' })
global.getComputedStyle = window.getComputedStyle = () => ({ transitionDelay: '0s', transitionDuration: '0s', animationDelay: '0s', animationDuration: '0s' })
global.requestAnimationFrame = callback => setTimeout(callback, 0)
global.cancelAnimationFrame = clearTimeout
const { createApp, h, nextTick, reactive, ref, effectScope } = require('vue')
const { loader } = require('./client-test-loader.cjs')

const flush = async () => { await Promise.resolve(); await nextTick(); await new Promise(resolve => setTimeout(resolve, 0)); await nextTick() }
const plain = value => value == null ? value : JSON.parse(JSON.stringify(value))

test('review and fixer choices read their own settings and fixer falls back to review', async () => {
  let values = {
    review_agent_id: 'reviewer', review_agent_model: 'review-model', review_agent_effort: 'low',
    fixer_agent_id: '', fixer_agent_model: '', fixer_agent_effort: '', fixer_agent_policy: 'ask',
    git_agent_id: 'git-agent', git_agent_model: 'git-model', git_agent_effort: 'medium',
    conflict_agent_id: '', conflict_agent_model: '', conflict_agent_effort: '',
  }
  const load = loader({ '../api': { projectsEndpoints: { gitSettings: async () => ({ values }) } } })
  const { useReviewAgentChoice } = load('client/src/features/projects/composables/useReviewAgentChoice.ts')
  const projectId = ref('project'), purpose = ref('review')
  const scope = effectScope()
  const { choice, loaded } = scope.run(() => useReviewAgentChoice(() => projectId.value, () => purpose.value))
  try {
    await flush()
    assert.equal(loaded.value, true)
    assert.deepEqual(plain(choice.value), { agentId: 'reviewer', model: 'review-model', effort: 'low', policy: '' })

    purpose.value = 'fixer'
    await flush()
    assert.deepEqual(plain(choice.value), { agentId: 'reviewer', model: 'review-model', effort: 'low', policy: 'ask' })

    values = { ...values, fixer_agent_id: 'fixer', fixer_agent_model: 'fixer-model', fixer_agent_effort: 'high', fixer_agent_policy: 'allow-all' }
    purpose.value = 'review'
    await flush()
    purpose.value = 'fixer'
    await flush()
    assert.deepEqual(plain(choice.value), { agentId: 'fixer', model: 'fixer-model', effort: 'high', policy: 'allow-all' })

    values = { ...values, conflict_agent_id: '', conflict_agent_model: '', conflict_agent_effort: '' }
    purpose.value = 'conflict'
    await flush()
    assert.deepEqual(plain(choice.value), { agentId: 'git-agent', model: 'git-model', effort: 'medium', policy: '' })

    values = { ...values, conflict_agent_id: 'conflict', conflict_agent_model: 'conflict-model', conflict_agent_effort: 'high' }
    purpose.value = 'review'
    await flush()
    purpose.value = 'conflict'
    await flush()
    assert.deepEqual(plain(choice.value), { agentId: 'conflict', model: 'conflict-model', effort: 'high', policy: '' })

    values = { review_agent_id: '', fixer_agent_id: '', fixer_agent_policy: '', git_agent_id: '', conflict_agent_id: '' }
    purpose.value = 'review'
    await flush()
    purpose.value = 'fixer'
    await flush()
    assert.equal(choice.value, null)
    purpose.value = 'conflict'
    await flush()
    assert.equal(choice.value, null)
  } finally {
    scope.stop()
  }
})

const Select = {
  props: ['modelValue', 'options', 'label', 'prefix', 'heading', 'size', 'popupMaxWidth'],
  emits: ['update:modelValue'],
  setup(props, { emit }) {
    return () => h('select', {
      'data-prefix': props.prefix ?? '',
      'data-value': props.modelValue ?? '',
      onChange: event => {
        const value = [...event.target.querySelectorAll('option')].find(option => option.selected)?.getAttribute('value') ?? event.target.value
        emit('update:modelValue', value)
      },
    }, (props.options ?? []).map(option => h('option', { value: option.value, selected: option.value === props.modelValue }, option.label)))
  },
}
const Button = { inheritAttrs: false, setup(_, { attrs, slots }) { return () => h('button', attrs, slots.default?.()) } }
const Checkbox = {
  inheritAttrs: false,
  props: ['modelValue'],
  emits: ['update:modelValue'],
  setup(props, { emit, slots }) {
    return () => h('label', [
      h('input', { type: 'checkbox', checked: !!props.modelValue, onChange: () => emit('update:modelValue', !props.modelValue) }),
      slots.default?.(),
    ])
  },
}
const Empty = { render: () => null }

function fieldMocks(options = {}) {
  return {
    '@shared/ui/AppSelect.vue': { default: Select },
    '@shared/ui/AppButton.vue': { default: Button },
    '@shared/ui/AppSwitch.vue': { default: Empty },
    '@features/agents': { useAgentsStore: () => ({ agents: [{ id: 'reviewer', name: 'Ревьюер' }, { id: 'fixer', name: 'Фиксер' }], load: async () => {} }) },
    '@features/agent-chat': {
      useChatStore: () => ({ agentOptions: {}, fetchAgentOptions: async () => {} }),
      modelAndEffort: () => ({ models: options.models ?? [], efforts: options.efforts ?? [] }),
      POLICIES: [{ value: 'ask', label: 'Спрашивать' }, { value: 'allow-edits', label: 'Разрешать правки' }, { value: 'allow-all', label: 'Всё можно' }],
      POLICY_HEADING: 'Что разрешено',
    },
  }
}

async function mountFields(props, options) {
  const emitted = []
  const load = loader(fieldMocks(options))
  const Component = load('client/src/features/projects/components/GitAgentFields.vue').default
  const root = document.createElement('div')
  document.body.append(root)
  const app = createApp({ render: () => h(Component, { ...props, 'onUpdate:modelValue': value => emitted.push(value) }) })
  app.mount(root)
  await flush()
  return { root, emitted, unmount() { app.unmount(); root.remove() } }
}

async function selectOption(select, value) {
  select.querySelector(`option[value="${value}"]`).selected = true
  select.dispatchEvent(new window.Event('change'))
  await flush()
}

test('settings have separate review and fixer agent fields with fixer permissions', async () => {
  const review = await mountFields({ kind: 'review', modelValue: {}, inherited: {}, fallback: 'Агент по умолчанию' })
  try {
    assert.match(review.root.textContent, /Агент для ревью/)
    assert.match(review.root.textContent, /Разбирает МР и ветки/)
    assert.doesNotMatch(review.root.textContent, /Выполняет ваши замечания/)
    assert.equal(review.root.querySelector('select[data-prefix="Разрешения"]'), null)
    const agent = review.root.querySelector('select')
    agent.querySelector('option[value="reviewer"]').selected = true
    agent.dispatchEvent(new window.Event('change'))
    await flush()
    assert.deepEqual(plain(review.emitted.at(-1)), { review_agent_id: 'reviewer', review_agent_model: '', review_agent_effort: '' })
  } finally {
    review.unmount()
  }

  const fixer = await mountFields({ kind: 'fixer', modelValue: {}, inherited: {}, fallback: 'Как агент для ревью' })
  try {
    assert.match(fixer.root.textContent, /Агент для правок/)
    assert.match(fixer.root.textContent, /Выполняет ваши замечания/)
    assert.match(fixer.root.textContent, /Сейчас: Как агент для ревью/)
    const policy = fixer.root.querySelector('select[data-prefix="Разрешения"]')
    assert.ok(policy)
    assert.equal(policy.querySelector('option[value=""]').textContent, 'По умолчанию: без вопросов')
    policy.querySelector('option[value="ask"]').selected = true
    policy.dispatchEvent(new window.Event('change'))
    await flush()
    assert.deepEqual(plain(fixer.emitted.at(-1)), { fixer_agent_policy: 'ask' })
    const agent = fixer.root.querySelector('select')
    agent.querySelector('option[value="fixer"]').selected = true
    agent.dispatchEvent(new window.Event('change'))
    await flush()
    assert.deepEqual(plain(fixer.emitted.at(-1)), { fixer_agent_id: 'fixer', fixer_agent_model: '', fixer_agent_effort: '' })
  } finally {
    fixer.unmount()
  }

  const owned = await mountFields({ kind: 'fixer', modelValue: { fixer_agent_policy: 'ask' }, inherited: {}, fallback: 'Как агент для ревью' })
  try {
    const reset = [...owned.root.querySelectorAll('button')].find(button => button.textContent.trim() === 'сбросить')
    assert.ok(reset)
    reset.click()
    await flush()
    assert.deepEqual(plain(owned.emitted.at(-1)), {})
  } finally {
    owned.unmount()
  }

  const fixerOptions = await mountFields({
    kind: 'fixer',
    modelValue: { fixer_agent_id: 'fixer', fixer_agent_model: '', fixer_agent_effort: '' },
    inherited: {}, fallback: 'Как агент для ревью',
  }, { models: [{ value: 'fixer-model', label: 'Fixer Model' }], efforts: [{ value: 'high', label: 'High' }] })
  try {
    const model = fixerOptions.root.querySelector('select[data-prefix="Модель"]')
    const effort = fixerOptions.root.querySelector('select[data-prefix="Рассуждения"]')
    assert.ok(model)
    assert.ok(effort)
    await selectOption(model, 'fixer-model')
    assert.deepEqual(plain(fixerOptions.emitted.at(-1)), {
      fixer_agent_id: 'fixer', fixer_agent_model: 'fixer-model', fixer_agent_effort: '',
    })
    await selectOption(effort, 'high')
    assert.deepEqual(plain(fixerOptions.emitted.at(-1)), {
      fixer_agent_id: 'fixer', fixer_agent_model: '', fixer_agent_effort: 'high',
    })
  } finally {
    fixerOptions.unmount()
  }
})

test('project review settings show both agents, migrate legacy permissions and save the fixer fields', async () => {
  const saved = []
  const project = {
    id: 'project', kind: 'project', group_id: null,
    git_settings: {
      review_agent_id: 'reviewer', review_agent_model: 'review-model', review_agent_effort: 'low',
      review_agent_policy: 'ask',
    },
  }
  const inherited = {
    review_agent_id: 'global-review', review_agent_model: '', review_agent_effort: '',
    fixer_agent_id: '', fixer_agent_model: '', fixer_agent_effort: '', fixer_agent_policy: '',
  }
  const load = loader({
    ...fieldMocks(),
    '@features/branch-review': { branchReviewEndpoints: { getProjectsByProjectIdBranchReviewSkills: async () => [] } },
    '@core/api/events': { onServerEvent: () => () => {} },
    '@features/code': { codeEndpoints: { getProjectsByProjectIdGitBranches: async () => [] } },
    '@shared/ui/SaveStatus.vue': { default: Empty },
    '@shared/utils/errorText': { errorText: cause => String(cause) },
    '@core/stores/app': { useAppStore: () => ({ toast() {} }) },
    '../api': { projectsEndpoints: {
      gitSettings: async () => ({ values: inherited, sources: { fixer_agent_id: 'global' } }),
      getProjectsGitDefaults: async () => ({ own: {}, values: inherited, sources: { fixer_agent_id: 'default' } }),
      getProjectsByIdHostMembers: async () => [],
    } },
    '../stores/projects': { useProjectsStore: () => ({
      byId: id => id === project.id ? project : null,
      update: async (id, value) => { saved.push({ id, value }) },
    }) },
    './GitSettingsFields.vue': { default: Empty },
  })
  const Component = load('client/src/features/projects/components/ProjectGitPanel.vue').default
  const root = document.createElement('div')
  document.body.append(root)
  const app = createApp(Component, { projectId: 'project', section: 'review-agent' })
  app.mount(root)
  let mounted = true
  await flush()
  try {
    assert.deepEqual([...root.querySelectorAll('.ga-label')].map(label => label.textContent), ['Агент для ревью', 'Агент для правок'])
    const fixer = root.querySelectorAll('.git-agent')[1]
    assert.match(fixer.textContent, /Сейчас: Как агент для ревью/)
    const policy = fixer.querySelector('select[data-prefix="Разрешения"]')
    assert.equal(policy.getAttribute('data-value'), 'ask')
    await selectOption(policy, 'allow-all')
    app.unmount(); mounted = false
    await flush()
    await flush()
    assert.equal(saved.length, 1)
    assert.equal(saved[0].id, 'project')
    assert.deepEqual(plain(saved[0].value.git_settings), {
      review_agent_id: 'reviewer', review_agent_model: 'review-model', review_agent_effort: 'low',
      fixer_agent_policy: 'allow-all',
    })
  } finally {
    if (mounted) app.unmount()
    root.remove()
  }
})

test('ReviewPanel uses the fixer settings for its fixer agent pickers', async () => {
  const bars = []
  const PickBar = {
    props: ['label', 'projectId', 'fallbackAgentId', 'purpose', 'expanded', 'disabled', 'readOnly', 'preferred'],
    emits: ['change'],
    setup(props) { bars.push({ ...props }); return () => h('div', { class: 'mock-bar' }, props.label ?? '') },
  }
  const code = reactive({
    readOnly: false, openedReviewId: null, openedReview: null, review: null, projectId: 'project',
    items: [], messages: [], rounds: [], agentWorking: false,
  })
  const agent = reactive({
    session: null, work: null, workChat: null, planned: null, ownFixer: false, sending: false,
    busy: false, awaiting: false, permissions: [], focusItem: null, setup: null, error: '', stopping: false,
  })
  const load = loader({
    '@core/composables/useDraft': { useDraft: (_key, init) => ref(init()) },
    '@core/stores/remark-visibility': { useRemarkVisibilityStore: () => reactive({ showClosed: false }) },
    '@core/stores/drafts': { useDraftsStore: () => ({ clearPrefix() {} }) },
    '@core/stores/app': { useAppStore: () => ({ toast() {} }) },
    '@shared/ui/AppErrorNotice.vue': { default: Empty },
    '@shared/ui/AppClosedItemsToggle.vue': { default: Empty },
    '@shared/ui/AppButton.vue': { default: Button },
    '@shared/ui/AppTabs.vue': { default: Empty },
    '@shared/ui/AppSegmented.vue': { default: Empty },
    '@features/agents': { permissionPolicy: value => value, useAgentsStore: () => ({ agents: [] }) },
    '@features/agent-chat': { ChatView: Empty, ReviewAgentBar: PickBar, UsageMeter: Empty, statusLabel: status => status },
    '@features/projects': { useReviewAgentChoice: () => ({ choice: ref(null), loaded: ref(true) }) },
    '../stores/code': { useCodeStore: () => code },
    '../stores/review-agent': { useReviewAgentStore: () => agent },
    '../utils/accepted': { isSendable: () => false },
    '../utils/thread': { STATE_ORDER: {}, threadState: () => 'waiting' },
    './AgentReview.vue': { default: Empty },
    './RecentReviews.vue': { default: Empty },
    './FinishReview.vue': { default: Empty },
    './ItemComposer.vue': { default: Empty },
    './ItemView.vue': { default: Empty },
  })
  const Component = load('client/src/features/code/components/ReviewPanel.vue').default
  const root = document.createElement('div')
  document.body.append(root)
  const app = createApp(Component, { projectId: 'project', origin: { type: 'project', id: 'project' }, defaultAgentId: 'default-agent' })
  app.mount(root)
  await flush()
  try {
    assert.ok(bars.length >= 1)
    assert.ok(bars.every(bar => bar.purpose === 'fixer'))
    assert.equal(bars[0].label, 'Агент для правок')
    agent.setup = { ids: null }
    await flush()
    assert.ok(bars.length >= 2)
    assert.ok(bars.every(bar => bar.purpose === 'fixer'))
  } finally {
    app.unmount()
    root.remove()
  }
})

test('global review settings show and save the fixer agent separately', async () => {
  const saved = []
  const loadFields = loader(fieldMocks())
  const GitAgentFields = loadFields('client/src/features/projects/components/GitAgentFields.vue').default
  const loadSettingsFields = loader({
    ...fieldMocks(),
    '@shared/ui': { AppButton: Button, AppCheckbox: Checkbox, AppChip: Empty, AppInput: Empty, AppTextarea: Empty },
    '@shared/ui/MemberPicker.vue': { default: Empty },
    '@shared/ui/BranchSelect.vue': { default: Empty },
    '@features/finish': { finishScenarioLabels: {} },
  })
  const GitSettingsFields = loadSettingsFields('client/src/features/projects/components/GitSettingsFields.vue').default
  const projectsEndpoints = {
    getProjectsGitDefaults: async () => ({ own: {}, values: {}, sources: {} }),
    putProjectsGitDefaults: async ({ body }) => { saved.push(body); return { own: body, values: body, sources: {} } },
  }
  const load = loader({
    '@features/projects': { projectsEndpoints, GitAgentFields, GitSettingsFields, CodeReviewAutoFixFields: Empty, PreparationReviewBehaviorFields: Empty },
    '@core/stores/app': { useAppStore: () => ({ toast() {} }) },
    '@shared/ui/SaveStatus.vue': { default: Empty },
    '@shared/utils/errorText': { errorText: cause => String(cause) },
  })
  const Component = load('client/src/features/settings/components/GlobalGitAgent.vue').default
  const root = document.createElement('div')
  document.body.append(root)
  const app = createApp(Component, { section: 'review' })
  app.mount(root)
  await flush()
  try {
    assert.deepEqual([...root.querySelectorAll('.ga-label')].map(label => label.textContent), ['Агент для ревью', 'Агент для правок'])
    const fixer = root.querySelectorAll('.git-agent')[1]
    await selectOption(fixer.querySelector('select[data-prefix="Разрешения"]'), 'ask')
    await flush()
    assert.deepEqual(plain(saved[0]), { fixer_agent_policy: 'ask' })
    assert.match(root.textContent, /Автоматически ревьюить поручения/)
    const autoReview = root.querySelector('input[type="checkbox"]')
    assert.ok(autoReview)
    autoReview.dispatchEvent(new window.Event('change'))
    await flush()
    assert.deepEqual(plain(saved[1]), { fixer_agent_policy: 'ask', auto_review: true })
  } finally {
    app.unmount()
    root.remove()
  }
})
