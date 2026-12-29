import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import path from 'node:path';
import {
  CheckpointManager,
  cleanupRefs,
  createCheckpoint,
  diffAlternative,
  revertToCheckpoint,
  saveAlternative,
  squashAndCleanup,
  switchToAlternative,
} from '../../core/execution/iterative/checkpoints';
import { DomainError } from '../../models/domain-error';
import { createTestRepository } from '../support/git';

test('checkpoint manager stacks, reverts untracked files, switches alternatives and squashes refs', async t => {
  const { root, git, dispose } = createTestRepository();
  t.after(dispose);
  git('config', 'core.autocrlf', 'false');

  await fs.mkdir(path.join(root, 'src'), { recursive: true });
  await fs.writeFile(path.join(root, 'src', 'app.txt'), 'base\n');
  git('add', '-A');
  git('commit', '-q', '-m', 'base');
  const base = git('rev-parse', 'HEAD');

  // #1: tracked edit plus a new untracked file become one internal checkpoint.
  await fs.writeFile(path.join(root, 'src', 'app.txt'), 'v1\n');
  await fs.writeFile(path.join(root, 'src', 'new1.txt'), 'new one\n');
  const sha1 = await createCheckpoint(root, 1, 'first improvement');
  assert.notEqual(sha1, base);
  assert.equal(git('rev-parse', 'HEAD'), sha1);
  assert.equal(git('rev-parse', 'HEAD~1'), base);
  assert.equal(git('show', `${sha1}:src/new1.txt`), 'new one');
  assert.ok(git('log', '-1', '--format=%B', sha1).includes('first improvement'));
  assert.equal(git('status', '--porcelain'), '');

  // #2: stacking on top of #1.
  await fs.writeFile(path.join(root, 'src', 'app.txt'), 'v2\n');
  await fs.writeFile(path.join(root, 'src', 'new2.txt'), 'new two\n');
  const sha2 = await createCheckpoint(root, 2, 'second improvement');
  assert.notEqual(sha2, sha1);
  assert.equal(git('rev-parse', 'HEAD'), sha2);
  assert.equal(git('rev-parse', 'HEAD~1'), sha1);
  assert.equal(git('rev-parse', 'HEAD~2'), base);

  // #3: revert discards tracked edits, staged additions and untracked files.
  await fs.writeFile(path.join(root, 'src', 'app.txt'), 'v3-broken\n');
  await fs.writeFile(path.join(root, 'src', 'staged.txt'), 'staged\n');
  git('add', 'src/staged.txt');
  await fs.writeFile(path.join(root, 'src', 'untracked3.txt'), 'untracked\n');
  await revertToCheckpoint(root, sha2);
  assert.equal(git('rev-parse', 'HEAD'), sha2);
  assert.equal(await fs.readFile(path.join(root, 'src', 'app.txt'), 'utf8'), 'v2\n');
  await assert.rejects(fs.access(path.join(root, 'src', 'staged.txt')));
  await assert.rejects(fs.access(path.join(root, 'src', 'untracked3.txt')));
  assert.equal(git('status', '--porcelain'), '');

  // Save a viable alternative #4, then return the branch to the best checkpoint.
  await fs.writeFile(path.join(root, 'src', 'app.txt'), 'alt-v4\n');
  await fs.writeFile(path.join(root, 'src', 'alt4.txt'), 'alt four\n');
  assert.equal(typeof CheckpointManager.saveAlternative, 'function');
  const saved = await saveAlternative(root, 'task-42', 4, 'alternative four');
  assert.equal(saved.ref, 'refs/plangent/iterative/task-42/alt-4');
  assert.equal(git('rev-parse', saved.ref), saved.sha);
  assert.notEqual(saved.sha, sha2);
  await revertToCheckpoint(root, sha2);
  assert.equal(git('rev-parse', 'HEAD'), sha2);

  // Alternative diff is available from the task base.
  const diff = await diffAlternative(root, base, saved.ref);
  const appDiff = diff.find(file => file.path === 'src/app.txt');
  const altDiff = diff.find(file => file.path === 'src/alt4.txt');
  assert.ok(appDiff, 'expected src/app.txt in alternative diff');
  assert.ok(altDiff, 'expected src/alt4.txt in alternative diff');
  assert.ok(appDiff.additions >= 1 && appDiff.deletions >= 1);
  assert.ok(appDiff.patch.includes('alt-v4'));
  assert.ok(altDiff.patch.includes('alt four'));

  // Dirty worktree refuses switching with 409 before touching anything.
  await fs.writeFile(path.join(root, 'src', 'app.txt'), 'dirty\n');
  await assert.rejects(
    switchToAlternative(root, 'task-42', saved.ref, { iterationNumber: 2, altRef: null }),
    (error: unknown) => error instanceof DomainError && error.status === 409,
  );
  assert.equal(git('rev-parse', 'HEAD'), sha2);
  await revertToCheckpoint(root, sha2);

  // Switching preserves the current best in preservedRef under one lock.
  const preservedRef = 'refs/plangent/iterative/task-42/alt-2';
  const switched = await switchToAlternative(root, 'task-42', saved.ref, { iterationNumber: 2, altRef: null });
  assert.equal(switched.newHeadSha, saved.sha);
  assert.equal(switched.preservedRef, preservedRef);
  assert.equal(git('rev-parse', preservedRef), sha2);
  assert.equal(git('rev-parse', 'HEAD'), saved.sha);
  assert.equal(await fs.readFile(path.join(root, 'src', 'app.txt'), 'utf8'), 'alt-v4\n');

  // Switching back to the preserved ref does not overwrite an already saved alternative.
  const switchedBack = await switchToAlternative(root, 'task-42', preservedRef, { iterationNumber: 4, altRef: saved.ref });
  assert.equal(switchedBack.newHeadSha, sha2);
  assert.equal(switchedBack.preservedRef, undefined);
  assert.equal(git('rev-parse', 'HEAD'), sha2);
  assert.equal(await fs.readFile(path.join(root, 'src', 'app.txt'), 'utf8'), 'v2\n');
  await assert.rejects(fs.access(path.join(root, 'src', 'alt4.txt')));

  // Continue stacking and squash all checkpoints since the base into one clean commit.
  await fs.writeFile(path.join(root, 'src', 'app.txt'), 'v5\n');
  const sha5 = await createCheckpoint(root, 5, 'third accepted');
  assert.equal(git('rev-parse', 'HEAD'), sha5);
  const squashed = await squashAndCleanup(root, 'task-42', base, 'Clean final change\n\nDetails body');
  assert.equal(git('rev-parse', 'HEAD'), squashed);
  assert.equal(git('rev-list', '--count', `${base}..HEAD`), '1');
  assert.equal(git('rev-parse', 'HEAD~1'), base);
  const message = git('log', '-1', '--format=%B', squashed);
  assert.ok(message.includes('Clean final change'));
  assert.ok(message.includes('Details body'));
  assert.equal(await fs.readFile(path.join(root, 'src', 'app.txt'), 'utf8'), 'v5\n');
  assert.equal(git('status', '--porcelain'), '');
  assert.equal(git('for-each-ref', '--format=%(refname)', 'refs/plangent/iterative/task-42/'), '');

  // Cleanup refs helper removes only the task namespace.
  await fs.writeFile(path.join(root, 'src', 'extra.txt'), 'extra\n');
  const extra = await saveAlternative(root, 'task-99', 1, 'other task');
  assert.equal(git('rev-parse', extra.ref), extra.sha);
  await cleanupRefs(root, 'task-99');
  assert.throws(() => git('rev-parse', '--verify', extra.ref));
  assert.equal(git('for-each-ref', '--format=%(refname)', 'refs/plangent/iterative/'), '');
});
