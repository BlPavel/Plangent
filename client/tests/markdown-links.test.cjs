const test = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const Module = require('node:module')
const { window } = require('linkedom').parseHTML('<html><body><div id="app"></div></body></html>')
for (const key of ['window', 'document', 'HTMLElement', 'SVGElement', 'Element', 'Node', 'Document', 'ShadowRoot']) global[key] = window[key]
Object.defineProperty(window.HTMLElement.prototype, Symbol.toStringTag, { value: 'HTMLElement' })
global.requestAnimationFrame = callback => setTimeout(callback, 0)
global.cancelAnimationFrame = clearTimeout
const { createApp, h, reactive } = require('vue')
const { createPinia, setActivePinia } = require('pinia')
const { build } = require('esbuild')
const { parse, compileScript } = require('@vue/compiler-sfc')
const { loader } = require('./client-test-loader.cjs')

const plain = value => JSON.parse(JSON.stringify(value))

test('Markdown links classify URLs as external and resolve project file paths with lines', () => {
  const { resolveCodeLink } = loader({}, { URL })('client/src/features/code/utils/links.ts')
  const root = 'D:\\projects\\Plangent'

  assert.deepEqual(plain(resolveCodeLink('https://example.com/a.ts', root)), { kind: 'external' })
  assert.deepEqual(plain(resolveCodeLink('mailto:dev@example.com', root)), { kind: 'external' })
  assert.deepEqual(plain(resolveCodeLink('//cdn.example.com/a.js', root)), { kind: 'external' })
  assert.deepEqual(plain(resolveCodeLink('#section', root)), { kind: 'external' })

  assert.deepEqual(plain(resolveCodeLink('src/app.ts', root)), { kind: 'file', path: 'src/app.ts', line: null })
  assert.deepEqual(plain(resolveCodeLink('./src/app.ts#L12', root)), { kind: 'file', path: 'src/app.ts', line: 12 })
  assert.deepEqual(plain(resolveCodeLink('src/app.ts#L12-L20', root)), { kind: 'file', path: 'src/app.ts', line: 12 })
  assert.deepEqual(plain(resolveCodeLink('src/app.ts:12:5', root)), { kind: 'file', path: 'src/app.ts', line: 12 })
  assert.deepEqual(plain(resolveCodeLink('src/my%20file.ts', root)), { kind: 'file', path: 'src/my file.ts', line: null })
  assert.deepEqual(plain(resolveCodeLink('src/app.ts?line=7', root)), { kind: 'file', path: 'src/app.ts', line: 7 })

  assert.deepEqual(plain(resolveCodeLink('D:\\projects\\Plangent\\src\\app.ts:4', root)), { kind: 'file', path: 'src/app.ts', line: 4 })
  assert.deepEqual(plain(resolveCodeLink('D:%5Cprojects%5CPlangent%5Csrc%5Capp.ts:4', root)), { kind: 'file', path: 'src/app.ts', line: 4 })
  assert.deepEqual(plain(resolveCodeLink('/D:/projects/Plangent/src/app.ts:5', root)), { kind: 'file', path: 'src/app.ts', line: 5 })
  assert.deepEqual(plain(resolveCodeLink('d:/projects/plangent/src/app.ts#L9', root)), { kind: 'file', path: 'src/app.ts', line: 9 })
  assert.deepEqual(plain(resolveCodeLink('file:///D:/projects/Plangent/src/app.ts#L3', root)), { kind: 'file', path: 'src/app.ts', line: 3 })
  assert.deepEqual(plain(resolveCodeLink('file:///Users/me/repo/src/a.ts:6', '/Users/me/repo')), { kind: 'file', path: 'src/a.ts', line: 6 })

  assert.equal(resolveCodeLink('D:\\projects\\Other\\a.ts', root).kind, 'outside')
  assert.equal(resolveCodeLink('../../secret.ts', root).kind, 'outside')
  assert.equal(resolveCodeLink('file:///D:/projects/Plangent/../Other/a.ts', root).kind, 'outside')

  assert.deepEqual(plain(resolveCodeLink('../CONTRACTS.md', root, 'docs/server/ARCHITECTURE.md')), { kind: 'file', path: 'docs/CONTRACTS.md', line: null })
  assert.deepEqual(plain(resolveCodeLink('./index.ts', root, 'src/feature/View.ts')), { kind: 'file', path: 'src/feature/index.ts', line: null })
})

test('code link requests are taken once and forgotten with their project or workspace', () => {
  setActivePinia(createPinia())
  const { useCodeLinkStore } = loader()('client/src/features/code/stores/links.ts')
  const store = useCodeLinkStore()
  store.request('p', null, { path: 'a.ts', line: 12 })
  assert.equal(store.peek('p', null).path, 'a.ts')
  assert.equal(store.peek('p', null).mode, 'file')
  assert.equal(store.take('p', null, 999), null, 'a newer request id cannot take an older request')
  assert.deepEqual(plain(store.take('p', null)), { id: 1, projectId: 'p', workspaceId: null, path: 'a.ts', line: 12, mode: 'file' })
  assert.equal(store.peek('p', null), null)
  store.request('p', 'w1', { path: 'b.ts', mode: 'diff' })
  store.request('p', 'w2', { path: 'c.ts' })
  store.forgetWorkspace('w1')
  assert.equal(store.peek('p', 'w1'), null)
  assert.equal(store.peek('p', 'w2').path, 'c.ts')
  store.forgetProject('p')
  assert.equal(store.peek('p', 'w2'), null)
})

const compiled = (async () => {
  const bundle = await build({
    stdin: {
      contents: `
        export { default as MessageMarkdown } from './client/src/shared/markdown/MessageMarkdown.vue'
        export { MarkdownLinkHandlerKey } from './client/src/shared/markdown/markdownLinks'
      `, resolveDir: process.cwd(), loader: 'ts',
    },
    bundle: true, write: false, platform: 'node', format: 'cjs', external: ['vue', 'mermaid'], loader: { '.css': 'empty' },
    plugins: [{
      name: 'vue-test',
      setup(build) {
        build.onLoad({ filter: /\.vue$/ }, args => {
          const { descriptor } = parse(fs.readFileSync(args.path, 'utf8'), { filename: args.path })
          const contents = compileScript(descriptor, { id: args.path, inlineTemplate: true }).content
          return { contents, loader: 'ts', resolveDir: path.dirname(args.path) }
        })
      },
    }],
  })
  const mod = new Module(path.resolve('scripts/.markdown-links-test.cjs'), module)
  mod.filename = mod.id
  mod.paths = module.paths
  mod._compile(bundle.outputFiles[0].text, mod.filename)
  return mod.exports
})()

function mount(Component, props, provide) {
  const host = document.createElement('div')
  document.body.append(host)
  const state = reactive(props)
  const app = createApp({ render: () => h(Component, state) })
  provide?.(app)
  app.mount(host)
  return { host, state, unmount() { app.unmount(); host.remove() } }
}
function click(anchor) {
  const event = new window.Event('click', { bubbles: true, cancelable: true })
  anchor.dispatchEvent(event)
  return event.defaultPrevented
}

test('Markdown link clicks are consumed when the app handles them and stay normal for external URLs', async () => {
  const { MessageMarkdown, MarkdownLinkHandlerKey } = await compiled
  const { resolveCodeLink } = loader({}, { URL })('client/src/features/code/utils/links.ts')
  const opened = []
  const view = mount(MessageMarkdown, {
    text: '[code](src/app.ts#L12) [site](https://example.com) [outside](../../../secret.ts) [docs](../CONTRACTS.md)',
    basePath: 'docs/server/ARCHITECTURE.md',
  }, app => app.provide(MarkdownLinkHandlerKey, (href, basePath) => {
    const target = resolveCodeLink(href, 'D:\\projects\\Plangent', basePath)
    if (target.kind === 'external') return false
    opened.push(target)
    return true
  }))
  try {
    const anchors = [...view.host.querySelectorAll('a')]
    assert.equal(anchors.length, 4)
    assert.equal(click(anchors[0]), true)
    assert.equal(click(anchors[1]), false, 'external links keep the browser default')
    assert.equal(click(anchors[2]), true)
    assert.equal(click(anchors[3]), true)
    assert.deepEqual(plain(opened), [
      { kind: 'file', path: 'docs/server/src/app.ts', line: 12 },
      { kind: 'outside', path: '../../../secret.ts', line: null },
      { kind: 'file', path: 'docs/CONTRACTS.md', line: null },
    ])
  } finally { view.unmount() }
})
