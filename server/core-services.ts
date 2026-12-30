// Compose callbacks here so core modules never import higher-level services.
import * as shared from './core/shared';
import * as files from './core/files';
import * as integrations from './core/integrations';
import * as settings from './core/settings';
import * as projects from './core/projects';
import * as agents from './core/agents';
import * as tasks from './core/tasks';
import * as workspaces from './core/workspaces';
import * as git from './core/git';
import * as preparation from './core/preparation';
import * as execution from './core/execution';
import * as review from './core/review';
import * as work from './core/work';
import { ensureTaskChat } from './core/work/task-chat';
import * as feedback from './core/feedback';
import * as terminals from './core/terminals';

settings.configureSettingsDependencies({
  getProject: projects.getProject,
  getSession: agents.getSession,
  history: agents.history,
  addEvent: agents.addEvent,
});

agents.configureAgentContexts({ workspaces });
agents.registerChatContext('restriction-librarian', settings.createRestrictionChatContext({
  ...agents.chatContextHelpers,
  taskReferenceQuery: preparation.taskReferenceQuery,
}));
git.configureGitChatContexts({ taskReferenceQuery: preparation.taskReferenceQuery });
agents.subscribeChatEvents(event => {
  if (event.kind === 'thinking') feedback.recordChatThinking(event.session_id);
  else if (event.kind === 'developer_message') feedback.captureChatDeveloperMessage(event);
});
agents.configureWorkCompletion({
  completeAgentWork: work.completeAgentWork,
  publishWorkCompletion: work.publishWorkCompletion,
  markAgentWorkFinished: work.markAgentWorkFinished,
  requestAgentHelp: work.requestAgentHelp,
});

execution.configureExecutionDependencies({ review, work });

git.configureGitDependencies({
  preparation,
  work: {
    closeWork: work.closeWork,
    closeCheck: work.closeCheck,
    refreshMultitaskRepoStale: work.refreshMultitaskRepoStale,
    onWorkspaceChanged: work.onWorkspaceRootChanged,
  },
  iterativeFinish: {
    prepareFinish: execution.prepareIterativeFinish,
    isIterativeCodeTask: execution.isIterativeCodeTask,
  },
});

files.onRootChanged(work.onWorkspaceRootChanged);

preparation.configurePreparationDependencies({
  execution,
  review: {
    launchPlanReview: (projectId, taskId, input) =>
      review.planReviewer.launch(projectId, taskId, input as unknown as Record<string, unknown>),
  },
});

review.configureReviewDependencies({
  work: {
    withWorkStart: work.withWorkStart,
    recomputeStaleForUpstream: work.recomputeStaleForUpstream,
    ensureTaskChat,
  },
  feedback: {
    onPlanRemark: feedback.captureReviewRemark,
    onPlanRemarkRejected: feedback.removeUnprocessedRawByOrigin,
    onCodeReviewItem: feedback.captureReviewRemark,
    onGitLabNote: feedback.captureReviewRemark,
    onGitLabConfirmed: feedback.confirmGitLabRemark,
    onCodeReviewItemRejected: feedback.removeUnprocessedRawByOrigin,
  },
});

work.configureProposalApplied(feedback.recordAppliedProposalToPassport);

tasks.configureTasksDependencies({ workspaces, preparation, execution });

workspaces.configureWorkspacesDependencies({ review, closeTerminals: terminals.closeWorkspaceTerminals });
