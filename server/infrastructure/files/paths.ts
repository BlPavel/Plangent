import { filesAdapter } from './adapter';

export function resolveProjectPath(root: string, file: string): string {
  return filesAdapter.resolveProjectPath(root, file);
}
