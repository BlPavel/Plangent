// Supplied by the application composition root. Type imports do not load services.
import type * as agents from '../agents';
import type * as preparation from '../preparation';
import type * as settings from '../settings';
import type * as workspaces from '../workspaces';

export const moduleDependencies = {} as {
  agents: Pick<typeof agents, 'getSession'>;
  settings: Pick<typeof settings, 'listAgents' | 'listAllAgents'>;
  preparation: Pick<typeof preparation, 'MATERIAL_KINDS'>;
  workspaces: Pick<typeof workspaces, 'listWorkspaces'>;
};

export function configureDependencies(dependencies: typeof moduleDependencies): void {
  Object.assign(moduleDependencies, dependencies);
}
