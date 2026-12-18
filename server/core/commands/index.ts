/**
 * Thin facade of the project launch-command domain.
 *
 * Launch-command discovery lives in the Rust `plangent-commands` crate and is
 * reached through the native commands adapter. This module keeps the public
 * functions the routes and terminals already call and resolves the project or
 * workspace folder in core; it contains no discovery rules and no filesystem
 * scanning.
 */
import type { LaunchCommand } from '@contracts';
import * as adapter from '../../infrastructure/commands/adapter';
import { rootForWorkspace } from '../workspaces';

export type { LaunchCommand };

/** Returns project launch commands discovered in `root` through the native adapter. */
export function listLaunchCommands(root: string): Promise<LaunchCommand[]> {
  return adapter.listLaunchCommands(root);
}

/** Resolves the project's main folder or the requested workspace and lists its launch commands. */
export function listProjectLaunchCommands(projectId: string, workspaceId: string | null): Promise<LaunchCommand[]> {
  const root = rootForWorkspace(projectId, workspaceId);
  return listLaunchCommands(root);
}
