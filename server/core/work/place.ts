import type { CodeFixerPick, CodeReviewAutoFixConfig, ErrandPlace, ErrandReviewAgent, ErrandReviewer, Project } from '../../models';
import { getAgent } from '../agents';
import { getTask, updateTask } from '../tasks';
import { effectiveGitSettings } from '../settings';
import { createWorkspace, assertTaskWorkspaceReady } from '../workspaces';
import { captureTaskBaseCommit } from '../git';
import { repositoryInfo } from '../../infrastructure/git/operations';
import { broadcast } from '../shared';
import { DomainError } from '../../models/domain-error';
import { prepareWork } from './start';
import { mainFolderWork } from './main-folder';

export const optional = (value: unknown, name: string) => {
  if (value !== undefined && value !== null && typeof value !== 'string') throw new DomainError('Invalid ' + name);
  return typeof value === 'string' ? value.trim() : '';
};

/** Who reviews the work: the pick made at creation; undefined — the project's review agent. */
export function readReviewAgent(pick: unknown): ErrandReviewAgent | undefined {
  if (pick === undefined) return undefined;
  const value = pick as ErrandReviewAgent | null;
  if (!value || typeof value !== 'object' || typeof value.agent_id !== 'string') throw new DomainError('Invalid review_agent');
  return value.agent_id ? { agent_id: value.agent_id, model: optional(value.model, 'review model'), effort: optional(value.effort, 'review effort') } : undefined;
}

/** The reviewers of an errand chosen at creation: each with an agent, launch settings, a review skill and an optional own context. */
export function readReviewReviewers(value: unknown): ErrandReviewer[] | undefined {
  if (value === undefined) return undefined;
  if (!Array.isArray(value)) throw new DomainError('Invalid review_reviewers');
  return value.map(pick => {
    if (!pick || typeof pick !== 'object' || Array.isArray(pick)) throw new DomainError('Invalid reviewer');
    const raw = pick as Record<string, unknown>;
    if (typeof raw.agent_id !== 'string' || !raw.agent_id.trim()) throw new DomainError('Invalid reviewer');
    const config = raw.config;
    if (config !== undefined && config !== null && (!config || typeof config !== 'object' || Array.isArray(config)
      || Object.values(config).some(item => typeof item !== 'string'))) throw new DomainError('Invalid reviewer config');
    const reviewer: ErrandReviewer = {
      agent_id: raw.agent_id,
      model: optional(raw.model, 'review model'),
      effort: optional(raw.effort, 'review effort'),
      skill_id: optional(raw.skill_id, 'review skill'),
    };
    if (config && Object.keys(config).length) reviewer.config = Object.fromEntries(Object.entries(config).map(([key, item]) => [key, item as string]));
    const context = optional(raw.context, 'reviewer context').slice(0, 20000);
    if (context) reviewer.context = context;
    return reviewer;
  });
}

export function reviewAgentOf(reviewer: ErrandReviewer): ErrandReviewAgent {
  return { agent_id: reviewer.agent_id, model: reviewer.model ?? '', effort: reviewer.effort ?? '' };
}

const FIXER_POLICIES = ['ask', 'allow-edits', 'allow-all'] as const;

function readCodeFixerPick(value: unknown, name: string): CodeFixerPick {
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw new DomainError('Invalid ' + name);
  const raw = value as Record<string, unknown>;
  if (raw.target !== 'work' && raw.target !== 'new') throw new DomainError('Invalid ' + name + ' target');
  const pick: CodeFixerPick = { target: raw.target };
  const agentId = optional(raw.agent_id, name + ' agent');
  if (agentId) {
    if (!getAgent(agentId)) throw new DomainError('Агент-исправитель не найден', 400);
    pick.agent_id = agentId;
  }
  const model = optional(raw.model, name + ' model');
  if (model) pick.model = model;
  const effort = optional(raw.effort, name + ' effort');
  if (effort) pick.effort = effort;
  if (raw.policy !== undefined && raw.policy !== null) {
    if (typeof raw.policy !== 'string' || !FIXER_POLICIES.includes(raw.policy as typeof FIXER_POLICIES[number])) throw new DomainError('Invalid ' + name + ' policy');
    pick.policy = raw.policy as CodeFixerPick['policy'];
  }
  const config = raw.config;
  if (config !== undefined && config !== null) {
    if (!config || typeof config !== 'object' || Array.isArray(config)
      || Object.values(config).some(item => typeof item !== 'string')) throw new DomainError('Invalid ' + name + ' config');
    if (Object.keys(config).length) pick.config = Object.fromEntries(Object.entries(config).map(([key, item]) => [key, item as string]));
  }
  return pick;
}

/** Auto-fix settings of an errand's review: undefined when absent or null, invalid values rejected with 400. */
export function readReviewAutoFix(value: unknown): CodeReviewAutoFixConfig | undefined {
  if (value === undefined || value === null) return undefined;
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw new DomainError('Invalid review_auto_fix');
  const raw = value as Record<string, unknown>;
  if (typeof raw.enabled !== 'boolean') throw new DomainError('Invalid review_auto_fix enabled');
  const iterations = raw.iterations;
  if (typeof iterations !== 'number' || !Number.isInteger(iterations) || iterations < 1 || iterations > 10) throw new DomainError('Invalid review_auto_fix iterations');
  const config: CodeReviewAutoFixConfig = { ...readCodeFixerPick(raw, 'review_auto_fix'), enabled: raw.enabled, iterations };
  if (raw.session_mode !== undefined && raw.session_mode !== null) {
    if (raw.session_mode !== 'reuse' && raw.session_mode !== 'fresh') throw new DomainError('Invalid review_auto_fix session_mode');
    config.session_mode = raw.session_mode;
  }
  if (raw.per_iteration !== undefined && raw.per_iteration !== null) {
    if (!Array.isArray(raw.per_iteration) || raw.per_iteration.length > iterations) throw new DomainError('Invalid review_auto_fix per_iteration');
    config.per_iteration = raw.per_iteration.map(item => readCodeFixerPick(item, 'review_auto_fix per_iteration'));
  }
  return config;
}

export interface WorkPlaceInput { place?: ErrandPlace; base_branch?: string; branch_name?: string; branch?: string }
export interface WorkPlace { place: ErrandPlace; baseBranch: string; branchName: string; branch: string }

/**
 * Where a new work goes: `new` — its own folder on a new branch from `base_branch`; `existing` — its own folder
 * on the developer's `branch` (or the main folder when that branch is open there); `main` — the project's main folder.
 */
export async function readWorkPlace(project: Project, input: WorkPlaceInput): Promise<WorkPlace> {
  const baseBranch = optional(input.base_branch, 'base_branch'), branchName = optional(input.branch_name, 'branch_name');
  let place: ErrandPlace = input.place ?? 'new';
  const branch = optional(input.branch, 'branch').replace(/^origin\//, '');
  if (!['new', 'existing', 'main'].includes(place)) throw new DomainError('Invalid place');
  if (place === 'existing' && !branch) throw new DomainError('Выберите ветку');
  // Groups work in their projects' main folders; a branch already open in the main folder is worked on there.
  if (project.kind !== 'project') place = 'main';
  else if (place === 'existing' && (await repositoryInfo(project.repo_path))?.branch === branch) place = 'main';
  if (place === 'main' && project.kind === 'project') {
    const busy = mainFolderWork(project.id);
    if (busy) throw new DomainError('В основной папке уже идёт работа «' + (busy.title || busy.external_key || busy.key) + '». Закройте её или выберите отдельную ветку.', 409);
  }
  return { place, baseBranch, branchName, branch };
}

/** Prepares the chosen place for a just created work and pins its base commit. */
export async function prepareWorkPlace(taskId: string, project: Project, { place, baseBranch, branchName, branch }: WorkPlace) {
  // A failed preparation remains visible and can be inspected/retried; never start in the main folder on failure.
  try {
    if (place === 'new') await prepareWork(taskId, { base_branch: baseBranch, branch_name: branchName });
    else if (place === 'existing') {
      const base = baseBranch || effectiveGitSettings(project.id).values.base_branch || branch;
      await createWorkspace(taskId, { branch, base });
      assertTaskWorkspaceReady(taskId);
      updateTask(taskId, { branch_name: branch, base_branch: base });
    } else if (project.kind === 'project') updateTask(taskId, { branch_name: (await repositoryInfo(project.repo_path))?.branch ?? undefined });
    if (getTask(taskId)) await captureTaskBaseCommit(taskId);
  } catch (error) { broadcast({ type: 'task_updated', taskId, projectId: project.id }); throw error; }
}
