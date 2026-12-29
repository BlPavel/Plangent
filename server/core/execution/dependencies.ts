// Supplied by the application composition root. Type imports do not load services.
import type * as review from '../review';
import type * as work from '../work';

export const moduleDependencies = {} as {
  review: Pick<typeof review,
    | 'launchTaskReview'
    | 'taskReviewCount'
    | 'collectIterationDraftItemIds'
    | 'sendQueueFixRound'
    | 'unresolvedDecisionSummary'
    | 'validateCodeReviewAutoFix'
    | 'assertReviewInvariants'
    | 'hasReviewDiff'>;
  work?: Pick<typeof work, 'recomputeStaleForUpstream'>;
};

export function configureDependencies(dependencies: typeof moduleDependencies): void {
  Object.assign(moduleDependencies, dependencies);
}
