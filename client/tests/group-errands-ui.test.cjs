const test = require('node:test')
const assert = require('node:assert/strict')
const { parseHTML } = require('linkedom')
const { window } = parseHTML('<html><body></body></html>')
for (const key of ['window', 'document', 'HTMLElement', 'SVGElement', 'Element', 'Node']) global[key] = window[key]
const { createApp, h, ref, nextTick } = require('vue')
const { loader } = require('./client-test-loader.cjs')
const flush = async () => { await nextTick(); await new Promise(resolve => setTimeout(resolve, 0)); await nextTick() }
const dispatch = async (element, type) => { element.dispatchEvent(new window.Event(type, { bubbles: true, cancelable: true })); await flush() }
const clone = value => JSON.parse(JSON.stringify(value))

test('NewWork allows errands for group projects only, never for the group itself', async () => {
  const captured = {}
  const Button = { inheritAttrs: false, setup(_, { attrs, slots }) { return () => h('button', attrs, slots.default?.()) } }
  const Input = { inheritAttrs: false, props: ['modelValue'], emits: ['update:modelValue'],
    setup(props, { emit, attrs }) { return () => h('input', { ...attrs, value: props.modelValue, onInput: event => emit('update:modelValue', event.target.value) }) } }
  const Empty = { render: () => null }
  const Segmented = {
    props: ['modelValue', 'options'], emits: ['update:modelValue'],
    setup(props, { emit }) {
      return () => h('div', { class: 'seg' }, props.options.map(option => h('button', {
        type: 'button', 'data-value': option.value, disabled: !!option.disabled,
        onClick: () => { if (!option.disabled) emit('update:modelValue', option.value) },
      }, option.label)))
    },
  }
  const OwnerField = {
    props: ['modelValue'], emits: ['update:modelValue'],
    setup(_props, { emit, attrs, slots }) {
      return () => h('select', {
        ...attrs,
        onChange: event => {
          const value = [...event.target.querySelectorAll('option')].find(option => option.selected)?.getAttribute('value') ?? event.target.value
          emit('update:modelValue', value)
        },
      }, slots.default?.())
    },
  }
  const WhereStub = {
    props: { modelValue: Object, projectId: String, ordinary: Boolean, taken: Object }, emits: ['update:modelValue'],
    setup(props, { emit }) {
      return () => h('div', { class: 'where-stub', 'data-where-project': props.projectId }, [
        h('button', {
          type: 'button',
          onClick: () => emit('update:modelValue', { place: 'new', branch_name: 'feature/member-errand', base_branch: 'main', branch: '' }),
        }, 'choose branch'),
      ])
    },
  }
  const load = loader({
    '@core/composables/useDraft': { useDraft: (_key, init) => ref(init()) },
    '@shared/ui': { AppSegmented: Segmented, AppSwitch: Empty },
    '@shared/ui/AppInput.vue': { default: Input },
    '@shared/ui/AppTextarea.vue': { default: Empty },
    '@shared/ui/AppSelect.vue': { default: Empty },
    '@shared/ui/AppButton.vue': { default: Button },
    '@shared/ui/FormField.vue': { default: OwnerField },
    '@features/agent-chat': {
      AgentSettingsBar: Empty, ReviewAgentBar: Empty, SuggestMenu: Empty,
      useMentionFiles: () => ({ suggestions: ref([]), loading: ref(false), search() {}, clear() {} }),
      useAgentLaunchOptions: () => ({ resolvedSelects: ref([]), state: ref(''), launch: () => ({ model: '', mode: '', config: {} }), pick() {}, retry() {} }),
    },
    '@features/branch-review': { branchReviewEndpoints: { getProjectsByProjectIdBranchReviewSkills: async () => [] } },
    '@features/code': { gitApi: { settings: async () => ({ auto_review: false }), repository: async () => ({ branch: 'main' }) } },
    '../api': { workApi: {
      errand: async (projectId, body) => { captured.kind = 'errand'; captured.projectId = projectId; captured.body = body; return { task: { id: 'errand-1' } } },
      planTask: async (projectId, body) => { captured.kind = 'plan'; captured.projectId = projectId; captured.body = body; return { task: { id: 'task-1' } } },
    } },
    '../stores/work': { useWorkStore: () => ({ entries: [] }) },
    './WhereToWork.vue': { default: WhereStub },
    './GroupBranchesModal.vue': { default: Empty },
  }, { localStorage: { getItem: () => 'errand', setItem() {} } })
  const NewWork = load('client/src/features/tasks/components/NewWork.vue').default
  const root = document.createElement('div'); document.body.append(root)
  const app = createApp({ render: () => h(NewWork, {
    project: { id: 'group', kind: 'group', name: 'Group' },
    members: [
      { id: 'repo-a', kind: 'project', key: 'repo-a', name: 'Repo A', default_agent_id: 'member-agent' },
      { id: 'repo-b', kind: 'project', key: 'repo-b', name: 'Repo B', default_agent_id: 'group-agent' },
    ],
    agents: [{ id: 'group-agent', name: 'Group agent', active: true }, { id: 'member-agent', name: 'Member agent', active: true }],
    defaultAgentId: 'group-agent',
  }) })
  app.mount(root)
  try {
    await flush()
    // Errand mode for a group: the same project selector, but without «Вся группа».
    assert.ok(root.querySelector('.seg'))
    assert.equal(root.querySelector('.seg button[data-value="errand"]').disabled, false)
    let owner = root.querySelector('select[aria-label="Где"]')
    assert.ok(owner)
    assert.deepEqual([...owner.querySelectorAll('option')].map(option => option.getAttribute('value')), ['repo-a', 'repo-b'])
    assert.ok([...root.querySelectorAll('button')].some(button => button.textContent.trim() === '⚡ Поручить'))
    assert.equal(root.querySelector('.where-stub')?.getAttribute('data-where-project'), 'repo-a')

    // In task mode «Вся группа» is available; choosing it switches to the group branches.
    await dispatch(root.querySelector('.seg button[data-value="task"]'), 'click')
    owner = root.querySelector('select[aria-label="Где"]')
    assert.deepEqual([...owner.querySelectorAll('option')].map(option => option.getAttribute('value')), ['', 'repo-a', 'repo-b'])
    const groupOption = owner.querySelector('option[value=""]')
    groupOption.selected = true
    await dispatch(owner, 'change')
    assert.ok(root.querySelector('[data-group-branches]'))

    // Switching back to an errand picks the first group project and removes «Вся группа» from the selector.
    await dispatch(root.querySelector('.seg button[data-value="errand"]'), 'click')
    owner = root.querySelector('select[aria-label="Где"]')
    assert.deepEqual([...owner.querySelectorAll('option')].map(option => option.getAttribute('value')), ['repo-a', 'repo-b'])
    assert.ok([...root.querySelectorAll('button')].some(button => button.textContent.trim() === '⚡ Поручить'))
    assert.equal(root.querySelector('.where-stub')?.getAttribute('data-where-project'), 'repo-a')

    const title = root.querySelector('input[aria-label="Описание"]')
    title.value = 'Fix member layout'
    title.dispatchEvent(new window.Event('input', { bubbles: true }))
    await flush()
    await dispatch(root.querySelector('.where-stub button'), 'click')
    root.querySelector('form').dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }))
    await flush()
    assert.equal(captured.kind, 'errand')
    assert.equal(captured.projectId, 'repo-a', 'errand is created in the member project, not in the group')
    assert.equal(clone(captured.body).agent_id, 'member-agent')
    assert.equal(clone(captured.body).title, 'Fix member layout')
    assert.equal(clone(captured.body).place, 'new')
    assert.equal(clone(captured.body).branch_name, 'feature/member-errand')
  } finally { app.unmount(); root.remove(); document.body.innerHTML = '' }
})
