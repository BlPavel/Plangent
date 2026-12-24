import type { AgentSession, RestrictionDraft, RestrictionProposal, RestrictionProposalResolution } from '@contracts';
import { DomainError } from '../../models/domain-error';
import { createRestrictionRule, listRestrictionRules } from '../../infrastructure/settings/adapter';

interface SettingsDependencies {
  getProject(id: string): { id: string; name: string; kind: string } | null | undefined;
  getSession(id: string): AgentSession;
  history(id: string): { seq: number; type: string; payload: Record<string, unknown> }[];
  addEvent(id: string, type: string, payload: Record<string, unknown>): unknown;
}

export const moduleDependencies = {} as SettingsDependencies;

export function configureSettingsDependencies(dependencies: SettingsDependencies): void {
  Object.assign(moduleDependencies, dependencies);
}

export function isRestrictionChat(session: AgentSession): boolean {
  return session.role === 'librarian' && session.metadata.library_section === 'restrictions';
}

export function isGlobalRestrictionChat(session: AgentSession): boolean {
  return isRestrictionChat(session) && session.metadata.library_scope === 'global';
}

function draft(input: unknown): RestrictionDraft {
  if (!input || typeof input !== 'object') throw new DomainError('Некорректное правило', 400);
  const { kind, match_mode, action, title, pattern, description } = input as Partial<RestrictionDraft>;
  if (!match_mode || (kind !== 'command' && kind !== 'read_file' && kind !== 'write_file')
      || (kind === 'command' ? match_mode !== 'substring' && match_mode !== 'regex' : match_mode !== 'glob')
      || (action !== 'ask' && action !== 'deny')
      || typeof title !== 'string' || !title.trim() || typeof pattern !== 'string' || !pattern.trim()
      || (description !== undefined && typeof description !== 'string')) {
    throw new DomainError('Проверьте название, шаблон, тип и действие правила', 400);
  }
  return { kind, match_mode, action, title: title.trim(), pattern: pattern.trim(), description: description?.trim() ?? '' };
}

export function buildRestrictionProposal(session: AgentSession, input: unknown, explanation: unknown): RestrictionProposal {
  if (!isRestrictionChat(session)) throw new DomainError('Откройте чат из раздела ограничений', 400);
  if (typeof explanation !== 'string' || !explanation.trim()) throw new DomainError('Добавьте объяснение правила', 400);
  const rule = draft(input);
  if (isGlobalRestrictionChat(session)) {
    return { rule, scope: 'global', targetId: null, targetName: null, explanation: explanation.trim() };
  }
  const target = moduleDependencies.getProject(session.project_id);
  if (!target || target.kind === 'source') throw new DomainError('Проект или группа не найдены', 404);
  return { rule, scope: target.kind as 'project' | 'group', targetId: target.id, targetName: target.name, explanation: explanation.trim() };
}

export function resolveRestrictionProposal(sessionId: string, seq: number, input: unknown): RestrictionProposalResolution {
  if (!Number.isSafeInteger(seq) || seq < 1) throw new DomainError('Предложение не найдено', 404);
  let session: AgentSession;
  try { session = moduleDependencies.getSession(sessionId); }
  catch { throw new DomainError('Чат не найден', 404); }
  if (!isRestrictionChat(session)) throw new DomainError('Предложение не найдено', 404);
  const events = moduleDependencies.history(sessionId);
  const proposal = events.find(event => event.seq === seq && event.type === 'propose_restriction_rule')?.payload.restrictionProposal as RestrictionProposal | undefined;
  if (!proposal) throw new DomainError('Предложение не найдено', 404);
  const { action, rule } = (input ?? {}) as { action?: unknown; rule?: unknown };
  if (action !== 'apply' && action !== 'reject') throw new DomainError('Некорректное действие', 400);
  const status = action === 'apply' ? 'applied' : 'rejected';
  const resolved = events.find(event => event.type === 'restriction_proposal_resolved'
    && (event.payload.restrictionResolution as RestrictionProposalResolution)?.proposalSeq === seq)
    ?.payload.restrictionResolution as RestrictionProposalResolution | undefined;
  if (resolved) {
    if (resolved.status !== status) throw new DomainError('Решение по этому предложению уже принято', 409);
    return resolved;
  }
  const result: RestrictionProposalResolution = { proposalSeq: seq, status };
  if (action === 'apply') {
    // Derive the level from the session, regardless of fields sent by the agent or client.
    const { scope, targetId, rule: fields } = buildRestrictionProposal(session, rule, proposal.explanation);
    // An equivalent enabled rule also covers retries after a restart between save and event write.
    const existing = listRestrictionRules(scope, targetId ?? undefined).find(({ rule }) =>
      rule.scope === scope && rule.target_id === targetId && rule.enabled
      && rule.kind === fields.kind && rule.match_mode === fields.match_mode
      && rule.pattern === fields.pattern && rule.action === fields.action);
    result.ruleId = existing?.rule.id ?? createRestrictionRule({ ...fields, scope, target_id: targetId, enabled: true }).id;
  }
  moduleDependencies.addEvent(sessionId, 'restriction_proposal_resolved', { restrictionResolution: result });
  return result;
}
