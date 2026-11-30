import { libraryItemsFor } from './index';
import { availableLibraryItems } from './section-settings';
import { getProject } from '../projects';
import { readItemContent } from './library-manager';
import type { LibraryOrigin } from './index';

/**
 * Review skills add the project's or group's own requirements to the general merge request review instruction
 * (mr-review-instruction.ts): what matters in a merge request of this project and what to skip.
 * How the overview and the remarks are reported is Plangent's protocol (get_review_brief), not part of a skill.
 */


/** For the librarian: what a review skill is, so it can write one for the project. */
export const REVIEW_SKILL_AUTHORING = 'A review-skill (type "review-skill") is the developer\'s focus for reviewing code changes in a merge request, task, or workspace: ' +
  'what to check (architecture rules, module boundaries, contracts, risky areas of this codebase) and what to ignore. Ground it in the real code and ask the developer what matters to them. ' +
  'It is not synced to agent folders and has no "when to apply" trigger; the description is a one-line summary shown in the picker. Do not describe output format: Plangent defines how the overview and remarks are reported.';

export interface ReviewSkill { id: string; title: string; description: string; origin: LibraryOrigin; is_default?: boolean }

/** Review skills that apply to a project: its own, its group's and global ones. */
export function reviewSkills(projectId: string): ReviewSkill[] {
  const project = getProject(projectId);
  if (!project) return [];
  const order = { direct: 0, group: 1, global: 2 };
  return libraryItemsFor(project, 'review-skill').filter(item => item.enabled)
    .sort((a, b) => order[a.origin] - order[b.origin])
    .map(item => ({ id: item.id, title: item.title, description: item.description, origin: item.origin, is_default: item.id === project.git_settings?.review_skill_id }));
}

/** An omitted pick uses the project default. An empty or unavailable pick adds no skill. */
export function resolveReviewSkill(projectId: string, skillId?: string | null): { id: string; title: string; content: string } | null {
  const project = getProject(projectId);
  const selected = skillId === undefined ? project?.git_settings?.review_skill_id : skillId;
  if (!project || !selected) return null;
  const item = availableLibraryItems('review-skill', projectId).find(item => item.enabled && item.id === selected);
  return item ? { id: item.id, title: item.title, content: readItemContent(item) } : null;
}
