import { randomUUID } from 'node:crypto';
import type Database from 'better-sqlite3';

export function migrateDangerousCommands(db: Database.Database): void {
  const projects = db.prepare(`
    SELECT id, config FROM projects
    WHERE kind = 'project'
      AND CASE WHEN json_valid(config) THEN json_type(config, '$.dangerous_commands') END = 'array'
  `);
  const existingRules = db.prepare(`
    SELECT pattern FROM restriction_rules
    WHERE scope = 'project' AND target_id = ? AND kind = 'command' AND match_mode = 'substring'
  `);
  const insert = db.prepare(`
    INSERT INTO restriction_rules (id, scope, target_id, kind, pattern, match_mode, title, created_at, updated_at)
    VALUES (?, 'project', ?, 'command', ?, 'substring', ?, ?, ?)
  `);
  const clear = db.prepare("UPDATE projects SET config = json_remove(config, '$.dangerous_commands') WHERE id = ?");

  db.transaction(() => {
    const now = new Date().toISOString();
    for (const project of projects.all() as { id: string; config: string }[]) {
      const { dangerous_commands: commands } = JSON.parse(project.config) as { dangerous_commands: unknown[] };
      const patterns = new Set((existingRules.all(project.id) as { pattern: string }[])
        .map(rule => rule.pattern.toLowerCase()));
      for (const command of commands) {
        const pattern = typeof command === 'string' ? command.trim() : '';
        const key = pattern.toLowerCase();
        if (!pattern || patterns.has(key)) continue;
        insert.run(randomUUID(), project.id, pattern, pattern, now, now);
        patterns.add(key);
      }
      // Removing the migrated field in the same transaction prevents deleted rules from reappearing.
      clear.run(project.id);
    }
  }).immediate();
}
