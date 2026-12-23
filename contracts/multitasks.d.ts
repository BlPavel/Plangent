import type { Endpoint } from './endpoint';
import type { CommitMode, FinishRun, FinishScenario } from './finish';
import type { Task } from './tasks';
import type { Workspace, WorkGETTasksTaskIdCloseCheckResponse } from './work';

export interface GroupRepoLinkCopyRule {
    /** Путь или glob внутри worktree upstream-проекта. */
    from: string;
    /** Целевой путь или папка внутри worktree target-проекта. */
    to: string;
    /** true — временный файл: автоматически откатывается/удаляется перед Finish. */
    cleanup?: boolean;
}

export interface GroupRepoLink {
    id: string;
    group_id: string;
    upstream_project_id: string;
    target_project_id: string;
    position: number;
    copy_files: GroupRepoLinkCopyRule[];
    /** Выполняется в upstream после завершения его этапа. */
    after_complete: string;
    /** Выполняется в target после ensureWorkspaceSetup и copy_files. */
    before_start: string;
    /** Выполняется в target перед коммитом/MR в Finish (после авто-cleanup). */
    before_finish: string;
    created_at: string;
    updated_at: string;
}

export type GroupRepoLinkInput = Omit<
    GroupRepoLink,
    'id' | 'group_id' | 'position' | 'created_at' | 'updated_at'
> & { position?: number };

export type MultitaskRepoApprovalStatus = 'pending' | 'approved' | 'stale' | 'closed';

export interface UpstreamDelta {
    upstream_task_id: string;
    upstream_project_id: string;
    upstream_key: string;
    files: string[];
    stat: string;
    diff: string;
}

export interface MultitaskRepo {
    id: string;
    parent_task_id: string;
    child_task_id: string;
    project_id: string;
    /** Индекс первого этапа очереди, в котором участвует репозиторий. */
    stage_order: number;
    position: number;
    approved: boolean;
    approved_at: string | null;
    stale: boolean;
    stale_reason: string | null;
    status: MultitaskRepoApprovalStatus;
    child_task: Task;
    workspace: Workspace | null;
    /** Дельты по всем изменившимся upstream-репо (не пусто при stale = true). */
    upstream_deltas: UpstreamDelta[];
}

export interface MultitaskBranchChoice {
    project_id: string;
    place: 'new' | 'existing';
    base_branch?: string;
    branch_name?: string;
    branch?: string;
}

export interface MultitaskFinishRepoPlan {
    child_task_id: string;
    project_id: string;
    scenario: Exclude<FinishScenario, 'nothing'> | 'skip';
    target_branch?: string;
    commit_mode?: CommitMode;
    include_description?: boolean;
    auto_continue?: boolean;
}

export interface MultitaskFinishRepoItem {
    child_task_id: string;
    project_id: string;
    scenario: Exclude<FinishScenario, 'nothing'> | 'skip';
    status: 'queued' | 'running' | 'waiting' | 'error' | 'complete' | 'skipped' | 'cancelled';
    finish_run_id: string | null;
    finish_run: FinishRun | null;
    mr_url: string | null;
    error: string;
}

export interface MultitaskFinishRun {
    id: string;
    parent_task_id: string;
    status: 'running' | 'waiting' | 'error' | 'complete' | 'cancelled';
    cross_link_mrs: boolean;
    current_index: number;
    items: MultitaskFinishRepoItem[];
    warnings: string[];
    created_at: string;
    updated_at: string;
}

export interface MultitaskCloseCheckResponse {
    repos: {
        child_task_id: string;
        project_id: string;
        blockers: WorkGETTasksTaskIdCloseCheckResponse;
    }[];
}

export interface GroupRepoLinksEndpoints {
    'GET /api/projects/:groupId/repo-links': Endpoint<
        'GET /api/projects/:groupId/repo-links',
        never,
        GroupRepoLink[],
        Record<string, never>,
        'json',
        never
    >;
    'POST /api/projects/:groupId/repo-links': Endpoint<
        'POST /api/projects/:groupId/repo-links',
        GroupRepoLinkInput,
        GroupRepoLink,
        Record<string, never>,
        'json',
        never
    >;
    'PATCH /api/projects/:groupId/repo-links/:linkId': Endpoint<
        'PATCH /api/projects/:groupId/repo-links/:linkId',
        Partial<GroupRepoLinkInput>,
        GroupRepoLink,
        Record<string, never>,
        'json',
        never
    >;
    'DELETE /api/projects/:groupId/repo-links/:linkId': Endpoint<
        'DELETE /api/projects/:groupId/repo-links/:linkId',
        never,
        void,
        Record<string, never>,
        'empty',
        never
    >;
}

export interface MultitasksEndpoints extends GroupRepoLinksEndpoints {
    'GET /api/projects/:groupId/tasks/:taskId/multitask/repos': Endpoint<
        'GET /api/projects/:groupId/tasks/:taskId/multitask/repos',
        never,
        MultitaskRepo[],
        Record<string, never>,
        'json',
        never
    >;
    'POST /api/projects/:groupId/tasks/:taskId/multitask/repos/:childTaskId/approve': Endpoint<
        'POST /api/projects/:groupId/tasks/:taskId/multitask/repos/:childTaskId/approve',
        { approved: boolean; force?: boolean },
        MultitaskRepo,
        Record<string, never>,
        'json',
        never
    >;
    'POST /api/projects/:groupId/tasks/:taskId/multitask/repos/:childTaskId/sync': Endpoint<
        'POST /api/projects/:groupId/tasks/:taskId/multitask/repos/:childTaskId/sync',
        { mode: 'update' | 'ignore'; agent_id?: string; model?: string; reasoning_effort?: string },
        { repo: MultitaskRepo; session_id?: string },
        Record<string, never>,
        'json',
        never
    >;
    'POST /api/projects/:groupId/tasks/:taskId/multitask/repos/:childTaskId/close': Endpoint<
        'POST /api/projects/:groupId/tasks/:taskId/multitask/repos/:childTaskId/close',
        { discard?: boolean },
        { repo: MultitaskRepo; parent_task: Task },
        Record<string, never>,
        'json',
        never
    >;
    'GET /api/projects/:groupId/tasks/:taskId/multitask/finish': Endpoint<
        'GET /api/projects/:groupId/tasks/:taskId/multitask/finish',
        never,
        MultitaskFinishRun | null,
        Record<string, never>,
        'json',
        never
    >;
    'POST /api/projects/:groupId/tasks/:taskId/multitask/finish': Endpoint<
        'POST /api/projects/:groupId/tasks/:taskId/multitask/finish',
        { cross_link_mrs?: boolean; repos: MultitaskFinishRepoPlan[] },
        MultitaskFinishRun,
        Record<string, never>,
        'json',
        never
    >;
    'POST /api/projects/:groupId/tasks/:taskId/multitask/finish/:runId/continue': Endpoint<
        'POST /api/projects/:groupId/tasks/:taskId/multitask/finish/:runId/continue',
        never,
        MultitaskFinishRun,
        Record<string, never>,
        'json',
        never
    >;
    'POST /api/projects/:groupId/tasks/:taskId/multitask/finish/:runId/cancel': Endpoint<
        'POST /api/projects/:groupId/tasks/:taskId/multitask/finish/:runId/cancel',
        { reset?: boolean },
        MultitaskFinishRun,
        Record<string, never>,
        'json',
        never
    >;
}
