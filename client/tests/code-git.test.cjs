const { test, beforeEach } = require('node:test')
const assert = require('node:assert/strict')
const { parseHTML } = require('linkedom')
const { window } = parseHTML('<html><body></body></html>')
for (const key of ['document', 'Document', 'ShadowRoot', 'HTMLElement', 'Element', 'SVGElement', 'Node']) global[key] = window[key]
global.window = window
const { createPinia, setActivePinia, getActivePinia } = require('pinia')
beforeEach(() => setActivePinia(createPinia()))
const { createApp, reactive, nextTick, h } = require('vue')

function component(file, mocks) {
  return require('./client-test-loader.cjs').loader({ '@core/composables/useDraft': require('./drafts-test-support.cjs'), '@core/stores/drafts': require('./drafts-test-support.cjs'), ...mocks })(file).default
}
const settle = async () => { await new Promise(resolve => setTimeout(resolve, 380)); await nextTick() }
function mount(comp, props = {}) {
  const root = document.createElement('div')
  document.body.appendChild(root)
  const app = createApp(comp, props); app.use(getActivePinia()); app.mount(root)
  return { root, close() { app.unmount(); root.remove() } }
}
function button(root, text) { return [...root.querySelectorAll('button')].find(b => b.textContent.trim() === text) }
function input(element, text) { element.value = text; element.dispatchEvent(new window.Event('input', { bubbles: true })) }
function toggle(element, checked) { element.checked = checked; element.dispatchEvent(new window.Event('change', { bubbles: true })) }

/** The split button and the coauthor picker have their own components; here they are plain stand-ins. */
const SplitButtonStub = { props: ['disabled', 'items', 'title', 'variant', 'menuDisabled'], emits: ['click'], setup(props, { slots, emit }) { return () => h('button', { disabled: props.disabled, onClick: () => emit('click') }, slots.default?.()) } }
const CoauthorsStub = { props: ['modelValue', 'known'], emits: ['update:modelValue'], setup(props, { emit }) { return () => h('button', { class: 'pick-peer', onClick: () => emit('update:modelValue', [props.known[0]]) }, 'peer') } }
function commitBox(git, code, gitApi) {
  return component('client/src/features/code/components/CommitBox.vue', {
    '../stores/git': { useGitStore: () => git }, '../stores/code': { useCodeStore: () => code }, '../api': { gitApi },
    '@shared/ui/SplitButton.vue': { default: SplitButtonStub }, './CoauthorsField.vue': { default: CoauthorsStub },
  })
}

test('commit box: the agent suggests a message, the user edits it, adds a coauthor and commits the ticked files', async () => {
  const calls = []
  const git = reactive({
    repository: { branch: 'feature/work' }, projectId: 'p', blocked: '', settings: { include_description: false },
    coauthors: [{ name: 'Peer', email: 'peer@test.invalid' }], error: '', output: '', operationId: '',
    run: async (action, data) => { calls.push({ action, data }); git.output = 'pre-commit: passed' },
    cancel: async () => {},
  })
  const code = reactive({ changes: [{ path: 'a.ts', status: 'M', indexStatus: 'M' }, { path: 'b.ts', status: 'M', indexStatus: ' ' }], head: 'abc1234', repository: { message: 'prev' }, refresh: async () => {} })
  const comp = commitBox(git, code, {
    checkMessage: async (_p, input) => ({ message: input.title, cleaned: input.title, violations: [] }),
    generateMessage: async (_p, options) => { assert.equal(options.includeDescription, false); return { title: 'TASK generated', body: '' } },
  })
  const screen = mount(comp)
  try {
    screen.root.querySelector('[aria-label="Предложить сообщение"]').click(); await settle()
    const message = screen.root.querySelector('[aria-label="Сообщение коммита"]')
    assert.equal(message.value, 'TASK generated')
    assert.equal(calls.length, 0, 'something is ticked already: the suggestion does not stage')
    input(message, 'TASK edited\n\nWhy it changed')
    screen.root.querySelector('[aria-label="Соавторы"]').click(); await nextTick()
    screen.root.querySelector('.pick-peer').click(); await settle()
    button(screen.root, 'Коммит · 1').click(); await settle()
    assert.equal(calls.length, 1)
    assert.equal(calls[0].action, 'commit')
    assert.equal(calls[0].data.title, 'TASK edited')
    assert.equal(calls[0].data.body, 'Why it changed')
    assert.equal(calls[0].data.includeDescription, true)
    assert.equal(calls[0].data.includeCoauthors, true)
    assert.equal(calls[0].data.coauthors[0].email, 'peer@test.invalid')
    assert.equal(calls[0].data.overrideForbidden, false)
    assert.match(screen.root.querySelector('[role="status"]').textContent, /Коммит создан/)
    assert.equal(screen.root.querySelector('pre'), null, 'a successful commit does not show the hook log')
    assert.equal(screen.root.querySelector('.cb-cancel'), null)
    assert.match(screen.root.textContent, /prev/, 'the last commit stays visible')
    git.blocked = 'Идёт выполнение'; input(message, 'TASK next'); await nextTick()
    assert.ok(button(screen.root, 'Коммит · 1').disabled)
  } finally { screen.close() }
})

test('commit message generation errors can be dismissed and shown again on retry', async () => {
  const git = reactive({ repository: { branch: 'feature' }, projectId: 'p', coauthors: [], settings: {} })
  const code = reactive({ changes: [{ path: 'a.ts', status: 'M', indexStatus: 'M' }], refresh: async () => {} })
  const screen = mount(commitBox(git, code, {
    checkMessage: async () => ({ violations: [] }),
    generateMessage: async () => { throw new Error('Authentication required') },
  }))
  try {
    const editor = screen.root.querySelector('textarea')
    input(editor, 'Сохранённый черновик')
    const generate = screen.root.querySelector('[aria-label="Предложить сообщение"]')
    const alert = () => screen.root.querySelector('[role="alert"]')
    generate.click(); await settle()
    assert.match(alert().textContent, /Authentication required/)
    screen.root.querySelector('[aria-label="Скрыть ошибку"]').click(); await nextTick()
    assert.equal(alert(), null)
    assert.equal(editor.value, 'Сохранённый черновик')
    generate.click(); await settle()
    assert.match(alert().textContent, /Authentication required/)
  } finally { screen.close() }
})

test('commit box: nothing ticked commits everything; a forbidden message needs a second click, cleanup removes it', async () => {
  const calls = []
  const git = reactive({
    repository: { branch: 'feature' }, projectId: 'p', blocked: '', settings: { include_description: true },
    coauthors: [], error: '', output: '', operationId: '',
    run: async (action, data) => { calls.push({ action, data }); if (action === 'commit' && !data.overrideForbidden) throw Object.assign(new Error('Forbidden'), { code: 'forbidden_message' }) },
    cancel: async () => {},
  })
  const code = reactive({ changes: [{ path: 'new.txt', status: '?', indexStatus: '?' }], head: 'abc1234', repository: { message: '' }, refresh: async () => {} })
  const comp = commitBox(git, code, { checkMessage: async (_p, data) => ({
    message: data.title, cleaned: data.title + '\n\nDetails',
    violations: data.body.includes('Generated') ? [{ kind: 'forbidden', line: 4, text: 'Generated with Claude Code', pattern: 'Generated with' }] : [],
  }) })
  const screen = mount(comp)
  try {
    const message = screen.root.querySelector('[aria-label="Сообщение коммита"]')
    input(message, 'TASK fix\nDetails\nGenerated with Claude Code'); await settle()
    assert.match(screen.root.textContent, /запрещённый текст/)
    assert.equal(button(screen.root, 'Всё равно'), undefined)
    button(screen.root, 'Коммит').click(); await settle()
    assert.deepEqual(calls.map(c => c.action), ['stage', 'commit'])
    assert.deepEqual(calls[0].data.paths, ['new.txt'])
    button(screen.root, 'Всё равно').click(); await settle()
    assert.equal(calls[1].data.overrideForbidden, false)
    assert.equal(calls.at(-1).data.overrideForbidden, true)
    input(message, 'TASK next\nDetails\nGenerated with Claude Code'); await settle()
    button(screen.root, 'Убрать запрещённое').click(); await settle()
    assert.equal(message.value, 'TASK next\n\nDetails')
    assert.equal(button(screen.root, 'Убрать запрещённое'), undefined)
  } finally { screen.close() }
})

test('changes list splits tracked and new files and stages a whole group', async () => {
  const staged = [], many = [], opened = []
  const changes = [
    { path: 'new.txt', status: '?', indexStatus: '?', worktreeStatus: '?' },
    { path: 'src/a.ts', status: 'M', indexStatus: 'M', worktreeStatus: ' ' },
    { path: 'src/b.ts', status: 'M', indexStatus: ' ', worktreeStatus: 'M' },
  ]
  const comp = component('client/src/features/code/components/ChangesList.vue', {
    '@shared/code-viewer': { fileIconName: () => '', iconSvg: () => '' },
    '@features/agent-chat': require('./client-test-loader.cjs').loader()('client/src/features/agent-chat/utils/mention-drag.ts'),
    '../stores/context': { useCodeContext: () => ({ projectId: 'p', workspaceId: 'work' }) },
  })
  const screen = mount(comp, {
    changes, stats: {}, selected: null, emptyText: '', stageable: true,
    onToggleStage: data => staged.push(data.path), onStageMany: (list, stage) => many.push([list.map(c => c.path), stage]), onOpen: data => opened.push(data.path),
  })
  try {
    assert.deepEqual([...screen.root.querySelectorAll('.cl-group-title')].map(e => e.textContent), ['Отслеживаемые', 'Новые'])
    toggle(screen.root.querySelector('[aria-label="К коммиту: new.txt"]'), true)
    assert.deepEqual(staged, ['new.txt']); assert.deepEqual(opened, [])
    toggle(screen.root.querySelector('[aria-label="К коммиту: Отслеживаемые"]'), true)
    assert.equal(JSON.stringify(many), JSON.stringify([[['src/a.ts', 'src/b.ts'], true]]), 'a partly ticked group is ticked whole')
    screen.root.querySelector('.cl-row').click(); assert.deepEqual(opened, ['src/a.ts'])
    const data = new Map()
    const drag = new window.Event('dragstart', { bubbles: true })
    drag.dataTransfer = { setData: (type, value) => data.set(type, value) }
    screen.root.querySelector('.cl-row').dispatchEvent(drag)
    assert.equal(data.get('text/plain'), '@src/a.ts')
    assert.equal(JSON.parse(data.get('application/x-plangent-mention')).workspaceId, 'work')
    assert.equal(screen.root.textContent.includes('Просмотрено'), false)
  } finally { screen.close() }
})

/** The real branch field is a typed input with a dropdown; here a plain select with the same options stands in. */
const BranchSelectStub = { props: ['modelValue', 'options'], emits: ['update:modelValue'], setup(props, { emit }) { return () => h('select', { onChange: e => emit('update:modelValue', e.target.value) }, (props.options ?? []).map(o => h('option', { value: o.value, selected: o.value === props.modelValue }, o.label))) } }
const BranchNameStub = { props: ['modelValue'], emits: ['update:modelValue'], setup(props, { emit }) { return () => h('input', { 'aria-label': 'Имя новой ветки', value: props.modelValue, onInput: e => emit('update:modelValue', e.target.value) }) } }
test('branch picker refreshes origin, switches remote branches, preserves the chosen base and explains failures', async () => {
  const calls = []; let closed = 0, fail = true
  const refs = [{ name: 'main', ref: 'refs/heads/main', remote: false }, { name: 'origin/release', ref: 'refs/remotes/origin/release', remote: true }]
  const git = reactive({ projectId: 'p', repository: { branch: 'main' }, branches: refs.slice(0, 1), blocked: '', settings: { branch_prefixes: [], base_branch: 'main' },
    refreshBranches: async () => refs,
    run: async (action, data) => { calls.push([action, data]); if (fail) throw Object.assign(new Error('Git operation failed'), { output: 'Your local changes would be overwritten by checkout' }) },
  })
  const comp = component('client/src/features/code/components/BranchPicker.vue', {
    '../stores/git': { useGitStore: () => git }, '@shared/ui/BranchNameInput.vue': { default: BranchNameStub }, '@shared/ui/BranchSelect.vue': { default: BranchSelectStub },
  })
  const screen = mount(comp, { onClose: () => closed++ })
  try {
    await settle()
    const remote = [...screen.root.querySelectorAll('button')].find(b => b.textContent.trim() === 'origin/release')
    assert.ok(remote, 'the remote branch appears after refresh')
    remote.click(); await settle()
    assert.equal(calls[0][0], 'switch'); assert.equal(calls[0][1].branch, 'origin/release')
    assert.match(screen.root.querySelector('[role="alert"]').textContent, /local changes would be overwritten/)
    assert.equal(closed, 0)
    const base = screen.root.querySelector('select')
    Object.defineProperty(base, 'value', { configurable: true, writable: true, value: 'origin/release' })
    for (const option of base.querySelectorAll('option')) option.selected = option.getAttribute('value') === 'origin/release'
    base.dispatchEvent(new window.Event('change', { bubbles: true })); await nextTick()
    git.settings = { branch_prefixes: [], base_branch: 'main' }; await nextTick()
    fail = false
    input(screen.root.querySelector('[aria-label="Имя новой ветки"]'), 'feature/work'); await nextTick()
    screen.root.querySelector('form').dispatchEvent(new window.Event('submit', { cancelable: true })); await settle()
    assert.equal(calls.at(-1)[0], 'branch'); assert.equal(calls.at(-1)[1].base, 'origin/release'); assert.equal(closed, 1)
    remote.click(); await settle(); assert.equal(closed, 2)
  } finally { screen.close() }
})

test('task branches use the shared picker, bind the current branch, save created branches and respect write locks', async () => {
  const calls = [], saves = []
  const task = reactive({ id: 't', key: 'TASK-1', branch_name: 'old', base_commit: 'a'.repeat(40) })
  const refs = [{ name: 'main', ref: 'refs/heads/main', remote: false }]
  const git = reactive({ projectId: 'p', repository: { branch: 'main', head: 'b'.repeat(40) }, branches: refs, settings: { branch_prefixes: [], base_branch: 'main' }, writeBlocked: '',
    start: async () => {}, stop: () => {}, refreshBranches: async () => refs,
    run: async (action, data) => { calls.push([action, data]); git.repository.branch = data.branch ?? data.name; if (action === 'branch') git.branches.push({ name: data.name, remote: false }) },
  })
  const picker = component('client/src/features/code/components/BranchPicker.vue', {
    '../stores/git': { useGitStore: () => git }, '@shared/ui/BranchNameInput.vue': { default: BranchNameStub }, '@shared/ui/BranchSelect.vue': { default: BranchSelectStub },
  })
  const comp = component('client/src/features/tasks/components/TaskGit.vue', {
    '@core/stores/app': { useAppStore: () => ({ confirm: async () => true }) },
    '@features/code': { BranchPicker: picker, useGitStore: () => git },
    '@shared/utils/errorText': { errorText: String },
    '@core/api': { api: {
      patch: async (url, data) => { saves.push([url, data]); return { ...task, ...data } },
      post: async url => { saves.push([url]); return { ...task, base_commit: git.repository.head } },
    } },
  })
  const screen = mount(comp, { projectId: 'p', task, onUpdated: updated => Object.assign(task, updated) })
  try {
    assert.match(screen.root.textContent, /ветки нет в репозитории/)
    button(screen.root, 'Сменить').click(); await settle()
    button(screen.root, 'main').click(); await settle()
    assert.equal(task.branch_name, 'main')
    assert.equal(calls.length, 0, 'binding the current branch does not switch again')
    assert.equal(saves[0][0], '/projects/p/tasks/t')
    button(screen.root, 'Сменить').click(); await settle()
    input(screen.root.querySelector('[aria-label="Имя новой ветки"]'), 'feature/task'); await nextTick()
    screen.root.querySelector('form').dispatchEvent(new window.Event('submit', { cancelable: true })); await settle()
    assert.equal(calls.at(-1)[0], 'branch')
    assert.equal(task.branch_name, 'feature/task')
    assert.equal(screen.root.querySelector('.tg-warning'), null)
    screen.root.querySelector('button[aria-expanded]').click(); await nextTick();
    button(screen.root, 'Считать от текущего коммита').click(); await settle()
    assert.equal(task.base_commit, 'b'.repeat(40))
    assert.equal(saves.at(-1)[0], '/projects/p/tasks/t/base-commit')
    git.writeBlocked = 'Идёт rebase'; await nextTick()
    assert.ok(button(screen.root, 'Сменить').disabled)
    assert.ok(button(screen.root, 'Считать от текущего коммита').disabled)
  } finally { screen.close() }
})

function finishPanel(store, git) {
  git.refreshBranches = async () => git.branches
  return component('client/src/features/finish/components/FinishPanel.vue', {
    '@shared/ui/AppButton.vue': { default: component('client/src/shared/ui/AppButton.vue', {}) },
    '@core/api': { api: { get: async () => null } },
    '@core/stores/app': { useAppStore: () => ({ confirm: async () => true }) },
    '@features/code': { CommitDiff: { render: () => null }, CoauthorsField: { render: () => null }, GitAgentNote: { render: () => null }, useGitStore: () => git },
    '@shared/ui/BranchNameInput.vue': { default: BranchNameStub }, '@shared/ui/BranchSelect.vue': { default: BranchSelectStub },
    '../finish-scenarios': { FINISH_SCENARIOS: { commits: { label: 'Только коммиты', hint: '' }, push: { label: 'Коммиты и push', hint: '' }, full: { label: 'Полный цикл', hint: '' } } },
    '../stores/finish': { useFinishStore: () => store },
    '../api': { finishApi: { context: async () => ({ changes: [], diffs: {} }) }, finishEndpoints: { getProjectsByProjectIdFinishTaskByTaskId: async () => null } },
    '../types': { scenarios: { commits: 'Только коммиты' }, stages: { confirmation: 'Подтверждение', done: 'Готово' }, statuses: { waiting: 'Ждёт подтверждения', complete: 'Выполнено' } },
  })
}
const gitSettings = { finish_scenario: 'full', base_branch: 'main', include_description: true, branch_prefixes: ['feature'], mr_reviewers: ['7'], mr_squash: true, mr_remove_branch: false, agent: { agentId: 'a', model: '', effort: '' } }

test('finish form takes its defaults from the git settings and starts with the chosen commit mode and a new branch', async () => {
  const started = []
  const store = reactive({ run: null, busy: false, error: '', load: async () => {}, start: async options => { started.push(JSON.parse(JSON.stringify(options))) } })
  const git = reactive({ settings: gitSettings, repository: { branch: 'main', head: 'base', upstream: null }, coauthors: [], branches: [{ name: 'main', ref: 'refs/heads/main' }, { name: 'origin/main', ref: 'refs/remotes/origin/main' }] })
  const screen = mount(finishPanel(store, git), { projectId: 'p', task: { id: 't', key: 'ABC-1' }, branch: 'main' })
  try {
    await settle()
    assert.equal(screen.root.querySelector('input[value="full"]').getAttribute('checked'), 'true', 'scenario from the settings')
    assert.match(screen.root.textContent, /squash/)
    assert.match(screen.root.textContent, /опубликована в origin/)
    assert.equal(screen.root.querySelector('[aria-label="Имя новой ветки"]').value, 'feature/ABC-1', 'on the target branch a new branch is required')
    toggle(screen.root.querySelector('input[value="single"]'), true); await nextTick()
    assert.equal(button(screen.root, 'Начать завершение').disabled, false)
    screen.root.querySelector('form').dispatchEvent(new window.Event('submit', { cancelable: true })); await settle()
    assert.equal(started.length, 1)
    assert.equal(started[0].autoContinue, true)
    assert.equal(started[0].commitMode, 'single')
    assert.equal(started[0].targetBranch, 'main')
    assert.equal(started[0].branchName, 'feature/ABC-1')
    assert.equal(started[0].includeDescription, true)
    toggle([...screen.root.querySelectorAll('label')].find(l => l.textContent.includes('Завершить автоматически')).querySelector('input'), false); await nextTick()
    screen.root.querySelector('form').dispatchEvent(new window.Event('submit', { cancelable: true })); await settle()
    assert.equal(started[1].autoContinue, false)
  } finally { screen.close() }
})

test('finish confirmation accepts a title edited in the rendered form and shows recovery input', async () => {
 const initial = { id: 'finish', project_id: 'p', base_head: 'base', scenario: 'commits', stage: 'confirmation', status: 'waiting',
  options: { includeDescription: true }, commits: [{ files: ['a.txt'], title: 'Agent title', body: 'Body', sha: 'commit' }], session_id: null }
 const calls = []
 const store = reactive({ run: null, busy: false, error: '',
  load: async () => { store.run = JSON.parse(JSON.stringify(initial)) },
  save: async commits => { calls.push(['save', JSON.parse(JSON.stringify(commits))]); store.run.commits = commits.map(c => ({ ...c, sha: 'edited' })); return store.run },
  action: async name => { calls.push([name]); store.run.status = 'complete'; store.run.stage = 'done'; return store.run },
 })
 const git = reactive({ settings: gitSettings, repository: { upstream: 'origin/feature' }, coauthors: [], branches: [] })
 const screen = mount(finishPanel(store, git), { projectId: 'p', branch: 'feature' })
 try {
  await settle()
  assert.match(screen.root.textContent, /Ждёт подтверждения/)
  input(screen.root.querySelector('[aria-label="Заголовок коммита"]'), 'User title')
  await nextTick()
  button(screen.root, 'Принять').click()
  await settle()
  assert.equal(calls[0][0], 'save'); assert.equal(calls[0][1][0].title, 'User title'); assert.equal(calls[1][0], 'accept')
  store.run.status = 'error'; store.run.stage = 'commits'
  await nextTick()
  const note = screen.root.querySelector('textarea[placeholder="Замечание агенту для повторной попытки"]')
  assert.ok(note)
  input(note, 'Try again'); await nextTick()
  button(screen.root, 'Повторить').click(); await settle()
  assert.equal(calls.at(-1)[0], 'revise')
 } finally { screen.close() }
})

test('MR threads render with their location', async () => {
 const calls = []
 const store = { data: null, loading: false, error: '', pull: async () => { calls.push('pull'); store.data = { mr: { iid: 3, url: 'u', title: 't', state: 'opened' }, threads: [{ id: 'd1', resolved: false, path: 'a.ts', line: 4, side: 'new', notes: [{ id: 1, author: 'Иван', body: 'почему так?' }] }] } },
  reply: async (id, body) => { calls.push(['reply', id, body]) } }
 const card = component('client/src/features/code/components/ExternalThreadCard.vue', {
  '@core/stores/app': { useAppStore: () => ({ confirm: async () => { calls.push('confirm'); return true } }) },
  '../stores/external': { useExternalThreadsStore: () => store },
  '../types': {},
 })
 const screen = mount(card, { thread: { id: 'd1', resolved: false, path: 'a.ts', line: 4, side: 'new', notes: [{ id: 1, author: 'Иван', body: 'почему так?' }] }, showLocation: true })
 try {
  assert.match(screen.root.textContent, /почему так\?/)
  assert.match(screen.root.textContent, /a\.ts:4/)
 } finally { screen.close() }
})

test('commit draft survives tab remounts and stays separate for each workspace', async () => {
  const git = reactive({ projectId: 'p', repository: {}, blocked: '', writeBlocked: '', coauthors: [], settings: {} })
  const code = reactive({ changes: [], refresh: async () => {} })
  const comp = commitBox(git, code, { checkMessage: async () => ({ violations: [] }) })
  let view = mount(comp)
  const message = 'Keep this title\n\nAnd description'
  input(view.root.querySelector('textarea'), message)
  await nextTick()
  view.close()
  view = mount(comp)
  assert.equal(view.root.querySelector('textarea').value, message)
  git.workspaceId = 'task-workspace'
  await nextTick()
  assert.equal(view.root.querySelector('textarea').value, '')
  input(view.root.querySelector('textarea'), 'Task draft')
  await nextTick()
  git.workspaceId = undefined
  await nextTick()
  assert.equal(view.root.querySelector('textarea').value, message)
  git.projectId = 'other'
  await nextTick()
  assert.equal(view.root.querySelector('textarea').value, '')
  view.close()
})


test('code contexts use the owner stores and fall back to the main instance', () => {
  const main = reactive({ name: 'main' }), side = reactive({ name: 'side' })
  const mainGit = reactive({ name: 'main-git' }), sideGit = reactive({ name: 'side-git' })
  const context = require('./client-test-loader.cjs').loader({
    './code': { useCodeStore: () => main }, './git': { useGitStore: () => mainGit },
  })('client/src/features/code/stores/context.ts')
  const Child = { setup() { const code = context.useCodeContext(), git = context.useGitContext(); return () => h('span', code.name + ':' + git.name) } }
  const Owner = { setup() { context.provideCodeStores(side, sideGit); return () => h(Child) } }
  const screen = mount({ render: () => h('div', [h(Child), h(Owner)]) })
  try { assert.equal(screen.root.textContent, 'main:main-gitside:side-git') } finally { screen.close() }
})

test('code screen count survives overlapping mounts and returns to zero after navigation', () => {
  const state = reactive({ codeScreenCount: 0 })
  const { useCodeScreen } = require('./client-test-loader.cjs').loader({
    '@core/stores/app': { useAppStore: () => state },
  })('client/src/core/composables/useCodeScreen.ts')
  const Screen = { setup() { useCodeScreen(); return () => h('div') } }
  const first = mount(Screen), second = mount(Screen)
  assert.equal(state.codeScreenCount, 2)
  first.close(); assert.equal(state.codeScreenCount, 1)
  second.close(); assert.equal(state.codeScreenCount, 0)
  const returned = mount(Screen)
  assert.equal(state.codeScreenCount, 1)
  returned.close(); assert.equal(state.codeScreenCount, 0)
})

test('Git tracking is available before coauthors and survives failed branch loading', async () => {
  let resolveCoauthors, rejectBranches
  const authors = new Promise(resolve => { resolveCoauthors = resolve })
  const branches = new Promise((_resolve, reject) => { rejectBranches = reject })
  const { useGitStore } = require('./client-test-loader.cjs').loader({
    '@core/api/events': { onServerEvent: () => () => {} },
    '../api': { gitApi: {
      repository: async () => ({ branch: 'feature' }), branches: () => branches,
      settings: async () => ({}), coauthors: () => authors,
    } },
  })('client/src/features/code/stores/git.ts')
  const git = useGitStore('tracking')
  const started = git.start('p')
  await Promise.resolve()
  assert.equal(git.repository?.branch, 'feature')

  rejectBranches(new Error('Could not list branches'))
  await started
  assert.equal(git.repository?.branch, 'feature')

  git.stop()
  resolveCoauthors([{ name: 'Author', email: 'a@example.com' }])
  await Promise.resolve()
  assert.equal(git.coauthors.length, 0)
})

test('named git stores keep their branches and lifecycle separate', async () => {
  const handlers = new Set()
  const { useGitStore } = require('./client-test-loader.cjs').loader({
    '@core/api/events': { onServerEvent: fn => { handlers.add(fn); return () => handlers.delete(fn) } },
    '../api': { gitApi: {
      repository: async (_p, w) => ({ branch: w }), branches: async (_p, w) => [{ name: w, remote: false }],
      settings: async () => ({}), coauthors: async () => [],
    } },
  })('client/src/features/code/stores/git.ts')
  const main = useGitStore(), side = useGitStore('side')
  await main.start('p', 'first'); await side.start('p', 'second')
  assert.equal(main.repository.branch, 'first')
  assert.equal(side.repository.branch, 'second')
  main.stop()
  assert.equal(handlers.size, 1)
  await side.refresh()
  assert.equal(side.branches[0].name, 'second')
  assert.equal(side.workspaceId, 'second')
  side.stop(); assert.equal(handlers.size, 0)
})


test('file tab actions use the clicked tab and preserve ordinary switching', async () => {
  const actions = []
  const component = require('./client-test-loader.cjs').loader({
    '../composables/useMentionDrag': { useMentionDrag: () => () => {} },
    '@shared/code-viewer': { fileIconName: () => '', iconSvg: () => '' },
    '@shared/composables/usePopover': { usePopover: () => ({ style: require('vue').ref({}) }) },
    '@core/platform': { platform: { setClipboardText: async path => { actions.push(['copy', path]) } } },
  })('client/src/features/code/components/CodeFileTabs.vue').default
  const files = reactive([{ path: 'src/a.ts', mode: 'file' }, { path: 'test/b.ts', mode: 'file' }])
  const state = reactive({ active: files[0].path })
  const screen = mount({ setup: () => () => h(component, {
    files, active: state.active, statuses: { 'src/a.ts': 'M' },
    onSelect: path => { state.active = path },
    onShowMode: (path, mode) => { files.find(file => file.path === path).mode = mode },
    onShowInTree: path => actions.push(['tree', path]),
    onClose: path => actions.push(['close', path]),
    onCloseOthers: path => actions.push(['others', path]),
    onCloseAll: () => actions.push(['all']),
  }) })
  const menu = () => document.querySelector('[role="menu"]')
  const action = label => [...menu().querySelectorAll('[role="menuitem"]')].find(item => item.textContent === label)
  const [first, second] = screen.root.querySelectorAll('[role="tab"]')
  const context = tab => tab.dispatchEvent(new window.Event('contextmenu', { bubbles: true, cancelable: true }))
  try {
    second.click(); await nextTick()
    assert.equal(state.active, 'test/b.ts')
    assert.equal(menu(), null)
    second.click(); await nextTick()
    assert.equal(action('Показать diff').disabled, true)
    action('Показать в дереве').click(); await nextTick()
    assert.equal(menu(), null)

    context(first); await nextTick()
    assert.equal(state.active, 'test/b.ts')
    action('Копировать относительный путь').click(); await nextTick()
    context(first); await nextTick()
    action('Закрыть остальные').click(); await nextTick()
    context(first); await nextTick()
    action('Закрыть вкладку').click(); await nextTick()
    assert.deepEqual(actions, [['tree', 'test/b.ts'], ['copy', 'src/a.ts'], ['others', 'src/a.ts'], ['close', 'src/a.ts']])

    first.click(); await nextTick()
    screen.root.querySelector('[aria-label="Действия с вкладкой a.ts"]').click(); await nextTick()
    action('Показать diff').click(); await nextTick()
    assert.equal(files[0].mode, 'diff')
    first.click(); await nextTick()
    action('Показать файл').click(); await nextTick()
    assert.equal(files[0].mode, 'file')
    first.click(); await nextTick()
    action('Закрыть все').click(); await nextTick()
    assert.deepEqual(actions.at(-1), ['all'])
  } finally { screen.close() }
})

test('overflowing file tabs support wheel, paging, active reveal and a full-path file menu', async () => {
  let observer
  class ResizeObserverMock {
    constructor(callback) { this.callback = callback; observer = this }
    observe() {}
    disconnect() { this.disconnected = true }
  }
  const comp = require('./client-test-loader.cjs').loader({
    '../composables/useMentionDrag': { useMentionDrag: () => () => {} },
    '@shared/code-viewer': { fileIconName: () => '', iconSvg: () => '' },
    '@shared/composables/usePopover': { usePopover: () => ({ style: require('vue').ref({}) }) },
  }, { ResizeObserver: ResizeObserverMock })('client/src/features/code/components/CodeFileTabs.vue').default
  const state = reactive({
    files: Array.from({ length: 12 }, (_, i) => ({ path: `folder-${i}/index.ts` })),
    active: 'folder-0/index.ts',
  })
  let closed = false
  const screen = mount({ setup: () => () => h(comp, {
    ...state, statuses: {}, onSelect: path => { state.active = path }, 'onClose-all': () => { closed = true },
  }) })
  try {
    const viewport = screen.root.querySelector('[data-file-tabs-viewport]')
    let width = 300
    Object.defineProperties(viewport, {
      clientWidth: { get: () => width }, scrollWidth: { get: () => state.files.length * 150 },
    })
    viewport.scrollLeft = 0
    viewport.getBoundingClientRect = () => ({ left: 0, right: width, width })
    for (const [index, tab] of [...viewport.querySelectorAll('[role="tab"]')].entries()) {
      tab.getBoundingClientRect = () => ({ left: index * 150 - viewport.scrollLeft, right: (index + 1) * 150 - viewport.scrollLeft, width: 150 })
    }
    viewport.scrollBy = options => {
      viewport.scrollLeft += options.left
      viewport.dispatchEvent(new window.Event('scroll'))
    }
    observer.callback(); await nextTick(); await nextTick()
    const nav = label => screen.root.querySelector(`[aria-label="Прокрутить вкладки ${label}"]`)
    assert.equal(nav('влево').disabled, true)
    assert.equal(nav('вправо').disabled, false)
    nav('вправо').click(); await nextTick()
    assert.equal(viewport.scrollLeft, 240)
    assert.equal(nav('влево').disabled, false)
    const wheel = (deltaY, ctrlKey = false, deltaX = 0) => {
      const event = new window.Event('wheel', { cancelable: true })
      Object.assign(event, { deltaY, deltaX, deltaMode: 0, ctrlKey })
      viewport.dispatchEvent(event)
      return event
    }
    assert.equal(wheel(100).defaultPrevented, true)
    assert.equal(viewport.scrollLeft, 340)
    assert.equal(wheel(100, true).defaultPrevented, false)
    assert.equal(wheel(0, false, 100).defaultPrevented, false)
    assert.equal(viewport.scrollLeft, 340)

    state.active = 'folder-11/index.ts'
    await settle()
    assert.equal(viewport.scrollLeft, 1500, 'selection reveals the last tab without scrolling the page')
    assert.equal(nav('вправо').disabled, true)
    width = 180
    observer.callback(); await nextTick()
    assert.equal(viewport.scrollLeft, 1620, 'resizing keeps the selected tab visible')

    screen.root.querySelector('[aria-label="Открытые файлы (12)"]').click(); await nextTick()
    const menu = document.querySelector('[role="menu"]')
    const choices = [...menu.querySelectorAll('[role="menuitem"]')]
    assert.match(choices[11].textContent, /✓ index.ts/)
    assert.match(choices[0].textContent, /folder-0\/index.ts/)
    assert.match(choices[11].textContent, /folder-11\/index.ts/)
    choices[0].click(); await settle()
    assert.equal(state.active, 'folder-0/index.ts')
    assert.equal(viewport.scrollLeft, 0)
    screen.root.querySelector('[aria-label="Открытые файлы (12)"]').click(); await nextTick()
    button(document.querySelector('[role="menu"]'), 'Закрыть все файлы').click()
    assert.equal(closed, true)
    width = 2000
    observer.callback(); await nextTick()
    assert.equal(nav('вправо'), null, 'paging controls disappear when files fit')
  } finally { screen.close() }
  assert.equal(observer.disconnected, true)
})

test('tree paths, file tabs and search hits produce references with their owning workspace', async () => {
  const load = require('./client-test-loader.cjs').loader
  const mentions = load()('client/src/features/agent-chat/utils/mention-drag.ts')
  const code = reactive({ projectId: 'p', workspaceId: 'work', files: ['src/a.ts'], matches: [{ path: 'src/a.ts', line: 12, text: 'match' }], cancelSearch() {}, clearSearch() {}, search() {} })
  const mocks = {
    '@features/agent-chat': mentions,
    '../stores/context': { useCodeContext: () => code },
    '@shared/code-viewer': { fileIconName: () => '', iconSvg: () => '', ...load()('client/src/shared/code-viewer/find.ts') },
  }
  const modules = load(mocks, { ResizeObserver: class { observe() {} disconnect() {} } })
  const drag = element => {
    assert.equal(element.getAttribute('draggable'), 'true')
    const values = new Map()
    const dataTransfer = { setData: (type, value) => values.set(type, value), getData: type => values.get(type) || '' }
    const event = new window.Event('dragstart', { bubbles: true }); event.dataTransfer = dataTransfer
    element.dispatchEvent(event)
    return mentions.readMentionDrag(dataTransfer)
  }
  const Tree = modules('client/src/shared/code-viewer/FileTree.vue').default
  const tree = mount(Tree, { trees: { '': [{ name: 'src', path: 'src', directory: true, changes: 0 }] }, draggable: true,
    onDragPath: (event, path, dir) => mentions.writeMentionDrag(event.dataTransfer, { projectId: 'p', workspaceId: 'work', path, dir }) })
  try { const payload = drag(tree.root.querySelector('[role=treeitem]')); assert.equal(payload.path, 'src'); assert.equal(payload.dir, true) }
  finally { tree.close() }
  const tabs = mount(modules('client/src/features/code/components/CodeFileTabs.vue').default, { files: [{ path: 'src/a.ts' }], active: 'src/a.ts', statuses: {} })
  try { const payload = drag(tabs.root.querySelector('[role=tab]')); assert.equal(payload.path, 'src/a.ts'); assert.equal(payload.workspaceId, 'work') }
  finally { tabs.close() }
  const search = mount(modules('client/src/features/code/components/SearchPanel.vue').default)
  try {
    const payload = drag(search.root.querySelector('.sp-line').closest('button'))
    assert.equal(payload.startLine, 12); assert.equal(payload.path, 'src/a.ts'); assert.equal(payload.workspaceId, 'work')
    const file = drag(search.root.querySelector('.sp-file-name').closest('button'))
    assert.equal(file.startLine, undefined); assert.equal(file.path, 'src/a.ts')
  } finally { search.close() }
})

test('search panel passes its query and options with a text hit, but not with a file-name hit', async () => {
  const load = require('./client-test-loader.cjs').loader
  const mentions = load()('client/src/features/agent-chat/utils/mention-drag.ts')
  const searches = []
  const code = reactive({
    projectId: 'p', workspaceId: undefined, files: ['src/Foo.ts'],
    matches: [{ path: 'src/Foo.ts', line: 12, text: 'const Foo = Foo()' }],
    searching: false, searchSummary: null, searchError: null,
    cancelSearch() {}, clearSearch() {}, search(options) { searches.push(options) },
  })
  const mocks = {
    '@features/agent-chat': mentions,
    '../stores/context': { useCodeContext: () => code },
    '@shared/code-viewer': { fileIconName: () => '', iconSvg: () => '', ...load()('client/src/shared/code-viewer/find.ts') },
  }
  const modules = load(mocks, { ResizeObserver: class { observe() {} disconnect() {} } })
  const opened = []
  const screen = mount(modules('client/src/features/code/components/SearchPanel.vue').default, { onOpen: (...args) => opened.push(args) })
  try {
    input(screen.root.querySelector('.sp-query'), 'Foo')
    button(screen.root, 'Aa').click()
    button(screen.root, 'ab').click()
    button(screen.root, '.*').click()
    await settle()
    const plain = value => JSON.parse(JSON.stringify(value))
    assert.deepEqual(plain(searches.at(-1)), { query: 'Foo', caseSensitive: true, wholeWord: true, regex: true })
    screen.root.querySelector('.sp-text').closest('button').click()
    assert.deepEqual(plain(opened.at(-1)), ['src/Foo.ts', 12, { query: 'Foo', caseSensitive: true, wholeWord: true, regex: true }])
    const pathHit = [...screen.root.querySelectorAll('button')].find(b => b.querySelector('.sp-file-name') && !b.querySelector('.sp-chevron'))
    assert.ok(pathHit, 'the matching file name is listed')
    pathHit.click()
    assert.deepEqual(opened.at(-1), ['src/Foo.ts'])
  } finally { screen.close() }
})

test('code view highlights a project-search query in file and diff rows and jumps to the clicked line', async () => {
  const load = require('./client-test-loader.cjs').loader
  const modules = load({
    '@shared/markdown': { MessageMarkdown: { render: () => null } },
  }, { ResizeObserver: class { observe() {} unobserve() {} disconnect() {} } })
  const CodeView = modules('client/src/shared/code-viewer/CodeView.vue').default
  const height = Object.getOwnPropertyDescriptor(window.HTMLElement.prototype, 'clientHeight')
  Object.defineProperty(window.HTMLElement.prototype, 'clientHeight', { configurable: true, get: () => 600 })
  Object.defineProperty(window.HTMLElement.prototype, 'offsetHeight', { configurable: true, get: () => 600 })
  const openView = (props) => {
    const root = document.createElement('div')
    document.body.appendChild(root)
    const view = require('vue').ref(null)
    const app = createApp({ render: () => h(CodeView, { ref: view, ...props }) })
    app.mount(root)
    return { root, view, close() { app.unmount(); root.remove() } }
  }
  const fileView = openView({
    file: reactive({ path: 'sample.ts', size: 40, kind: 'text', content: 'foo one\nsecond foo\nthird foo\n' }),
    mode: 'file',
  })
  const diffView = openView({
    file: reactive({ path: 'diff.ts', size: 80, kind: 'text', content: Array.from({ length: 10 }, (_, i) => (i + 1 === 1 || i + 1 === 5 || i + 1 === 9 ? 'foo ' : 'line ') + (i + 1)).join('\n') }),
    mode: 'diff',
    hunks: [
      { oldStart: 1, oldLines: 0, newStart: 1, newLines: 1, lines: [{ type: '+', text: 'foo 1' }] },
      { oldStart: 2, oldLines: 1, newStart: 9, newLines: 1, lines: [{ type: ' ', text: 'foo 9' }] },
    ],
  })
  try {
    await nextTick()
    await fileView.view.value.openFind({ query: 'foo' }, 2)
    await nextTick()
    assert.equal(fileView.root.querySelector('.cv-find-input').value, 'foo')
    assert.equal(fileView.root.querySelector('.cv-find-count').textContent.trim(), '2 из 3')
    assert.equal(fileView.root.querySelectorAll('mark.cv-hit').length, 3)
    assert.equal(fileView.root.querySelector('mark.cv-hit-current').closest('.cv-line').getAttribute('data-line'), '2')
    fileView.root.querySelector('button[title="Следующее (Enter)"]').click()
    await nextTick()
    assert.equal(fileView.root.querySelector('.cv-find-count').textContent.trim(), '3 из 3')
    assert.equal(fileView.root.querySelector('mark.cv-hit-current').closest('.cv-line').getAttribute('data-line'), '3')
    fileView.view.value.clearFind()
    await nextTick()
    assert.equal(fileView.root.querySelector('.cv-find'), null)
    assert.equal(fileView.root.querySelectorAll('mark.cv-hit').length, 0)

    await diffView.view.value.openFind({ query: 'foo' }, 5)
    await nextTick()
    assert.equal(diffView.root.querySelector('.cv-find-count').textContent.trim(), '2 из 3')
    assert.equal(diffView.root.querySelector('mark.cv-hit-current').closest('.cv-line').getAttribute('data-line'), '5',
      'the folded target line is expanded to show its hit')
    assert.equal(diffView.root.querySelectorAll('mark.cv-hit').length, 3)
  } finally {
    fileView.close()
    diffView.close()
    if (height) Object.defineProperty(window.HTMLElement.prototype, 'clientHeight', height)
    else delete window.HTMLElement.prototype.clientHeight
    delete window.HTMLElement.prototype.offsetHeight
  }
})

test('file tree renders only the rows in view and shares icons through one sprite', async () => {
  const load = require('./client-test-loader.cjs').loader
  const modules = load({}, { ResizeObserver: class { observe() {} disconnect() {} } })
  const entries = Array.from({ length: 2000 }, (_, i) => ({ name: 'f' + i + '.ts', path: 'f' + i + '.ts', directory: false, changes: 0 }))
  const tree = mount(modules('client/src/shared/code-viewer/FileTree.vue').default, { trees: { '': entries }, marks: { 'f1.ts': 2 } })
  try {
    const rows = tree.root.querySelectorAll('[role=treeitem]')
    assert.ok(rows.length > 0 && rows.length < 100, `rendered ${rows.length} of 2000 rows`)
    assert.ok(tree.root.querySelector('.tree-icon use'), 'rows reference the sprite')
    assert.equal(document.querySelectorAll('[id="cv-icon-file-type-typescript-official"]').length, 1)
  } finally { tree.close() }
})

test('file tree delays its loading label and skips it when entries arrive quickly', async () => {
  const load = require('./client-test-loader.cjs').loader
  const modules = load({}, { ResizeObserver: class { observe() {} disconnect() {} } })
  const Tree = modules('client/src/shared/code-viewer/FileTree.vue').default
  const state = reactive({ trees: {} })
  const loads = []
  const root = document.createElement('div')
  document.body.appendChild(root)
  const app = createApp({ render: () => h(Tree, { trees: state.trees, onLoad: path => loads.push(path) }) })
  app.mount(root)
  try {
    await nextTick()
    assert.deepEqual(loads, [''])
    assert.ok(!root.textContent.includes('Загрузка'), 'no loading flash before the delay')
    state.trees = { '': [{ name: 'src', path: 'src', directory: true, changes: 0 }] }
    await nextTick()
    await new Promise(resolve => setTimeout(resolve, 190))
    await nextTick()
    assert.ok(!root.textContent.includes('Загрузка'), 'a fast response never shows the loading label')

    root.querySelector('[role=treeitem]').click()
    await nextTick()
    assert.deepEqual(loads, ['', 'src'])
    assert.ok(!root.textContent.includes('Загрузка'), 'expanding a folder does not flash the loading label')
    await new Promise(resolve => setTimeout(resolve, 190))
    await nextTick()
    assert.match(root.textContent, /Загрузка/, 'a slow folder shows the loading label')
    state.trees = { ...state.trees, src: [{ name: 'a.ts', path: 'src/a.ts', directory: false, changes: 0 }] }
    await nextTick()
    assert.ok(!root.textContent.includes('Загрузка'))
    assert.match(root.textContent, /a\.ts/)
    state.trees = { '': [{ name: 'other', path: 'other', directory: true, changes: 0 }] }
    await nextTick()
    state.trees = { '': [{ name: 'src', path: 'src', directory: true, changes: 0 }], src: [{ name: 'a.ts', path: 'src/a.ts', directory: false, changes: 0 }] }
    await nextTick()
    assert.equal(root.querySelectorAll('[role=treeitem]').length, 1, 'a removed folder is not expanded again when it reappears')
  } finally {
    app.unmount()
    root.remove()
  }
})

test('side panel starts the git store lazily for remote comparison', async () => {
  const calls = []
  const state = reactive({ projectId: 'p', workspaceId: null, files: [], active: null, list: 'changes', base: 'head', baseRound: null })
  const code = reactive({
    projectId: 'p', workspaceId: undefined, trees: {}, selectedPath: null, includeIgnored: false, repository: null,
    shownChanges: [], shownStats: {}, base: 'head', remoteRef: '', baseRound: null, effectiveBase: 'head', changes: [], file: null, error: null,
    loadTree: async () => {}, setIncludeIgnored: async () => {}, stop: () => {}, start: async () => { calls.push('code.start') },
    selectFile: async () => {}, setBase: async () => {},
  })
  const git = reactive({ branches: [], stop: () => calls.push('git.stop'), start: async () => { calls.push('git.start') } })
  const panels = { place: () => state, open() {}, close() {}, closeAll() {}, closeOthers() {} }
  const stub = { render: () => null }
  const load = require('./client-test-loader.cjs').loader({
    '@features/agent-chat': { mentionText: () => '' },
    '../composables/useMentionDrag': { useMentionDrag: () => () => {} },
    '@shared/ui/AppButton.vue': { default: stub }, '@shared/ui/AppTabs.vue': { default: stub },
    '@shared/code-viewer': { FileTree: stub },
    '@core/stores/app': { useAppStore: () => ({ toast() {} }) },
    '../stores/links': { useCodeLinkStore: () => ({ peek: () => null, take: () => null }) },
    '../stores/code': { useCodeStore: () => code }, '../stores/git': { useGitStore: () => git },
    '../stores/context': { provideCodeStores: () => {} },
    '../stores/side-panel': { sidePlaceKey: (projectId, workspaceId) => projectId + ':' + (workspaceId ?? ''), useSidePanelStore: () => panels },
    './BaseSwitcher.vue': { default: stub }, './ChangesList.vue': { default: stub }, './CodeFileTabs.vue': { default: stub },
    './FileViewer.vue': { default: stub }, './SearchPanel.vue': { default: stub },
  }, { ResizeObserver: class { observe() {} disconnect() {} }, localStorage: { getItem: () => null, setItem() {} } })
  const comp = load('client/src/features/code/components/CodeSidePanel.vue').default
  const screen = mount(comp, { place: { projectId: 'p', workspaceId: null, label: 'p' } })
  try {
    await new Promise(resolve => setTimeout(resolve, 20))
    await nextTick()
    assert.ok(calls.includes('code.start'))
    assert.ok(!calls.includes('git.start'), 'opening the side panel does not start the full git store')
    code.base = 'remote'
    await nextTick()
    await new Promise(resolve => setTimeout(resolve, 20))
    assert.ok(calls.includes('git.start'), 'remote comparison loads git branches lazily')
  } finally {
    screen.close()
  }
})

test('finish store keeps close-work notification errors for the active run only', async () => {
  const { createPinia, setActivePinia } = require('pinia')
  const load = require('./client-test-loader.cjs').loader
  const listeners = new Set()
  const modules = load({
    '@core/api/events': {
      onServerEvent(fn) {
        listeners.add(fn)
        return () => listeners.delete(fn)
      },
    },
    '../api': {
      finishApi: {
        get: async () => null,
        active: async () => null,
      },
    },
  })
  setActivePinia(createPinia())
  const { useFinishStore } = modules('client/src/features/finish/stores/finish.ts')
  const store = useFinishStore()
  await store.load('p1', undefined, 'w1')
  const emit = event => { for (const fn of listeners) fn(event) }
  emit({ type: 'finish:changed', projectId: 'p1', run: { id: 'r1', workspace_id: 'w1', status: 'complete', stage: 'done' } })
  assert.equal(store.run?.id, 'r1')
  // Unrelated run error must not leak into this workspace.
  emit({ type: 'finish:notification', projectId: 'p1', runId: 'other', title: 'Ошибка закрытия работы', message: 'other error' })
  assert.equal(store.error, '')
  // Close failure for this run stays visible in the finish panel.
  emit({ type: 'finish:notification', projectId: 'p1', runId: 'r1', title: 'Ошибка закрытия работы', message: 'Завершение выполнено, но закрыть работу не удалось: EBUSY' })
  assert.match(store.error, /EBUSY/)
})

test('conflict panel picks the resolving agent with context, switches mode and uses cards with К коду and actions', async () => {
  const resolved = [], loaded = [], modes = [], actions = [], opened = []
  const operation = { kind: 'merge', id: 'op', branch: 'main', commit: { sha: '1234567890', subject: 'Feature', name: 'feature' }, onto: null, step: null }
  const file = {
    path: 'src/deeply/nested/conflicted-file-with-a-very-long-name.ts', code: 'UU', conflicted: true, note: null, messages: [],
  }
  const files = [file]
  const state = reactive({ operation, files, session: null, mode: 'check', error: '', busy: false, history: [], result: null, defaults: { mode: 'check', auto_start: false } })
  const store = reactive({
    projectId: 'project', busy: false, error: '', mode: 'check', working: false, state,
    get session() { return state.session },
    operation, files, history: [], result: null, conflicted: files, questions: [], resolvedUnaccepted: [], unresolvedByUser: [],
    unnoted: files, needsAgent: true, canContinue: false,
    async resolve(input) {
      resolved.push(input)
      store.needsAgent = false; store.working = true
      file.note = { outcome: 'resolved', text: 'Обе ветки объединены', answer: '', answer_sent: false }
      file.messages = [{ id: 'm1', author: 'agent', kind: 'resolved', text: 'Обе ветки объединены', created_at: '' }]
      store.unnoted = []; store.resolvedUnaccepted = [file]
      state.session = { id: 'session-1', status: 'thinking', reason: '' }
    },
    async setMode(next) { modes.push(next); store.mode = next },
    async fileAction(path, action, note) { actions.push({ path, action, note }) },
    async stopAgent() {}, async acceptAll() {}, async continueOperation() {}, async abortOperation() {},
    async retry() {}, async dismissResult() {}, async refresh() {},
  })
  const chats = reactive({
    sessions: [], snapshots: {}, connect() {},
    async load(id) {
      loaded.push(id)
      const session = { id, project_id: 'project', task_id: null, agent_id: 'chosen', model: 'chosen-model', title: 'Конфликты', status: 'thinking', reason: '', policy: 'allow-edits', role: 'conflict-resolver', metadata: {} }
      chats.sessions.push(session)
      chats.snapshots[id] = { session, events: [], queue: [], streaming: null, permissions: [] }
    },
  })
  let bar
  const ReviewAgentBar = {
    props: ['label', 'purpose', 'projectId', 'fallbackAgentId', 'showPolicy', 'disabled'], emits: ['change'],
    setup(props, { emit }) {
      bar = props
      emit('change', { agent_id: 'chosen', model: 'chosen-model', mode: '', config: { effort: 'high' }, effort: 'high', policy: 'allow-edits' })
      return () => h('div', { class: 'pick-bar' }, props.label)
    },
  }
  const ReviewAgentControls = {
    props: ['session', 'agentName', 'skill', 'status', 'running', 'stopping', 'journal', 'journalBackLabel', 'journalBackTitle'], emits: ['update:journal', 'stop'],
    setup(props, { emit }) {
      return () => h('div', { class: 'agent-controls' }, [
        h('span', props.agentName + ' · ' + props.journalBackLabel),
        h('button', { onClick: () => emit('update:journal', props.journal === props.session.id ? '' : props.session.id) }, props.journal === props.session.id ? '← ' + props.journalBackLabel : 'Журнал'),
      ])
    },
  }
  const ChatView = { props: ['sessionId'], setup(props) { return () => h('div', { class: 'journal-view' }, 'Log ' + props.sessionId) } }
  const AppSegmented = {
    props: ['modelValue', 'options', 'label'], emits: ['update:modelValue'],
    setup(props, { emit }) {
      return () => h('div', { class: 'seg' }, props.options.map(option => h('button', {
        type: 'button', class: { active: props.modelValue === option.value }, 'data-mode': option.value,
        onClick: () => emit('update:modelValue', option.value),
      }, option.label)))
    },
  }
  const ConflictPanel = component('client/src/features/code/components/ConflictPanel.vue', {
    '../stores/conflicts': { useConflictsStore: () => store },
    '@shared/ui/AppSegmented.vue': { default: AppSegmented },
    '@shared/markdown': { MessageMarkdown: { props: ['text'], setup: props => () => h('div', props.text) } },
    '@core/stores/app': { useAppStore: () => ({ confirm: async () => true }) },
    '@features/agent-chat': { ReviewAgentBar, ReviewAgentControls, ChatView, useChatStore: () => chats, statusLabel: status => status },
    '@features/agents': { useAgentsStore: () => ({ agents: [{ id: 'chosen', name: 'Chosen Agent' }], load: async () => {} }) },
  })
  const screen = mount(ConflictPanel, { projectId: 'project', defaultAgentId: 'fallback-agent', onOpen: path => opened.push(path) })
  try {
    await settle()
    assert.equal(bar.purpose, 'conflict')
    assert.equal(bar.label, 'Агент для конфликтов')
    assert.equal(bar.showPolicy, false)
    assert.equal(bar.projectId, 'project')
    assert.match(screen.root.textContent, /conflicted-file-with-a-very-long-name/)
    assert.ok(button(screen.root, 'К коду'), 'the card action is «К коду» like a review card')
    // Mode toggle on the panel uses the resolution mode.
    screen.root.querySelector('[data-mode="auto"]').click(); await settle()
    assert.deepEqual(modes, ['auto'])
    assert.deepEqual(store.mode, 'auto')
    // Context and agent launch options are sent to the server.
    const area = screen.root.querySelector('.cp-send textarea')
    input(area, 'Не ломать публичный API')
    screen.root.querySelector('.cp-send').dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }))
    await settle()
    assert.equal(resolved.length, 1)
    assert.equal(resolved[0].agent_id, 'chosen')
    assert.equal(resolved[0].model, 'chosen-model')
    assert.equal(resolved[0].effort, 'high')
    assert.equal(resolved[0].mode, '')
    assert.equal(resolved[0].note, 'Не ломать публичный API')
    assert.equal(resolved[0].resolution_mode, 'auto')
    assert.deepEqual({ ...resolved[0].config }, { effort: 'high' })
    assert.ok(loaded.includes('session-1'))
    assert.match(screen.root.querySelector('.agent-controls').textContent, /Chosen Agent/)
    // Card actions dispatch to the conflict store and opening goes to the Код viewer.
    button(screen.root, 'К коду').click(); await settle()
    assert.deepEqual(opened, [file.path])
    button(screen.root, 'Принять').click(); await settle()
    assert.deepEqual(actions, [{ path: file.path, action: 'accept', note: undefined }])

    button(screen.root, 'Журнал').click(); await settle()
    assert.equal(screen.root.querySelector('.journal-view').textContent, 'Log session-1')
    assert.ok(button(screen.root, '← Конфликты'))
    button(screen.root, '← Конфликты').click(); await settle()
    assert.equal(screen.root.querySelector('.journal-view'), null)
  } finally { screen.close() }
})

test('conflict card shows agent failure and can ask again, accept a side or manually accept', async () => {
  const events = []
  const ConflictCard = component('client/src/features/code/components/ConflictCard.vue', {
    '@shared/markdown': { MessageMarkdown: { props: ['text'], setup: props => () => h('div', props.text) } },
  })
  const file = reactive({
    path: 'src/auth/session.ts', code: 'UU', conflicted: true,
    note: { outcome: 'failed', text: 'Не смог безопасно объединить', answer: '', answer_sent: false },
    messages: [{ id: 'm1', author: 'agent', kind: 'failed', text: 'Не смог безопасно объединить', created_at: '' }],
  })
  const screen = mount(ConflictCard, {
    file, answerDraft: '', busy: false, working: false, sessionStarted: true, mode: 'check',
    onGoto: () => events.push(['goto']), onAccept: () => events.push(['accept']), onManual: () => events.push(['manual']),
    onSide: side => events.push(['side', side]), onRedo: note => events.push(['redo', note]), onDiscuss: note => events.push(['discuss', note]),
  })
  try {
    await nextTick()
    assert.match(screen.root.querySelector('.it-status').textContent, /Агент не смог решить/)
    assert.ok(button(screen.root, 'К коду'))
    assert.ok(button(screen.root, 'Попросить ещё раз'))
    assert.ok(button(screen.root, 'Я исправлю сам — принять'))
    button(screen.root, 'Я исправлю сам — принять').click(); await settle()
    assert.deepEqual(events.pop(), ['manual'])
    button(screen.root, 'Попросить ещё раз').click(); await settle()
    input(screen.root.querySelector('.it-reply textarea'), 'Попробуй иначе')
    await nextTick()
    const retry = [...screen.root.querySelectorAll('button')].filter(b => b.textContent.trim() === 'Попросить ещё раз').at(-1)
    retry.click(); await settle()
    assert.deepEqual(events.pop(), ['redo', 'Попробуй иначе'])

    file.note = { outcome: 'recommend', text: 'Возьмите версию', answer: '', answer_sent: false }
    file.messages = [{ id: 'm2', author: 'agent', kind: 'recommend', text: 'Возьмите версию', created_at: '' }]
    await nextTick()
    assert.match(screen.root.querySelector('.it-status').textContent, /Нужно ваше решение/)
    button(screen.root, 'Взять нашу').click(); await settle()
    assert.deepEqual(events.pop(), ['side', 'ours'])
    button(screen.root, 'Взять их').click(); await settle()
    assert.deepEqual(events.pop(), ['side', 'theirs'])
    button(screen.root, 'К коду').click(); await settle()
    assert.deepEqual(events.pop(), ['goto'])

    file.conflicted = false
    file.note = { outcome: 'resolved', text: 'Возьмите версию', answer: '', answer_sent: false }
    file.messages.push({ id: 'm3', author: 'developer', kind: 'decision', text: 'Взята наша версия', created_at: '' })
    await nextTick()
    assert.match(screen.root.querySelector('.it-status').textContent, /Взята наша версия/)
    assert.equal([...screen.root.querySelectorAll('.it-actions button')].some(b => b.textContent.trim() === 'Принять'), false)
  } finally { screen.close() }
})

test('agent integration modal uses standard branch and agent selects, sends context and mode', async () => {
  const calls = [], resolved = [], closed = []
  const git = reactive({
    projectId: 'project', workspaceId: undefined, repository: { branch: 'main' },
    branches: [{ name: 'main', ref: 'refs/heads/main', remote: false }, { name: 'feature/auth', ref: 'refs/heads/feature/auth', remote: false }, { name: 'origin/main', ref: 'refs/remotes/origin/main', remote: true }],
    settings: { base_branch: 'main', conflict_mode: 'check' }, baseRef: 'origin/main',
    async run(action, input) { calls.push({ action, input }); return { operationId: 'op', output: '', conflict: true } },
  })
  const conflicts = reactive({ error: '', launching: null, setLaunchingAgent(value) { conflicts.launching = value }, async resolve(input) { resolved.push(input) } })
  let branchSelect, agentBar
  const AppModal = { props: ['modelValue', 'title', 'size'], setup(props, { slots }) { return () => h('div', { class: 'modal-stub' }, [h('h2', props.title), slots.default?.(), h('div', { class: 'modal-actions-stub' }, slots.actions?.())]) } }
  const AppButton = { props: ['disabled', 'variant', 'size', 'block', 'start'], emits: ['click'], setup(props, { slots, emit }) { return () => h('button', { disabled: props.disabled, onClick: () => emit('click') }, slots.default?.()) } }
  const AppSegmented = { props: ['modelValue', 'options', 'label'], emits: ['update:modelValue'], setup(props, { emit }) { return () => h('div', { class: 'seg' }, props.options.map(option => h('button', { 'data-value': option.value, class: { active: props.modelValue === option.value }, onClick: () => emit('update:modelValue', option.value) }, option.label))) } }
  const BranchSelect = { props: ['modelValue', 'options', 'small', 'allowCustom', 'block', 'placeholder', 'label', 'emptyLabel'], emits: ['update:modelValue'], setup(props) { branchSelect = props; return () => h('div', { class: 'branch-select' }, props.modelValue) } }
  const AppTextarea = { props: ['modelValue'], emits: ['update:modelValue'], setup(props, { emit }) { return () => h('textarea', { value: props.modelValue, onInput: event => emit('update:modelValue', event.target.value) }) } }
  const AppErrorNotice = { props: ['message'], setup(props) { return () => props.message ? h('div', { role: 'alert' }, props.message) : null } }
  const ReviewAgentBar = { props: { expanded: Boolean, label: String, purpose: String, projectId: String, showPolicy: Boolean, disabled: Boolean }, emits: ['change'], setup(props, { emit }) { agentBar = props; emit('change', { agent_id: 'chosen', model: 'chosen-model', mode: '', config: { effort: 'high' }, effort: 'high', policy: 'allow-edits' }); return () => h('div', { class: 'agent-bar' }, props.label) } }
  const IntegrationModal = component('client/src/features/code/components/IntegrationModal.vue', {
    '@shared/ui/AppModal.vue': { default: AppModal }, '@shared/ui/AppButton.vue': { default: AppButton },
    '@shared/ui/AppSegmented.vue': { default: AppSegmented }, '@shared/ui/BranchSelect.vue': { default: BranchSelect },
    '@shared/ui/AppTextarea.vue': { default: AppTextarea }, '@shared/ui/AppErrorNotice.vue': { default: AppErrorNotice },
    '@features/agent-chat': { ReviewAgentBar }, '@core/stores/app': { useAppStore: () => ({ toast() {} }) },
    '../stores/git': { useGitStore: () => git }, '../stores/conflicts': { useConflictsStore: () => conflicts },
  })
  const screen = mount(IntegrationModal, { projectId: 'project', initialKind: 'merge', withAgent: true, onClose: () => closed.push(true) })
  try {
    await settle()
    assert.equal(agentBar.expanded, true)
    assert.equal(agentBar.label, 'Агент')
    assert.equal(agentBar.purpose, 'conflict')
    assert.equal(branchSelect.allowCustom, false)
    assert.deepEqual(branchSelect.options.map(option => option.value), ['feature/auth', 'origin/main'])
    assert.equal(branchSelect.modelValue, 'feature/auth')
    const area = screen.root.querySelector('textarea')
    input(area, 'Сохранить публичный API')
    screen.root.querySelector('[data-value="auto"]').click(); await settle()
    button(screen.root, 'Запустить merge с агентом').click()
    assert.deepEqual(closed, [true], 'the setup window closes as soon as the operation starts')
    await settle()
    assert.equal(calls.length, 1)
    assert.equal(calls[0].action, 'merge')
    assert.equal(calls[0].input.branch, 'feature/auth')
    assert.equal(calls[0].input.start_agent, false)
    assert.equal(resolved.length, 1)
    assert.equal(resolved[0].agent_id, 'chosen')
    assert.equal(resolved[0].note, 'Сохранить публичный API')
    assert.equal(resolved[0].resolution_mode, 'auto')
    assert.deepEqual(closed, [true])
  } finally { screen.close() }
})
