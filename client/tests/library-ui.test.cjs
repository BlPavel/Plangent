const test = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const Module = require('node:module')
const { window } = require('linkedom').parseHTML('<html><body><div id="app"></div></body></html>')
for (const key of ['window', 'document', 'HTMLElement', 'SVGElement', 'Element', 'Node', 'Document', 'ShadowRoot']) global[key] = window[key]
global.location = { protocol: 'http:', host: 'localhost' }
let socket
global.WebSocket = class {
  constructor() { socket = this }
  close() {}
}
const { createApp, h, reactive, nextTick } = require('vue')
const { createPinia } = require('pinia')
const { build } = require('esbuild')
const { parse, compileScript, compileTemplate } = require('@vue/compiler-sfc')

const compiled = (async () => {
  const bundle = await build({
    entryPoints: [path.resolve('client/src/features/library/components/SkillsManager.vue')],
    bundle: true, write: false, platform: 'node', format: 'cjs', external: ['vue', 'pinia'],
    alias: { '@shared': path.resolve('client/src/shared'), '@core': path.resolve('client/src/core'), '@features': path.resolve('client/src/features') },
    plugins: [{ name: 'vue-test', setup(build) {
      // Scope tests exercise the real library component, store, API, and event subscription.
      build.onLoad({ filter: /features[\\/]agents[\\/]index\.ts$/ }, () => ({
        contents: 'export const useAgentsStore = () => ({ agents: [], load: async () => {} }); export const ensureAgentCli = async () => ({ installed: true, state: "done" }); export const getAgentInstallMode = async () => "ask"', loader: 'ts',
      }))
      build.onLoad({ filter: /features[\\/]projects[\\/]index\.ts$/ }, () => ({
        contents: 'export const AvailabilityField = { render: () => null }; export const useProjectsStore = () => ({ projects: [], load: async () => {}, byId: () => undefined })', loader: 'ts',
      }))
      build.onLoad({ filter: /\.vue$/ }, args => {
        if (['AppModal.vue', 'LibraryItemForm.vue'].includes(path.basename(args.path))) {
          return { contents: 'export default { render: () => null }', loader: 'ts' }
        }
        const { descriptor } = parse(fs.readFileSync(args.path, 'utf8'), { filename: args.path })
        const contents = descriptor.script || descriptor.scriptSetup
          ? compileScript(descriptor, { id: args.path, inlineTemplate: true }).content
          : compileTemplate({ source: descriptor.template.content, filename: args.path, id: args.path }).code + '\nexport default { render }'
        return { contents, loader: 'ts', resolveDir: path.dirname(args.path) }
      })
    } }],
  })
  const mod = new Module(path.resolve('scripts/.library-ui-test.cjs'), module)
  mod.filename = path.resolve('scripts/.library-ui-test.cjs')
  mod.paths = module.paths
  mod._compile(bundle.outputFiles[0].text, mod.filename)
  return mod.exports.default
})()

const item = (id, scope, type = 'skill') => ({
  id, title: id, slug: id, scope, type, enabled: true, agent_filter: [], targets: scope === 'global' ? [] : ['project-a'],
})
const response = data => ({ ok: true, status: 200, json: async () => data })
const flush = async () => { await new Promise(resolve => setImmediate(resolve)); await nextTick() }
const titles = selector => [...document.querySelectorAll(`${selector} [data-item-title]`)].map(el => el.textContent)

test('global skills and review skills exclude project items, including simultaneous project refreshes', async () => {
  const Skills = await compiled
  const requests = []
  const projectReplies = []
  global.fetch = async url => {
    const params = new URL(url, 'http://localhost').searchParams
    requests.push(params)
    const type = params.get('type') || 'skill'
    if (params.has('forProject')) return new Promise(resolve => projectReplies.push(() => resolve(response([item('project-skill', 'project')]))))
    return response(params.get('scope') === 'global' ? [item(`global-${type}`, 'global', type)] : [item('wrong-project-skill', 'project')])
  }
  const props = reactive({ allowedTypes: ['skill'] })
  const app = createApp({ render: () => h('div', [
    h('section', { id: 'global' }, h(Skills, { scope: 'global', ...props })),
    h('section', { id: 'project' }, h(Skills, { scope: 'project', projectId: 'project-a' })),
  ]) })
  app.use(createPinia())
  app.mount('#app')
  try {
    await flush()
    assert.deepEqual(titles('#global'), ['global-skill'])
    projectReplies.shift()()
    await flush()
    assert.deepEqual(titles('#project'), ['project-skill'])
    assert.deepEqual(titles('#global'), ['global-skill'], 'a late project response must not replace the settings list')
    socket.onmessage({ data: JSON.stringify({ type: 'library_changed' }) })
    await flush()
    projectReplies.shift()()
    await flush()
    assert.deepEqual(titles('#global'), ['global-skill'])
    props.allowedTypes = ['review-skill']
    await flush()
    assert.deepEqual(titles('#global'), ['global-review-skill'])
    assert.ok(requests.filter(params => !params.has('forProject')).every(params => params.get('scope') === 'global'))
  } finally { app.unmount() }
})

test('outdated skill responses cannot replace the newly selected project', async () => {
  const Skills = await compiled
  const replies = {}
  global.fetch = url => {
    const id = new URL(url, 'http://localhost').searchParams.get('forProject')
    return new Promise(resolve => { replies[id] = () => resolve(response([item(id, 'project')])) })
  }
  const props = reactive({ scope: 'project', projectId: 'project-a' })
  const app = createApp({ render: () => h(Skills, props) })
  app.use(createPinia())
  app.mount('#app')
  try {
    await flush()
    props.projectId = 'project-b'
    await flush()
    replies['project-b']()
    await flush()
    assert.deepEqual(titles('#app'), ['project-b'])
    replies['project-a']()
    await flush()
    assert.deepEqual(titles('#app'), ['project-b'])
  } finally { app.unmount() }
})

test('review library shows only MR skills', async () => {
  const Skills = await compiled
  global.fetch = async () => response([
    item('regular', 'global', 'skill'), item('mr-review', 'global', 'review-skill'),
    item('plan-review', 'global', 'plan-review-instruction'), item('main', 'global', 'main'),
  ])
  const app = createApp({ render: () => h(Skills, { scope: 'global', allowedTypes: ['review-skill'] }) })
  app.use(createPinia()); app.mount('#app')
  try {
    await flush()
    assert.deepEqual(titles('#app'), ['mr-review'])
  } finally { app.unmount() }
})

test('library proposal card preserves its behaviour on the shared proposal card', async () => {
  const { loader } = require('./client-test-loader.cjs')
  const proposals = reactive({
    'proposal-1': {
      id: 'proposal-1', session_id: 'session-1', project_id: 'project-a', scope: 'project',
      action: 'update', type: 'skill', title: 'Новый заголовок', slug: 'my-skill',
      description: 'Новое описание', content: 'new line', base_content: 'old line',
      frontmatter: {}, targets: ['project-a'], own_only: [], status: 'pending',
      explanation: 'Почему меняем',
      snapshot: { title: 'Старый заголовок', description: 'Старое описание', content: 'old line', scope: 'project', targets: ['project-a'], frontmatter: {} },
      created_at: '2026-12-29T00:00:00.000Z',
    },
  })
  const calls = []
  const library = {
    proposals,
    applyProposal: async (id, availability) => { calls.push(['apply', id, availability]); return { id: 'my-skill' } },
    rejectProposal: async id => { calls.push(['reject', id]); proposals['proposal-1'] = { ...proposals['proposal-1'], status: 'rejected' } },
  }
  const toasts = []
  const mocks = {
    '@core/stores/app': { useAppStore: () => ({ toast: (text, tone) => toasts.push([text, tone]) }) },
    '@features/projects': {
      AvailabilityField: { name: 'AvailabilityField', props: ['modelValue', 'within', 'label'], render() { return h('div', { class: 'availability' }) } },
      useProjectsStore: () => ({ byId: id => id === 'project-a' ? { id: 'project-a', name: 'A', kind: 'project', group_id: null } : undefined }),
    },
    '../stores/library': { useLibraryStore: () => library },
    '@shared/code-viewer': {
      CodeView: { name: 'CodeView', props: ['file', 'hunks', 'mode'], render() { return h('div', { 'data-code-view': '' }) } },
      diffLines: (before, after) => [{ kind: 'del', text: before }, { kind: 'add', text: after }],
      diffTextHunks: () => [],
    },
  }
  const load = loader(mocks, {})
  const actual = {
    AppProposalCard: load('client/src/shared/ui/AppProposalCard.vue').default,
    AppItemCard: load('client/src/shared/ui/AppItemCard.vue').default,
    AppButton: load('client/src/shared/ui/AppButton.vue').default,
  }
  mocks['@shared/ui'] = actual
  mocks['@shared/ui/AppButton.vue'] = actual.AppButton
  const ProposalCard = load('client/src/features/library/components/ProposalCard.vue').default
  const host = document.createElement('div')
  document.body.append(host)
  const discussed = []
  const app = createApp({ render: () => h(ProposalCard, { proposalId: 'proposal-1', onDiscuss: text => discussed.push(text) }) })
  app.mount(host)
  try {
    await flush()
    assert.match(host.querySelector('[data-item-title]').textContent, /Изменение скилла.*Новый заголовок.*my-skill/)
    assert.equal(host.querySelector('[data-proposal-status]').textContent.trim(), 'ждёт решения')
    assert.equal(host.querySelector('[data-proposal-state]'), null)
    assert.equal(host.querySelector('.explanation').textContent, 'Почему меняем')
    const fields = [...host.querySelectorAll('.field')]
    assert.ok(fields.some(field => field.textContent.includes('Старый заголовок') && field.textContent.includes('Новый заголовок')))
    assert.ok(fields.some(field => field.textContent.includes('Старое описание') && field.textContent.includes('Новое описание')))
    assert.ok(host.querySelector('details.diff summary').textContent.includes('Изменения'))

    host.querySelector('[data-action="discuss"]').click()
    assert.deepEqual(discussed, ['По предложению «my-skill»: '])

    host.querySelector('[data-action="apply"]').click()
    await flush()
    assert.deepEqual(calls[0], ['apply', 'proposal-1', undefined])
    assert.deepEqual(toasts, [['Изменение скилла «Новый заголовок» применено', 'success']])

    host.querySelector('[data-action="reject"]').click()
    await flush()
    assert.deepEqual(calls[1], ['reject', 'proposal-1'])
    assert.equal(host.querySelector('[data-proposal-status]').textContent.trim(), 'отклонено')
    assert.equal(host.querySelector('[data-proposal-state="rejected"]').textContent.trim(), 'Отклонено, библиотека не менялась.')
    assert.equal(host.querySelector('[data-action="apply"]'), null)
  } finally {
    app.unmount()
    host.remove()
  }
})

test('project instruction elements expose a review skill tab and its settings', async () => {
  const Skills = await compiled
  const items = [item('regular', 'project'), { ...item('architecture', 'project', 'review-skill'), slug: 'review_internal_id', description: 'Этот скилл никогда не вызывается' }]
  global.fetch = async url => {
    const type = new URL(url, 'http://localhost').searchParams.get('type')
    return response(type ? items.filter(entry => entry.type === type) : items)
  }
  const app = createApp({ render: () => h(Skills, { scope: 'project', projectId: 'project-a' }, {
    settings: ({ type }) => type === 'review-skill' ? h('span', { id: 'review-default' }) : null,
  }) })
  app.use(createPinia()); app.mount('#app')
  try {
    await flush()
    assert.deepEqual(titles('#app'), ['regular', 'architecture'])
    const tabs = [...document.querySelectorAll('#app [role=tab]')]
    assert.deepEqual(tabs.map(tab => tab.textContent.trim()), ['Все', 'Главный файл', 'Скиллы', 'Скиллы ревью', 'Команды'])
    tabs[3].click()
    await flush()
    assert.deepEqual(titles('#app'), ['architecture'])
    assert.doesNotMatch(document.querySelector('#app').textContent, /review_internal_id|никогда не вызывается/)
    assert.ok(document.querySelector('#review-default'))
  } finally { app.unmount() }
})
