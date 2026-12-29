const test = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const Module = require('node:module')
const { window } = require('linkedom').parseHTML('<html><body><div id="app"></div></body></html>')
for (const key of ['window', 'document', 'HTMLElement', 'SVGElement', 'Element', 'Node', 'Document', 'ShadowRoot']) global[key] = window[key]
window.HTMLElement.prototype.scrollIntoView = function () { this.scrolled = true }
window.HTMLElement.prototype.getBoundingClientRect = () => ({ x: 0, y: 0, top: 0, left: 0, right: 200, bottom: 30, width: 200, height: 30 })
global.getComputedStyle = window.getComputedStyle = () => ({ transitionDelay: '0s', transitionDuration: '0s', animationDelay: '0s', animationDuration: '0s' })
// Match browser element tags so Vue does not proxy linkedom's internal linked list.
Object.defineProperty(window.HTMLElement.prototype, Symbol.toStringTag, { value: 'HTMLElement' })
global.requestAnimationFrame = callback => setTimeout(callback, 0)
global.cancelAnimationFrame = clearTimeout
Object.defineProperty(window.HTMLTextAreaElement.prototype, 'value', {
  configurable: true, get() { return this.testValue ?? '' }, set(value) { this.testValue = String(value) },
})
Object.defineProperty(window.HTMLInputElement.prototype, 'checked', {
  configurable: true, get() { return this.testChecked ?? false }, set(value) { this.testChecked = !!value },
})
const { createApp, h, reactive, ref, nextTick } = require('vue')
const { createPinia } = require('pinia')
const serverListeners = new Set()
global.subscribeTestEvent = callback => {
  serverListeners.add(callback)
  return () => serverListeners.delete(callback)
}
global.ResizeObserver = class { observe() {} disconnect() {} }
global.localStorage = { getItem: () => null, setItem() {}, removeItem() {} }
const { build } = require('esbuild')
const { parse, compileScript, compileTemplate } = require('@vue/compiler-sfc')
const compiled = (async () => {
  const bundle = await build({
    stdin: { contents: `
      export { default as CodeTab } from './client/src/features/code/views/CodeTab.vue'
      export { useCodeStore } from './client/src/features/code/stores/code'
      export { useSidePanelStore } from './client/src/features/code/stores/side-panel'
      export { default as WorkStages } from './client/src/features/tasks/components/WorkStages.vue'
      export { default as WorkPreparing } from './client/src/features/tasks/components/WorkPreparing.vue'
      export { default as WorkspaceFailedNotice } from './client/src/features/tasks/components/WorkspaceFailedNotice.vue'
      export { default as ExecutionBranch } from './client/src/features/tasks/components/ExecutionBranch.vue'
      export { default as ChangeWorkBranch } from './client/src/features/tasks/components/ChangeWorkBranch.vue'
      export { default as WhereToWork } from './client/src/features/tasks/components/WhereToWork.vue'
      export { default as StepPicker } from './client/src/features/tasks/components/StepPicker.vue'
      export { TaskQueueKey } from './client/src/features/tasks/composables/useTaskQueue'
      export { default as MaterialPanel } from './client/src/features/tasks/components/MaterialPanel.vue'
      export { default as PlanPanel } from './client/src/features/tasks/components/PlanPanel.vue'
      export { default as AnalysisLinks } from './client/src/features/tasks/components/AnalysisLinks.vue'
      export { default as AnalysisSectionCard } from './client/src/features/tasks/components/AnalysisSectionCard.vue'
      export { default as MessageMarkdown } from './client/src/shared/markdown/MessageMarkdown.vue'
      export * from './client/src/features/tasks/utils/work-state'
      export * from './client/src/features/tasks/utils/preparation-drafts'
      export * from './client/src/features/tasks/utils/document-target'
      export { DocumentLinksKey } from './client/src/shared/markdown/documentLinks'
      export { computeWorkState } from './server/core/work/state'
      export { useAgentChatLaunch } from './client/src/features/tasks/composables/useAgentChatLaunch'
    `, resolveDir: process.cwd(), loader: 'ts' },
    bundle: true, write: false, platform: 'node', format: 'cjs', external: ['vue', 'pinia'], loader: { '.css': 'empty' },
    alias: { '@shared': path.resolve('client/src/shared'), '@core': path.resolve('client/src/core'), '@features': path.resolve('client/src/features') },
    plugins: [{ name: 'vue-test', setup(build) {
      build.onResolve({ filter: /^mermaid$/ }, () => ({ path: 'mermaid', namespace: 'mermaid-mock' }))
      build.onLoad({ filter: /.*/, namespace: 'mermaid-mock' }, () => ({
        contents: `export default { initialize() {}, async render() { return { svg: '<svg data-test="mermaid"></svg>' } } }`, loader: 'js',
      }))
      build.onResolve({ filter: /^@features\/projects$/ }, () => ({ path: 'projects-mock', namespace: 'projects-mock' }))
      build.onLoad({ filter: /.*/, namespace: 'projects-mock' }, () => ({
        contents: `export const projectsEndpoints = { gitSettings: async ({ params }) => ({ values: (globalThis.prepGitSettingsByProject && globalThis.prepGitSettingsByProject[params.id]) ?? globalThis.prepGitSettings ?? {} }) };`, loader: 'ts',
      }))
      build.onLoad({ filter: /features[\\/]code[\\/]stores[\\/]review-agent\.ts$/ }, () => ({
        contents: 'export const useReviewAgentStore = () => ({ work: null, session: null })', loader: 'ts',
      }))
      build.onLoad({ filter: /features[\\/]finish[\\/]index\.ts$/ }, () => ({
        contents: 'export const FinishPanel = { render: () => null }; export const useFinishStore = () => ({ run: null }); export const finishStages = {}', loader: 'ts',
      }))
      build.onLoad({ filter: /features[\\/]task-mr[\\/]index\.ts$/ }, () => ({
        contents: 'export const TaskMrPanel = { render: () => null }', loader: 'ts',
      }))
      build.onLoad({ filter: /node_modules[\\/]vue-router[\\/]/ }, () => ({
        contents: 'export const useRoute = () => ({ query: {} })', loader: 'ts',
      }))
      // Agent launch and review have their own suites; keep the real document renderer and API.
      build.onLoad({ filter: /features[\\/]agent-chat[\\/]index\.ts$/ }, () => ({
        contents: "import { h } from 'vue'; export { writeMentionDrag } from './utils/mention-drag'; export { default as MessageMarkdown } from '../../shared/markdown/MessageMarkdown.vue'; export const NewChatPanel = { emits: ['start'], setup(_, { emit }) { return () => h('button', { type: 'button', class: 'test-author-start', onClick: () => emit('start', { agent_id: globalThis.prepAuthorAgentId ?? 'author-agent', policy: 'ask', model: 'author-model', mode: '', config: {}, content: [{ type: 'text', text: 'Go' }] }) }, 'Start author chat') } }; export const useComposerReveal = () => {}; export const useChatStore = () => ({ agentOptions: { 'test-agent': {} }, fetchAgentOptions: async () => {} }); export const modelAndEffort = () => ({ models: [], efforts: [] })", loader: 'ts', resolveDir: path.resolve('client/src/features/agent-chat'),
      }))
      build.onLoad({ filter: /features[\\/]agents[\\/]index\.ts$/ }, () => ({ contents: "export { useAgentsStore } from './stores/agents'; export const ensureAgentCli = async () => ({ installed: true, state: 'done' }); export const getAgentInstallMode = async () => 'ask'", loader: 'ts', resolveDir: path.resolve('client/src/features/agents') }))
      build.onLoad({ filter: /features[\\/]code[\\/]index\.ts$/ }, () => ({ contents: "export { gitApi, codeApi } from './api'", loader: 'ts', resolveDir: path.resolve('client/src/features/code') }))
      build.onLoad({ filter: /core[\\/]api[\\/]events\.ts$/ }, () => ({
        contents: 'export const onServerEvent = callback => global.subscribeTestEvent(callback); export const sendServerMessage = () => {}', loader: 'ts',
      }))
      build.onLoad({ filter: /shared[\\/]code-viewer[\\/]index\.ts$/ }, args => ({
        // Keep CodeTab, FileViewer and their stores real; observe the public renderer boundary.
        contents: `export * from './find'; export { fileIconName, iconSvg } from './file-icons';
          export { parseUnifiedDiff } from './diff-model';
          import { h, ref } from 'vue';
          export const FileTree = { render: () => null };
          export const CodeView = { props: ['file', 'mode'], setup(props, { expose }) {
            const target = ref(null);
            expose({
              scrollToLine(line, side) { target.value = { line, side } },
              openFind(options, line) { target.value = { line, side: 'new', query: options?.query } },
              clearFind() { target.value = null },
            });
            return () => h('div', { 'data-viewer-path': props.file.path, 'data-viewer-mode': props.mode,
              'data-viewer-line': target.value?.line, 'data-viewer-side': target.value?.side, 'data-viewer-query': target.value?.query }, props.file.content);
          } };`, loader: 'ts', resolveDir: path.dirname(args.path),
      }))
      build.onLoad({ filter: /\.vue$/ }, args => {
        if (/[\\/]features[\\/]code[\\/]components[\\/]/.test(args.path)
          && !['SearchPanel.vue', 'FileViewer.vue', 'CodeFileTabs.vue'].includes(path.basename(args.path))) {
          return { contents: 'export default { render: () => null }', loader: 'ts' }
        }
        if (path.basename(args.path) === 'PlanReviewPanel.vue') return { contents: 'export default { render: () => null }', loader: 'ts' }
        if (path.basename(args.path) === 'TaskChats.vue') return { contents: "import { h } from 'vue'; export default { props: ['workspaceId', 'label', 'chats', 'selected', 'initials'], setup(props, { slots }) { return () => props.chats && props.chats.length && props.selected ? h('div') : (slots.new ? slots.new() : h('div')) } }", loader: 'ts' }
        const { descriptor } = parse(fs.readFileSync(args.path, 'utf8'), { filename: args.path })
        const contents = descriptor.script || descriptor.scriptSetup
          ? compileScript(descriptor, { id: args.path, inlineTemplate: true }).content
          : compileTemplate({ source: descriptor.template.content, filename: args.path, id: args.path }).code + '\nexport default { render }'
        return { contents, loader: 'ts', resolveDir: path.dirname(args.path) }
      })
    } }],
  })
  const mod = new Module(path.resolve('scripts/.preparation-ui-test.cjs'), module)
  mod.filename = path.resolve('scripts/.preparation-ui-test.cjs'); mod.paths = module.paths
  mod._compile(bundle.outputFiles[0].text, mod.filename)
  return mod.exports
})()
const flush = async () => { await new Promise(resolve => setImmediate(resolve)); await nextTick() }

test('failed work preparation shows the cause and a retry action', async () => {
  const { WorkPreparing } = await compiled
  let retries = 0
  const props = reactive({ error: 'Could not resolve host: corporate-git', retryable: true, retrying: false, onRetry: () => { retries++ } })
  const view = mount(WorkPreparing, props)
  try {
    assert.match(document.body.textContent, /Could not resolve host: corporate-git/)
    assert.match(document.body.textContent, /VPN/)
    const retry = [...document.querySelectorAll('button')].find(button => button.textContent.includes('Повторить подготовку'))
    assert.ok(retry)
    retry.click(); await flush()
    assert.equal(retries, 1)
    props.retrying = true; await flush()
    assert.equal(retry.disabled, true)
  } finally { view.unmount() }
})
test('failed plan task workspace shows the cause and retries preparation', async () => {
  const { WorkspaceFailedNotice } = await compiled
  let retries = 0
  const props = reactive({ workspace: { status: 'failed', error: 'fatal: unable to access GitHub: Could not resolve host: github.com' },
    retrying: false, onRetry: () => { retries++ } })
  const view = mount(WorkspaceFailedNotice, props)
  try {
    assert.match(document.body.textContent, /Не удалось подготовить рабочее место/)
    assert.match(document.body.textContent, /Could not resolve host: github\.com/)
    assert.match(document.body.textContent, /VPN/)
    const retry = [...document.querySelectorAll('button')].find(button => button.textContent.includes('Повторить подготовку'))
    assert.ok(retry)
    retry.click(); await flush()
    assert.equal(retries, 1)
    props.retrying = true; await flush()
    assert.equal(retry.disabled, true)
  } finally { view.unmount() }
})
test('markdown document links open valid targets and use safe configurable labels', async () => {
  const { MessageMarkdown, DocumentLinksKey } = await compiled
  const opened = []
  const view = mount(MessageMarkdown, { text: '[[valid]] [[missing]]' }, app => app.provide(DocumentLinksKey, {
    exists: target => target === 'valid', open: target => opened.push(target), openLabel: 'Open "document"',
  }))
  try {
    const buttons = [...document.querySelectorAll('button[data-document-target]')]
    assert.equal(buttons.length, 2)
    assert.equal(buttons[0].title, 'Open "document"')
    assert.equal(buttons[1].title, 'Документ не найден')
    assert.equal(buttons[1].disabled, true)
    buttons[0].click(); buttons[1].click()
    assert.deepEqual(opened, ['valid'])
  } finally { view.unmount() }
})
function mount(Component, initial, provide) {
  const props = reactive(initial), events = []
  const listeners = {}
  for (const event of ['complete', 'skip', 'select', 'reload', 'changed', 'close', 'launchPlanning', 'launch']) if (Component.emits?.includes(event)) {
    listeners['on' + event[0].toUpperCase() + event.slice(1)] = (...args) => events.push([event, ...args])
  }
  const app = createApp({ render: () => h(Component, { ...props, ...listeners }) })
  app.use(createPinia()); provide?.(app); app.mount('#app')
  return { props, events, unmount: () => app.unmount() }
}
const button = text => {
  const found = [...document.querySelectorAll('button')].find(b => b.textContent.trim() === text)
  assert.ok(found, 'button: ' + text); return found
}
async function click(text) { button(text).click(); await flush() }
async function type(text) {
  const input = document.querySelector('textarea'); input.value = text
  input.dispatchEvent(new window.Event('input', { bubbles: true })); await flush()
}
const stages = (statuses, withMaterial = []) => ['analysis', 'architecture', 'qa', 'plan'].map((stage, i) => ({ stage, status: statuses[i], has_material: withMaterial.includes(stage), changed_since_mark: false }))
const materialProps = () => ({ type: 'architecture', material: null, projectId: 'project', taskId: 'task', lockedReason: '', done: false,
  chats: [], selectedChat: null, initials: {}, launching: false, launchError: '', live: false })
const material = (content, version = 1) => ({ type: 'qa', content, version, author: 'developer' })

test('project search recovers from an empty stream, opens a matching line and updates its status on a file event', async () => {
  const { CodeTab, useCodeStore, useSidePanelStore } = await compiled
  const path = 'src/result.ts'
  let files = [path], store, tabs
  global.fetch = async url => {
    const { pathname, searchParams } = new URL(url, 'http://localhost')
    if (pathname.endsWith('/search')) {
      const rows = searchParams.get('q') === 'needle'
        ? [{ type: 'match', path, line: 7, text: 'the needle' }]
        : []
      return new Response([...rows, { type: 'done', matches: rows.length, files: rows.length, truncated: false }]
        .map(row => JSON.stringify(row)).join('\n') + '\n')
    }
    const data = { files, changes: [], stats: {}, tree: [], current: null, repository: null,
      branches: [], settings: {}, coauthors: [], conflicts: null,
      file: { path, kind: 'text', size: 20, content: 'line 1\nline 2\nline 3\nline 4\nline 5\nline 6\nthe needle\n' } }
    return Response.json(data[pathname.split('/').pop()])
  }
  const view = mount({
    setup() {
      store = useCodeStore()
      tabs = useSidePanelStore()
      return () => h(CodeTab, { projectId: 'p' })
    },
  }, {})
  async function search(query) {
    const input = document.querySelector('input[placeholder="Поиск по проекту"]')
    input.value = query
    input.dispatchEvent(new window.Event('input', { bubbles: true }))
    await nextTick()
    const enter = new window.Event('keydown', { bubbles: true, cancelable: true })
    enter.key = 'Enter'
    input.dispatchEvent(enter)
    await flush()
  }
  try {
    await flush()
    await click('Поиск')
    assert.match(document.body.textContent, /Введите запрос/)
    await search('absent')
    assert.match(document.body.textContent, /Ничего не найдено/)
    assert.equal(document.querySelector('.ct-center [role=tab]'), null)
    await search('needle')
    assert.match(document.body.textContent, /1 совпадение в 1 файле/)
    const result = [...document.querySelectorAll('button')].find(button => button.textContent.includes('the needle'))
    assert.ok(result)
    result.click()
    await flush()
    assert.equal(store.selectedPath, path)
    assert.equal(tabs.mainPlace('p', null).active, path)
    assert.match(document.querySelector('.ct-center [role=tab][aria-selected=true]').textContent, /result\.ts/)
    const viewer = document.querySelector('[data-viewer-path]')
    assert.equal(viewer.getAttribute('data-viewer-path'), path)
    assert.equal(viewer.getAttribute('data-viewer-mode'), 'file')
    assert.equal(viewer.getAttribute('data-viewer-line'), '7')
    assert.equal(viewer.getAttribute('data-viewer-side'), 'new')
    assert.equal(viewer.getAttribute('data-viewer-query'), 'needle')

    files = [path, 'src/needle.ts']
    for (const listener of serverListeners) listener({ type: 'code:changed', projectId: 'p' })
    await new Promise(resolve => setTimeout(resolve, 110))
    await flush()
    assert.match(document.body.textContent, /1 по имени · 1 совпадение/)
  } finally {
    view.unmount()
    store.stop()
    delete global.fetch
  }
})

test('task document editors restore both independent drafts after switching tasks', async () => {
  const { MaterialPanel } = await compiled
  const view = mount(MaterialPanel, { ...materialProps(), taskId: 'a', material: material('Source A') })
  const select = async (taskId, source) => {
    Object.assign(view.props, { taskId, material: material(source) })
    await flush()
  }
  try {
    await click('Редактировать вручную')
    assert.equal(document.querySelector('textarea').value, 'Source A')
    await type('Draft A')
    await select('b', 'Source B')
    assert.equal(document.querySelector('textarea'), null)
    await click('Редактировать вручную')
    assert.equal(document.querySelector('textarea').value, 'Source B')
    await type('Draft B')
    for (const [task, source, draft] of [['a', 'Source A', 'Draft A'], ['b', 'Source B', 'Draft B']]) {
      await select(task, source)
      assert.equal(document.querySelector('textarea').value, draft)
    }
  } finally { view.unmount() }
})

test('work-state matches server check, finish and closed transitions for tasks and errands', async () => {
  const { computeWorkState, workStageIndex, workStagesOf, workTab } = await compiled
  for (const kind of ['task', 'errand']) {
    const task = { kind, status: 'draft' }, offset = kind === 'task' ? 4 : 0
    assert.equal(workStageIndex(task, null), 0)
    assert.equal(workStageIndex(task, { stage: 'plan', counts: { steps: 2 } }), 0)
    const cases = [
      [{ sessions: [{ role: 'executor', status: 'thinking' }] }, 'execution', offset],
      [{ sessions: [{ role: 'task-reviewer', status: 'thinking' }] }, 'check', offset + 1],
      [{ remarks: 1 }, 'check', offset + 1],
      [{ workDone: true, sessions: [{ role: kind === 'errand' ? 'errand' : 'executor', status: 'complete' }] }, 'check', offset + 1],
      [{ finish: { status: 'running' } }, 'check', offset + 1],
      [{ finish: { status: 'complete' } }, 'check', offset + 1],
      [{ task: { ...task, status: 'done' } }, 'done', workStagesOf(task).length],
    ]
    for (const [input, expectedStage, index] of cases) {
      const state = computeWorkState({ task, sessions: [{ role: 'executor', status: 'ready' }], ...input })
      assert.equal(state.stage, expectedStage); assert.equal(workStageIndex(task, state), index)
      if (expectedStage === 'check') assert.equal(workTab(state, kind), expectedStage)
    }
  }
})

test('the task list describes the active stage even if a later plan exists', async () => {
  const { computeWorkState, workStatusText } = await compiled
  const task = { kind: 'task', status: 'open' }
  const state = computeWorkState({ task, plan: '- [ ] Later step' })
  for (const [statuses, expected] of [
    [['active', 'not_started', 'not_started', 'not_started'], 'Проведите анализ'],
    [['ready', 'active', 'not_started', 'not_started'], 'Подготовьте архитектуру'],
    [['ready', 'ready', 'active', 'not_started'], 'Подготовьте критерии QA'],
    [['ready', 'ready', 'skipped', 'active'], 'Утвердите план'],
    [['ready', 'ready', 'skipped', 'ready'], 'Настройте выполнение'],
  ]) {
    const materials = statuses[0] === 'active' ? [] : ['plan']
    assert.equal(workStatusText({ task, state, stages: stages(statuses, materials) }), expected)
  }
  const busy = computeWorkState({ task, sessions: [{ role: 'material-author', status: 'thinking' }] })
  assert.equal(workStatusText({ task, state: busy, stages: stages(['ready', 'active', 'not_started', 'not_started']) }), busy.text)
})

test('the task list selects architecture while its unsaved draft is in progress', async () => {
  const { computeWorkState, workStagesOf, workStageIndex, workStatusText, preparationStagesWithDrafts, materialDraftKey } = await compiled
  const task = { id: 'test04', kind: 'task', status: 'open' }
  const state = computeWorkState({ task })
  const entry = { task, state, stages: stages(['active', 'not_started', 'not_started', 'not_started']) }
  const key = materialDraftKey(task.id, 'architecture')
  const draft = { active: true, text: '3232' }
  const drafts = { [key]: draft, [materialDraftKey('other', 'qa')]: { active: true, text: 'Other task' } }
  const detected = () => preparationStagesWithDrafts(task.id, drafts)
  const tab = () => workStagesOf(task)[workStageIndex(task, state, entry.stages, detected())].tab
  assert.equal(tab(), 'architecture')
  assert.equal(workStatusText(entry, detected()), 'Архитектура в работе')
  draft.text = '   '
  assert.equal(tab(), 'analysis')
  entry.stages[1].has_material = true
  assert.equal(tab(), 'architecture')
  assert.equal(workStatusText(entry, detected()), 'Архитектура в работе')
  assert.equal(entry.stages[0].status, 'active', 'showing architecture does not complete analysis')
})

test('a saved plan does not advance active QA', async () => {
  const { workStageIndex } = await compiled
  const task = { kind: 'task' }, state = { stage: 'plan', counts: { steps: 2 } }
  assert.equal(workStageIndex(task, state, stages(['ready', 'skipped', 'active', 'not_started'], ['qa', 'plan'])), 2)
  assert.equal(workStageIndex(task, state, stages(['ready', 'skipped', 'ready', 'active'], ['qa', 'plan'])), 3)
  assert.equal(workStageIndex(task, state, stages(['ready', 'skipped', 'ready', 'ready'], ['qa', 'plan'])), 4)
})

test('closing an editor leaves stage marks unchanged until the blue action', async () => {
  const { WorkStages, workStagesOf } = await compiled
  const task = { kind: 'task' }, state = { stage: 'plan', counts: { steps: 0 } }
  const statuses = ['ready', 'skipped', 'active', 'not_started']
  const view = mount(WorkStages, { task, state, hasPlan: false, active: 'plan', editorOpen: true,
    tabs: workStagesOf(task).map(s => ({ id: s.tab, label: s.label })), stages: stages(statuses) })
  try {
    assert.equal(document.querySelector('.stage-actions button'), null)
    view.props.editorOpen = false; await flush()
    assert.equal(button('Утвердить план').disabled, true)
    view.props.hasPlan = true
    view.props.stages = stages(statuses, ['plan'])
    view.props.stages[0].changed_since_mark = true
    await flush()
    assert.deepEqual([...document.querySelectorAll('.stage-mark')].slice(0, 4).map(e => e.getAttribute('aria-label')),
      ['Готово', 'Пропущено', 'Активный этап', 'Активный этап'])
    assert.deepEqual(view.events, [])
    await click('Утвердить план')
    assert.deepEqual(view.events, [['complete', 'plan']])
    view.props.active = 'qa'; await flush()
    await click('Пропустить этап')
    assert.deepEqual(view.events.at(-1), ['skip', 'qa'])
    view.props.active = 'analysis'; await flush()
    await click('Архитектура →')
    assert.deepEqual(view.events.at(-1), ['select', 'architecture'])
  } finally { view.unmount() }
})

test('preparation tabs recognise draft content and saved materials without explicit completion', async () => {
  const { WorkStages, workStagesOf } = await compiled
  const task = { kind: 'task' }
  const tabs = workStagesOf(task).map(s => ({ id: s.tab, label: s.label }))
  const ids = ['analysis', 'architecture', 'qa', 'plan']
  const statuses = ['not_started', 'not_started', 'not_started', 'not_started']
  const view = mount(WorkStages, { task, tabs, state: { stage: 'plan' }, hasPlan: false, active: 'plan', stages: stages(statuses), stagesWithContent: [] })
  const markAt = index => document.querySelectorAll('[role="tab"] .stage-mark')[index].classList
  try {
    for (const [index, stage] of ids.entries()) {
      assert.ok(markAt(index).contains('empty'))
      view.props.stagesWithContent = [stage]; await flush()
      assert.ok(markAt(index).contains('active'))
      view.props.stagesWithContent = []; await flush()
      assert.ok(markAt(index).contains('empty'))
      view.props.stages = stages(statuses, [stage]); await flush()
      assert.ok(markAt(index).contains('active'))
      view.props.stages = stages(statuses); await flush()
    }
    assert.deepEqual(view.events, [])
  } finally { view.unmount() }
})

test('completed errand execution stays ready and does not pulse during follow-up chat or review', async () => {
  const { WorkStages, workStagesOf, computeWorkState } = await compiled
  const task = { kind: 'errand' }
  const state = status => computeWorkState({ task, workDone: true, sessions: [{ role: 'errand', status }] })
  const view = mount(WorkStages, { task, state: state('complete'), hasPlan: false, active: 'check',
    tabs: workStagesOf(task).map(s => ({ id: s.tab, label: s.label })), stages: [] })
  try {
    for (const status of ['starting', 'thinking', 'waiting', 'error', 'ready', 'complete']) {
      view.props.state = state(status); await flush()
      const mark = document.querySelector('[role="tab"] [role="img"]')
      assert.equal(mark.getAttribute('aria-label'), 'Агент выполнил то, что вы написали', status)
      assert.equal(mark.getAnimations?.().length ?? (mark.classList.contains('live') ? 1 : 0), 0, status)
    }
  } finally { view.unmount() }
})

test('analysis section editor previews Markdown on demand and inserts Mermaid diagrams from the guide', async () => {
  const { AnalysisSectionCard } = await compiled
  const section = { id: 'section', task_id: 'task', title: 'Section', description: 'Old body', kind: 'source', author: 'developer', files: [] }
  const view = mount(AnalysisSectionCard, { section, locked: false, highlight: false, opened: false, agentRevision: 0 })
  try {
    document.querySelector('[aria-label="Редактировать раздел"]').click(); await flush()
    const field = document.querySelector('textarea[aria-label="Описание раздела"]')
    assert.ok(field)
    const preview = () => document.querySelector('section[aria-label="Предпросмотр: Описание раздела"]')
    assert.equal(preview(), null, 'manual editing starts without a preview')
    await type('Fresh **body**')
    assert.equal(preview(), null, 'typing keeps the preview off')
    document.querySelector('button[aria-label="Показать предпросмотр"]').click(); await flush()
    assert.match(preview().textContent, /Fresh body/)
    assert.equal(preview().querySelector('strong')?.textContent, 'body')
    await click('Как рисовать схемы')
    await click('Вставить в документ')
    assert.match(field.value, /```mermaid\nflowchart TD/)
    assert.match(preview().textContent, /flowchart TD/)
    document.querySelector('button[aria-label="Скрыть предпросмотр"]').click(); await flush()
    assert.equal(preview(), null, 'the eye button hides the preview again')
  } finally { view.unmount() }
})

test('MaterialPanel offers an optional empty document and blocks editing during a queue or after closure', async () => {
  const { MaterialPanel } = await compiled
  const view = mount(MaterialPanel, materialProps())
  try {
    assert.match(document.body.textContent, /Архитектура необязательна/)
    assert.equal(button('Написать вручную').disabled, false)
    view.props.lockedReason = 'Очередь выполняется'; await flush()
    assert.equal(button('Написать вручную').disabled, true)
    assert.equal(button('▸ Составить с агентом').disabled, true)
    view.props.done = true; await flush()
    assert.equal(document.querySelector('button'), null)
    assert.match(document.body.textContent, /По задаче не было этого документа/)
  } finally { view.unmount() }
})

test('MaterialPanel preserves rejected edits, reloads a new version and retries with its version', async () => {
  const { MaterialPanel } = await compiled
  const requests = []; let reject = true
  global.fetch = async (url, options) => {
    requests.push({ url, method: options.method, body: JSON.parse(options.body) })
    return { ok: !reject, status: reject ? 409 : 200, json: async () => reject ? { error: 'Документ уже изменён' } : material('saved', 3) }
  }
  const view = mount(MaterialPanel, { ...materialProps(), type: 'qa', material: material('**Q3** Old') })
  try {
    await click('Редактировать вручную'); await click('Закрыть')
    assert.equal(requests.length, 0)
    await click('Редактировать вручную'); await type('**Q3** My draft'); await click('Закрыть')
    assert.equal(document.querySelector('textarea').value, '**Q3** My draft')
    assert.match(document.querySelector('[role=alert]').textContent, /Документ уже изменён/)
    assert.deepEqual(requests[0].body, { content: '**Q3** My draft', expected_version: 1 })
    assert.match(requests[0].url, /\/projects\/project\/tasks\/task\/materials\/qa$/)
    assert.equal(requests[0].method, 'PUT'); assert.deepEqual(view.events, [['reload']])
    view.props.material = material('**Q3** New server version', 2); await flush()
    assert.equal(document.querySelector('textarea').value, '**Q3** My draft')
    assert.match(document.body.textContent, /Документ изменился/)
    await click('Взять актуальный'); assert.equal(document.querySelector('textarea').value, '**Q3** New server version')
    await click('Вернуть мой текст'); assert.equal(document.querySelector('textarea').value, '**Q3** My draft')
    view.props.lockedReason = 'Агент работает'; await flush()
    await click('Закрыть')
    assert.equal(document.querySelector('textarea').value, '**Q3** My draft')
    assert.equal(requests.length, 1)
    view.props.lockedReason = ''; reject = false; await flush(); await click('Закрыть')
    assert.equal(requests[1].body.expected_version, 2)
    assert.equal(document.querySelector('textarea'), null)
    assert.deepEqual(view.events, [['reload'], ['reload', material('saved', 3)]])
  } finally { view.unmount(); delete global.fetch }
})

test('manual document preview is opt-in and follows typing immediately without a delayed typing animation', async () => {
  const { MaterialPanel } = await compiled
  const view = mount(MaterialPanel, { ...materialProps(), type: 'qa', material: material('**Q1** Old') })
  try {
    await click('Редактировать вручную')
    assert.equal(document.querySelector('.material-doc'), null, 'the editor opens without a preview')
    await type('**Q1** Fresh criterion')
    assert.equal(document.querySelector('.material-doc'), null, 'typing keeps the preview off')
    document.querySelector('button[aria-label="Показать предпросмотр"]').click(); await flush()
    assert.match(document.querySelector('.material-doc').textContent, /Fresh criterion/)
    document.querySelector('button[aria-label="Скрыть предпросмотр"]').click(); await flush()
    assert.equal(document.querySelector('.material-doc'), null, 'the eye button hides the preview again')
  } finally { view.unmount() }
})

test('MaterialPanel shows the identifier format and inserts the next number at the cursor', async () => {
  const { MaterialPanel } = await compiled
  const proto = window.HTMLTextAreaElement.prototype
  proto.setSelectionRange = function (start) { this.selectionStart = start }
  const view = mount(MaterialPanel, { ...materialProps(), type: 'qa', material: material('**Q1** A\n\n**Q5** Removed later') })
  try {
    await click('Редактировать вручную'); await type('**Q1** A\n```\n**Q9** Example\n```\nTail')
    assert.equal(button('Q1').getAttribute('title'), 'Скопировать ссылку [[qa#Q1]]')
    assert.equal([...document.querySelectorAll('button')].some(b => b.textContent.trim() === 'Q9'), false)
    document.querySelector('textarea').selectionStart = '**Q1** A'.length
    await click('+ Q6')
    assert.equal(document.querySelector('textarea').value, '**Q1** A\n\n**Q6** \n```\n**Q9** Example\n```\nTail')
    assert.equal(document.querySelector('dl'), null)
    await click('Правила'); assert.ok(document.querySelector('dl'))
    await click('Скрыть правила'); assert.equal(document.querySelector('dl'), null)
  } finally { view.unmount(); delete proto.setSelectionRange }
})

test('AnalysisLinks resolves QA identifiers and legacy files and reacts when a document disappears', async () => {
  const { AnalysisLinks, DocumentLinksKey, resolveDocumentTarget } = await compiled
  const sources = reactive({ sections: [{ slug: 'requirements', files: [{ name: 'notes.md' }] }], materials: { architecture: material('**D1** Decision'), qa: material('**Q3** Criterion') } })
  const opened = []
  const view = mount(AnalysisLinks, { text: 'Check [[qa#Q3]], [[qa#Q9]], [[qa]], [[requirements/notes.md]], [[requirements/missing.md]] and [[architecture]].' }, app => {
    app.provide(DocumentLinksKey, { exists: target => !!resolveDocumentTarget(target, sources.sections, sources.materials), open: target => opened.push(target) })
  })
  try {
    assert.equal(button('qa#Q3').disabled, false); assert.equal(button('qa#Q9').disabled, true)
    assert.equal(button('requirements/notes.md').disabled, false); assert.equal(button('requirements/missing.md').disabled, true)
    await click('qa#Q3'); await click('requirements/notes.md'); await click('architecture')
    assert.deepEqual(opened, ['qa#Q3', 'requirements/notes.md', 'architecture'])
    assert.deepEqual(resolveDocumentTarget('qa#Q3', sources.sections, sources.materials), { type: 'qa', identifier: 'Q3' })
    assert.equal(resolveDocumentTarget('qa#Q3#extra', sources.sections, sources.materials), null)
    sources.materials.qa = material('Text **Q9**\n````md\n**Q9** Example\n```\n**Q8** Still fenced\n````\n## **Q3** Criterion')
    assert.equal(resolveDocumentTarget('qa#Q9', sources.sections, sources.materials), null)
    assert.equal(resolveDocumentTarget('qa#Q8', sources.sections, sources.materials), null)
    assert.equal(resolveDocumentTarget('qa#Q3', sources.sections, sources.materials)?.identifier, 'Q3')
    sources.materials.qa = null; await flush()
    assert.equal(button('qa#Q3').disabled, true); assert.equal(button('qa').disabled, true)
  } finally { view.unmount() }
})

test('MaterialPanel opens and highlights a referenced criterion in the saved document', async () => {
  const { MaterialPanel } = await compiled
  const view = mount(MaterialPanel, { ...materialProps(), type: 'qa', material: material('**Q3** Criterion') })
  try {
    view.props.openedIdentifier = 'Q3'; await flush(); await flush()
    const highlighted = document.querySelector('.material-hl')
    assert.equal(highlighted?.textContent, 'Q3'); assert.equal(highlighted.scrolled, true)
  } finally { view.unmount() }
})

test('MaterialPanel keeps the scroll position when switching between the document and the agent', async () => {
  const { MaterialPanel } = await compiled
  const content = Array.from({ length: 20 }, (_, i) => `**Q${i + 1}** Criterion ${i + 1}`).join('\n\n')
  const view = mount(MaterialPanel, { ...materialProps(), type: 'qa', material: material(content) })
  try {
    const body = document.querySelector('.material-body')
    body.scrollTop = 260
    await click('▸ Изменить с агентом')
    const pane = document.querySelector('.material-pane')
    assert.equal(pane.scrollTop, 260)
    pane.scrollTop = 85
    await click('Закрыть')
    assert.equal(document.querySelector('.material-body').scrollTop, 85)
  } finally { view.unmount() }
})

test('PlanPanel keeps the scroll position when switching between the plan, the agent and the editor preview', async () => {
  const { PlanPanel } = await compiled
  const content = '---\nplangent: 1\nkey: KEY\n---\n\n# Plan\n\n- [ ] (p1) First step\n- [ ] (p2) Second step\n- [ ] (p3) Third step'
  const plan = {
    id: 'plan', task_id: 'task', version: 1, author: 'developer', session_id: null, created_at: '', updated_at: '', content,
    steps: [
      { id: 'p1', index: 0, text: 'First step', done: false },
      { id: 'p2', index: 1, text: 'Second step', done: false },
      { id: 'p3', index: 2, text: 'Third step', done: false },
    ],
  }
  const view = mount(PlanPanel, {
    readonly: false, plan, projectId: 'project', workspaceId: null, taskId: 'task', queueFrozen: false, defaultAgentId: 'test-agent',
    staleDraft: false, planningOpen: false, planningLive: false, planningChats: [], selectedPlanningChat: null, initials: {},
    planningLaunching: false, planningError: '', editingPlan: false, savingPlan: false, planContent: content, doneCount: 0, progressPct: 0,
  })
  try {
    document.querySelector('.plan-step-scroll').scrollTop = 240
    view.props.planningOpen = true; await flush()
    assert.equal(document.querySelector('.plan-pane').scrollTop, 240)
    document.querySelector('.plan-pane').scrollTop = 90
    view.props.planningOpen = false; await flush()
    assert.equal(document.querySelector('.plan-step-scroll').scrollTop, 90)
    document.querySelector('.plan-step-scroll').scrollTop = 150
    view.props.editingPlan = true; await flush()
    assert.equal(document.querySelector('.plan-edit-pane').scrollTop, 150)
    assert.equal(document.querySelector('.plan-pane'), null, 'the preview is hidden by default')
    document.querySelector('button[aria-label="Показать предпросмотр"]').click(); await flush()
    assert.match(document.querySelector('.plan-pane').textContent, /First step/)
    document.querySelector('.plan-edit-pane').scrollTop = 45
    view.props.editingPlan = false; await flush()
    assert.equal(document.querySelector('.plan-step-scroll').scrollTop, 45)
  } finally { view.unmount() }
})


test('architecture completion makes empty QA current while a preparation reviewer finishes', async () => {
  const { WorkStages, workStagesOf, computeWorkState, workStageIndex } = await compiled
  const task = { kind: 'task', status: 'open' }
  const summary = stages(['ready', 'ready', 'active', 'not_started'], ['plan'])
  for (const role of ['material-author', 'plan-reviewer', 'planner']) {
    const state = computeWorkState({ task, sessions: [{ role, status: 'thinking' }] })
    assert.equal(workStageIndex(task, state, summary), 2)
    const view = mount(WorkStages, { task, state, hasPlan: false, active: 'qa',
      tabs: workStagesOf(task).map(s => ({ id: s.tab, label: s.label })), stages: summary })
    try {
      const marks = [...document.querySelectorAll('.stage-mark')]
      assert.ok(marks[2].classList.contains('active'), 'QA is the current stage')
      assert.ok(marks[3].classList.contains('active'), 'the saved plan shows work in progress')
      assert.ok(marks[4].classList.contains('empty'), 'execution has not started')
    } finally { view.unmount() }
  }
})

test('clearing an approved plan preserves the mark and blocks opening execution', async () => {
  const { WorkStages, workStageIndex, workStagesOf } = await compiled
  const task = { kind: 'task' }, state = { stage: 'plan', counts: { steps: 0 } }
  for (const changed of [false, true]) {
    const summary = stages(['skipped', 'skipped', 'skipped', 'ready'])
    summary[3].changed_since_mark = changed
    const current = workStageIndex(task, state, summary)
    assert.equal(workStagesOf(task)[current].tab, 'exec', 'changing the approved plan does not move the active stage')
    const view = mount(WorkStages, { task, state, hasPlan: false, active: 'plan',
      tabs: workStagesOf(task).map(s => ({ id: s.tab, label: s.label })), stages: summary })
    try {
      const executionTab = document.querySelectorAll('[role="tab"]')[4]
      assert.equal(executionTab.getAttribute('aria-disabled'), 'true')
      const next = document.querySelector('.stage-actions button')
      assert.equal(next.disabled, true)
      next.click(); await flush()
      assert.deepEqual(view.events, [])
      view.props.hasPlan = true; await flush()
      assert.equal(executionTab.hasAttribute('aria-disabled'), false)
      assert.equal(next.disabled, false)
      assert.equal(workStageIndex(task, state, summary), 4)
    } finally { view.unmount() }
  }
})

test('execution steps can be selected by click or keyboard and added to the queue', async () => {
  const { StepPicker, TaskQueueKey } = await compiled
  const { ref } = require('vue')
  const calls = []
  const queue = { frozen: ref(false), stages: ref([]), assigned: ref(new Set()),
    addSessions: async (...args) => calls.push(args) }
  const plan = { id: 'plan', content: '- [ ] (p1) Manual step', steps: [{ id: 'p1', index: 0, text: 'Manual step', done: false }] }
  const view = mount(StepPicker, { plan, projectId: 'project', taskId: 'task', taskDone: false, defaultAgentId: 'test-agent' },
    app => app.provide(TaskQueueKey, queue))
  try {
    const row = document.querySelector('[role=checkbox]')
    assert.equal(row.getAttribute('aria-checked'), 'false')
    row.click(); await flush()
    assert.equal(row.getAttribute('aria-checked'), 'true')
    const add = [...document.querySelectorAll('button')].find(b => b.textContent.trim().startsWith('Добавить 1'))
    assert.ok(add)
    assert.equal(add.disabled, false)
    add.click(); await flush()
    assert.deepEqual(calls[0][0].map(s => s.points), [['p1']])
    assert.equal(calls[0][1], 'new')
    assert.equal(row.getAttribute('aria-checked'), 'false')

    const key = new window.Event('keydown', { bubbles: true }); key.key = ' '
    row.dispatchEvent(key); await flush()
    assert.equal(row.getAttribute('aria-checked'), 'true')
    view.props.taskDone = true; await flush()
    row.click(); await flush()
    assert.equal(row.getAttribute('aria-checked'), 'true', 'a closed task cannot change the selection')
    assert.equal(row.getAttribute('aria-disabled'), 'true')
  } finally { view.unmount() }
})

test('queue execution settings preselect the agent, model and effort in the step builder', async () => {
  const { StepPicker, TaskQueueKey } = await compiled
  const { ref } = require('vue')
  const calls = []
  const queue = { frozen: ref(false), stages: ref([]), assigned: ref(new Set()),
    addSessions: async (...args) => calls.push(args) }
  const plan = { id: 'plan', content: '- [ ] (p1) Manual step', steps: [{ id: 'p1', index: 0, text: 'Manual step', done: false }] }
  const view = mount(StepPicker, { plan, projectId: 'project', taskId: 'task', taskDone: false, defaultAgentId: 'test-agent' },
    app => app.provide(TaskQueueKey, queue))
  try {
    // Project settings arrive after mount: the queue agent wins while the developer has not picked another one.
    view.props.queueAgent = { agentId: 'queue-agent', model: 'queue-model', effort: 'high' }
    await flush()
    document.querySelector('[role=checkbox]').click(); await flush()
    const add = [...document.querySelectorAll('button')].find(b => b.textContent.trim().startsWith('Добавить 1'))
    assert.ok(add)
    add.click(); await flush()
    assert.deepEqual(calls[0][0], [{
      agentId: 'queue-agent', queueMode: 'execute', permissionPolicy: 'allow-all',
      model: 'queue-model', reasoningEffort: 'high', points: ['p1'],
    }])
    assert.equal(calls[0][1], 'new')
  } finally { view.unmount() }
})

test('a pinned workspace uses the creation branch picker and sends its selected base branch', async () => {
  const { ExecutionBranch } = await compiled
  const requests = []
  const task = { id: 'task', project_id: 'project', status: 'draft', branch_name: 'feature/original' }
  const workspace = { id: 'workspace', project_id: 'project', task_id: 'task', status: 'ready', branch: task.branch_name }
  const updated = { task: { ...task, branch_name: 'feature/new' }, workspace: { ...workspace, branch: 'feature/new' } }
  global.fetch = async (url, options) => {
    requests.push({ url, method: options.method, body: options.body && JSON.parse(options.body) })
    return { ok: true, status: 200, json: async () => url.includes('/switch-branch') ? updated
      : url.includes('/git/settings') ? { branch_prefixes: [], base_branch: 'main' }
      : url.includes('/git/repository') ? { branch: workspace.branch }
      : url.includes('/git/branches') ? [{ name: workspace.branch, remote: false }, { name: 'feature/base', remote: false }]
      : [] }
  }
  const view = mount(ExecutionBranch, { task, workspace, configurable: false,
    modelValue: { place: 'new', branch_name: '', base_branch: '', branch: '' }, lockedReason: '' })
  try {
    await flush()
    assert.equal(document.querySelector('.branch-heading > svg'), null, 'there is no icon beside the heading')
    assert.equal(document.querySelector('.modal'), null, 'branch selection uses the creation popover')
    assert.equal(button('feature/original').disabled, false)
    await click('feature/original')
    assert.ok(requests.some(r => /git\/branches\?workspace=workspace$/.test(r.url)))
    await click('Создать новую')
    let input = document.querySelector('input[aria-label="Имя новой ветки"]')
    input.value = 'feature/new'; input.dispatchEvent(new window.Event('input', { bubbles: true })); await flush()
    document.querySelector('button[aria-haspopup="dialog"]').click(); await flush()
    assert.equal(button('feature/original').disabled, false, 'closing without switching restores the confirmed branch')
    assert.equal(requests.some(r => r.url.includes('/switch-branch')), false)
    await click('feature/original')
    await click('Создать новую')
    input = document.querySelector('input[aria-label="Имя новой ветки"]')
    assert.equal(input.value, '', 'an abandoned new branch is not retained')
    input.value = 'feature/new'; input.dispatchEvent(new window.Event('input', { bubbles: true })); await flush()
    const base = document.querySelector('input[aria-label="Базовая ветка"]')
    base.dispatchEvent(new window.Event('focus')); await flush()
    ;[...document.querySelectorAll('[role="option"]')].find(o => o.textContent === 'feature/base').click(); await flush()
    await click('Переключить')
    const request = requests.find(r => r.url.includes('/switch-branch'))
    assert.match(request.url, /projects\/project\/tasks\/task\/switch-branch$/)
    assert.deepEqual(request.body, { branch: 'feature/new', create: true, base: 'feature/base' })
    assert.deepEqual(view.events, [['changed', updated.task]])
    assert.equal(button('feature/new').disabled, false, 'a successful switch displays the confirmed branch')
    view.props.lockedReason = 'Остановите очередь'; await flush()
    assert.equal(document.querySelector('button[aria-haspopup="dialog"]').disabled, true)
  } finally { view.unmount(); delete global.fetch }
})

test('a rejected branch change keeps the creation popover and chosen branch for retry', async () => {
  const { ChangeWorkBranch } = await compiled
  const task = { id: 'task', project_id: 'project', status: 'draft' }
  const workspace = { id: 'workspace', branch: 'feature/original' }
  const requests = []; let reject = true
  const updated = { task: { ...task, branch_name: 'feature/next' }, workspace: { ...workspace, branch: 'feature/next' } }
  global.fetch = async (url, options) => {
    const post = url.includes('/switch-branch')
    if (post) requests.push(JSON.parse(options.body))
    return { ok: !post || !reject, status: post && reject ? 409 : 200, json: async () => post
      ? reject ? { error: 'Сохраните изменения' } : updated
      : url.includes('/git/settings') ? { branch_prefixes: [], base_branch: 'main' }
      : url.includes('/git/repository') ? { branch: workspace.branch }
      : url.includes('/git/branches') ? [{ name: 'feature/next', remote: false }, { name: 'feature/busy', remote: false }]
      : [] }
  }
  const view = mount(ChangeWorkBranch, { task, workspace, taken: { 'feature/busy': 'other' }, lockedReason: '' })
  try {
    await flush()
    await click('feature/original')
    const input = document.querySelector('input[role="combobox"]')
    input.dispatchEvent(new window.Event('focus')); await flush()
    const options = [...document.querySelectorAll('[role="option"]')]
    assert.equal(options.find(o => o.textContent.includes('feature/busy')).disabled, true)
    options.find(o => o.textContent === 'feature/next').click(); await flush()
    await click('Переключить')
    assert.match(document.querySelector('[role="alert"]').textContent, /Сохраните изменения/)
    assert.deepEqual(view.events, [])
    assert.deepEqual(requests, [{ branch: 'feature/next', create: false }])
    document.querySelector('button[aria-haspopup="dialog"]').click(); await flush()
    assert.equal(button('feature/original').disabled, false, 'closing after a rejected switch restores the current branch')
    await click('feature/original')
    const restored = document.querySelector('input[role="combobox"]')
    assert.equal(restored.value, 'feature/original', 'the unconfirmed selection was discarded')
    restored.dispatchEvent(new window.Event('focus')); await flush()
    ;[...document.querySelectorAll('[role="option"]')].find(o => o.textContent === 'feature/next').click(); await flush()
    view.props.lockedReason = 'Остановите очередь'; await flush()
    assert.equal(button('Переключить').disabled, true)
    view.props.lockedReason = ''; reject = false; await flush()
    await click('Переключить')
    assert.deepEqual(view.events, [['changed', updated]])
    assert.equal(document.querySelector('[role="dialog"]'), null)
  } finally { view.unmount(); delete global.fetch }
})

test('new work branch picker offers local and origin bases and sends their exact names', async () => {
  const { WhereToWork } = await compiled
  const updates = []
  global.fetch = async url => {
    const text = String(url)
    if (text.includes('/git/settings')) return Response.json({ branch_prefixes: ['feature'], base_branch: 'feature/current' })
    if (text.includes('/git/repository')) return Response.json({ branch: 'feature/current' })
    if (text.includes('/git/branches')) return Response.json([
      { name: 'feature/current', ref: 'refs/heads/feature/current', remote: false },
      { name: 'origin/feature/current', ref: 'refs/remotes/origin/feature/current', remote: true },
      { name: 'main', ref: 'refs/heads/main', remote: false },
    ])
    return Response.json([])
  }
  const view = mount(WhereToWork, {
    modelValue: { place: 'new', branch_name: 'feature/new', base_branch: '', branch: '' },
    projectId: 'project', ordinary: true, taken: {},
    'onUpdate:modelValue': value => updates.push(value),
  })
  try {
    await flush()
    assert.equal(updates.at(-1)?.base_branch, 'feature/current', 'the project local base branch stays selected')
    document.querySelector('button[aria-haspopup="dialog"]').click(); await flush()
    const input = document.querySelector('input[aria-label="Базовая ветка"]')
    input.dispatchEvent(new window.Event('focus')); await flush()
    const options = [...document.querySelectorAll('[role="option"]')].map(option => option.textContent)
    assert.ok(options.includes('feature/current'))
    assert.ok(options.includes('origin/feature/current'))
    ;[...document.querySelectorAll('[role="option"]')].find(option => option.textContent === 'feature/current').click(); await flush()
    assert.equal(updates.at(-1)?.base_branch, 'feature/current')
    input.dispatchEvent(new window.Event('focus')); await flush()
    ;[...document.querySelectorAll('[role="option"]')].find(option => option.textContent === 'origin/feature/current').click(); await flush()
    assert.equal(updates.at(-1)?.base_branch, 'origin/feature/current')
  } finally { view.unmount(); delete global.fetch }
})

const plain = value => JSON.parse(JSON.stringify(value))
const flash = async () => { await flush(); await flush(); await flush() }
const autoReviewSettings = {
  plan_auto_review: true,
  plan_review_auto_fix: true,
  architecture_auto_review: true,
  architecture_review_auto_fix: false,
  qa_auto_review: false,
  qa_review_auto_fix: true,
  review_agent_id: 'review-agent',
  review_agent_model: 'review-model',
  review_agent_effort: 'high',
}
function autoReviewFetch() {
  global.fetch = async url => {
    if (String(url).includes('/plan-reviews/skills')) return Response.json([{ id: 'skill-1', title: 'Skill One', origin: 'direct' }])
    throw Error('Unexpected ' + url)
  }
}
async function setCheckbox(input, checked) {
  input.checked = checked
  input.dispatchEvent(new window.Event('change', { bubbles: true }))
  await flash()
}

test('PlanPanel prepares auto-review from settings and passes auto_review to launch', async () => {
  globalThis.prepGitSettings = autoReviewSettings
  autoReviewFetch()
  const { PlanPanel } = await compiled
  const view = mount(PlanPanel, {
    readonly: false, plan: null, projectId: 'project', workspaceId: null, taskId: 'task', queueFrozen: false,
    defaultAgentId: 'default-agent', staleDraft: false, planningOpen: true, planningLive: false,
    planningChats: [], selectedPlanningChat: null, initials: {}, planningLaunching: false, planningError: '',
    editingPlan: false, savingPlan: false, planContent: '', doneCount: 0, progressPct: 0,
  })
  try {
    await flash()
    const panel = document.querySelector('[data-prep-auto-review]')
    assert.ok(panel, 'auto-review panel is shown in the planning launch panel')
    assert.match(panel.textContent, /Авторевью после сохранения/)
    assert.match(panel.textContent, /review-agent/)
    assert.match(panel.textContent, /Skill One/)
    await click('Другой агент')
    document.querySelector('.test-author-start').click()
    await flash()
    const event = view.events.at(-1)
    assert.equal(event[0], 'launchPlanning')
    assert.deepEqual(plain(event[1].auto_review), {
      enabled: true, agent_id: 'review-agent', model: 'review-model', reasoning_effort: 'high', skill_id: 'skill-1',
      auto_fix: { enabled: true, target: 'new' },
    })
  } finally { view.unmount(); delete globalThis.prepGitSettings; delete global.fetch }
})

test('MaterialPanel prepares auto-review and recipient for architecture and QA', async () => {
  autoReviewFetch()
  const { MaterialPanel } = await compiled
  try {
    globalThis.prepGitSettings = autoReviewSettings
    const architecture = mount(MaterialPanel, {
      ...materialProps(), type: 'architecture', material: material('Body'),
    })
    try {
      await flash()
      await click('▸ Изменить с агентом')
      await flash()
      const panel = document.querySelector('[data-prep-auto-review]')
      assert.ok(panel, 'auto-review panel is shown for the architecture author')
      const switches = [...panel.querySelectorAll('input[type="checkbox"]')]
      assert.equal(switches.length, 2)
      assert.equal(switches[0].checked, true, 'architecture_auto_review is applied')
      assert.equal(switches[1].checked, false, 'architecture_review_auto_fix is applied')
      await setCheckbox(switches[1], true)
      await click('Другой агент')
      document.querySelector('.test-author-start').click()
      await flash()
      const event = architecture.events.at(-1)
      assert.equal(event[0], 'launch')
      assert.deepEqual(plain(event[1].auto_review), {
        enabled: true, agent_id: 'review-agent', model: 'review-model', reasoning_effort: 'high', skill_id: 'skill-1',
        auto_fix: { enabled: true, target: 'new' },
      })
    } finally { architecture.unmount() }

    globalThis.prepGitSettings = {
      ...autoReviewSettings, review_agent_id: '', review_agent_model: '', review_agent_effort: '',
      architecture_auto_review: false, qa_auto_review: false, qa_review_auto_fix: true,
    }
    const qa = mount(MaterialPanel, { ...materialProps(), type: 'qa', material: material('**Q1** Criterion'), defaultAgentId: 'default-agent' })
    try {
      await flash()
      await click('▸ Изменить с агентом')
      await flash()
      let panel = document.querySelector('[data-prep-auto-review]')
      assert.ok(panel)
      let switches = [...panel.querySelectorAll('input[type="checkbox"]')]
      assert.equal(switches.length, 2)
      assert.equal(switches[0].checked, false, 'qa_auto_review is applied')
      assert.equal(switches[1].checked, true, 'qa_review_auto_fix is applied independently')
      await setCheckbox(switches[0], true)
      panel = document.querySelector('[data-prep-auto-review]')
      switches = [...panel.querySelectorAll('input[type="checkbox"]')]
      assert.equal(switches.length, 2)
      assert.equal(switches[1].checked, true, 'qa_review_auto_fix is applied')
      document.querySelector('.test-author-start').click()
      await flash()
      const event = qa.events.at(-1)
      assert.equal(event[0], 'launch')
      assert.deepEqual(plain(event[1].auto_review), {
        enabled: true, agent_id: 'default-agent', skill_id: 'skill-1',
        auto_fix: { enabled: true, target: 'author' },
      })
    } finally { qa.unmount() }
  } finally { delete globalThis.prepGitSettings; delete global.fetch }
})

test('useAgentChatLaunch passes auto_review to POST /runs', async () => {
  const { useAgentChatLaunch } = await compiled
  const requests = []
  global.fetch = async (url, options) => {
    if (String(url).endsWith('/runs')) {
      requests.push({ url, body: JSON.parse(options.body) })
      return Response.json({ session_id: 'session-1', mode: 'acp' })
    }
    throw Error('Unexpected ' + url)
  }
  try {
    const { launch } = useAgentChatLaunch(ref('project'), ref('task'), 'plan')
    const autoReview = { enabled: true, agent_id: 'review-agent', skill_id: 'skill-1', auto_fix: { enabled: true, target: 'author' } }
    const result = await launch({ agent_id: 'author-agent', policy: 'read-only', model: 'author-model', mode: '', config: {}, content: [], auto_review: autoReview })
    assert.equal(result.session_id, 'session-1')
    assert.equal(requests.length, 1)
    assert.match(requests[0].url, /projects\/project\/tasks\/task\/runs$/)
    assert.deepEqual(plain(requests[0].body.auto_review), autoReview)
    assert.equal(requests[0].body.purpose, 'plan')
    assert.equal(requests[0].body.agent_id, 'author-agent')
  } finally { delete global.fetch }
})
