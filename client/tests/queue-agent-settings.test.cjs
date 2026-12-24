const { test } = require('node:test')
const assert = require('node:assert/strict')
const { parseHTML } = require('linkedom')
const { window } = parseHTML('<html><body></body></html>')
for (const key of ['window', 'document', 'HTMLElement', 'SVGElement', 'Element', 'Node']) global[key] = window[key]
Object.defineProperty(window.HTMLElement.prototype, Symbol.toStringTag, { value: 'HTMLElement' })
global.getComputedStyle = window.getComputedStyle = () => ({ transitionDelay: '0s', transitionDuration: '0s', animationDelay: '0s', animationDuration: '0s' })
global.requestAnimationFrame = callback => setTimeout(callback, 0)
global.cancelAnimationFrame = clearTimeout
const { createApp, h, nextTick, reactive } = require('vue')
const { loader } = require('./client-test-loader.cjs')

const flush = async () => { await Promise.resolve(); await nextTick(); await new Promise(resolve => setTimeout(resolve, 0)); await nextTick() }
const plain = value => value == null ? value : JSON.parse(JSON.stringify(value))

const Select = {
  props: ['modelValue', 'options', 'prefix'],
  emits: ['update:modelValue'],
  setup(props, { emit }) {
    return () => h('select', {
      'data-prefix': props.prefix ?? '',
      onChange: event => {
        const value = [...event.target.querySelectorAll('option')].find(option => option.selected)?.getAttribute('value') ?? event.target.value
        emit('update:modelValue', value)
      },
    }, (props.options ?? []).map(option => h('option', { value: option.value, selected: option.value === props.modelValue }, option.label)))
  },
}
const Empty = { render: () => null }

test('queue execution agent settings and the settings menu entry are exposed', async () => {
  const load = loader({
    '@shared/ui/AppSelect.vue': { default: Select },
    '@shared/ui/AppButton.vue': { default: Empty },
    '@shared/ui/AppSwitch.vue': { default: Empty },
    '@features/agents': { useAgentsStore: () => ({ agents: [{ id: 'default', name: 'Default' }, { id: 'queue', name: 'Queue' }], load: async () => {} }) },
    '@features/agent-chat': {
      useChatStore: () => ({ agentOptions: { queue: {} }, fetchAgentOptions: async () => {} }),
      modelAndEffort: () => ({ models: [{ value: 'queue-model', label: 'Queue Model' }], efforts: [{ value: 'high', label: 'High' }] }),
      POLICIES: [], POLICY_HEADING: '',
    },
  })
  const { SETTINGS_NAV } = load('client/src/features/settings/utils/nav.ts')
  assert.ok(SETTINGS_NAV.some(item => item.id === 'queue' && item.label === 'Очередь' && item.page === 'queue'))
  assert.equal(SETTINGS_NAV.some(item => item.id === 'queue-orchestrator' || item.page === 'queue-orchestrator'), false)

  const { queueAgentDefaultFromSettings } = load('client/src/features/tasks/utils/queue-status.ts')
  assert.deepEqual(plain(queueAgentDefaultFromSettings({ queue_agent_id: 'queue', queue_agent_model: 'queue-model', queue_agent_effort: 'high' })),
    { agentId: 'queue', model: 'queue-model', effort: 'high' })
  assert.equal(queueAgentDefaultFromSettings({ queue_agent_id: '', queue_agent_model: 'model' }), null)

  const Component = load('client/src/features/projects/components/GitAgentFields.vue').default
  const emitted = []
  const state = reactive({ value: {} })
  const root = document.createElement('div')
  document.body.append(root)
  const app = createApp({ render: () => h(Component, {
    kind: 'queue', modelValue: state.value, inherited: {}, fallback: 'Агент по умолчанию',
    'onUpdate:modelValue': value => { state.value = value; emitted.push(value) },
  }) })
  app.mount(root)
  await flush()
  try {
    assert.match(root.textContent, /Агент для выполнения в очереди/)
    assert.match(root.textContent, /Подставляется в блок «Добавить в очередь»/)
    const agent = root.querySelector('select')
    agent.querySelector('option[value="queue"]').selected = true
    agent.dispatchEvent(new window.Event('change'))
    await flush()
    assert.deepEqual(plain(emitted.at(-1)), { queue_agent_id: 'queue', queue_agent_model: '', queue_agent_effort: '' })
    const model = root.querySelector('select[data-prefix="Модель"]')
    assert.ok(model)
    model.querySelector('option[value="queue-model"]').selected = true
    model.dispatchEvent(new window.Event('change'))
    await flush()
    assert.deepEqual(plain(emitted.at(-1)), { queue_agent_id: 'queue', queue_agent_model: 'queue-model', queue_agent_effort: '' })
  } finally {
    app.unmount()
    root.remove()
  }
})
