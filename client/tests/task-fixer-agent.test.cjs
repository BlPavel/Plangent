const { test } = require('node:test')
const assert = require('node:assert/strict')
const { parseHTML } = require('linkedom')
const { window } = parseHTML('<html><body></body></html>')
for (const key of ['window', 'document', 'HTMLElement', 'SVGElement', 'Element', 'Node']) global[key] = window[key]
Object.defineProperty(window.HTMLElement.prototype, Symbol.toStringTag, { value: 'HTMLElement' })
const { createApp, h, nextTick, reactive, ref } = require('vue')
const { loader } = require('./client-test-loader.cjs')

const flush = async () => { await Promise.resolve(); await nextTick(); await new Promise(resolve => setTimeout(resolve, 0)); await nextTick() }
const Empty = { render: () => null }
const Button = { inheritAttrs: false, setup(_, { attrs, slots }) { return () => h('button', attrs, slots.default?.()) } }

test('a task fixer summary shows the agent from the settings and falls back to the project agent', async () => {
  const configured = ref({ agentId: 'fixer-agent', model: 'fixer-model', effort: 'high', policy: 'ask' })
  const code = reactive({
    readOnly: false, openedReviewId: null, openedReview: null, review: null, projectId: 'project',
    items: [], messages: [], rounds: [], agentWorking: false,
  })
  const agent = reactive({
    session: null, work: { projectId: 'project', taskId: 'task', kind: 'task' }, workChat: null, planned: null,
    ownFixer: true, sending: false, busy: false, awaiting: false, permissions: [], focusItem: null,
    setup: null, error: '', stopping: false,
  })
  const load = loader({
    '@core/composables/useDraft': { useDraft: (_key, init) => ref(init()) },
    '@core/stores/remark-visibility': { useRemarkVisibilityStore: () => reactive({ showClosed: false }) },
    '@core/stores/drafts': { useDraftsStore: () => ({ clearPrefix() {} }) },
    '@core/stores/app': { useAppStore: () => ({ toast() {} }) },
    '@shared/ui/AppErrorNotice.vue': { default: Empty },
    '@shared/ui/AppClosedItemsToggle.vue': { default: Empty },
    '@shared/ui/AppButton.vue': { default: Button },
    '@shared/ui/AppTabs.vue': { default: Empty },
    '@shared/ui/AppSegmented.vue': { default: Empty },
    '@features/agents': {
      permissionPolicy: value => value,
      useAgentsStore: () => ({ agents: [{ id: 'fixer-agent', name: 'Фиксер' }, { id: 'executor-agent', name: 'Исполнитель' }] }),
    },
    '@features/agent-chat': { ChatView: Empty, ReviewAgentBar: Empty, UsageMeter: Empty, statusLabel: status => status },
    '@features/projects': { useReviewAgentChoice: () => ({ choice: configured, loaded: ref(true) }) },
    '../stores/code': { useCodeStore: () => code },
    '../stores/review-agent': { useReviewAgentStore: () => agent },
    '../utils/accepted': { isSendable: () => false },
    '../utils/thread': { STATE_ORDER: {}, threadState: () => 'waiting' },
    './AgentReview.vue': { default: Empty },
    './RecentReviews.vue': { default: Empty },
    './FinishReview.vue': { default: Empty },
    './ItemComposer.vue': { default: Empty },
    './ItemView.vue': { default: Empty },
  })
  const Component = load('client/src/features/code/components/ReviewPanel.vue').default
  const root = document.createElement('div')
  document.body.append(root)
  const app = createApp(Component, { projectId: 'project', origin: { type: 'task', id: 'task' }, defaultAgentId: 'executor-agent' })
  app.mount(root)
  try {
    await flush()
    assert.match(root.querySelector('.rp-agent-status').textContent, /Фиксер/)
    assert.match(root.querySelector('.rp-agent-status').textContent, /появится при первой отправке/)
    assert.doesNotMatch(root.querySelector('.rp-agent-status').textContent, /Исполнитель/)

    configured.value = null
    await flush()
    assert.match(root.querySelector('.rp-agent-status').textContent, /Исполнитель/)
  } finally {
    app.unmount()
    root.remove()
  }
})
