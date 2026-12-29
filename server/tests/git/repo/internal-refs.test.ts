import '../../../core-services';
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import path from 'node:path';
import {
  branches,
  GitOperationError,
  treeChanges,
  updateInternalRef,
} from '../../../infrastructure/git/operations';
import { createTestRepository } from '../../support/git';

test('internal refs stay out of branches, diff from base and delete by prefix', async t => {
  const { root, git, dispose } = createTestRepository();
  t.after(dispose);
  await fs.writeFile(path.join(root, 'file.txt'), 'base\n');
  git('add', '-A');
  git('commit', '-q', '-m', 'base');
  const base = git('rev-parse', 'HEAD');
  await fs.writeFile(path.join(root, 'file.txt'), 'alternative\n');
  git('add', '-A');
  git('commit', '-q', '-m', 'alternative');
  const alternative = git('rev-parse', 'HEAD');

  const altRef = 'refs/plangent/iterative/task-42/alt-1';
  const siblingRef = 'refs/plangent/iterative/task-420/alt-1';
  await updateInternalRef(root, { update: { name: altRef, target: alternative } });
  await updateInternalRef(root, { update: { name: siblingRef, target: base } });
  assert.equal(git('rev-parse', altRef), alternative);

  const list = await branches(root);
  assert.ok(list.some(branch => branch.name === 'main'));
  assert.ok(!list.some(branch => branch.ref === altRef || branch.ref === siblingRef));
  assert.ok(!list.some(branch => branch.name.includes('alt-1')));

  const diff = await treeChanges(root, base, altRef);
  assert.ok(diff.changes.some(change => change.path === 'file.txt' && change.status === 'M'));
  assert.deepEqual(diff.stats['file.txt'], { added: 1, deleted: 1 });

  await updateInternalRef(root, { deletePrefix: { prefix: 'refs/plangent/iterative/task-42/' } });
  assert.throws(() => git('rev-parse', '--verify', altRef));
  assert.equal(git('rev-parse', siblingRef), base);
  assert.ok((await branches(root)).some(branch => branch.name === 'main'));

  await updateInternalRef(root, { delete: { name: siblingRef } });
  assert.throws(() => git('rev-parse', '--verify', siblingRef));
  assert.equal(git('for-each-ref', '--format=%(refname)', 'refs/plangent'), '');

  await assert.rejects(
    updateInternalRef(root, { update: { name: 'refs/heads/main', target: base } }),
    (error: unknown) => error instanceof GitOperationError && error.code === 'invalid_input',
  );
  await assert.rejects(
    updateInternalRef(root, { deletePrefix: { prefix: 'refs/plangent/iterative/../heads/' } }),
    (error: unknown) => error instanceof GitOperationError && error.code === 'invalid_input',
  );
  assert.equal(git('rev-parse', 'refs/heads/main'), alternative);
});
