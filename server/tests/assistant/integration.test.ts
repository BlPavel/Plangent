import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { once } from 'node:events';
import type { AddressInfo } from 'node:net';
import express from 'express';
import type { AgentSession, SettingsProposal } from '@contracts';

test('assistant HTTP, WS, MCP and proposal lifecycle', { timeout: 120000 }, async (t) => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-assistant-integration-'));
  process.env.PLANGENT_DATA_DIR = path.join(root, 'data');
  const developerToken = 'assistant-integration-developer-token-0123456789';
  const previousToken = process.env.PLANGENT_UI_TOKEN;
  process.env.PLANGENT_UI_TOKEN = developerToken;
  const projectRepo = path.join(root, 'project');
  fs.mkdirSync(projectRepo, { recursive: true });

  await import('../../core-services');
  const { getDb } = await import('../../infrastructure/db/schema');
  const sessions = await import('../../core/agents/sessions/sessions');
  const host = await import('../../core/agents');
  const agents = await import('../../core/agents/index');
  const projects = await import('../../core/projects');
  const settings = await import('../../core/settings');
  const assistant = await import('../../core/assistant');
  const shared = await import('../../core/shared');
  const { callTool, sessionMcpConfig } = await import('../../api/mcp/server');
  const { assistantRouter } = await import('../../api/http/routes/assistant');
  const { agentSessionsRouter } = await import('../../api/http/routes/agent-sessions');
  const { settingsRouter } = await import('../../api/http/routes/settings');

  getDb();
  sessions.initSessions();
  host.configureSessionHost({ mcp: sessionMcpConfig });

  const project = projects.createProject({
    name: 'Assistant project',
    repo_path: projectRepo,
    config: {
      extra_env: {
        API_SECRET: 'project-secret-value',
        PLAIN_VALUE: 'visible-value',
      },
    },
  } as never);
  const builtinAgent = await agents.createAgent({
    name: 'Assistant Claude mock',
    command: process.execPath,
    acp_command: process.execPath,
    acp_args: ['--yes', '@agentclientprotocol/claude-agent-acp@0.108.0'],
    env: { ANTHROPIC_AUTH_TOKEN: 'agent-secret-token' },
  });
  const customAgent = await agents.createAgent({
    name: 'Assistant custom adapter',
    command: 'custom-agent',
    acp_command: 'custom-agent',
    acp_args: ['--stdio'],
  });

  const app = express();
  app.use(express.json());
  app.use('/api/assistant', assistantRouter);
  app.use('/api/agent-sessions', agentSessionsRouter);
  app.use('/api/settings', settingsRouter);
  const server = app.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const base = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;

  function request(
    method: string,
    pathname: string,
    options: { body?: unknown; token?: string; headers?: Record<string, string> } = {},
  ) {
    const headers: Record<string, string> = { ...options.headers };
    if (options.body !== undefined) headers['Content-Type'] = 'application/json';
    if (options.token !== undefined) headers['X-Plangent-Developer-Token'] = options.token;
    return fetch(base + pathname, {
      method,
      headers,
      body: options.body === undefined ? undefined : JSON.stringify(options.body),
    });
  }

  async function json<T>(response: Response, expectedStatus: number): Promise<T> {
    assert.equal(response.status, expectedStatus, await response.clone().text());
    return response.json() as Promise<T>;
  }

  async function until(check: () => boolean, timeoutMs = 5000): Promise<void> {
    const deadline = Date.now() + timeoutMs;
    while (!check()) {
      if (Date.now() > deadline) throw new Error('Timed out waiting for an assistant event');
      await new Promise(resolve => setTimeout(resolve, 10));
    }
  }

  const events: { type: string; [key: string]: unknown }[] = [];
  const stopBroadcast = shared.onBroadcast(event => events.push(event));

  async function assistantTool(sessionId: string, name: string, args: Record<string, unknown> = {}): Promise<unknown> {
    sessions.updateSession(sessionId, { status: 'thinking' });
    const result = await callTool(sessionId, name, args);
    if (result.isError) throw new Error(result.content[0]?.text ?? 'Tool failed');
    return JSON.parse(result.content[0].text);
  }

  try {
    await t.test('agent compatibility metadata and global session creation', async () => {
      const options = await json<{ id: string; verified_tool_interception: boolean; active: boolean }[]>(
        await request('GET', '/api/assistant/agents'),
        200,
      );
      assert.equal(options.find(option => option.id === builtinAgent.id)?.verified_tool_interception, true);
      assert.equal(options.find(option => option.id === customAgent.id)?.verified_tool_interception, false);

      const created = await json<AgentSession>(
        await request('POST', '/api/assistant/sessions', { body: { agent_id: builtinAgent.id, title: 'Assistant' } }),
        201,
      );
      assert.equal(created.role, 'assistant');
      assert.equal(created.project_id, null);
      assert.equal(created.policy, 'read-only');
      assert.equal(sessions.getSession(created.id).role, 'assistant');

      const rejected = await request('POST', '/api/assistant/sessions', { body: { agent_id: customAgent.id } });
      assert.equal(rejected.status, 400);
      await rejected.json();

      const list = await json<AgentSession[]>(await request('GET', '/api/assistant/sessions'), 200);
      assert.ok(list.some(session => session.id === created.id));

      const missingProject = await request('POST', '/api/agent-sessions', {
        body: { agent_id: builtinAgent.id, role: 'chat', policy: 'ask' },
      });
      assert.equal(missingProject.status, 400);
      await missingProject.json();
    });

    const assistantSession = sessions.listSessions().find(session => session.role === 'assistant');
    assert.ok(assistantSession, 'assistant session must exist');
    const sessionId = assistantSession.id;

    await t.test('help, safe inspection and MCP tools', async () => {
      const topics = await assistantTool(sessionId, 'list_plangent_help') as { slug: string }[];
      assert.ok(topics.some(topic => topic.slug === 'settings-reference'));
      const topic = await assistantTool(sessionId, 'read_plangent_help', { topic: 'settings-reference' }) as { content: string };
      assert.ok(topic.content.length > 0);
      assert.equal((await callTool(sessionId, 'read_plangent_help', { topic: '../overview' })).isError, true);

      const overview = await assistantTool(sessionId, 'get_plangent_overview') as {
        proxy: { url: string; hasPassword: boolean };
        projects: { id: string; config: { extra_env: Record<string, string> } }[];
        agents: { id: string; env: Record<string, string> }[];
      };
      assert.equal(typeof overview.proxy.url, 'string');
      assert.equal(typeof overview.proxy.hasPassword, 'boolean');
      const overviewJson = JSON.stringify(overview);
      assert.ok(!overviewJson.includes('project-secret-value'));
      assert.ok(!overviewJson.includes('agent-secret-token'));
      assert.equal(overview.projects.find(item => item.id === project.id)?.config.extra_env.API_SECRET, '[REDACTED]');
      assert.equal(overview.agents.find(item => item.id === builtinAgent.id)?.env.ANTHROPIC_AUTH_TOKEN, '[REDACTED]');

      const target = await assistantTool(sessionId, 'get_plangent_target_settings', {
        scope: 'project',
        target_id: project.id,
      }) as { project: { config: { extra_env: Record<string, string> } } };
      assert.equal(target.project.config.extra_env.API_SECRET, '[REDACTED]');
      assert.equal(target.project.config.extra_env.PLAIN_VALUE, 'visible-value');
    });

    await t.test('assistant turn uses isolated work dir, briefing and MCP provider', async () => {
      const mockAgent = await agents.createAgent({
        name: 'Assistant workspace mock',
        command: process.execPath,
        acp_command: process.execPath,
        acp_args: [
          path.resolve('server/tests/support/mock-acp-agent.mjs'),
          '--inspect-workspace',
          'claude-agent-acp',
        ],
      });
      const mockSession = await json<AgentSession>(
        await request('POST', '/api/assistant/sessions', { body: { agent_id: mockAgent.id } }),
        201,
      );
      const ended = once(host.sessionSignals, 'turn_end');
      await host.sendPrompt(mockSession.id, [{ type: 'text', text: 'Как устроены настройки?' }]);
      let timer: ReturnType<typeof setTimeout> | undefined;
      try {
        await Promise.race([
          ended,
          new Promise((_, reject) => {
            timer = setTimeout(() => reject(new Error('assistant turn timed out')), 15000);
          }),
        ]);
      } finally {
        if (timer) clearTimeout(timer);
      }
      const reply = sessions.history(mockSession.id).filter(event => event.type === 'assistant').at(-1);
      assert.ok(reply, 'mock assistant reply must exist');
      const payload = JSON.parse(String(reply.payload.text)) as {
        cwd: string;
        prompt: { type: string; text?: string }[];
      };
      assert.equal(payload.cwd, path.join(process.env.PLANGENT_DATA_DIR!, 'assistant'));
      const promptText = payload.prompt.map(block => block.text ?? '').join('\n');
      assert.ok(promptText.includes('help/overview.md'));
      assert.ok(promptText.includes('settings-reference'));
      await host.closeSession(mockSession.id);
    });

    await t.test('settings proposals: MCP, masking, developerAuth apply/reject, stale and WS', async () => {
      const before = events.length;
      const proposal = await assistantTool(sessionId, 'propose_settings_change', {
        scope: 'global',
        explanation: 'Limit heavy commands',
        operations: [{ kind: 'app_setting', key: 'command_slots', value: '3' }],
      }) as SettingsProposal;
      assert.equal(proposal.status, 'pending');
      assert.equal(proposal.scope, 'global');
      await until(() => events.slice(before).some(event => event.type === 'settings_proposal'));
      await until(() => sessions.history(sessionId).some(event =>
        event.type === 'propose_settings_change'
        && event.payload.settings_proposal_id === proposal.id));
      assert.equal(settings.readSetting('command_slots').value !== '3', true);

      const stored = await json<SettingsProposal[]>(
        await request('GET', `/api/assistant/proposals?sessionId=${encodeURIComponent(sessionId)}`),
        200,
      );
      assert.ok(stored.some(item => item.id === proposal.id));
      assert.equal(JSON.stringify(stored).includes('before_snapshot'), false);

      const anonymousApply = await request('POST', `/api/assistant/proposals/${proposal.id}/apply`);
      assert.equal(anonymousApply.status, 403);
      const anonymousReject = await request('POST', `/api/assistant/proposals/${proposal.id}/reject`);
      assert.equal(anonymousReject.status, 403);
      for (const pathname of [
        '/api/assistant/proposals/missing/apply/',
        '/api/assistant/proposals/missing/APPLY',
        '/api/assistant/proposals/missing/reject/',
        '/api/assistant/proposals/missing/Reject',
      ]) {
        const response = await request('POST', pathname);
        assert.equal(response.status, 403, `${pathname} must stay protected by developerAuth`);
      }

      const applied = await json<SettingsProposal>(
        await request('POST', `/api/assistant/proposals/${proposal.id}/apply`, { token: developerToken }),
        200,
      );
      assert.equal(applied.status, 'applied');
      assert.equal(settings.readSetting('command_slots').value, '3');
      assert.ok(events.some(event =>
        event.type === 'settings_changed'
        && event.scope === 'global'
        && event.targetId === null
        && Array.isArray(event.areas)
        && (event.areas as string[]).includes('app_settings')));
      const repeatedApply = await request('POST', `/api/assistant/proposals/${proposal.id}/apply`, {
        token: developerToken,
      });
      assert.equal(repeatedApply.status, 409);
      await repeatedApply.json();

      const rejectedProposal = await assistantTool(sessionId, 'propose_settings_change', {
        scope: 'global',
        explanation: 'Change improvement notes',
        operations: [{ kind: 'app_setting', key: 'improvement-notes', value: 'Updated' }],
      }) as SettingsProposal;
      const rejected = await json<SettingsProposal>(
        await request('POST', `/api/assistant/proposals/${rejectedProposal.id}/reject`, { token: developerToken }),
        200,
      );
      assert.equal(rejected.status, 'rejected');
      const repeatedReject = await request('POST', `/api/assistant/proposals/${rejectedProposal.id}/reject`, {
        token: developerToken,
      });
      assert.equal(repeatedReject.status, 409);
      await repeatedReject.json();

      // Public operations and diff mask secret extra_env values; literal [REDACTED] is rejected.
      const secretProposal = await assistantTool(sessionId, 'propose_settings_change', {
        scope: 'project',
        target_id: project.id,
        explanation: 'Rotate project secret',
        operations: [{
          kind: 'project_update',
          patch: { extra_env: { API_SECRET: 'new-project-secret', PLAIN_VALUE: null } },
        }],
      }) as SettingsProposal;
      const publicJson = JSON.stringify(secretProposal);
      assert.ok(!publicJson.includes('new-project-secret'));
      assert.ok(publicJson.includes('[REDACTED]'));
      const op = secretProposal.operations[0] as { patch: { extra_env: Record<string, string | null> } };
      assert.equal(op.patch.extra_env.API_SECRET, '[REDACTED]');
      assert.equal(op.patch.extra_env.PLAIN_VALUE, null);

      assert.throws(
        () => assistant.createProposal(sessionId, {
          scope: 'project',
          target_id: project.id,
          explanation: 'Bad literal',
          operations: [{
            kind: 'project_update',
            patch: { extra_env: { API_SECRET: '[REDACTED]' } },
          }],
        }),
        (error: { status?: number }) => error.status === 400,
      );
      assert.throws(
        () => assistant.createProposal(sessionId, {
          scope: 'global',
          explanation: 'Global proxy is manual',
          operations: [{
            kind: 'global_git_settings',
            patch: { proxy_url: 'http://proxy.example:3128' },
          }],
        }),
        (error: { status?: number }) => error.status === 400,
      );

      // Stale application commits the stale status and answers 409.
      const descriptionProposal = await assistantTool(sessionId, 'propose_settings_change', {
        scope: 'project',
        target_id: project.id,
        explanation: 'Describe project',
        operations: [{ kind: 'project_update', patch: { description: 'AI proposed description' } }],
      }) as SettingsProposal;
      await projects.updateProject(project.id, { description: 'Developer manual description' });
      const staleResponse = await request('POST', `/api/assistant/proposals/${descriptionProposal.id}/apply`, {
        token: developerToken,
      });
      assert.equal(staleResponse.status, 409);
      await staleResponse.json();
      const afterStale = await json<SettingsProposal[]>(
        await request('GET', `/api/assistant/proposals?sessionId=${encodeURIComponent(sessionId)}`),
        200,
      );
      assert.equal(afterStale.find(item => item.id === descriptionProposal.id)?.status, 'stale');
      assert.ok(events.some(event =>
        event.type === 'settings_proposal'
        && (event.proposal as SettingsProposal).id === descriptionProposal.id
        && (event.proposal as SettingsProposal).status === 'stale'));
    });

    await t.test('restriction proposals from Assistant and settings_changed broadcast', async () => {
      sessions.updateSession(sessionId, { status: 'thinking' });
      const proposed = await callTool(sessionId, 'propose_restriction_rule', {
        scope: 'project',
        target_id: project.id,
        rule: {
          title: 'Protect env files',
          kind: 'read_file',
          match_mode: 'glob',
          pattern: '.env',
          action: 'deny',
        },
        explanation: 'Secrets must stay unreadable',
      });
      assert.equal(proposed.isError, undefined);
      const event = [...sessions.history(sessionId)].reverse().find(item => item.type === 'propose_restriction_rule');
      assert.ok(event, 'restriction proposal event must be stored');
      const restrictionProposal = event.payload.restrictionProposal as {
        scope: string;
        targetId: string | null;
      };
      assert.equal(restrictionProposal.scope, 'project');
      assert.equal(restrictionProposal.targetId, project.id);

      const before = events.length;
      const resolution = await json<{ status: string; ruleId: string }>(
        await request('POST', `/api/settings/restrictions/proposals/${sessionId}/${event.seq}`, {
          token: developerToken,
          body: {
            action: 'apply',
            rule: {
              title: 'Protect env files',
              kind: 'read_file',
              match_mode: 'glob',
              pattern: '.env',
              action: 'deny',
              description: '',
            },
          },
        }),
        200,
      );
      assert.equal(resolution.status, 'applied');
      assert.ok(resolution.ruleId);
      await until(() => events.slice(before).some(item =>
        item.type === 'settings_changed'
        && item.scope === 'project'
        && item.targetId === project.id
        && Array.isArray(item.areas)
        && (item.areas as string[]).includes('restrictions')));
    });
  } finally {
    stopBroadcast();
    server.close();
    if (previousToken === undefined) delete process.env.PLANGENT_UI_TOKEN;
    else process.env.PLANGENT_UI_TOKEN = previousToken;
  }
});
