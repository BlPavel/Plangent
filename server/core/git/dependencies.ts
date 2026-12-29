// Supplied by the application composition root. Type imports do not load services.
import type * as preparation from '../preparation';
import type * as work from '../work';

export const moduleDependencies = {} as {
  preparation: Pick<typeof preparation, 'analysisToolContext'>;
  /** A task's finish that went through closes its work, as the manual «Закрыть работу» does. */
  work?: Pick<typeof work, 'closeWork' | 'closeCheck' | 'refreshMultitaskRepoStale'> & {
    /** Recomputes multitask staleness after a server-side Git action in a workspace. */
    onWorkspaceChanged?: (root: string) => void | Promise<void>;
  };
  /** Iterative code tasks squash their checkpoint history when their finish starts. */
  iterativeFinish?: {
    prepareFinish: (taskId: string, root: string, message: string) => Promise<{ baseCommit: string; headSha: string } | null>;
    isIterativeCodeTask: (taskId: string) => boolean;
  };
};

export function configureDependencies(dependencies: typeof moduleDependencies): void {
  Object.assign(moduleDependencies, dependencies);
}
