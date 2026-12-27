const assert = require('node:assert/strict')
const fs = require('node:fs')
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

  currentPath = '/'
  app.homeTab = 'agents'
  assert.equal(app.isAtTarget('/?project=p1&tab=agents'), true)
  assert.equal(app.isAtTarget('/?project=p2&tab=agents'), false)
  assert.equal(app.isAtTarget('/?project=p1&tab=tasks'), false)
  app.homeTab = 'tasks'
  assert.equal(app.isAtTarget('/?project=p1&tab=agents'), false)
  assert.equal(app.isAtTarget('/?project=p1&tab=tasks'), true)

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
      '@features/agents': { agentsApi: {} },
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

test('home route tab queries select the chat and review tabs', async () => {
  const { nextTick, reactive, ref } = require('vue')
  const source = fs.readFileSync('client/src/features/projects/views/HomeView.vue', 'utf8')
  const declaration = source.match(/watch\(\(\) => route\.query, query => \{[\s\S]*?\r?\n\}, \{ immediate: true \}\)/)[0]
  const { apply } = loader({}, {}, false)('client/src/features/projects/views/HomeView.vue',
    "import { watch } from 'vue';\n" +
    `export function apply(route, router, currentProject, isGroup, activeTab, codeTaskId) {\n${declaration}\n}`)
  const route = reactive({ query: {} })
  const replaced = []
  const currentProject = ref({ id: 'p1', kind: 'project' })
  const activeTab = ref('tasks'), codeTaskId = ref(null)
  apply(route, { replace: value => replaced.push(value) }, currentProject, ref(false), activeTab, codeTaskId)
  route.query = { project: 'p1', tab: 'agents' }
  await nextTick()
  assert.equal(activeTab.value, 'agents')
  assert.equal(replaced.at(-1).path, '/')
  route.query = { project: 'p1', tab: 'review' }
  await nextTick()
  assert.equal(activeTab.value, 'review')
  route.query = { project: 'p1', tab: 'tasks' }
  await nextTick()
  assert.equal(activeTab.value, 'tasks')
})

test('project chat notifications open its Chat tab, not the tasks tab', () => {
  setActivePinia(createPinia())
  const toasts = []
  const notifications = []
  const opened = []
  const prevDocument = global.document
  global.document = { hasFocus: () => true }

  try {
    const { useChatStore } = loader({
      '@features/agents': { agentsApi: {} },
      '@core/platform': { platform: { notify: (title, body, target) => notifications.push({ title, body, target }) } },
      '@core/stores/app': {
        compactNotificationText: text => text,
        useAppStore: () => ({
          toast: (msg, type, action) => toasts.push({ msg, type, action }),
          isAtTarget: () => false,
          openTarget: target => opened.push(target),
        }),
      },
    })('client/src/features/agent-chat/stores/sessions.ts')

    const store = useChatStore()
    store.put({ id: 'c1', project_id: 'p1', task_id: null, role: 'chat', metadata: {}, title: 'Чат', status: 'thinking', reason: null })
    store.put({ id: 'c1', project_id: 'p1', task_id: null, role: 'chat', metadata: {}, title: 'Чат', status: 'waiting', reason: 'Нужен ответ' })

    assert.equal(notifications.length, 1)
    assert.equal(notifications[0].target, '/?project=p1&tab=agents')
    assert.equal(toasts.length, 1)
    assert.equal(toasts[0].action.label, 'Перейти')
    toasts[0].action.run()
    assert.deepEqual(opened, ['/?project=p1&tab=agents'])
  } finally {
    global.document = prevDocument
  }
})

test('queue agents and the queue orchestrator stay silent unless the developer must answer a permission', () => {
  setActivePinia(createPinia())
  const toasts = []
  const notifications = []
  const prevDocument = global.document
  global.document = { hasFocus: () => false }
  try {
    const { useChatStore } = loader({
      '@features/agents': { agentsApi: {} },
      '@core/platform': { platform: { notify: (title, body, target) => notifications.push({ title, body, target }) } },
      '@core/stores/app': {
        compactNotificationText: text => text,
        useAppStore: () => ({ toast: (...args) => toasts.push(args), isAtTarget: () => false, openTarget() {} }),
      },
    })('client/src/features/agent-chat/stores/sessions.ts')
    const store = useChatStore()
    const executor = { id: 'exec', project_id: 'p1', task_id: 't1', role: 'executor', metadata: { queue_step: true }, title: 'TASK-1 · p1' }
    store.put({ ...executor, status: 'thinking', reason: '' })
    store.put({ ...executor, status: 'waiting', reason: 'Агент остановился без отчёта' })
    store.put({ ...executor, status: 'error', reason: 'Сбой агента' })
    store.put({ ...executor, status: 'thinking', reason: '' })
    const orchestrator = { id: 'orch', project_id: 'p1', task_id: 't1', role: 'queue-orchestrator', metadata: {}, title: 'TASK-1 · Оркестратор очереди' }
    store.put({ ...orchestrator, status: 'thinking', reason: '' })
    store.put({ ...orchestrator, status: 'waiting', reason: 'Агент остановился без отчёта' })
    store.put({ ...orchestrator, status: 'error', reason: 'Сбой оркестратора' })
    assert.equal(notifications.length, 0)
    assert.equal(toasts.length, 0)

    store.put({ ...executor, status: 'thinking', reason: '' })
    store.put({ ...executor, status: 'waiting', reason: 'Запрос разрешения', metadata: { queue_step: true, awaiting_permission: true } })
    assert.equal(notifications.length, 1)
    assert.equal(notifications[0].body, 'Запрос разрешения')
    assert.equal(toasts.length, 0)
  } finally {
    global.document = prevDocument
  }
})

test('queue waiting events raise a system notification while the app is unfocused', () => {
  const notifications = []
  const toasts = []
  let listener
  const prevDocument = global.document
  global.document = { hasFocus: () => false }
  try {
    const { startQueueNotifications } = loader({
      '../api': { tasksEndpoints: {} },
      '@features/code': { announceChanges: async () => {} },
      '@core/api/events': { onServerEvent: fn => { listener = fn } },
      '@core/platform': { platform: { notify: (...args) => notifications.push(args) } },
      '@core/stores/app': {
        compactNotificationText: (text, max = 120) => text,
        useAppStore: () => ({ toast: (...args) => toasts.push(args), isAtTarget: () => false, openTarget() {} }),
      },
    })('client/src/features/tasks/composables/useQueueNotifications.ts')
    startQueueNotifications()
    listener({ type: 'session_waiting', taskId: 't1', projectId: 'p1', taskKey: 'TASK-1', sessionId: 's1', message: 'Оркестратору нужно ваше решение по шагу' })
    assert.equal(toasts.length, 0)
    assert.equal(notifications.length, 1)
    assert.match(notifications[0][0], /TASK-1/)
    assert.match(notifications[0][1], /решение/)
    assert.equal(notifications[0][2], '/task/t1?project=p1')
    listener({ type: 'orchestrator_waiting', taskId: 't1', projectId: 'p1', taskKey: 'TASK-1', sessionId: 's1', orchestratorSessionId: 'orch-chat', message: 'Оркестратор ждёт решения по отклонению' })
    assert.equal(notifications.length, 2)
    assert.match(notifications[1][1], /отклонению/)
    assert.equal(notifications[1][2], '/task/t1?project=p1&session=orch-chat')
  } finally {
    global.document = prevDocument
  }
})

test('completed independent task reviews notify for every run and open Проверка', () => {
  let handler, focused = true, atTarget = false
  const toasts = [], notifications = [], opened = []
  const chats = { sessions: [] }
  const prevDocument = global.document
  global.document = { hasFocus: () => focused }
  try {
    const { startCodeNotifications } = loader({
      '@features/agents': { agentsApi: {} },
      '@core/api/events': { onServerEvent: fn => { handler = fn; return () => {} } },
      '@core/platform': { platform: { notify: (...args) => notifications.push(args) } },
      '@core/stores/app': {
        compactNotificationText: (text, max = 120) => {
          const s = text.replace(/\s+/g, ' ').trim()
          return s.length <= max ? s : s.slice(0, max - 1).trimEnd() + '…'
        },
        useAppStore: () => ({
          toast: (...args) => toasts.push(args),
          isAtTarget: () => atTarget,
          openTarget: target => opened.push(target),
        }),
      },
      '@features/agent-chat': { useChatStore: () => chats },
      './api': { codeApi: {} },
    })('client/src/features/code/notifications.ts')
    const stop = startCodeNotifications()
    const add = overrides => chats.sessions.push({
      id: 'review-1', project_id: 'p1', task_id: 't1', role: 'task-reviewer', title: 'Задача-1 · Ревью', status: 'complete',
      metadata: { task_review_independent: true, task_review_items: ['i1'] }, ...overrides,
    })
    const end = (session_id, seq = 1, stopReason = 'end_turn') => handler({
      type: 'agent_event', event: { type: 'turn_end', session_id, seq, payload: { stopReason } },
    })

    add({})
    end('review-1', 1)
    assert.equal(toasts.length, 1)
    assert.match(toasts[0][0], /Задача-1 · Ревью: агент завершил ревью · замечаний: 1/)
    assert.equal(toasts[0][1], 'success')
    assert.equal(toasts[0][2].label, 'Открыть проверку')
    toasts[0][2].run()
    assert.deepEqual(opened, ['/task/t1?project=p1&tab=check'])
    assert.equal(notifications.length, 1)
    assert.equal(notifications[0][0], 'Ревью: агент закончил работу')
    assert.equal(notifications[0][2], '/task/t1?project=p1&tab=check')

    // A repeated review is a new reviewer session: it notifies even when the project badge is already 1.
    add({ id: 'review-2', metadata: { task_review_independent: true, task_review_items: ['i2', 'i3', 'i4'] } })
    end('review-2', 1)
    assert.equal(toasts.length, 2)
    assert.match(toasts[1][0], /замечаний: 3/)
    assert.equal(notifications.length, 2)

    // Later discussion turns of the same reviewer session do not repeat its completion notification.
    end('review-2', 2)
    assert.equal(toasts.length, 2)
    assert.equal(notifications.length, 2)

    // Queue reviews belong to the queue's own notifications.
    add({ id: 'review-q', metadata: { task_review_independent: false, queue_step: true, task_review_items: ['q1'] } })
    end('review-q', 1)
    assert.equal(notifications.length, 2)

    // A project-level code review opens Code and reports an empty review without a findings count.
    add({ id: 'review-code', task_id: null, title: 'Код · Ревью',
      metadata: { task_review_independent: true, code_review: true, code_review_submitted: true, task_review_items: [] } })
    end('review-code', 1)
    assert.equal(notifications.length, 3)
    assert.equal(notifications[2][2], '/?project=p1&tab=code')
    assert.doesNotMatch(notifications[2][1], /замечаний:/)

    // Failed and cancelled reviews already use their own channels (or were stopped on purpose).
    add({ id: 'review-error', status: 'error', metadata: { task_review_independent: true, task_review_items: ['e1'] } })
    end('review-error', 1)
    add({ id: 'review-cancel', metadata: { task_review_independent: true, task_review_items: ['c1'] } })
    end('review-cancel', 1, 'cancelled')
    assert.equal(notifications.length, 3)

    focused = false
    add({ id: 'review-3', metadata: { task_review_independent: true, task_review_items: [] } })
    end('review-3', 1)
    assert.equal(notifications.length, 4)
    assert.equal(toasts.length, 3, 'an unfocused app uses the system notification channel only')
    stop()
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
