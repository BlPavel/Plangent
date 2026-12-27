import type { MultitaskBranchChoice } from '../../models';
import { DomainError } from '../../models/domain-error';

/** Validates per-repository branch choices saved with a group task or sent on queue start. */
export function parseMultitaskBranchChoices(input: unknown): MultitaskBranchChoice[] {
  if (input === undefined || input === null) return [];
  if (!Array.isArray(input)) throw new DomainError('repo_branches must be an array', 400);
  const result: MultitaskBranchChoice[] = [];
  const seen = new Set<string>();
  for (const raw of input) {
    if (!raw || typeof raw !== 'object' || Array.isArray(raw)) throw new DomainError('Invalid repo_branches item', 400);
    const item = raw as MultitaskBranchChoice & Record<string, unknown>;
    if (typeof item.project_id !== 'string' || !item.project_id.trim()) throw new DomainError('repo_branches project_id is required', 400);
    const projectId = item.project_id.trim();
    if (seen.has(projectId)) throw new DomainError('Duplicate repo_branches project_id: ' + projectId, 400);
    if (item.place !== 'new' && item.place !== 'existing') throw new DomainError('repo_branches place must be new or existing', 400);
    for (const field of ['base_branch', 'branch_name', 'branch'] as const) {
      if (item[field] !== undefined && typeof item[field] !== 'string') throw new DomainError(`Invalid repo_branches ${field}`, 400);
    }
    seen.add(projectId);
    result.push({
      project_id: projectId,
      place: item.place,
      ...(item.base_branch !== undefined ? { base_branch: item.base_branch } : {}),
      ...(item.branch_name !== undefined ? { branch_name: item.branch_name } : {}),
      ...(item.branch !== undefined ? { branch: item.branch } : {}),
    });
  }
  return result;
}
