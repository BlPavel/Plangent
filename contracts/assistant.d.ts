import type { Endpoint } from './endpoint';
import type * as C from './index';

export type SettingsProposalScope = 'global' | 'group' | 'project' | 'source' | 'agent';
export type SettingsProposalStatus = 'pending' | 'applied' | 'rejected' | 'stale';

/** Fields assigning agents to roles (stored in `git_settings` of global / group / project). */
export type RoleAgentSettingsPatch = Pick<
  C.ProjectGitSettings,
  | 'git_agent_id' | 'git_agent_model' | 'git_agent_effort'
  | 'review_agent_id' | 'review_agent_model' | 'review_agent_effort' | 'review_skill_id'
  | 'fixer_agent_id' | 'fixer_agent_model' | 'fixer_agent_effort' | 'fixer_agent_policy'
  | 'conflict_agent_id' | 'conflict_agent_model' | 'conflict_agent_effort' | 'conflict_mode' | 'conflict_auto_start'
>;

/** Fields of queue and orchestrator settings (stored in `git_settings`). */
export type QueueOrchestratorSettingsPatch = Pick<
  C.ProjectGitSettings,
  | 'orchestrator_enabled'
  | 'orchestrator_agent_id' | 'orchestrator_agent_model' | 'orchestrator_agent_effort'
  | 'queue_agent_id' | 'queue_agent_model' | 'queue_agent_effort'
>;

export type SettingsChangeOp =
  | {
      /** Only for scope = 'global'. Validated by `plangent-settings::services::app_settings`. */
      kind: 'app_setting';
      key: 'command_slots' | 'agent_cli_install' | 'improvement-notes';
      value: string;
    }
  | {
      /** Only for scope = 'global'. Partial merge with `app_settings['git_settings']` plus reset. */
      kind: 'global_git_settings';
      patch?: C.ProjectGitSettings;
      reset?: (keyof C.ProjectGitSettings)[];
    }
  | {
      /** For scope = 'global' | 'group' | 'project'. Merged into `git_settings` with reset support. */
      kind: 'role_agents_update';
      patch?: RoleAgentSettingsPatch;
      reset?: (keyof RoleAgentSettingsPatch)[];
    }
  | {
      /** For scope = 'global' | 'group' | 'project'. Merged into `git_settings` with reset support. */
      kind: 'queue_orchestrator_update';
      patch?: QueueOrchestratorSettingsPatch;
      reset?: (keyof QueueOrchestratorSettingsPatch)[];
    }
  | {
      /** For scope = 'global' | 'group' | 'project'. */
      kind: 'feedback_settings_update';
      settings?: Partial<C.FeedbackSettings>;
      reset?: (keyof C.FeedbackSettings)[];
    }
  | {
      /** Only for scope = 'group' | 'project'. */
      kind: 'project_update';
      patch: {
        name?: string;
        key?: string | null;
        group_id?: string | null;
        description?: string;
        default_agent_id?: string | null;
        hide_from_git?: boolean;
        /** Partial merge with `project.config.extra_env`; literal `"[REDACTED]"` is forbidden. */
        extra_env?: Record<string, string | null>;
        git_settings?: C.ProjectGitSettings;
        git_settings_reset?: (keyof C.ProjectGitSettings)[];
      };
    }
  | {
      /** Only for scope = 'source' (`kind = 'source'`). */
      kind: 'source_update';
      patch: {
        name?: string;
        key?: string | null;
        group_id?: string | null;
        description?: string;
        connection_id?: string | null;
        docs_config?: Record<string, unknown>;
        docs_selection?: C.DocsSelection[];
      };
    }
  | {
      /** Only for scope = 'group'. */
      kind: 'group_repo_link_create';
      upstream_project_id: string;
      target_project_id: string;
      position?: number;
      copy_files?: C.GroupRepoLinkCopyRule[];
      after_complete?: string;
      before_start?: string;
      before_finish?: string;
    }
  | {
      /** Only for scope = 'group'; `link_id` must belong to the card's target group. */
      kind: 'group_repo_link_update';
      link_id: string;
      patch: {
        upstream_project_id?: string;
        target_project_id?: string;
        position?: number;
        copy_files?: C.GroupRepoLinkCopyRule[];
        after_complete?: string;
        before_start?: string;
        before_finish?: string;
      };
    }
  | {
      /** Only for scope = 'group'; `link_id` must belong to the card's target group. */
      kind: 'group_repo_link_delete';
      link_id: string;
    }
  | {
      /** Only for scope = 'agent'; the card targets the single updated agent. */
      kind: 'agent_update';
      patch: {
        name?: string;
        model?: string;
        reasoning_effort?: string;
        use_proxy?: boolean;
        active?: boolean;
      };
    };

/** One public «before → after» diff line; secret keys are masked with `"[REDACTED]"`. */
export interface SettingsDiffEntry {
  label: string;
  path: string;
  before: unknown;
  after: unknown;
}

/** Public proposal view (no internal `before_snapshot`, secrets masked). */
export interface SettingsProposal {
  id: string;
  session_id: string;
  scope: SettingsProposalScope;
  /** null only for `scope = 'global'`; required for group / project / source / agent. */
  target_id: string | null;
  target_name: string | null;
  explanation: string;
  operations: SettingsChangeOp[];
  diff: SettingsDiffEntry[];
  status: SettingsProposalStatus;
  stale_reason?: string | null;
  created_at: string;
  updated_at: string;
}

export interface AssistantSessionCreateBody {
  agent_id?: string;
  model?: string;
  mode?: string;
  config?: Record<string, string>;
  title?: string;
}

/** Compatibility metadata of one agent for the Assistant agent selector. */
export interface AssistantAgentOption {
  id: string;
  name: string;
  active: boolean;
  verified_tool_interception: boolean;
}

export interface AssistantEndpoints {
  'GET /api/assistant/agents': Endpoint<'GET /api/assistant/agents', never, AssistantAgentOption[], Record<string, never>, 'json', never>;
  'GET /api/assistant/sessions': Endpoint<'GET /api/assistant/sessions', never, C.AgentSession[], Record<string, never>, 'json', never>;
  'POST /api/assistant/sessions': Endpoint<'POST /api/assistant/sessions', AssistantSessionCreateBody, C.AgentSession, Record<string, never>, 'json', never>;
  'GET /api/assistant/proposals': Endpoint<'GET /api/assistant/proposals', never, SettingsProposal[], { sessionId?: string }, 'json', never>;
  'POST /api/assistant/proposals/:id/apply': Endpoint<'POST /api/assistant/proposals/:id/apply', never, SettingsProposal, Record<string, never>, 'json', never>;
  'POST /api/assistant/proposals/:id/reject': Endpoint<'POST /api/assistant/proposals/:id/reject', never, SettingsProposal, Record<string, never>, 'json', never>;
}
