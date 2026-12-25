import type { ContentBlock } from '../../../models/acp';
import type { AgentSession } from './types';

/** Interview focus and save tool of the session's role; throws when unavailable. */
export function interviewFocus(session: AgentSession): { section: string; focus: string; read: string; save: string } {
  if (session.role === 'analyst') return { section: 'analysis', focus: 'Requirements, goals, scope, constraints and unknowns.', read: 'get_analysis', save: 'save_section' };
  if (session.role === 'planner') return { section: 'plan', focus: 'Implementation alternatives, dependencies, executable order and completion checks.', read: 'get_plan', save: 'submit_plan' };
  if (session.role === 'material-author' && session.metadata.material_type === 'architecture')
    return { section: 'architecture', focus: 'Architecture decisions and tradeoffs: responsibility, boundaries, interactions, state ownership, contracts, failures and concurrency where relevant.', read: 'get_material', save: 'submit_material' };
  if (session.role === 'material-author' && session.metadata.material_type === 'qa')
    return { section: 'qa', focus: 'Observable behaviour, acceptance criteria, boundaries, errors and ambiguities. Keep expected results separate from verification methods; never invent requirements.', read: 'get_material', save: 'submit_material' };
  throw new Error('Interview is not available for this session');
}

/** Kept separate from ACP commands, including a colliding agent /interview. */
export function sessionCommands(session: AgentSession) {
  try { interviewFocus(session); }
  catch { return []; }
  return [{ name: 'interview', description: 'Уточнить решения небольшими раундами вопросов', source: 'plangent' as const }];
}

/** Transform only outbound content. Persist and queue the original developer message. */
export function commandPrompt(session: AgentSession, content: ContentBlock[]): ContentBlock[] {
  if (!sessionCommands(session).length) return content;
  const firstText = content.findIndex(c => c.type === 'text');
  return content.map((block, index) => {
    if (index !== firstText || block.type !== 'text') return block;
    // Explicit namespace bypasses a colliding built-in Plangent command.
    if (/^\/agent:interview(?=\s|$)/.test(block.text))
      return { ...block, text: block.text.replace(/^\/agent:interview/, '/interview') };
    const match = /^\/interview(?=\s|$)\s*/.exec(block.text);
    if (!match) return block;
    const wish = block.text.slice(match[0].length);
    return { ...block, text: 'The developer enabled Plangent interview mode. Call get_interview_guide and follow it.' + (wish ? '\nDeveloper wish: ' + wish : '') };
  });
}
