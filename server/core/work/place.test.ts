// @ts-nocheck -- This VM fixture deliberately supplies partial JavaScript module mocks.
import { test } from 'node:test'
import { createRequire } from 'node:module'
const nodeRequire = createRequire(__filename)
const assert = nodeRequire('node:assert/strict')
const fs = nodeRequire('node:fs')
const vm = nodeRequire('node:vm')
const ts = nodeRequire('typescript')

function load() {
  const mocks = {
    '../tasks': { getTask: () => null, updateTask: () => null },
    '../settings': { effectiveGitSettings: () => ({ values: { base_branch: 'main' } }) },
    '../workspaces': { createWorkspace: async () => {}, assertTaskWorkspaceReady: () => {} },
    '../git': { captureTaskBaseCommit: async () => {} },
    '../../infrastructure/git/operations': { repositoryInfo: async () => null },
    '../shared': { broadcast: () => {} },
    '../../models/domain-error': { DomainError: Error },
    './start': { prepareWork: async () => {} },
    './main-folder': { mainFolderWork: () => null },
  }
  const exports = {}
  const code = ts.transpileModule(fs.readFileSync('server/core/work/place.ts', 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
  }).outputText
  vm.runInNewContext(code, { exports, require: name => mocks[name] ?? nodeRequire(name) })
  return exports
}

test('a new work place keeps the chosen local or origin base branch reference', async () => {
  const { readWorkPlace } = load()
  const project = { id: 'project', kind: 'project', repo_path: '/mock' }
  for (const base of ['feature/current', 'origin/feature/current']) {
    const place = await readWorkPlace(project, { place: 'new', branch_name: 'feature/new', base_branch: base })
    assert.equal(place.place, 'new')
    assert.equal(place.baseBranch, base)
  }
})
