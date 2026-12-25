import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

test('clean migrations create the five agent tables and initSessions restores interrupted sessions', async () => {
  const temporary = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-agent-schema-'));
  process.env.PLANGENT_DATA_DIR = path.join(temporary, 'data');
  try {
    const { getDb, closeDb } = await import('../../infrastructure/db/schema');
    await import('../../core-services');
    const settings = await import('../../core/settings');
    const agents = await import('../../infrastructure/agents/adapter');
    const coreAgents = await import('../../core/agents');
    const { findings } = await import('../../core/review/findings');

    const db = getDb();
    settings.initializeAgentPresets();
    agents.initSessions();

    const tables = new Set((db.prepare("SELECT name FROM sqlite_master WHERE type='table'").all() as { name: string }[]).map(row => row.name));
    for (const table of ['agent_sessions', 'agent_session_events', 'agent_prompt_queue', 'agent_acp_options', 'review_findings']) {
      assert.ok(tables.has(table), `${table} should be created by Node migrations`);
    }

    const agent = settings.listAgents()[0];
    assert.ok(agent, 'a seeded agent exists');
    db.prepare("INSERT INTO projects(id,name,repo_path,kind) VALUES ('project','Schema',?,'project')").run(temporary);

    const session = coreAgents.createAgentSession({
      project_id: 'project', agent_id: agent.id, role: 'chat', policy: 'read-only',
    });
    const event = agents.addEvent(session.id, 'user', { text: 'hello' });
    assert.equal(event.seq, 1);
    assert.equal(agents.history(session.id)[0].payload.text, 'hello');

    const queued = agents.enqueuePrompt(session.id, JSON.stringify([{ type: 'text', text: 'queued' }]));
    assert.equal(agents.queuedPrompts(session.id).length, 1);
    agents.editQueuedPrompt(session.id, queued.id, JSON.stringify([{ type: 'text', text: 'edited' }]));
    assert.equal(JSON.parse(agents.queuedPrompts(session.id)[0].content)[0].text, 'edited');

    const probeAgent = await settings.createAgent({
      name: 'Schema probe', command: process.execPath, acp_command: process.execPath,
      acp_args: [path.resolve('server/tests/support/mock-acp-agent.mjs')],
    });
    const probed = await agents.probeAgentOptions(probeAgent.id, true, '1.6.1');
    assert.ok(probed.at > 0);
    const options = agents.cachedAgentOptions(probeAgent.id);
    assert.equal(options?.at, probed.at);
    assert.equal(options?.modes?.currentModeId, 'default');

    db.prepare('INSERT INTO review_findings(id, session_id, file, line, severity, message) VALUES (?,?,?,?,?,?)')
      .run('finding-1', session.id, 'src/a.ts', 7, 'high', 'Check this');
    assert.deepEqual(findings(session.id).map(item => item.id), ['finding-1']);
    agents.updateSession(session.id, { status: 'ready' });

    const roleStatuses = [
      ['task-reviewer', 'thinking', 'error'],
      ['code-fixer', 'thinking', 'ready'],
      ['conflict-resolver', 'waiting', 'ready'],
      ['executor', 'thinking', 'waiting'],
      ['planner', 'starting', 'waiting'],
    ] as const;
    const interrupted = roleStatuses.map(([role, status]) => {
      const created = coreAgents.createAgentSession({
        project_id: 'project', agent_id: agent.id, role: role as never, policy: role === 'task-reviewer' ? 'read-only' : 'allow-all',
      });
      agents.updateSession(created.id, { status, reason: '' });
      return { id: created.id, expected: roleStatuses.find(item => item[0] === role)![2] };
    });

    closeDb();
    getDb();
    settings.initializeAgentPresets();
    agents.initSessions();

    for (const { id, expected } of interrupted) {
      const restored = agents.getSession(id);
      assert.equal(restored.status, expected);
      assert.equal(restored.reason, 'Приложение перезапущено. Продолжите сессию.');
    }
    assert.equal(agents.getSession(session.id).status, 'ready', 'ready sessions keep their status');
  } finally {
    try {
      const { closeDb } = await import('../../infrastructure/db/schema');
      closeDb();
    } catch { /* ignore cleanup errors */ }
    fs.rmSync(temporary, { recursive: true, force: true });
  }
});
