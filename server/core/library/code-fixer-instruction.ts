import { DEFAULT_CODE_FIXER_INSTRUCTION } from './builtins';
export { DEFAULT_CODE_FIXER_INSTRUCTION } from './builtins';
import { readItemContent } from './library-manager';
import { resolveLibraryItem } from './section-settings';
import { getProject } from '../projects';

/**
 * The developer's rules for the code fixer: what it may touch and how it reports. How review items
 * are read and resolved is Plangent's protocol, not a preference, so it comes from get_review
 * (CODE_FIXER_PROTOCOL) and the tool descriptions instead.
 */


/** How review items work; returned by get_review with the items, never editable. */
export const CODE_FIXER_PROTOCOL = [
  'Every item is a thread with the developer. Work through each assigned item: call start_review_item(id) first, then end with exactly one reply_review_item for it.',
  'Read the whole thread: the item text, then the messages. The last developer message is what they want now.',
  'Items are the reviewer\'s opinion, not orders. If a requested change is mistaken, makes the code worse or conflicts with the architecture or another item, do not change code: reply disagree with your arguments.',
  'kind=fix: make the correction and reply change (what you did, files).',
  'kind=question, or a developer message that discusses rather than asks for a change: do not change code. Reply answer; when there is an open choice, write a numbered list in the reply text and mark your recommendation there. Suggestions and clarifying questions are ordinary discussion text; do not request UI controls or a structured selection. The developer chooses or continues discussing in their own words.',
  'Change code for a question only when the developer asks for it in the thread, in their own words. Read their reply to understand which approach they want; mentioning an option or asking about it is discussion, not automatically a request to change code.',
  'Choosing is asking: when the developer picks one of the options you offered or agrees with the approach you recommended («согласен с 1 вариантом», «давай так», «ок, делай»), that is the request to implement it. Make the change and reply change. Only if the chosen option changes nothing in the code, reply answer.',
  'When the developer rejects your options and describes their own approach, that approach is their decision: never offer it back as one of new options. If they ask to do it, implement it; otherwise reply answer that you will do it so, and add your concerns only if there are real ones (disagree if it is mistaken). Offer options again only for a new open question their approach leaves.',
  'Items in history are context only; do not reply to them.',
  'Items with external_source=gitlab are colleagues\' remarks from the merge request (MR) in GitLab: read their comment history in external_notes with authors. In text, analyze for the developer: whether the colleague is right, whether the code should change, and what exactly is proposed. In external_reply, offer a short, polite, ready-to-send reply to the colleague in GitLab — give a reasoned explanation when no change is needed; after doing a change (kind=change), briefly report what was fixed.',
];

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

export function resolveCodeFixerInstruction(projectId: string): string {
  const item = resolveLibraryItem('code-fixer-instruction', projectId);
  return item ? readItemContent(item) : DEFAULT_CODE_FIXER_INSTRUCTION;
}
