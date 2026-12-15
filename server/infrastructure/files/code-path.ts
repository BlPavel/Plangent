import { DomainError } from '../../models/domain-error';
import { filesAdapter } from './adapter';

export function codePath(root: string, file: string, allowRoot = false): string {
  try {
    return filesAdapter.resolveCodePath(root, file, allowRoot);
  } catch (error) {
    if (error instanceof DomainError && error.status === 403) throw error;
    throw new DomainError('Invalid code path');
  }
}
