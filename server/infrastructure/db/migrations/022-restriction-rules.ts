import type Database from 'better-sqlite3';

export function addRestrictionRules(db: Database.Database): void {
  db.exec(`
    CREATE TABLE IF NOT EXISTS restriction_rules (
      id TEXT PRIMARY KEY,
      scope TEXT NOT NULL CHECK(scope IN ('global','group','project')),
      target_id TEXT,
      excluded TEXT NOT NULL DEFAULT '[]' CHECK(json_valid(excluded)),
      detached_from TEXT,
      kind TEXT NOT NULL CHECK(kind IN ('command','read_file','write_file')),
      pattern TEXT NOT NULL,
      match_mode TEXT NOT NULL CHECK(match_mode IN ('glob','substring','regex')),
      action TEXT NOT NULL DEFAULT 'ask' CHECK(action IN ('ask','deny')),
      enabled INTEGER NOT NULL DEFAULT 1 CHECK(enabled IN (0,1)),
      title TEXT NOT NULL,
      description TEXT NOT NULL DEFAULT '',
      created_at TEXT NOT NULL,
      updated_at TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS restriction_rules_scope_target ON restriction_rules(scope, target_id);
  `);
}
