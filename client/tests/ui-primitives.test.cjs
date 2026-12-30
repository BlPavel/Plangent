const test = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const Module = require('node:module')
const { window } = require('linkedom').parseHTML('<html><body></body></html>')
for (const key of ['window', 'document', 'HTMLElement', 'HTMLInputElement', 'SVGElement', 'Element', 'Node']) global[key] = window[key]
Object.defineProperty(window.HTMLElement.prototype, Symbol.toStringTag, { value: 'HTMLElement' })
window.HTMLElement.prototype.getBoundingClientRect = () => ({ top: 20, bottom: 54, left: 20, right: 220, width: 200, height: 34 })
window.innerWidth = 640; window.innerHeight = 480
Object.defineProperty(window.HTMLElement.prototype, 'offsetWidth', { get: () => 200 })
Object.defineProperty(window.HTMLElement.prototype, 'scrollHeight', { get: () => 180 })
window.HTMLElement.prototype.focus = function () { document.testActive = this }
Object.defineProperty(document, 'activeElement', { get: () => document.testActive })
global.requestAnimationFrame = fn => setTimeout(fn, 0)
global.cancelAnimationFrame = clearTimeout
const { createApp, h, reactive, nextTick } = require('vue')
const { build } = require('esbuild')
const { parse, compileScript, compileTemplate } = require('@vue/compiler-sfc')
const compiled = (async () => {
  const result = await build({
    stdin: { contents: `
      export { default as AppButton } from './client/src/shared/ui/AppButton.vue'
      export { default as AppSelect } from './client/src/shared/ui/AppSelect.vue'
      export { default as AppPopover } from './client/src/shared/ui/AppPopover.vue'
      export { default as AppCombobox } from './client/src/shared/ui/AppCombobox.vue'
      export { default as AppTabs } from './client/src/shared/ui/AppTabs.vue'
      export { default as AppCheckbox } from './client/src/shared/ui/AppCheckbox.vue'
      export { default as AppProposalCard } from './client/src/shared/ui/AppProposalCard.vue'
      export { default as FormField } from './client/src/shared/ui/FormField.vue'
      export { diffTextHunks, diffLines } from './client/src/shared/code-viewer/text-diff'
      export { endpoint } from './client/src/core/api/endpoint'
      export { subscribeCodeProject } from './client/src/features/code/events'
      export { onServerEvent } from './client/src/core/api/events'
    `, resolveDir: process.cwd(), loader: 'ts' },
    bundle: true, write: false, platform: 'node', format: 'cjs', external: ['vue'],
    alias: { '@shared': path.resolve('client/src/shared'), '@core': path.resolve('client/src/core') },
    plugins: [{ name: 'vue', setup(build) { build.onLoad({ filter: /\.vue$/ }, args => {
      const { descriptor } = parse(fs.readFileSync(args.path, 'utf8'), { filename: args.path })
      const contents = descriptor.script || descriptor.scriptSetup
        ? compileScript(descriptor, { id: args.path, inlineTemplate: true }).content
        : compileTemplate({ source: descriptor.template.content, filename: args.path, id: args.path }).code + '\nexport default { render }'
      return { contents, loader: 'ts', resolveDir: path.dirname(args.path) }
    }) } }],
  })
  const mod = new Module(path.resolve('scripts/.ui-primitives.cjs'), module)
  mod.filename = mod.id; mod.paths = module.paths
  mod._compile(result.outputFiles[0].text, mod.filename)
  return mod.exports
})()
function mount(Component, initial, listeners = {}, slots) {
  const host = document.createElement('div'); document.body.append(host)
  const props = reactive(initial)
  const app = createApp({ render: () => h(Component, { ...props, ...listeners }, slots) })
  app.mount(host)
  return { host, props, dispose() { app.unmount(); host.remove() } }
}
async function settle() { await nextTick(); await nextTick() }
function key(target, value) { const event = new window.Event('keydown', { bubbles: true, cancelable: true }); Object.defineProperty(event, 'key', { value }); target.dispatchEvent(event) }

test('disabled links cannot navigate or invoke actions; enabled links retain href', async () => {
  const { AppButton } = await compiled
  let count = 0
  const view = mount(AppButton, { as: 'a', href: '/target', disabled: true }, { onClick: () => count++ })
  try {
    const anchor = view.host.querySelector('a')
    assert.equal(anchor.getAttribute('href'), null)
    anchor.click(); assert.equal(count, 0)
    view.props.disabled = false; await settle()
    assert.equal(anchor.getAttribute('href'), '/target')
    anchor.click(); assert.equal(count, 1)
  } finally { view.dispose() }
})
test('select teleports options, respects disabled choices and closes after a pick', async () => {
  const { AppSelect } = await compiled
  const picked = []
  const view = mount(AppSelect, { modelValue: 'a', popupMinWidth: 210, popupMaxWidth: 220, options: [{ value: 'a', label: 'A' }, { value: 'b', label: 'B', disabled: true }, { value: 'c', label: 'C' }] }, { 'onUpdate:modelValue': value => picked.push(value) })
  try {
    view.host.querySelector('button').click(); await settle()
    const list = document.querySelector('[role="listbox"]')
    assert.ok(list); assert.equal(view.host.contains(list), false)
    assert.equal(list.style.width, '210px')
    assert.equal(list.querySelectorAll('button > svg[aria-hidden="true"]').length, 3)
    assert.equal(list.querySelectorAll('button')[1].disabled, true)
    list.querySelectorAll('button')[2].click(); await settle()
    assert.deepEqual(picked, ['c']); assert.equal(document.querySelector('[role="listbox"]'), null)
  } finally { view.dispose() }
})
test('a select label toggles once and unrelated labels still dismiss the list', async () => {
  const { FormField } = await compiled
  const view = mount(FormField, { type: 'select', modelValue: 'a', label: 'Choice', options: [{ value: 'a', label: 'A' }] })
  const other = document.createElement('label'); document.body.append(other)
  try {
    const button = view.host.querySelector('button')
    const label = view.host.querySelector('label')
    const caption = document.createElement('span'); label.append(caption)
    // linkedom does not forward label activation, so dispatch the browser's
    // pointerdown and subsequent control click explicitly, with Vue updates between.
    async function clickLabel() {
      caption.dispatchEvent(new window.Event('pointerdown', { bubbles: true }))
      await settle()
      button.click(); await settle()
    }
    await clickLabel()
    assert.ok(document.querySelector('[role="listbox"]'))
    await clickLabel()
    assert.equal(document.querySelector('[role="listbox"]'), null)
    button.click(); await settle()
    other.dispatchEvent(new window.Event('pointerdown', { bubbles: true })); await settle()
    assert.equal(document.querySelector('[role="listbox"]'), null)
  } finally { view.dispose(); other.remove() }
})

test('Escape dismisses popovers and restores trigger focus', async () => {
  const { AppSelect } = await compiled
  const view = mount(AppSelect, { modelValue: 'a', options: [{ value: 'a', label: 'A' }] })
  try {
    const button = view.host.querySelector('button'); button.click(); await settle()
    key(document.querySelector('[role="option"]'), 'Escape'); await settle()
    assert.equal(document.querySelector('[role="listbox"]'), null)
    assert.equal(document.activeElement, button)
  } finally { view.dispose() }
})
test('tabs skip disabled items during keyboard navigation', async () => {
  const { AppTabs } = await compiled
  const picked = []
  const view = mount(AppTabs, { modelValue: 'a', items: [{ value: 'a', label: 'A' }, { value: 'b', label: 'B', disabled: true }, { value: 'c', label: 'C' }] }, { 'onUpdate:modelValue': value => picked.push(value) })
  try { key(view.host.querySelector('button'), 'ArrowRight'); assert.deepEqual(picked, ['c']) } finally { view.dispose() }
})
test('a nested popover keeps its parent open while picking an option', async () => {
  const { AppPopover, AppSelect } = await compiled
  const anchor = document.createElement('button'); document.body.append(anchor)
  const dismissed = []
  const view = mount(AppPopover, { modelValue: true, anchor }, { 'onUpdate:modelValue': value => dismissed.push(value) }, {
    default: () => h(AppSelect, { modelValue: 'a', options: [{ value: 'a', label: 'A' }, { value: 'b', label: 'B' }] }),
  })
  try {
    await settle()
    document.querySelector('.popover button').click(); await settle()
    const option = document.querySelector('[role="option"]')
    assert.ok(option)
    option.dispatchEvent(new window.Event('pointerdown', { bubbles: true }))
    assert.deepEqual(dismissed, [])
  } finally { view.dispose(); anchor.remove() }
})
test('rich tabs select with the keyboard and report terminal actions', async () => {
  const { AppTabs } = await compiled
  const selected = [], closed = [], renamed = []
  const view = mount(AppTabs, { rich: true, modelValue: 'a', items: [{ value: 'a', label: 'A' }, { value: 'b', label: 'B' }] }, {
    'onUpdate:modelValue': value => selected.push(value),
    'onTabMiddle': value => closed.push(value),
    'onTabDblclick': value => renamed.push(value),
  })
  try {
    const tabs = view.host.querySelectorAll('[role="tab"]')
    key(tabs[0], 'ArrowRight')
    tabs[1].dispatchEvent(new window.Event('dblclick', { bubbles: true }))
    const middle = new window.Event('mousedown', { bubbles: true, cancelable: true }); middle.button = 1
    tabs[1].dispatchEvent(middle)
    assert.deepEqual(selected, ['b'])
    assert.deepEqual(renamed, ['b'])
    assert.deepEqual(closed, ['b'])
  } finally { view.dispose() }
})
test('popover flips above a low trigger and stays within the viewport', async () => {
  const { AppSelect } = await compiled
  const view = mount(AppSelect, { modelValue: 'a', options: [{ value: 'a', label: 'A' }] })
  try {
    view.host.querySelector('.select').getBoundingClientRect = () => ({ top: 440, bottom: 474, left: 620, right: 820, width: 200, height: 34 })
    view.host.querySelector('button').click(); await settle()
    const list = document.querySelector('[role="listbox"]')
    assert.ok(parseFloat(list.style.top) < 440)
    assert.ok(parseFloat(list.style.left) + parseFloat(list.style.width) <= 632)
  } finally { view.dispose() }
})
test('FormField preserves option-slot compatibility without a native select', async () => {
  const { FormField } = await compiled
  const view = mount(FormField, { type: 'select', modelValue: 'b', label: 'Choice' }, {}, { default: () => [h('option', { value: 'a' }, 'Alpha'), h('option', { value: 'b' }, 'Beta')] })
  try {
    assert.equal(view.host.querySelector('select'), null)
    assert.ok(view.host.querySelector('button').textContent.includes('Beta'))
    assert.equal(view.host.querySelector('label').getAttribute('for'), view.host.querySelector('button').id)
  } finally { view.dispose() }
})
test('proposal card renders statuses, change fields and state-specific controls', async () => {
  const { AppProposalCard } = await compiled
  const base = {
    kind: 'Изменение настроек',
    title: 'Правила группы',
    target: 'Группа «X»',
    explanation: 'Что меняется',
    fields: [
      { label: 'Поле', before: 'старое', after: 'новое' },
      { label: 'Новое', after: 'значение' },
    ],
  }
  const pending = mount(AppProposalCard, { ...base, status: 'pending', applyDisabled: true, hint: 'Выберите цель.' })
  try {
    assert.equal(pending.host.querySelector('[data-proposal-status]').textContent.trim(), 'ждёт решения')
    assert.match(pending.host.querySelector('[data-item-title]').textContent, /Изменение настроек.*Правила группы.*Группа «X»/)
    assert.equal(pending.host.querySelector('.explanation').textContent, 'Что меняется')
    const fields = pending.host.querySelectorAll('.field')
    assert.equal(fields.length, 2)
    assert.equal(fields[0].querySelector('del').textContent, 'старое')
    assert.ok(fields[0].textContent.includes('новое'))
    assert.equal(fields[1].querySelector('del'), null)
    assert.ok(fields[1].textContent.includes('значение'))
    const apply = pending.host.querySelector('[data-action="apply"]')
    assert.equal(apply.disabled, true)
    assert.equal(apply.textContent.trim(), 'Применить')
    assert.ok(pending.host.querySelector('[data-action="reject"]'))
    assert.ok(pending.host.querySelector('[data-action="discuss"]'))
    assert.ok(pending.host.textContent.includes('Выберите цель.'))
    assert.equal(pending.host.querySelector('.diff'), null)
  } finally { pending.dispose() }

  const stale = mount(AppProposalCard, { ...base, status: 'stale', staleMessage: 'Настройки изменились.' })
  try {
    assert.equal(stale.host.querySelector('[data-proposal-status]').textContent.trim(), 'устарело')
    assert.ok(stale.host.querySelector('[data-proposal-state="stale"]').textContent.includes('Настройки изменились.'))
    assert.ok(stale.host.querySelector('[data-action="refresh"]'))
    assert.equal(stale.host.querySelector('[data-action="apply"]'), null)
  } finally { stale.dispose() }

  for (const [status, label, message] of [
    ['applied', 'применено', '✓ Готово'],
    ['rejected', 'отклонено', 'Библиотека не менялась.'],
  ]) {
    const view = mount(AppProposalCard, {
      ...base, status, appliedMessage: '✓ Готово', rejectedMessage: 'Библиотека не менялась.',
    })
    try {
      assert.equal(view.host.querySelector('[data-proposal-status]').textContent.trim(), label)
      assert.equal(view.host.querySelector(`[data-proposal-state="${status}"]`).textContent.trim(), message)
      assert.equal(view.host.querySelector('[data-action="apply"]'), null)
      assert.equal(view.host.querySelector('[data-action="refresh"]'), null)
    } finally { view.dispose() }
  }
})
test('proposal card emits its actions and disables them while busy', async () => {
  const { AppProposalCard } = await compiled
  const events = { apply: 0, reject: 0, discuss: 0, refresh: 0 }
  const pending = mount(AppProposalCard, { status: 'pending', title: 'T' }, {
    onApply: () => events.apply++,
    onReject: () => events.reject++,
    onDiscuss: () => events.discuss++,
  })
  try {
    pending.host.querySelector('[data-action="apply"]').click()
    pending.host.querySelector('[data-action="reject"]').click()
    pending.host.querySelector('[data-action="discuss"]').click()
    assert.deepEqual(events, { apply: 1, reject: 1, discuss: 1, refresh: 0 })
  } finally { pending.dispose() }

  const busy = mount(AppProposalCard, { status: 'pending', title: 'T', busy: true }, {
    onApply: () => events.apply++,
    onReject: () => events.reject++,
    onDiscuss: () => events.discuss++,
  })
  try {
    const apply = busy.host.querySelector('[data-action="apply"]')
    assert.equal(apply.textContent.trim(), 'Применяю…')
    assert.equal(apply.disabled, true)
    for (const action of ['apply', 'reject', 'discuss']) {
      const button = busy.host.querySelector(`[data-action="${action}"]`)
      assert.equal(button.disabled, true)
      button.click()
    }
    assert.deepEqual(events, { apply: 1, reject: 1, discuss: 1, refresh: 0 })
  } finally { busy.dispose() }

  const stale = mount(AppProposalCard, { status: 'stale', title: 'T' }, { onRefresh: () => events.refresh++ })
  try {
    stale.host.querySelector('[data-action="refresh"]').click()
    assert.equal(events.refresh, 1)
  } finally { stale.dispose() }
})
test('proposal card renders an optional collapsible diff with change stats', async () => {
  const { AppProposalCard } = await compiled
  const view = mount(AppProposalCard, {
    status: 'pending', title: 'T', diff: { before: 'a\nb', after: 'a\nc', open: true },
  }, {}, { diff: () => h('span', { 'data-diff-body': '' }, 'diff body') })
  try {
    const details = view.host.querySelector('details.diff')
    assert.ok(details)
    assert.ok(details.querySelector('summary').textContent.includes('Изменения'))
    assert.equal(details.querySelector('.plus').textContent.trim(), '+1')
    assert.equal(details.querySelector('.minus').textContent.trim(), '−1')
    assert.ok(details.querySelector('[data-diff-body]'))
  } finally { view.dispose() }

  const text = mount(AppProposalCard, {
    status: 'pending', title: 'T', diff: { before: '', after: 'one', hasBase: false },
  }, {}, { diff: () => h('span', 'text') })
  try {
    const summary = text.host.querySelector('details.diff summary')
    assert.ok(summary.textContent.includes('Текст'))
    assert.equal(summary.querySelector('.minus'), null)
    assert.equal(summary.querySelector('.plus').textContent.trim(), '+1')
  } finally { text.dispose() }
})
test('line diffs reconstruct both inputs, including repeated and empty lines', async () => {
  const { diffLines, diffTextHunks } = await compiled
  for (const [before, after] of [['', 'one'], ['one', ''], ['a\nb\na\n', 'a\na\nb\n'], ['a\n\nb', 'a\nb'], ['same', 'same']]) {
    const lines = diffLines(before, after)
    assert.equal(lines.filter(x => x.kind !== 'add').map(x => x.text).join('\n'), before)
    assert.equal(lines.filter(x => x.kind !== 'del').map(x => x.text).join('\n'), after)
    const hunks = diffTextHunks(before, after)
    assert.equal(hunks.length, before === after ? 0 : 1)
    if (hunks.length) assert.equal(hunks[0].newLines, after ? after.split('\n').length : 0)
  }
})
test('contract transport encodes params, preserves workspace and cancellation, and carries structured errors', async () => {
  const { endpoint } = await compiled
  const calls = [], original = global.fetch
  const controller = new AbortController()
  global.fetch = async (url, options) => { calls.push({ url, options }); return new Response(JSON.stringify({ value: 'saved' })) }
  try {
    await endpoint('GET /api/settings/:key')({ params: { key: 'a/b' }, query: { workspace: 'branch one' }, signal: controller.signal })
    assert.equal(calls[0].url, '/api/settings/a%2Fb?workspace=branch+one')
    assert.equal(calls[0].options.signal, controller.signal)
    global.fetch = async () => new Response(JSON.stringify({ error: 'Referenced', confirmation_required: true, references: [{ text: 'step' }] }), { status: 409 })
    await assert.rejects(endpoint('GET /api/settings/:key')({ params: { key: 'x' } }), error => error.status === 409 && error.confirmation_required && error.references[0].text === 'step')
  } finally { global.fetch = original }
})
test('reads wait for a restarting server, changes fail at once with a clear reason, cancellation stops the wait', async () => {
  const { endpoint } = await compiled
  const original = global.fetch
  let calls = 0
  // Down (network failure), then the dev proxy's bodiless 500, then up.
  global.fetch = async () => {
    calls++
    if (calls === 1) throw new TypeError('Failed to fetch')
    if (calls === 2) return new Response('', { status: 500, headers: { 'content-type': 'text/plain' } })
    return new Response(JSON.stringify({ value: 'ok' }))
  }
  try {
    assert.deepEqual(await endpoint('GET /api/settings/:key')({ params: { key: 'x' } }), { value: 'ok' })
    assert.equal(calls, 3)
    calls = 0
    global.fetch = async () => { calls++; throw new TypeError('Failed to fetch') }
    await assert.rejects(endpoint('PUT /api/settings/:key')({ params: { key: 'x' }, body: { value: 'y' } }), error => error.unreachable === true && /Сервер недоступен/.test(error.message))
    assert.equal(calls, 1, 'a change is never repeated')
    // The server's own errors are reported as they are, without waiting.
    global.fetch = async () => new Response(JSON.stringify({ error: 'Broken' }), { status: 500, headers: { 'content-type': 'application/json' } })
    await assert.rejects(endpoint('GET /api/settings/:key')({ params: { key: 'x' } }), error => error.status === 500 && error.message === 'Broken')
    const controller = new AbortController()
    global.fetch = async () => { throw new TypeError('Failed to fetch') }
    const waiting = endpoint('GET /api/settings/:key')({ params: { key: 'x' }, signal: controller.signal })
    controller.abort()
    await assert.rejects(waiting, error => error.name === 'AbortError')
  } finally { global.fetch = original }
})
test('code subscriptions replay after reconnect and unsubscribe only after the last viewer', async () => {
  const { subscribeCodeProject, onServerEvent } = await compiled
  const originalSocket = global.WebSocket, originalLocation = global.location, sockets = []
  global.location = { protocol: 'http:', host: 'localhost' }
  global.WebSocket = class {
    static OPEN = 1
    readyState = 0
    sent = []
    constructor() { sockets.push(this) }
    send(message) { this.sent.push(JSON.parse(message)) }
    close() { this.readyState = 3 }
    connected() { this.readyState = 1; this.onopen() }
  }
  let first, second, keep
  try {
    first = subscribeCodeProject('p', 'w'); second = subscribeCodeProject('p', 'w')
    sockets[0].connected()
    assert.deepEqual(sockets[0].sent, [{ type: 'code:subscribe', projectId: 'p', workspaceId: 'w' }])
    first(); first()
    assert.equal(sockets[0].sent.length, 1)
    sockets[0].onclose()
    keep = onServerEvent(() => {})
    sockets[1].connected()
    assert.equal(sockets[1].sent[0].type, 'code:subscribe')
    second(); second()
    assert.equal(sockets[1].sent.filter(m => m.type === 'code:unsubscribe').length, 1)
  } finally { first?.(); second?.(); keep?.(); global.WebSocket = originalSocket; global.location = originalLocation }
})
