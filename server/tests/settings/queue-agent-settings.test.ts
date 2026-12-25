import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { DomainError } from '../../models/domain-error';
import { defaultGitSettings, resolveGitSettings, validateGitSettings, withoutProjectOnly } from '../../core/settings/git-settings';

const STRING_FIELDS = ['queue_agent_id', 'queue_agent_model', 'queue_agent_effort'] as const;

test('queue execution agent settings inherit global → group → project and validate values', () => {
  for (const field of STRING_FIELDS) assert.equal(defaultGitSettings[field], '');

  const defaults = resolveGitSettings();
  for (const field of STRING_FIELDS) {
    assert.equal(defaults.values[field], '');
    assert.equal(defaults.sources[field], 'default');
  }

  const global = { queue_agent_id: 'global-agent', queue_agent_model: 'global-model', queue_agent_effort: 'low' };
  const fromGlobal = resolveGitSettings({}, {}, global);
  for (const field of STRING_FIELDS) {
    assert.equal(fromGlobal.values[field], global[field]);
    assert.equal(fromGlobal.sources[field], 'global');
  }

  const group = { queue_agent_id: 'group-agent', queue_agent_model: 'group-model', queue_agent_effort: 'medium' };
  const fromGroup = resolveGitSettings(group, {}, global);
  for (const field of STRING_FIELDS) {
    assert.equal(fromGroup.values[field], group[field]);
    assert.equal(fromGroup.sources[field], 'group');
  }
  // A group keeps the queue execution agent: it is not project-only.
  assert.deepEqual(withoutProjectOnly({ base_branch: 'main', review_skill_id: 'skill', ...group }), group);

  const project = { queue_agent_id: 'project-agent', queue_agent_model: 'project-model', queue_agent_effort: 'high' };
  const fromProject = resolveGitSettings(group, project, global);
  for (const field of STRING_FIELDS) {
    assert.equal(fromProject.values[field], project[field]);
    assert.equal(fromProject.sources[field], 'project');
  }

  // An empty project value overrides inherited values.
  const overridden = resolveGitSettings({ queue_agent_id: 'group-agent' }, { queue_agent_id: '' });
  assert.equal(overridden.values.queue_agent_id, '');
  assert.equal(overridden.sources.queue_agent_id, 'project');

  assert.deepEqual(validateGitSettings(global), global);
  assert.deepEqual(validateGitSettings(project), project);
  for (const invalid of [
    { queue_agent_id: 1 },
    { queue_agent_id: null },
    { queue_agent_model: true },
    { queue_agent_model: {} },
    { queue_agent_effort: false },
    { queue_agent_effort: [] },
  ]) {
    assert.throws(() => validateGitSettings(invalid), /Invalid git setting/);
  }
});

test('queueAgent resolves explicit, project, group, global and default agents', async () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-queue-agent-settings-'));
  process.env.PLANGENT_DATA_DIR = path.join(root, 'data');
  await import('../../core-services');
  const { createAgent } = await import('../../core/agents');
  const { createProject, updateProject } = await import('../../core/projects');
  const { resolveAgentChoice, queueAgent, saveGlobalGitSettings, globalGitSettings } = await import('../../core/settings');
  const { closeDb } = await import('../../infrastructure/db/schema');
  try {
    const [projectDefault, groupDefault, projectAgent, groupAgent, globalAgent, explicitAgent] = await Promise.all([
      'Project default', 'Group default', 'Project queue', 'Group queue', 'Global queue', 'Explicit queue',
    ].map(async name => await createAgent({ name, acp_command: 'node' })));
    const group = createProject({ kind: 'group', name: 'Group', default_agent_id: groupDefault.id });
    const project = createProject({
      name: 'Project', repo_path: path.join(root, 'project'), group_id: group.id, default_agent_id: projectDefault.id,
    });

    saveGlobalGitSettings({ queue_agent_id: globalAgent.id, queue_agent_model: 'global-model', queue_agent_effort: 'low' });
    assert.equal(globalGitSettings().queue_agent_id, globalAgent.id);
    assert.deepEqual(queueAgent(project.id), { agentId: globalAgent.id, model: 'global-model', effort: 'low' });

    await updateProject(group.id, { git_settings: { queue_agent_id: groupAgent.id, queue_agent_model: 'group-model', queue_agent_effort: 'medium' } });
    assert.deepEqual(queueAgent(project.id), { agentId: groupAgent.id, model: 'group-model', effort: 'medium' });

    await updateProject(project.id, { git_settings: { queue_agent_id: projectAgent.id, queue_agent_model: 'project-model', queue_agent_effort: 'high' } });
    assert.deepEqual(queueAgent(project.id), { agentId: projectAgent.id, model: 'project-model', effort: 'high' });
    assert.deepEqual(resolveAgentChoice(project.id, { purpose: 'queue' }), { agentId: projectAgent.id, model: 'project-model', effort: 'high' });

    assert.deepEqual(queueAgent(project.id, { agentId: explicitAgent.id }), { agentId: explicitAgent.id, model: '', effort: '' });
    assert.deepEqual(
      queueAgent(project.id, { agentId: explicitAgent.id, model: 'explicit-model', effort: 'explicit-effort' }),
      { agentId: explicitAgent.id, model: 'explicit-model', effort: 'explicit-effort' },
    );
    assert.deepEqual(
      queueAgent(project.id, { agentId: projectAgent.id }),
      { agentId: projectAgent.id, model: 'project-model', effort: 'high' },
    );

    await updateProject(project.id, { git_settings: {} });
    await updateProject(group.id, { git_settings: {} });
    saveGlobalGitSettings({});
    assert.deepEqual(queueAgent(project.id), { agentId: projectDefault.id, model: '', effort: '' });

    await updateProject(project.id, { default_agent_id: null });
    assert.deepEqual(queueAgent(project.id), { agentId: groupDefault.id, model: '', effort: '' });

    await updateProject(group.id, { default_agent_id: null });
    assert.throws(() => queueAgent(project.id), DomainError);
  } finally {
    closeDb();
    fs.rmSync(root, { recursive: true, force: true });
  }
});
