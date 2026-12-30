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

test('NewWork group task chooses branches for all group repositories in a modal before creation', async () => {
  const captured = {}
  const Button = { inheritAttrs: false, setup(_, { attrs, slots }) { return () => h('button', attrs, slots.default?.()) } }
  const Input = { inheritAttrs: false, props: ['modelValue'], emits: ['update:modelValue'],
    setup(props, { emit, attrs }) { return () => h('input', { ...attrs, value: props.modelValue, onInput: event => emit('update:modelValue', event.target.value) }) } }
  const Empty = { render: () => null }
  const Modal = {
    props: ['modelValue', 'title', 'confirmLabel'], emits: ['update:modelValue', 'confirm'],
    setup(props, { emit, slots }) {
      return () => props.modelValue
        ? h('div', { class: 'modal-stub' }, [
          h('h2', props.title),
          slots.default?.(),
          slots.actions?.(),
        ])
        : null
    },
  }
  const Card = {
    setup(_, { slots }) {
      return () => h('div', [slots.title?.(), slots.subtitle?.(), slots.actions?.(), slots.default?.()])
    },
  }
  const WhereStub = {
    props: { modelValue: Object, projectId: String, inline: Boolean, ordinary: Boolean, taken: Object }, emits: ['update:modelValue'],
    setup(props, { emit }) {
      return () => h('div', {
        class: 'where-stub',
        'data-where-project': props.projectId,
        'data-where-inline': props.inline ? '1' : '0',
        'data-branch': props.modelValue?.branch_name || props.modelValue?.branch || '',
      }, [
        h('button', {
          class: 'pick-existing', type: 'button',
          onClick: () => emit('update:modelValue', { place: 'existing', branch: 'feature/existing-' + props.projectId, branch_name: '', base_branch: '' }),
        }, 'existing'),
        h('button', {
          class: 'pick-new-name', type: 'button',
          onClick: () => emit('update:modelValue', { ...props.modelValue, place: 'new', branch_name: 'feature/new-' + props.projectId }),
        }, 'new name'),
      ])
    },
  }
  const load = loader({
    '@core/composables/useDraft': { useDraft: (_key, init) => ref(init()) },
    '@shared/ui': { AppSegmented: Empty, AppSwitch: Empty },
    '@shared/ui/AppInput.vue': { default: Input },
    '@shared/ui/AppTextarea.vue': { default: Empty },
    '@shared/ui/AppSelect.vue': { default: Empty },
    '@shared/ui/AppButton.vue': { default: Button },
    '@shared/ui/FormField.vue': { default: Empty },
    '@shared/ui/AppModal.vue': { default: Modal },
    '@shared/ui/AppItemCard.vue': { default: Card },
    '@features/agent-chat': {
      AgentSettingsBar: Empty, ReviewAgentBar: Empty, SuggestMenu: Empty,
      useMentionFiles: () => ({ suggestions: ref([]), loading: ref(false), search() {}, clear() {} }),
      useAgentLaunchOptions: () => ({ resolvedSelects: ref([]), state: ref(''), launch: () => ({ model: '', mode: '', config: {} }), pick() {}, retry() {} }),
    },
    '@features/branch-review': { branchReviewEndpoints: { getProjectsByProjectIdBranchReviewSkills: async () => [] } },
    '@features/code': { gitApi: {
      settings: async () => ({ auto_review: false, base_branch: '' }),
      repository: async (id, workspace) => {
        captured.repositoryScope = workspace
        return { branch: id === 'repo-b' ? 'develop' : 'main' }
      },
    } },
    '../api': { workApi: { planTask: async (projectId, body) => { captured.projectId = projectId; captured.body = body; return { task: { id: 'task-1' } } } } },
    '../stores/work': { useWorkStore: () => ({ entries: [] }) },
    './WhereToWork.vue': { default: WhereStub },
  }, { localStorage: { getItem: key => key === 'work.newKind' ? 'task' : null, setItem() {} } })
  const NewWork = load('client/src/features/tasks/components/NewWork.vue').default
  const root = document.createElement('div'); document.body.append(root)
  const app = createApp({ render: () => h(NewWork, {
    project: { id: 'group', kind: 'group', name: 'Group' },
    members: [
      { id: 'repo-a', kind: 'project', key: 'repo-a', name: 'Repo A', description: 'First repository description', git_settings: { branch_prefixes: ['feature'], base_branch: 'main' } },
      { id: 'repo-b', kind: 'project', key: 'repo-b', name: 'Repo B', description: 'Second repository description', git_settings: {} },
    ],
    agents: [{ id: 'agent', name: 'Executor', active: true }], defaultAgentId: 'agent',
  }) })
  app.mount(root)
  try {
    await flush()
    const title = root.querySelector('input[aria-label="Описание"]')
    title.value = 'Test task'; title.dispatchEvent(new window.Event('input', { bubbles: true })); await flush()

    // The branches button opens the chooser modal.
    await dispatch(root.querySelector('[data-group-branches]'), 'click')
    const modal = document.querySelector('.modal-stub')
    assert.ok(modal, 'branch chooser modal is open')
    const rows = [...modal.querySelectorAll('[data-group-repo-branch]')]
    assert.equal(rows.length, 2)
    assert.match(rows[0].textContent, /First repository description/)
    assert.match(rows[1].textContent, /Second repository description/)
    assert.match(rows[0].textContent, /main/)
    assert.match(rows[1].textContent, /develop/, 'missing base branch setting falls back to the current working branch')
    assert.equal(captured.repositoryScope, '', 'branch lookup explicitly targets the main folder')
    assert.equal(modal.querySelector('[data-where-project]'), null, 'default choices are shown in the repository list')

    await dispatch(rows[0].querySelector('button[aria-expanded]'), 'click')
    const whereA = modal.querySelector('[data-where-project="repo-a"]')
    assert.equal(whereA?.getAttribute('data-where-inline'), '1')
    assert.equal(whereA.getAttribute('data-branch'), 'main')
    await dispatch(whereA.querySelector('.pick-new-name'), 'click')
    assert.match(rows[0].textContent, /feature\/new-repo-a от main/)
    await dispatch(rows[1].querySelector('button[aria-expanded]'), 'click')
    const whereB = modal.querySelector('[data-where-project="repo-b"]')
    assert.equal(whereB?.getAttribute('data-where-inline'), '1')
    assert.equal(whereB.getAttribute('data-branch'), 'develop')
    await dispatch([...modal.querySelectorAll('button')].find(button => button.textContent === 'Применить'), 'click')
    assert.equal(document.querySelector('.modal-stub'), null, 'modal closes after confirmation')
    assert.match(root.querySelector('[data-group-branches]').textContent, /· 2/)

    root.querySelector('form').dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }))
    await flush()
    assert.equal(captured.projectId, 'group')
    assert.deepEqual(clone(captured.body.repo_branches), [
      { project_id: 'repo-a', place: 'new', branch_name: 'feature/new-repo-a', base_branch: 'main' },
      { project_id: 'repo-b', place: 'existing', branch: 'develop' },
    ])
    assert.equal('place' in captured.body, false)
  } finally { app.unmount(); root.remove(); document.body.innerHTML = '' }
})
