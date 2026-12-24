import { getDb } from '../../schema';

export interface ReviewFinding {
  id: string;
  session_id: string;
  file: string;
  line: number;
  severity: 'low' | 'medium' | 'high' | 'critical';
  message: string;
}

export function findings(sessionId: string): ReviewFinding[] {
  const db = getDb();
  if (!db.prepare('SELECT 1 FROM agent_sessions WHERE id=?').get(sessionId)) throw new Error('Сессия не найдена');
  return db.prepare('SELECT * FROM review_findings WHERE session_id=?').all(sessionId) as ReviewFinding[];
}
