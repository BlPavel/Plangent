import path from 'node:path';
import type * as ACP from '../../../infrastructure/acp/types';

/** How a native harness tool is represented to the shared Plangent policy. */
export type NativeToolLabel = 'shell' | 'read' | 'write' | 'search' | 'stdin';

export interface NativeToolOperation {
  label: NativeToolLabel;
  /** Permission card title. */
  title: string;
  toolCall: ACP.ToolCallUpdate;
  /** Whether non-plain native shell commands are redirected to run_command. */
  redirectCommands: boolean;
}

export interface NativeToolDescriptor {
  toolName: string;
  toolCallId?: string;
  /** All harness ids that may identify the same call in an ACP permission request. */
  approvalIds: string[];
  cwd?: string;
  rawInput?: unknown;
  operations: NativeToolOperation[];
  error?: string;
}

const SHELL_TOOL = /^(?:bash|powershell|pwsh|sh|zsh|cmd|shell|shell_command|exec|exec_command|execute|execute_command|run_shell|run_shell_command|run_command|terminal|command)$/i;
const STDIN_TOOL = /^(?:write_stdin|send_stdin|stdin|write_input)$/i;
const PATCH_TOOL = /^(?:apply_patch|applypatch|patch)$/i;
const WRITE_TOOL = /^(?:write|write_file|writefile|create|create_file|createfile|edit|edit_file|editfile|multi_edit|multiedit|notebook_edit|notebookedit|delete|delete_file|deletefile|remove|remove_file|move|move_file|rename|rename_file|copy|copy_file|replace|replace_in_file|str_replace|insert|append|append_file|update_file|update)$/i;
const SEARCH_TOOL = /^(?:glob|grep|grep_search|search|search_files|find|find_files|list|list_dir|list_directory|list_files|ls|codebase_search|search_codebase)$/i;
const READ_TOOL = /^(?:read|read_file|readfile|read_text_file|read_many_files|view|view_file|view_image|viewimage|zoom_image|open|open_file|get_file|cat|show_file|notebook_read)$/i;

const READ_PATH_KEYS = [
  'file_path', 'filePath', 'filepath', 'FilePath', 'path', 'Path', 'notebook_path', 'notebookPath',
  'target_file', 'targetFile', 'TargetFile', 'target_file_path', 'TargetFilePath', 'absolute_path', 'AbsolutePath', 'absolutePath', 'file', 'File', 'files',
  'paths', 'Paths', 'directory', 'Directory', 'dir', 'Dir', 'folder', 'Folder',
];
const PATCH_KEYS = ['input', 'Input', 'patch', 'Patch', 'patchText', 'patch_text', 'PatchText', 'command', 'CommandLine', 'diff', 'Diff', 'content', 'Content', 'text', 'Text'];
const COMMAND_KEYS = ['command', 'cmd', 'CommandLine', 'commandLine', 'shell_command', 'shellCommand'];
const SKIP_PATH_KEYS = new Set([
  'command', 'cmd', 'commandline', 'content', 'contents', 'text', 'old_string', 'new_string',
  'oldtext', 'newtext', 'old_text', 'new_text', 'old_content', 'oldcontent', 'new_content', 'newcontent',
  'target_content', 'targetcontent', 'replacement', 'replacement_content', 'replacementcontent',
  'patch', 'diff', 'pattern', 'query', 'prompt', 'instruction',
  'description', 'title', 'summary', 'glob', 'include', 'exclude', 'filter', 'regex', 'regexp',
  'chars', 'message', 'plan', 'objective', 'explanation', 'value', 'body', 'code',
]);
const REPLACEMENT_KEYS = new Set([
  'replacement', 'replacement_content', 'replacementcontent',
  'new_string', 'newstring', 'new_text', 'newtext', 'new_content', 'newcontent',
]);

function recordOf(value: unknown): Record<string, unknown> | undefined {
  return value && typeof value === 'object' && !Array.isArray(value)
    ? value as Record<string, unknown> : undefined;
}

function firstString(values: unknown[]): string | undefined {
  for (const value of values) if (typeof value === 'string' && value.trim()) return value;
  return undefined;
}

function commandString(value: unknown, depth = 0): string | undefined {
  if (typeof value === 'string') return value.trim() ? value : undefined;
  const record = recordOf(value);
  if (!record || depth > 3) return undefined;
  for (const key of COMMAND_KEYS) {
    const entry = record[key];
    if (typeof entry === 'string' && entry.trim()) return entry;
    if (Array.isArray(entry) && entry.length && entry.every(part => typeof part === 'string')) return entry.join(' ');
  }
  for (const key of ['arguments', 'input', 'params', 'args']) {
    if (key in record) {
      const nested = commandString(record[key], depth + 1);
      if (nested) return nested;
    }
  }
  return undefined;
}

function resolveWorkingDir(input: Record<string, unknown>, payload: unknown): string | undefined {
  const payloadRecord = recordOf(payload);
  const hookCwd = firstString([input.tool_cwd, input.toolCwd, input.cwd, input.working_directory, input.workingDirectory]);
  const payloadCwd = firstString([
    payloadRecord?.workdir, payloadRecord?.WorkingDir, payloadRecord?.working_directory,
    payloadRecord?.working_dir, payloadRecord?.workingDirectory, payloadRecord?.WorkingDirectory, payloadRecord?.cwd,
    payloadRecord?.Cwd, payloadRecord?.directory, payloadRecord?.Directory,
  ]);
  if (payloadCwd) {
    if (path.isAbsolute(payloadCwd)) return payloadCwd;
    return hookCwd && path.isAbsolute(hookCwd) ? path.resolve(hookCwd, payloadCwd) : payloadCwd;
  }
  return hookCwd;
}

function pathStrings(value: unknown): string[] {
  if (typeof value === 'string') {
    const trimmed = value.trim();
    return trimmed && !/[\r\n]/.test(trimmed) ? [trimmed] : [];
  }
  if (Array.isArray(value)) return value.flatMap(pathStrings);
  return [];
}

function declaredPaths(payload: unknown, keys: string[] = READ_PATH_KEYS): string[] {
  if (typeof payload === 'string') return keys.length ? pathStrings(payload) : [];
  const record = recordOf(payload);
  if (!record) return [];
  const result: string[] = [];
  for (const key of keys) {
    if (!(key in record)) continue;
    for (const entry of pathStrings(record[key])) if (!result.includes(entry)) result.push(entry);
  }
  return result;
}

function genericPaths(value: unknown, depth = 0): string[] {
  if (depth > 4) return [];
  if (Array.isArray(value)) return value.flatMap(item => genericPaths(item, depth + 1));
  const record = recordOf(value);
  if (!record) return [];
  const hasReplacementSibling = Object.keys(record).some(key => REPLACEMENT_KEYS.has(key.toLowerCase()));
  const result: string[] = [];
  for (const [key, entry] of Object.entries(record)) {
    const lower = key.toLowerCase();
    if (SKIP_PATH_KEYS.has(lower)) continue;
    if (lower === 'target' && hasReplacementSibling) continue;
    const pathKey = lower.includes('path')
      || ['file', 'files', 'dir', 'directory', 'folder', 'target', 'source', 'destination', 'locations', 'location'].includes(lower);
    if (pathKey) {
      for (const item of pathStrings(entry)) if (!result.includes(item)) result.push(item);
    } else if (recordOf(entry) || Array.isArray(entry)) {
      for (const item of genericPaths(entry, depth + 1)) if (!result.includes(item)) result.push(item);
    }
  }
  return result;
}

function resolveLocations(paths: string[], cwd: string | undefined): string[] {
  return paths.map(raw => {
    const trimmed = raw.trim();
    if (!trimmed) return '';
    if (path.isAbsolute(trimmed) || !cwd) return trimmed;
    return path.resolve(cwd, trimmed);
  }).filter(Boolean);
}

function patchPaths(patch: string): string[] {
  const result: string[] = [];
  const push = (raw: string) => {
    const trimmed = raw.trim().replace(/^["']|["']$/g, '');
    if (trimmed && !result.includes(trimmed)) result.push(trimmed);
  };
  for (const match of patch.matchAll(/^\*\*\* (?:Add File|Update File|Delete File|Move to|Rename File):[ \t]+(.+?)[ \t]*\r?$/gim)) {
    push(match[1]);
  }
  if (!result.length) {
    for (const match of patch.matchAll(/^\+\+\+[ \t]+(?:[ab]\/)?(.+?)(?:\t.*)?\r?$/gm)) {
      const file = match[1].trim();
      if (file !== '/dev/null') push(file);
    }
  }
  if (!result.length) {
    for (const match of patch.matchAll(/^---[ \t]+(?:[ab]\/)?(.+?)(?:\t.*)?\r?$/gm)) {
      const file = match[1].trim();
      if (file !== '/dev/null') push(file);
    }
  }
  return result;
}

function patchText(payload: unknown): string | undefined {
  if (typeof payload === 'string') return payload;
  const record = recordOf(payload);
  if (!record) return undefined;
  for (const key of PATCH_KEYS) {
    const entry = record[key];
    if (typeof entry === 'string' && entry.trim()) return entry;
  }
  return undefined;
}

function fileOperation(
  label: 'read' | 'write' | 'search',
  payload: unknown,
  paths: string[],
  cwd: string | undefined,
  toolCallId: string | undefined,
  toolName: string,
): NativeToolOperation {
  const locations = resolveLocations(paths, cwd).map(path => ({ path }));
  const first = locations[0]?.path ?? paths[0];
  const title = label === 'write' ? 'Изменение файлов'
    : label === 'search' ? 'Поиск файлов'
    : `Чтение файла: ${first ?? toolName}`;
  const toolCall: ACP.ToolCallUpdate = {
    toolCallId: toolCallId ?? 'native-tool',
    kind: label === 'write' ? 'edit' : label === 'search' ? 'search' : 'read',
    title,
    ...(locations.length ? { locations } : {}),
    rawInput: payload,
  };
  return {
    label,
    title: label === 'read' && first ? `Чтение файла: ${first}` : title,
    toolCall,
    redirectCommands: false,
  };
}

function shellOperation(command: string, toolCallId: string | undefined): NativeToolOperation {
  const toolCall: ACP.ToolCallUpdate = {
    toolCallId: toolCallId ?? 'native-tool',
    kind: 'execute',
    title: command,
    rawInput: { command },
  };
  return {
    label: 'shell',
    title: 'Команда: ' + command.slice(0, 300),
    toolCall,
    redirectCommands: true,
  };
}

function stdinOperation(chars: string, toolCallId: string | undefined): NativeToolOperation {
  const title = 'Ввод в команду: ' + chars.slice(0, 300);
  const toolCall: ACP.ToolCallUpdate = {
    toolCallId: toolCallId ?? 'native-tool',
    kind: 'execute',
    title,
    rawInput: { command: chars },
  };
  return { label: 'stdin', title, toolCall, redirectCommands: false };
}

/**
 * Maps a native harness tool invocation (Claude Code / Codex / compatible
 * hooks) to the same tool-call shape the ACP permission path evaluates.
 */
export function describeNativeTool(input: unknown): NativeToolDescriptor {
  const envelope = recordOf(input);
  if (!envelope) return { toolName: '', approvalIds: [], operations: [], error: 'Plangent could not identify the native operation.' };
  const toolCallEnvelope = recordOf(envelope.toolCall) ?? recordOf(envelope.tool_call);
  const toolName = firstString([envelope.tool_name, envelope.toolName, envelope.name, toolCallEnvelope?.name]);
  if (!toolName) return { toolName: '', approvalIds: [], operations: [], error: 'Plangent could not identify the native tool.' };
  const payload = 'tool_input' in envelope ? envelope.tool_input
    : 'toolInput' in envelope ? envelope.toolInput
    : 'arguments' in envelope ? envelope.arguments
    : 'input' in envelope ? envelope.input
    : toolCallEnvelope ? toolCallEnvelope.args ?? toolCallEnvelope.input ?? toolCallEnvelope.arguments ?? {}
    : {};
  const approvalIds = [...new Set([
    envelope.tool_use_id, envelope.toolUseId, envelope.tool_call_id, envelope.toolCallId,
    envelope.call_id, envelope.callId, toolCallEnvelope?.id, toolCallEnvelope?.toolCallId,
  ].filter((value): value is string => typeof value === 'string' && value.length > 0))];
  const toolCallId = approvalIds[0];
  let cwd = resolveWorkingDir(envelope, payload);
  if (!cwd && Array.isArray(envelope.workspacePaths)) cwd = firstString(envelope.workspacePaths);
  const base = { toolName, toolCallId, approvalIds, cwd, rawInput: payload };
  const normalized = toolName.trim();

  if (SHELL_TOOL.test(normalized)) {
    const command = commandString(payload);
    if (!command) return { ...base, operations: [], error: 'Plangent could not identify the native command.' };
    return { ...base, operations: [shellOperation(command, toolCallId)] };
  }
  if (STDIN_TOOL.test(normalized)) {
    const record = recordOf(payload);
    const raw = record ? record.chars ?? record.input ?? record.text ?? record.stdin ?? '' : '';
    if (typeof raw !== 'string') return { ...base, operations: [], error: 'Plangent could not identify the command input.' };
    if (!raw.trim()) return { ...base, operations: [] };
    return { ...base, operations: [stdinOperation(raw, toolCallId)] };
  }
  if (PATCH_TOOL.test(normalized)) {
    const patch = patchText(payload);
    const parsed = patch ? patchPaths(patch) : [];
    const paths = parsed.length ? parsed : genericPaths(payload);
    if (!paths.length) return { ...base, operations: [], error: 'Plangent could not identify the files in the patch.' };
    const locations = resolveLocations(paths, cwd).map(path => ({ path }));
    const toolCall: ACP.ToolCallUpdate = {
      toolCallId: toolCallId ?? 'native-tool',
      kind: 'edit',
      title: 'Изменение файлов',
      locations,
      rawInput: { patch: patch ?? '' },
    };
    return { ...base, operations: [{ label: 'write', title: 'Изменение файлов', toolCall, redirectCommands: false }] };
  }
  if (SEARCH_TOOL.test(normalized)) {
    const paths = declaredPaths(payload);
    return { ...base, operations: [fileOperation('search', payload, paths, cwd, toolCallId, toolName)] };
  }
  if (READ_TOOL.test(normalized)) {
    const paths = declaredPaths(payload);
    if (!paths.length) return { ...base, operations: [], error: 'Plangent could not identify the file.' };
    const operation = fileOperation('read', payload, paths, cwd, toolCallId, toolName);
    return { ...base, operations: [{ ...operation, title: operation.title }] };
  }
  if (WRITE_TOOL.test(normalized)) {
    const paths = declaredPaths(payload);
    if (!paths.length) return { ...base, operations: [], error: 'Plangent could not identify the file.' };
    return { ...base, operations: [fileOperation('write', payload, paths, cwd, toolCallId, toolName)] };
  }

  // Unknown harness tools: enforce them when their input clearly carries a
  // shell command or file paths, and let harmless metadata tools through.
  const command = commandString(payload);
  if (command) return { ...base, operations: [shellOperation(command, toolCallId)] };
  const paths = genericPaths(payload);
  if (paths.length) {
    const writeLike = /(?:write|edit|create|delete|remove|move|rename|copy|replace|patch|insert|append|update|save|upload)/i.test(normalized);
    const searchLike = /(?:glob|grep|search|find|list|ls|scan)/i.test(normalized);
    const readLike = /(?:read|view|open|cat|show|get|load|image|download)/i.test(normalized);
    if (writeLike) return { ...base, operations: [fileOperation('write', payload, paths, cwd, toolCallId, toolName)] };
    if (searchLike) return { ...base, operations: [fileOperation('search', payload, paths, cwd, toolCallId, toolName)] };
    if (readLike) return { ...base, operations: [fileOperation('read', payload, paths, cwd, toolCallId, toolName)] };
    // Ambiguous path access: apply both read and write rules conservatively.
    return { ...base, operations: [
      fileOperation('read', payload, paths, cwd, toolCallId, toolName),
      fileOperation('write', payload, paths, cwd, toolCallId, toolName),
    ] };
  }
  return { ...base, operations: [] };
}
