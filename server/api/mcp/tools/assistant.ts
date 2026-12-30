import type { SettingsProposalScope } from '@contracts';
import type { AgentSession } from '../../../core/agents';
import {
  createProposal,
  getOverview,
  getTargetSettings,
  listHelpTopics,
  readHelpTopic,
} from '../../../core/assistant';
import { defineTools, type ToolEvent } from './types';

const SCOPES: SettingsProposalScope[] = ['global', 'group', 'project', 'source', 'agent'];
const OPERATION_KINDS = [
  'app_setting',
  'global_git_settings',
  'role_agents_update',
  'queue_orchestrator_update',
  'feedback_settings_update',
  'project_update',
  'source_update',
  'group_repo_link_create',
  'group_repo_link_update',
  'group_repo_link_delete',
  'agent_update',
];

const definitions = {
  read_plangent_help: {
    description: 'Read one Plangent help topic by exact slug from the table of contents provided in the starting briefing. Use it for detailed explanations of settings, entities and formats.',
    fields: {
      topic: { type: 'string', description: 'Exact topic slug from help/index.json (for example settings-reference).' },
    },
  },
  list_plangent_help: {
    description: 'List the available Plangent help topics (slug, title, summary and keywords) from help/index.json.',
    fields: {},
  },
  get_plangent_overview: {
    description: 'Read the safe overview of Plangent configuration: projects, groups, sources, agents, global git/feedback/app settings and safe proxy metadata. Never includes secrets or saved restriction rules.',
    fields: {},
  },
  get_plangent_target_settings: {
    description: 'Read the safe current settings of one target object (global, group, project, source or agent) before proposing a change. Never includes secrets or saved restriction rules.',
    fields: {
      scope: { type: 'string', enum: SCOPES },
      target_id: { type: 'string', description: 'Target entity id; omit only for global.' },
    },
  },
  propose_settings_change: {
    description: 'Create a settings proposal card for developer review. Address exactly one target (scope, target_id) and pass one or more operations from the 11 supported kinds. The developer applies or rejects the card explicitly.',
    fields: {
      scope: { type: 'string', enum: SCOPES },
      target_id: { type: 'string', description: 'Target entity id; omit for global.' },
      explanation: { type: 'string', description: 'Developer-facing explanation of what changes and why.' },
      operations: {
        type: 'array',
        description: 'Operations to apply. Supported kinds: app_setting, global_git_settings, role_agents_update, queue_orchestrator_update, feedback_settings_update, project_update, source_update, group_repo_link_create, group_repo_link_update, group_repo_link_delete, agent_update. Global proxy url/username/ca/password cannot be changed.',
        items: {
          type: 'object',
          required: ['kind'],
          properties: {
            kind: { type: 'string', enum: OPERATION_KINDS },
          },
        },
      },
    },
  },
};

function scopeOf(value: unknown): SettingsProposalScope {
  if (typeof value !== 'string' || !(SCOPES as string[]).includes(value)) {
    throw new Error('Invalid scope');
  }
  return value as SettingsProposalScope;
}

function optionalTargetId(value: unknown): string | undefined {
  if (value === undefined || value === null || value === '') return undefined;
  if (typeof value !== 'string' || !value.trim()) throw new Error('Invalid target_id');
  return value.trim();
}

async function handle(
  name: keyof typeof definitions,
  session: AgentSession,
  args: Record<string, unknown>,
  emit: ToolEvent,
) {
  if (name === 'read_plangent_help') {
    return readHelpTopic(String(args.topic));
  }
  if (name === 'list_plangent_help') {
    return listHelpTopics();
  }
  if (name === 'get_plangent_overview') {
    return getOverview();
  }
  if (name === 'get_plangent_target_settings') {
    return getTargetSettings(scopeOf(args.scope), optionalTargetId(args.target_id));
  }
  const scope = scopeOf(args.scope);
  if (!Array.isArray(args.operations)) throw new Error('Invalid operations');
  const proposal = createProposal(session.id, {
    scope,
    target_id: optionalTargetId(args.target_id) ?? null,
    explanation: typeof args.explanation === 'string' ? args.explanation : '',
    operations: args.operations,
  });
  emit(name, {
    settings_proposal_id: proposal.id,
    summary: proposal.explanation,
  });
  return proposal;
}

export const tools = defineTools(definitions, {
  read_plangent_help: {
    roles: { assistant: 0 },
    required: ['topic'],
    validateStrings: ['topic'],
  },
  list_plangent_help: {
    roles: { assistant: 1 },
    required: [],
    validateStrings: [],
  },
  get_plangent_overview: {
    roles: { assistant: 2 },
    required: [],
    validateStrings: [],
  },
  get_plangent_target_settings: {
    roles: { assistant: 3 },
    required: ['scope'],
    validateStrings: ['scope'],
  },
  propose_settings_change: {
    roles: { assistant: 4 },
    required: ['scope', 'explanation', 'operations'],
    validateStrings: ['scope', 'explanation'],
  },
}, handle);
