const test = require('node:test')
const assert = require('node:assert/strict')
const { parseHTML } = require('linkedom')
const { window } = parseHTML('<html><body></body></html>')
for (const key of ['window', 'document', 'HTMLElement', 'SVGElement', 'Element', 'Node']) global[key] = window[key]
const { createApp, h, ref, nextTick } = require('vue')
const { loader } = require('./client-test-loader.cjs')
const flush = async () => { await nextTick(); await new Promise(resolve => setTimeout(resolve, 0)); await nextTick() }
const button = (root, label) => { const result = [...root.querySelectorAll('button')].find(b => b.textContent.trim() === label); assert.ok(result, label); return result }

test('NewWork configures several errand reviewers, each with their own skill and context', async () => {
  const captured = {}
  const Button = { inheritAttrs: false, setup(_, { attrs, slots }) { return () => h('button', attrs, slots.default?.()) } }
  const Input = { inheritAttrs: false, props: ['modelValue'], emits: ['update:modelValue'],
    setup(props, { emit, attrs }) { return () => h('input', { ...attrs, value: props.modelValue, onInput: event => emit('update:modelValue', event.target.value) }) } }
  const Textarea = { inheritAttrs: false, props: ['modelValue'], emits: ['update:modelValue'],
    setup(props, { emit, attrs }) { return () => h('textarea', { ...attrs, value: props.modelValue, onInput: event => emit('update:modelValue', event.target.value) }) } }
  const Select = { props: ['modelValue', 'options', 'label', 'disabled'], emits: ['update:modelValue'],
    setup(props, { emit }) { return () => h('select', { 'aria-label': props.label, disabled: props.disabled, onChange: event => {
      const value = [...event.target.querySelectorAll('option')].find(option => option.selected)?.getAttribute('value') ?? event.target.value
      emit('update:modelValue', value)
    } }, (props.options ?? []).map(option => h('option', { value: option.value, selected: option.value === props.modelValue }, option.label))) } }
  const Empty = { render: () => null }
  let pickerCount = 0
  const Picker = { emits: ['change'], setup(_, { emit }) {
    const agent_id = pickerCount++ === 0 ? 'reviewer' : 'second'
    emit('change', { agent_id, model: agent_id === 'reviewer' ? 'review-model' : '', effort: agent_id === 'reviewer' ? 'high' : '', config: {} })
    return () => h('div', agent_id)
  } }
  const load = loader({
    '@core/composables/useDraft': { useDraft: (_key, init) => ref(init()) },
    '@shared/ui': { AppSegmented: Empty, AppSwitch: Empty },
    '@shared/ui/AppInput.vue': { default: Input },
    '@shared/ui/AppTextarea.vue': { default: Textarea },
    '@shared/ui/AppSelect.vue': { default: Select },
    '@shared/ui/AppButton.vue': { default: Button },
    '@shared/ui/FormField.vue': { default: Empty },
    '@features/agent-chat': {
      AgentSettingsBar: Empty, ReviewAgentBar: Picker, SuggestMenu: Empty,
      useMentionFiles: () => ({ suggestions: ref([]), loading: ref(false), search() {}, clear() {} }),
      useAgentLaunchOptions: () => ({ resolvedSelects: ref([]), state: ref(''), launch: () => ({ model: '', mode: '', config: {} }), pick() {}, retry() {} }),
    },
    '@features/branch-review': { branchReviewEndpoints: { getProjectsByProjectIdBranchReviewSkills: async () => [
      { id: 'skill', title: 'Skill', origin: 'direct' }, { id: 'default-skill', title: 'Default', is_default: true },
    ] } },
    '@features/code': { gitApi: { settings: async () => ({ auto_review: true }) } },
    '../api': { workApi: { errand: async (projectId, body) => { captured.projectId = projectId; captured.body = body; return { task: { id: 'task' } } } } },
    '../stores/work': { useWorkStore: () => ({ entries: [] }) },
    './WhereToWork.vue': { default: { props: ['modelValue'], setup() { return () => h('div', 'where') } } },
  }, { localStorage: { getItem: () => null, setItem() {} } })
  const Component = load('client/src/features/tasks/components/NewWork.vue').default
  const root = document.createElement('div'); document.body.append(root)
  const app = createApp({ render: () => h(Component, {
    project: { id: 'project', kind: 'project' }, members: [], agents: [{ id: 'agent', name: 'Исполнитель', active: true }], defaultAgentId: 'agent',
  }) }); app.mount(root)
  try {
    await flush()
    const title = root.querySelector('input[aria-label="Описание"]')
    title.value = 'Поправить вёрстку'; title.dispatchEvent(new window.Event('input', { bubbles: true })); await flush()
    assert.equal(root.querySelectorAll('.nw-reviewer').length, 1)
    button(root, '+ Добавить ревьюера').click(); await flush()
    const rows = [...root.querySelectorAll('.nw-reviewer')]
    assert.equal(rows.length, 2)
    for (const row of rows) assert.equal(row.querySelectorAll('textarea[aria-label="Что знать агенту"]').length, 1, 'each reviewer owns a context textarea')
    assert.equal(root.querySelectorAll('.nw-reviewer button[title="Убрать ревьюера"]').length, 2)
    assert.ok(root.querySelector('.nw-reviewer button[title="Убрать ревьюера"] svg'), 'remove reviewer uses a trash icon')
    const firstSkill = rows[0].querySelector('select[aria-label="Скилл ревью"]')
    firstSkill.querySelector('[value="skill"]').selected = true
    firstSkill.dispatchEvent(new window.Event('change', { bubbles: true })); await flush()
    assert.equal(rows[1].querySelector('select[aria-label="Скилл ревью"] option[selected]')?.getAttribute('value'), 'default-skill')
    const firstContext = rows[0].querySelector('textarea[aria-label="Что знать агенту"]')
    firstContext.value = 'Первый контекст'; firstContext.dispatchEvent(new window.Event('input', { bubbles: true })); await flush()
    const secondContext = rows[1].querySelector('textarea[aria-label="Что знать агенту"]')
    secondContext.value = 'Второй контекст'; secondContext.dispatchEvent(new window.Event('input', { bubbles: true })); await flush()
    assert.equal(button(root, '⚡ Поручить').disabled, false)
    root.querySelector('form').dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }))
    await flush()
    const body = JSON.parse(JSON.stringify(captured.body))
    assert.equal(captured.projectId, 'project')
    assert.equal(body.auto_review, true)
    assert.equal('review_context' in body, false)
    assert.deepEqual(body.review_agent, { agent_id: 'reviewer', model: 'review-model', effort: 'high' })
    assert.deepEqual(body.review_reviewers, [
      { agent_id: 'reviewer', model: 'review-model', effort: 'high', skill_id: 'skill', context: 'Первый контекст' },
      { agent_id: 'second', model: '', effort: '', skill_id: 'default-skill', context: 'Второй контекст' },
    ])
  } finally { app.unmount(); root.remove() }
})
