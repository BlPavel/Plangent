import type { ErrandReviewer, WorkPOSTTasksTaskIdReviewBody } from '@contracts'
export type { RepositoryInfo, GitChange, TreeEntry, LineStat, CodeFile, DiffOptions, SearchOptions, SearchEvent, ReviewDraft, DraftPatch, ReviewAttention, ReviewDetail, CurrentReview, BaseChanges, ReviewHistory, ExternalNote, ExternalThread, ExternalThreads, CodeReview, CodeReviewItem, CodeReviewMessage, CodeReviewRound, CodeReviewFileView, CodeReviewAutoFixConfig, CodeFixerPick, CodeReviewAutoFixState } from '@contracts';
/** Where a GitLab thread card sends its actions: the Код tab's own MR by default, or another MR (the Ревью tab). */
export interface ExternalThreadActions {
  reply(discussion: string, body: string): Promise<unknown>
  resolve(discussion: string, resolved: boolean): Promise<unknown>
  editNote(discussion: string, note: number, body: string): Promise<unknown>
  deleteNote(discussion: string, note: number): Promise<unknown>
}

/** The agent review of a work's Проверка: launched by the work (its whole change, uncommitted, against a branch). */
export interface WorkAgentReview {
  /** The review agent picked when the work was created; the project's one otherwise. */
  preferred?: { agent_id: string; model?: string; effort?: string } | null
  /** All reviewers saved when the errand was created, in launch order; the first one is the main picker. */
  reviewers?: ErrandReviewer[] | null
  /** The shared review context saved when the errand was created. */
  context?: string | null
  run: (body: WorkPOSTTasksTaskIdReviewBody) => Promise<boolean>
}
