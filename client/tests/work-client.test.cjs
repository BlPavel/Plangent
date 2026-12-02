const { test } = require('node:test')
const assert = require('node:assert/strict')
const { loader } = require('./client-test-loader.cjs')

test('code, review, Git, finish and task clients preserve query and cancellation while scoping requests', async () => {
  const calls = []
  const load = loader({}, { fetch: async (url, input) => {
    calls.push({ url, ...input })
    return { ok: true, json: async () => ({}), body: { getReader: () => ({ read: async () => ({ done: true }), cancel: async () => {}, releaseLock() {} }) } }
  } })
  const { codeApi, codeReviewsApi, gitApi, conflictsApi } = load('client/src/features/code/api.ts')
  const { finishApi } = load('client/src/features/finish/api.ts')
  const { workApi } = load('client/src/features/tasks/api.ts')
  const signal = new AbortController().signal
  const workspace = 'work / один'
  await codeApi.changes('project', signal, workspace)
  await codeApi.file('project', 'folder/a & b.ts', signal, workspace)
  await codeApi.diff('project', 'a.ts', { staged: true }, signal, workspace)
  for await (const event of codeApi.search('project', { query: 'test' }, signal, workspace)) void event
  await codeReviewsApi.addDraft('project', { text: 'Remark' }, 'task', 'task', workspace)
  await gitApi.operation('project', 'stage', { paths: ['a.ts'] }, workspace)
  await conflictsApi.state('project', workspace)
  await finishApi.start('project', { scenario: 'commits' }, workspace)
  await workApi.check('project', 'task', workspace)
  for (const call of calls) assert.equal(new URL(call.url, 'http://localhost').searchParams.get('workspace'), workspace)
  assert.equal(calls[0].signal, signal)
  assert.equal(new URL(calls[1].url, 'http://localhost').searchParams.get('path'), 'folder/a & b.ts')
  assert.equal(new URL(codeApi.imageUrl('project', 'a.png', workspace), 'http://localhost').searchParams.get('workspace'), workspace)
  assert.deepEqual(JSON.parse(calls[5].body), { paths: ['a.ts'] })
  await codeApi.changes('project')
  assert.equal(calls.at(-1).url, '/api/projects/project/code/changes')
})

test('workspace subscriptions have independent reference counts, reconnect and typed events', () => {
  const sockets = [], timers = []
  class Socket {
    static OPEN = 1
    readyState = 0
    sent = []
    constructor() { sockets.push(this) }
    open() { this.readyState = Socket.OPEN; this.onopen() }
    send(message) { this.sent.push(JSON.parse(message)) }
    close() { this.readyState = 3 }
  }
  const load = loader({}, {
    WebSocket: Socket, location: { protocol: 'http:', host: 'localhost' },
    setTimeout: fn => timers.push(fn), clearTimeout() {},
  })
  const { onWorkEvent, onWorkspaceEvent } = load('client/src/features/tasks/events.ts')
  const { subscribeCodeProject } = load('client/src/features/code/events.ts')
  const received = []
  const stopWork = onWorkEvent(e => received.push(e.type))
  const stopWorkspace = onWorkspaceEvent(e => received.push(e.type))
  const first = subscribeCodeProject('p', 'w1')
  const same = subscribeCodeProject('p', 'w1')
  const second = subscribeCodeProject('p', 'w2')
  sockets[0].open()
  assert.deepEqual(sockets[0].sent.filter(e => e.type === 'code:subscribe').map(e => e.workspaceId), ['w1', 'w2'])
  first()
  assert.equal(sockets[0].sent.filter(e => e.type === 'code:unsubscribe').length, 0)
  sockets[0].onmessage({ data: JSON.stringify({ type: 'workspace:viewing', projectId: 'p', workspace: null }) })
  sockets[0].onmessage({ data: JSON.stringify({ type: 'work:fixes_ready', projectId: 'p', taskId: 't' }) })
  assert.deepEqual(received, ['workspace:viewing', 'work:fixes_ready'])
  sockets[0].close(); sockets[0].onclose(); timers.pop()(); sockets[1].open()
  assert.deepEqual(sockets[1].sent.map(e => e.workspaceId), ['w1', 'w2'])
  same(); same(); second(); stopWork(); stopWorkspace()
  assert.deepEqual(sockets[1].sent.filter(e => e.type === 'code:unsubscribe').map(e => e.workspaceId), ['w1', 'w2'])
})
