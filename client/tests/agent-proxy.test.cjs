const { test } = require('node:test')
const assert = require('node:assert/strict')
const { parseHTML } = require('linkedom')
const { window } = parseHTML('<html><body><div id="app"></div></body></html>')
for (const key of ['window', 'document', 'HTMLElement', 'SVGElement', 'Element', 'Node']) global[key] = window[key]
Object.defineProperty(window.HTMLElement.prototype, Symbol.toStringTag, { value: 'HTMLElement' })
global.getComputedStyle = window.getComputedStyle = () => ({ transitionDelay: '0s', transitionDuration: '0s', animationDelay: '0s', animationDuration: '0s' })
global.requestAnimationFrame = callback => setTimeout(callback, 0)
global.cancelAnimationFrame = clearTimeout
const { createApp, nextTick, reactive } = require('vue')
const { loader } = require('./client-test-loader.cjs')

const flush = async () => { for (let i = 0; i < 2; i++) { await new Promise(resolve => setTimeout(resolve, 0)); await nextTick() } }
function button(text) { const element = [...document.querySelectorAll('button')].find(element => element.textContent.trim() === text); assert.ok(element, text); return element }
async function field(label, value) {
  const element = [...document.querySelectorAll('label')].find(element => element.textContent === label)
  assert.ok(element, label)
  const input = document.getElementById(element.getAttribute('for'))
  input.value = value; input.dispatchEvent(new window.Event('input', { bubbles: true })); await flush()
}

function mountSettings(query, { agents = [], updateAgent = async () => ({}) } = {}) {
  const route = reactive({ query })
  const writes = []
  let proxy = { url: '', username: '', hasPassword: false, ca: '' }
  let reads = 0
  const settingsEndpoints = {
    getAgentProxy: async () => { reads++; return { ...proxy } },
    putAgentProxy: async ({ body }) => {
      writes.push(body)
      proxy = {
        url: body.url,
        username: body.username ?? '',
        hasPassword: body.password === undefined ? proxy.hasPassword : body.password.length > 0,
        ca: body.ca ?? '',
      }
      return { ...proxy }
    },
    checkAgentProxy: async () => ({ ok: true, results: [] }),
  }
  const empty = { render: () => null }
  const agentsStore = reactive({ agents, load: async () => {}, update: async () => {}, create: async () => {}, remove: async () => {} })
  const chatStore = { agentOptions: {}, fetchAgentOptions: async () => {} }
  const load = loader({
    '../api': { settingsEndpoints },
    '../components/ConnectionsSettings.vue': { default: empty },
    '../components/ImprovementNotes.vue': { default: empty },
    '../components/GlobalGitAgent.vue': { default: empty },
    '../components/CommandSlots.vue': { default: empty },
    '@core/stores/app': { useAppStore: () => ({ toast() {}, async confirm() { return true }, currentProject: null }) },
    '@features/agents': {
      agentsEndpoints: { getAgentsPresets: async () => ({}), getAgentsByIdCli: async () => ({ installed: true }), postAgentsByIdUpdate: updateAgent },
      ensureAgentCli: async () => ({ installed: true }), agentAuthHint: () => '',
      getAgentInstallMode: async () => 'ask', saveAgentInstallMode: async () => {},
      DEFAULT_AGENT_INSTALL_MODE: 'ask', useAgentsStore: () => agentsStore,
    },
    '@features/agent-chat': { useChatStore: () => chatStore, modelAndEffort: () => ({ models: [], efforts: [] }) },
    '@features/library': {
      CodeFixerInstructionEditor: empty, InstructionGuideEditor: empty, LibrarianPanel: empty,
      PlanTemplateEditor: empty, SkillsManager: empty,
      libraryAgentKey: Symbol('library-agent'), pageTitledKey: Symbol('page-titled'),
    },
    '@features/projects': { useProjectsStore: () => ({ workProjects: [], agentFor: () => null }) },
    'vue-router': { useRoute: () => route },
  })
  const root = document.createElement('div')
  document.body.appendChild(root)
  const app = createApp(load('client/src/features/settings/views/SettingsView.vue').default)
  app.mount(root)
  return { route, writes, reads: () => reads, app, root, unmount() { app.unmount(); root.remove() } }
}

test('proxy form preserves write-only credentials, saves replacements and reports connection failures', async t => {
  const writes = []
  let checks = 0
  const load = loader({ '../api': { settingsEndpoints: {
    getAgentProxy: async () => ({ url: 'http://proxy.company:8080', username: 'employee', hasPassword: true }),
    putAgentProxy: async ({ body }) => { writes.push(body); return { url: body.url, username: body.username, hasPassword: body.password !== '' } },
    checkAgentProxy: async () => { checks++; return { ok: false, results: [{ host: 'api.openai.com', ok: false, error: 'Прокси недоступен' }] } },
  } } })
  const app = createApp(load('client/src/features/settings/components/AgentProxySettings.vue').default)
  app.mount('#app'); t.after(() => app.unmount()); await flush()
  const password = document.querySelector('input[type="password"]')
  assert.equal(password.value, '')
  assert.equal(password.placeholder, 'Пароль сохранён')
  await field('Логин', 'another-employee')
  assert.equal(button('Проверить подключение').disabled, true)
  button('Сохранить').click(); await flush()
  assert.equal(writes.length, 1); assert.equal(Object.hasOwn(writes[0], 'password'), false)
  await field('Пароль', 'new-private-password')
  button('Сохранить').click(); await flush()
  assert.equal(writes[1].password, 'new-private-password')
  assert.equal(password.value, '', 'clear the secret after saving')
  button('Проверить подключение').click(); await flush()
  assert.equal(checks, 1)
  assert.match(document.querySelector('[role="status"]').parentElement.textContent, /Прокси недоступен/)
  button('Удалить сохранённый пароль').click(); await flush()
  button('Сохранить').click(); await flush()
  assert.equal(writes[2].password, '')
})

test('settings navigation has no separate proxy tab', () => {
  const { SETTINGS_NAV } = loader()('client/src/features/settings/utils/nav.ts')
  assert.equal(SETTINGS_NAV.some(item => item.id === 'proxy' || item.page === 'proxy' || item.children?.some(child => child.page === 'proxy')), false)
})

test('agents tab opens the proxy form in a modal and updates status after saving', async t => {
  const view = mountSettings({})
  t.after(() => view.unmount()); await flush()
  const proxyRow = () => [...document.querySelectorAll('.install-policy')].find(element => element.textContent.includes('Прокси для агентов'))
  assert.ok(proxyRow())
  assert.match(proxyRow().textContent, /Не настроен/)
  button('Настроить…').click(); await flush()
  assert.match(document.body.textContent, /Прокси для агентов/)
  await field('Адрес прокси', 'http://proxy.company:8080')
  const readsBeforeSave = view.reads()
  button('Сохранить').click(); await flush()
  assert.equal(view.writes.length, 1)
  assert.equal(view.writes[0].url, 'http://proxy.company:8080')
  assert.equal(view.reads(), readsBeforeSave, 'saving updates the status without re-reading the proxy')
  assert.match(proxyRow().textContent, /http:\/\/proxy\.company:8080/)
  assert.doesNotMatch(proxyRow().textContent, /Не настроен/)
})

test('?tab=proxy opens the agents tab with the proxy modal', async t => {
  const view = mountSettings({ tab: 'proxy' })
  t.after(() => view.unmount()); await flush()
  assert.ok(document.body.textContent.includes('Установка CLI агентов'))
  assert.ok([...document.querySelectorAll('label')].some(label => label.textContent === 'Адрес прокси'))
})

test('switching to ?tab=proxy opens the proxy modal on the agents tab', async t => {
  const view = mountSettings({})
  t.after(() => view.unmount()); await flush()
  assert.equal([...document.querySelectorAll('label')].some(label => label.textContent === 'Адрес прокси'), false)
  view.route.query.tab = 'proxy'; await flush()
  assert.ok(document.body.textContent.includes('Установка CLI агентов'))
  assert.ok([...document.querySelectorAll('label')].some(label => label.textContent === 'Адрес прокси'))
})

test('updating one agent keeps its loading state while another agent updates', async t => {
  const agent = (id, name) => ({
    id, name, use_proxy: false, command: id, update_command: `update-${id}`,
    acp_command: id, acp_args: [], env: {}, model: '', reasoning_effort: '', layout_profile: null,
  })
  const pending = new Map()
  const view = mountSettings({}, {
    agents: [agent('a1', 'Agent One'), agent('a2', 'Agent Two')],
    updateAgent: ({ params }) => new Promise(resolve => { pending.set(params.id, resolve) }),
  })
  t.after(() => view.unmount()); await flush()
  const updateButtons = () => [...document.querySelectorAll('button')].filter(button => /Обновить|Обновление…/.test(button.textContent))
  assert.deepEqual(updateButtons().map(button => button.textContent.trim()), ['⟳ Обновить', '⟳ Обновить'])

  updateButtons()[0].click(); await flush()
  assert.deepEqual(updateButtons().map(button => button.textContent.trim()), ['Обновление…', '⟳ Обновить'])
  assert.equal(updateButtons()[0].disabled, true)
  assert.equal(updateButtons()[1].disabled, false)

  updateButtons()[1].click(); await flush()
  assert.deepEqual(updateButtons().map(button => button.textContent.trim()), ['Обновление…', 'Обновление…'])
  assert.equal(updateButtons()[0].disabled, true)
  assert.equal(updateButtons()[1].disabled, true)

  pending.get('a1')({}); await flush()
  assert.deepEqual(updateButtons().map(button => button.textContent.trim()), ['⟳ Обновить', 'Обновление…'])
  assert.equal(updateButtons()[0].disabled, false)
  assert.equal(updateButtons()[1].disabled, true)

  pending.get('a2')({}); await flush()
  assert.deepEqual(updateButtons().map(button => button.textContent.trim()), ['⟳ Обновить', '⟳ Обновить'])
  assert.equal(updateButtons()[0].disabled, false)
  assert.equal(updateButtons()[1].disabled, false)
})
