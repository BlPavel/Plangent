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
window.HTMLElement.prototype.scrollIntoView = function () {}

const { createApp, h, nextTick } = require('vue')
const { loader } = require('./client-test-loader.cjs')
const plain = value => JSON.parse(JSON.stringify(value))
const clone = value => JSON.parse(JSON.stringify(value))
const flush = async (rounds = 4) => {
  for (let i = 0; i < rounds; i++) {
    await new Promise(resolve => setTimeout(resolve, 0))
    await nextTick()
  }
}

const projectList = [
  { id: 'p1', name: 'Контракты', key: 'contracts', kind: 'project', group_id: 'g1' },
  { id: 'p2', name: 'Клиент', key: 'client', kind: 'project', group_id: 'g1' },
]
const groupProject = { id: 'g1', name: 'Группа', kind: 'group' }
const plainProject = { id: 'p1', name: 'Контракты', kind: 'project', group_id: 'g1', key: 'contracts' }

const makeLink = (overrides = {}) => ({
  id: 'link-1',
  group_id: 'g1',
  upstream_project_id: 'p1',
  target_project_id: 'p2',
  position: 0,
  copy_files: [],
  after_complete: '',
  before_start: '',
  before_finish: '',
  created_at: '2026-12-22T00:00:00.000Z',
  updated_at: '2026-12-22T00:00:00.000Z',
  ...overrides,
})

function setup(initial = {}) {
  const calls = []
  let entries = clone(initial.links ?? [])
  let nextId = 1
  const projectsStore = {
    members: groupId => groupId === 'g1' ? projectList : [],
    byId: id => projectList.find(project => project.id === id) ?? null,
  }
  const repoLinksEndpoints = {
    list: async input => {
      calls.push({ method: 'list', input: plain(input) })
      return clone(entries)
    },
    create: async input => {
      calls.push({ method: 'create', input: plain(input) })
      const link = makeLink({
        id: 'link-' + nextId++,
        group_id: input.params.groupId,
        ...clone(input.body),
      })
      entries.push(link)
      return clone(link)
    },
    update: async input => {
      calls.push({ method: 'update', input: plain(input) })
      const current = entries.find(link => link.id === input.params.linkId)
      assert.ok(current, 'link to update')
      const link = { ...current, ...clone(input.body) }
      entries = entries.map(item => item.id === link.id ? link : item)
      return clone(link)
    },
    remove: async input => {
      calls.push({ method: 'remove', input: plain(input) })
      entries = entries.filter(link => link.id !== input.params.linkId)
      return undefined
    },
  }
  const mocks = {
    '../api': { repoLinksEndpoints },
    '../stores/projects': { useProjectsStore: () => projectsStore },
  }
  const load = loader(mocks)
  const Component = load('client/src/features/projects/components/GroupRepoLinksSettings.vue').default
  return { calls, entries: () => entries, repoLinksEndpoints, projectsStore, load, Component }
}

function mount(Component, props) {
  const root = document.createElement('div')
  document.body.appendChild(root)
  const app = createApp({ render: () => h(Component, props) })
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
async function choose(selectLabel, optionText) {
  const trigger = document.querySelector(`button[aria-label="${selectLabel}"]`)
  assert.ok(trigger, 'select: ' + selectLabel)
  await click(trigger)
  const option = [...document.querySelectorAll('[role="option"]')].find(item => item.textContent.trim() === optionText)
  assert.ok(option, 'option: ' + optionText)
  await click(option)
}

test('group repo links load, save a copy_files rule with cleanup and delete through the API', async () => {
  const ctx = setup()
  const view = mount(ctx.Component, { project: groupProject })
  try {
    await flush()
    assert.deepEqual(ctx.calls[0], { method: 'list', input: { params: { groupId: 'g1' } } })
    assert.match(view.root.textContent, /Связок пока нет/)

    await clickButton('+ Добавить связку')
    assert.match(document.body.textContent, /Новая связка/)
    await choose('Upstream-репозиторий', 'Контракты')
    await choose('Target-репозиторий', 'Клиент')

    await clickButton('+ Правило', document.body)
    const row = document.body.querySelector('[data-rule-row]')
    assert.ok(row, 'copy_files rule row')
    await type(fieldControl(row, 'Откуда (from)'), 'packages/contracts/*.d.ts')
    await type(fieldControl(row, 'Куда (to)'), 'src/contracts/')
    const cleanup = row.querySelector('input[type="checkbox"]')
    assert.ok(cleanup, 'cleanup checkbox')
    cleanup.checked = true
    cleanup.dispatchEvent(new window.Event('change', { bubbles: true }))
    await flush()

    await type(fieldControl(document.body, 'after_complete'), 'npm run build:contracts')
    await type(fieldControl(document.body, 'before_start'), 'npm install')
    await type(fieldControl(document.body, 'before_finish'), 'npm run clean')

    await clickButton('Сохранить', document.body)
    const created = ctx.calls.find(call => call.method === 'create')
    assert.ok(created, 'create request')
    assert.deepEqual(created.input.params, { groupId: 'g1' })
    assert.deepEqual(created.input.body, {
      upstream_project_id: 'p1',
      target_project_id: 'p2',
      copy_files: [{ from: 'packages/contracts/*.d.ts', to: 'src/contracts/', cleanup: true }],
      after_complete: 'npm run build:contracts',
      before_start: 'npm install',
      before_finish: 'npm run clean',
    })
    const linkCard = view.root.querySelector('[data-link-id="link-1"]')
    assert.ok(linkCard, 'created link card')
    assert.match(linkCard.textContent, /Контракты → Клиент/)
    assert.match(linkCard.textContent, /1 правило/)
    assert.match(linkCard.textContent, /Хуки: after_complete, before_start, before_finish/)

    await clickButton('Удалить', linkCard)
    const removed = ctx.calls.find(call => call.method === 'remove')
    assert.ok(removed, 'delete request')
    assert.deepEqual(removed.input.params, { groupId: 'g1', linkId: 'link-1' })
    assert.equal(view.root.querySelector('[data-link-id="link-1"]'), null)
    assert.match(view.root.textContent, /Связок пока нет/)
  } finally {
    view.unmount()
    document.body.innerHTML = ''
  }
})

test('group repo links edit an existing link and persist copy_files and hooks', async () => {
  const ctx = setup({ links: [makeLink({ copy_files: [{ from: 'old/*.json', to: 'config/' }] })] })
  const view = mount(ctx.Component, { project: groupProject })
  try {
    await flush()
    assert.match(view.root.textContent, /Контракты → Клиент/)

    await clickButton('Изменить', view.root)
    assert.match(document.body.textContent, /Изменить связку/)
    assert.equal(fieldControl(document.body, 'Откуда (from)').value, 'old/*.json')
    assert.equal(fieldControl(document.body, 'Куда (to)').value, 'config/')

    await clickButton('+ Правило', document.body)
    const rows = [...document.body.querySelectorAll('[data-rule-row]')]
    assert.equal(rows.length, 2)
    const second = rows[1]
    await type(fieldControl(second, 'Откуда (from)'), 'types/*.ts')
    await type(fieldControl(second, 'Куда (to)'), 'src/types/')
    const cleanup = second.querySelector('input[type="checkbox"]')
    cleanup.checked = true
    cleanup.dispatchEvent(new window.Event('change', { bubbles: true }))
    await flush()
    await type(fieldControl(document.body, 'before_finish'), 'npm run check')

    await clickButton('Сохранить', document.body)
    const updated = ctx.calls.find(call => call.method === 'update')
    assert.ok(updated, 'update request')
    assert.deepEqual(updated.input.params, { groupId: 'g1', linkId: 'link-1' })
    assert.deepEqual(updated.input.body.copy_files, [
      { from: 'old/*.json', to: 'config/' },
      { from: 'types/*.ts', to: 'src/types/', cleanup: true },
    ])
    assert.equal(updated.input.body.before_finish, 'npm run check')
    assert.match(view.root.textContent, /2 правила/)
    assert.match(view.root.textContent, /Хуки: before_finish/)
  } finally {
    view.unmount()
    document.body.innerHTML = ''
  }
})

function stub(name) {
  return { name: 'Stub' + name, render: () => h('div', { 'data-stub': name }) }
}

function setupSettings(initial = {}) {
  const base = setup(initial)
  const load = loader({
    '../api': { repoLinksEndpoints: base.repoLinksEndpoints },
    '../stores/projects': { useProjectsStore: () => base.projectsStore },
    '@features/library': {
      CodeFixerInstructionEditor: stub('fixer'),
      CommitSettings: stub('commits'),
      InstructionGuideEditor: stub('guide'),
      LibrarianPanel: stub('librarian'),
      PlanTemplateEditor: stub('template'),
      SkillsManager: stub('skills'),
      libraryAgentKey: Symbol('library-agent'),
      pageTitledKey: Symbol('page-titled'),
    },
    '@features/settings': {
      RestrictionsAgentPanel: stub('restrictions-agent'),
      RestrictionsManager: stub('restrictions'),
    },
    './ProjectGeneralSettings.vue': stub('general'),
    './ProjectGitPanel.vue': stub('git'),
  })
  const settings = load('client/src/features/projects/components/ProjectSettings.vue').default
  return { ...base, settings }
}

test('group repository links section is shown only for a group project', async () => {
  const ctx = setupSettings({ links: [makeLink()] })

  const plainView = mount(ctx.settings, { project: plainProject, requested: { page: 'repo-links', at: 1 } })
  try {
    await flush()
    assert.doesNotMatch(plainView.root.textContent, /Связки репозиториев/)
    assert.equal(plainView.root.querySelector('[data-link-id]'), null)
    assert.equal(ctx.calls.filter(call => call.method === 'list').length, 0, 'no repo-links request for a regular project')
  } finally {
    plainView.unmount()
    document.body.innerHTML = ''
  }

  const groupView = mount(ctx.settings, { project: groupProject, requested: { page: 'repo-links', at: 2 } })
  try {
    await flush()
    assert.match(groupView.root.textContent, /Связки репозиториев/)
    assert.ok(ctx.calls.some(call => call.method === 'list' && call.input.params.groupId === 'g1'))
    assert.match(groupView.root.textContent, /Контракты → Клиент/)
  } finally {
    groupView.unmount()
    document.body.innerHTML = ''
  }
})
