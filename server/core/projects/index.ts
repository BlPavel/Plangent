import type { Project, ProjectKind } from '../../models';
import * as adapter from '../../infrastructure/projects/adapter';
import type {
  CreateProjectOptions,
  ProjectGitInspection,
  ProjectInput,
  ProjectWithActiveTasks,
} from '../../infrastructure/projects/adapter';
import type { NativeDocsHooks } from '../../infrastructure/native/addon';
import { isDocsSyncRunning } from './sources';
import { validateConfig } from '../../infrastructure/docs-sources/config';

export { ProjectError, ExistingCloneError, ProjectConflictError } from '../../models/project-error';
export * from './repo-links';
export type {
  CreateProjectOptions,
  ProjectGitInspection,
  ProjectInput,
  ProjectWithActiveTasks,
} from '../../infrastructure/projects/adapter';

function docsHooks(): NativeDocsHooks {
  return {
    isSyncRunning: projectId => isDocsSyncRunning(projectId),
    validateConfig: configJson => JSON.stringify(validateConfig(JSON.parse(configJson))),
  };
}

export { isDocsSyncRunning };

export function listProjects(kind?: ProjectKind): Project[] {
  return adapter.listProjects(kind);
}

export function getProject(id: string): Project | null {
  return adapter.getProject(id);
}

export function getProjectByKey(key: string): Project | null {
  return adapter.getProjectByKey(key);
}

export function groupMembers(groupId: string): Project[] {
  return adapter.groupMembers(groupId);
}

export function createProject(data: ProjectInput): Project {
  return adapter.createProject(data, docsHooks());
}

export async function updateProject(
  id: string,
  data: Partial<ProjectInput>,
): Promise<Project | null> {
  return adapter.updateProject(id, data, docsHooks());
}

export function deleteProject(id: string): boolean {
  return adapter.deleteProject(id, docsHooks());
}

export function groupFolder(id: string): string {
  return adapter.groupFolder(id);
}

export async function syncGroupReadme(groupId: string): Promise<void> {
  return adapter.syncGroupReadme(groupId);
}

export function writableRoots(project: Project): string[] {
  return adapter.writableRoots(project);
}

export function readOnlyRoots(): string[] {
  return adapter.readOnlyRoots();
}

export function mentionedReferences(project: Project, text: string): string {
  return adapter.mentionedReferences(project, text);
}

export async function inspectProjectGit(root: string): Promise<ProjectGitInspection> {
  return adapter.inspectProjectGit(root);
}

export async function createProjectFromFolder(
  data: ProjectInput,
  clone = false,
  options: CreateProjectOptions = {},
): Promise<Project> {
  return adapter.createProjectFromFolder(data, clone, options, docsHooks());
}

export function listProjectsWithActiveTasks(): ProjectWithActiveTasks[] {
  return adapter.listProjectsWithActiveTasks();
}
