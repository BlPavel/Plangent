import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { once } from 'node:events';
import type { Server } from 'node:http';
import express from 'express';

test('group plans validate @repo repositories and preparation permissions follow the target project', async () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-multitask-plan-'));
  process.env.PLANGENT_DATA_DIR = path.join(root, 'data');
  let closeDb: (() => void) | undefined;
  let server: Server | undefined;
  let stopWatchPlanFile: ((taskId: string) => void) | undefined;
  let watchedTaskId: string | undefined;
  try {
    await import('../../core-services');
    const schema = await import('../../infrastructure/db/schema');
    closeDb = schema.closeDb;
    const { initializeAgentPresets } = await import('../../core/agents/catalog/seed');
    initializeAgentPresets();
    const { createProject } = await import('../../core/projects');
    const tasks = await import('../../core/tasks');
    const { initQueues } = await import('../../core/execution/queue');
    const { initSessions, createSession, updateSession } = await import('../../core/agents/sessions/sessions');
    const { plansRouter } = await import('../../api/http/routes/plans');
    const { callTool } = await import('../../api/mcp/server');
    const planFile = await import('../../core/preparation/plan-file');
    const plans = await import('../../core/preparation/plans');
    const { buildPrompt, planningToolContext } = await import('../../core/preparation/prompts');
    const permissions = await import('../../core/agents/sessions/permissions');
    const settings = await import('../../core/settings');
    stopWatchPlanFile = planFile.stopWatchPlanFile;
    initQueues();
    initSessions();

    const folder = (name: string, git = false) => {
      const dir = path.join(root, name);
      fs.mkdirSync(dir, { recursive: true });
      if (git) fs.mkdirSync(path.join(dir, '.git'), { recursive: true });
      return dir;
    };
    const group = createProject({ kind: 'group', name: 'Group', repo_path: folder('group') });
    const repoA = createProject({ kind: 'project', name: 'Repo A', key: 'repo-a', repo_path: folder('repo-a', true), group_id: group.id });
    const repoB = createProject({ kind: 'project', name: 'Repo B', key: 'repo-b', repo_path: folder('repo-b', true), group_id: group.id });
    const nonGit = createProject({ kind: 'project', name: 'Non Git', key: 'non-git', repo_path: folder('non-git'), group_id: group.id });
    const source = createProject({ kind: 'source', name: 'Docs', key: 'docs', repo_path: folder('docs') });
    const groupTask = tasks.createTask({ project_id: group.id, key: 'M-1', title: 'Multitask plan' });
    watchedTaskId = groupTask.id;

    const app = express();
    app.use(express.json());
    app.use('/api/projects/:projectId/tasks/:taskId/plans', plansRouter);
    server = app.listen(0, '127.0.0.1');
    await once(server, 'listening');
    const base = `http://127.0.0.1:${(server.address() as { port: number }).port}`;
    const plansUrl = `${base}/api/projects/${group.id}/tasks/${groupTask.id}/plans`;
    async function request<T = unknown>(method: string, url: string, body?: unknown): Promise<{ status: number; body: T }> {
      const response = await fetch(url, {
        method,
        headers: body === undefined ? undefined : { 'Content-Type': 'application/json' },
        body: body === undefined ? undefined : JSON.stringify(body),
      });
      const text = await response.text();
      return { status: response.status, body: (text ? JSON.parse(text) : null) as T };
    }

    const validPlan = [
      '## Repo A @repo:repo-a',
      '- [ ] (p1) Implement endpoint @parallel:api',
      '## Repo B @repo:repo-b',
      '- [ ] (p2) Update client @parallel:ui',
    ].join('\n');
    const created = await request<{ id: string; steps: { id: string; repoKey?: string; parallelGroup?: string }[] }>('POST', plansUrl, { content: validPlan });
    assert.equal(created.status, 201);
    assert.deepEqual(created.body.steps.map(step => [step.id, step.repoKey, step.parallelGroup]), [['p1', 'repo-a', 'api'], ['p2', 'repo-b', 'ui']]);
    const planId = created.body.id;

    const patched = await request<{ steps: { repoKey?: string }[] }>('PATCH', `${plansUrl}/${planId}`, { content: validPlan.replace('Update client', 'Update client carefully') });
    assert.equal(patched.status, 200);
    assert.deepEqual(patched.body.steps.map(step => step.repoKey), ['repo-a', 'repo-b']);

    const invalidHttp: [string, string, number, RegExp][] = [
      ['missing @repo', '- [ ] (p1) Implement endpoint', 400, /@repo/],
      ['unknown key', '## Foreign @repo:foreign\n- [ ] (p1) Implement endpoint', 400, /unknown repository/i],
      ['non-git project', '## Non Git @repo:non-git\n- [ ] (p1) Read only', 400, /non-Git/i],
    ];
    for (const [label, content, status, message] of invalidHttp) {
      const response = await request<{ error: string }>('POST', plansUrl, { content });
      assert.equal(response.status, status, label);
      assert.match(response.body.error, message, label);
    }

    const planner = updateSession(createSession({
      project_id: group.id, task_id: groupTask.id, agent_id: 'agent-codex', role: 'planner', policy: 'read-only',
    }).id, { status: 'thinking' });
    const mcpSubmit = async (content: string) => {
      const result = await callTool(planner.id, 'submit_plan', { content }) as { isError?: boolean; content: { text: string }[] };
      return { isError: !!result.isError, text: result.content[0]?.text ?? '' };
    };
    const mcpValid = await mcpSubmit(validPlan);
    assert.equal(mcpValid.isError, false);
    assert.equal(JSON.parse(mcpValid.text).saved, true);
    for (const [label, content, , message] of invalidHttp) {
      const result = await mcpSubmit(content);
      assert.equal(result.isError, true, 'MCP ' + label);
      assert.match(result.text, message, 'MCP ' + label);
    }

    const childA = tasks.createTask({ project_id: repoA.id, key: 'A-1', parent_task_id: groupTask.id });
    tasks.createMultitaskRepo({ parent_task_id: groupTask.id, child_task_id: childA.id, project_id: repoA.id, stage_order: 0, position: 0 });

    const fixedHttp = await request<{ error: string }>('POST', plansUrl, {
      content: '## Repo B @repo:repo-b\n- [ ] (p1) Update client',
    });
    assert.equal(fixedHttp.status, 409);
    assert.match(fixedHttp.body.error, /fixed multitask composition/i);
    const latest = plans.getLatestPlan(groupTask.id)!;
    const fixedPatch = await request<{ error: string }>('PATCH', `${plansUrl}/${latest.id}`, {
      content: '## Repo A @repo:repo-a\n- [ ] (p1) Kept\n- [ ] (p2) New @repo:repo-b',
    });
    assert.equal(fixedPatch.status, 409);
    const allowedPatch = await request<{ steps: { repoKey?: string }[] }>('PATCH', `${plansUrl}/${latest.id}`, {
      content: '## Repo A @repo:repo-a\n- [ ] (p1) Kept\n- [ ] (p2) Also kept',
    });
    assert.equal(allowedPatch.status, 200);
    assert.deepEqual(allowedPatch.body.steps.map(step => step.repoKey), ['repo-a', 'repo-a']);
    const fixedMcp = await mcpSubmit('## Repo B @repo:repo-b\n- [ ] (p1) Update client');
    assert.equal(fixedMcp.isError, true);
    assert.match(fixedMcp.text, /fixed multitask composition/i);
    const fixedMcpAllowed = await mcpSubmit('## Repo A @repo:repo-a\n- [ ] (p1) Implement endpoint');
    assert.equal(fixedMcpAllowed.isError, false);

    const planPrompt = buildPrompt({ projectName: group.name, taskKey: groupTask.key, taskId: groupTask.id, repoPath: group.repo_path, purpose: 'plan' });
    assert.match(planPrompt, /@repo:repo-a/);
    assert.match(planPrompt, /@repo:repo-b/);
    assert.match(planPrompt, /@repo:non-git/);
    assert.match(planPrompt, /non-Git project/);
    assert.match(planPrompt, /@repo:<project_key>/);
    assert.match(planPrompt, /Docs/);
    const analysisPrompt = buildPrompt({ projectName: group.name, taskKey: groupTask.key, taskId: groupTask.id, repoPath: group.repo_path, purpose: 'analysis' });
    assert.match(analysisPrompt, /@repo:repo-a/);
    assert.match(analysisPrompt, /non-Git project/);
    const materialPrompt = buildPrompt({ projectName: group.name, taskKey: groupTask.key, taskId: groupTask.id, repoPath: group.repo_path, purpose: 'architecture' });
    assert.match(materialPrompt, /@repo:repo-b/);
    assert.match(materialPrompt, /Docs/);
    const toolContext = planningToolContext({ projectName: group.name, taskKey: groupTask.key, taskId: groupTask.id, repoPath: group.repo_path });
    const groupContext = toolContext.group as { repositories: { key: string; git: boolean }[]; sources: { key: string }[]; planRule: string };
    assert.deepEqual(
      groupContext.repositories.map(repo => [repo.key, repo.git]).sort((a, b) => String(a[0]).localeCompare(String(b[0]))),
      [['non-git', false], ['repo-a', true], ['repo-b', true]],
    );
    assert.deepEqual(groupContext.sources.map(item => item.key), ['docs']);
    assert.match(groupContext.planRule, /@repo:<project_key>/);

    const preparationSession = createSession({
      project_id: group.id, task_id: groupTask.id, agent_id: 'agent-codex', role: 'planner', policy: 'read-only',
    });
    const readOnly = permissions.readOnlyRootsForSession(preparationSession);
    for (const expected of [repoA.repo_path, repoB.repo_path, nonGit.repo_path, source.repo_path]) {
      assert.ok(readOnly.includes(expected), 'read-only root missing: ' + expected);
    }
    const scope = { root: group.repo_path, writable: [group.repo_path, repoA.repo_path, repoB.repo_path, nonGit.repo_path], readOnly };
    const requestFor = (kind: 'read' | 'edit', target: string) => ({
      sessionId: preparationSession.id,
      options: [],
      toolCall: { toolCallId: 'call', kind, title: kind === 'read' ? 'Read file' : 'Edit file',
        locations: [{ path: target }], rawInput: { file_path: target } },
    });
    assert.equal(permissions.permissionDecision('read-only', requestFor('read', path.join(repoA.repo_path, 'src', 'a.ts')), [], scope, 'planner'), 'allow');
    assert.equal(permissions.permissionDecision('read-only', requestFor('read', path.join(nonGit.repo_path, 'notes.md')), [], scope, 'planner'), 'allow');
    assert.equal(permissions.permissionDecision('read-only', requestFor('edit', path.join(repoA.repo_path, 'src', 'a.ts')), [], scope, 'planner'), 'deny');
    assert.equal(permissions.permissionDecision('allow-all', requestFor('edit', path.join(repoA.repo_path, 'src', 'a.ts')), [], scope, 'planner'), 'deny');
    assert.equal(permissions.permissionDecision('allow-all', requestFor('edit', path.join(nonGit.repo_path, 'notes.md')), [], scope, 'planner'), 'deny');

    const globalRule = settings.createRestrictionRule({ scope: 'global', target_id: null, kind: 'read_file', pattern: '.env', match_mode: 'glob', action: 'deny', enabled: true, title: 'Global env', description: '' });
    const groupRule = settings.createRestrictionRule({ scope: 'group', target_id: group.id, kind: 'command', pattern: 'curl', match_mode: 'substring', action: 'ask', enabled: true, title: 'Group curl', description: '' });
    const projectRule = settings.createRestrictionRule({ scope: 'project', target_id: repoA.id, kind: 'read_file', pattern: 'secret.txt', match_mode: 'glob', action: 'deny', enabled: true, title: 'Repo A secret', description: '' });

    const secretA = path.join(repoA.repo_path, 'secret.txt');
    const secretNonGit = path.join(nonGit.repo_path, 'secret.txt');
    const rulesA = permissions.restrictionRulesForSession(preparationSession, secretA);
    assert.deepEqual(new Set(rulesA.map(rule => rule.title)), new Set(['Global env', 'Group curl', 'Repo A secret']));
    const rulesNonGit = permissions.restrictionRulesForSession(preparationSession, secretNonGit);
    assert.deepEqual(new Set(rulesNonGit.map(rule => rule.title)), new Set(['Global env', 'Group curl']));
    assert.equal(rulesNonGit.some(rule => rule.id === projectRule.id), false);
    assert.equal(rulesA.some(rule => rule.id === globalRule.id) && rulesA.some(rule => rule.id === groupRule.id), true);

    const secretDecision = permissions.evaluateSessionPermission('read-only', requestFor('read', secretA), rulesA, scope, 'planner');
    assert.equal(secretDecision.outcome, 'deny');
    assert.equal(secretDecision.matchedRule?.title, 'Repo A secret');
    const nonGitDecision = permissions.evaluateSessionPermission('read-only', requestFor('read', secretNonGit), rulesNonGit, scope, 'planner');
    assert.equal(nonGitDecision.outcome, 'allow');
    assert.equal(nonGitDecision.matchedRule, null);
  } finally {
    if (stopWatchPlanFile && watchedTaskId) stopWatchPlanFile(watchedTaskId);
    if (server) {
      server.closeAllConnections();
      await new Promise<void>(resolve => server!.close(() => resolve()));
    }
    closeDb?.();
    fs.rmSync(root, { recursive: true, force: true });
  }
});
