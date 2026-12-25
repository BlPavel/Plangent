import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { DomainError } from '../../models/domain-error';
import { defaultGitSettings, resolveGitSettings, validateGitSettings, withoutProjectOnly } from '../../core/settings/git-settings';

const STRING_FIELDS = ['orchestrator_agent_id', 'orchestrator_agent_model', 'orchestrator_agent_effort'] as const;

test('orchestrator settings inherit global → group → project and validate values', () => {
  assert.equal(defaultGitSettings.orchestrator_enabled, false);
  for (const field of STRING_FIELDS) assert.equal(defaultGitSettings[field], '');

  const defaults = resolveGitSettings();
  assert.equal(defaults.values.orchestrator_enabled, false);
  for (const field of STRING_FIELDS) assert.equal(defaults.values[field], '');
  for (const field of ['orchestrator_enabled', ...STRING_FIELDS] as const) assert.equal(defaults.sources[field], 'default');

  const global = { orchestrator_enabled: true, orchestrator_agent_id: 'global-agent', orchestrator_agent_model: 'global-model', orchestrator_agent_effort: 'low' };
  const fromGlobal = resolveGitSettings({}, {}, global);
  for (const field of ['orchestrator_enabled', ...STRING_FIELDS] as const) {
    assert.equal(fromGlobal.values[field], global[field]);
    assert.equal(fromGlobal.sources[field], 'global');
  }

  const group = { orchestrator_enabled: false, orchestrator_agent_id: 'group-agent', orchestrator_agent_model: 'group-model', orchestrator_agent_effort: 'medium' };
  const fromGroup = resolveGitSettings(group, {}, global);
  for (const field of ['orchestrator_enabled', ...STRING_FIELDS] as const) {
    assert.equal(fromGroup.values[field], group[field]);
    assert.equal(fromGroup.sources[field], 'group');
  }
  // A group keeps the orchestrator settings: they are not project-only.
  assert.deepEqual(withoutProjectOnly({ base_branch: 'main', review_skill_id: 'skill', ...group }), group);

  const project = { orchestrator_enabled: true, orchestrator_agent_id: 'project-agent', orchestrator_agent_model: 'project-model', orchestrator_agent_effort: 'high' };
  const fromProject = resolveGitSettings(group, project, global);
  for (const field of ['orchestrator_enabled', ...STRING_FIELDS] as const) {
    assert.equal(fromProject.values[field], project[field]);
    assert.equal(fromProject.sources[field], 'project');
  }

  // A project-level false or empty value overrides inherited values.
  const overridden = resolveGitSettings({ orchestrator_enabled: true, orchestrator_agent_id: 'group-agent' }, { orchestrator_enabled: false, orchestrator_agent_id: '' });
  assert.equal(overridden.values.orchestrator_enabled, false);
  assert.equal(overridden.sources.orchestrator_enabled, 'project');
  assert.equal(overridden.values.orchestrator_agent_id, '');
  assert.equal(overridden.sources.orchestrator_agent_id, 'project');

  assert.deepEqual(validateGitSettings(global), global);
  assert.deepEqual(validateGitSettings(project), project);
  for (const invalid of [
    { orchestrator_enabled: 'true' },
    { orchestrator_enabled: 1 },
    { orchestrator_enabled: null },
    { orchestrator_agent_id: 1 },
    { orchestrator_agent_id: null },
    { orchestrator_agent_model: true },
    { orchestrator_agent_model: {} },
    { orchestrator_agent_effort: false },
    { orchestrator_agent_effort: [] },
  ]) {
    assert.throws(() => validateGitSettings(invalid), /Invalid git setting/);
  }
});

test('orchestratorAgent resolves explicit, project, group, global and default agents', async () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-orchestrator-settings-'));
  process.env.PLANGENT_DATA_DIR = path.join(root, 'data');
  await import('../../core-services');
  const { createAgent } = await import('../../core/agents');
  const { createProject, updateProject } = await import('../../core/projects');
  const { resolveAgentChoice, orchestratorAgent, saveGlobalGitSettings, globalGitSettings } = await import('../../core/settings');
  const { closeDb } = await import('../../infrastructure/db/schema');
  try {
    const [projectDefault, groupDefault, projectAgent, groupAgent, globalAgent, explicitAgent] = await Promise.all([
      'Project default', 'Group default', 'Project orchestrator', 'Group orchestrator', 'Global orchestrator', 'Explicit orchestrator',
    ].map(async name => await createAgent({ name, acp_command: 'node' })));
    const group = createProject({ kind: 'group', name: 'Group', default_agent_id: groupDefault.id });
    const project = createProject({
      name: 'Project', repo_path: path.join(root, 'project'), group_id: group.id, default_agent_id: projectDefault.id,
    });

    saveGlobalGitSettings({ orchestrator_enabled: true, orchestrator_agent_id: globalAgent.id, orchestrator_agent_model: 'global-model', orchestrator_agent_effort: 'low' });
    assert.equal(globalGitSettings().orchestrator_enabled, true);
    assert.deepEqual(orchestratorAgent(project.id), { agentId: globalAgent.id, model: 'global-model', effort: 'low' });

    await updateProject(group.id, { git_settings: { orchestrator_agent_id: groupAgent.id, orchestrator_agent_model: 'group-model', orchestrator_agent_effort: 'medium' } });
    assert.deepEqual(orchestratorAgent(project.id), { agentId: groupAgent.id, model: 'group-model', effort: 'medium' });

    await updateProject(project.id, { git_settings: { orchestrator_agent_id: projectAgent.id, orchestrator_agent_model: 'project-model', orchestrator_agent_effort: 'high' } });
    assert.deepEqual(orchestratorAgent(project.id), { agentId: projectAgent.id, model: 'project-model', effort: 'high' });
    assert.deepEqual(resolveAgentChoice(project.id, { purpose: 'orchestrator' }), { agentId: projectAgent.id, model: 'project-model', effort: 'high' });

    assert.deepEqual(orchestratorAgent(project.id, { agentId: explicitAgent.id }), { agentId: explicitAgent.id, model: '', effort: '' });
    assert.deepEqual(
      orchestratorAgent(project.id, { agentId: explicitAgent.id, model: 'explicit-model', effort: 'explicit-effort' }),
      { agentId: explicitAgent.id, model: 'explicit-model', effort: 'explicit-effort' },
    );
    assert.deepEqual(
      orchestratorAgent(project.id, { agentId: projectAgent.id }),
      { agentId: projectAgent.id, model: 'project-model', effort: 'high' },
    );

    await updateProject(project.id, { git_settings: {} });
    await updateProject(group.id, { git_settings: {} });
    saveGlobalGitSettings({});
    assert.deepEqual(orchestratorAgent(project.id), { agentId: projectDefault.id, model: '', effort: '' });

    await updateProject(project.id, { default_agent_id: null });
    assert.deepEqual(orchestratorAgent(project.id), { agentId: groupDefault.id, model: '', effort: '' });

    await updateProject(group.id, { default_agent_id: null });
    assert.throws(() => orchestratorAgent(project.id), DomainError);
  } finally {
    closeDb();
    fs.rmSync(root, { recursive: true, force: true });
  }
});
