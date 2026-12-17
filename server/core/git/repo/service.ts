import { rootForViewing } from '../../workspaces';
import { getProject } from '../../projects';
import { effectiveGitSettings, gitAgent } from '../../settings';
import { DomainError } from '../../../models/domain-error';
import { assertRepositoryIdle } from './git-busy';
import { trackingInfo, gitOperation, originUrl, branches, fetchRepository } from '../../../infrastructure/git/operations';
import { gitAdapter } from '../../../infrastructure/git/adapter';
import type { CommitMessageInput } from '../commits/commit-message';

export function gitRoot(projectId: string, workspace?: unknown): string {
  const project = getProject(projectId);
  if (!project || project.kind !== 'project') throw new DomainError('Project not found', 404);
  return rootForViewing(project.id, workspace);
}
export async function repositoryState(projectId: string, root: string) {
  let busyReason = '';
  try { assertRepositoryIdle(projectId, undefined, root); } catch (error) { busyReason = (error as Error).message; }
  const [info, operation] = await Promise.all([trackingInfo(root), gitOperation(root)]);
  return info ? { ...info, busyReason, operation } : null;
}
export function gitSettings(projectId: string) {
  let agent: ReturnType<typeof gitAgent> | null = null;
  try { agent = gitAgent(projectId); } catch { /* The UI asks the developer to pick an agent. */ }
  return { ...effectiveGitSettings(projectId).values, agent };
}
export async function refreshBranches(root: string) {
  if (await originUrl(root)) await fetchRepository(root, { timeoutMs: 30000 });
  return branches(root);
}
export function inspectProjectCommitMessage(projectId: string, input: CommitMessageInput) {
  const settings = effectiveGitSettings(projectId).values;
  try {
    return gitAdapter().changes.prepareCommitMessage({
      input: {
        title: input.title, body: input.body ?? null,
        includeDescription: input?.includeDescription ?? settings.include_description,
        includeCoauthors: input?.includeCoauthors ?? null,
        coauthors: (input?.coauthors ?? []).map(author => ({ name: author.name, email: author.email })),
      },
      settings: {
        forbiddenPatterns: settings.forbidden_patterns,
        commitPattern: settings.commit_pattern,
        includeDescription: settings.include_description,
      },
    });
  } catch (error) { throw new DomainError((error as Error).message); }
}
