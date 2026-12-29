const test = require('node:test')
const assert = require('node:assert/strict')
const { parseHTML } = require('linkedom')
const { window } = parseHTML('<html><body></body></html>')
for (const key of ['window', 'document', 'HTMLElement', 'HTMLInputElement', 'HTMLTextAreaElement', 'SVGElement', 'Element', 'Node', 'Document']) global[key] = window[key]
Object.defineProperty(window.HTMLElement.prototype, Symbol.toStringTag, { value: 'HTMLElement' })
global.getComputedStyle = window.getComputedStyle = () => ({ transitionDelay: '0s', transitionDuration: '0s', animationDelay: '0s', animationDuration: '0s' })
global.requestAnimationFrame = callback => setTimeout(callback, 0)
global.cancelAnimationFrame = clearTimeout
global.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} }
window.HTMLElement.prototype.getBoundingClientRect = () => ({ left: 0, right: 300, top: 10, bottom: 30, width: 300, height: 20 })
const { createApp, h, nextTick, ref } = require('vue')
const { createPinia, setActivePinia } = require('pinia')
const { loader } = require('./client-test-loader.cjs')

const flush = async (rounds = 5) => {
  for (let i = 0; i < rounds; i++) {
    await new Promise(resolve => setTimeout(resolve, 0))
    await nextTick()
  }
}
const clone = value => JSON.parse(JSON.stringify(value))
const button = (text, root = document) => {
  const found = [...root.querySelectorAll('button')].find(item => item.textContent.trim() === text)
  assert.ok(found, 'button: ' + text)
  return found
}
const buttonContaining = (text, root = document) => {
  const found = [...root.querySelectorAll('button')].find(item => item.textContent.trim().includes(text))
  assert.ok(found, 'button containing: ' + text)
  return found
}
const toggleCheckbox = async input => {
  input.checked = !input.checked
  input.dispatchEvent(new window.Event('change', { bubbles: true }))
  await flush()
}

const check = (overrides = {}) => ({
  commandId: 'tests', label: 'npm test', exitCode: 0, passed: true, durationMs: 900, summary: 'ok', ...overrides,
})
const iteration = (number, overrides = {}) => ({
  id: 'it-' + number, number, kind: 'execute', directionId: 'd1', focus: 'Идея ' + number,
  lens: 'perf', strategy: 'branching', baseSha: 'base', resultSha: 'sha' + number,
  altRef: 'refs/plangent/iterative/task-1/alt-' + number, sessionId: 'exec-' + number,
  status: 'alternative', fixAttempts: 0, summary: 'Сводка ' + number, tradeOffs: 'компромисс ' + number,
  effectSummary: '+' + number + '0%', effectImproved: true, pros: 'быстрее', cons: 'память',
  coveredIndex: [], checks: [], sanityWarnings: [], decisionReason: 'Не выбрана из-за риска',
  createdAt: '2026-01-01T00:00:00.000Z', finishedAt: '2026-01-01T00:05:00.000Z', ...overrides,
})
const finding = (id, overrides = {}) => ({
  id, iterationId: 'it-1', title: 'Находка ' + id, category: 'performance', severity: 'high',
  locations: [{ file: 'src/api.ts', startLine: 12, endLine: 18 }],
  description: 'Описание ' + id, recommendation: 'Рекомендация ' + id,
  status: 'open', linkedTaskIds: [], createdAt: '2026-01-01T00:00:00.000Z', ...overrides,
})
const makeRun = (overrides = {}) => ({
  id: 'run-1', taskId: 'task-1', projectId: 'project-1', goal: 'Цель задачи',
  outputMode: 'code', constraints: '', extractedConstraints: '',
  checkCommands: [], baselineChecks: [{ ...check({ commandId: 'bench', label: 'npm run bench', kind: 'benchmark' }), metrics: { speed: 10 }, metricDirection: 'higher_is_better' }],
  maxIterations: 5, maxFixAttempts: 3, maxNoProgress: 2, pauseAfterRecon: false,
  status: 'finished', phase: 'done', currentIteration: 2, noProgressCount: 0, pauseRequested: false,
  orchestratorSessionId: 'orch-1', baseCommit: 'base', activeCheckpointSha: 'sha1',
  finalSummary: '## Итог\n\nСтало быстрее',
  stopReason: null,
  finalReviewSessionId: 'review-session-1',
  finalReviewSummary: 'Ревью пройдено, скрытых регрессий нет',
  directions: [], iterations: [], findings: [], checkedAreas: [],
  createdAt: '2026-01-01T00:00:00.000Z', updatedAt: '2026-01-01T00:10:00.000Z', ...overrides,
})

function setup(overrides = {}) {
  setActivePinia(createPinia())
  const calls = []
  const eventHandlers = []
  const copied = []
  const app = { confirm: async () => true, toast() {} }
  const Markdown = {
    props: ['text', 'smooth'],
    setup(props) { return () => h('div', { 'data-markdown': '1', 'data-smooth': String(props.smooth) }, props.text) },
  }
  let endpoints = {
    getRun: async ({ params }) => { calls.push({ method: 'getRun', params }); return clone(overrides.initialRun ?? makeRun()) },
    alternativeDiff: async ({ params }) => {
      calls.push({ method: 'alternativeDiff', params })
      return { files: [{ path: 'src/a.ts', additions: 2, deletions: 1, patch: '@@ -1,1 +1,2 @@\n-old\n+new\n+extra' }] }
    },
    switchAlternative: async ({ params }) => {
      calls.push({ method: 'switchAlternative', params })
      return clone(overrides.afterSwitch ? overrides.afterSwitch(params) : makeRun())
    },
    createTaskFromFindings: async ({ params, body }) => {
      calls.push({ method: 'createTaskFromFindings', params, body: clone(body) })
      const base = overrides.initialRun ?? makeRun()
      const updated = makeRun({
        ...base,
        findings: (base.findings ?? []).map(item => body.findingIds.includes(item.id)
          ? { ...item, status: 'converted', linkedTaskIds: [...item.linkedTaskIds, 'created-task-1'] }
          : item),
        updatedAt: '2026-01-01T00:20:00.000Z',
      })
      return { task: { id: 'created-task-1', project_id: 'project-1', kind: body.targetKind }, run: updated }
    },
    exportReport: async ({ params, body }) => {
      calls.push({ method: 'exportReport', params, body: clone(body) })
      return { markdown: '# Отчёт\n\nТекст', ...(body && body.targetPath ? { savedPath: body.targetPath } : {}) }
    },
    ...overrides.endpoints,
  }
  const load = loader({
    '../api': { iterativeEndpoints: new Proxy({}, { get: (_target, key) => endpoints[key] }) },
    '../events': { onIterativeEvent: handler => { eventHandlers.push(handler); return () => {} } },
    '@core/api/events': { onServerEvent: () => () => {} },
    '@core/stores/app': { useAppStore: () => app },
    '@core/platform': { platform: { setClipboardText: async text => { copied.push(text) } } },
    '@shared/markdown': { MessageMarkdown: Markdown },
    '@shared/code-viewer': {
      CodeView: { props: ['file', 'hunks', 'mode'], setup(props) { return () => h('div', { 'data-code-view': props.file.path }) } },
      parseUnifiedDiff: () => [],
    },
    '@shared/ui/AppModal.vue': {
      default: {
        props: ['modelValue', 'title'], emits: ['update:modelValue'],
        setup(props, { slots }) {
          return () => props.modelValue ? h('div', { 'data-test-modal': props.title }, [slots.default?.(), slots.actions?.()]) : null
        },
      },
    },
    '@features/agent-chat': {
      ChatView: { props: ['sessionId'], setup(props) { return () => h('div', { 'data-test-chat': props.sessionId }) } },
    },
    ...overrides.mocks,
  })
  return { load, calls, eventHandlers, copied, endpoints: () => endpoints, app }
}

test('IterativeAlternativesTable renders summary, final review, alternatives, dead ends, diff and switching A -> B -> A', async () => {
  const runs = {
    initial: makeRun({
      iterations: [
        iteration(1, { id: 'it-a', number: 1, focus: 'Вариант A', status: 'accepted', altRef: null, checks: [{ ...check({ checkId: 'bench' }), metrics: { speed: 20 } }] }),
        iteration(2, { id: 'it-b', number: 2, focus: 'Вариант B', status: 'alternative' }),
        iteration(3, { id: 'it-c', number: 3, focus: 'Тупик C', status: 'reverted', altRef: null, decisionReason: 'Ремонт не помог' }),
      ],
    }),
  }
  const ctx = setup({
    initialRun: runs.initial,
    afterSwitch: params => params.iterationId === 'it-b'
      ? makeRun({
        updatedAt: '2026-01-01T00:11:00.000Z',
        iterations: [
          iteration(1, { id: 'it-a', number: 1, focus: 'Вариант A', status: 'alternative', altRef: 'refs/plangent/iterative/task-1/alt-1' }),
          iteration(2, { id: 'it-b', number: 2, focus: 'Вариант B', status: 'accepted' }),
        ],
      })
      : makeRun({
        updatedAt: '2026-01-01T00:12:00.000Z',
        iterations: [
          iteration(1, { id: 'it-a', number: 1, focus: 'Вариант A', status: 'accepted', altRef: 'refs/plangent/iterative/task-1/alt-1' }),
          iteration(2, { id: 'it-b', number: 2, focus: 'Вариант B', status: 'alternative', altRef: 'refs/plangent/iterative/task-1/alt-2' }),
        ],
      }),
  })
  const store = ctx.load('client/src/features/tasks/stores/iterative.ts').useIterativeStore()
  const Table = ctx.load('client/src/features/tasks/components/IterativeAlternativesTable.vue').default
  const root = document.createElement('div'); document.body.appendChild(root)
  const app = createApp({ render: () => h(Table, { task: { id: 'task-1', project_id: 'project-1' }, run: runs.initial }) })
  app.mount(root)
  try {
    await flush()
    const summary = root.querySelector('[data-final-summary]')
    assert.match(summary.textContent, /Итоговая сводка/)
    assert.match(summary.textContent, /Стало быстрее/)
    assert.equal(summary.querySelector('[data-markdown]').getAttribute('data-smooth'), 'false')
    const effect = root.querySelector('[data-effect-metric="speed"]')
    assert.match(effect.textContent, /10/)
    assert.match(effect.textContent, /→/)
    assert.match(effect.textContent, /20/)

    const review = root.querySelector('[data-final-review]')
    assert.match(review.textContent, /Заключение финального ревьюера/)
    assert.match(review.textContent, /скрытых регрессий нет/)
    assert.equal(review.querySelector('[data-final-review-chat]').getAttribute('data-final-review-chat'), 'review-session-1')
    review.querySelector('[data-final-review-chat]').click()
    await flush()
    assert.equal(root.querySelector('[data-test-chat]').getAttribute('data-test-chat'), 'review-session-1')
    button('Закрыть', root).click()
    await flush()

    const table = root.querySelector('[data-alternatives-table]')
    assert.match(table.textContent, /Идея/)
    assert.match(table.textContent, /Эффект/)
    assert.match(table.textContent, /Плюсы/)
    assert.match(table.textContent, /Минусы \/ риски/)
    assert.match(table.textContent, /Почему не выбрана/)
    const rowB = table.querySelector('[data-alternative-id="it-b"]')
    assert.ok(rowB)
    assert.match(rowB.textContent, /Вариант B/)
    assert.match(rowB.textContent, /\+20%/)
    assert.match(rowB.textContent, /быстрее/)
    assert.match(rowB.textContent, /память/)
    assert.match(rowB.textContent, /Не выбрана из-за риска/)

    buttonContaining('Посмотреть diff', rowB).click()
    await flush()
    assert.deepEqual(clone(ctx.calls.find(call => call.method === 'alternativeDiff')?.params), { projectId: 'project-1', taskId: 'task-1', iterationId: 'it-b' })
    assert.ok(root.querySelector('[data-diff-file="src/a.ts"]'))
    assert.match(root.textContent, /\+extra/)
    button('Закрыть', root).click()
    await flush()

    const deadEnds = root.querySelector('[data-dead-ends]')
    assert.equal(deadEnds.hasAttribute('open'), false, 'dead ends are collapsed by default')
    assert.match(deadEnds.textContent, /Тупики \(1\)/)
    assert.match(deadEnds.textContent, /Ремонт не помог/)

    buttonContaining('Переключиться на этот вариант', rowB).click()
    await flush()
    assert.deepEqual(clone(ctx.calls.find(call => call.method === 'switchAlternative')?.params), { projectId: 'project-1', taskId: 'task-1', iterationId: 'it-b' })
    const rowA = root.querySelector('[data-alternative-id="it-a"]')
    assert.ok(rowA, 'previous A is now listed as an alternative')
    assert.equal(root.querySelector('[data-alternative-id="it-b"]'), null)
    buttonContaining('Переключиться на этот вариант', rowA).click()
    await flush()
    assert.deepEqual(clone(ctx.calls.filter(call => call.method === 'switchAlternative').at(-1)?.params), { projectId: 'project-1', taskId: 'task-1', iterationId: 'it-a' })
    assert.ok(root.querySelector('[data-alternative-id="it-b"]'))
  } finally { app.unmount(); root.remove(); document.body.innerHTML = '' }
})

test('IterativeAlternativesTable shows missing active checkpoint metrics instead of a reverted attempt', async () => {
  const run = makeRun({
    activeCheckpointSha: 'sha-active',
    iterations: [
      iteration(1, { id: 'it-active', number: 1, status: 'accepted', resultSha: 'sha-active', altRef: null, checks: [] }),
      iteration(2, {
        id: 'it-reverted', number: 2, status: 'reverted', resultSha: null, altRef: null,
        checks: [{ ...check({ commandId: 'bench' }), metrics: { speed: 99 } }],
        decisionReason: 'Откачено',
      }),
    ],
  })
  const ctx = setup({ initialRun: run })
  const Table = ctx.load('client/src/features/tasks/components/IterativeAlternativesTable.vue').default
  const root = document.createElement('div'); document.body.appendChild(root)
  const app = createApp({ render: () => h(Table, { task: { id: 'task-1', project_id: 'project-1' }, run }) })
  app.mount(root)
  try {
    await flush()
    assert.equal(root.querySelector('[data-effect-comparison]'), null)
    assert.equal(root.querySelector('[data-effect-metric="speed"]'), null)
    assert.match(root.querySelector('[data-effect-empty]')?.textContent ?? '', /Замер активного чекпоинта отсутствует/)
    assert.ok(!(root.querySelector('[data-final-summary]')?.textContent ?? '').includes('99'))
  } finally { app.unmount(); root.remove(); document.body.innerHTML = '' }
})

test('WorkCheck embeds IterativeAlternativesTable for iterative code tasks only', async () => {
  const run = makeRun({
    taskId: 'task-1', projectId: 'project-1', outputMode: 'code',
    iterations: [
      iteration(1, { id: 'it-a', status: 'accepted', altRef: null }),
      iteration(2, { id: 'it-b', status: 'alternative' }),
    ],
  })
  const ctx = setup({
    mocks: {
      '../api': {
        tasksEndpoints: {
          checkTask: async () => ({ changes: [], workspace_id: null, reviewers: [], items: [], rounds: [] }),
        },
        workApi: {},
      },
      '@core/composables/useCodeScreen': { useCodeScreen: () => {} },
      '@core/composables/useRemarkVisibility': { useRemarkVisibility: () => ({ visible: () => true, notice: () => null, reveal() {} }) },
      '@core/composables/useDraft': { useDraft: (_key, init) => ref(init()) },
      '@features/code': { CodeTab: { render: () => null }, codeEndpoints: {} },
      '@features/projects': { useProjectsStore: () => ({ members: () => [], byId: () => null, agentFor: () => null }) },
      '@features/agent-chat': {
        MessageMarkdown: { props: ['text'], setup(props) { return () => h('div', { 'data-markdown': '1' }, props.text) } },
        useChatStore: () => ({ sessions: [], put() {}, connect() {}, load: async () => {}, agentOptions: {} }),
        ChatView: { props: ['sessionId'], setup(props) { return () => h('div', { 'data-test-chat': props.sessionId }) } },
      },
      './WorkChat.vue': { default: { render: () => null } },
      './MultitaskRepoSidebar.vue': { default: { render: () => null } },
    },
  })
  ctx.app.codeScreenCount = 0
  const WorkCheck = ctx.load('client/src/features/tasks/components/WorkCheck.vue').default
  const task = {
    id: 'task-1', project_id: 'project-1', key: 'IT-1', title: 'Итеративная', kind: 'iterative',
    status: 'done', closed_at: null, branch_name: 'feature/it', base_branch: 'main', external_key: null, created_at: '',
  }
  const root = document.createElement('div'); document.body.appendChild(root)
  const app = createApp({ render: () => h(WorkCheck, { task, run }) })
  app.mount(root)
  try {
    await flush(8)
    assert.ok(root.querySelector('[data-iterative-alternatives]'), 'alternatives block is embedded')
    assert.match(root.textContent, /Итоговая сводка/)
    assert.ok(root.querySelector('[data-alternative-id="it-b"]'))
  } finally { app.unmount(); root.remove(); document.body.innerHTML = '' }

  // Non-iterative tasks keep the old WorkCheck and never mount alternatives.
  const root2 = document.createElement('div'); document.body.appendChild(root2)
  const app2 = createApp({ render: () => h(WorkCheck, { task: { ...task, kind: 'task' } }) })
  app2.mount(root2)
  try {
    await flush(8)
    assert.equal(root2.querySelector('[data-iterative-alternatives]'), null)
  } finally { app2.unmount(); root2.remove(); document.body.innerHTML = '' }
})

function setupTaskViewReport() {
  setActivePinia(createPinia())
  const calls = []
  const task = {
    id: 'task-1', project_id: 'project-1', key: 'IT-1', title: 'Итеративная', kind: 'iterative',
    status: 'done', closed_at: '2026-01-02T00:00:00.000Z', branch_name: 'feature/it', base_branch: 'main', external_key: null, created_at: '',
  }
  const run = makeRun({
    taskId: 'task-1', projectId: 'project-1', outputMode: 'report', status: 'finished', phase: 'done',
    finalSummary: '## Резюме отчёта\n\nИтог', findings: [finding('f1')], checkedAreas: [],
  })
  const app = {
    currentProject: { id: 'project-1', kind: 'project', default_agent_id: 'agent-1' },
    currentTask: null, confirm: async () => true, toast() {}, codeScreenCount: 0,
  }
  const stub = () => ({ __esModule: true, default: { render: () => null } })
  const emptyLaunch = () => ({ error: ref(''), launching: ref(false), launch: async () => undefined })
  const load = loader({
    '../api': {
      tasksEndpoints: {
        getQueue: async () => ({ taskId: 'task-1', projectId: 'project-1', status: 'idle', stageIndex: 0, pauseRequested: false, updatedAt: '', stages: [] }),
        saveQueue: async ({ body }) => body, deviations: async () => [],
        getProjectsByProjectIdTasksByTaskId: async () => clone(task),
        getProjectsByProjectIdTasksByTaskIdPlansLatest: async () => null,
        getProjectsByProjectIdTasksByTaskIdAnalysis: async () => [],
        patchProjectsByProjectIdTasksByTaskId: async () => clone(task),
      },
      iterativeEndpoints: {
        getRun: async ({ params }) => { calls.push({ method: 'getRun', params }); return clone(run) },
        start: async () => clone(run), pause: async () => clone(run), resume: async () => clone(run), stop: async () => clone(run),
        orchestratorChat: async () => ({ sessionId: 'orch' }), alternativeDiff: async () => ({ files: [] }),
        switchAlternative: async () => clone(run), createTaskFromFindings: async () => null, exportReport: async () => ({ markdown: '' }),
      },
      workApi: { review: async () => ({}) }, workspacesApi: { list: async () => [], recreate: async () => ({}) },
      preparationApi: { stages: async () => [], material: async () => null, mark: async () => [] },
    },
    '../components/AnalysisPanel.vue': stub(), '../components/PlanPanel.vue': stub(), '../components/MaterialPanel.vue': stub(),
    '../components/TaskGit.vue': stub(), '../components/WorkChat.vue': stub(), '../components/WorkCheck.vue': stub(),
    '../components/WorkStages.vue': stub(), '../components/WorkHeader.vue': stub(), '../components/StepDetailPanel.vue': stub(),
    '../components/IterativeExecutionPanel.vue': { __esModule: true, default: { render: () => null } },
    '../components/IterativeAlternativesTable.vue': { __esModule: true, default: { render: () => null } },
    '../composables/useAgentChatLaunch': { useAgentChatLaunch: emptyLaunch },
    '../composables/useWorkActions': {
      useWorkActions: () => ({ close: async () => undefined, reopen: async () => undefined, addPlan: async () => undefined, cancel: async () => undefined, remove: async () => false, errandFrom: async () => undefined, attempt: async () => undefined, guarded: async () => undefined }),
      isClosing: () => false, isRemoving: () => false,
    },
    '../composables/analysisNavigation': { AnalysisNavigationKey: Symbol('analysis-navigation') },
    '../utils/document-target': { resolveDocumentTarget: () => null },
    '../utils/preparation-drafts': { planDraftKey: (...parts) => parts.join(':'), preparationStagesWithDrafts: () => [] },
    '../stores/taskSession': { useTaskSessionStore: () => ({ load: () => undefined, save() {}, clear() {} }) },
    '../stores/work': { useWorkStore: () => ({ entries: [], load: async () => {} }) },
    '../events': { onIterativeEvent: () => () => {} },
    '@core/composables/useDraft': { useDocumentDraft: () => ({ active: ref(false), text: ref(''), stale: ref(false), start() {}, reload() {}, cancel() {} }) },
    '@core/stores/drafts': { useDraftsStore: () => ({ drafts: [] }) },
    '@core/stores/app': { useAppStore: () => app },
    '@core/api/events': { onServerEvent: () => () => {} },
    '@core/platform': { platform: { requestNotifications() {}, setClipboardText: async () => {} } },
    '@features/agents': { useAgentsStore: () => ({ agents: [], load: async () => {} }) },
    '@features/projects': {
      projectsEndpoints: { gitSettings: async () => ({ values: {} }) },
      useProjectsStore: () => ({ members: () => [], byId: () => null, agentFor: () => 'agent-1' }),
      useReviewAgentChoice: () => ({ choice: ref(null), loaded: ref(true) }),
    },
    '@features/agent-chat': {
      agentChatEndpoints: { postAgentSessionsByIdByAction: async () => ({}) },
      useChatStore: () => ({ sessions: [], put() {}, load: async () => {}, agentOptions: {} }),
      useComposerReveal: () => {},
      ChatView: { props: ['sessionId'], setup(props) { return () => h('div', { 'data-test-chat': props.sessionId }) } },
      modelAndEffort: () => ({ models: [], efforts: [] }),
      MessageMarkdown: { props: ['text'], setup(props) { return () => h('div', { 'data-markdown': '1' }, props.text) } },
    },
    '@features/code': { CodeTab: { render: () => null }, gitApi: { settings: async () => ({ auto_review: false }) }, codeApi: { changes: async () => [] } },
    '@shared/markdown': {
      DocumentLinksKey: Symbol('document-links'),
      MessageMarkdown: { props: ['text', 'smooth'], setup(props) { return () => h('div', { 'data-markdown': '1', 'data-smooth': String(props.smooth) }, props.text) } },
    },
    '@shared/code-viewer': {
      CodeView: { props: ['file'], setup(props) { return () => h('div', { 'data-code-view': props.file.path }) } },
      parseUnifiedDiff: () => [],
    },
    '@shared/ui/AppModal.vue': {
      default: { props: ['modelValue', 'title'], setup(props, { slots }) { return () => props.modelValue ? h('div', { 'data-test-modal': props.title }, [slots.default?.(), slots.actions?.()]) : null } },
    },
    'vue-router': { useRoute: () => ({ params: { id: 'task-1' }, query: { tab: 'check' } }), useRouter: () => ({ push: async () => {}, replace: async () => {} }) },
  })
  return { TaskView: load('client/src/features/tasks/views/TaskView.vue').default, calls }
}

test('TaskView shows IterativeReportView for a closed report task from the archive', async () => {
  const ctx = setupTaskViewReport()
  const root = document.createElement('div'); document.body.appendChild(root)
  const app = createApp({ render: () => h(ctx.TaskView) })
  app.mount(root)
  try {
    await flush(10)
    assert.deepEqual(clone(ctx.calls.find(call => call.method === 'getRun')?.params), { projectId: 'project-1', taskId: 'task-1' })
    assert.ok(root.querySelector('[data-iterative-report]'), 'report view is mounted on the result tab')
    assert.match(root.textContent, /Резюме отчёта/)
    assert.match(root.textContent, /Находка f1/)
    assert.ok(root.querySelector('[data-report-closed]'))
    assert.equal(root.querySelector('[data-checked-areas]').hasAttribute('open'), false)
    button('Копировать Markdown', root)
    button('Сохранить в .md', root)
    button('Создать задачу из выбранного', root)
  } finally { app.unmount(); root.remove(); document.body.innerHTML = '' }
})

test('IterativeReportView renders summary/findings, selects, creates task, copies and saves Markdown', async () => {
  const initial = makeRun({
    outputMode: 'report',
    finalSummary: '## Резюме\n\nГлавные выводы',
    findings: [finding('f1'), finding('f2', { severity: 'low', category: 'security', locations: [{ file: 'src/b.ts', startLine: 7 }] })],
    checkedAreas: [{ id: 'a1', area: 'src/safe.ts', note: 'Проверено, проблем нет' }],
  })
  const ctx = setup({ initialRun: initial })
  const store = ctx.load('client/src/features/tasks/stores/iterative.ts').useIterativeStore()
  const Report = ctx.load('client/src/features/tasks/components/IterativeReportView.vue').default
  const root = document.createElement('div'); document.body.appendChild(root)
  const app = createApp({ render: () => h(Report, {
    task: { id: 'task-1', project_id: 'project-1', key: 'IT-1', status: 'done', closed_at: '2026-01-02T00:00:00.000Z' },
    run: initial,
  }) })
  app.mount(root)
  try {
    await flush()
    assert.ok(root.querySelector('[data-report-closed]'))
    assert.match(root.querySelector('[data-report-summary]').textContent, /Главные выводы/)
    assert.equal(root.querySelector('[data-report-summary] [data-markdown]').getAttribute('data-smooth'), 'false')
    const f1 = root.querySelector('[data-finding-id="f1"]')
    assert.match(f1.textContent, /Находка f1/)
    assert.match(f1.textContent, /performance/)
    assert.match(f1.textContent, /high/)
    const location = f1.querySelector('.location-link')
    assert.equal(location.getAttribute('data-location-file'), 'src/api.ts')
    assert.match(location.textContent, /src\/api\.ts:12-18/)
    assert.equal(f1.getAttribute('data-finding-status'), 'open')

    const areas = root.querySelector('[data-checked-areas]')
    assert.equal(areas.hasAttribute('open'), false, 'checked areas are collapsed')
    assert.match(areas.textContent, /Проверено — проблем не найдено \(1\)/)
    assert.match(areas.textContent, /src\/safe\.ts/)

    const create = button('Создать задачу из выбранного', root)
    assert.equal(create.disabled, true)
    await toggleCheckbox(f1.querySelector('input[type="checkbox"]'))
    assert.equal(create.disabled, false)
    create.click()
    await flush()
    assert.deepEqual(clone(ctx.calls.find(call => call.method === 'createTaskFromFindings')?.body), { findingIds: ['f1'], targetKind: 'task' })
    assert.equal(root.querySelector('[data-finding-id="f1"]').getAttribute('data-finding-status'), 'converted')
    assert.match(root.querySelector('[data-finding-id="f1"]').textContent, /created-task-1/)
    assert.equal(root.querySelector('[data-created-task]').textContent.includes('created-task-1'), true)
    assert.equal(root.querySelector('[data-finding-id="f1"] input[type="checkbox"]').checked, false)

    // Second finding, selected target kind and export with selected points.
    await toggleCheckbox(root.querySelector('[data-finding-id="f2"] input[type="checkbox"]'))
    buttonContaining('Поручение', root).click()
    await flush()
    button('Создать задачу из выбранного', root).click()
    await flush()
    assert.deepEqual(clone(ctx.calls.filter(call => call.method === 'createTaskFromFindings').at(-1)?.body), { findingIds: ['f2'], targetKind: 'errand' })

    await toggleCheckbox(root.querySelector('[data-finding-id="f2"] input[type="checkbox"]'))
    button('Копировать Markdown', root).click()
    await flush()
    assert.deepEqual(clone(ctx.calls.find(call => call.method === 'exportReport')?.body), { findingIds: ['f2'] })
    assert.deepEqual(ctx.copied, ['# Отчёт\n\nТекст'])

    // Full report copy with no selection.
    await toggleCheckbox(root.querySelector('[data-finding-id="f2"] input[type="checkbox"]'))
    button('Копировать Markdown', root).click()
    await flush()
    assert.deepEqual(clone(ctx.calls.filter(call => call.method === 'exportReport').at(-1)?.body), {})
    assert.equal(ctx.copied.length, 2)

    const path = root.querySelector('input[aria-label="Путь для сохранения .md"]')
    path.value = 'docs/report.md'
    path.dispatchEvent(new window.Event('input', { bubbles: true }))
    await flush()
    button('Сохранить в .md', root).click()
    await flush()
    assert.deepEqual(clone(ctx.calls.filter(call => call.method === 'exportReport').at(-1)?.body), { targetPath: 'docs/report.md' })
    assert.match(root.querySelector('[data-export-saved]').textContent, /docs\/report\.md/)
  } finally { app.unmount(); root.remove(); document.body.innerHTML = '' }
})
