import type { GroupRepoLink } from '../../models';
import { DomainError } from '../../models/domain-error';
import { ProjectError } from '../../models/project-error';
import * as adapter from '../../infrastructure/projects/adapter';

function asDomainError(error: unknown): never {
  if (error instanceof DomainError) throw error;
  if (error instanceof ProjectError) {
    const status = (error as { status?: unknown }).status;
    throw new DomainError(
      error.message,
      typeof status === 'number' && status >= 400 && status < 500 ? status : 400,
    );
  }
  if (error instanceof Error) {
    const status = (error as { status?: unknown }).status;
    if (status === 400 || status === 404 || status === 409) {
      throw new DomainError(error.message, status);
    }
  }
  throw error;
}

function delegate<T>(work: () => T): T {
  try {
    return work();
  } catch (error) {
    asDomainError(error);
  }
}

export function listGroupRepoLinks(groupId: string): GroupRepoLink[] {
  return delegate(() => adapter.listGroupRepoLinks(groupId));
}

export function createGroupRepoLink(groupId: string, input: unknown): GroupRepoLink {
  return delegate(() => adapter.createGroupRepoLink(groupId, input));
}

export function updateGroupRepoLink(groupId: string, linkId: string, input: unknown): GroupRepoLink {
  return delegate(() => adapter.updateGroupRepoLink(groupId, linkId, input));
}

export function deleteGroupRepoLink(groupId: string, linkId: string): void {
  delegate(() => adapter.deleteGroupRepoLink(groupId, linkId));
}
