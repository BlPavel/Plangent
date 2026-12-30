import type { AgentSession, RestrictionDraft, RestrictionProposal, RestrictionProposalResolution } from '@contracts';
import { DomainError } from '../../models/domain-error';
import { createRestrictionRule, listRestrictionRules } from '../../infrastructure/settings/adapter';
import { broadcast } from '../shared';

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
  if (!session.project_id) throw new DomainError('Проект или группа не найдены', 404);
  const target = moduleDependencies.getProject(session.project_id);
  if (!target || target.kind === 'source') throw new DomainError('Проект или группа не найдены', 404);
  return { rule, scope: target.kind as 'project' | 'group', targetId: target.id, targetName: target.name, explanation: explanation.trim() };
}

/** Builds a restriction proposal for the global Assistant with an explicit target. */
export function buildAssistantRestrictionProposal(
  session: AgentSession,
  input: unknown,
  explanation: unknown,
  scopeInput: unknown,
  targetIdInput: unknown,
): RestrictionProposal {
  if (session.role !== 'assistant') throw new DomainError('Предложение доступно только Помощнику', 400);
  if (typeof explanation !== 'string' || !explanation.trim()) throw new DomainError('Добавьте объяснение правила', 400);
  const rule = draft(input);
  if (scopeInput !== 'global' && scopeInput !== 'group' && scopeInput !== 'project') {
    throw new DomainError('Укажите область правила: global, group или project', 400);
  }
  if (scopeInput === 'global') {
    if (targetIdInput !== undefined && targetIdInput !== null && targetIdInput !== '') {
      throw new DomainError('Глобальное правило не должно указывать target_id', 400);
    }
    return { rule, scope: 'global', targetId: null, targetName: null, explanation: explanation.trim() };
  }
  if (typeof targetIdInput !== 'string' || !targetIdInput.trim()) {
    throw new DomainError('Укажите target_id для правила группы или проекта', 400);
  }
  const targetId = targetIdInput.trim();
  const target = moduleDependencies.getProject(targetId);
  if (!target || target.kind === 'source') throw new DomainError('Проект или группа не найдены', 404);
  if (target.kind !== scopeInput) throw new DomainError('Цель правила не соответствует области', 400);
  return { rule, scope: scopeInput, targetId, targetName: target.name, explanation: explanation.trim() };
}

export function resolveRestrictionProposal(sessionId: string, seq: number, input: unknown): RestrictionProposalResolution {
  if (!Number.isSafeInteger(seq) || seq < 1) throw new DomainError('Предложение не найдено', 404);
  let session: AgentSession;
  try { session = moduleDependencies.getSession(sessionId); }
  catch { throw new DomainError('Чат не найден', 404); }
  if (!isRestrictionChat(session) && session.role !== 'assistant') throw new DomainError('Предложение не найдено', 404);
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
  let appliedTarget: { scope: RestrictionProposal['scope']; targetId: string | null } | undefined;
  if (action === 'apply') {
    // Derive the level from the stored session/proposal, regardless of client fields.
    const resolvedProposal = session.role === 'assistant'
      ? buildAssistantRestrictionProposal(session, rule, proposal.explanation, proposal.scope, proposal.targetId)
      : buildRestrictionProposal(session, rule, proposal.explanation);
    const { scope, targetId, rule: fields } = resolvedProposal;
    appliedTarget = { scope, targetId };
    // An equivalent enabled rule also covers retries after a restart between save and event write.
    const existing = listRestrictionRules(scope, targetId ?? undefined).find(({ rule }) =>
      rule.scope === scope && rule.target_id === targetId && rule.enabled
      && rule.kind === fields.kind && rule.match_mode === fields.match_mode
      && rule.pattern === fields.pattern && rule.action === fields.action);
    result.ruleId = existing?.rule.id ?? createRestrictionRule({ ...fields, scope, target_id: targetId, enabled: true }).id;
  }
  moduleDependencies.addEvent(sessionId, 'restriction_proposal_resolved', { restrictionResolution: result });
  if (appliedTarget) {
    broadcast({
      type: 'settings_changed',
      scope: appliedTarget.scope,
      targetId: appliedTarget.targetId,
      areas: ['restrictions'],
    });
  }
  return result;
}
