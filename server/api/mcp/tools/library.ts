import { libraryToolContext, libraryToolItem, libraryProjectForSession, proposeLibraryChange, PROPOSAL_TYPES, librarianTargetTypes, type ProposalInput } from '../../../core/work';
import { instructionTextFor, isTextInstructionType, TEXT_INSTRUCTION_TYPES, type TextInstructionType } from '../../../core/settings';
import type { AgentSession } from '../../../core/agents';
import { defineTools, type ToolEvent } from './types';
const projectField = { type: 'string', description: 'Optional child project ID of the current group to read its library and instruction context instead of the group.' };
const definitions = {
get_library: { description: 'Get the project library catalog, instruction authoring guide and available levels. Call first. A group session may pass project_id of a child project.', fields: { project_id: projectField } },
get_library_item: { description: 'Read an available library item, including content. A group session may pass project_id of a child project.', fields: { id: { type: 'string' }, project_id: projectField } },
get_instruction_text: { description: 'Read the text instruction in force for this project (own, group, global or built-in): the instruction guide, code-fixer instruction, commit rules, plan template, plan/architecture/QA review instructions, material templates, interview instruction. Returns the content, its level, item_id (null for the built-in text) and whether it is global only. To change it, propose an update with item_id, or a create when item_id is null. A group session may pass project_id of a child project.', fields: { type: { type: 'string', enum: [...TEXT_INSTRUCTION_TYPES] }, project_id: projectField } },
propose_library_change: {
    description: 'Save a library proposal for developer review. Preserve type and slug on update; supply item_id. Availability defaults to project for new items and group copies. Feedback analyzer chats may propose instructions and skills only and should pass feedback_categories. A group analyzer may pass project_id of a child project to use its instruction snapshot as the base text.',
    fields: { project_id: projectField, proposal: { type: 'object', additionalProperties: false,
      required: ['action', 'type', 'slug', 'title', 'content', 'explanation'],
      properties: {
        action: { type: 'string', enum: ['create', 'update'] }, type: { type: 'string', enum: [...PROPOSAL_TYPES] },
        slug: { type: 'string' }, title: { type: 'string' }, description: { type: 'string' }, frontmatter: { type: 'object' },
        content: { type: 'string' }, explanation: { type: 'string' }, item_id: { type: 'string' },
        scope: { type: 'string', enum: ['global', 'project'] }, targets: { type: 'array', items: { type: 'string' } },
        own_only: { type: 'array', items: { type: 'string' } }, project_id: projectField,
        feedback_categories: { type: 'array', items: { type: 'string' } },
      },
    } },
  }
};

async function handle(name: keyof typeof definitions, session: AgentSession, args: Record<string, unknown>, emit: ToolEvent) {
  const id = session.id;
  if (name === 'get_instruction_text' && !isTextInstructionType(String(args.type))) throw new Error('Unknown instruction type');
  if (name === 'propose_library_change' && (!args.proposal || typeof args.proposal !== 'object' || Array.isArray(args.proposal))) throw new Error('Invalid proposal');
  const scope = session.metadata.library_scope === 'global' ? 'global' : undefined;
  const selected = name === 'propose_library_change' ? null : libraryProjectForSession(session, args.project_id);
  const proposalArg = name === 'propose_library_change' ? args.proposal as Record<string, unknown> : null;
  const proposalInput = proposalArg && args.project_id !== undefined && proposalArg.project_id === undefined
    ? { ...proposalArg, project_id: args.project_id }
    : proposalArg;
  const result = name === 'get_library' ? { ...libraryToolContext(selected!.id), editing_scope: scope ?? 'project', editing_section: session.metadata.library_section, editing_types: librarianTargetTypes(session.metadata) }
          : name === 'get_instruction_text' ? instructionTextFor(String(args.type) as TextInstructionType, selected!.id, scope)
          : name === 'get_library_item' ? libraryToolItem(selected!.id, String(args.id))
          : proposeLibraryChange(id, proposalInput as unknown as ProposalInput);
if (name === 'propose_library_change') {
          const proposal = result as ReturnType<typeof proposeLibraryChange>;
          emit(name, { summary: proposal.explanation, proposal_id: proposal.id });
        }
return result;
}
export const tools = defineTools(definitions, {
get_library: { roles: {"librarian":0,"feedback-analyzer":3}, required: [], validateStrings: [] },
get_library_item: { roles: {"librarian":1,"feedback-analyzer":4}, required: ["id"], validateStrings: ["id"] },
get_instruction_text: { roles: {"librarian":2,"feedback-analyzer":5}, required: ["type"], validateStrings: ["type"] },
propose_library_change: { roles: {"librarian":3,"feedback-analyzer":6}, required: ["proposal"], validateStrings: [] }
}, handle);
