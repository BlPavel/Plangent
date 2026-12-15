const assert = require('node:assert/strict')
const { test } = require('node:test')
const { createPinia, setActivePinia } = require('pinia')
const { loader } = require('./client-test-loader.cjs')

test('compactNotificationText collapses whitespace and truncates long strings', () => {
  const { compactNotificationText } = loader()('client/src/core/stores/app.ts')
  assert.equal(compactNotificationText('  hello\n\n  world  ', 50), 'hello world')
  const long = 'a '.repeat(80)
  const compacted = compactNotificationText(long, 20)
  assert.equal(compacted.length <= 20, true)
  assert.equal(compacted.endsWith('…'), true)
})

test('useAppStore.isAtTarget checks current task, tab, and code screen', () => {
  setActivePinia(createPinia())
  const { useAppStore } = loader()('client/src/core/stores/app.ts')
  const app = useAppStore()
  let currentPath = '/task/t1?project=p1'
  const opened = []
  app.setTargetHandlers(target => { opened.push(target) }, () => currentPath)

  assert.equal(app.isAtTarget('/task/t1?project=p1&session=s1'), true)
  assert.equal(app.isAtTarget('/task/t1?project=p1&tab=check'), false)
  assert.equal(app.isAtTarget('/task/t2?project=p1'), false)

  currentPath = '/task/t1?project=p1&tab=check'
  assert.equal(app.isAtTarget('/task/t1?project=p1&tab=check'), true)

  app.currentProject = { id: 'p1', name: 'P1', kind: 'project' }
  app.codeScreenCount = 1
  assert.equal(app.isAtTarget('/?project=p1&tab=code'), true)
  assert.equal(app.isAtTarget('/?project=p2&tab=code'), false)

  app.openTarget('/task/t2?project=p1')
  assert.deepEqual(opened, ['/task/t2?project=p1'])
})

test('agent-chat sessions emit compact toast with navigation button when outside target', () => {
  setActivePinia(createPinia())
  const toasts = []
  const notifications = []
  const opened = []
  let atTarget = false
  const prevDocument = global.document
  global.document = { hasFocus: () => true }

  try {
    const { useChatStore } = loader({
      '@core/platform': {
        platform: { notify: (title, body, target) => notifications.push({ title, body, target }) },
      },
      '@core/stores/app': {
        compactNotificationText: (text, max = 120) => {
          const s = text.replace(/\s+/g, ' ').trim()
          return s.length <= max ? s : s.slice(0, max - 1).trimEnd() + '…'
        },
        useAppStore: () => ({
          toast: (msg, type, action) => toasts.push({ msg, type, action }),
          isAtTarget: () => atTarget,
          openTarget: target => opened.push(target),
        }),
      },
    })('client/src/features/agent-chat/stores/sessions.ts')

    const store = useChatStore()
    store.put({ id: 's1', project_id: 'p1', task_id: 't1', title: 'План 1', status: 'thinking', reason: null })
    store.put({
      id: 's1',
      project_id: 'p1',
      task_id: 't1',
      title: 'План 1',
      status: 'waiting',
      reason: 'Очень длинный\n\nвопрос от агента ' + 'x'.repeat(200),
    })

    assert.equal(notifications.length, 1)
    assert.equal(notifications[0].body.length <= 110, true)
    assert.equal(notifications[0].target, '/task/t1?project=p1&session=s1')

    assert.equal(toasts.length, 1)
    assert.equal(toasts[0].type, 'warning')
    assert.equal(toasts[0].action.label, 'Открыть задачу')
    toasts[0].action.run()
    assert.deepEqual(opened, ['/task/t1?project=p1&session=s1'])

    atTarget = true
    store.put({ id: 's1', project_id: 'p1', task_id: 't1', title: 'План 1', status: 'error', reason: 'Сбой' })
    assert.equal(toasts.length, 2)
    assert.equal(toasts[1].type, 'error')
    assert.equal(toasts[1].action, undefined)
  } finally {
    global.document = prevDocument
  }
})

test('queue notifications attach navigation action to in-app toasts', () => {
  const toasts = []
  const opened = []
  let listener
  const prevDocument = global.document
  global.document = { hasFocus: () => true }

  try {
    const { startQueueNotifications } = loader({
      '../api': { tasksEndpoints: {} },
      '@features/code': { announceChanges: async () => {} },
      '@core/api/events': { onServerEvent: fn => { listener = fn } },
      '@core/platform': { platform: { notify: () => {} } },
      '@core/stores/app': {
        compactNotificationText: (text, max = 120) => {
          const s = text.replace(/\s+/g, ' ').trim()
          return s.length <= max ? s : s.slice(0, max - 1).trimEnd() + '…'
        },
        useAppStore: () => ({
          toast: (msg, type, action) => toasts.push({ msg, type, action }),
          isAtTarget: () => false,
          openTarget: target => opened.push(target),
        }),
      },
    })('client/src/features/tasks/composables/useQueueNotifications.ts')

    startQueueNotifications()
    listener({ type: 'session_waiting', taskId: 't1', projectId: 'p1', taskKey: 'TASK-1', sessionId: 's1', message: 'Нужен ответ' })
    assert.equal(toasts.length, 1)
    assert.equal(toasts[0].action.label, 'Открыть задачу')
    toasts[0].action.run()
    assert.deepEqual(opened, ['/task/t1?project=p1'])
  } finally {
    global.document = prevDocument
  }
})
