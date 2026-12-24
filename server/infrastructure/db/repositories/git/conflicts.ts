import { getDb } from '../../schema';

export const conflictRecords = {
  findOpenResolution: (projectId: string, workspaceId: string) => getDb().prepare('SELECT * FROM conflict_resolutions WHERE project_id=? AND closed=0 AND workspace_id=? ORDER BY rowid DESC LIMIT 1').get(projectId, workspaceId),
  findLatestResult: (projectId: string, workspaceId: string) => getDb().prepare("SELECT * FROM conflict_resolutions WHERE project_id=? AND workspace_id=? AND closed=1 AND result<>'' AND result_dismissed=0 ORDER BY rowid DESC LIMIT 1").get(projectId, workspaceId),
  dismissResults: (projectId: string, workspaceId: string) => getDb().prepare('UPDATE conflict_resolutions SET result_dismissed=1 WHERE project_id=? AND workspace_id=? AND closed=1 AND result_dismissed=0').run(projectId, workspaceId),
  closeResolution: (id: string) => getDb().prepare('UPDATE conflict_resolutions SET closed=1 WHERE id=?').run(id),
  finishResolution: (id: string, outcome: string, result: string) => getDb().prepare("UPDATE conflict_resolutions SET closed=1, outcome=?, result=?, error='' WHERE id=?").run(outcome, result, id),
  dismissResult: (id: string) => getDb().prepare('UPDATE conflict_resolutions SET result_dismissed=1 WHERE id=?').run(id),
  updateResolutionMode: (id: string, mode: string) => getDb().prepare('UPDATE conflict_resolutions SET mode=? WHERE id=?').run(mode, id),
  setResolutionError: (id: string, error: string) => getDb().prepare('UPDATE conflict_resolutions SET error=? WHERE id=?').run(error, id),
  clearResolutionError: (id: string) => getDb().prepare("UPDATE conflict_resolutions SET error='' WHERE id=?").run(id),
  setResolutionHistory: (id: string, history: string) => getDb().prepare('UPDATE conflict_resolutions SET history=? WHERE id=?').run(history, id),
  getResolution: (id: string) => getDb().prepare('SELECT * FROM conflict_resolutions WHERE id=?').get(id),
  listOrderedNotes: (id: string, step: string) => getDb().prepare('SELECT * FROM conflict_files WHERE resolution_id=? AND step=? ORDER BY path').all(id, step),
  listUnsentAnswers: (id: string, step: string) => getDb().prepare("SELECT * FROM conflict_files WHERE resolution_id=? AND step=? AND answer<>'' AND answer_sent=0").all(id, step),
  insertResolution: (id: string, projectId: string, operationId: string, sessionId: string, workspaceId: string, mode: string) => getDb().prepare('INSERT INTO conflict_resolutions(id,project_id,operation_id,session_id,workspace_id,mode) VALUES (?,?,?,?,?,?)').run(id, projectId, operationId, sessionId, workspaceId, mode),
  insertResult: (id: string, projectId: string, operationId: string, workspaceId: string, mode: string, result: string) => getDb().prepare("INSERT INTO conflict_resolutions(id,project_id,operation_id,session_id,workspace_id,mode,closed,outcome,result) VALUES (?,?,?,'',?,?,1,'completed',?)").run(id, projectId, operationId, workspaceId, mode, result),
  markAnswersSent: (id: string, step: string) => getDb().prepare("UPDATE conflict_files SET answer_sent=1 WHERE resolution_id=? AND step=? AND answer<>''").run(id, step),
  markAnswersUnsent: (id: string, step: string) => getDb().prepare("UPDATE conflict_files SET answer_sent=0 WHERE resolution_id=? AND step=? AND answer<>''").run(id, step),
  findSessionResolution: (id: unknown, sessionId: string) => getDb().prepare('SELECT * FROM conflict_resolutions WHERE id=? AND session_id=? AND closed=0').get(id, sessionId),
  listNotes: (id: string, step: string) => getDb().prepare('SELECT * FROM conflict_files WHERE resolution_id=? AND step=?').all(id, step),
  saveReport: (id: string, step: string, path: string, outcome: string, text: string) => getDb().prepare(`INSERT INTO conflict_files(resolution_id,step,path,outcome,text) VALUES (?,?,?,?,?)
    ON CONFLICT(resolution_id,step,path) DO UPDATE SET outcome=excluded.outcome,text=excluded.text,answer='',answer_sent=0,updated_at=strftime('%Y-%m-%d %H:%M:%f','now')`).run(id, step, path, outcome, text),
  saveAnswer: (text: string, id: string, step: string, path: string) => getDb().prepare("UPDATE conflict_files SET answer=?,answer_sent=0 WHERE resolution_id=? AND step=? AND path=? AND outcome='question'").run(text, id, step, path),
  addMessage: (id: string, resolutionId: string, step: string, path: string, author: string, kind: string, text: string) => getDb().prepare('INSERT INTO conflict_messages(id,resolution_id,step,path,author,kind,text) VALUES (?,?,?,?,?,?,?)').run(id, resolutionId, step, path, author, kind, text),
  listMessages: (id: string, step: string) => getDb().prepare('SELECT * FROM conflict_messages WHERE resolution_id=? AND step=? ORDER BY rowid').all(id, step),
  transaction: (action: () => void): void => getDb().transaction(action)(),
};
