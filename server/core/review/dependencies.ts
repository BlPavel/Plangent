// Supplied by the application composition root. Type imports do not load services.
import type * as work from '../work';
import type { CaptureReviewRemarkInput, ConfirmGitLabRemarkInput } from '../feedback';

export const moduleDependencies = {} as {
  work: Pick<typeof work, 'withWorkStart' | 'recomputeStaleForUpstream'>;
  feedback?: {
    onPlanRemark(input: CaptureReviewRemarkInput): void;
    onPlanRemarkRejected(originRef: string): void;
    onCodeReviewItem(input: CaptureReviewRemarkInput): void;
    onGitLabNote(input: CaptureReviewRemarkInput): void;
    onGitLabConfirmed(input: ConfirmGitLabRemarkInput): void;
    onCodeReviewItemRejected(originRef: string): void;
  };
};

export function configureDependencies(dependencies: typeof moduleDependencies): void {
  Object.assign(moduleDependencies, dependencies);
}
