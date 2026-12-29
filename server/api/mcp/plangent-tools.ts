import type { ToolCallUpdate } from '../../models/acp';
import { tools as plangentTools } from './tools';
export { tools as plangentTools } from './tools';
export type { PlangentTool } from './tools';
const signatures = Object.entries(plangentTools).filter(([name]) => name !== 'git_action').map(([, t]) => Object.keys(t.fields).sort().join(','));
const supervisorTools = [
  'get_queue_step_log', 'record_deviation', 'reply_to_step', 'complete_queue_step',
  'restart_queue_step', 'skip_queue_step', 'escalate_to_developer',
  'resolve_deviation', 'send_deviation_fix', 'request_deviation', 'report_deviation_fix',
] as const;

const MCP_WRAPPER_KEYS = new Set(['server', 'tool', 'arguments', 'ServerName', 'ToolName', 'Arguments', 'serverName', 'toolName']);

function isPlangentMcpInput(input: unknown): boolean {
  if (!input || typeof input !== 'object' || Array.isArray(input)) return false;
  const record = input as Record<string, unknown>;
  const server = record.server ?? record.ServerName ?? record.serverName;
  const tool = record.tool ?? record.ToolName ?? record.toolName;
  return typeof server === 'string' && server.toLowerCase() === 'plangent'
    && typeof tool === 'string' && tool in plangentTools
    && Object.keys(record).every(key => MCP_WRAPPER_KEYS.has(key));
}

/**
 * Whether a permission request is for one of Plangent's own tools. The MCP server already checks the
 * session's role, so asking the developer about them (or denying them to a read-only reviewer) only
 * stalls the queue. Some agents name the tool (`mcp__plangent__complete_step`); Gemini-family agents
 * (GigaCode, Qwen) send just the arguments, with the title being those arguments as JSON.
 */
export function isPlangentToolCall(tool: Pick<ToolCallUpdate, 'title' | 'kind' | 'rawInput'>): boolean {
  const title = tool.title ?? '';
  if (/plangent/i.test(title) && Object.keys(plangentTools).some(name => title.includes(name))) return true;
  const input = tool.rawInput;
  // Codex: { server: 'plangent', tool: 'submit_plan', arguments: {...} }
  // Antigravity: { ServerName: 'plangent', ToolName: 'get_material', Arguments: {...} }
  if (isPlangentMcpInput(input)) return true;
  if ((tool.kind ?? 'other') !== 'other' || !input || typeof input !== 'object' || Array.isArray(input)) return false;
  if (title !== JSON.stringify(input)) return false;
  if ('title' in input && 'description' in input &&
    Object.keys(input).every(key => key in plangentTools.save_section.fields)) return true;
  if ('steps' in input && 'kind' in input && 'text' in input &&
    Object.keys(input).every(key => key in plangentTools.add_plan_remark.fields)) return true;
  if ('scope' in input && 'kind' in input && 'text' in input &&
    Object.keys(input).every(key => key in plangentTools.add_task_remark.fields)) return true;
  if ('command' in input && Object.keys(input).every(key => key in plangentTools.run_command.fields)) return true;
  if ('commandId' in input && Object.keys(input).every(key => key in plangentTools.command_output.fields)) return true;
  // complete_step may omit the optional deviations field.
  if ('summary' in input && Object.keys(input).every(key => key in plangentTools.complete_step.fields)) return true;
  // propose_library_change may omit the optional project_id field.
  if ('proposal' in input && Object.keys(input).every(key => key in plangentTools.propose_library_change.fields)) return true;
  // A remark on the whole MR leaves out path, line and side.
  if ('text' in input &&
    Object.keys(input).every(key => key in plangentTools.add_review_remark.fields)) return true;
  // Supervisor tools may omit optional limit, deviation and options.
  for (const name of supervisorTools) {
    const tool = plangentTools[name];
    if (tool.required.every(key => key in input) && Object.keys(input).every(key => key in tool.fields)) return true;
  }
  return signatures.includes(Object.keys(input).sort().join(','));
}
