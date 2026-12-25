import { randomUUID } from 'node:crypto';
import type { GroupRepoLink, GroupRepoLinkCopyRule, Project } from '../../models';
import { DomainError } from '../../models/domain-error';
import { getProject } from './index';
import * as repo from '../../infrastructure/db/repositories/projects/repo-links';

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function hasOwn(input: Record<string, unknown>, key: string): boolean {
  return Object.prototype.hasOwnProperty.call(input, key);
}

function parseProjectId(value: unknown, field: string): string {
  if (typeof value !== 'string' || !value.trim()) throw new DomainError(`${field} is required`);
  return value;
}

function parsePosition(value: unknown): number {
  if (typeof value !== 'number' || !Number.isInteger(value) || value < 0) {
    throw new DomainError('position must be a non-negative integer');
  }
  return value;
}

function parseHook(value: unknown, field: string): string {
  if (value === undefined || value === null) return '';
  if (typeof value !== 'string') throw new DomainError(`${field} must be a string`);
  return value;
}

function parseCopyPath(value: unknown, field: string): string {
  if (typeof value !== 'string' || !value.trim()) throw new DomainError(`${field} must be a non-empty path`);
  if (value.includes('\0')) throw new DomainError(`${field} is invalid`);
  const normalized = value.replace(/\\/g, '/');
  if (normalized.startsWith('/') || /^[a-zA-Z]:/.test(normalized)) {
    throw new DomainError(`${field} must be a relative path`);
  }
  for (const segment of normalized.split('/')) {
    if (segment === '..') throw new DomainError(`${field} must not contain ..`);
    if (segment.toLowerCase() === '.git') throw new DomainError(`${field} must not point to .git`);
  }
  return value;
}

function parseCopyFiles(value: unknown): GroupRepoLinkCopyRule[] {
  if (value === undefined || value === null) return [];
  if (!Array.isArray(value)) throw new DomainError('copy_files must be an array');
  return value.map((item, index) => {
    if (!isRecord(item)) throw new DomainError(`copy_files[${index}] must be an object`);
    const rule: GroupRepoLinkCopyRule = {
      from: parseCopyPath(item.from, `copy_files[${index}].from`),
      to: parseCopyPath(item.to, `copy_files[${index}].to`),
    };
    if (item.cleanup !== undefined && item.cleanup !== null) {
      if (typeof item.cleanup !== 'boolean') throw new DomainError(`copy_files[${index}].cleanup must be a boolean`);
      rule.cleanup = item.cleanup;
    }
    return rule;
  });
}

function requireGroup(groupId: string): Project {
  const group = getProject(groupId);
  if (!group || group.kind !== 'group') throw new DomainError('Group not found', 404);
  return group;
}

function requireGroupProject(groupId: string, projectId: string, field: string): Project {
  const project = getProject(projectId);
  if (!project || project.kind !== 'project' || project.group_id !== groupId) {
    throw new DomainError(`${field} must reference a project of the group`);
  }
  return project;
}

function assertEndpointsValid(groupId: string, upstreamId: string, targetId: string, excludeId?: string): void {
  if (upstreamId === targetId) {
    throw new DomainError('upstream_project_id and target_project_id must be different');
  }
  requireGroupProject(groupId, upstreamId, 'upstream_project_id');
  requireGroupProject(groupId, targetId, 'target_project_id');
  const duplicate = repo.listByGroup(groupId).find(link =>
    link.id !== excludeId
    && link.upstream_project_id === upstreamId
    && link.target_project_id === targetId);
  if (duplicate) throw new DomainError('Repo link already exists', 409);
}

function isConstraintError(error: unknown): boolean {
  const code = (error as { code?: unknown } | null)?.code;
  return typeof code === 'string' && code.startsWith('SQLITE_CONSTRAINT');
}

export function listGroupRepoLinks(groupId: string): GroupRepoLink[] {
  requireGroup(groupId);
  return repo.listByGroup(groupId);
}

export function createGroupRepoLink(groupId: string, input: unknown): GroupRepoLink {
  requireGroup(groupId);
  if (!isRecord(input)) throw new DomainError('Invalid repo link');
  const upstreamId = parseProjectId(input.upstream_project_id, 'upstream_project_id');
  const targetId = parseProjectId(input.target_project_id, 'target_project_id');
  assertEndpointsValid(groupId, upstreamId, targetId);
  const position = input.position === undefined || input.position === null ? undefined : parsePosition(input.position);
  try {
    return repo.create({
      id: randomUUID(),
      group_id: groupId,
      upstream_project_id: upstreamId,
      target_project_id: targetId,
      position,
      copy_files: parseCopyFiles(input.copy_files),
      after_complete: parseHook(input.after_complete, 'after_complete'),
      before_start: parseHook(input.before_start, 'before_start'),
      before_finish: parseHook(input.before_finish, 'before_finish'),
    });
  } catch (error) {
    if (isConstraintError(error)) throw new DomainError('Repo link already exists', 409);
    throw error;
  }
}

export function updateGroupRepoLink(groupId: string, linkId: string, input: unknown): GroupRepoLink {
  requireGroup(groupId);
  if (!isRecord(input)) throw new DomainError('Invalid repo link');
  const existing = repo.getById(linkId);
  if (!existing || existing.group_id !== groupId) throw new DomainError('Repo link not found', 404);
  const upstreamId = hasOwn(input, 'upstream_project_id')
    ? parseProjectId(input.upstream_project_id, 'upstream_project_id')
    : existing.upstream_project_id;
  const targetId = hasOwn(input, 'target_project_id')
    ? parseProjectId(input.target_project_id, 'target_project_id')
    : existing.target_project_id;
  assertEndpointsValid(groupId, upstreamId, targetId, linkId);
  const patch: repo.GroupRepoLinkPatch = {
    upstream_project_id: upstreamId,
    target_project_id: targetId,
    copy_files: hasOwn(input, 'copy_files') ? parseCopyFiles(input.copy_files) : existing.copy_files,
    after_complete: hasOwn(input, 'after_complete') ? parseHook(input.after_complete, 'after_complete') : existing.after_complete,
    before_start: hasOwn(input, 'before_start') ? parseHook(input.before_start, 'before_start') : existing.before_start,
    before_finish: hasOwn(input, 'before_finish') ? parseHook(input.before_finish, 'before_finish') : existing.before_finish,
  };
  if (hasOwn(input, 'position')) patch.position = parsePosition(input.position);
  try {
    return repo.update(linkId, patch)!;
  } catch (error) {
    if (isConstraintError(error)) throw new DomainError('Repo link already exists', 409);
    throw error;
  }
}

export function deleteGroupRepoLink(groupId: string, linkId: string): void {
  requireGroup(groupId);
  const existing = repo.getById(linkId);
  if (!existing || existing.group_id !== groupId) throw new DomainError('Repo link not found', 404);
  repo.remove(linkId);
}
