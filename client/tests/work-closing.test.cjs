const { test } = require('node:test')
const assert = require('node:assert/strict')
const { createPinia, setActivePinia } = require('pinia')
const { loader } = require('./client-test-loader.cjs')

const closed = { id: 't', project_id: 'p', kind: 'task', key: 'T', closed_at: 'now' }

function closingHarness({ close, check = { files: [], commits: [] }, confirm = true } = {}) {
  const toasts = [], confirms = []
  const app = {
    confirm: async (...args) => { confirms.push(args); return confirm },
    toast: (...args) => toasts.push(args),
  }
  const workApi = {
    closeCheck: async () => check,
    close,
  }
  const load = loader({
    '@core/stores/app': { useAppStore: () => app },
    '@core/stores/drafts': { useDraftsStore: () => ({ clearPrefix() {} }) },
    '../api': { workApi },
  })
  const actions = load('client/src/features/tasks/composables/useWorkActions.ts').useWorkActions()
  const { isClosing, setClosing } = load('client/src/features/tasks/composables/useWorkActions.ts')
  return { actions, isClosing, setClosing, toasts, confirms }
}

test('manual close marks the work while pending, clears it and announces the closed work once', async () => {
  const h = closingHarness({ close: () => new Promise(resolve => { h.release = resolve }) })
  const task = { id: 't', project_id: 'p', kind: 'task', key: 'T' }
  const pending = h.actions.close(task)
  for (let i = 0; i < 10 && !h.release; i++) await Promise.resolve()
  assert.ok(h.release, 'close request started after confirmation')
  assert.equal(h.isClosing('t'), true, 'the list row shows the spinner while the request runs')
  assert.equal(h.toasts.length, 0)
  h.release(closed)
  assert.equal(await pending, closed)
  assert.equal(h.isClosing('t'), false)
  assert.deepEqual(h.toasts, [['Работа закрыта. Открыть снова можно из списка «Готово»', 'success']])
})

test('manual close does not announce again when the list already cleared the closing mark', async () => {
  const h = closingHarness({ close: () => new Promise(resolve => { h.release = resolve }) })
  const task = { id: 't', project_id: 'p', kind: 'task', key: 'T' }
  const pending = h.actions.close(task)
  for (let i = 0; i < 10 && !h.release; i++) await Promise.resolve()
  h.setClosing('t', false) // a work list refresh already saw the work closed and announced it
  h.release(closed)
  assert.equal(await pending, closed)
  assert.equal(h.isClosing('t'), false)
  assert.equal(h.toasts.length, 0)
})

test('failed close clears the closing mark and only reports the error', async () => {
  const h = closingHarness({
    close: async () => {
      await Promise.resolve()
      throw new Error('Сначала остановите работу агента')
    },
  })
  const task = { id: 't', project_id: 'p', kind: 'task', key: 'T' }
  assert.equal(await h.actions.close(task), undefined)
  assert.equal(h.isClosing('t'), false)
  assert.deepEqual(h.toasts, [['Сначала остановите работу агента', 'error']])
})

test('cancelling the confirmation neither marks the work closing nor requests a close', async () => {
  let calls = 0
  const h = closingHarness({ close: async () => { calls++; return closed }, confirm: false })
  assert.equal(await h.actions.close({ id: 't', project_id: 'p', kind: 'task', key: 'T' }), undefined)
  assert.equal(calls, 0)
  assert.equal(h.isClosing('t'), false)
  assert.equal(h.toasts.length, 0)
})

test('works closed by their finish clear the mark in the list with one success toast', async () => {
  setActivePinia(createPinia())
  const listeners = [], toasts = []
  let entries = []
  const app = { toast: (...args) => toasts.push(args), currentTask: null }
  const load = loader({
    '@core/stores/app': { useAppStore: () => app },
    '@core/stores/drafts': { useDraftsStore: () => ({ clearPrefix() {} }) },
    '@core/api/events': { onServerEvent: handler => { listeners.push(handler); return () => {} } },
    '../events': { onWorkEvent: () => () => {}, onWorkspaceEvent: () => () => {} },
    '../api': { workApi: { list: async () => entries } },
  })
  const { useWorkStore } = load('client/src/features/tasks/stores/work.ts')
  const { isClosing } = load('client/src/features/tasks/composables/useWorkActions.ts')
  const store = useWorkStore()
  const onFinishEvent = listeners[1]

  onFinishEvent({ type: 'finish:changed', run: { task_id: 't', status: 'complete' } })
  assert.equal(isClosing('t'), true, 'finish complete marks the work as closing')
  entries = [{ task: { id: 't', closed_at: 'now' } }]
  await store.load(['p'])
  assert.equal(isClosing('t'), false)
  assert.deepEqual(toasts, [['Работа закрыта. Открыть снова можно из списка «Готово»', 'success']])
  await store.load(['p'])
  assert.equal(toasts.length, 1, 'later list refreshes do not repeat the announcement')

  onFinishEvent({ type: 'finish:changed', run: { task_id: 'u', status: 'complete' } })
  assert.equal(isClosing('u'), true)
  onFinishEvent({ type: 'finish:notification', taskId: 'u', title: 'Ошибка закрытия работы' })
  assert.equal(isClosing('u'), false)
  assert.equal(toasts.length, 1, 'a failed auto-close clears the spinner without a success toast')
})
