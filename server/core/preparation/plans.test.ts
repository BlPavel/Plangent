import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import vm from 'node:vm';
import { createRequire } from 'node:module';
import ts from 'typescript';
import type { PlanSaved } from './plan-events';

const nodeRequire = createRequire(__filename);

// Keep the real save/read policy with an isolated repository; no application database or Git.
function fixture() {
  const rows = new Map<string, Record<string, unknown>>();
  const events: PlanSaved[] = [];
  const queries = {
    rowSelectPlans: (taskId: string) => [...rows.values()].filter(p => p.task_id === taskId).sort((a, b) => Number(b.version) - Number(a.version))[0],
    rowSelectPlans2: (id: string) => rows.get(id),
    createPlanInsertPlans: (id: string, task_id: string, content: string, version: number, session_id: string | null, author: string) =>
      rows.set(id, { id, task_id, content, version, session_id, author }),
    updatePlanUpdatePlans: (content: string, session_id: string | null, author: string, id: string) => {
      const row = rows.get(id);
      if (row) rows.set(id, { ...row, content, session_id, author });
    },
  };
  const module = { exports: {} as typeof import('./plans') };
  const source = ts.transpileModule(fs.readFileSync(path.join(__dirname, 'plans.ts'), 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
  }).outputText;
  const load = (name: string) => {
    if (name === '../../infrastructure/db/repositories/preparation/plans') return queries;
    if (name === './plan-events') return { emitPlanSaved: (event: PlanSaved) => events.push(event) };
    if (name === '../projects') return { getProject: () => null, groupMembers: () => [] };
    if (name === '../tasks') return { getTask: () => null, listMultitaskRepoRecords: () => [] };
    if (name === '../../models/domain-error') return { DomainError: class DomainError extends Error { constructor(message: string, public status = 400) { super(message); } } };
    return nodeRequire(name);
  };
  vm.runInThisContext('(function(require, module, exports) {' + source + '\n})')(load, module, module.exports);
  return { ...module.exports, events };
}

test('manual plan creation and edits persist selectable step ids before notifying consumers', () => {
  const plans = fixture();
  const created = plans.createPlan({ task_id: 'task', content: '- [ ] First\n- [ ] (p7) Kept\n- [x]  (p2) Done\n- [ ] Last' });
  const ids = (content: string) => plans.parsePlanSteps(content).map(s => s.id);
  assert.deepEqual(ids(created.content), ['p8', 'p7', 'p2', 'p9']);
  assert.equal(plans.getLatestPlan('task')!.content, created.content);
  assert.equal(plans.events[0].content, created.content);

  const edited = plans.updatePlan(created.id, created.content + '\n- [ ] Added')!;
  assert.deepEqual(ids(edited.content), ['p8', 'p7', 'p2', 'p9', 'p10']);
  assert.equal(plans.getPlan(created.id)!.content, edited.content);
  assert.equal(plans.events.at(-1)!.content, edited.content);
  assert.equal(edited.author, 'developer');
  assert.equal(edited.session_id, null);
  assert.equal(plans.parsePlanSteps(edited.content)[2].done, true);

  const count = plans.events.length;
  assert.equal(plans.updatePlan(created.id, edited.content)!.content, edited.content);
  assert.equal(plans.events.length, count, 'saving again keeps ids stable and emits no spurious content change');
  assert.equal(plans.updatePlan(created.id, '')!.content, '', 'an empty plan can still be saved');
});

test('numbering is idempotent for existing ids with extra whitespace', () => {
  const { assignMissingIds } = fixture();
  const content = '- [ ]   (p1) First\n  - [x]  (p8) Done\n- [ ] (custom) Existing';
  assert.deepEqual(assignMissingIds(content), { content, changed: false });
  const numbered = assignMissingIds(content + '\n- [ ] New');
  assert.ok(numbered.content.endsWith('- [ ] (p9) New'));
  assert.deepEqual(assignMissingIds(numbered.content), { content: numbered.content, changed: false });
});

test('step completion only changes an existing checkbox', () => {
  const { setStepDone } = fixture();
  const { plan } = nodeRequire('../../../tests/fixtures/transitions.json') as {
    plan: { content: string; index: number; done: boolean; expected: string }[];
  };
  for (const row of plan) {
    assert.equal(setStepDone(row.content, row.index, row.done), row.expected, JSON.stringify(row));
  }
});

test('@repo tags are parsed from headings and step lines together with @parallel and (pN)', () => {
  const plans = fixture();
  const content = [
    '## Repository A @repo:repo-a',
    '- [ ] (p1) Implement endpoint @parallel:api',
    '- [ ] Plain step @repo:repo-b @parallel:ui',
    '- [x] (p2) Shared work @parallel:ui @repo:repo-a',
    '## Repository B @repo:repo-b',
    '- [ ] Another step',
    '## No repository heading',
    '- [ ] (p3) Orphan step @parallel:group',
  ].join('\n');
  const steps = plans.parsePlanSteps(content);
  assert.deepEqual(steps.map((step: { text: string; id?: string; done: boolean; repoKey?: string; parallelGroup?: string }) => ({
    text: step.text, id: step.id, done: step.done, repoKey: step.repoKey, parallelGroup: step.parallelGroup,
  })), [
    { text: 'Implement endpoint', id: 'p1', done: false, repoKey: 'repo-a', parallelGroup: 'api' },
    { text: 'Plain step', id: undefined, done: false, repoKey: 'repo-b', parallelGroup: 'ui' },
    { text: 'Shared work', id: 'p2', done: true, repoKey: 'repo-a', parallelGroup: 'ui' },
    { text: 'Another step', id: undefined, done: false, repoKey: 'repo-b', parallelGroup: undefined },
    { text: 'Orphan step', id: 'p3', done: false, repoKey: undefined, parallelGroup: 'group' },
  ]);

  const assigned = plans.assignMissingIds('- [ ] Step text @repo:repo-a');
  assert.equal(assigned.content, '- [ ] (p1) Step text @repo:repo-a');
  assert.equal(plans.assignMissingIds(assigned.content).changed, false);
  const tagged = '- [ ] (p4) First @parallel:api @repo:repo-a\n- [x] Second @repo:repo-b';
  assert.equal(plans.assignMissingIds(tagged).content, '- [ ] (p4) First @parallel:api @repo:repo-a\n- [x] (p5) Second @repo:repo-b');
  assert.deepEqual(plans.renumberSteps(tagged).idMap, { p4: 'p1' });
  assert.equal(plans.renumberSteps(tagged).content, '- [ ] (p1) First @parallel:api @repo:repo-a\n- [x] (p2) Second @repo:repo-b');
  assert.equal(plans.setStepDone(tagged, 0, true), '- [x] (p4) First @parallel:api @repo:repo-a\n- [x] Second @repo:repo-b');
  const updated = plans.updatePlan(plans.createPlan({ task_id: 'task', content: tagged }).id, tagged);
  assert.equal(updated!.content, '- [ ] (p4) First @parallel:api @repo:repo-a\n- [x] (p5) Second @repo:repo-b');
  assert.deepEqual(plans.parsePlanSteps(updated!.content).map((step: { repoKey?: string; parallelGroup?: string }) => [step.repoKey, step.parallelGroup]),
    [['repo-a', 'api'], ['repo-b', undefined]]);
});
