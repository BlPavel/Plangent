import test from 'node:test';
import assert from 'node:assert/strict';
import Database from 'better-sqlite3';
import { migrate } from '../../infrastructure/db/schema';
import { addRestrictionRules } from '../../infrastructure/db/migrations/022-restriction-rules';

function openDatabase(): Database.Database {
  const db = new Database(':memory:');
  db.pragma('foreign_keys = ON');
  return db;
}

function tableExists(db: Database.Database): boolean {
  return Boolean(db.prepare("SELECT name FROM sqlite_master WHERE type='table' AND name='restriction_rules'").get());
}

function assertEmptyRestrictionRulesTable(db: Database.Database): void {
  assert.equal(tableExists(db), true);
  const columns = db.prepare('PRAGMA table_info(restriction_rules)').all() as { name: string; pk: number }[];
  assert.deepEqual(columns.map(column => column.name), [
    'id', 'scope', 'target_id', 'excluded', 'detached_from', 'kind', 'pattern',
    'match_mode', 'action', 'enabled', 'title', 'description', 'created_at', 'updated_at',
  ]);
  assert.equal(columns.find(column => column.name === 'id')?.pk, 1);
  const indexes = db.prepare('PRAGMA index_list(restriction_rules)').all() as { name: string }[];
  const indexedColumns = indexes.map(index =>
    (db.prepare(`PRAGMA index_info(${JSON.stringify(index.name)})`).all() as { name: string }[]).map(column => column.name));
  assert.ok(indexedColumns.some(names => names.join(',') === 'scope,target_id'), 'expected an index on (scope, target_id)');
  assert.equal((db.prepare('SELECT count(*) AS count FROM restriction_rules').get() as { count: number }).count, 0);
}

test('restriction_rules migration creates an empty table on a fresh database', () => {
  const fresh = openDatabase();
  try {
    migrate(fresh);
    migrate(fresh);
    assertEmptyRestrictionRulesTable(fresh);
  } finally { fresh.close(); }
});

test('legacy project commands become confirmation rules exactly once', () => {
  const existing = openDatabase();
  try {
    existing.exec(`CREATE TABLE projects (
      id TEXT PRIMARY KEY, name TEXT NOT NULL, repo_path TEXT NOT NULL,
      default_agent_id TEXT, config TEXT NOT NULL DEFAULT '{}',
      hide_from_git INTEGER NOT NULL DEFAULT 1, created_at TEXT NOT NULL DEFAULT (datetime('now')),
      kind TEXT NOT NULL DEFAULT 'project', key TEXT, group_id TEXT, icon TEXT NOT NULL DEFAULT '', description TEXT NOT NULL DEFAULT ''
    );
    INSERT INTO projects (id,name,repo_path,config) VALUES
      ('legacy','Legacy','/legacy','{"dangerous_commands":[" rm -rf / ","RM -RF /","git push --force","",null],"other":true}');`);
    addRestrictionRules(existing);
    existing.exec(`INSERT INTO restriction_rules
      (id, scope, target_id, kind, pattern, match_mode, action, enabled, title, created_at, updated_at)
      VALUES ('existing', 'project', 'legacy', 'command', 'GIT PUSH --FORCE', 'substring', 'deny', 0, 'Existing rule', '2026-01-01', '2026-01-01')`);

    migrate(existing);
    migrate(existing);
    assert.deepEqual(existing.prepare(`
      SELECT scope, target_id, kind, match_mode, pattern, action, enabled, title FROM restriction_rules ORDER BY pattern
    `).all(), [
      { scope: 'project', target_id: 'legacy', kind: 'command', match_mode: 'substring', pattern: 'GIT PUSH --FORCE', action: 'deny', enabled: 0, title: 'Existing rule' },
      { scope: 'project', target_id: 'legacy', kind: 'command', match_mode: 'substring', pattern: 'rm -rf /', action: 'ask', enabled: 1, title: 'rm -rf /' },
    ]);
    assert.deepEqual(existing.prepare('SELECT config FROM projects WHERE id=?').get('legacy'),
      { config: '{"other":true}' });

    existing.prepare("DELETE FROM restriction_rules WHERE action='ask'").run();
    migrate(existing);
    assert.deepEqual(existing.prepare('SELECT id FROM restriction_rules').all(), [{ id: 'existing' }]);
  } finally { existing.close(); }
});

test('restriction_rules enforces defaults and check constraints', () => {
  const db = openDatabase();
  try {
    migrate(db);
    const insert = db.prepare(`INSERT INTO restriction_rules
      (id, scope, target_id, excluded, detached_from, kind, pattern, match_mode, action, enabled, title, description, created_at, updated_at)
      VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`);
    insert.run('rule', 'global', null, '[]', null, 'command', 'rm -rf', 'substring', 'ask', 1, 'Title', '', '2026-01-01', '2026-01-01');

    const minimal = db.prepare(`INSERT INTO restriction_rules
      (id, scope, kind, pattern, match_mode, title, created_at, updated_at)
      VALUES ('minimal', 'project', 'read_file', '.env', 'glob', 'No env', '2026-01-01', '2026-01-01')`);
    minimal.run();
    assert.deepEqual(db.prepare('SELECT target_id, excluded, detached_from, action, enabled, description FROM restriction_rules WHERE id=?').get('minimal'), {
      target_id: null, excluded: '[]', detached_from: null, action: 'ask', enabled: 1, description: '',
    });

    const invalidCases: [string, string][] = [
      ['scope', "INSERT INTO restriction_rules (id,scope,kind,pattern,match_mode,title,created_at,updated_at) VALUES ('bad','user','command','x','regex','bad','t','t')"],
      ['kind', "INSERT INTO restriction_rules (id,scope,kind,pattern,match_mode,title,created_at,updated_at) VALUES ('bad','global','network','x','regex','bad','t','t')"],
      ['match_mode', "INSERT INTO restriction_rules (id,scope,kind,pattern,match_mode,title,created_at,updated_at) VALUES ('bad','global','command','x','exact','bad','t','t')"],
      ['action', "INSERT INTO restriction_rules (id,scope,kind,pattern,match_mode,action,title,created_at,updated_at) VALUES ('bad','global','command','x','regex','allow','bad','t','t')"],
      ['enabled', "INSERT INTO restriction_rules (id,scope,kind,pattern,match_mode,enabled,title,created_at,updated_at) VALUES ('bad','global','command','x','regex',2,'bad','t','t')"],
      ['excluded', "INSERT INTO restriction_rules (id,scope,kind,pattern,match_mode,excluded,title,created_at,updated_at) VALUES ('bad','global','command','x','regex','not-json','bad','t','t')"],
    ];
    for (const [field, sql] of invalidCases) {
      assert.throws(() => db.exec(sql), /CHECK constraint failed/, `expected ${field} constraint to fail`);
    }
  } finally { db.close(); }
});
