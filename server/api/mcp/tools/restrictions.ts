import { buildRestrictionProposal } from '../../../core/settings';
import { defineTools } from './types';

const definitions = {
  propose_restriction_rule: {
    description: 'Draft one new agent restriction for developer review. Call once per rule. The settings screen fixes its scope.',
    fields: {
      rule: {
        type: 'object', additionalProperties: false,
        required: ['title', 'kind', 'match_mode', 'pattern', 'action'],
        properties: {
          title: { type: 'string' }, description: { type: 'string' }, pattern: { type: 'string' },
          kind: { type: 'string', enum: ['command', 'read_file', 'write_file'] },
          match_mode: { type: 'string', enum: ['substring', 'regex', 'glob'] },
          action: { type: 'string', enum: ['ask', 'deny'] },
        },
      },
      explanation: { type: 'string' },
    },
  },
};

export const tools = defineTools(definitions, {
  propose_restriction_rule: { roles: { 'restriction-librarian': 0 }, required: ['rule', 'explanation'], validateStrings: ['explanation'] },
}, async (name, session, args, emit) => {
  const proposal = buildRestrictionProposal(session, args.rule, args.explanation);
  emit(name, { restrictionProposal: proposal });
  return { proposed: true };
});
