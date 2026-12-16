import { authorizeGitAction, captureGitTurn, type AgentSession } from '../../../core/agents';
import { prepareChatGitAction } from '../../../core/git/repo/chat-action';
import { defineTools } from './types';

const definitions = {
  git_action: {
    description: 'Request a Git action chosen by the developer. Actions may require their approval. Never use shell Git commands to change the repository. '
      + 'Send only fields belonging to the selected action; omit all other fields, including empty or null values. '
      + 'Required fields by action: commit: paths, title (optional body); amend: optional paths, title, body (omitted title keeps the current message); '
      + 'squash: count (recent commits to combine, at least 2), title (optional body); stage, unstage, discard: paths; '
      + 'branch: branchAction (create default, delete, rename); create needs name and base, delete needs name and optional force, rename needs branch (old name) and name (new name); '
      + 'switch, merge, rebase: branch; fetch: no fields; pull: optional pullMode (fastForward default, rebase); '
      + 'push: optional pushMode (normal default, forceWithLease); stash: stashAction (push, pop, apply, drop; optional reference); '
      + 'cherry-pick, revert: ref (commit or ref); reset: mode (soft, mixed, hard), ref (commit or ref); '
      + 'conflict: conflictAction (continue, abort) for a stopped merge/rebase/cherry-pick/revert; '
      + 'tag: tagAction (create, delete, push), name (optional ref and message, only for create; a message makes an annotated tag; delete removes the local tag only). '
      + 'Examples: {"action":"rebase","branch":"origin/main"}; {"action":"squash","count":3,"title":"Squash feature work"}.',
    fields: {
      action: { type: 'string', enum: ['commit', 'amend', 'squash', 'stage', 'unstage', 'branch', 'switch', 'fetch', 'pull', 'push', 'stash', 'discard', 'merge', 'rebase', 'cherry-pick', 'revert', 'reset', 'conflict', 'tag'] },
      paths: { type: 'array', items: { type: 'string' }, description: 'Repository-relative paths. Required for commit, stage, unstage and discard; optional for amend.' },
      title: { type: 'string', description: 'Commit title for commit, amend and squash. Omitted title in amend keeps the current message.' },
      body: { type: 'string' },
      name: { type: 'string', description: 'New branch name for branchAction=create or rename; branch to delete for branchAction=delete; tag name for action=tag.' },
      branchAction: { type: 'string', enum: ['create', 'delete', 'rename'], description: 'Only for action=branch; create is the default.' },
      force: { type: 'boolean', description: 'Only for action=branch, branchAction=delete; deletes an unmerged branch.' },
      count: { type: 'integer', minimum: 2, description: 'Number of recent commits to combine. Only for action=squash.' },
      mode: { type: 'string', enum: ['soft', 'mixed', 'hard'], description: 'Reset mode. Only for action=reset; hard discards working tree changes.' },
      pullMode: { type: 'string', enum: ['fastForward', 'rebase'], description: 'Only for action=pull; fastForward is the default.' },
      pushMode: { type: 'string', enum: ['normal', 'forceWithLease'], description: 'Only for action=push; normal is the default.' },
      conflictAction: { type: 'string', enum: ['continue', 'abort'], description: 'Only for action=conflict.' },
      tagAction: { type: 'string', enum: ['create', 'delete', 'push'], description: 'Only for action=tag.' },
      ref: { type: 'string', description: 'Commit or ref to resolve: tag target for action=tag, tagAction=create (default HEAD); commit to cherry-pick, revert or reset.' },
      message: { type: 'string', description: 'Annotation message. Only for action=tag, tagAction=create.' },
      base: { type: 'string', description: 'Starting ref for the new branch. Only for action=branch, branchAction=create.' },
      branch: { type: 'string', description: 'Target ref for switch, merge and rebase; for rebase this is the upstream ref. Old branch name for branchAction=rename.' },
      stashAction: { type: 'string', enum: ['push', 'pop', 'apply', 'drop'] }, reference: { type: 'string' },
    },
  },
};

export const tools = defineTools(definitions, {
  git_action: { roles: { chat: 0, 'task-chat': 5, errand: 6 }, required: ['action'], validateStrings: ['action'] },
}, async (_name, session: AgentSession, args, emit) => {
  const expectedSignal = captureGitTurn(session.id);
  const prepared = await prepareChatGitAction(session, args);
  const signal = await authorizeGitAction(session.id, prepared.title, expectedSignal);
  if (!signal) return { cancelled: true };
  let outputSize = 0;
  return prepared.execute(signal, event => {
    if (event.output) {
      const output = event.output.slice(0, Math.max(0, 20000 - outputSize));
      outputSize += output.length;
      if (output) emit('git_action_progress', { operationId: event.operationId, output });
    } else emit('git_action_progress', event);
  });
});
