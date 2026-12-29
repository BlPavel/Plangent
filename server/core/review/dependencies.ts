// Supplied by the application composition root. Type imports do not load services.
import type * as work from '../work';
import type { CaptureReviewRemarkInput, ConfirmGitLabRemarkInput } from '../feedback';
import type { AgentSession } from '../agents';

export const moduleDependencies = {} as {
  work: Pick<typeof work, 'withWorkStart' | 'recomputeStaleForUpstream'> & {
    ensureTaskChat: (
      projectId: string,
      taskId: string,
      options: { agent_id?: string; model?: string; reasoning_effort?: string; policy?: string; config?: Record<string, string>; replace?: boolean },
    ) => Promise<AgentSession>;
  };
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
