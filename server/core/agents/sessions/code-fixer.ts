import { DEFAULT_CODE_FIXER_INSTRUCTION } from '../../settings';
import { getProject } from '../../projects';
import { resolveCodeFixerInstruction } from '../../settings';

export { DEFAULT_CODE_FIXER_INSTRUCTION, resolveCodeFixerInstruction };

/** Hidden first-message briefing: the role, where the items are, then the developer's rules. */
export function buildCodeFixerBriefing(projectId: string): string {
  const project = getProject(projectId);
  return [
    `[Plangent] You are the code fixer for project ${project?.name ?? projectId}: the developer reviews code, you work through their review items.`,
    'Each round message only announces the items. Call the Plangent tool get_review for them and for the rules of resolving them; resolve items only with resolve_review_item.',
    '',
    resolveCodeFixerInstruction(projectId),
  ].join('\n');
}
