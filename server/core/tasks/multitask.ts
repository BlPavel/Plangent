import { randomUUID } from 'node:crypto';
import * as repo from '../../infrastructure/db/repositories/tasks/multitask-repos';
import type {
  MultitaskCleanupFile,
  MultitaskRepoPatch,
  MultitaskRepoRecord,
  MultitaskRepoSnapshot,
  RepoSnapshotInput,
} from '../../infrastructure/db/repositories/tasks/multitask-repos';
import { getTask } from './index';

export type {
  MultitaskCleanupFile,
  MultitaskRepoPatch,
  MultitaskRepoRecord,
  MultitaskRepoSnapshot,
  RepoSnapshotInput,
};

export interface CreateMultitaskRepoInput {
  id?: string;
  parent_task_id: string;
  child_task_id: string;
  project_id: string;
  stage_order?: number;
  position?: number;
  approved?: boolean;
  approved_at?: string | null;
  stale?: boolean;
  stale_reason?: string | null;
  cleanup_files?: MultitaskCleanupFile[];
  handoff_summary?: string;
}

function requireId(value: unknown, field: string): string {
  if (typeof value !== 'string' || !value.trim()) throw new Error(`${field} is required`);
  return value;
}

function requireString(value: unknown, field: string): string {
  if (typeof value !== 'string') throw new Error(`${field} must be a string`);
  return value;
}

function assertNonNegativeInteger(value: number | undefined, field: string): void {
  if (value !== undefined && (!Number.isInteger(value) || value < 0)) {
    throw new Error(`${field} must be a non-negative integer`);
  }
}

function assertBoolean(value: boolean | undefined, field: string): void {
  if (value !== undefined && typeof value !== 'boolean') throw new Error(`${field} must be a boolean`);
}

function assertCleanupFiles(files: MultitaskCleanupFile[] | undefined): void {
  if (files === undefined) return;
  if (!Array.isArray(files)) throw new Error('cleanup_files must be an array');
  for (const file of files) {
    if (!file || typeof file !== 'object' || typeof file.path !== 'string' || !file.path || typeof file.tracked !== 'boolean') {
      throw new Error('Invalid cleanup_files entry');
    }
  }
}

export function createMultitaskRepo(input: CreateMultitaskRepoInput): MultitaskRepoRecord {
  requireId(input.parent_task_id, 'parent_task_id');
  requireId(input.child_task_id, 'child_task_id');
  requireId(input.project_id, 'project_id');
  if (input.id !== undefined) requireId(input.id, 'id');
  if (!getTask(input.parent_task_id)) throw new Error('Parent task not found');
  if (!getTask(input.child_task_id)) throw new Error('Child task not found');
  assertNonNegativeInteger(input.stage_order, 'stage_order');
  assertNonNegativeInteger(input.position, 'position');
  assertBoolean(input.approved, 'approved');
  assertBoolean(input.stale, 'stale');
  assertCleanupFiles(input.cleanup_files);
  if (input.approved_at !== undefined && input.approved_at !== null && typeof input.approved_at !== 'string') {
    throw new Error('approved_at must be a string or null');
  }
  if (input.stale_reason !== undefined && input.stale_reason !== null && typeof input.stale_reason !== 'string') {
    throw new Error('stale_reason must be a string or null');
  }
  if (input.handoff_summary !== undefined) requireString(input.handoff_summary, 'handoff_summary');
  return repo.createMultitaskRepo({
    id: input.id ?? randomUUID(),
    parent_task_id: input.parent_task_id,
    child_task_id: input.child_task_id,
    project_id: input.project_id,
    stage_order: input.stage_order,
    position: input.position,
    approved: input.approved,
    approved_at: input.approved_at,
    stale: input.stale,
    stale_reason: input.stale_reason,
    cleanup_files: input.cleanup_files,
    handoff_summary: input.handoff_summary,
  });
}

export function getMultitaskRepoById(id: string): MultitaskRepoRecord | null {
  return repo.getMultitaskRepoById(id);
}

export function listMultitaskRepoRecords(parentTaskId: string): MultitaskRepoRecord[] {
  return repo.listMultitaskRepoRecords(parentTaskId);
}

export function getMultitaskRepoByChildTask(childTaskId: string): MultitaskRepoRecord | null {
  return repo.getMultitaskRepoByChildTask(childTaskId);
}

export function updateMultitaskRepo(id: string, patch: MultitaskRepoPatch): MultitaskRepoRecord | null {
  assertBoolean(patch.approved, 'approved');
  assertBoolean(patch.stale, 'stale');
  assertNonNegativeInteger(patch.stage_order, 'stage_order');
  assertNonNegativeInteger(patch.position, 'position');
  assertCleanupFiles(patch.cleanup_files);
  if (patch.approved_at !== undefined && patch.approved_at !== null && typeof patch.approved_at !== 'string') {
    throw new Error('approved_at must be a string or null');
  }
  if (patch.stale_reason !== undefined && patch.stale_reason !== null && typeof patch.stale_reason !== 'string') {
    throw new Error('stale_reason must be a string or null');
  }
  if (patch.handoff_summary !== undefined) requireString(patch.handoff_summary, 'handoff_summary');
  return repo.updateMultitaskRepo(id, patch);
}

export function upsertRepoSnapshot(input: RepoSnapshotInput): MultitaskRepoSnapshot {
  requireId(input.multitask_repo_id, 'multitask_repo_id');
  requireId(input.upstream_task_id, 'upstream_task_id');
  requireString(input.tree_hash, 'tree_hash');
  requireString(input.head_sha, 'head_sha');
  return repo.upsertRepoSnapshot(input);
}

export function listRepoSnapshots(multitaskRepoId: string): MultitaskRepoSnapshot[] {
  return repo.listRepoSnapshots(multitaskRepoId);
}

export function findDownstreamReposByUpstreamTask(upstreamTaskId: string): MultitaskRepoRecord[] {
  return repo.findDownstreamReposByUpstreamTask(upstreamTaskId);
}
