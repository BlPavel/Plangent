import test from 'node:test';
import assert from 'node:assert/strict';
import Database from 'better-sqlite3';
import { migrate } from '../../infrastructure/db/schema';
import { makeSessionProjectNullable } from '../../infrastructure/db/migrations/029-nullable-session-project';
import { addSettingsProposalsSchema } from '../../infrastructure/db/migrations/030-settings-proposals';

function legacySessionsDatabase(): Database.Database {
  const db = new Database(':memory:');
  db.pragma('foreign_keys = ON');
  db.exec(`
    CREATE TABLE projects (id TEXT PRIMARY KEY);
    CREATE TABLE agents (id TEXT PRIMARY KEY);
    CREATE TABLE tasks (
      id TEXT PRIMARY KEY,
      project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE
    );
    CREATE TABLE agent_sessions (
      id TEXT PRIMARY KEY,
      project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
      task_id TEXT REFERENCES tasks(id) ON DELETE CASCADE,
      step_ids TEXT NOT NULL DEFAULT '[]',
      role TEXT NOT NULL,
      agent_id TEXT NOT NULL REFERENCES agents(id),
      model TEXT NOT NULL DEFAULT '',
      acp_session_id TEXT,
      title TEXT NOT NULL,
      status TEXT NOT NULL,
      reason TEXT NOT NULL DEFAULT '',
      policy TEXT NOT NULL,
      metadata TEXT NOT NULL DEFAULT '{}',
      created_at TEXT NOT NULL DEFAULT (datetime('now')),
      updated_at TEXT NOT NULL DEFAULT (datetime('now'))
    );
    CREATE INDEX idx_agent_sessions_task_project ON agent_sessions(task_id, project_id);
    CREATE TABLE agent_session_events (
      session_id TEXT NOT NULL REFERENCES agent_sessions(id) ON DELETE CASCADE,
      seq INTEGER NOT NULL,
      type TEXT NOT NULL,
      payload TEXT NOT NULL,
      created_at TEXT NOT NULL DEFAULT (datetime('now')),
      PRIMARY KEY(session_id, seq)
    );
    CREATE TABLE agent_prompt_queue (
      id TEXT PRIMARY KEY,
      session_id TEXT NOT NULL REFERENCES agent_sessions(id) ON DELETE CASCADE,
      content TEXT NOT NULL,
      created_at TEXT NOT NULL DEFAULT (datetime('now'))
    );
    CREATE TABLE review_findings (
      id TEXT PRIMARY KEY,
      session_id TEXT NOT NULL REFERENCES agent_sessions(id) ON DELETE CASCADE,
      file TEXT NOT NULL,
      line INTEGER NOT NULL,
      severity TEXT NOT NULL,
      message TEXT NOT NULL
    );
    INSERT INTO projects (id) VALUES ('project-1');
    INSERT INTO agents (id) VALUES ('agent-1');
    INSERT INTO tasks (id, project_id) VALUES ('task-1', 'project-1');
    INSERT INTO agent_sessions
      (id, project_id, task_id, step_ids, role, agent_id, model, acp_session_id,
       title, status, reason, policy, metadata)
    VALUES
      ('session-1', 'project-1', 'task-1', '["p1"]', 'chat', 'agent-1', 'gpt-5', 'acp-1',
       'Saved chat', 'ready', '', 'ask', '{"briefing":"kept"}');
    INSERT INTO agent_session_events (session_id, seq, type, payload)
      VALUES ('session-1', 1, 'user', '{"text":"hello"}');
    INSERT INTO agent_prompt_queue (id, session_id, content)
      VALUES ('queue-1', 'session-1', '{"blocks":[]}');
    INSERT INTO review_findings (id, session_id, file, line, severity, message)
      VALUES ('finding-1', 'session-1', 'src/a.ts', 7, 'high', 'Check this');
  `);
  return db;
}

function count(db: Database.Database, table: string, where = '1 = 1'): number {
  return (db.prepare(`SELECT COUNT(*) AS count FROM ${table} WHERE ${where}`).get() as { count: number }).count;
}

test('029 makes agent_sessions.project_id nullable, preserves children and is idempotent', () => {
  const db = legacySessionsDatabase();
  try {
    makeSessionProjectNullable(db);

    const columns = db.prepare('PRAGMA table_info(agent_sessions)').all() as { name: string; notnull: number }[];
    assert.equal(columns.find(column => column.name === 'project_id')?.notnull, 0);
    const foreignKeys = db.prepare('PRAGMA foreign_key_list(agent_sessions)').all() as {
      table: string; from: string; on_delete: string;
    }[];
    assert.ok(foreignKeys.some(key => key.from === 'project_id' && key.table === 'projects' && key.on_delete === 'CASCADE'));
    assert.equal(db.pragma('foreign_keys', { simple: true }), 1);
    assert.deepEqual(db.pragma('foreign_key_check'), []);

    assert.deepEqual(
      db.prepare('SELECT id, project_id, task_id, step_ids, role, agent_id, model, acp_session_id, title, status, reason, policy, metadata FROM agent_sessions').get(),
      {
        id: 'session-1', project_id: 'project-1', task_id: 'task-1', step_ids: '["p1"]',
        role: 'chat', agent_id: 'agent-1', model: 'gpt-5', acp_session_id: 'acp-1',
        title: 'Saved chat', status: 'ready', reason: '', policy: 'ask', metadata: '{"briefing":"kept"}',
      },
    );
    assert.equal(count(db, 'agent_session_events'), 1);
    assert.equal(count(db, 'agent_prompt_queue'), 1);
    assert.equal(count(db, 'review_findings'), 1);
    assert.deepEqual(
      db.prepare('SELECT seq, type, payload FROM agent_session_events').get(),
      { seq: 1, type: 'user', payload: '{"text":"hello"}' },
    );
    assert.deepEqual(
      db.prepare('SELECT content FROM agent_prompt_queue').get(),
      { content: '{"blocks":[]}' },
    );
    assert.deepEqual(
      db.prepare('SELECT file, line, severity, message FROM review_findings').get(),
      { file: 'src/a.ts', line: 7, severity: 'high', message: 'Check this' },
    );
    const indexes = new Set(
      (db.prepare("SELECT name FROM sqlite_master WHERE type = 'index' AND tbl_name = 'agent_sessions'").all() as { name: string }[])
        .map(row => row.name),
    );
    assert.ok(indexes.has('idx_agent_sessions_task_project'));
    assert.ok(indexes.has('idx_agent_sessions_role'));

    db.prepare("INSERT INTO agent_sessions (id, project_id, role, agent_id, title, status, policy) VALUES ('global-1', NULL, 'assistant', 'agent-1', 'Assistant', 'ready', 'read-only')").run();
    makeSessionProjectNullable(db);
    assert.equal(count(db, 'agent_sessions'), 2);
    assert.equal(count(db, 'agent_session_events'), 1);
    assert.equal((db.prepare("SELECT project_id FROM agent_sessions WHERE id = 'global-1'").get() as { project_id: string | null }).project_id, null);
    assert.deepEqual(db.pragma('foreign_key_check'), []);

    db.prepare("DELETE FROM projects WHERE id = 'project-1'").run();
    assert.equal(count(db, 'agent_sessions'), 1);
    assert.equal(count(db, 'agent_sessions', "id = 'global-1'"), 1);
    assert.equal(count(db, 'agent_session_events'), 0);
    assert.equal(count(db, 'agent_prompt_queue'), 0);
    assert.equal(count(db, 'review_findings'), 0);
  } finally {
    db.close();
  }
});

test('030 creates settings_proposals whose rows cascade with their session', () => {
  const db = legacySessionsDatabase();
  try {
    makeSessionProjectNullable(db);
    addSettingsProposalsSchema(db);
    addSettingsProposalsSchema(db);
    db.prepare(`
      INSERT INTO settings_proposals (id, session_id, scope, target_id, status, data)
      VALUES ('proposal-1', 'session-1', 'project', 'project-1', 'pending', '{"target_name":"Schema"}')
    `).run();
    const indexes = new Set(
      (db.prepare("SELECT name FROM sqlite_master WHERE type = 'index' AND tbl_name = 'settings_proposals'").all() as { name: string }[])
        .map(row => row.name),
    );
    assert.ok(indexes.has('idx_settings_proposals_session'));

    db.prepare("DELETE FROM agent_sessions WHERE id = 'session-1'").run();
    assert.equal(count(db, 'settings_proposals'), 0);
    assert.equal(count(db, 'agent_session_events'), 0);
    assert.equal(count(db, 'agent_prompt_queue'), 0);
    assert.equal(count(db, 'review_findings'), 0);
    assert.deepEqual(db.pragma('foreign_key_check'), []);
  } finally {
    db.close();
  }
});

test('full migrations create the nullable session schema and settings_proposals', () => {
  const db = new Database(':memory:');
  db.pragma('foreign_keys = ON');
  try {
    migrate(db);
    migrate(db);
    const columns = db.prepare('PRAGMA table_info(agent_sessions)').all() as { name: string; notnull: number }[];
    const project = columns.find(column => column.name === 'project_id');
    assert.ok(project);
    assert.equal(project.notnull, 0);
    assert.ok(db.prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'settings_proposals'").get());
    assert.ok(db.prepare("SELECT 1 FROM sqlite_master WHERE type = 'index' AND name = 'idx_settings_proposals_session'").get());
    assert.ok(db.prepare("SELECT 1 FROM sqlite_master WHERE type = 'index' AND name = 'idx_agent_sessions_role'").get());
    assert.deepEqual(db.pragma('foreign_key_check'), []);
  } finally {
    db.close();
  }
});
