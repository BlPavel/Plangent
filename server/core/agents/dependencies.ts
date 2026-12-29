// Supplied by the application composition root. Type imports do not load services.
import type * as preparation from '../preparation';
import type * as tasks from '../tasks';
import type * as workspaces from '../workspaces';
import type { CaptureDeveloperMessageInput, TaskActivityInput } from '../feedback';

export const moduleDependencies = {} as {
  preparation: Pick<typeof preparation, 'buildLibrarianPrompt' | 'listAnalysisSections'>;
  tasks: Pick<typeof tasks, 'getTask'>;
  workspaces: Pick<typeof workspaces, 'rootForSession' | 'writableRootsForSession' | 'assertTaskWorkspaceReady' | 'ensureWorkspaceSetup' | 'envForSession' | 'upstreamWorkspaceRoots'>;
  librarianSectionBriefing(metadata: Record<string, unknown>): string;
  feedback?: {
    onSessionTurnStarted(input: TaskActivityInput): void;
    onDeveloperMessage(input: CaptureDeveloperMessageInput): void;
  };
};

export function configureDependencies(dependencies: typeof moduleDependencies): void {
  Object.assign(moduleDependencies, dependencies);
}
