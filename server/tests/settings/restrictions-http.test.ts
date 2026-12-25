import assert from 'node:assert/strict';
import { once } from 'node:events';
import fs from 'node:fs';
import type { AddressInfo } from 'node:net';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import express from 'express';
import type {
  ResolvedRestrictionRule,
  RestrictionRuleInput,
  RestrictionRuleOverrides,
  RestrictionRuleRecord,
  RestrictionProposalResolution,
} from '@contracts';

test('restriction rules HTTP API requires the developer token and supports CRUD, exclusion, restore and partial detach', async (t) => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-restrictions-http-'));
  process.env.PLANGENT_DATA_DIR = path.join(root, 'data');
  const developerToken = 'test-developer-token-0123456789abcdef';
  const previousToken = process.env.PLANGENT_UI_TOKEN;
  process.env.PLANGENT_UI_TOKEN = developerToken;
  const repoRoot = path.join(root, 'project');
  fs.mkdirSync(repoRoot, { recursive: true });

  await import('../../core-services');
  const { createProject } = await import('../../core/projects');
  const { closeDb } = await import('../../infrastructure/db/schema');
  const { settingsRouter } = await import('../../api/http/routes/settings');
  const { agentEnv } = await import('../../core/agents/sessions/env');
  const { initSessions, createAgent, createAgentSession, history, updateSession } = await import('../../core/agents');
  const { callTool } = await import('../../api/mcp/server');

  const app = express();
  app.use(express.json());
  app.use('/api/settings', settingsRouter);
  const server = app.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const port = (server.address() as AddressInfo).port;
  const base = `http://127.0.0.1:${port}`;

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
    assert.equal(response.status, expectedStatus);
    return response.json() as Promise<T>;
  }

  try {
    const group = createProject({ kind: 'group', name: 'Restriction group' });
    const project = createProject({ name: 'Restriction project', repo_path: repoRoot, group_id: group.id });

    await t.test('rejects local requests without a valid developer token', async () => {
      const anonymous = await request('GET', '/api/settings/restrictions?scope=global', {
        headers: { Origin: base },
      });
      assert.equal(anonymous.status, 403);
      await anonymous.json();

      const wrongToken = await request('GET', '/api/settings/restrictions?scope=global', {
        token: 'wrong-developer-token',
        headers: { Origin: base },
      });
      assert.equal(wrongToken.status, 403);
      await wrongToken.json();

      const untrustedOrigin = await request('GET', '/api/settings/restrictions?scope=global', {
        token: developerToken,
        headers: { Origin: 'https://untrusted.invalid' },
      });
      assert.equal(untrustedOrigin.status, 403);
      await untrustedOrigin.json();
    });

    await t.test('supports CRUD, exclude/restore and atomic detach with a single override', async () => {
      const initial = await json<unknown[]>(
        await request('GET', '/api/settings/restrictions?scope=global', { token: developerToken }),
        200,
      );
      assert.deepEqual(initial, []);

      const secretsInput: RestrictionRuleInput = {
        scope: 'global',
        target_id: null,
        kind: 'read_file',
        pattern: '.env',
        match_mode: 'glob',
        action: 'ask',
        enabled: true,
        title: 'Secrets',
        description: 'Do not read environment files',
      };
      const secrets = await json<RestrictionRuleRecord>(
        await request('POST', '/api/settings/restrictions', { token: developerToken, body: secretsInput }),
        200,
      );
      assert.equal(secrets.scope, 'global');
      assert.equal(secrets.target_id, null);
      assert.deepEqual(secrets.excluded, []);
      assert.equal(secrets.detached_from, null);
      assert.equal(secrets.kind, 'read_file');
      assert.equal(secrets.pattern, '.env');
      assert.equal(secrets.match_mode, 'glob');
      assert.equal(secrets.action, 'ask');
      assert.equal(secrets.enabled, true);
      assert.equal(secrets.title, 'Secrets');

      const network = await json<RestrictionRuleRecord>(
        await request('POST', '/api/settings/restrictions', {
          token: developerToken,
          body: {
            scope: 'group',
            target_id: group.id,
            kind: 'command',
            pattern: 'curl',
            match_mode: 'substring',
            action: 'ask',
            enabled: true,
            title: 'Network access',
            description: '',
          },
        }),
        200,
      );
      assert.equal(network.scope, 'group');
      assert.equal(network.target_id, group.id);

      const globalRules = await json<ResolvedRestrictionRule[]>(
        await request('GET', '/api/settings/restrictions?scope=global', { token: developerToken }),
        200,
      );
      assert.deepEqual(globalRules.map(entry => [entry.rule.id, entry.origin]), [[secrets.id, 'global']]);

      const projectRules = await json<ResolvedRestrictionRule[]>(
        await request('GET', `/api/settings/restrictions?scope=project&targetId=${project.id}`, { token: developerToken }),
        200,
      );
      assert.deepEqual(projectRules.map(entry => [entry.rule.id, entry.origin]), [
        [secrets.id, 'global'],
        [network.id, 'group'],
      ]);

      const updated = await json<RestrictionRuleRecord>(
        await request('PUT', `/api/settings/restrictions/${secrets.id}`, {
          token: developerToken,
          body: {
            ...secretsInput,
            action: 'deny',
            title: 'Secrets updated',
            description: 'Changed description',
          },
        }),
        200,
      );
      assert.equal(updated.id, secrets.id);
      assert.equal(updated.action, 'deny');
      assert.equal(updated.title, 'Secrets updated');
      assert.equal(updated.description, 'Changed description');

      const excluded = await json<RestrictionRuleRecord>(
        await request('POST', `/api/settings/restrictions/${network.id}/exclude`, {
          token: developerToken,
          body: { projectId: project.id, excluded: true },
        }),
        200,
      );
      assert.ok(excluded.excluded.includes(project.id));

      const restored = await json<RestrictionRuleRecord>(
        await request('POST', `/api/settings/restrictions/${network.id}/exclude`, {
          token: developerToken,
          body: { projectId: project.id, excluded: false },
        }),
        200,
      );
      assert.equal(restored.excluded.includes(project.id), false);

      const overrides: RestrictionRuleOverrides = { action: 'ask' };
      const detached = await json<RestrictionRuleRecord>(
        await request('POST', `/api/settings/restrictions/${secrets.id}/detach`, {
          token: developerToken,
          body: { projectId: project.id, overrides },
        }),
        200,
      );
      assert.notEqual(detached.id, secrets.id);
      assert.equal(detached.scope, 'project');
      assert.equal(detached.target_id, project.id);
      assert.equal(detached.detached_from, secrets.id);
      assert.equal(detached.action, 'ask');
      assert.equal(detached.kind, updated.kind);
      assert.equal(detached.pattern, updated.pattern);
      assert.equal(detached.match_mode, updated.match_mode);
      assert.equal(detached.enabled, updated.enabled);
      assert.equal(detached.title, updated.title);
      assert.equal(detached.description, updated.description);

      const parent = await json<ResolvedRestrictionRule[]>(
        await request('GET', '/api/settings/restrictions?scope=global', { token: developerToken }),
        200,
      );
      assert.ok(parent.find(entry => entry.rule.id === secrets.id)?.rule.excluded.includes(project.id));

      const afterDetach = await json<ResolvedRestrictionRule[]>(
        await request('GET', `/api/settings/restrictions?scope=project&targetId=${project.id}`, { token: developerToken }),
        200,
      );
      assert.equal(afterDetach.find(entry => entry.rule.id === detached.id)?.origin, 'project');
      assert.ok(afterDetach.find(entry => entry.rule.id === secrets.id)?.rule.excluded.includes(project.id));

      const removed = await json<{ ok: true }>(
        await request('DELETE', `/api/settings/restrictions/${detached.id}`, { token: developerToken }),
        200,
      );
      assert.deepEqual(removed, { ok: true });

      const afterDelete = await json<ResolvedRestrictionRule[]>(
        await request('GET', `/api/settings/restrictions?scope=project&targetId=${project.id}`, { token: developerToken }),
        200,
      );
      assert.equal(afterDelete.some(entry => entry.rule.id === detached.id), false);
    });

    await t.test('returns 400 for invalid patterns and 404 for unknown rules', async () => {
      const invalidRegex = await request('POST', '/api/settings/restrictions', {
        token: developerToken,
        body: {
          scope: 'global',
          target_id: null,
          kind: 'command',
          pattern: '[',
          match_mode: 'regex',
          action: 'ask',
          enabled: true,
          title: 'Broken regex',
          description: '',
        },
      });
      assert.equal(invalidRegex.status, 400);
      await invalidRegex.json();

      const invalidGlob = await request('POST', '/api/settings/restrictions', {
        token: developerToken,
        body: {
          scope: 'global',
          target_id: null,
          kind: 'write_file',
          pattern: '[unclosed',
          match_mode: 'glob',
          action: 'deny',
          enabled: true,
          title: 'Broken glob',
          description: '',
        },
      });
      assert.equal(invalidGlob.status, 400);
      await invalidGlob.json();

      const invalidScope = await request('GET', '/api/settings/restrictions?scope=unknown', { token: developerToken });
      assert.equal(invalidScope.status, 400);
      await invalidScope.json();

      const missingDelete = await request('DELETE', '/api/settings/restrictions/missing-rule', { token: developerToken });
      assert.equal(missingDelete.status, 404);
      await missingDelete.json();

      const missingExclude = await request('POST', '/api/settings/restrictions/missing-rule/exclude', {
        token: developerToken,
        body: { projectId: project.id, excluded: true },
      });
      assert.equal(missingExclude.status, 404);
      await missingExclude.json();
    });

    await t.test('agent drafts require developer approval and stay at their originating level', async () => {
      initSessions();
      const agent = await createAgent({ name: 'Restrictions librarian', command: process.execPath, acp_command: process.execPath });
      const rule = { kind: 'read_file', match_mode: 'glob', action: 'deny', pattern: 'Proposed README.md', title: 'Draft README' };
      const propose = async (scope: 'project' | 'global') => {
        const session = createAgentSession({ project_id: project.id, agent_id: agent.id, role: 'librarian', policy: 'read-only',
          metadata: { library_section: 'restrictions', library_scope: scope } });
        updateSession(session.id, { status: 'thinking' });
        await assert.rejects(callTool(session.id, 'propose_library_change', {}), /Tool not allowed/);
        const result = await callTool(session.id, 'propose_restriction_rule', {
          rule: { ...rule, scope: scope === 'global' ? 'project' : 'global', target_id: group.id }, explanation: 'Protect the README',
        });
        assert.equal(result.isError, undefined);
        const event = history(session.id).find(event => event.type === 'propose_restriction_rule');
        assert.ok(event);
        return `/api/settings/restrictions/proposals/${session.id}/${event.seq}`;
      };

      const projectProposal = await propose('project');
      const current = async (scope: 'project' | 'global') => json<ResolvedRestrictionRule[]>(await request('GET',
        `/api/settings/restrictions?scope=${scope}${scope === 'project' ? '&targetId=' + project.id : ''}`, { token: developerToken }), 200);
      assert.ok(!(await current('project')).some(entry => entry.rule.title === rule.title));
      const body = { action: 'apply', rule: { ...rule, pattern: 'README.md', title: 'Edited README', scope: 'global', target_id: group.id } };
      assert.equal((await request('POST', projectProposal, { body })).status, 403);
      const applied = await json<RestrictionProposalResolution>(await request('POST', projectProposal, { body, token: developerToken }), 200);
      assert.equal(applied.status, 'applied');
      const replay = await json<RestrictionProposalResolution>(await request('POST', projectProposal, { body, token: developerToken }), 200);
      assert.deepEqual(replay, applied);
      const saved = (await current('project')).filter(entry => entry.rule.title === 'Edited README');
      assert.equal(saved.length, 1);
      assert.equal(saved[0].rule.target_id, project.id);
      assert.equal(saved[0].rule.pattern, 'README.md');
      assert.equal(saved[0].rule.enabled, true);
      assert.ok(!(await current('global')).some(entry => entry.rule.id === applied.ruleId));

      const globalProposal = await propose('global');
      const rejected = await json<RestrictionProposalResolution>(await request('POST', globalProposal, {
        body: { action: 'reject' }, token: developerToken,
      }), 200);
      assert.equal(rejected.status, 'rejected');
      assert.equal((await request('POST', globalProposal, { body, token: developerToken })).status, 409);

      const globalPath = await propose('global');
      const global = await json<RestrictionProposalResolution>(await request('POST', globalPath, {
        body: { action: 'apply', rule: { ...rule, scope: 'project', target_id: project.id } }, token: developerToken,
      }), 200);
      const globalRule = (await current('global')).find(entry => entry.rule.id === global.ruleId);
      assert.equal(globalRule?.rule.scope, 'global');
      assert.equal(globalRule?.rule.target_id, null);
    });

    await t.test('strips developer tokens from the agent environment', () => {
      const env = agentEnv(
        { PLANGENT_UI_TOKEN: 'secret', VITE_PLANGENT_UI_TOKEN: 'secret-vite', KEEP_ME: '1' },
        { ANOTHER: '2' },
      );
      assert.equal(Object.hasOwn(env, 'PLANGENT_UI_TOKEN'), false);
      assert.equal(Object.hasOwn(env, 'VITE_PLANGENT_UI_TOKEN'), false);
      assert.equal(env.KEEP_ME, '1');
      assert.equal(env.ANOTHER, '2');
    });
  } finally {
    await new Promise<void>((resolve, reject) => {
      server.close(error => error ? reject(error) : resolve());
    });
    closeDb();
    if (previousToken === undefined) delete process.env.PLANGENT_UI_TOKEN;
    else process.env.PLANGENT_UI_TOKEN = previousToken;
    fs.rmSync(root, { recursive: true, force: true });
  }
});
