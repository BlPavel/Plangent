const test = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const Module = require('node:module')
const { window } = require('linkedom').parseHTML('<html><body><div id="app"></div></body></html>')
for (const key of ['window', 'document', 'HTMLElement', 'SVGElement', 'Element', 'Node', 'Document', 'ShadowRoot', 'Event']) global[key] = window[key]
Object.defineProperty(window.HTMLElement.prototype, Symbol.toStringTag, { value: 'HTMLElement' })
global.getComputedStyle = window.getComputedStyle = () => ({
  transitionDelay: '0s', transitionDuration: '0s', animationDelay: '0s', animationDuration: '0s',
  getPropertyValue: () => '',
})
global.requestAnimationFrame = callback => setTimeout(callback, 0)
global.cancelAnimationFrame = clearTimeout
const { createApp, h, reactive, nextTick } = require('vue')
const { build } = require('esbuild')
const { parse, compileScript } = require('@vue/compiler-sfc')

const compiled = (async () => {
  const bundle = await build({
    stdin: { contents: `export { default as MessageMarkdown } from './client/src/shared/markdown/MessageMarkdown.vue'`, resolveDir: process.cwd(), loader: 'ts' },
    bundle: true, write: false, platform: 'node', format: 'cjs', external: ['vue'], loader: { '.css': 'empty' },
    plugins: [{
      name: 'vue-test',
      setup(build) {
        build.onResolve({ filter: /^mermaid$/ }, () => ({ path: 'mermaid', namespace: 'mermaid-mock' }))
        build.onLoad({ filter: /.*/, namespace: 'mermaid-mock' }, () => ({
          contents: `export default {
            initialize() {},
            async render(id, source) { return globalThis.__mermaidRender(id, source) },
          }`, loader: 'js',
        }))
        build.onLoad({ filter: /\.vue$/ }, args => {
          const { descriptor } = parse(fs.readFileSync(args.path, 'utf8'), { filename: args.path })
          const contents = compileScript(descriptor, { id: args.path, inlineTemplate: true }).content
          return { contents, loader: 'ts', resolveDir: path.dirname(args.path) }
        })
      },
    }],
  })
  const mod = new Module(path.resolve('scripts/.markdown-render-test.cjs'), module)
  mod.filename = mod.id
  mod.paths = module.paths
  mod._compile(bundle.outputFiles[0].text, mod.filename)
  return mod.exports
})()

function mount(Component, props) {
  const host = document.createElement('div')
  document.body.append(host)
  const state = reactive(props)
  const app = createApp({ render: () => h(Component, state) })
  app.mount(host)
  return { host, state, unmount() { app.unmount(); host.remove() } }
}
const flush = async () => { await nextTick(); await nextTick() }
const wait = ms => new Promise(resolve => setTimeout(resolve, ms))

test('smooth=false renders text changes immediately', async () => {
  const { MessageMarkdown } = await compiled
  const view = mount(MessageMarkdown, { text: 'First', smooth: false })
  try {
    view.state.text = 'First and second'
    await flush()
    assert.match(view.host.textContent, /First and second/)
  } finally { view.unmount() }
})

test('Mermaid keeps rendered diagrams stable while Markdown changes and updates after a pause', async () => {
  const { MessageMarkdown } = await compiled
  const calls = []
  let fail = false
  globalThis.__mermaidRender = async (id, source) => {
    calls.push({ id, source })
    if (fail) throw new Error('bad diagram')
    return { svg: `<svg data-render="${id}"><text>${source}</text></svg>` }
  }
  const diagram = 'flowchart TD\n  A --> B'
  const doc = (title, code) => `# ${title}\n\n\`\`\`mermaid\n${code}\n\`\`\`\n\nTail`
  const view = mount(MessageMarkdown, { text: doc('One', diagram), smooth: false })
  try {
    await wait(40)
    await flush()
    const block = () => view.host.querySelector('.mermaid-block')
    assert.equal(block().dataset.mermaid, 'done')
    assert.equal(block().querySelector('svg').getAttribute('data-render'), 'mermaid-1')
    assert.equal(calls.length, 1)

    // Editing text around the diagram must not collapse the diagram back to source or redraw it.
    view.state.text = doc('Two', diagram)
    await flush()
    assert.equal(block().dataset.mermaid, 'done')
    assert.ok(block().querySelector('svg'))
    assert.equal(block().querySelector('pre'), null)
    await wait(40)
    await flush()
    assert.equal(calls.length, 1, 'unchanged diagram is reused')

    // While new Mermaid source is being typed, the previous diagram stays visible.
    const changed = 'flowchart TD\n  A --> C'
    view.state.text = doc('Two', changed)
    await flush()
    assert.equal(block().dataset.mermaid, 'stale')
    assert.equal(block().querySelector('svg').getAttribute('data-render'), 'mermaid-1')
    assert.equal(block().querySelector('pre'), null)
    await wait(240)
    await flush()
    assert.equal(block().dataset.mermaid, 'done')
    assert.equal(block().querySelector('svg').getAttribute('data-render'), 'mermaid-2')
    assert.match(calls.at(-1).source, /A --> C/)

    // Invalid code keeps the last good diagram with an explanation instead of flashing source.
    fail = true
    view.state.text = doc('Two', 'flowchart TD\n  broken')
    await flush()
    await wait(240)
    await flush()
    assert.equal(block().dataset.mermaid, 'stale')
    assert.equal(block().querySelector('svg').getAttribute('data-render'), 'mermaid-2')
    assert.match(block().querySelector('.mermaid-error').textContent, /Ошибка схемы Mermaid: bad diagram/)

    // Fixing the code replaces the diagram and removes the error.
    fail = false
    view.state.text = doc('Two', 'flowchart TD\n  A --> D')
    await flush()
    await wait(240)
    await flush()
    assert.equal(block().dataset.mermaid, 'done')
    assert.equal(block().querySelector('.mermaid-error'), null)
    assert.match(calls.at(-1).source, /A --> D/)
  } finally {
    delete globalThis.__mermaidRender
    view.unmount()
  }
})
