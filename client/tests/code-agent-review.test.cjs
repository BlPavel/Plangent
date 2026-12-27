const test = require('node:test')
const assert = require('node:assert/strict')
const { parseHTML } = require('linkedom')
const { window } = parseHTML('<html><body></body></html>')
for (const key of ['window', 'document', 'HTMLElement', 'SVGElement', 'Element', 'Node']) global[key] = window[key]
const { createApp, h, reactive, ref, nextTick } = require('vue')
const { loader } = require('./client-test-loader.cjs')

const Button = { inheritAttrs: false, setup(_, { attrs, slots }) { return () => h('button', attrs, slots.default?.()) } }
const Select = { props: ['modelValue', 'options', 'label', 'disabled'], emits: ['update:modelValue'],
  setup(props, { emit }) { return () => h('select', { 'aria-label': props.label, disabled: props.disabled,
    onChange: event => emit('update:modelValue', event.target.value) }, props.options.map(option => h('option', { value: option.value, selected: props.modelValue === option.value }, option.label))) } }
const Picker = { emits: ['change'], setup(_, { emit }) { emit('change', { agent_id: 'reviewer', model: 'model', effort: 'high', config: {} }); return () => h('div', 'Read-only reviewer') } }
const flush = async () => { await nextTick(); await new Promise(resolve => setTimeout(resolve, 0)); await nextTick() }
const button = (root, label) => { const result = [...root.querySelectorAll('button')].find(b => b.textContent === label); assert.ok(result, label); return result }
const plain = value => JSON.parse(JSON.stringify(value))

test('Code review UI previews both ranges, starts read-only review, shows empty reports and stops active work', async () => {
  const requests = [], stopped = []
  const code = reactive({ readOnly: false, openedReviewId: null, workspaceId: 'workspace', repository: { head: 'head' }, changes: [],
    rounds: [], review: null, agentWorking: false, refresh: async () => {}, stopAgent: async id => { stopped.push(id) } })
  const git = reactive({ branches: [{ name: 'origin/main', ref: 'refs/remotes/origin/main' }], baseRef: 'origin/main' })
  const chats = reactive({ sessions: [], put(session) { this.sessions.push(session) } })
  const ReviewAgentControls = loader({
    '@shared/ui/AppButton.vue': { default: Button }, './UsageMeter.vue': { default: { render: () => null } },
  })('client/src/features/agent-chat/components/ReviewAgentControls.vue').default
  const load = loader({
    '@shared/ui/AppButton.vue': { default: Button }, '@shared/ui/AppSelect.vue': { default: Select }, '@shared/ui/BranchSelect.vue': { default: Select },
    '@shared/markdown': { MessageMarkdown: { props: ['text'], setup: props => () => h('div', props.text) } },
    '@features/agent-chat': { AdditionalReviewers: { setup: () => () => null }, ReviewAgentBar: Picker, ReviewAgentControls, useChatStore: () => chats, statusLabel: status => status },
    '@features/agents': { useAgentsStore: () => ({ agents: [{ id: 'reviewer', name: 'Ревьюер' }] }), ensureAgentCli: async () => ({ installed: true, state: 'done' }), getAgentInstallMode: async () => 'ask' },
    '@features/branch-review': { branchReviewEndpoints: { getProjectsByProjectIdBranchReviewSkills: async () => [{ id: 'skill', title: 'Skill' }] } },
    '../stores/context': { useCodeContext: () => code, useGitContext: () => git },
    '../api': { codeEndpoints: {
      previewAgentReview: async input => { requests.push({ preview: input }); return { base: '123456789', files: ['a.ts'], branch: 'feature' } },
      startAgentReview: async input => {
        requests.push({ start: input }); code.review = { id: 'review' }; code.rounds = [{ id: 'round', session_id: 'session' }]; code.agentWorking = true
        return { id: 'session', agent_id: 'reviewer', role: 'task-reviewer', status: 'thinking', metadata: { code_review: true, code_review_range: input.body, task_review_items: [] }, reason: '' }
      },
    } },
  })
  const Component = load('client/src/features/code/components/AgentReview.vue').default
  const root = document.createElement('div'); document.body.append(root)
  const journal = ref(''); const app = createApp({ render: () => h(Component, { projectId: 'project', journal: journal.value, 'onUpdate:journal': value => { journal.value = value } }) }); app.mount(root)
  try {
    await flush()
    assert.doesNotMatch(root.textContent, /Read-only reviewer/)
    button(root, '🤖 Ревью агентом').click(); await flush()
    assert.ok(![...root.querySelectorAll('button')].some(b => b.textContent === '🤖 Ревью агентом'))
    assert.match(root.textContent, /Read-only reviewer/)
    const actions = [...root.querySelectorAll('button')].filter(b => ['Отмена', 'Начать проверку'].includes(b.textContent))
    assert.deepEqual(actions.map(b => b.textContent), ['Отмена', 'Начать проверку'])
    assert.ok(actions.every(b => b.getAttribute('size') === 'xs'))
    button(root, 'Отмена').click(); await flush()
    assert.doesNotMatch(root.textContent, /Read-only reviewer/)
    button(root, '🤖 Ревью агентом').click(); await flush()
    assert.equal(requests.at(-1).preview.body.mode, 'worktree')
    assert.match(root.textContent, /1 файл/)
    const select = root.querySelector('[aria-label="Область ревью"]')
    select.querySelector('[value="branch"]').selected = true; select.dispatchEvent(new window.Event('change')); await flush()
    assert.equal(requests.at(-1).preview.body.mode, 'branch')
    assert.equal(requests.at(-1).preview.body.ref, 'refs/remotes/origin/main')
    button(root, 'Начать проверку').click(); await flush()
    const started = requests.find(request => request.start).start
    assert.equal(started.query.workspace, 'workspace'); assert.equal(started.body.agent_id, 'reviewer'); assert.equal(started.body.effort, 'high')
    assert.match(root.textContent, /Агент проверяет код/)
    button(root, 'Остановить').click(); await flush(); assert.deepEqual(stopped, ['review'])
    chats.sessions[0].status = 'complete'; chats.sessions[0].reason = 'Проверено: новых замечаний нет'; code.agentWorking = false
    await flush(); assert.doesNotMatch(root.textContent, /новых замечаний нет/); assert.match(root.textContent, /Ревьюер/)
    button(root, '🤖 Ревью ещё раз')
    button(root, 'Журнал').click(); await flush(); assert.equal(journal.value, 'session'); assert.match(root.textContent, /← Замечания/)
  } finally { app.unmount(); root.remove() }
})

test('errand review form prefills saved reviewers, their skills and contexts', async () => {
  const runs = []
  const code = reactive({ readOnly: false, openedReviewId: null, workspaceId: 'workspace', repository: { head: 'head' }, changes: [],
    rounds: [], review: null, agentWorking: false, refresh: async () => {}, stopAgent: async () => {} })
  const git = reactive({ branches: [], baseRef: '' })
  const chats = reactive({ sessions: [], put() {} })
  const Additional = {
    props: ['initial', 'contextEnabled'],
    setup(props) { return () => h('div', { class: 'additional' }, JSON.stringify(props.initial ?? [])) },
  }
  const pick = { agent_id: 'reviewer', model: 'model', effort: 'high', config: {} }
  const Picker = { emits: ['change'], setup(_, { emit }) { emit('change', pick); return () => h('div', 'Read-only reviewer') } }
  const load = loader({
    '@shared/ui/AppButton.vue': { default: Button }, '@shared/ui/AppSelect.vue': { default: Select }, '@shared/ui/BranchSelect.vue': { default: Select },
    '@shared/ui/AppTextarea.vue': { default: { props: ['modelValue'], emits: ['update:modelValue'], setup(props, { emit }) {
      return () => h('textarea', { value: props.modelValue, onInput: event => emit('update:modelValue', event.target.value) })
    } } },
    '@features/agent-chat': { AdditionalReviewers: Additional, ReviewAgentBar: Picker, ReviewAgentControls: { render: () => null }, useChatStore: () => chats, statusLabel: status => status },
    '@features/agents': { useAgentsStore: () => ({ agents: [{ id: 'reviewer', name: 'Ревьюер' }, { id: 'second', name: 'Второй' }] }), ensureAgentCli: async () => ({ installed: true, state: 'done' }), getAgentInstallMode: async () => 'ask' },
    '@features/branch-review': { branchReviewEndpoints: { getProjectsByProjectIdBranchReviewSkills: async () => [
      { id: 'skill', title: 'Skill', origin: 'direct' }, { id: 'default-skill', title: 'Default', is_default: true },
    ] } },
    '../stores/context': { useCodeContext: () => code, useGitContext: () => git },
    '../api': { codeEndpoints: { previewAgentReview: async () => ({ base: '123456789', files: [], branch: null }), startAgentReview: async () => null } },
  })
  const Component = load('client/src/features/code/components/AgentReview.vue').default
  const root = document.createElement('div'); document.body.append(root)
  const work = {
    preferred: { agent_id: 'reviewer', model: 'model', effort: 'high' },
    reviewers: [
      { agent_id: 'reviewer', model: 'model', effort: 'high', skill_id: 'skill', context: 'Основной контекст' },
      { agent_id: 'second', model: 'model-2', effort: 'low', skill_id: '', context: 'Проверь вторую часть' },
    ],
    run: async body => { runs.push(body); return true },
  }
  const app = createApp({ render: () => h(Component, { projectId: 'project', journal: '', work }) }); app.mount(root)
  try {
    await flush()
    button(root, '🤖 Ревью агентом').click(); await flush()
    assert.match(root.textContent, /second/)
    assert.match(root.textContent, /Проверь вторую часть/)
    const primaryCard = root.querySelector('.ar-reviewer')
    assert.ok(primaryCard, 'primary reviewer has its own card')
    assert.match(primaryCard.textContent, /Ревьюер 1/)
    const skill = root.querySelector('[aria-label="Скилл ревью"]')
    assert.equal(skill.querySelector('option[selected]')?.getAttribute('value'), 'skill')
    assert.ok(primaryCard.contains(skill), 'primary skill sits with its reviewer')
    const context = [...root.querySelectorAll('textarea')].find(area => area.value === 'Основной контекст')
    assert.ok(context, 'saved primary context is shown')
    assert.ok(primaryCard.contains(context), 'primary context sits with its reviewer')
    button(root, 'Начать проверку').click(); await flush()
    assert.equal(runs.length, 1)
    assert.equal(runs[0].mode, 'task')
    assert.equal(runs[0].agent_id, 'reviewer')
    assert.equal(runs[0].skill_id, 'skill')
    assert.equal(runs[0].context, 'Основной контекст')
    assert.deepEqual(plain(runs[0].additional_reviewers), [{ agent_id: 'second', model: 'model-2', effort: 'low', skill_id: '', context: 'Проверь вторую часть' }])
  } finally { app.unmount(); root.remove() }
})

test('additional reviewer rows start from saved choices and default a new row to the project skill', async () => {
  const changes = []
  const Agent = { props: ['preferred', 'label'], emits: ['change'], setup(props, { emit }) {
    emit('change', { agent_id: props.preferred?.agent_id ?? 'default', model: props.preferred?.model ?? '', effort: props.preferred?.effort ?? '', config: {} })
    return () => h('div', `agent:${props.preferred?.agent_id ?? 'default'}`)
  } }
  const load = loader({
    './ReviewAgentBar.vue': { default: Agent },
    '@shared/ui/AppButton.vue': { default: Button },
    '@shared/ui/AppSelect.vue': { default: Select },
    '@shared/ui/AppTextarea.vue': { default: { props: ['modelValue'], emits: ['update:modelValue'], setup(props, { emit }) {
      return () => h('textarea', { value: props.modelValue, onInput: event => emit('update:modelValue', event.target.value) })
    } } },
  })
  const Component = load('client/src/features/agent-chat/components/AdditionalReviewers.vue').default
  const root = document.createElement('div'); document.body.append(root)
  const app = createApp({ render: () => h(Component, {
    projectId: 'project', defaultSkill: 'default-skill', contextEnabled: true,
    skillOptions: [{ value: '', label: 'Без скилла' }, { value: 'default-skill', label: 'Default' }, { value: 'skill', label: 'Skill' }],
    initial: [{ agent_id: 'second', model: 'model-2', effort: 'low', skill_id: 'skill', context: 'Свой контекст' }],
    onChange: value => changes.push(value),
  }) }); app.mount(root)
  try {
    await flush()
    assert.match(root.textContent, /agent:second/)
    const cards = () => [...root.querySelectorAll('.reviewer-card')]
    assert.equal(cards().length, 1)
    assert.match(cards()[0].textContent, /Ревьюер 2/)
    const remove = cards()[0].querySelector('button[title="Убрать ревьюера"]')
    assert.ok(remove, 'each additional reviewer has a remove button')
    assert.equal(remove.getAttribute('aria-label'), 'Убрать ревьюера 2')
    assert.equal(remove.getAttribute('variant'), 'danger-ghost')
    assert.ok(remove.querySelector('svg'), 'remove button has a trash icon')
    assert.equal(root.querySelector('[aria-label="Скилл ревью"] option[selected]')?.getAttribute('value'), 'skill')
    assert.equal(cards()[0].querySelector('textarea').value, 'Свой контекст')
    button(root, 'Добавить ревьюера').click(); await flush()
    assert.equal(changes.at(-1).length, 2)
    assert.equal(changes.at(-1)[0].agent_id, 'second')
    assert.equal(changes.at(-1)[0].context, 'Свой контекст')
    assert.equal(changes.at(-1)[1].agent_id, 'default')
    assert.equal(changes.at(-1)[1].skill_id, 'default-skill')
    assert.equal(cards().length, 2, 'the new reviewer gets its own card')
    assert.match(cards()[1].textContent, /agent:default/)
    assert.match(cards()[1].textContent, /Ревьюер 3/)
    assert.equal(cards()[1].querySelector('textarea').value, '', 'the new reviewer has its own empty context')
    assert.ok(cards()[1].querySelector('button[title="Убрать ревьюера"] svg'))
  } finally { app.unmount(); root.remove() }
})

test('manual branch entry and its client API have been removed', () => {
  const fs = require('node:fs')
  assert.doesNotMatch(fs.readFileSync('client/src/features/branch-review/views/BranchReviewTab.vue', 'utf8'), /Ветка вручную|branchOptions|loadBranches/)
  assert.doesNotMatch(fs.readFileSync('client/src/features/branch-review/api.ts', 'utf8'), /branch-review\/(?:branches|fetch|open)['"]/)
})

for (const existing of [false, true]) test(`a task review ${existing ? 'replaces' : 'creates'} the selected fixer only on send`, async () => {
  const { createPinia } = require('pinia')
  const empty = { render: () => null }
  const requests = [], batches = []
  const chats = reactive({
    sessions: [{ id: 'auto-review', role: 'task-reviewer', task_id: 'task', status: 'complete' }],
    snapshots: {}, connect() {}, async load() {}, put(session) { this.sessions.unshift(session) },
  })
  if (existing) chats.sessions.unshift({ id: 'old-fixer', role: 'task-chat', task_id: 'task', agent_id: 'old-agent', status: 'complete', metadata: {} })
  const code = reactive({
    review: existing ? { id: 'review' } : null, rounds: [{ session_id: 'auto-review' }], messages: [],
    items: [{ id: 'remark', author: 'developer', status: 'draft', origin_id: 'task', closed: false }],
    async sendRound(...args) {
      batches.push(args)
      if (existing && batches.length === 1) throw new Error('Ошибка отправки')
      chats.sessions[0].status = 'thinking'
    },
  })
  const load = loader({
    '../stores/code': { useCodeStore: () => code },
    '@features/tasks': { tasksEndpoints: { async postProjectsByProjectIdTasksByTaskIdChat(request) {
      requests.push(request)
      return { id: 'fixer', role: 'task-chat', task_id: 'task', agent_id: request.body.agent_id, status: 'ready', metadata: {} }
    } } },
    '@features/agent-chat': { useChatStore: () => chats, ReviewAgentBar: Picker, ChatView: empty, UsageMeter: empty },
    '@features/agents': { permissionPolicy: () => 'allow-edits', useAgentsStore: () => ({ agents: [{ id: 'reviewer', name: 'Выбранный агент' }] }) },
    '@features/projects': { useReviewAgentChoice: () => ({ choice: ref(null), loaded: ref(true) }) },
    '@core/stores/app': { useAppStore: () => ({}) },
    './AgentReview.vue': { default: empty }, './RecentReviews.vue': { default: empty },
    './FinishReview.vue': { default: empty }, './ItemComposer.vue': { default: empty }, './ItemView.vue': { default: empty },
  })
  const Panel = load('client/src/features/code/components/ReviewPanel.vue').default
  const { useReviewAgentStore } = load('client/src/features/code/stores/review-agent.ts')
  const pinia = createPinia()
  const root = document.createElement('div'); document.body.append(root)
  const app = createApp(Panel, { projectId: 'project', origin: { type: 'task', id: 'task' } }).use(pinia)
  useReviewAgentStore(pinia).work = { projectId: 'project', taskId: 'task', kind: 'task' }
  app.mount(root)
  try {
    const choose = button(root, existing ? 'сменить агента' : 'выбрать агента')
    assert.equal(choose.disabled, false)
    choose.click(); await flush()
    button(root, existing ? 'Сменить' : 'Выбрать').click(); await flush()
    assert.equal(requests.length, 0)
    assert.equal(batches.length, 0)
    assert.equal(chats.sessions[0].id, existing ? 'old-fixer' : 'auto-review')
    code.review = { id: 'review' }; await flush()
    assert.match(root.textContent, /Выбранный агент/)
    button(root, 'Отправить агенту 1').click(); await flush()
    assert.equal(requests.length, 1)
    assert.deepEqual({ ...requests[0].body }, { replace: true, agent_id: 'reviewer', model: 'model', reasoning_effort: 'high' })
    assert.deepEqual([...batches[0].slice(0, 3), [...batches[0][3]]], ['review', 'fixer', '', ['remark']])
    if (existing) {
      assert.match(root.textContent, /Ошибка отправки/)
      button(root, 'Отправить агенту 1').click(); await flush()
      assert.equal(requests.length, 1)
      assert.equal(batches[1][1], 'fixer')
    }
    assert.equal(button(root, 'сменить агента').disabled, true)
  } finally { app.unmount(); root.remove() }
})
