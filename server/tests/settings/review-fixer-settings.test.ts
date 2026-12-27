import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { defaultGitSettings, resolveGitSettings, validateGitSettings } from '../../core/settings/git-settings';

test('review and fixer settings are separate and keep legacy fixer permissions', () => {
  for (const field of ['fixer_agent_id', 'fixer_agent_model', 'fixer_agent_effort'] as const) {
    assert.equal(defaultGitSettings[field], '');
  }
  assert.equal(defaultGitSettings.fixer_agent_policy, 'allow-all');
  const resolved = resolveGitSettings(
    { review_agent_id: 'group-review', review_agent_model: 'review-model' },
    { fixer_agent_id: 'project-fixer', fixer_agent_model: 'fixer-model', fixer_agent_policy: 'ask' },
    { review_agent_id: 'global-review', fixer_agent_id: 'global-fixer' },
  );
  assert.equal(resolved.values.review_agent_id, 'group-review');
  assert.equal(resolved.sources.review_agent_id, 'group');
  assert.equal(resolved.values.fixer_agent_id, 'project-fixer');
  assert.equal(resolved.sources.fixer_agent_id, 'project');
  assert.equal(resolved.values.fixer_agent_policy, 'ask');
  assert.equal(resolved.sources.fixer_agent_policy, 'project');

  const legacy = validateGitSettings({ review_agent_id: 'review', review_agent_policy: 'ask' });
  assert.equal(legacy.review_agent_id, 'review');
  assert.equal(legacy.fixer_agent_policy, 'ask');
  assert.equal(Object.hasOwn(legacy, 'review_agent_policy'), false);
  const explicit = validateGitSettings({ review_agent_policy: 'ask', fixer_agent_policy: 'allow-all' });
  assert.equal(explicit.fixer_agent_policy, 'allow-all');
  assert.throws(() => validateGitSettings({ fixer_agent_policy: 'everything' }));
  assert.equal(defaultGitSettings.conflict_mode, 'auto');
  assert.equal(defaultGitSettings.conflict_auto_start, false);
  const conflict = resolveGitSettings({ conflict_mode: 'check' }, { conflict_auto_start: true }, {});
  assert.equal(conflict.values.conflict_mode, 'check');
  assert.equal(conflict.sources.conflict_mode, 'group');
  assert.equal(conflict.values.conflict_auto_start, true);
  assert.equal(conflict.sources.conflict_auto_start, 'project');
  assert.equal(validateGitSettings({ conflict_mode: 'auto', conflict_auto_start: true }).conflict_mode, 'auto');
  assert.throws(() => validateGitSettings({ conflict_mode: 'manual' }));
});

test('reviewAgent keeps review settings while fixerAgent uses its own agent or falls back to review', async () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-review-fixer-settings-'));
  process.env.PLANGENT_DATA_DIR = path.join(root, 'data');
  await import('../../core-services');
  const { createProject, updateProject } = await import('../../core/projects');
  const { effectiveGitSettings, reviewAgent, fixerAgent, resolveAgentChoice } = await import('../../core/settings');
  const { getDb, closeDb } = await import('../../infrastructure/db/schema');
  try {
    const group = createProject({ kind: 'group', name: 'Group' });
    const project = createProject({
      name: 'Project', repo_path: path.join(root, 'project'), group_id: group.id,
    });
    // A project saved before the role split still carries the fixer permissions in review_agent_policy.
    getDb().prepare('UPDATE projects SET git_settings=? WHERE id=?').run(JSON.stringify({
      review_agent_id: 'group-review',
      review_agent_model: 'review-model',
      review_agent_effort: 'low',
      review_agent_policy: 'ask',
    }), group.id);

    assert.deepEqual(reviewAgent(project.id), { agentId: 'group-review', model: 'review-model', effort: 'low' });
    assert.deepEqual(fixerAgent(project.id), { agentId: 'group-review', model: 'review-model', effort: 'low' });
    assert.deepEqual(resolveAgentChoice(project.id, { purpose: 'review' }), { agentId: 'group-review', model: 'review-model', effort: 'low' });
    assert.deepEqual(resolveAgentChoice(project.id, { purpose: 'fixer' }), { agentId: 'group-review', model: 'review-model', effort: 'low' });
    const inherited = effectiveGitSettings(project.id);
    assert.equal(inherited.values.review_agent_id, 'group-review');
    assert.equal(inherited.values.fixer_agent_policy, 'ask');
    assert.equal(inherited.sources.fixer_agent_policy, 'group');

    await updateProject(project.id, {
      git_settings: {
        fixer_agent_id: 'project-fixer',
        fixer_agent_model: 'fixer-model',
        fixer_agent_effort: 'high',
        fixer_agent_policy: 'allow-all',
      },
    });
    assert.deepEqual(reviewAgent(project.id), { agentId: 'group-review', model: 'review-model', effort: 'low' });
    assert.deepEqual(fixerAgent(project.id), { agentId: 'project-fixer', model: 'fixer-model', effort: 'high' });
    assert.deepEqual(resolveAgentChoice(project.id, { purpose: 'review' }), { agentId: 'group-review', model: 'review-model', effort: 'low' });
    assert.deepEqual(resolveAgentChoice(project.id, { purpose: 'fixer' }), { agentId: 'project-fixer', model: 'fixer-model', effort: 'high' });
    assert.deepEqual(fixerAgent(project.id, { agentId: 'explicit', model: 'explicit-model', effort: 'low' }), { agentId: 'explicit', model: 'explicit-model', effort: 'low' });
    const own = effectiveGitSettings(project.id);
    assert.equal(own.values.review_agent_id, 'group-review');
    assert.equal(own.sources.review_agent_id, 'group');
    assert.equal(own.values.fixer_agent_id, 'project-fixer');
    assert.equal(own.sources.fixer_agent_id, 'project');
    assert.equal(own.values.fixer_agent_policy, 'allow-all');
    assert.equal(own.sources.fixer_agent_policy, 'project');

    assert.deepEqual(fixerAgent(project.id, { agentId: 'explicit' }), { agentId: 'explicit', model: '', effort: '' });

    await updateProject(project.id, { git_settings: {} });
    assert.deepEqual(fixerAgent(project.id), { agentId: 'group-review', model: 'review-model', effort: 'low' });
  } finally {
    closeDb();
    fs.rmSync(root, { recursive: true, force: true });
  }
});
