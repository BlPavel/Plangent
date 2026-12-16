import { randomUUID } from 'crypto';
import { getDb } from '../../schema';
import type { AgentSession, SessionEvent } from '@contracts';
export function initSessions(): void {
  getDb().exec(`
    CREATE TABLE IF NOT EXISTS agent_sessions (
      id TEXT PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
      task_id TEXT REFERENCES tasks(id) ON DELETE CASCADE,
      step_ids TEXT NOT NULL DEFAULT '[]', role TEXT NOT NULL, agent_id TEXT NOT NULL REFERENCES agents(id),
      model TEXT NOT NULL DEFAULT '', acp_session_id TEXT, title TEXT NOT NULL, status TEXT NOT NULL,
      reason TEXT NOT NULL DEFAULT '', policy TEXT NOT NULL, metadata TEXT NOT NULL DEFAULT '{}',
      created_at TEXT NOT NULL DEFAULT (datetime('now')), updated_at TEXT NOT NULL DEFAULT (datetime('now'))
    );
    CREATE INDEX IF NOT EXISTS idx_agent_sessions_task_project ON agent_sessions(task_id, project_id);
    CREATE TABLE IF NOT EXISTS agent_session_events (
      session_id TEXT NOT NULL REFERENCES agent_sessions(id) ON DELETE CASCADE,
      seq INTEGER NOT NULL, type TEXT NOT NULL, payload TEXT NOT NULL,
      created_at TEXT NOT NULL DEFAULT (datetime('now')), PRIMARY KEY(session_id, seq)
    );
    CREATE TABLE IF NOT EXISTS agent_prompt_queue (
      id TEXT PRIMARY KEY, session_id TEXT NOT NULL REFERENCES agent_sessions(id) ON DELETE CASCADE,
      content TEXT NOT NULL, created_at TEXT NOT NULL DEFAULT (datetime('now'))
    );
    CREATE TABLE IF NOT EXISTS review_findings (
      id TEXT PRIMARY KEY, session_id TEXT NOT NULL REFERENCES agent_sessions(id) ON DELETE CASCADE,
      file TEXT NOT NULL, line INTEGER NOT NULL, severity TEXT NOT NULL, message TEXT NOT NULL
    );
    -- A code fixer and a conflict resolver are driven by their panels, not by a reply in a chat: after a restart they are simply idle.
    UPDATE agent_sessions SET status=CASE WHEN role='task-reviewer' THEN 'error' WHEN role IN ('code-fixer','conflict-resolver') THEN 'ready' ELSE 'waiting' END,
      reason='Приложение перезапущено. Продолжите сессию.'
      WHERE status IN ('starting', 'thinking', 'waiting');
  `);
}
function parse(row: unknown): AgentSession {
  const r = row as AgentSession & { step_ids: string; metadata: string };
  return { ...r, step_ids: JSON.parse(r.step_ids), metadata: JSON.parse(r.metadata) };
}
const sessionsWithActivity = `SELECT s.*, CASE WHEN s.role = 'chat' THEN (
  SELECT strftime('%Y-%m-%dT%H:%M:%fZ', e.created_at) FROM agent_session_events e
  WHERE e.session_id = s.id AND e.type IN ('user', 'assistant') ORDER BY e.seq DESC LIMIT 1
) END AS last_message_at FROM agent_sessions s`;

export function getSession(id: string): AgentSession {
  const row = getDb().prepare(`${sessionsWithActivity} WHERE s.id=?`).get(id);
  if (!row) throw new Error('Сессия не найдена');
  return parse(row);
}
export function listSessions(projectId?: string): AgentSession[] {
  return (projectId ? getDb().prepare(`${sessionsWithActivity} WHERE s.project_id=? ORDER BY s.created_at DESC, s.rowid DESC`).all(projectId)
    : getDb().prepare(`${sessionsWithActivity} ORDER BY s.created_at DESC, s.rowid DESC`).all()).map(parse);
}
export function listTaskSessions(projectId: string, taskId: string): AgentSession[] {
  return getDb().prepare(`${sessionsWithActivity} WHERE s.task_id=? AND s.project_id=? ORDER BY s.created_at DESC, s.rowid DESC`)
    .all(taskId, projectId).map(parse);
}
export function createSession(data: Pick<AgentSession, 'project_id' | 'agent_id' | 'role' | 'policy'> & Partial<AgentSession>): AgentSession {
  const id = randomUUID();
  getDb().prepare(`INSERT INTO agent_sessions
    (id, project_id, task_id, step_ids, role, agent_id, model, title, status, policy)
    VALUES (?, ?, ?, ?, ?, ?, ?, ?, 'starting', ?)`).run(id, data.project_id, data.task_id ?? null,
    JSON.stringify(data.step_ids ?? []), data.role, data.agent_id, data.model ?? '', data.title ?? 'Новый чат', data.policy);
  const metadata = { ...data.metadata, ...(data.title !== undefined ? { titleSource: 'custom' } : {}) };
  if (Object.keys(metadata).length) getDb().prepare('UPDATE agent_sessions SET metadata=? WHERE id=?').run(JSON.stringify(metadata), id);
  const session = getSession(id);
  return session;
}
export function updateSession(id: string, data: Partial<AgentSession>): AgentSession {
  const allowed = ['title', 'status', 'reason', 'agent_id', 'model', 'acp_session_id', 'policy', 'metadata'];
  const entries = Object.entries(data).filter(([key]) => allowed.includes(key));
  if (entries.length) getDb().prepare(`UPDATE agent_sessions SET ${entries.map(([k]) => `${k}=?`).join(',')}, updated_at=datetime('now') WHERE id=?`)
    .run(...entries.map(([k, v]) => k === 'metadata' ? JSON.stringify(v) : v), id);
  const session = getSession(id);
  return session;
}
export function addEvent(id: string, type: string, payload: Record<string, unknown>): SessionEvent {
  const db = getDb();
  const event = db.transaction(() => {
    const { seq } = db.prepare('SELECT COALESCE(MAX(seq),0)+1 AS seq FROM agent_session_events WHERE session_id=?').get(id) as { seq: number };
    const created_at = new Date().toISOString();
    db.prepare('INSERT INTO agent_session_events(session_id,seq,type,payload,created_at) VALUES (?,?,?,?,?)').run(id, seq, type, JSON.stringify(payload), created_at);
    return { session_id: id, seq, type, payload, created_at };
  })();
  return event;
}
export function history(id: string): SessionEvent[] {
  getSession(id);
  return (getDb().prepare('SELECT * FROM agent_session_events WHERE session_id=? ORDER BY seq').all(id) as (SessionEvent & { payload: string })[])
    .map(e => ({ ...e, payload: JSON.parse(e.payload) }));
}
/** Payload of the latest `tool_call` event with this id, read without loading the whole transcript. */
export function toolCallPayload(id: string, toolCallId: string): Record<string, unknown> | undefined {
  const row = getDb().prepare("SELECT payload FROM agent_session_events WHERE session_id=? AND type='tool_call' AND json_extract(payload,'$.toolCallId')=? ORDER BY seq DESC LIMIT 1")
    .get(id, toolCallId) as { payload: string } | undefined;
  return row ? JSON.parse(row.payload) : undefined;
}
export function deleteSession(id: string): void {
  const db = getDb();
  db.transaction(() => {
    // Sessions predate code reviews; support installations/tests without the review tables.
    if (db.prepare("SELECT 1 FROM sqlite_master WHERE type='table' AND name='code_review_round'").get())
      db.prepare('UPDATE code_review_round SET session_id=NULL WHERE session_id=?').run(id);
    db.prepare('DELETE FROM agent_sessions WHERE id=?').run(id);
  })();
}
export function findings(sessionId: string): ReviewFinding[] {
  getSession(sessionId);
  return getDb().prepare('SELECT * FROM review_findings WHERE session_id=?').all(sessionId) as ReviewFinding[];
}
export interface ReviewFinding { id: string; session_id: string; file: string; line: number; severity: 'low' | 'medium' | 'high' | 'critical'; message: string }
