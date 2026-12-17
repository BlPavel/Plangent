const test = require('node:test')
const assert = require('node:assert/strict')
const { parseHTML } = require('linkedom')
const { window } = parseHTML('<html><body></body></html>')
for (const key of ['window', 'document', 'HTMLElement', 'SVGElement', 'Element', 'Node']) global[key] = window[key]
Object.defineProperty(window.HTMLElement.prototype, Symbol.toStringTag, { value: 'HTMLElement' })
window.HTMLElement.prototype.getBoundingClientRect = () => ({ left: 0, right: 200, top: 10, bottom: 30, width: 200, height: 20 })
global.getComputedStyle = window.getComputedStyle = () => ({ transitionDelay: '0s', transitionDuration: '0s', animationDelay: '0s', animationDuration: '0s' })
global.requestAnimationFrame = callback => setTimeout(callback, 0)
global.cancelAnimationFrame = clearTimeout
global.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} }
global.localStorage = { getItem: () => null, setItem() {}, removeItem() {} }
window.innerWidth = 900
window.HTMLElement.prototype.scrollIntoView = function () {}

const { createApp, h, nextTick } = require('vue')
const { loader } = require('./client-test-loader.cjs')
const flush = async (rounds = 3) => {
  for (let i = 0; i < rounds; i++) {
    await new Promise(resolve => setTimeout(resolve, 0))
    await nextTick()
  }
}

function mountTerminals({ commands = [], terminals = [] } = {}) {
  const calls = { commands: [], create: [] }
  const commandEndpoints = {
    projectCommands: async input => {
      calls.commands.push(input)
      return commands
    },
  }
  const terminalEndpoints = {
    getTerminals: async () => terminals,
    getTerminalsShells: async () => [{ id: 'pwsh', label: 'PowerShell 7' }],
    postTerminals: async input => {
      calls.create.push(input)
      return { id: 'shell-' + calls.create.length, projectId: input.body.projectId, title: input.body.commandId ? 'dev' : 'pwsh', shell: 'pwsh', cwd: '/repo', workspaceId: input.body.workspaceId ?? null }
    },
    postTerminalsByIdByAction: async () => ({}),
    deleteTerminalsById: async () => undefined,
    patchTerminalsById: async () => ({}),
  }
  const load = loader({
    '@features/commands': { commandEndpoints },
    '../api': { terminalEndpoints },
    './TerminalPane.vue': { default: { render: () => h('div', { 'data-test-terminal-pane': '1' }) } },
    '@core/stores/app': { useAppStore: () => ({ toast() {} }) },
  }, { setInterval, clearInterval })
  const TerminalsView = load('client/src/features/terminal/components/TerminalsView.vue').default
  const root = document.createElement('div')
  document.body.appendChild(root)
  const app = createApp({ render: () => h(TerminalsView, { projectId: 'project-1', workspaceId: null, visible: true }) })
  app.mount(root)
  return {
    calls, root,
    dispose() { app.unmount(); root.remove() },
  }
}

test('a small run button opens the command dropdown and launches the picked command in a new terminal', async t => {
  const view = mountTerminals({
    commands: [
      { id: 'mise:.:dev', name: 'dev', command: 'mise run dev', source: 'mise', description: 'Start dev server' },
      { id: 'package.json:.:test', name: 'test', command: 'npm run test', source: 'package.json' },
    ],
  })
  t.after(() => view.dispose())
  await flush()
  assert.equal(view.calls.commands[0].params.projectId, 'project-1')
  assert.equal(view.calls.commands[0].query.workspace, '')
  assert.equal(view.calls.create.length, 1, 'entering the terminal opens the usual plain shell')
  assert.equal(view.calls.create[0].body.commandId, undefined)
  assert.equal([...view.root.querySelectorAll('button')].some(element => element.textContent.trim() === 'dev'), false, 'no wall of command buttons')

  const runButton = view.root.querySelector('button[aria-label="Запустить команду"]')
  assert.ok(runButton, 'small run button in the terminal strip')
  runButton.click()
  await flush()
  const menu = document.querySelector('[role="menu"]')
  assert.ok(menu, 'shared UI dropdown')
  assert.equal(menu.querySelector('.command-menu'), null, 'no custom nested scroll container')
  const item = [...menu.querySelectorAll('[role="menuitem"]')].find(element => element.textContent.includes('dev'))
  assert.ok(item, 'discovered command in the dropdown')
  assert.match(item.textContent, /mise run dev/)
  item.click()
  await flush()
  assert.equal(view.calls.create.length, 2)
  assert.equal(view.calls.create[1].body.projectId, 'project-1')
  assert.equal(view.calls.create[1].body.workspaceId, null)
  assert.equal(view.calls.create[1].body.commandId, 'mise:.:dev')
  assert.match(view.root.textContent, /dev/)
})

test('a project without discovered commands still opens a plain shell automatically', async t => {
  const view = mountTerminals({ commands: [] })
  t.after(() => view.dispose())
  await flush()
  assert.equal(view.calls.create.length, 1)
  assert.equal(view.calls.create[0].body.projectId, 'project-1')
  assert.equal(view.calls.create[0].body.workspaceId, null)
  assert.equal(view.calls.create[0].body.commandId, undefined)
})
