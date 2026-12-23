import fs from 'node:fs';
import path from 'node:path';
import { evaluatePermission, runCommand, readCommandLog } from '../../../infrastructure/commands/adapter';
import { readSetting } from '../../settings';
import { getProject } from '../../projects';
import { isInside } from '../../shared';
import { moduleDependencies } from '../dependencies';
import { gitToolGuidance, restrictionRulesForSession, readOnlyRootsForSession, restrictionRejectedReason } from './permissions';
import { captureTurn, noteCommandToolUse, authorizeCommand, rejectedRestrictionRule, type RestrictionRuleSummary } from './acp-host';
import type { AgentSession } from './types';

const DEFAULT_TIMEOUT_S = 1200, MAX_TIMEOUT_S = 3600, MIN_QUEUE_TIMEOUT_MS = 10 * 60_000;
const DEVELOPER_TOKEN_KEYS = ['PLANGENT_UI_TOKEN', 'VITE_PLANGENT_UI_TOKEN'] as const;

/** The folder a command may start in: inside the session's own folders, resolved through links. */
async function commandFolder(session: AgentSession, requested: unknown): Promise<{ root: string; cwd: string }> {
  const root = await moduleDependencies.workspaces.rootForSession(session);
  const roots = [root, ...await moduleDependencies.workspaces.writableRootsForSession(session)];
  const cwd = path.resolve(root, typeof requested === 'string' && requested.trim() ? requested : '.');
  if (!fs.existsSync(cwd) || !fs.statSync(cwd).isDirectory()) throw new Error('cwd is not a folder: ' + cwd);
  const real = fs.realpathSync(cwd);
  if (!roots.some(folder => fs.existsSync(folder) && isInside(fs.realpathSync(folder), real))) throw new Error('cwd is outside the folders of this session');
  return { root, cwd };
}

function ruleSummary(decision: { matchedRule: { id: string; title: string; kind: RestrictionRuleSummary['kind']; action: RestrictionRuleSummary['action'] } | null }): RestrictionRuleSummary | undefined {
  const rule = decision.matchedRule;
  return rule ? { id: rule.id, title: rule.title, kind: rule.kind, action: rule.action } : undefined;
}

/** Same rules as the agent's own shell: refused, allowed or asked of the developer by the session policy. */
async function authorize(
  session: AgentSession, command: string, root: string, cwd: string, lifetime: Parameters<typeof authorizeCommand>[2],
): Promise<void> {
  const decision = evaluatePermission({
    policy: session.policy,
    toolCall: { kind: 'execute', title: 'Shell command', rawInput: { command } },
    scope: { root, writable: await moduleDependencies.workspaces.writableRootsForSession(session), readOnly: readOnlyRootsForSession(session) },
    role: session.role,
    redirectCommands: false,
    rules: restrictionRulesForSession(session, cwd),
    cwd,
  });
  if (decision.outcome === 'allow') return;
  if (decision.outcome === 'deny') {
    if (decision.reasonKind === 'git_write_refused') throw new Error('Shell Git command refused. ' + gitToolGuidance(session));
    if (decision.matchedRule) throw new Error(`Command denied by restriction rule «${decision.matchedRule.title}»`);
    throw new Error(session.policy === 'read-only' ? 'Commands are not allowed in a read-only session' : 'The command is not allowed in this session');
  }
  const rejectedBefore = decision.matchedRule ? rejectedRestrictionRule(session.id, decision.matchedRule.id) : undefined;
  if (rejectedBefore) throw new Error(restrictionRejectedReason(rejectedBefore));
  const allowed = await authorizeCommand(session.id, 'Команда: ' + command.slice(0, 300), lifetime, ruleSummary(decision));
  if (lifetime.signal.aborted) throw new Error('The command request was cancelled while awaiting approval');
  if (!allowed) {
    const rejectedTitle = decision.matchedRule ? rejectedRestrictionRule(session.id, decision.matchedRule.id) : undefined;
    throw new Error(rejectedTitle ? restrictionRejectedReason(rejectedTitle)
      : 'The developer did not allow this command. Do not retry it or try to access the same resource through another tool.');
  }
}

/** Command environment with project/workspace overrides and without developer UI tokens. */
function commandEnvironment(session: AgentSession): NodeJS.ProcessEnv {
  const project = getProject(session.project_id);
  const env: NodeJS.ProcessEnv = { ...project?.config.extra_env, ...moduleDependencies.workspaces.envForSession(session) };
  for (const key of DEVELOPER_TOKEN_KEYS) {
    delete env[key];
    // The native runner inherits the server environment; blank the key so the child cannot see the token.
    if (process.env[key] !== undefined) env[key] = '';
  }
  return env;
}

/** Waits for the shared workspace setup without letting one cancelled command abort preparation for other sessions. */
async function waitForSetup(taskId: string, signal: AbortSignal): Promise<void> {
  if (signal.aborted) throw signal.reason ?? new Error('Aborted');
  const setup = moduleDependencies.workspaces.ensureWorkspaceSetup(taskId);
  await new Promise<void>((resolve, reject) => {
    const abort = () => reject(signal.reason ?? new Error('Aborted'));
    signal.addEventListener('abort', abort, { once: true });
    setup.then(() => { signal.removeEventListener('abort', abort); resolve(); },
      error => { signal.removeEventListener('abort', abort); reject(error); });
  });
}

export async function runSessionCommand(session: AgentSession, args: Record<string, unknown>, requestSignal?: AbortSignal) {
  const command = String(args.command ?? '').trim();
  if (!command) throw new Error('Invalid command');
  if (session.metadata.mr_private) throw new Error('Commands are not available in this session');
  const seconds = args.timeout_seconds === undefined ? DEFAULT_TIMEOUT_S : Number(args.timeout_seconds);
  if (!Number.isFinite(seconds) || seconds < 1) throw new Error('Invalid timeout_seconds');
  if (seconds > MAX_TIMEOUT_S) throw new Error(`timeout_seconds must be at most ${MAX_TIMEOUT_S}`);
  const turnSignal = captureTurn(session.id);
  noteCommandToolUse(session.id);
  const signal = requestSignal ? AbortSignal.any([turnSignal, requestSignal]) : turnSignal;
  // Reading and editing never wait for the folder's setup (dependencies, setup command); running commands does.
  if (session.task_id) await waitForSetup(session.task_id, signal);
  const { root, cwd } = await commandFolder(session, args.cwd);
  await authorize(session, command, root, cwd, { turnSignal, signal });
  const slotLimit = Number(readSetting('command_slots').value) || 0;
  const timeoutMs = seconds * 1000;
  const result = await runCommand({ owner: session.id, command, cwd, heavy: args.heavy !== false, signal,
    env: commandEnvironment(session),
    timeoutMs, queueTimeoutMs: Math.max(MIN_QUEUE_TIMEOUT_MS, timeoutMs), slotLimit });
  const status = result.queueTimedOut ? 'queue_timeout' : result.cancelled ? 'cancelled' : result.timedOut ? 'timed_out' : result.exitCode === 0 ? 'ok' : 'failed';
  return { status, ...(result.queueTimedOut ? { note: 'All command slots stayed busy; try again later. Only short commands should use heavy=false.' } : {}),
    commandId: result.id, exitCode: result.exitCode, ...(result.signal ? { signal: result.signal } : {}),
    timeoutSeconds: seconds, waitedSeconds: Math.round(result.waitedMs / 1000), ranSeconds: Math.round(result.ranMs / 1000),
    ...(result.omittedLines ? { omittedLines: result.omittedLines } : {}), output: result.output };
}

export function readSessionCommandOutput(session: AgentSession, args: Record<string, unknown>) {
  const number = (value: unknown) => value === undefined ? undefined : Number(value);
  const from = number(args.from), count = number(args.count);
  if ([from, count].some(value => value !== undefined && (!Number.isInteger(value) || value < 1))) throw new Error('from and count must be positive integers');
  const { text, totalLines } = readCommandLog(session.id, String(args.commandId), { grep: typeof args.grep === 'string' && args.grep ? args.grep : undefined, from, count });
  return { totalLines, text };
}
