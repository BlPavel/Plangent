// Supplied by the application composition root. Type imports do not load services.
import type * as execution from '../execution';
import type { LaunchPlanReview, ReviewTarget } from '@contracts';

export const moduleDependencies = {} as {
  execution: Pick<typeof execution, 'getQueue' | 'remapQueuePoints' | 'reconcileDeviationsWithPlan' | 'repairMojibake'>;
  review: {
    launchPlanReview: (
      projectId: string,
      taskId: string,
      input: LaunchPlanReview & { target: ReviewTarget },
    ) => Promise<{ session_id: string }>;
  };
};

export function configureDependencies(dependencies: typeof moduleDependencies): void {
  Object.assign(moduleDependencies, dependencies);
}
