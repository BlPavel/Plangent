import type { RequestPermissionRequest } from '../../../models/acp';
import {
  evaluateFsOperation,
  evaluatePermission,
  type EvaluationDecision,
  type FolderScope,
  type FsOperationKind,
  type RestrictionRule,
  type ToolCallContext,
} from '../../../infrastructure/commands/adapter';
import { effectiveRestrictionRules, listRestrictionRules } from '../../settings';
import { getProject } from '../../projects';
import type { AgentSession, PermissionPolicy } from './types';

export type { EvaluationDecision, FolderScope, FsOperationKind, RestrictionRule };

type ToolCall = RequestPermissionRequest['toolCall'];
type PermissionRequestInput = Pick<RequestPermissionRequest, 'toolCall'> & Partial<Pick<RequestPermissionRequest, 'sessionId' | 'options'>>;
let isApplicationToolCall: (tool: ToolCall) => boolean = () => false;
let isApplicationToolName: (name: string) => boolean = () => false;
export function configureApplicationTools(
  recognize: (tool: ToolCall) => boolean,
  recognizeName?: (name: string) => boolean,
): void {
  isApplicationToolCall = recognize;
  if (recognizeName) isApplicationToolName = recognizeName;
}
export const isKnownApplicationToolName = (name: string) => isApplicationToolName(name);
export const isPlangentApplicationCall = (tool: ToolCall) => isApplicationToolCall(tool);
let toolAvailable: (session: AgentSession, tool: 'run_command' | 'git_action') => boolean = () => false;
export function configureSessionToolAvailability(available: typeof toolAvailable): void { toolAvailable = available; }
export const commandToolAvailable = (session: AgentSession) => toolAvailable(session, 'run_command');
const NATIVE_READ_GUIDANCE = 'Use native file tools or a single plain shell command for file reads, listings and searches. A single read-only Git command such as git status, git diff, git log or git tag --list (optionally piped into a read-only filter) may also use the native shell.';
const NATIVE_WRITE_GUIDANCE = 'For simple native shell writes use Set-Content or Add-Content with -LiteralPath and -Value, or New-Item -Path with -ItemType File and optional -Value (single command, absolute path, single-quoted literals). Use native editing tools for other file changes when supported.';
const WINDOWS_COMMAND_GUIDANCE = process.platform === 'win32'
  ? ' On Windows run_command uses cmd.exe. For PowerShell commands such as Remove-Item, pass a command starting with powershell.exe -NoProfile -NonInteractive -Command.'
  : '';
export const COMMAND_REDIRECT_REASON = 'Native shell command refused by Plangent routing: call the Plangent MCP tool "run_command" (on the "plangent" MCP server) for this command. Pass heavy: true for tests, builds, linters and type checks (with a larger timeout_seconds for long runs), or heavy: false for quick commands.' + WINDOWS_COMMAND_GUIDANCE;
const PLANGENT_RUN_COMMAND_GUIDANCE = 'For all other shell commands, including Remove-Item, docker, scripts, tests, builds and chained commands, call the Plangent MCP tool "run_command" (on the "plangent" MCP server). Pass heavy: true for tests, builds, linters and type checks (with a larger timeout_seconds for long runs), or heavy: false for quick commands. If the native shell is refused by Plangent routing, use run_command for that operation.' + WINDOWS_COMMAND_GUIDANCE;
const READ_ONLY_SHELL_GUIDANCE = 'This session is read-only: other shell commands (such as gh, curl, scripts, or build/test tools) are not permitted and will be denied.';
const MCP_TOOL_GUIDANCE = 'Plangent tools are provided by the "plangent" MCP server. Call them directly when exposed by your adapter, or via call_mcp_tool (with ServerName "plangent" and ToolName "<tool>") when your adapter exposes MCP tools as lazy.';
const FILE_LINK_GUIDANCE = 'When referring to a project file or a place in the code, use a Markdown link instead of a bare path or inline code: [src/app.ts:42](src/app.ts#L42) or [readme.md](readme.md). Use a path relative to the project root (or an absolute path inside the project) as the target, with an optional #L12 or :12 line suffix. Such links open in the code panel. Keep external web links as ordinary Markdown links with http/https URLs; they open in the browser. Do not link files outside the project folder.';

/** Denial shown after the developer rejects a restriction rule in the current turn. */
export function restrictionRejectedReason(title: string): string {
  return `Operation denied by restriction rule «${title}». The developer did not allow this operation for the current turn; do not retry it or try to access the same resource through another tool.`;
}
export function gitToolGuidance(session: AgentSession): string {
  return toolAvailable(session, 'git_action')
    ? 'Use Plangent MCP tool "git_action" (on the "plangent" MCP server) for Git changes and publishing. If an action is cancelled, stop that operation and report it.'
    : 'Plangent git_action is unavailable in this session. Leave repository changes to the developer or the applicable Plangent workflow.';
}
export function commandBriefing(session: AgentSession): string {
  const commands = session.policy !== 'read-only' && commandToolAvailable(session)
    ? `${NATIVE_READ_GUIDANCE}\n${NATIVE_WRITE_GUIDANCE}\n${PLANGENT_RUN_COMMAND_GUIDANCE}`
    : session.policy === 'read-only'
      ? `${NATIVE_READ_GUIDANCE} ${READ_ONLY_SHELL_GUIDANCE}`
      : NATIVE_READ_GUIDANCE;
  return [
    commands,
    'Keep independent file reads, listings and searches in separate calls. Avoid nested shell commands and command separators for these operations.',
    'Never use shell commands for Git changes.',
    gitToolGuidance(session),
    MCP_TOOL_GUIDANCE,
    FILE_LINK_GUIDANCE,
    'After a tool failure, check the reason and finish the current request. For a routing or argument error, use the permitted tool or correct the arguments. If permission was denied or approval was cancelled, skip that operation and continue independent work. If that is impossible, send a final reply explaining the specific blocker.',
  ].join('\n');
}

/** Effective session restrictions mapped to the native commands contract for one call. */
export function restrictionRulesForProject(projectId: string): RestrictionRule[] {
  const project = getProject(projectId);
  // A group session has no project target: it inherits active global and group rules.
  const resolved = project?.kind === 'group'
    ? [...listRestrictionRules('global'), ...listRestrictionRules('group', projectId)].filter(({ rule }) => rule.enabled)
    : effectiveRestrictionRules(projectId);
  return resolved.map(({ rule }) => ({
    id: rule.id,
    kind: rule.kind,
    pattern: rule.pattern,
    matchMode: rule.match_mode,
    action: rule.action,
    title: rule.title,
  }));
}

function toToolCallContext(tool: ToolCall): ToolCallContext {
  return {
    kind: tool.kind ?? null,
    title: tool.title ?? null,
    rawInput: tool.rawInput,
    locations: (tool.locations ?? []).map(location => location.path).filter(Boolean),
    diffPaths: (tool.content ?? []).flatMap(item => item.type === 'diff' ? [item.path] : []).filter(Boolean),
  };
}

export function evaluateSessionPermission(
  policy: PermissionPolicy,
  request: PermissionRequestInput,
  rules: RestrictionRule[] = [],
  scope?: FolderScope,
  role?: string,
  redirectCommands = false,
  cwd?: string,
): EvaluationDecision {
  return evaluatePermission({
    policy,
    toolCall: toToolCallContext(request.toolCall),
    scope: scope ?? null,
    role: role ?? null,
    redirectCommands,
    isApplicationTool: isApplicationToolCall(request.toolCall),
    rules,
    cwd: cwd ?? null,
  });
}

/**
 * How Plangent answers an agent's permission request for a native tool call.
 * The native `plangent-commands` module applies the session policy, scope, role
 * and the project's effective restriction rules for this one call.
 */
export function permissionDecision(
  policy: PermissionPolicy,
  request: PermissionRequestInput,
  rules: RestrictionRule[] = [],
  scope?: FolderScope,
  role?: string,
  redirectCommands = false,
  cwd?: string,
): 'allow' | 'deny' | 'ask' {
  return evaluateSessionPermission(policy, request, rules, scope, role, redirectCommands, cwd).outcome;
}

export function evaluateSessionFsOperation(
  policy: PermissionPolicy,
  operation: FsOperationKind,
  filePath: string,
  scope?: FolderScope,
  role?: string,
  rules: RestrictionRule[] = [],
): EvaluationDecision {
  return evaluateFsOperation({
    policy,
    operation,
    path: filePath,
    scope: scope ?? null,
    role: role ?? null,
    rules,
  });
}
