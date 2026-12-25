import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

test('every role agent is resolved from global, group and project settings with its own fallbacks', async () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-agent-selection-settings-'));
  process.env.PLANGENT_DATA_DIR = path.join(root, 'data');
  await import('../../core-services');
  const { createAgent, selectAgent } = await import('../../core/agents');
  const { createProject, updateProject } = await import('../../core/projects');
  const { gitAgent, reviewAgent, fixerAgent, conflictAgent, orchestratorAgent, queueAgent, resolveAgentChoice, saveGlobalGitSettings } = await import('../../core/settings');
  const { closeDb } = await import('../../infrastructure/db/schema');
  try {
    const ids = [
      'project-default', 'group-default',
      'global-git', 'group-git', 'project-git',
      'global-review', 'group-review', 'project-review',
      'global-fixer', 'group-fixer', 'project-fixer',
      'global-conflict', 'group-conflict', 'project-conflict',
      'global-orchestrator', 'group-orchestrator', 'project-orchestrator',
      'global-queue', 'group-queue', 'project-queue',
      'explicit', 'saved',
    ];
    const agents = Object.fromEntries(await Promise.all(ids.map(async name => [name, await createAgent({ name, acp_command: 'node' })] as const)));
    const group = createProject({ kind: 'group', name: 'Group', default_agent_id: agents['group-default'].id });
    const project = createProject({
      name: 'Project', repo_path: path.join(root, 'project'), group_id: group.id,
      default_agent_id: agents['project-default'].id,
    });
    const roleSettings = (prefix: string, level: string) => ({
      [`${prefix}_agent_id`]: agents[`${level}-${prefix}`].id,
      [`${prefix}_agent_model`]: `${level}-${prefix}-model`,
      [`${prefix}_agent_effort`]: `${level}-${prefix}-effort`,
    });
    const choice = (level: string, prefix: string) => ({
      agentId: agents[`${level}-${prefix}`].id,
      model: `${level}-${prefix}-model`,
      effort: `${level}-${prefix}-effort`,
    });

    // Global level.
    saveGlobalGitSettings({
      ...roleSettings('git', 'global'),
      ...roleSettings('review', 'global'),
      ...roleSettings('fixer', 'global'),
      ...roleSettings('conflict', 'global'),
      ...roleSettings('orchestrator', 'global'),
      ...roleSettings('queue', 'global'),
      orchestrator_enabled: true,
    });
    assert.deepEqual(gitAgent(project.id), choice('global', 'git'));
    assert.deepEqual(reviewAgent(project.id), choice('global', 'review'));
    assert.deepEqual(fixerAgent(project.id), choice('global', 'fixer'));
    assert.deepEqual(conflictAgent(project.id), choice('global', 'conflict'));
    assert.deepEqual(orchestratorAgent(project.id), choice('global', 'orchestrator'));
    assert.deepEqual(queueAgent(project.id), choice('global', 'queue'));
    for (const purpose of ['git', 'review', 'fixer', 'conflict', 'orchestrator', 'queue'] as const) {
      assert.deepEqual(resolveAgentChoice(project.id, { purpose }), choice('global', purpose), purpose);
    }

    // Group overrides global.
    await updateProject(group.id, {
      git_settings: {
        ...roleSettings('git', 'group'),
        ...roleSettings('review', 'group'),
        ...roleSettings('fixer', 'group'),
        ...roleSettings('conflict', 'group'),
        ...roleSettings('orchestrator', 'group'),
        ...roleSettings('queue', 'group'),
      },
    });
    assert.deepEqual(gitAgent(project.id), choice('group', 'git'));
    assert.deepEqual(reviewAgent(project.id), choice('group', 'review'));
    assert.deepEqual(fixerAgent(project.id), choice('group', 'fixer'));
    assert.deepEqual(conflictAgent(project.id), choice('group', 'conflict'));
    assert.deepEqual(orchestratorAgent(project.id), choice('group', 'orchestrator'));
    assert.deepEqual(queueAgent(project.id), choice('group', 'queue'));

    // Project overrides group.
    await updateProject(project.id, {
      git_settings: {
        ...roleSettings('git', 'project'),
        ...roleSettings('review', 'project'),
        ...roleSettings('fixer', 'project'),
        ...roleSettings('conflict', 'project'),
        ...roleSettings('orchestrator', 'project'),
        ...roleSettings('queue', 'project'),
      },
    });
    assert.deepEqual(gitAgent(project.id), choice('project', 'git'));
    assert.deepEqual(reviewAgent(project.id), choice('project', 'review'));
    assert.deepEqual(fixerAgent(project.id), choice('project', 'fixer'));
    assert.deepEqual(conflictAgent(project.id), choice('project', 'conflict'));
    assert.deepEqual(orchestratorAgent(project.id), choice('project', 'orchestrator'));
    assert.deepEqual(queueAgent(project.id), choice('project', 'queue'));
    for (const purpose of ['git', 'review', 'fixer', 'conflict', 'orchestrator', 'queue'] as const) {
      assert.deepEqual(resolveAgentChoice(project.id, { purpose }), choice('project', purpose), purpose);
    }

    // The fixer falls back to the effective review agent and the conflict agent to the effective git agent.
    await updateProject(project.id, { git_settings: {} });
    assert.deepEqual(fixerAgent(project.id), choice('group', 'fixer'));
    await updateProject(group.id, {
      git_settings: {
        ...roleSettings('git', 'group'),
        ...roleSettings('review', 'group'),
        fixer_agent_id: '', fixer_agent_model: '', fixer_agent_effort: '',
        conflict_agent_id: '', conflict_agent_model: '', conflict_agent_effort: '',
      },
    });
    await updateProject(project.id, { git_settings: {} });
    assert.deepEqual(fixerAgent(project.id), choice('group', 'review'));
    assert.deepEqual(conflictAgent(project.id), choice('group', 'git'));

    // Explicit and saved choices take precedence over the configured role agents.
    assert.deepEqual(
      reviewAgent(project.id, { agentId: agents.explicit.id, model: 'explicit-model', effort: 'explicit-effort' }),
      { agentId: agents.explicit.id, model: 'explicit-model', effort: 'explicit-effort' },
    );
    assert.equal(selectAgent(project.id, { saved: agents.saved.id, purpose: 'review' })?.id, agents.saved.id);

    // With no role agent left, the project default then the group default are used.
    saveGlobalGitSettings({});
    await updateProject(group.id, { git_settings: {} });
    await updateProject(project.id, { git_settings: {} });
    assert.deepEqual(gitAgent(project.id), { agentId: agents['project-default'].id, model: '', effort: '' });
    assert.deepEqual(reviewAgent(project.id), { agentId: agents['project-default'].id, model: '', effort: '' });
    assert.deepEqual(fixerAgent(project.id), { agentId: agents['project-default'].id, model: '', effort: '' });
    assert.deepEqual(conflictAgent(project.id), { agentId: agents['project-default'].id, model: '', effort: '' });
    assert.deepEqual(orchestratorAgent(project.id), { agentId: agents['project-default'].id, model: '', effort: '' });
    assert.deepEqual(queueAgent(project.id), { agentId: agents['project-default'].id, model: '', effort: '' });
    await updateProject(project.id, { default_agent_id: null });
    assert.deepEqual(reviewAgent(project.id), { agentId: agents['group-default'].id, model: '', effort: '' });
  } finally {
    closeDb();
    fs.rmSync(root, { recursive: true, force: true });
  }
});
