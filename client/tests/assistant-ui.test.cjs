const test = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const { window } = require('linkedom').parseHTML('<html><body><div id="app"></div></body></html>')
for (const key of ['window', 'document', 'HTMLElement', 'HTMLInputElement', 'HTMLTextAreaElement', 'SVGElement', 'Element', 'Node', 'Document', 'ShadowRoot']) global[key] = window[key]
Object.defineProperty(window.HTMLElement.prototype, Symbol.toStringTag, { value: 'HTMLElement' })
window.HTMLElement.prototype.getBoundingClientRect = () => ({ left: 0, right: 300, top: 10, bottom: 30, width: 300, height: 20 })
global.getComputedStyle = window.getComputedStyle = () => ({ transitionDelay: '0s', transitionDuration: '0s', animationDelay: '0s', animationDuration: '0s' })
global.requestAnimationFrame = callback => setTimeout(callback, 0)
global.cancelAnimationFrame = clearTimeout
global.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} }
global.localStorage = { getItem: () => null, setItem() {}, removeItem() {} }
const storage = new Map()
global.sessionStorage = {
  getItem: key => storage.get(key) ?? null,
  setItem: (key, value) => storage.set(key, String(value)),
  removeItem: key => storage.delete(key),
  clear: () => storage.clear(),
}
global.location = { protocol: 'http:', host: 'localhost', hash: '', pathname: '/', search: '' }
window.localStorage = global.localStorage
window.sessionStorage = global.sessionStorage
window.location = global.location

const { createApp, h, reactive, ref, computed, nextTick } = require('vue')
const { createPinia, setActivePinia } = require('pinia')
const { loader } = require('./client-test-loader.cjs')

const flush = async (rounds = 4) => {
  for (let i = 0; i < rounds; i++) {
    await new Promise(resolve => setTimeout(resolve, 0))
    await nextTick()
  }
}
const response = (data, status = 200) => new Response(JSON.stringify(data), { status, headers: { 'content-type': 'application/json' } })
const plain = value => JSON.parse(JSON.stringify(value))

const BASE_GLOBALS = {
  location: global.location,
  sessionStorage: global.sessionStorage,
  localStorage: global.localStorage,
  WebSocket: class { close() {} send() {} },
  ResizeObserver: global.ResizeObserver,
  getComputedStyle: global.getComputedStyle,
  requestAnimationFrame: global.requestAnimationFrame,
  cancelAnimationFrame: global.cancelAnimationFrame,
  fetch: (...args) => global.fetch(...args),
  Event: window.Event,
  CustomEvent: window.Event,
  HTMLElement: window.HTMLElement,
  HTMLInputElement: window.HTMLInputElement,
  HTMLTextAreaElement: window.HTMLTextAreaElement,
  Element: window.Element,
}

const uiLoader = loader({}, BASE_GLOBALS)
const realUi = {
  AppProposalCard: uiLoader('client/src/shared/ui/AppProposalCard.vue').default,
  AppItemCard: uiLoader('client/src/shared/ui/AppItemCard.vue').default,
  AppButton: uiLoader('client/src/shared/ui/AppButton.vue').default,
}

const SelectStub = {
  name: 'AppSelect',
  props: ['id', 'modelValue', 'options', 'label', 'placeholder', 'heading', 'block'],
  emits: ['update:modelValue'],
  setup(props, { emit }) {
    return () => h('div', { class: 'select-stub', 'data-select-id': props.id, 'data-model-value': props.modelValue }, [
      h('button', {
        type: 'button',
        onClick: () => emit('update:modelValue', props.options.find(option => !option.disabled)?.value ?? ''),
      }, props.modelValue || props.placeholder || ''),
      ...(props.options ?? []).map(option => h('div', {
        key: option.value,
        'data-option-value': option.value,
        'data-option-disabled': String(!!option.disabled),
        'data-option-description': option.description ?? '',
      }, option.label)),
    ])
  },
}

const ChatComposerStub = {
  name: 'ChatComposer',
  props: ['projectId', 'workspaceId', 'draftKey', 'commands', 'busy', 'disabled', 'initialText', 'placeholder'],
  emits: ['send', 'cancel', 'error'],
  setup(props, { emit, expose }) {
    expose({ focus() {}, setText() {} })
    return () => h('div', {
      class: 'composer-stub',
      'data-chat-composer': '',
      'data-initial-text': props.initialText ?? '',
      'data-disabled': String(!!props.disabled),
    }, [
      h('button', {
        type: 'button',
        disabled: props.disabled,
        onClick: () => emit('send', [{ type: 'text', text: 'Запрос' }]),
      }, 'Отправить'),
    ])
  },
}

const ChatViewStub = {
  name: 'ChatView',
  props: ['sessionId', 'workspaceId', 'initialContent', 'initialGit', 'cards', 'noProjectContext', 'noComposer', 'start', 'agentOptions'],
  emits: ['session'],
  setup(props, { expose }) {
    const text = ref('')
    expose({ setText(value) { text.value = value }, focus() {} })
    return () => h('div', {
      class: 'chat-view-stub',
      'data-chat-session': props.sessionId,
      'data-chat-no-project-context': String(!!props.noProjectContext),
      'data-chat-cards': (props.cards ?? []).join(','),
      'data-chat-agent-options': (props.agentOptions ?? []).map(option => `${option.value}:${option.disabled ? 'disabled' : 'enabled'}:${option.description ?? ''}`).join('|'),
      'data-chat-initial-content': JSON.stringify(props.initialContent ?? null),
      'data-chat-text': text.value,
    })
  },
}

const RestrictionProposalCardStub = {
  name: 'RestrictionProposalCard',
  props: ['proposal', 'sessionId', 'seq'],
  emits: ['applied', 'discuss'],
  setup() { return () => h('div', { 'data-restriction-proposal-card': '' }) },
}

const AgentSettingsBarStub = { name: 'AgentSettingsBar', props: ['policy', 'selects', 'locked', 'busy'], emits: ['change'], setup: () => () => h('div', { 'data-agent-settings-bar': '' }) }

function createEventBus() {
  const handlers = new Set()
  return {
    handlers,
    onServerEvent(handler) {
      handlers.add(handler)
      return () => handlers.delete(handler)
    },
    emit(event) {
      for (const handler of [...handlers]) handler(event)
    },
  }
}

function createAssistantHarness(responses) {
  const bus = createEventBus()
  const settingsListeners = new Set()
  const calls = []
  const chatSessions = reactive([])
  const chatStore = {
    sessions: chatSessions,
    snapshots: reactive({}),
    agentOptions: {},
    put(session) {
      const index = chatSessions.findIndex(item => item.id === session.id)
      if (index < 0) chatSessions.unshift(session)
      else chatSessions[index] = session
    },
    async load() {}, async connect() {}, remove: async () => {}, fetchLimits: async () => {}, fetchAgentOptions: async () => {},
  }
  const projectsStore = { load: async () => { calls.push({ type: 'projects.load' }) } }
  const agentsStore = { load: async () => { calls.push({ type: 'agents.load' }) } }
  const feedbackStore = { settings: {}, loadSettings: async () => { calls.push({ type: 'feedback.loadSettings' }) } }
  const toasts = []
  const appMock = { toast: (message, tone) => toasts.push([message, tone]) }
  let fetchHandler = responses
  global.fetch = async (url, options = {}) => {
    const entry = { url, method: options.method ?? 'GET', headers: options.headers ?? {}, body: options.body }
    calls.push(entry)
    return fetchHandler(url, options, entry)
  }
  window.fetch = global.fetch
  const mocks = {
    '@core/api/events': bus,
    '@core/stores/app': { useAppStore: () => appMock },
    '@shared/ui': realUi,
    '@shared/ui/AppSelect.vue': { default: SelectStub },
    '@features/agent-chat': {
      ChatView: ChatViewStub,
      ChatComposer: ChatComposerStub,
      AgentSettingsBar: AgentSettingsBarStub,
      useChatStore: () => chatStore,
      useAgentLaunchOptions: () => ({
        resolvedSelects: computed(() => []),
        launch: () => ({ model: '', mode: '', config: {} }),
        pick: () => {},
      }),
      statusLabel: status => status,
    },
    '@features/settings': {
      RestrictionProposalCard: RestrictionProposalCardStub,
      onSettingsChanged(handler) {
        settingsListeners.add(handler)
        return () => settingsListeners.delete(handler)
      },
    },
    '@features/projects': { useProjectsStore: () => projectsStore },
    '@features/agents': { useAgentsStore: () => agentsStore },
    '@features/feedback': { useFeedbackStore: () => feedbackStore },
  }
  const load = loader(mocks, BASE_GLOBALS)
  const pinia = createPinia()
  setActivePinia(pinia)
  const storeModule = load('client/src/features/assistant/stores/assistant.ts')
  const store = storeModule.useAssistantStore()
  const component = load('client/src/features/assistant/components/AssistantDrawer.vue').default
  const SettingsProposalCard = load('client/src/features/assistant/components/SettingsProposalCard.vue').default
  return {
    bus, calls, chatStore, chatSessions, toasts, pinia, store, component, SettingsProposalCard, load,
    triggerSettingsChanged(event) {
      for (const listener of [...settingsListeners]) listener(event)
    },
    setFetch(handler) { fetchHandler = handler },
  }
}

function mountComponent(Component, props = {}, { pinia, slots, globalComponents, globalProperties } = {}) {
  const host = document.createElement('div')
  document.body.append(host)
  const app = createApp({ render: () => h(Component, props, slots) })
  if (pinia) app.use(pinia)
  for (const [name, component] of Object.entries(globalComponents ?? {})) app.component(name, component)
  if (globalProperties) Object.assign(app.config.globalProperties, globalProperties)
  app.mount(host)
  return { host, app, dispose() { app.unmount(); host.remove() } }
}

test('AssistantDrawer opens together with CodeSidePanel inside the shared App shell without resizing or blocking the left content', async () => {
  const bus = createEventBus()
  const settingsListeners = new Set()
  const project = {
    id: 'project-1', kind: 'project', name: 'Проект', key: 'project', repo_path: '/tmp/repo', group_id: null,
    config: {}, git_settings: {}, description: '', default_agent_id: null, hide_from_git: false,
  }
  const projectsStore = reactive({
    projects: [project], loading: false, syncProgress: {},
    load: async () => {},
    byId: id => projectsStore.projects.find(item => item.id === id) ?? null,
  })
  const appStore = reactive({
    currentProject: project, currentTask: null, codeScreenCount: 0,
    toast() {}, setTargetHandlers() {}, restoreProject() {},
  })
  const route = reactive({ path: '/', fullPath: '/', params: {}, query: {} })
  const chatStore = reactive({
    sessions: [], snapshots: {}, agentOptions: {},
    connect() {}, put() {}, load: async () => {}, fetchLimits: async () => {}, fetchAgentOptions: async () => {},
  })
  const codeStore = reactive({
    projectId: 'project-1', workspaceId: undefined, trees: {}, selectedPath: null, includeIgnored: false, repository: null,
    shownChanges: [], shownStats: {}, base: 'head', remoteRef: '', baseRound: null, effectiveBase: 'head', changes: [], file: null, error: null,
    loadTree: async () => {}, setIncludeIgnored: async () => {}, stop() {}, start: async () => {}, selectFile: async () => {}, setBase: async () => {},
  })
  const gitStore = reactive({ branches: [], stop() {}, start: async () => {} })
  const panelState = reactive({ projectId: 'project-1', workspaceId: null, files: [], active: null, list: 'changes', base: 'head', baseRound: null })
  const sidePanels = { place: () => panelState, open() {}, close() {}, closeAll() {}, closeOthers() {} }
  const NullStub = { name: 'NullStub', setup: () => () => h('div') }
  const IconStub = { name: 'IconStub', setup: () => () => h('span', { 'aria-hidden': 'true' }) }
  const codeLoader = loader({
    '@features/agent-chat': { mentionText: () => '' },
    '../composables/useMentionDrag': { useMentionDrag: () => () => {} },
    '@shared/ui/AppButton.vue': { default: NullStub },
    '@shared/ui/AppTabs.vue': { default: NullStub },
    '@shared/code-viewer': { FileTree: NullStub },
    '@core/stores/app': { useAppStore: () => appStore },
    '../stores/links': { useCodeLinkStore: () => ({ peek: () => null, take: () => null }) },
    '../stores/code': { useCodeStore: () => codeStore },
    '../stores/git': { useGitStore: () => gitStore },
    '../stores/context': { provideCodeStores: () => {} },
    '../stores/side-panel': { sidePlaceKey: (projectId, workspaceId) => projectId + ':' + (workspaceId ?? ''), useSidePanelStore: () => sidePanels },
    './BaseSwitcher.vue': { default: NullStub }, './ChangesList.vue': { default: NullStub }, './CodeFileTabs.vue': { default: NullStub },
    './FileViewer.vue': { default: NullStub }, './SearchPanel.vue': { default: NullStub },
  }, BASE_GLOBALS)
  const RealCodeSidePanel = codeLoader('client/src/features/code/components/CodeSidePanel.vue').default
  const SelectStub = {
    name: 'AppSelect',
    props: ['id', 'modelValue', 'options', 'label', 'placeholder', 'heading', 'block'],
    emits: ['update:modelValue'],
    setup(props, { emit }) {
      return () => h('div', { class: 'select-stub', 'data-select-id': props.id, 'data-model-value': props.modelValue }, [
        h('button', { type: 'button', onClick: () => emit('update:modelValue', props.options.find(option => !option.disabled)?.value ?? '') }, props.modelValue || props.placeholder || ''),
        ...(props.options ?? []).map(option => h('div', {
          key: option.value, 'data-option-value': option.value,
          'data-option-disabled': String(!!option.disabled), 'data-option-description': option.description ?? '',
        }, option.label)),
      ])
    },
  }
  const ChatComposerStub = { name: 'ChatComposer', props: ['disabled'], emits: ['send'], setup: () => () => h('div', { 'data-chat-composer': '' }) }
  const ChatViewStub = { name: 'ChatView', props: ['sessionId'], emits: ['session'], setup: () => () => h('div', { class: 'chat-view-stub' }) }
  const AgentSettingsBarStub = { name: 'AgentSettingsBar', setup: () => () => h('div', { 'data-agent-settings-bar': '' }) }
  const TerminalDockStub = { name: 'TerminalDock', setup: (_, { slots }) => () => h('div', { 'data-terminal-dock': '' }, [slots.default?.(), slots.buttons?.()]) }
  const RouterLinkStub = { props: ['to'], setup(props, { slots }) { return () => h('a', { href: String(props.to) }, slots.default?.()) } }
  let leftClicks = 0
  const RouterViewStub = {
    name: 'RouterView',
    setup() {
      return () => h('section', { class: 'settings-screen', 'data-settings-screen': '' }, [
        h('button', { type: 'button', 'data-settings-action': '', onClick: () => { leftClicks += 1 } }, 'Настройка слева'),
        h('div', { 'data-settings-field': '' }, 'Поле слева'),
      ])
    },
  }
  const settingsMock = {
    settingsEndpoints: { getHealth: async () => ({ version: 'test' }) },
    RestrictionProposalCard: RestrictionProposalCardStub,
    onSettingsChanged(handler) {
      settingsListeners.add(handler)
      return () => settingsListeners.delete(handler)
    },
  }
  const appLoader = loader({
    '@core/api/events': bus,
    '@core/stores/app': { useAppStore: () => appStore },
    '@core/platform': { platform: { onNotificationClick() {} } },
    '@shared/ui': { ...realUi, AppPopover: NullStub },
    '@shared/ui/icons': { IconAgent: IconStub, IconSidebar: IconStub, IconClose: IconStub },
    '@shared/ui/AppSelect.vue': { default: SelectStub },
    '@shared/markdown': { MarkdownLinkHandlerKey: Symbol('markdown-link') },
    '@features/settings': settingsMock,
    '@features/projects': { ProjectFormModal: NullStub, ProjectTree: NullStub, useProjectsStore: () => projectsStore },
    '@features/agents': { useAgentsStore: () => reactive({ agents: [], load: async () => {} }) },
    '@features/feedback': { useFeedbackStore: () => reactive({ settings: {}, loadSettings: async () => ({}) }) },
    '@features/agent-chat': {
      useChatStore: () => chatStore,
      useComposerTargetsStore: () => ({ insertMention: async () => true }),
      ChatView: ChatViewStub, ChatComposer: ChatComposerStub, AgentSettingsBar: AgentSettingsBarStub,
      useAgentLaunchOptions: () => ({ resolvedSelects: computed(() => []), launch: () => ({ model: '', mode: '', config: {} }), pick: () => {} }),
      statusLabel: status => status,
    },
    '@features/code': {
      CodeSidePanel: RealCodeSidePanel,
      CodeSideToggle: NullStub,
      startCodeNotifications() {},
      requestCodeOpen() {},
      codeTarget: () => '/',
      resolveCodeLink: () => ({ kind: 'outside' }),
      useCodeAttentionStore: () => ({ start() {}, forCode: () => [] }),
      useCodeLinkStore: () => ({ forgetWorkspace() {}, forgetProject() {}, peek: () => null, take: () => null }),
      useSidePanelStore: () => ({ forgetWorkspace() {}, forgetProject() {} }),
    },
    '@features/terminal': { TerminalDock: TerminalDockStub },
    '@features/tasks': {
      startQueueNotifications() {},
      useBlockedQueuesStore: () => ({ start() {}, forProject: () => [] }),
      useWorkStore: () => reactive({ entries: [] }),
    },
    '@features/updates': { UpdateStatus: NullStub },
    './ToastHost.vue': { default: NullStub },
    './ConfirmHost.vue': { default: NullStub },
    'vue-router': {
      useRouter: () => ({ currentRoute: route, push: async () => {} }),
      useRoute: () => route,
    },
  }, BASE_GLOBALS)
  const AppComponent = appLoader('client/src/app/App.vue').default
  const assistantLoad = appLoader('client/src/features/assistant/stores/assistant.ts')
  global.fetch = async url => {
    if (String(url) === '/api/assistant/agents') return response([
      { id: 'claude', name: 'Claude', active: true, verified_tool_interception: true },
    ])
    if (String(url) === '/api/assistant/sessions') return response([])
    if (String(url) === '/api/assistant/proposals') return response([])
    return response({})
  }
  window.fetch = global.fetch
  const originalLocalStorageGet = global.localStorage.getItem
  global.localStorage.getItem = key => key === 'code.side.open' ? '1' : null
  const originalRect = window.HTMLElement.prototype.getBoundingClientRect
  window.HTMLElement.prototype.getBoundingClientRect = function () {
    const width = this.matches?.('.content-body') ? 1200
      : this.matches?.('.content-view') ? 760
        : this.matches?.('[data-settings-screen]') ? 720
          : this.matches?.('.csp') ? 440
            : this.matches?.('.assistant-drawer') ? 460
              : 300
    return { left: 0, right: width, top: 10, bottom: 30, width, height: 20 }
  }
  const pinia = createPinia()
  setActivePinia(pinia)
  let mount
  try {
    mount = mountComponent(AppComponent, {}, {
      pinia,
      globalComponents: { RouterLink: RouterLinkStub, RouterView: RouterViewStub },
      globalProperties: { $route: route, $router: { push: async () => {} } },
    })
    await flush()
    const layout = mount.host.querySelector('#layout')
    const main = layout.querySelector('main.content')
    const contentBody = layout.querySelector('.content-body')
    const contentView = layout.querySelector('.content-view')
    const settingsScreen = layout.querySelector('[data-settings-screen]')
    const settingsAction = layout.querySelector('[data-settings-action]')
    const codeSidePanel = layout.querySelector('.csp')
    assert.ok(layout && main && contentBody && contentView && settingsScreen && settingsAction)
    assert.ok(codeSidePanel, 'CodeSidePanel is open in the shared production shell')
    assert.equal(layout.querySelector('[data-assistant-drawer]'), null)
    const contentChildrenBefore = [...contentBody.children]
    const codePanelBefore = codeSidePanel
    const widthBefore = { contentView: contentView.getBoundingClientRect().width, settings: settingsScreen.getBoundingClientRect().width, body: contentBody.getBoundingClientRect().width }
    const beforeStyle = contentView.getAttribute('style')
    settingsAction.click()
    assert.equal(leftClicks, 1, 'left content is interactive before Assistant opens')

    const assistantToggle = layout.querySelector('.assistant-link')
    assert.ok(assistantToggle, 'Assistant entry is in the shared sidebar')
    assistantToggle.dispatchEvent(new window.Event('click', { bubbles: true }))
    await flush()
    const drawer = layout.querySelector('[data-assistant-drawer]')
    assert.ok(drawer, 'drawer opens in the shared App shell')
    assert.ok(layout.contains(drawer), 'drawer is mounted in the App layout root')
    assert.equal(drawer.parentElement, layout, 'drawer is a root-level sibling of main, not a child of content-body')
    assert.equal(main.contains(drawer), false)
    assert.equal(contentBody.contains(drawer), false)
    assert.equal(contentBody.querySelector('.csp'), codePanelBefore, 'CodeSidePanel stays open and mounted')
    assert.deepEqual([...contentBody.children], contentChildrenBefore, 'content-body keeps its children and order')
    assert.equal(contentView.getAttribute('style'), beforeStyle, 'content-view keeps its inline layout')
    assert.equal(contentView.getBoundingClientRect().width, widthBefore.contentView, 'left content keeps its width')
    assert.equal(settingsScreen.getBoundingClientRect().width, widthBefore.settings, 'settings screen keeps its width')
    assert.equal(contentBody.getBoundingClientRect().width, widthBefore.body, 'three-column content-body keeps its width')
    assert.equal(drawer.getBoundingClientRect().width > 0, true)
    assert.equal(contentView.getAttribute('inert'), null)
    assert.equal(settingsScreen.getAttribute('inert'), null)
    assert.equal(settingsScreen.getAttribute('aria-hidden'), null)
    assert.equal(document.body.style.overflow, '')
    settingsScreen.scrollTop = 120
    settingsAction.click()
    assert.equal(leftClicks, 2, 'left content remains clickable while Assistant is open')
    assert.equal(drawer.querySelector('[data-assistant-backdrop], .assistant-backdrop, .backdrop, .overlay, .modal-backdrop'), null)
    assert.equal(document.querySelector('[data-assistant-backdrop], .assistant-backdrop, .modal-backdrop'), null)

    const assistantStyle = fs.readFileSync('client/src/features/assistant/components/AssistantDrawer.vue', 'utf8')
    assert.match(assistantStyle, /position:\s*fixed/)
    assert.match(assistantStyle, /top:\s*0/)
    assert.match(assistantStyle, /right:\s*0/)
    assert.match(assistantStyle, /bottom:\s*0/)
    assert.doesNotMatch(assistantStyle, /backdrop|inset:\s*0/)
    const appStyle = fs.readFileSync('client/src/app/App.vue', 'utf8')
    assert.match(appStyle, /\.content-body\s*\{[^}]*display:\s*flex/)

    layout.querySelector('[data-assistant-close]').click()
    await flush()
    assert.equal(layout.querySelector('[data-assistant-drawer]'), null)
    assert.equal(contentBody.querySelector('.csp'), codePanelBefore)
    assert.equal(codeSidePanel.isConnected, true)
  } finally {
    mount?.dispose()
    window.HTMLElement.prototype.getBoundingClientRect = originalRect
    global.localStorage.getItem = originalLocalStorageGet
  }
})

test('AssistantDrawer loads GET /api/assistant/agents and disables incompatible custom adapters with an explanation', async () => {
  const harness = createAssistantHarness(async url => {
    if (url === '/api/assistant/agents') return response([
      { id: 'claude', name: 'Claude', active: true, verified_tool_interception: true },
      { id: 'custom', name: 'Custom adapter', active: true, verified_tool_interception: false },
      { id: 'inactive', name: 'Inactive', active: false, verified_tool_interception: true },
    ])
    if (url === '/api/assistant/sessions') return response([])
    if (url === '/api/assistant/proposals') return response([])
    return response({})
  })
  harness.store.openDrawer()
  const mount = mountComponent(harness.component, {}, { pinia: harness.pinia })
  try {
    await flush()
    assert.ok(harness.calls.some(call => call.method === 'GET' && call.url === '/api/assistant/agents'))
    const select = mount.host.querySelector('[data-select-id="assistant-agent-select"]')
    assert.ok(select)
    const option = id => select.querySelector(`[data-option-value="${id}"]`)
    assert.equal(option('claude').getAttribute('data-option-disabled'), 'false')
    assert.equal(option('claude').getAttribute('data-option-description'), '')
    assert.equal(option('custom').getAttribute('data-option-disabled'), 'true')
    assert.match(option('custom').getAttribute('data-option-description'), /перехват файловых операций/)
    assert.equal(option('inactive').getAttribute('data-option-disabled'), 'true')
    const note = mount.host.querySelector('[data-assistant-incompatible]')
    assert.match(note.textContent, /Custom adapter/)
    assert.match(note.textContent, /перехват файловых операций/)
    assert.equal(select.getAttribute('data-model-value'), 'claude')
    assert.ok(mount.host.querySelectorAll('[data-assistant-example]').length > 0, 'starter examples are shown in an empty Assistant chat')
    assert.match(mount.host.textContent, /Как устроены проекты и группы/)
  } finally {
    mount.dispose()
  }
})

test('AssistantDrawer keeps the selection empty and blocks sending and starter examples when no active compatible agent exists', async () => {
  const harness = createAssistantHarness(async url => {
    if (url === '/api/assistant/agents') return response([
      { id: 'inactive', name: 'Inactive Claude', active: false, verified_tool_interception: true },
      { id: 'custom', name: 'Custom adapter', active: true, verified_tool_interception: false },
    ])
    if (url === '/api/assistant/sessions') return response([])
    if (url === '/api/assistant/proposals') return response([])
    return response({})
  })
  harness.store.openDrawer()
  const mount = mountComponent(harness.component, {}, { pinia: harness.pinia })
  try {
    await flush()
    const select = mount.host.querySelector('[data-select-id="assistant-agent-select"]')
    assert.ok(select)
    assert.equal(select.getAttribute('data-model-value'), '', 'no active compatible agent is auto-selected')
    assert.match(mount.host.querySelector('.assistant-warning').textContent, /Нет совместимых агентов/)
    const examples = [...mount.host.querySelectorAll('[data-assistant-example]')]
    assert.ok(examples.length > 0)
    assert.ok(examples.every(button => button.disabled || button.hasAttribute('disabled')), 'starter examples are disabled')
    assert.equal(mount.host.querySelector('[data-chat-composer]').getAttribute('data-disabled'), 'true')
    for (const example of examples) example.dispatchEvent(new window.Event('click', { bubbles: true }))
    mount.host.querySelector('[data-chat-composer] button')?.dispatchEvent(new window.Event('click', { bubbles: true }))
    await flush()
    assert.equal(harness.calls.filter(call => call.method === 'POST' && call.url === '/api/assistant/sessions').length, 0)
  } finally {
    mount.dispose()
  }
})

test('AssistantDrawer reuses ChatView with no-project context, proposal slots, assistant cards and filtered agent switch options', async () => {
  const proposals = [{
    id: 'proposal-1', session_id: 'assistant-session', scope: 'group', target_id: 'group-1', target_name: 'Команда',
    explanation: 'Настроить группу', operations: [], diff: [{ label: 'Описание', path: 'description', before: null, after: 'Новое' }],
    status: 'pending', created_at: '2026-12-29T00:00:00.000Z', updated_at: '2026-12-29T00:00:00.000Z',
  }]
  const sessions = [{
    id: 'assistant-session', project_id: null, task_id: null, step_ids: [], acp_session_id: null,
    agent_id: 'claude', model: '', title: 'Чат Помощника', status: 'ready', reason: '', policy: 'read-only',
    role: 'assistant', metadata: {}, created_at: '2026-12-29T00:00:00.000Z', updated_at: '2026-12-29T00:00:00.000Z', last_message_at: null,
  }]
  const harness = createAssistantHarness(async url => {
    if (url === '/api/assistant/agents') return response([
      { id: 'claude', name: 'Claude', active: true, verified_tool_interception: true },
      { id: 'custom', name: 'Custom adapter', active: true, verified_tool_interception: false },
    ])
    if (url === '/api/assistant/sessions') return response(sessions)
    if (url.startsWith('/api/assistant/proposals')) return response(proposals)
    return response({})
  })
  harness.store.openDrawer()
  const mount = mountComponent(harness.component, {}, { pinia: harness.pinia })
  try {
    await flush()
    const chat = mount.host.querySelector('[data-chat-session="assistant-session"]')
    assert.ok(chat, 'ChatView is rendered for the last Assistant session')
    assert.equal(chat.getAttribute('data-chat-no-project-context'), 'true')
    assert.match(chat.getAttribute('data-chat-cards'), /propose_settings_change/)
    assert.match(chat.getAttribute('data-chat-cards'), /propose_restriction_rule/)
    assert.match(chat.getAttribute('data-chat-agent-options'), /claude:enabled:/)
    assert.match(chat.getAttribute('data-chat-agent-options'), /custom:disabled:Недоступен: адаптер не поддерживает перехват/)
  } finally {
    mount.dispose()
  }
})

test('SettingsProposalCard shows masked secrets, applies with X-Plangent-Developer-Token and handles 409/stale', async () => {
  const pending = {
    id: 'proposal-1', session_id: 'assistant-session', scope: 'group', target_id: 'group-1', target_name: 'Команда',
    explanation: 'Настроить переменные окружения',
    operations: [{ kind: 'project_update', patch: { extra_env: { API_TOKEN: '[REDACTED]', PLAIN: 'new' } } }],
    diff: [
      { label: 'extra_env.API_TOKEN', path: 'config.extra_env.API_TOKEN', before: '[REDACTED]', after: '[REDACTED]' },
      { label: 'extra_env.PLAIN', path: 'config.extra_env.PLAIN', before: 'old', after: 'new' },
    ],
    status: 'pending', created_at: '2026-12-29T00:00:00.000Z', updated_at: '2026-12-29T00:00:00.000Z',
  }
  const applied = { ...pending, status: 'applied' }
  const stale = { ...pending, status: 'stale', stale_reason: 'Группа изменена другим действием' }
  let applyMode = 'applied'
  storage.set('plangent.developer-token', 'developer-token-42')
  const harness = createAssistantHarness(async (url, options = {}) => {
    if (url === '/api/assistant/proposals/proposal-1/apply' && options.method === 'POST') {
      if (applyMode === 'stale') {
        return response({ error: 'Настройки изменились после подготовки предложения' }, 409)
      }
      return response(applied)
    }
    if (url === '/api/assistant/proposals') return response(applyMode === 'stale' ? [stale] : [pending])
    return response({})
  })
  const calls = harness.calls
  harness.store.upsertProposal(pending)
  const emitted = []
  const mount = mountComponent(harness.SettingsProposalCard, {
    proposalId: 'proposal-1',
    onDiscuss: text => emitted.push(text),
  }, { pinia: harness.pinia })
  try {
    await flush()
    const card = mount.host.querySelector('[data-settings-proposal]')
    assert.ok(card)
    assert.match(card.querySelector('[data-item-title]').textContent, /Изменение настроек.*Группа «Команда»/)
    assert.equal(card.querySelector('[data-proposal-status]').textContent.trim(), 'ждёт решения')
    assert.match(card.textContent, /\[REDACTED\]/)
    assert.ok([...card.querySelectorAll('.field')].some(field => field.textContent.includes('extra_env.API_TOKEN') && field.textContent.includes('[REDACTED]')))
    assert.ok(card.querySelector('details.diff'), 'collapsible detailed diff is present')
    assert.ok(card.querySelector('details.diff').textContent.includes('[REDACTED]'))

    card.querySelector('[data-action="apply"]').click()
    await flush()
    const applyCall = calls.find(call => call.url === '/api/assistant/proposals/proposal-1/apply')
    assert.ok(applyCall)
    assert.equal(applyCall.method, 'POST')
    assert.equal(applyCall.headers['X-Plangent-Developer-Token'], 'developer-token-42')
    assert.equal(mount.host.querySelector('[data-proposal-status]').textContent.trim(), 'применено')
    assert.ok(mount.host.querySelector('[data-proposal-state="applied"]'))
    assert.equal(harness.store.proposals['proposal-1'].status, 'applied')

    applyMode = 'stale'
    harness.store.upsertProposal(pending)
    harness.store.upsertProposal({ ...pending, id: 'proposal-1', status: 'pending' })
    await flush()
    mount.host.querySelector('[data-action="apply"]').click()
    await flush()
    assert.ok(calls.filter(call => call.url === '/api/assistant/proposals/proposal-1/apply').every(call => call.headers['X-Plangent-Developer-Token'] === 'developer-token-42'))
    assert.equal(mount.host.querySelector('[data-proposal-status]').textContent.trim(), 'устарело')
    const staleState = mount.host.querySelector('[data-proposal-state="stale"]')
    assert.ok(staleState.textContent.includes('Группа изменена другим действием'))
    assert.equal(mount.host.querySelector('[data-action="apply"]'), null)
    mount.host.querySelector('[data-action="refresh"]').click()
    assert.ok(emitted.some(text => text.includes('Перечитай актуальные настройки')))
  } finally {
    mount.dispose()
    storage.clear()
  }
})

test('mounted CommandSlots reloads on WS settings_changed without remounting or overwriting local edits', async () => {
  const bus = createEventBus()
  let settings = { value: '', autoLimit: 4 }
  let gets = 0
  const settingsEndpoints = {
    async getSettingsByKey() {
      gets++
      return { ...settings }
    },
    async putSettingsByKey(input) {
      settings = { ...settings, value: input.body.value }
      return { key: 'command_slots', value: input.body.value }
    },
  }
  const ButtonStub = {
    name: 'AppButton',
    props: ['variant', 'size', 'type', 'disabled'],
    emits: ['click'],
    setup(props, { emit, slots }) {
      return () => h('button', { type: 'button', disabled: props.disabled, onClick: event => emit('click', event) }, slots.default?.())
    },
  }
  const InputStub = {
    name: 'AppInput',
    props: ['id', 'modelValue', 'disabled', 'invalid', 'inputmode'],
    emits: ['update:modelValue'],
    setup(props, { emit }) {
      return () => h('input', {
        id: props.id,
        'data-manual-input': '',
        value: props.modelValue ?? '',
        disabled: props.disabled,
        onInput: event => emit('update:modelValue', event.target.value),
      })
    },
  }
  const RadioGroupStub = {
    name: 'AppRadioGroup',
    props: ['modelValue', 'options', 'disabled', 'label'],
    emits: ['update:modelValue'],
    setup(props, { emit }) {
      return () => h('div', { role: 'radiogroup' }, (props.options ?? []).map(option => h('label', { key: option.value }, [
        h('input', {
          type: 'radio',
          value: option.value,
          checked: props.modelValue === option.value,
          disabled: props.disabled,
          onChange: () => emit('update:modelValue', option.value),
        }),
        h('span', option.label),
      ])))
    },
  }
  const FormFieldStub = {
    name: 'FormField',
    props: ['label', 'hint', 'invalid'],
    setup(props, { slots }) {
      return () => h('div', [props.label ? h('label', props.label) : null, slots.default?.({ id: 'field-stub' }), props.hint ? h('span', props.hint) : null])
    },
  }
  const load = loader({
    '@core/api/events': bus,
    '../api': { settingsEndpoints },
    '@shared/ui/AppButton.vue': { default: ButtonStub },
    '@shared/ui/AppInput.vue': { default: InputStub },
    '@shared/ui/AppRadioGroup.vue': { default: RadioGroupStub },
    '@shared/ui/FormField.vue': { default: FormFieldStub },
  }, BASE_GLOBALS)
  const CommandSlots = load('client/src/features/settings/components/CommandSlots.vue').default
  const mount = mountComponent(CommandSlots)
  try {
    await flush()
    assert.equal(gets, 1)
    const sameRoot = mount.host.firstElementChild
    assert.ok(mount.host.textContent.includes('Авто (4)'))
    assert.equal(mount.host.querySelector('[data-manual-input]'), null, 'automatic mode has no manual input')

    settings = { value: '7', autoLimit: 4 }
    bus.emit({ type: 'settings_changed', scope: 'global', targetId: null, areas: ['app_settings'] })
    await flush()
    assert.equal(gets, 2, 'matching settings_changed reloads the mounted form')
    assert.ok(mount.host.firstElementChild === sameRoot, 'the form is not remounted')
    assert.ok(mount.host.textContent.includes('Вручную'))
    const input = mount.host.querySelector('[data-manual-input]')
    assert.ok(input)
    assert.equal(input.value, '7')

    input.value = '9'
    input.dispatchEvent(new window.Event('input', { bubbles: true }))
    await flush()
    settings = { value: '5', autoLimit: 4 }
    const before = gets
    bus.emit({ type: 'settings_changed', scope: 'global', targetId: null, areas: ['app_settings'] })
    bus.emit({ type: 'settings_changed', scope: 'group', targetId: 'group-1', areas: ['app_settings'] })
    bus.emit({ type: 'settings_changed', scope: 'global', targetId: null, areas: ['agents'] })
    await flush()
    assert.equal(gets, before, 'local edits and unrelated events do not reload the form')
    assert.equal(mount.host.querySelector('[data-manual-input]').value, '9')
  } finally {
    mount.dispose()
  }
})

test('mounted project FeedbackSettingsSection reloads inherited fields on parent settings_changed and preserves local edits', async () => {
  const listeners = new Set()
  const key = (scope, scopeId) => scope === 'global' ? 'global' : `${scope}:${scopeId ?? ''}`
  const initial = {
    values: {
      capture_enabled: false,
      extractor_agent: null,
      analyzer_agent: null,
      min_sample_tasks: 5,
      raw_buffer_days: 30,
    },
    sources: {
      capture_enabled: 'global',
      extractor_agent: 'default',
      analyzer_agent: 'default',
      min_sample_tasks: 'global',
      raw_buffer_days: 'global',
    },
  }
  const refreshed = {
    values: {
      ...initial.values,
      capture_enabled: true,
      min_sample_tasks: 7,
      raw_buffer_days: 45,
    },
    sources: {
      ...initial.sources,
      capture_enabled: 'group',
      min_sample_tasks: 'group',
      raw_buffer_days: 'group',
    },
  }
  const serverStates = {}
  const data = reactive({ 'project:project-1': initial })
  const loads = []
  const feedbackStore = {
    settings: data,
    settingsLoading: reactive({}),
    settingsErrors: reactive({}),
    settingsFor(scope, scopeId) { return data[key(scope, scopeId)] ?? null },
    async loadSettings(input) {
      const scope = typeof input === 'string' ? input : input.scope
      const scopeId = typeof input === 'string' ? arguments[1] : input.scopeId
      const entry = key(scope, scopeId)
      loads.push(entry)
      if (serverStates[entry]) data[entry] = serverStates[entry]
      return data[entry]
    },
    async saveSettings(payload) { return data[key(payload.scope, payload.scopeId)] },
  }
  const BadgeStub = {
    inheritAttrs: false,
    setup(_, { attrs, slots }) { return () => h('span', attrs, slots.default?.()) },
  }
  const ButtonStub = { props: ['disabled'], emits: ['click'], setup(props, { emit, slots }) { return () => h('button', { type: 'button', disabled: props.disabled, onClick: e => emit('click', e) }, slots.default?.()) } }
  const InputStub = {
    props: ['id', 'modelValue', 'disabled', 'invalid', 'type', 'min', 'step'],
    emits: ['update:modelValue', 'change'],
    setup(props, { emit }) {
      return () => h('input', {
        id: props.id,
        type: props.type ?? 'text',
        value: props.modelValue ?? '',
        disabled: props.disabled,
        onInput: event => emit('update:modelValue', event.target.value),
        onChange: event => emit('change', event),
      })
    },
  }
  const SwitchStub = {
    inheritAttrs: false,
    props: ['modelValue', 'disabled'],
    emits: ['update:modelValue'],
    setup(props, { attrs, emit, slots }) {
      return () => h('label', [
        h('input', {
          ...attrs,
          type: 'checkbox',
          'data-toggle-checked': String(!!props.modelValue),
          checked: !!props.modelValue,
          disabled: props.disabled,
          onChange: event => emit('update:modelValue', event.target.checked),
        }),
        slots.default?.(),
      ])
    },
  }
  const SelectStub = { props: ['modelValue', 'options'], emits: ['update:modelValue'], setup(props) { return () => h('div', { 'data-select-value': props.modelValue ?? '' }) } }
  const SaveStatusStub = { props: ['state'], setup: () => () => h('span', { 'data-save-state': '' }) }
  const load = loader({
    '@features/settings': {
      onSettingsChanged(handler) {
        listeners.add(handler)
        return () => listeners.delete(handler)
      },
    },
    '@features/projects': { useProjectsStore: () => ({ byId: id => id === 'project-1' ? { id, group_id: 'group-1' } : null }) },
    '@features/agents': { useAgentsStore: () => reactive({ agents: [], load: async () => {} }) },
    '@features/agent-chat': {
      useChatStore: () => ({ agentOptions: {} }),
      modelAndEffort: () => ({ models: [], efforts: [] }),
    },
    '../stores/feedback': { useFeedbackStore: () => feedbackStore, feedbackSettingsKey: key },
    '@shared/ui/AppBadge.vue': { default: BadgeStub },
    '@shared/ui/AppButton.vue': { default: ButtonStub },
    '@shared/ui/AppInput.vue': { default: InputStub },
    '@shared/ui/AppSelect.vue': { default: SelectStub },
    '@shared/ui/AppSwitch.vue': { default: SwitchStub },
    '@shared/ui/SaveStatus.vue': { default: SaveStatusStub },
    '@shared/utils/errorText': { errorText: cause => cause instanceof Error ? cause.message : String(cause) },
  }, BASE_GLOBALS)
  const FeedbackSettingsSection = load('client/src/features/feedback/components/FeedbackSettingsSection.vue').default
  const pinia = createPinia()
  setActivePinia(pinia)
  const mount = mountComponent(FeedbackSettingsSection, { scope: 'project', scopeId: 'project-1' }, { pinia })
  try {
    await flush()
    assert.equal(loads.length, 1)
    const captureToggle = mount.host.querySelector('input[type="checkbox"]')
    assert.ok(captureToggle)
    assert.equal(captureToggle.getAttribute('data-toggle-checked'), 'false')
    const minInput = mount.host.querySelector('#feedback-min-sample-tasks-project-project-1')
    const rawInput = mount.host.querySelector('#feedback-raw-buffer-days-project-project-1')
    assert.ok(minInput && rawInput)
    assert.equal(minInput.value, '5')
    assert.equal(rawInput.value, '30')
    const captureSource = () => mount.host.querySelector('.setting-field [data-feedback-source]')
    const minSampleSource = () => mount.host.querySelectorAll('.field-meta [data-feedback-source]')[0]
    assert.equal(captureSource().textContent, 'из глобальных настроек')

    minInput.value = '9'
    minInput.dispatchEvent(new window.Event('input', { bubbles: true }))
    await flush()
    assert.equal(loads.length, 1, 'typing alone does not reload the form')

    serverStates['project:project-1'] = refreshed
    for (const listener of [...listeners]) {
      listener({ type: 'settings_changed', scope: 'group', targetId: 'group-1', areas: ['feedback'] })
    }
    await flush(6)
    assert.equal(loads.length, 2, 'parent group settings_changed reloads the mounted project form')
    assert.equal(mount.host.querySelector('input[type="checkbox"]').getAttribute('data-toggle-checked'), 'true', 'inherited capture setting updates')
    assert.equal(captureSource().textContent, 'из группы')
    assert.equal(rawInput.value, '45', 'untouched inherited numeric field updates')
    assert.equal(minInput.value, '9', 'dirty local numeric edit is preserved')
    assert.equal(minSampleSource().textContent, 'из группы')
  } finally {
    mount.dispose()
  }
})

test('App.vue exposes the Assistant entry in sidebar and rail and mounts AssistantDrawer outside content-body', () => {
  const source = fs.readFileSync('client/src/app/App.vue', 'utf8')
  const template = source.slice(source.indexOf('<template>'), source.lastIndexOf('</template>'))
  assert.ok(template.includes('<AssistantDrawer'))
  assert.ok(template.indexOf('<AssistantDrawer') > template.indexOf('</main>'), 'AssistantDrawer is mounted in the app root outside main and content-body')
  assert.ok(template.includes('rail-assistant'))
  assert.ok(template.includes('assistant-link'))
  assert.ok((template.match(/assistantStore\.toggle\(\)/g) ?? []).length >= 4)
  assert.ok((template.match(/data-assistant-attention/g) ?? []).length >= 2)
  assert.ok(source.includes("import { AssistantDrawer, useAssistantStore } from '@features/assistant'"))
})
