const test = require('node:test')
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
const Checkbox = { props: ['modelValue', 'label'], emits: ['update:modelValue'], setup(props, { emit }) {
  return () => h('label', [h('input', { type: 'checkbox', checked: props.modelValue, onChange: event => emit('update:modelValue', event.target.checked) }), props.label])
} }
const Textarea = { props: ['modelValue'], emits: ['update:modelValue'], setup(props, { emit }) {
  return () => h('textarea', { value: props.modelValue, onInput: event => emit('update:modelValue', event.target.value) })
} }
const Modal = { props: ['modelValue', 'title'], emits: ['update:modelValue'], setup(props, { slots }) {
  return () => props.modelValue ? h('div', { class: 'modal' }, [slots.default?.(), slots.actions?.()]) : null
} }

test('bulk GitLab reply defaults to resolving the linked discussions', async () => {
  const sent = []
  const item = {
    id: 'item-1', review_id: 'review', author: 'developer', scope: 'line', file: 'a.ts', line_start: 1, line_end: 1, side: 'new',
    kind: 'question', text: 'Почему так?', refs: [], code_snippet: '', status: 'sent', answer: null, outdated: false, closed: false,
    external_source: 'gitlab', external_discussion_id: 'd1', external_mr_iid: 5, external_mr_url: 'https://gitlab.example/mr/5',
    external_path: 'a.ts', external_line: 1, external_notes: [], external_resolved: false, external_reply_draft: 'Ответ коллеге',
  }
  const code = reactive({
    instance: {}, projectId: 'project', workspaceId: null, readOnly: false, openedReviewId: null, openedReview: null,
    review: { id: 'review', number: 1, status: 'open' }, current: null, items: [item], messages: [], rounds: [], agentWorking: false,
    externalMr: { iid: 5, title: 'MR', url: 'https://gitlab.example/mr/5', state: 'opened' },
    liveReview: { id: 'review' }, unresolved: 0,
    importExternal: async () => ({ mr: null, stats: { added: 0, updated: 0, closed: 0 } }),
    sendExternalReplies: async (reviewId, items) => { sent.push([reviewId, items]); return { results: items.map(row => ({ item_id: row.item_id, ok: true, error: null, item: null })) } },
  })
  const agent = reactive({
    session: null, work: null, workChat: null, planned: null, ownFixer: false, sending: false, busy: false, awaiting: false,
    permissions: [], focusItem: null, setup: null, error: '', stopping: false,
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
    '@shared/ui/AppCheckbox.vue': { default: Checkbox },
    '@shared/ui/AppTextarea.vue': { default: Textarea },
    '@shared/ui/AppModal.vue': { default: Modal },
    '@features/agents': { permissionPolicy: value => value, useAgentsStore: () => ({ agents: [] }) },
    '@features/agent-chat': { ChatView: Empty, ReviewAgentBar: Empty, UsageMeter: Empty, statusLabel: status => status },
    '@features/projects': { useReviewAgentChoice: () => ({ choice: ref(null), loaded: ref(true) }) },
    '../stores/context': { useCodeContext: () => code },
    '../stores/review-agent': { useReviewAgentStore: () => agent },
    '../utils/accepted': { isSendable: () => false },
    '../utils/thread': {
      STATE_ORDER: { waiting: 0, queued: 1, agent: 2, draft: 3, closed: 4 },
      threadState: () => 'waiting',
      canReplyInGitLab: value => value.external_source === 'gitlab' && (!value.closed || value.status === 'rejected' || value.status === 'done'),
    },
    './AgentReview.vue': { default: Empty },
    './RecentReviews.vue': { default: Empty },
    './FinishReview.vue': { default: Empty },
    './ItemComposer.vue': { default: Empty },
    './ItemView.vue': { default: Empty },
  })
  const Component = load('client/src/features/code/components/ReviewPanel.vue').default
  const root = document.createElement('div')
  document.body.append(root)
  const app = createApp(Component, { projectId: 'project', origin: { type: 'project', id: 'project' } })
  app.mount(root)
  try {
    await flush()
    const open = [...root.querySelectorAll('button')].find(button => /Ответы в GitLab/.test(button.textContent))
    assert.ok(open, 'bulk reply button is shown')
    open.dispatchEvent(new window.Event('click', { bubbles: true }))
    await flush()
    const resolve = document.querySelectorAll('.modal input[type="checkbox"]')[1]
    assert.ok(resolve, 'resolve checkbox is shown')
    assert.equal(resolve.hasAttribute('checked'), true)
    const submit = [...document.querySelectorAll('.modal button')].find(button => /Отправить выбранные/.test(button.textContent))
    submit.dispatchEvent(new window.Event('click', { bubbles: true }))
    await flush()
    assert.deepEqual(JSON.parse(JSON.stringify(sent)), [['review', [{ item_id: 'item-1', body: 'Ответ коллеге', resolve: true }]]])
  } finally {
    app.unmount()
    root.remove()
  }
})
