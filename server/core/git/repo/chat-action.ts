import type { AgentSession } from '../../agents';
import { getProject } from '../../projects';
import { effectiveGitSettings } from '../../settings';
import { rootForSession } from '../../workspaces';
import { executeGitOperation } from './operation';
import { amend, commit, squashCommits } from './git-write';
import {
  abortGitOperation, cherryPick, continueGitOperation, createBranch, deleteBranch, discard, fetchRepository,
  integrateBranch, manageTag, pull, pullRebase, push, pushForce, renameBranch, resetTo, revertCommit,
  stage, stashChanges, switchBranch, unstage,
} from './operations';

export async function prepareChatGitAction(session: AgentSession, args: Record<string, unknown>) {
  if (getProject(session.project_id)?.kind !== 'project' || !['chat', 'task-chat', 'errand'].includes(session.role) || session.metadata.mr_private || session.metadata.branch_review) throw new Error('Git actions are unavailable for this session');
  const action = args.action;
  const actions = ['commit', 'amend', 'squash', 'stage', 'unstage', 'branch', 'switch', 'fetch', 'pull', 'push', 'stash', 'discard', 'merge', 'rebase', 'cherry-pick', 'revert', 'reset', 'conflict', 'tag'];
  if (typeof action !== 'string' || !actions.includes(action)) throw new Error('Invalid Git action');
  const branchAction = action === 'branch' && args.branchAction !== undefined ? String(args.branchAction) : 'create';
  if (action === 'branch' && !['create', 'delete', 'rename'].includes(branchAction)) throw new Error('Invalid branch action');
  const allowedFields: Record<string, string[]> = {
    commit: ['paths', 'title', 'body'],
    amend: ['paths', 'title', 'body'],
    squash: ['count', 'title', 'body'],
    stage: ['paths'],
    unstage: ['paths'],
    branch: branchAction === 'delete' ? ['name', 'force', 'branchAction'] : branchAction === 'rename' ? ['branch', 'name', 'branchAction'] : ['name', 'base', 'branchAction'],
    switch: ['branch'],
    fetch: [],
    pull: ['pullMode'],
    push: ['pushMode'],
    stash: ['stashAction', 'reference'],
    discard: ['paths'],
    merge: ['branch'],
    rebase: ['branch'],
    'cherry-pick': ['ref'],
    revert: ['ref'],
    reset: ['ref', 'mode'],
    conflict: ['conflictAction'],
    tag: ['tagAction', 'name', 'ref', 'message'],
  };
  const allowed = allowedFields[action];
  const unexpected = Object.keys(args).filter(key => key !== 'action' && !allowed.includes(key));
  if (unexpected.length) throw new Error(`Unexpected Git action argument for ${action}: ${unexpected.join(', ')}. Allowed fields: ${['action', ...allowed].join(', ')}. Omit all other fields, including empty or null values.`);
  const required = (key: string) => { if (typeof args[key] !== 'string' || !String(args[key]).trim()) throw new Error(`Invalid ${key}`); return String(args[key]); };
  const optionalString = (key: string) => { if (args[key] !== undefined && typeof args[key] !== 'string') throw new Error(`Invalid ${key}`); return args[key] as string | undefined; };
  const paths = () => { if (!Array.isArray(args.paths) || !args.paths.length || args.paths.some(p => typeof p !== 'string' || !p)) throw new Error('Invalid paths'); return args.paths as string[]; };
  if (['commit', 'stage', 'unstage', 'discard'].includes(action)) paths();
  if (action === 'amend' && args.paths !== undefined) paths();
  if (action === 'commit') { required('title'); optionalString('body'); }
  if (action === 'amend') {
    optionalString('body');
    if (args.title === undefined && args.body !== undefined) throw new Error('Invalid title');
    if (args.title !== undefined) required('title');
  }
  if (action === 'squash') {
    if (typeof args.count !== 'number' || !Number.isInteger(args.count) || args.count < 2) throw new Error('Invalid count');
    required('title');
    optionalString('body');
  }
  if (action === 'branch') {
    required('name');
    if (branchAction === 'create') required('base');
    else if (branchAction === 'delete') {
      if (args.force !== undefined && typeof args.force !== 'boolean') throw new Error('Invalid force');
    } else required('branch');
  }
  if (['switch', 'merge', 'rebase'].includes(action)) required('branch');
  if (action === 'pull' && args.pullMode !== undefined && !['fastForward', 'rebase'].includes(String(args.pullMode))) throw new Error('Invalid pullMode');
  if (action === 'push' && args.pushMode !== undefined && !['normal', 'forceWithLease'].includes(String(args.pushMode))) throw new Error('Invalid pushMode');
  if (action === 'stash' && !['push', 'pop', 'apply', 'drop'].includes(required('stashAction'))) throw new Error('Invalid stash action');
  if (['cherry-pick', 'revert'].includes(action)) required('ref');
  if (action === 'reset') {
    if (!['soft', 'mixed', 'hard'].includes(required('mode'))) throw new Error('Invalid reset mode');
    required('ref');
  }
  if (action === 'conflict' && !['continue', 'abort'].includes(required('conflictAction'))) throw new Error('Invalid conflict action');
  if (action === 'tag') {
    if (!['create', 'delete', 'push'].includes(required('tagAction'))) throw new Error('Invalid tag action');
    required('name');
    for (const key of ['ref', 'message']) if (args[key] !== undefined && typeof args[key] !== 'string') throw new Error(`Invalid ${key}`);
    if (args.tagAction !== 'create' && (args.ref !== undefined || args.message !== undefined)) throw new Error('ref and message are only for tagAction=create');
  }
  if (args.reference !== undefined && typeof args.reference !== 'string') throw new Error('Invalid stash reference');
  const root = await rootForSession(session);
  return {
    title: `Git: ${JSON.stringify(args)}`,
    execute: async (signal: AbortSignal, onProgress?: (event: { operationId: string; state?: 'started' | 'finished'; output?: string }) => void) => {
      signal.throwIfAborted();
      if (getProject(session.project_id)?.kind !== 'project' || await rootForSession(session) !== root) throw new Error('Git workspace changed while awaiting approval');
      return executeGitOperation({ projectId: session.project_id, root, signal, onProgress }, async (repo, options) => {
        const message = () => ({ title: required('title'), body: typeof args.body === 'string' ? args.body : '', includeDescription: typeof args.body === 'string' && !!args.body });
        switch (action) {
          case 'commit': return commit(repo, message(), () => effectiveGitSettings(session.project_id).values, options, false, paths());
          case 'amend': return amend(repo, args.title !== undefined ? message() : null, () => effectiveGitSettings(session.project_id).values, options, false, args.paths !== undefined ? paths() : undefined);
          case 'squash': return squashCommits(repo, Number(args.count), message(), () => effectiveGitSettings(session.project_id).values, options, false);
          case 'stage': return stage(repo, paths(), options);
          case 'unstage': return unstage(repo, paths(), options);
          case 'branch': {
            if (branchAction === 'delete') return deleteBranch(repo, required('name'), options, args.force === true);
            if (branchAction === 'rename') return renameBranch(repo, required('branch'), required('name'), options);
            return createBranch(repo, required('name'), required('base'), options);
          }
          case 'switch': return switchBranch(repo, required('branch'), options);
          case 'fetch': return fetchRepository(repo, options);
          case 'pull': return args.pullMode === 'rebase' ? pullRebase(repo, options) : pull(repo, options);
          case 'push': return args.pushMode === 'forceWithLease' ? pushForce(repo, options) : push(repo, options);
          case 'stash': return stashChanges(repo, required('stashAction') as 'push' | 'pop' | 'apply' | 'drop', args.reference as string | undefined, options);
          case 'discard': return discard(repo, paths(), options);
          case 'merge': case 'rebase': return integrateBranch(repo, action, required('branch'), options);
          case 'cherry-pick': return cherryPick(repo, required('ref'), options);
          case 'revert': return revertCommit(repo, required('ref'), options);
          case 'reset': return resetTo(repo, required('ref'), required('mode') as 'soft' | 'mixed' | 'hard', options);
          case 'conflict': return required('conflictAction') === 'continue' ? continueGitOperation(repo, options) : abortGitOperation(repo, options);
          case 'tag': return manageTag(repo, required('tagAction') as 'create' | 'delete' | 'push', required('name'), { ref: args.ref as string | undefined, message: args.message as string | undefined }, options);
          default: throw new Error('Invalid Git action');
        }
      });
    },
  };
}
