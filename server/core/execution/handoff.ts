import { DomainError } from '../../models/domain-error';
import type { TaskQueue } from '../../models';
import {
  repositoryInfo,
  snapshot,
  taskWorktreeChanges,
} from '../../infrastructure/git/operations';
import {
  activeWorkspace,
  resolveUpstreamRepos,
} from '../workspaces';
import {
  getMultitaskRepoByChildTask,
  getTask,
  listMultitaskRepoRecords,
  updateMultitaskRepo,
  upsertRepoSnapshot,
} from '../tasks';
import { getProject } from '../projects';
import {
  cancelSession,
  createAgentSession,
  getAgent,
  history,
  listSessions,
  markAgentWorkFinished,
  runAgentWork,
  waitForAgentTurn,
} from '../agents';
import { getLatestPlan } from '../preparation';
import { resolveQueueOrchestratorInstruction } from '../settings';
import type { QueueSupervisor } from './supervisor';

export interface UpstreamSnapshot {
  upstream_task_id: string;
  tree_hash: string;
  head_sha: string;
}

/** Save the current upstream worktree tree hash and HEAD for a multitask repository. */
export async function captureUpstreamSnapshots(childTaskId: string): Promise<UpstreamSnapshot[]> {
  const record = getMultitaskRepoByChildTask(childTaskId);
  if (!record) return [];
  const saved: UpstreamSnapshot[] = [];
  for (const upstream of resolveUpstreamRepos(record.parent_task_id, childTaskId)) {
    const upstreamTask = getTask(upstream.child_task_id);
    if (!upstreamTask || upstreamTask.closed_at || upstreamTask.status === 'done') continue;
    const workspace = activeWorkspace(upstream.child_task_id);
    if (!workspace || workspace.status === 'removed') {
      throw new DomainError('Upstream workspace is unavailable', 409);
    }
    const [treeHash, info] = await Promise.all([snapshot(workspace.path), repositoryInfo(workspace.path)]);
    if (!treeHash || !info) throw new DomainError('Upstream repository is unavailable', 409);
    const head_sha = info.head ?? '';
    upsertRepoSnapshot({
      multitask_repo_id: record.id,
      upstream_task_id: upstream.child_task_id,
      tree_hash: treeHash,
      head_sha,
    });
    saved.push({ upstream_task_id: upstream.child_task_id, tree_hash: treeHash, head_sha });
  }
  return saved;
}

async function changesSummary(childTaskId: string): Promise<{ files: string[]; stat: string }> {
  const task = getTask(childTaskId);
  const workspace = activeWorkspace(childTaskId);
  if (!task || !workspace || workspace.status === 'removed') return { files: [], stat: '' };
  let changes: { file: string; diff: string }[] = [];
  if (task.base_commit) {
    try { changes = await taskWorktreeChanges(workspace.path, task.base_commit); }
    catch { changes = []; }
  }
  const files = [...new Set(changes.map(change => change.file))];
  const lines = changes.map(change => {
    let added = 0, removed = 0;
    for (const line of change.diff.split('\n')) {
      if (/^\+\+\+|^---/.test(line)) continue;
      if (line.startsWith('+')) added++;
      else if (line.startsWith('-')) removed++;
    }
    return `${change.file} | +${added} -${removed}`;
  });
  return { files, stat: lines.join('\n') };
}

function reportText(session: { id: string; reason?: string }): string {
  const reason = session.reason?.trim();
  if (reason) return reason;
  return history(session.id)
    .filter(event => event.type === 'assistant')
    .map(event => String(event.payload.text ?? ''))
    .join('')
    .trim();
}

/** Deterministic handoff for a repository: changed files of upstream repos and their executor reports. */
export async function buildDeterministicHandoffSummary(childTaskId: string): Promise<string> {
  const record = getMultitaskRepoByChildTask(childTaskId);
  if (!record) return '';
  const upstream = resolveUpstreamRepos(record.parent_task_id, childTaskId);
  const blocks: string[] = [];
  for (const item of upstream) {
    const project = getProject(item.project_id);
    const task = getTask(item.child_task_id);
    const workspace = activeWorkspace(item.child_task_id);
    if (!project || !task || !workspace || workspace.status === 'removed') continue;
    const lines = [`Repository @${project.key || project.name} (${project.name}), branch ${workspace.branch}:`];
    const changes = await changesSummary(item.child_task_id);
    if (changes.files.length) lines.push('git diff --stat:', changes.stat || changes.files.join('\n'));
    else lines.push('No worktree changes recorded.');
    const reports = listSessions(project.id)
      .filter(session => session.task_id === item.child_task_id && session.role === 'executor')
      .map(session => ({ id: session.id, status: session.status, text: reportText(session) }))
      .filter(item => item.text);
    if (reports.length) {
      lines.push('Executor reports:');
      for (const report of reports) lines.push(`- [${report.status}] ${report.text}`);
    }
    blocks.push(lines.join('\n'));
  }
  return blocks.join('\n\n');
}

function combineHandoff(existing: string, addition: string): string {
  const previous = existing.trim();
  const next = addition.trim();
  if (!next) return previous;
  if (!previous) return next;
  if (previous === next || previous.includes(next)) return previous;
  if (next.includes(previous)) return next;
  return previous + '\n\n' + next;
}

const activeHandoffs = new Map<string, string>();

export async function cancelStageHandoff(parentTaskId: string): Promise<void> {
  const chatId = activeHandoffs.get(parentTaskId);
  if (chatId) await cancelSession(chatId).catch(() => {});
}

async function stageFacts(queue: TaskQueue, stageIndex: number): Promise<string> {
  const stage = queue.stages[stageIndex];
  const projectIds = [...new Set((stage?.sessions ?? []).map(session => session.projectId).filter((id): id is string => !!id))];
  const records = listMultitaskRepoRecords(queue.taskId).filter(record => projectIds.includes(record.project_id));
  const blocks: string[] = [];
  for (const record of records) {
    const project = getProject(record.project_id);
    const task = getTask(record.child_task_id);
    const workspace = activeWorkspace(record.child_task_id);
    if (!project || !task) continue;
    const lines = [`- @${project.key || project.name} (${project.name}, project_id=${project.id}, child_task_id=${record.child_task_id})`];
    if (workspace) lines.push(`  branch: ${workspace.branch}; worktree: ${workspace.path}`);
    if (hasText(record.handoff_summary)) lines.push(`  previous handoff: ${record.handoff_summary}`);
    const changes = await changesSummary(record.child_task_id);
    if (changes.files.length) lines.push(`  git diff --stat:\n${changes.stat.split('\n').map(line => '    ' + line).join('\n')}`);
    else lines.push('  no worktree changes recorded');
    const reports = listSessions(project.id)
      .filter(session => session.task_id === record.child_task_id && session.role === 'executor')
      .map(session => ({ status: session.status, text: reportText(session) }))
      .filter(report => report.text);
    if (reports.length) {
      lines.push('  executor reports:');
      for (const report of reports) lines.push(`    - [${report.status}] ${report.text}`);
    }
    blocks.push(lines.join('\n'));
  }
  return blocks.length ? blocks.join('\n') : '- no repository facts';
}

function hasText(value: unknown): value is string {
  return typeof value === 'string' && value.trim().length > 0;
}

function targetReposText(queue: TaskQueue, stageIndex: number): string {
  const records = listMultitaskRepoRecords(queue.taskId).filter(record => record.stage_order > stageIndex);
  const lines: string[] = [];
  for (const record of records) {
    const project = getProject(record.project_id);
    if (!project) continue;
    lines.push(`- @${project.key || project.name} (${project.name}, project_id=${project.id}, child_task_id=${record.child_task_id})`);
  }
  return lines.join('\n') || '- none';
}

function l2Prompt(queue: TaskQueue, stageIndex: number, facts: string): string {
  const task = getTask(queue.taskId);
  const plan = getLatestPlan(queue.taskId);
  const group = task ? getProject(task.project_id) : null;
  return [
    `Stage boundary L2 review after stage ${stageIndex + 1}.`,
    `Parent task: ${task?.key ?? queue.taskId} (${queue.taskId}) in group ${group?.name ?? queue.projectId}`,
    '',
    '## Current plan (do not edit it; the L2 review never rewrites the Markdown plan or source code)',
    plan?.content ?? '',
    '',
    '## Facts of the completed stage',
    facts,
    '',
    '## Downstream repositories that receive the handoff',
    targetReposText(queue, stageIndex),
    '',
    '## Rules',
    '- Compare the completed stage implementation, changed files and executor reports with the plan and the next stage.',
    '- Record every accepted compromise or plan deviation with the Plangent tool record_deviation (role queue-orchestrator).',
    `  Use session_id="${queue.taskId}", summary, reason and the optional project_id of the affected downstream repository.`,
    '- If a critical blocker requires a developer decision or an upstream fix, call escalate_to_developer with a structured summary; the queue will pause for the developer.',
    '- Do not modify the plan, plan.md, source files or Git state. Work read-only.',
    '- When there is no critical blocker, finish your reply with a concise handoff summary for the downstream repositories.',
  ].join('\n');
}

export type StageHandoffResult =
  | { ok: true; summary: string; l2ChatId?: string }
  | { ok: false; summary: string; reason: string; l2ChatId?: string };

/**
 * L2 boundary between queue stages. With the orchestrator disabled it stores deterministic
 * upstream summaries; otherwise it runs a read-only queue-orchestrator turn that may record
 * deviations through MCP and returns a handoff summary for downstream repositories.
 */
export async function runStageHandoff(queue: TaskQueue, stageIndex: number, supervisor: QueueSupervisor): Promise<StageHandoffResult> {
  const targets = listMultitaskRepoRecords(queue.taskId).filter(record => record.stage_order > stageIndex);
  if (!targets.length) return { ok: true, summary: '' };
  if (!supervisor.isOrchestratorEnabled()) {
    for (const target of targets) {
      const summary = await buildDeterministicHandoffSummary(target.child_task_id);
      if (summary) updateMultitaskRepo(target.id, { handoff_summary: summary });
    }
    return { ok: true, summary: '' };
  }
  let choice: { agentId: string; model: string; effort: string };
  try { choice = supervisor.agentChoice(); }
  catch (error) {
    return { ok: false, summary: '', reason: error instanceof Error ? error.message : String(error) };
  }
  const baseAgent = getAgent(choice.agentId);
  if (!baseAgent) return { ok: false, summary: '', reason: 'Агент L2-оркестратора не найден' };
  const agent = {
    ...baseAgent,
    model: choice.model || baseAgent.model,
    reasoning_effort: choice.effort || baseAgent.reasoning_effort,
  };
  const facts = await stageFacts(queue, stageIndex);
  const prompt = l2Prompt(queue, stageIndex, facts);
  const task = getTask(queue.taskId);
  const chat = createAgentSession({
    project_id: queue.projectId,
    task_id: queue.taskId,
    agent_id: agent.id,
    model: agent.model,
    role: 'queue-orchestrator',
    policy: 'read-only',
    title: `${task?.key ?? queue.taskId} · L2-стык этапа ${stageIndex + 1}`,
    metadata: {
      reasoningEffort: agent.reasoning_effort,
      briefing: resolveQueueOrchestratorInstruction(queue.projectId),
      read_only_roots: listMultitaskRepoRecords(queue.taskId)
        .filter(record => record.stage_order <= stageIndex)
        .map(record => activeWorkspace(record.child_task_id)?.path)
        .filter((value): value is string => !!value),
    },
  });
  activeHandoffs.set(queue.taskId, chat.id);
  supervisor.beginHandoff(chat.id, queue.taskId, targets.map(record => record.project_id));
  try {
    const turn = waitForAgentTurn(chat.id, 10 * 60_000);
    try {
      await runAgentWork(chat.id, [{ type: 'text', text: prompt }]);
      await turn.result;
    } finally {
      turn.dispose();
    }
    markAgentWorkFinished(chat.id);
  } catch (error) {
    markAgentWorkFinished(chat.id);
    return { ok: false, summary: '', reason: error instanceof Error ? error.message : String(error), l2ChatId: chat.id };
  } finally {
    activeHandoffs.delete(queue.taskId);
  }
  const handoff = supervisor.endHandoff(chat.id);
  if (queue.status !== 'running') return { ok: true, summary: '', l2ChatId: chat.id };
  if (handoff?.escalated) {
    return { ok: false, summary: '', reason: handoff.escalated, l2ChatId: chat.id };
  }
  const summary = history(chat.id)
    .filter(event => event.type === 'assistant')
    .map(event => String(event.payload.text ?? ''))
    .join('')
    .trim();
  if (!summary) {
    for (const target of targets) {
      const deterministic = await buildDeterministicHandoffSummary(target.child_task_id);
      if (deterministic) updateMultitaskRepo(target.id, { handoff_summary: combineHandoff(target.handoff_summary, deterministic) });
    }
    return { ok: true, summary: '', l2ChatId: chat.id };
  }
  for (const target of targets) {
    updateMultitaskRepo(target.id, { handoff_summary: combineHandoff(target.handoff_summary, summary) });
  }
  return { ok: true, summary, l2ChatId: chat.id };
}
