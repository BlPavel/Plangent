/** Test-only adapter shims for the pure Rust permission judge. */
import {
  evaluateFsOperation,
  evaluatePermission,
  type EvaluationDecision,
  type FolderScope,
  type FsOperationKind,
  type RestrictionRule,
  type ToolCallContext,
} from '../../infrastructure/commands/adapter';
import fs from 'node:fs';
import path from 'node:path';
import type { AgentSession, PermissionPolicy, Project } from '../../models';
import type { RequestPermissionRequest } from '../../models/acp';
import { getProject, groupMembers, readOnlyRoots } from '../../core/projects';
import { effectiveRestrictionRules, listRestrictionRules } from '../../core/settings';
import { isInside } from '../../core/shared';
import { upstreamWorkspaceRoots } from '../../core/workspaces';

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

function restrictionRulesForProject(projectId: string): RestrictionRule[] {
  const project = getProject(projectId);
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

/** Folders the session may read but never write: sources, group members, declared roots and upstream worktrees. */
export function readOnlyRootsForSession(session: AgentSession): string[] {
  const roots = [...readOnlyRoots()];
  const project = session.project_id ? getProject(session.project_id) : null;
  if (project?.kind === 'group') {
    for (const member of groupMembers(project.id)) {
      if (member.repo_path && !roots.includes(member.repo_path)) roots.push(member.repo_path);
    }
  }
  const declared = session.metadata?.read_only_roots;
  if (Array.isArray(declared)) {
    for (const root of declared) if (typeof root === 'string' && root.trim() && !roots.includes(root)) roots.push(root);
  }
  if (session.task_id) {
    try {
      for (const root of upstreamWorkspaceRoots(session.task_id)) {
        if (root && !roots.includes(root)) roots.push(root);
      }
    } catch { /* task or workspace unavailable */ }
  }
  return roots;
}

function realPath(value: string): string {
  try { return fs.realpathSync(value); } catch { return path.resolve(value); }
}

function pathInside(root: string, target: string): boolean {
  return isInside(root, target) || isInside(realPath(root), realPath(target));
}

/** Effective restriction rules for a session target path (mirrors the production policy inputs). */
export function restrictionRulesForSession(session: AgentSession, target?: string | string[] | null): RestrictionRule[] {
  const projectId = session.project_id;
  if (!projectId) return [];
  const project = getProject(projectId);
  if (!project || project.kind !== 'group') return restrictionRulesForProject(projectId);
  const targets = (Array.isArray(target) ? target : target ? [target] : [])
    .map(value => value.trim()).filter(Boolean)
    .map(value => path.isAbsolute(value) ? value : path.resolve(value));
  const owners: Project[] = [];
  if (targets.length) {
    for (const member of groupMembers(project.id)) {
      if (member.kind !== 'project') continue;
      if (!targets.some(value => pathInside(member.repo_path, value))) continue;
      if (!owners.some(existing => existing.id === member.id)) owners.push(member);
    }
  }
  if (!owners.length) return restrictionRulesForProject(project.id);
  const merged: RestrictionRule[] = [];
  const seen = new Set<string>();
  for (const owner of owners) {
    for (const rule of restrictionRulesForProject(owner.id)) {
      if (seen.has(rule.id)) continue;
      seen.add(rule.id);
      merged.push(rule);
    }
  }
  return merged;
}

const NATIVE_READ = 'Use native file tools or a single plain shell command for file reads, listings and searches. A single read-only Git command such as git status, git diff, git log or git tag --list (optionally piped into a read-only filter) may also use the native shell.';
const READ_ONLY_SHELL = 'This session is read-only: other shell commands (such as gh, curl, scripts, or build/test tools) are not permitted and will be denied.';
const MCP_TOOL = 'Plangent tools are provided by the "plangent" MCP server. Call them directly when exposed by your adapter, or via call_mcp_tool (with ServerName "plangent" and ToolName "<tool>") when your adapter exposes MCP tools as lazy.';
const FILE_LINK = 'When referring to a project file or a place in the code, use a Markdown link instead of a bare path or inline code: [src/app.ts:42](src/app.ts#L42) or [readme.md](readme.md). Use a path relative to the project root (or an absolute path inside the project) as the target, with an optional #L12 or :12 line suffix. Such links open in the code panel. Keep external web links as ordinary Markdown links with http/https URLs; they open in the browser. Do not link files outside the project folder.';

/** Minimal command briefing text of the old host tests; the live prompt is built by Rust. */
export function commandBriefing(session: Pick<AgentSession, 'policy'>): string {
  const commands = session.policy === 'read-only' ? `${NATIVE_READ} ${READ_ONLY_SHELL}` : NATIVE_READ;
  return [commands, MCP_TOOL, FILE_LINK].join('\n');
}
