const test = require('node:test')
const assert = require('node:assert/strict')
const { parseHTML } = require('linkedom')
const { window } = parseHTML('<html><body></body></html>')
for (const key of ['window', 'document', 'HTMLElement', 'HTMLInputElement', 'HTMLTextAreaElement', 'SVGElement', 'Element', 'Node']) global[key] = window[key]
Object.defineProperty(window.HTMLElement.prototype, Symbol.toStringTag, { value: 'HTMLElement' })
global.getComputedStyle = window.getComputedStyle = () => ({ transitionDelay: '0s', transitionDuration: '0s', animationDelay: '0s', animationDuration: '0s' })
global.requestAnimationFrame = callback => setTimeout(callback, 0)
global.cancelAnimationFrame = clearTimeout
global.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} }
window.HTMLElement.prototype.getBoundingClientRect = () => ({ left: 0, right: 300, top: 10, bottom: 30, width: 300, height: 20 })
const { createApp, h, nextTick, reactive } = require('vue')
const { loader } = require('./client-test-loader.cjs')

const plain = value => JSON.parse(JSON.stringify(value))
const clone = value => JSON.parse(JSON.stringify(value))
const flush = async (rounds = 3) => {
  for (let i = 0; i < rounds; i++) {
    await new Promise(resolve => setTimeout(resolve, 0))
    await nextTick()
  }
}

let nextRuleId = 1
const ruleRecord = (overrides = {}) => ({
  id: 'rule-' + nextRuleId++,
  scope: 'global',
  target_id: null,
  excluded: [],
  detached_from: null,
  kind: 'command',
  pattern: 'curl',
  match_mode: 'substring',
  action: 'ask',
  enabled: true,
  title: 'Правило',
  description: '',
  created_at: '2026-12-17T00:00:00.000Z',
  updated_at: '2026-12-17T00:00:00.000Z',
  ...overrides,
})

function setup(initial = {}) {
  const calls = []
  let entries = clone(initial.entries ?? [])
  const app = { toast() {}, confirm: async () => true }
  const settingsEndpoints = {
    getRestrictions: async input => {
      calls.push({ method: 'getRestrictions', input: plain(input) })
      if (initial.failGet) throw Object.assign(new Error(initial.failGet), { status: 403 })
      return clone(entries)
    },
    postRestrictions: async input => {
      calls.push({ method: 'postRestrictions', input: plain(input) })
      if (initial.failPost) throw Object.assign(new Error(initial.failPost), { status: 400 })
      const record = ruleRecord({ id: 'rule-' + nextRuleId++, excluded: [], detached_from: null, ...input.body })
      entries = [...entries, { rule: record, origin: record.scope }]
      return clone(record)
    },
    putRestrictionsById: async input => {
      calls.push({ method: 'putRestrictionsById', input: plain(input) })
      const current = entries.find(entry => entry.rule.id === input.params.id)
      const record = { ...current.rule, ...input.body }
      entries = entries.map(entry => entry.rule.id === record.id ? { ...entry, rule: record } : entry)
      return clone(record)
    },
    deleteRestrictionsById: async input => {
      calls.push({ method: 'deleteRestrictionsById', input: plain(input) })
      entries = entries.filter(entry => entry.rule.id !== input.params.id)
      return { ok: true }
    },
    postRestrictionsByIdExclude: async input => {
      calls.push({ method: 'postRestrictionsByIdExclude', input: plain(input) })
      const current = entries.find(entry => entry.rule.id === input.params.id)
      const excluded = input.body.excluded
        ? [...new Set([...current.rule.excluded, input.body.projectId])]
        : current.rule.excluded.filter(id => id !== input.body.projectId)
      const record = { ...current.rule, excluded }
      entries = entries.map(entry => entry.rule.id === record.id ? { ...entry, rule: record } : entry)
      return clone(record)
    },
    postRestrictionsByIdDetach: async input => {
      calls.push({ method: 'postRestrictionsByIdDetach', input: plain(input) })
      const parentEntry = entries.find(entry => entry.rule.id === input.params.id)
      const parent = { ...parentEntry.rule, excluded: [...new Set([...parentEntry.rule.excluded, input.body.projectId])] }
      const overrides = input.body.overrides ?? {}
      const child = ruleRecord({
        ...parentEntry.rule,
        ...overrides,
        id: 'rule-' + nextRuleId++,
        scope: 'project',
        target_id: input.body.projectId,
        excluded: [],
        detached_from: parentEntry.rule.id,
      })
      entries = entries.map(entry => entry.rule.id === parent.id ? { ...entry, rule: parent } : entry)
      entries.push({ rule: child, origin: 'project' })
      return clone(child)
    },
  }
  const load = loader({
    '../api': { settingsEndpoints },
    '@core/stores/app': { useAppStore: () => app },
    '@features/library': { libraryAgentKey: Symbol('library-agent') },
  }, { ResizeObserver: global.ResizeObserver })
  const Component = load('client/src/features/settings/components/RestrictionsManager.vue').default
  return { calls, app, settingsEndpoints, Component, load }
}

function mountRestrictions(ctx, props) {
  const root = document.createElement('div')
  document.body.appendChild(root)
  const app = createApp({ render: () => h(ctx.Component, props) })
  app.mount(root)
  return { root, unmount() { app.unmount(); root.remove() } }
}

const button = (text, scope = document.body) => {
  const found = [...scope.querySelectorAll('button')].find(item => item.textContent.trim() === text)
  assert.ok(found, 'button: ' + text)
  return found
}
const click = async (element) => {
  element.dispatchEvent(new window.Event('click', { bubbles: true }))
  await flush()
}
const clickButton = async (text, scope = document.body) => { await click(button(text, scope)) }

function fieldControl(container, labelText) {
  const label = [...container.querySelectorAll('label')].find(item => item.textContent.trim() === labelText)
  assert.ok(label, 'label: ' + labelText)
  const id = label.getAttribute('for')
  const control = id ? document.getElementById(id) : label.parentElement.querySelector('input,textarea,select')
  assert.ok(control, 'control: ' + labelText)
  return control
}
async function type(control, value) {
  control.value = value
  control.dispatchEvent(new window.Event('input', { bubbles: true }))
  await flush()
}

function cardFor(title) {
  const node = [...document.querySelectorAll('[data-rule-title]')].find(item => item.textContent.trim() === title)
  assert.ok(node, 'rule title: ' + title)
  let card = node
  while (card && !card.classList?.contains('item-card')) card = card.parentElement
  assert.ok(card, 'rule card: ' + title)
  return card
}
function actionButton(card, action) {
  const found = card.querySelector(`[data-action="${action}"]`)
  assert.ok(found, 'action: ' + action)
  return found
}

test('restriction manager loads rules and creates a new rule with ask by default', async () => {
  const ctx = setup({
    entries: [{
      origin: 'global',
      rule: ruleRecord({ id: 'secrets', title: 'Секреты', kind: 'read_file', match_mode: 'glob', pattern: '.env', action: 'ask', description: 'Не читать env' }),
    }],
  })
  const view = mountRestrictions(ctx, { scope: 'global' })
  try {
    await flush()
    assert.match(view.root.textContent, /Секреты/)
    assert.match(view.root.textContent, /Чтение файла/)
    assert.match(view.root.textContent, /Спрашивать/)
    assert.match(view.root.textContent, /Глобальное/)
    assert.match(view.root.textContent, /\.env/)
    assert.match(view.root.textContent, /claude-agent-acp/)
    assert.deepEqual(ctx.calls[0].input.query, { scope: 'global' })

    await clickButton('+ Добавить')
    assert.match(document.body.textContent, /Добавить правило/)
    assert.equal(document.body.querySelectorAll('[role="switch"]').length, 1, 'only the saved rule has a switch')
    await type(fieldControl(document.body, 'Название'), 'Опасные команды')
    await type(fieldControl(document.body, 'Шаблон'), 'rm -rf')
    await clickButton('Сохранить')

    const saved = ctx.calls.find(call => call.method === 'postRestrictions')
    assert.ok(saved, 'create request')
    assert.deepEqual(saved.input.body, {
      scope: 'global',
      target_id: null,
      kind: 'command',
      pattern: 'rm -rf',
      match_mode: 'substring',
      action: 'ask',
      enabled: true,
      title: 'Опасные команды',
      description: '',
    })
    assert.match(view.root.textContent, /Опасные команды/)
    const createdCard = cardFor('Опасные команды')
    assert.ok(createdCard.querySelector('[role="switch"][aria-label="Активность правила «Опасные команды»"]'))
    assert.match(createdCard.textContent, /Включено/)
    assert.doesNotMatch(document.body.textContent, /Добавить правило/)
  } finally {
    view.unmount()
  }
})

test('restriction manager changes activation from the list and preserves it when editing', async () => {
  const ctx = setup({ entries: [{ origin: 'global', rule: ruleRecord({ id: 'command' }) }] })
  const view = mountRestrictions(ctx, { scope: 'global' })
  try {
    await flush()
    const ruleSwitch = () => cardFor('Правило').querySelector('[role="switch"]')
    ruleSwitch().checked = false
    ruleSwitch().dispatchEvent(new window.Event('change', { bubbles: true }))
    await flush()
    assert.equal(ctx.calls.find(call => call.method === 'putRestrictionsById').input.body.enabled, false)
    assert.match(cardFor('Правило').textContent, /Выключено/)

    await click(actionButton(cardFor('Правило'), 'edit'))
    assert.equal(document.body.querySelectorAll('[role="switch"]').length, 1)
    await type(fieldControl(document.body, 'Название'), 'Изменённое правило')
    await clickButton('Сохранить')
    assert.equal(ctx.calls.filter(call => call.method === 'putRestrictionsById').at(-1).input.body.enabled, false)
    assert.match(cardFor('Изменённое правило').textContent, /Выключено/)
  } finally {
    view.unmount()
  }
})

test('restriction manager shows a server 400 validation error and keeps the form', async () => {
  const ctx = setup({ failPost: 'Invalid regex pattern: unclosed character class' })
  const view = mountRestrictions(ctx, { scope: 'global' })
  try {
    await flush()
    await clickButton('+ Добавить')
    await type(fieldControl(document.body, 'Название'), 'Битый шаблон')
    await type(fieldControl(document.body, 'Шаблон'), '[')
    await clickButton('Сохранить')

    assert.ok(ctx.calls.some(call => call.method === 'postRestrictions'))
    const alerts = [...document.body.querySelectorAll('[role="alert"]')]
    assert.ok(alerts.some(node => /Invalid regex pattern/.test(node.textContent)), 'server error is displayed')
    assert.match(document.body.textContent, /Добавить правило/, 'the modal stays open')
    assert.equal(fieldControl(document.body, 'Название').value, 'Битый шаблон')
    assert.equal(fieldControl(document.body, 'Шаблон').value, '[')
  } finally {
    view.unmount()
  }
})

test('restriction manager explains a missing developer token and reloads once access is available', async () => {
  const state = { failGet: 'Developer token required' }
  const ctx = setup(state)
  const view = mountRestrictions(ctx, { scope: 'global' })
  try {
    await flush()
    assert.match(view.root.querySelector('[role="alert"]').textContent, /откройте настройки в приложении Plangent/)
    assert.doesNotMatch(view.root.textContent, /Developer token required|Правил пока нет|Добавить/)

    state.failGet = ''
    await clickButton('Повторить', view.root)
    assert.equal(view.root.querySelector('[role="alert"]'), null)
    assert.match(view.root.textContent, /Правил пока нет/)
    assert.equal(button('+ Добавить', view.root).disabled, false)
  } finally {
    view.unmount()
  }
})

test('restriction manager excludes, restores and detaches inherited rules for a project', async () => {
  const ctx = setup({
    entries: [
      { origin: 'global', rule: ruleRecord({ id: 'global-rule', title: 'Глобальный секрет', kind: 'read_file', match_mode: 'glob', pattern: '.env', action: 'ask' }) },
      { origin: 'group', rule: ruleRecord({ id: 'group-rule', scope: 'group', target_id: 'group-1', title: 'Правило группы', kind: 'command', match_mode: 'substring', pattern: 'curl', action: 'deny' }) },
      { origin: 'project', rule: ruleRecord({ id: 'project-rule', scope: 'project', target_id: 'project-1', title: 'Своё правило', kind: 'write_file', match_mode: 'glob', pattern: 'migrations/**', action: 'ask' }) },
    ],
  })
  const view = mountRestrictions(ctx, { scope: 'project', targetId: 'project-1' })
  try {
    await flush()
    assert.deepEqual(ctx.calls[0].input.query, { scope: 'project', targetId: 'project-1' })
    assert.match(view.root.textContent, /Глобальное/)
    assert.match(view.root.textContent, /Группа/)
    assert.match(view.root.textContent, /Проект/)
    assert.match(view.root.textContent, /Запрещать/)
    assert.equal(actionButton(cardFor('Своё правило'), 'edit').textContent.trim(), 'Изменить')
    assert.equal(cardFor('Своё правило').querySelector('[data-action="exclude"]'), null)

    await click(actionButton(cardFor('Правило группы'), 'exclude'))
    const excluded = ctx.calls.filter(call => call.method === 'postRestrictionsByIdExclude').at(-1)
    assert.deepEqual(excluded.input, { params: { id: 'group-rule' }, body: { projectId: 'project-1', excluded: true } })
    assert.equal(actionButton(cardFor('Правило группы'), 'exclude').textContent.trim(), 'Вернуть')
    assert.match(cardFor('Правило группы').textContent, /Исключено/)

    await click(actionButton(cardFor('Правило группы'), 'exclude'))
    const restored = ctx.calls.filter(call => call.method === 'postRestrictionsByIdExclude').at(-1)
    assert.deepEqual(restored.input, { params: { id: 'group-rule' }, body: { projectId: 'project-1', excluded: false } })
    assert.equal(actionButton(cardFor('Правило группы'), 'exclude').textContent.trim(), 'Исключить')

    await click(actionButton(cardFor('Глобальный секрет'), 'detach'))
    assert.match(document.body.textContent, /Открепить и изменить/)
    assert.equal(fieldControl(document.body, 'Название').value, 'Глобальный секрет')
    await type(fieldControl(document.body, 'Название'), 'Локальный секрет')
    await clickButton('Открепить и сохранить')

    const detached = ctx.calls.find(call => call.method === 'postRestrictionsByIdDetach')
    assert.ok(detached, 'detach request')
    assert.deepEqual(detached.input.params, { id: 'global-rule' })
    assert.equal(detached.input.body.projectId, 'project-1')
    assert.deepEqual(detached.input.body.overrides, {
      kind: 'read_file',
      pattern: '.env',
      match_mode: 'glob',
      action: 'ask',
      enabled: true,
      title: 'Локальный секрет',
      description: '',
    })
    assert.match(cardFor('Локальный секрет').textContent, /Проект/)
    assert.equal(actionButton(cardFor('Глобальный секрет'), 'exclude').textContent.trim(), 'Вернуть')
  } finally {
    view.unmount()
  }
})

test('an agent proposal opens the usual restriction fields before applying an edited draft', async () => {
  const calls = []
  const load = loader({
    '@features/agent-chat': { useChatStore: () => ({ snapshots: {} }) },
    '../api': { settingsEndpoints: { postRestrictionsProposals: async input => {
      calls.push(plain(input))
      return { proposalSeq: 2, status: 'applied', ruleId: 'readme' }
    } } },
  }, { ResizeObserver: global.ResizeObserver })
  const Component = load('client/src/features/settings/components/RestrictionProposalCard.vue').default
  const proposal = {
    scope: 'project', targetId: 'plangent', targetName: 'Plangent', explanation: 'Ограничить чтение README',
    rule: { title: 'README', kind: 'read_file', match_mode: 'glob', pattern: 'README.md', action: 'deny', description: '' },
  }
  const view = mountRestrictions({ Component }, { proposal, sessionId: 'librarian', seq: 2 })
  try {
    assert.match(view.root.textContent, /Проект «Plangent»/)
    assert.equal(calls.length, 0)
    await clickButton('Проверить и применить')
    assert.equal(calls.length, 0)
    const pattern = fieldControl(document.body, 'Шаблон')
    assert.equal(pattern.value, 'README.md')
    await type(pattern, 'docs/README.md')
    await clickButton('Применить')
    assert.deepEqual(calls, [{
      params: { sessionId: 'librarian', seq: '2' },
      body: { action: 'apply', rule: { ...proposal.rule, pattern: 'docs/README.md' } },
    }])
    assert.match(view.root.textContent, /Применено/)
  } finally {
    view.unmount()
  }
})

test('ChatView shows the restriction rule title in permission cards when present', async () => {
  const snapshots = reactive({})
  const store = {
    snapshots, connect: async () => {}, load: async () => {},
    put() {}, remove: async () => {}, fetchLimits: async () => {}, fetchAgentOptions: async () => {},
  }
  const empty = { props: ['text', 'live', 'sessionId', 'call', 'round', 'commands', 'busy', 'agentId', 'usage', 'projectId', 'workspaceId', 'draftKey'], setup: () => () => h('div') }
  const Badge = {
    inheritAttrs: false,
    props: ['tone', 'dot', 'pulse'],
    setup(props, { attrs, slots }) { return () => h('span', attrs, slots.default?.()) },
  }
  const Button = {
    inheritAttrs: false,
    props: ['variant', 'size', 'type', 'disabled', 'pressed'],
    setup(props, { attrs, slots }) { return () => h('button', attrs, slots.default?.()) },
  }
  const Composer = {
    props: ['commands', 'busy'],
    setup(_props, { expose }) { expose({ setText() {}, focus() {} }); return () => h('div') },
  }
  const mocks = {
    '../api': { agentChatEndpoints: { postAgentSessionsByIdByAction: async () => {}, deleteAgentSessionsByIdQueueByPromptId: async () => {} } },
    '../stores/sessions': { useChatStore: () => store, statusLabel: status => status, statusTone: () => 'neutral' },
    '../utils/interview': { answersMessage: () => [], clarifiedQuestions: () => new Map(), sentAnswers: () => new Map() },
    '../utils/agent-options': { agentSelects: () => [] },
    '../utils/commands': { mergeCommands: () => [] },
    '@features/agents': { useAgentsStore: () => ({ agents: [] }), permissionPolicy: value => value },
    '@features/projects': { useProjectsStore: () => ({ byId: () => ({ kind: 'project' }) }) },
    '@shared/markdown': { MessageMarkdown: empty },
    '@shared/ui/AppButton.vue': { default: Button },
    '@shared/ui/AppEmptyState.vue': { default: empty },
    '@shared/ui/AppBadge.vue': { default: Badge },
    '@shared/ui/icons': { IconChevronRight: empty, IconClose: empty },
    './ChatComposer.vue': { default: Composer },
    './ToolCallCard.vue': { default: empty },
    './InterviewCard.vue': { default: empty },
    './UsageMeter.vue': { default: empty },
    './AgentSettingsBar.vue': { default: empty },
  }
  const ChatView = loader(mocks, { ResizeObserver: global.ResizeObserver })('client/src/features/agent-chat/components/ChatView.vue').default
  snapshots['session'] = {
    session: {
      id: 'session', project_id: 'project', agent_id: 'agent', policy: 'ask', role: 'chat', status: 'waiting', title: 'Чат', reason: 'Нужно разрешение',
      metadata: {}, model: '',
    },
    events: [],
    permissions: [
      {
        permissionId: 'p1',
        toolCall: { toolCallId: 'p1', title: 'Чтение файла .env' },
        options: [],
        restrictionRule: { id: 'r1', title: 'Секреты проекта', kind: 'read_file', action: 'ask' },
      },
      {
        permissionId: 'p2',
        toolCall: { toolCallId: 'p2', title: 'Обычный запрос' },
        options: [],
      },
    ],
    queue: [], streaming: null, commands: [],
  }
  const root = document.createElement('div')
  document.body.appendChild(root)
  const app = createApp({ render: () => h(ChatView, { sessionId: 'session' }) })
  app.mount(root)
  try {
    await flush()
    const cards = [...root.querySelectorAll('.permission')]
    assert.equal(cards.length, 2)
    assert.match(cards[0].textContent, /Правило ограничения/)
    assert.match(cards[0].textContent, /Секреты проекта/)
    assert.match(cards[0].textContent, /Чтение файла \.env/)
    assert.doesNotMatch(cards[1].textContent, /Правило ограничения/)
    assert.doesNotMatch(cards[1].textContent, /Секреты проекта/)
  } finally {
    app.unmount()
    root.remove()
  }
})
