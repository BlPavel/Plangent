const test = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const Module = require('node:module')
const { window } = require('linkedom').parseHTML('<html><body><div id="app"></div></body></html>')
for (const key of ['window', 'document', 'HTMLElement', 'SVGElement', 'Element', 'Node', 'Document', 'ShadowRoot']) global[key] = window[key]
Object.defineProperty(window.HTMLElement.prototype, Symbol.toStringTag, { value: 'HTMLElement' })
Object.defineProperty(window.HTMLTextAreaElement.prototype, 'value', {
  configurable: true, get() { return this.testValue ?? '' }, set(value) { this.testValue = String(value) },
})
window.HTMLElement.prototype.scrollIntoView = function () {}
window.HTMLElement.prototype.getBoundingClientRect = () => ({ x: 0, y: 0, top: 0, left: 0, right: 200, bottom: 30, width: 200, height: 30 })
global.location = { protocol: 'http:', host: 'localhost' }
global.getComputedStyle = window.getComputedStyle = () => ({ transitionDelay: '0s', transitionDuration: '0s', animationDelay: '0s', animationDuration: '0s' })
global.requestAnimationFrame = callback => setTimeout(callback, 0)
global.cancelAnimationFrame = clearTimeout
global.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} }
global.localStorage = { getItem: () => null, setItem() {}, removeItem() {} }
const sockets = []
global.WebSocket = class {
  constructor() { this.readyState = 1; sockets.push(this) }
  close() {}
  send() {}
}
globalThis.__feedbackLibraryLoads = []

const { createApp, h, nextTick } = require('vue')
const { createPinia } = require('pinia')
const { build } = require('esbuild')
const { parse, compileScript } = require('@vue/compiler-sfc')
const { loader } = require('./client-test-loader.cjs')

const compiled = (async () => {
  const bundle = await build({
    entryPoints: [path.resolve('client/src/features/feedback/components/FeedbackTab.vue')],
    bundle: true, write: false, platform: 'node', format: 'cjs', loader: { '.css': 'empty' },
    external: ['vue', 'pinia'],
    alias: {
      '@shared': path.resolve('client/src/shared'),
      '@core': path.resolve('client/src/core'),
      '@features': path.resolve('client/src/features'),
    },
    plugins: [{ name: 'feedback-ui-test', setup(build) {
      build.onLoad({ filter: /features[\\/]agents[\\/]index\.ts$/ }, () => ({
        contents: `import { reactive } from 'vue';
          const agents = reactive([
            { id: 'agent-1', name: 'Агент разбора', active: true, model: 'model-a', reasoning_effort: 'high' },
            { id: 'agent-2', name: 'Агент анализа', active: true, model: 'model-b' },
          ]);
          export const useAgentsStore = () => ({ agents, load: async () => {} });`,
        loader: 'ts', resolveDir: path.resolve('client/src/features/agents'),
      }))
      build.onLoad({ filter: /features[\\/]agent-chat[\\/]index\.ts$/ }, () => ({
        contents: `import { h } from 'vue';
          export const useChatStore = () => ({
            agentOptions: { 'agent-1': {}, 'agent-2': {} },
            fetchAgentOptions: async () => {},
          });
          export const modelAndEffort = () => ({
            models: [{ value: 'model-a', label: 'Модель A' }, { value: 'model-b', label: 'Модель B' }],
            efforts: [{ value: 'high', label: 'Высокая' }],
          });
          export const ChatView = {
            name: 'ChatView',
            props: { sessionId: String, cards: Array, noComposer: Boolean },
            emits: ['session'],
            setup(props, { slots, expose }) {
              expose({ setText() {} });
              return () => h('div', {
                'data-chat-session': props.sessionId,
                'data-chat-cards': (props.cards ?? []).join(','),
                'data-chat-no-composer': props.noComposer ? 'true' : 'false',
              }, [
                slots.card ? slots.card({ event: { type: 'propose_library_change', payload: { proposal_id: 'proposal-1' } } }) : null,
              ]);
            },
          };`,
        loader: 'ts', resolveDir: path.resolve('client/src/features/agent-chat'),
      }))
      build.onLoad({ filter: /features[\\/]library[\\/]index\.ts$/ }, () => ({
        contents: `import { h } from 'vue';
          export const ProposalCard = { name: 'ProposalCard', props: { proposalId: String }, setup(props) {
            return () => h('div', { 'data-proposal-card': props.proposalId }, 'Предложение ' + props.proposalId);
          } };
          export const useLibraryStore = () => ({
            loadProposals: async (projectId) => { globalThis.__feedbackLibraryLoads.push(projectId); },
          });`,
        loader: 'ts', resolveDir: path.resolve('client/src/features/library'),
      }))
      build.onLoad({ filter: /\.vue$/ }, args => {
        if (path.basename(args.path) === 'AppModal.vue') {
          return {
            contents: `import { h } from 'vue';
              export default { name: 'AppModal', props: { modelValue: Boolean, title: String, confirmLabel: String, size: String },
                emits: ['update:modelValue', 'confirm'],
                setup(props, { slots }) {
                  return () => props.modelValue ? h('div', { class: 'modal-stub', 'data-modal-title': props.title }, [
                    h('h2', props.title), slots.default?.(), h('div', { class: 'modal-actions-stub' }, slots.actions?.()),
                  ]) : null;
                } };`,
            loader: 'ts',
          }
        }
        const { descriptor } = parse(fs.readFileSync(args.path, 'utf8'), { filename: args.path })
        const contents = descriptor.script || descriptor.scriptSetup
          ? compileScript(descriptor, { id: args.path, inlineTemplate: true }).content
          : `export default {}`
        return { contents, loader: 'ts', resolveDir: path.dirname(args.path) }
      })
    } }],
  })
  const mod = new Module(path.resolve('scripts/.feedback-ui-test.cjs'), module)
  mod.filename = path.resolve('scripts/.feedback-ui-test.cjs')
  mod.paths = module.paths
  mod._compile(bundle.outputFiles[0].text, mod.filename)
  return mod.exports.default
})()

function response(data, status = 200) {
  return { ok: status < 400, status, statusText: '', headers: { get: () => 'application/json' }, json: async () => data }
}

async function flush(times = 5) {
  for (let i = 0; i < times; i++) {
    await new Promise(resolve => setImmediate(resolve))
    await nextTick()
  }
}

const summary = (overrides = {}) => ({
  tasks_count: 10,
  remarks_total: 20,
  remarks_per_task: 2,
  critical_count: 4,
  critical_share: 0.2,
  by_stage: { architecture: 1, planning: 2, implementation: 3, review: 4, qa: 5 },
  gitlab_count: 1,
  by_category: {},
  models_used: ['model-a'],
  ...overrides,
})

const entry = (id, summaryText, categories = ['code-style']) => ({
  id, source: 'proposal', proposal_id: `proposal-${id}`, target_kind: 'skill', target_ref: `skill-${id}`,
  summary: summaryText, target_categories: categories, created_at: '2026-01-02T10:00:00.000Z',
})

function makeCycle(overrides = {}) {
  return {
    id: 'cycle-3', scope: 'project', scope_id: 'p1', cycle_number: 3, status: 'active',
    started_at: '2026-01-03T09:00:00.000Z', closed_at: null, passport: [], recommendations: [], summary: null,
    ...overrides,
  }
}

function makeRun(overrides = {}) {
  return {
    id: 'run-1', scope: 'project', scope_id: 'p1', cycle_id: 'cycle-3', kind: 'extract', status: 'completed',
    extract_session_id: 'sess-extract-1', analyze_session_id: null,
    raw_processed: 5, cards_created: 3, noise_filtered: 2, error: '',
    created_at: '2026-01-03T10:00:00.000Z', finished_at: '2026-01-03T10:05:00.000Z',
    ...overrides,
  }
}

function makeSettings(overrides = {}) {
  const values = {
    capture_enabled: true,
    extractor_agent: { agent_id: 'agent-1', model: 'model-a', effort: 'high' },
    analyzer_agent: { agent_id: 'agent-1', model: 'model-b' },
    min_sample_tasks: 5,
    raw_buffer_days: 7,
    ...overrides,
  }
  return {
    own: { ...values },
    values,
    sources: {
      capture_enabled: 'default', extractor_agent: 'own', analyzer_agent: 'own',
      min_sample_tasks: 'default', raw_buffer_days: 'default',
    },
  }
}

function makeDashboard({ baselineCycleId, activeCycle: activeOverrides = {}, latestRun = null } = {}) {
  const active = makeCycle({
    passport: [entry('passport-auto', 'Уже принятая правка', ['architecture-drift'])],
    recommendations: [{
      id: 'rec-1', kind: 'linter', title: 'Добавить ESLint', detail: 'Ловит code-style',
      categories: ['code-style'], created_at: '2026-01-03T11:00:00.000Z',
    }],
    ...activeOverrides,
  })
  const closed3 = makeCycle({
    id: 'cycle-2', cycle_number: 2, status: 'closed', closed_at: '2026-01-02T18:00:00.000Z',
    summary: summary({ tasks_count: 8, remarks_total: 16, remarks_per_task: 2 }),
  })
  const closed2 = makeCycle({
    id: 'cycle-1', cycle_number: 1, status: 'closed', closed_at: '2026-01-01T18:00:00.000Z',
    summary: summary({ tasks_count: 6, remarks_total: 12, remarks_per_task: 2 }),
  })
  const baselineNumber = baselineCycleId === 'cycle-1' ? 1 : 2
  const comparison = {
    baseline_cycle_id: baselineCycleId === 'cycle-1' ? 'cycle-1' : 'cycle-2',
    baseline_cycle_number: baselineNumber,
    sample_status: 'low_data',
    min_sample_tasks: 5,
    model_changed: true,
    models_before: ['old-model'],
    models_after: ['model-a'],
    before: summary({ tasks_count: 8, remarks_total: 16, remarks_per_task: 2, critical_count: 4, critical_share: 0.25 }),
    after: summary({ tasks_count: 3, remarks_total: 4, remarks_per_task: 1.33, critical_count: 1, critical_share: 0.25 }),
    passport_effects: [
      { entry: entry('eff-improved', 'Правка A'), before_rate: 0.5, after_rate: 0.2, before_count: 4, after_count: 1, status: 'improved' },
      { entry: entry('eff-low', 'Правка B'), before_rate: 0.4, after_rate: 0.3, before_count: 3, after_count: 1, status: 'low_data' },
      { entry: entry('eff-none', 'Правка C'), before_rate: 0.3, after_rate: 0.25, before_count: 2, after_count: 1, status: 'no_effect' },
      { entry: entry('eff-reg', 'Правка D'), before_rate: 0.2, after_rate: 0.5, before_count: 1, after_count: 2, status: 'regression' },
    ],
    regressions: [{
      category: 'api-contract', before_per_task: 0.25, after_per_task: 0.67, before_count: 2, after_count: 2,
    }],
  }
  return {
    scope: 'project',
    scope_id: 'p1',
    active_cycle: active,
    active_metrics: summary({ tasks_count: 3, remarks_total: 4, remarks_per_task: 1.33, critical_count: 1, critical_share: 0.25 }),
    unprocessed_raw_count: 5,
    comparison,
    comparable_cycles: [
      { id: 'cycle-2', cycle_number: 2, started_at: '2026-01-02T09:00:00.000Z', closed_at: '2026-01-02T18:00:00.000Z' },
      { id: 'cycle-1', cycle_number: 1, started_at: '2026-01-01T09:00:00.000Z', closed_at: '2026-01-01T18:00:00.000Z' },
    ],
    history: [active, closed3, closed2],
    latest_run: latestRun,
  }
}

function installServer(state) {
  state.requests = []
  global.fetch = async (url, options = {}) => {
    const method = (options.method || 'GET').toUpperCase()
    const parsed = new URL(url, 'http://localhost')
    const path = parsed.pathname
    const query = Object.fromEntries(parsed.searchParams)
    const body = options.body ? JSON.parse(options.body) : undefined
    state.requests.push({ method, path, query, body })
    return state.handle({ method, path, query, body })
  }
}

async function mountFeedback(state, props = {}) {
  const FeedbackTab = await compiled
  const pinia = createPinia()
  const host = document.createElement('div')
  document.body.append(host)
  const app = createApp({ render: () => h(FeedbackTab, { scope: props.scope ?? 'project', scopeId: props.scopeId ?? 'p1' }) })
  app.use(pinia)
  app.mount(host)
  await flush()
  return {
    host,
    async unmount() {
      app.unmount()
      for (const store of pinia._s?.values?.() ?? []) store.$dispose?.()
      host.remove()
    },
  }
}

function feedbackHandler(state, { dashboard, runs = [], settings = makeSettings(), startResponse }) {
  return ({ method, path, query, body }) => {
    if (method === 'GET' && path === '/api/feedback/dashboard') {
      state.dashboardQueries?.push(query)
      return response(dashboard(query.baselineCycleId))
    }
    if (method === 'GET' && path === '/api/feedback/runs') return response(runs.map(run => ({ ...run })))
    if (method === 'GET' && path === '/api/feedback/settings') return response(settings)
    if (method === 'POST' && path === '/api/feedback/runs') {
      const run = startResponse(body)
      runs.unshift(run)
      return response(run)
    }
    if (method === 'POST' && /^\/api\/feedback\/runs\/[^/]+\/cancel$/.test(path)) {
      const run = runs.find(item => path.includes(item.id)) ?? makeRun({ id: /runs\/([^/]+)\/cancel/.exec(path)[1], status: 'cancelled' })
      const cancelled = { ...run, status: 'cancelled' }
      return response(cancelled)
    }
    if (method === 'PUT' && /^\/api\/feedback\/cycles\/[^/]+\/passport$/.test(path)) {
      state.passportBodies?.push(body)
      const cycle = dashboard(undefined).active_cycle
      return response({ ...cycle, passport: body.passport.map((item, index) => ({ ...item, id: `saved-${index}`, created_at: '2026-01-04T10:00:00.000Z' })) })
    }
    if (method === 'POST' && /^\/api\/feedback\/cycles\/[^/]+\/close$/.test(path)) {
      state.closeBodies?.push(body)
      const active = dashboard(undefined).active_cycle
      return response({
        closed_cycle: { ...active, status: 'closed', closed_at: '2026-01-04T10:10:00.000Z' },
        next_cycle: { ...active, id: 'cycle-4', cycle_number: active.cycle_number + 1, started_at: '2026-01-04T10:10:00.000Z' },
      })
    }
    throw new Error(`Unexpected request: ${method} ${path}`)
  }
}

function buttonByText(text, root = document) {
  const button = [...root.querySelectorAll('button')].find(item => item.textContent.trim() === text)
  assert.ok(button, `button not found: ${text}`)
  return button
}

function setField(container, label, value) {
  const field = [...container.querySelectorAll('.form-field')].find(item => item.querySelector('label')?.textContent === label)
  assert.ok(field, `field not found: ${label}`)
  const input = field.querySelector('input,textarea')
  input.value = value
  input.dispatchEvent(new window.Event('input', { bubbles: true }))
}

test('home tabs show Замечания for a project and for a group', () => {
  const source = fs.readFileSync('client/src/features/projects/views/HomeView.vue', 'utf8')
  assert.match(source, /<FeedbackTab[^>]*:scope="isGroup \? 'group' : 'project'"[^>]*:scope-id="currentProject\.id"/)
  assert.match(source, /const groupTabs: HomeTab\[\] = \[[^\]]*'feedback'/)
  const declaration = source.match(/const tabs = computed<TabItem\[\]>\([\s\S]*?\n\s*\]\)/)[0]
  const { ref } = require('vue')
  const currentProject = ref({ id: 'p1' })
  const isGroup = ref(false)
  const { tabs } = loader({}, {
    currentProject, isGroup, members: ref([]),
    workAttention: { countFor: () => 1 }, codeAttentionCount: ref(0),
  }, false)('client/src/features/projects/views/HomeView.vue', `import { computed } from 'vue';\n${declaration}\nexports.tabs = tabs;`)
  assert.ok(tabs.value.some(tab => tab.id === 'feedback' && tab.label === 'Замечания'))
  isGroup.value = true
  assert.ok(tabs.value.some(tab => tab.id === 'feedback' && tab.label === 'Замечания'))
})

test('dashboard shows Было → Стало statuses and switches the baseline cycle', async () => {
  const state = {
    dashboardQueries: [],
    handle: null,
  }
  state.handle = feedbackHandler(state, {
    dashboard: baselineCycleId => makeDashboard({ baselineCycleId }),
    runs: [makeRun()],
  })
  installServer(state)
  const view = await mountFeedback(state)
  try {
    const text = document.body.textContent
    assert.match(text, /Было → Стало/)
    assert.match(text, /Улучшилось/)
    assert.match(text, /Мало данных/)
    assert.match(text, /Без эффекта/)
    assert.match(text, /Регрессия/)
    assert.match(text, /api-contract/)
    assert.match(text, /Добавить ESLint/)
    assert.equal(document.querySelector('[data-feedback-warning="low-data"]') !== null, true)
    assert.equal(document.querySelector('[data-feedback-warning="model-changed"]') !== null, true)
    assert.deepEqual(
      [...document.querySelectorAll('[data-effect-status]')].map(el => el.getAttribute('data-effect-status')),
      ['improved', 'low_data', 'no_effect', 'regression'],
    )
    assert.match(text, /Цикл 2 \(было\) → цикл 3 \(стало\)/)

    buttonByText('Цикл 1').dispatchEvent(new window.Event('click', { bubbles: true }))
    await flush()
    assert.ok(state.requests.some(request => request.method === 'GET'
      && request.path === '/api/feedback/dashboard'
      && request.query.baselineCycleId === 'cycle-1'))
    assert.match(document.body.textContent, /Цикл 1 \(было\) → цикл 3 \(стало\)/)
  } finally {
    await view.unmount()
  }
})

test('run history opens the extract journal and analysis auto-opens with proposal cards', async () => {
  const state = { dashboardQueries: [], handle: null }
  state.handle = feedbackHandler(state, {
    dashboard: () => makeDashboard({ latestRun: makeRun() }),
    runs: [makeRun()],
    startResponse: body => makeRun({
      id: 'run-analyze', kind: body.kind, status: 'running', extract_session_id: null,
      analyze_session_id: 'sess-analyze-now', finished_at: null,
    }),
  })
  installServer(state)
  globalThis.__feedbackLibraryLoads = []
  const view = await mountFeedback(state)
  try {
    buttonByText('Журнал разбора').dispatchEvent(new window.Event('click', { bubbles: true }))
    await flush()
    const journal = document.querySelector('[data-chat-session="sess-extract-1"]')
    assert.ok(journal)
    assert.equal(journal.getAttribute('data-chat-no-composer'), 'true')
    assert.deepEqual(globalThis.__feedbackLibraryLoads, ['p1'])
    document.querySelector('[data-feedback-drawer-close]').dispatchEvent(new window.Event('click', { bubbles: true }))
    await flush()
    assert.equal(document.querySelector('[data-chat-session]'), null)

    buttonByText('Проанализировать').dispatchEvent(new window.Event('click', { bubbles: true }))
    await flush(8)
    const start = state.requests.find(request => request.method === 'POST' && request.path === '/api/feedback/runs')
    assert.deepEqual(start.body.kind, 'analyze')
    assert.deepEqual(start.body.analyzer, { agent_id: 'agent-1', model: 'model-b' })
    assert.equal('extractor' in start.body, false)
    const chat = document.querySelector('[data-chat-session="sess-analyze-now"]')
    assert.ok(chat)
    assert.equal(chat.getAttribute('data-chat-cards'), 'propose_library_change')
    assert.ok(document.querySelector('[data-proposal-card="proposal-1"]'))
  } finally {
    await view.unmount()
  }
})

test('extract_and_analyze opens the analysis chat after analyze_session_id arrives over events', async () => {
  const runs = []
  const state = { dashboardQueries: [], handle: null }
  state.handle = feedbackHandler(state, {
    dashboard: () => makeDashboard({ latestRun: runs[0] ?? null }),
    runs,
    startResponse: body => makeRun({
      id: 'run-combo', kind: body.kind, status: 'running', extract_session_id: 'sess-extract-combo',
      analyze_session_id: null, finished_at: null,
    }),
  })
  installServer(state)
  const view = await mountFeedback(state)
  try {
    buttonByText('Разобрать и проанализировать').dispatchEvent(new window.Event('click', { bubbles: true }))
    await flush(8)
    const start = state.requests.find(request => request.method === 'POST' && request.path === '/api/feedback/runs')
    assert.deepEqual(start.body.kind, 'extract_and_analyze')
    assert.deepEqual(start.body.extractor, { agent_id: 'agent-1', model: 'model-a', effort: 'high' })
    assert.deepEqual(start.body.analyzer, { agent_id: 'agent-1', model: 'model-b' })
    assert.equal(document.querySelector('[data-chat-session]'), null)
    assert.match(document.body.textContent, /Идёт разбор и анализ/)

    runs[0] = { ...runs[0], analyze_session_id: 'sess-analyze-later' }
    const socket = sockets.at(-1)
    assert.ok(socket?.onmessage)
    socket.onmessage({ data: JSON.stringify({ type: 'feedback_updated', scope: 'project', scopeId: 'p1', reason: 'run_updated', runId: 'run-combo' }) })
    await flush(10)
    assert.ok(document.querySelector('[data-chat-session="sess-analyze-later"]'))
    assert.equal(document.querySelector('[data-chat-session="sess-analyze-later"]').getAttribute('data-chat-cards'), 'propose_library_change')
  } finally {
    await view.unmount()
  }
})

test('CyclePassportModal adds a manual external edit and closes the cycle with the passport', async () => {
  const state = { dashboardQueries: [], passportBodies: [], closeBodies: [], handle: null }
  state.handle = feedbackHandler(state, {
    dashboard: () => makeDashboard(),
    runs: [],
  })
  installServer(state)
  const view = await mountFeedback(state)
  try {
    buttonByText('Начать новый цикл').dispatchEvent(new window.Event('click', { bubbles: true }))
    await flush()
    assert.match(document.body.textContent, /Паспорт цикла 3/)
    assert.match(document.body.textContent, /Уже принятая правка/)

    buttonByText('+ Добавить правку').dispatchEvent(new window.Event('click', { bubbles: true }))
    await flush()
    assert.equal(document.querySelectorAll('[data-manual-entry]').length, 1)
    setField(document.body, 'Правка', 'ESLint · no-explicit-any')
    setField(document.body, 'Описание', 'Добавили правило линтера')
    setField(document.body, 'Категории', 'code-style, api-contract')
    await flush()

    document.querySelector('[data-passport-save]').dispatchEvent(new window.Event('click', { bubbles: true }))
    await flush()
    assert.equal(state.passportBodies.length, 1)
    assert.deepEqual(state.passportBodies[0].passport, [
      {
        source: 'proposal', proposal_id: 'proposal-passport-auto', target_kind: 'skill',
        target_ref: 'skill-passport-auto', summary: 'Уже принятая правка', target_categories: ['architecture-drift'],
      },
      {
        source: 'manual', proposal_id: null, target_kind: 'external',
        target_ref: 'ESLint · no-explicit-any', summary: 'Добавили правило линтера',
        target_categories: ['code-style', 'api-contract'],
      },
    ])

    document.querySelector('[data-passport-close]').dispatchEvent(new window.Event('click', { bubbles: true }))
    await flush()
    assert.equal(state.closeBodies.length, 1)
    assert.equal(state.closeBodies[0].passport.length, 2)
    assert.equal(state.closeBodies[0].passport[1].source, 'manual')
    assert.equal(document.querySelector('[data-modal-title]'), null)
  } finally {
    await view.unmount()
  }
})
