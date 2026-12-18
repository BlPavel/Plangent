import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { randomBytes } from 'node:crypto';
import type { Agent } from '../../../models';
import type { AdapterConnection } from '../../../infrastructure/acp/client';
import { presetForAgentId } from '../catalog/presets';

const hookFile = 'codex-restriction-hook.cjs';
const nativeMatcher = '.*';
// One server-process token lets compatible sessions share an adapter process
// (their environments stay identical); hook requests resolve the session from
// the harness session id in the payload.
const nativeToolToken = randomBytes(32).toString('hex');

export interface NativeToolHook {
  token: string;
  command: string;
  url: string;
  /** Extra harness launch arguments needed for a session-local configuration. */
  args?: string[];
  /** Temporary harness configuration created for the session, if any. */
  cleanup?: () => void;
}

function executableName(command: string): string {
  return path.basename(command.trim()).replace(/\.(?:exe|cmd|bat|ps1)$/i, '').toLowerCase();
}

export function usesCodexAdapter(agent: Pick<Agent, 'id' | 'command' | 'acp_command' | 'acp_args'>): boolean {
  return presetForAgentId[agent.id] === 'codex'
    || executableName(agent.command) === 'codex' || executableName(agent.acp_command) === 'codex'
    || /(?:^|[/\\])codex-acp(?:[@.\\/ ]|$)/i.test([agent.acp_command, ...(agent.acp_args ?? [])].join(' '));
}

export function usesClaudeAdapter(agent: Pick<Agent, 'id' | 'command' | 'acp_command' | 'acp_args'>): boolean {
  return presetForAgentId[agent.id] === 'claude'
    || executableName(agent.command) === 'claude' || executableName(agent.acp_command) === 'claude'
    || /claude-agent-acp|claude-code-acp/i.test([agent.acp_command, ...(agent.acp_args ?? [])].join(' '));
}

export function usesQwenAdapter(agent: Pick<Agent, 'id' | 'command' | 'acp_command' | 'acp_args'>): boolean {
  const launch = [agent.acp_command, ...(agent.acp_args ?? [])].join(' ');
  return executableName(agent.acp_command) === 'qwen' || executableName(agent.command) === 'qwen'
    || /@qwen-code\/qwen-code|qwen-code/i.test(launch);
}

export function usesOpenCodeAdapter(agent: Pick<Agent, 'id' | 'command' | 'acp_command' | 'acp_args'>): boolean {
  const launch = [agent.acp_command, ...(agent.acp_args ?? [])].join(' ');
  return executableName(agent.acp_command) === 'opencode' || executableName(agent.command) === 'opencode'
    || /@opencode\/cli|opencode-ai/i.test(launch);
}

export function usesAntigravityAdapter(agent: Pick<Agent, 'id' | 'command' | 'acp_command' | 'acp_args'>): boolean {
  const launch = [agent.acp_command, ...(agent.acp_args ?? [])].join(' ');
  return executableName(agent.acp_command) === 'agy' || executableName(agent.command) === 'agy'
    || /(?:^|[/\\])agy(?:\.exe)?(?:\s|$)/i.test(launch);
}

function hookScriptPath(): string {
  const resources = (process as NodeJS.Process & { resourcesPath?: string }).resourcesPath;
  return resources && __dirname.includes('app.asar')
    ? path.join(resources, hookFile)
    : path.join(__dirname, '../../../api/mcp', hookFile);
}

export function nativeToolHookCommand(): string {
  return `node "${hookScriptPath().replaceAll('\\', '/')}"`;
}

function configureHookEnvironment(env: NodeJS.ProcessEnv, sessionId: string, shared = false): NativeToolHook {
  const token = nativeToolToken;
  const base = `${process.env.PLANGENT_URL ?? 'http://127.0.0.1:3001'}/mcp/native-tool`;
  const url = shared ? base : `${base}/${encodeURIComponent(sessionId)}`;
  env.PLANGENT_NATIVE_TOOL_URL = url;
  env.PLANGENT_NATIVE_TOOL_TOKEN = token;
  return { token, command: nativeToolHookCommand(), url };
}

/** Adds a session-local PreToolUse gate to Codex and makes Plangent trust it. */
export function configureCodexHook(env: NodeJS.ProcessEnv, sessionId: string): NativeToolHook {
  const hook = configureHookEnvironment(env, sessionId, true);
  const config = JSON.parse(env.CODEX_CONFIG ?? '{}');
  if (!config || typeof config !== 'object' || Array.isArray(config)) throw new Error('CODEX_CONFIG должен быть JSON-объектом');
  env.CODEX_CONFIG = JSON.stringify({
    ...config,
    features: { ...config.features, hooks: true },
    hooks: {
      ...config.hooks,
      PreToolUse: [...(config.hooks?.PreToolUse ?? []), {
        matcher: nativeMatcher,
        hooks: [{ type: 'command', command: hook.command, timeout: 600 }],
      }],
    },
  });
  return hook;
}

/** Adds the same session-local PreToolUse gate to Claude Code settings. */
export function configureClaudeHook(env: NodeJS.ProcessEnv, sessionId: string): NativeToolHook {
  return configureHookEnvironment(env, sessionId, true);
}

function qwenSystemSettingsPath(env: NodeJS.ProcessEnv): string {
  const configured = env.QWEN_CODE_SYSTEM_SETTINGS_PATH ?? process.env.QWEN_CODE_SYSTEM_SETTINGS_PATH;
  if (configured) return configured;
  if (process.platform === 'darwin') return '/Library/Application Support/QwenCode/settings.json';
  if (process.platform === 'win32') return 'C:\\ProgramData\\qwen-code\\settings.json';
  return '/etc/qwen-code/settings.json';
}

/**
 * Qwen Code loads hooks from settings.json. Point its system-settings override
 * at a session-local file with the same PreToolUse gate, preserving any
 * existing system settings.
 */
export function configureQwenHook(env: NodeJS.ProcessEnv, sessionId: string): NativeToolHook {
  const hook = configureHookEnvironment(env, sessionId);
  let existing: Record<string, unknown> = {};
  try {
    const current = fs.readFileSync(qwenSystemSettingsPath(env), 'utf8');
    const parsed = JSON.parse(current) as unknown;
    if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) existing = parsed as Record<string, unknown>;
  } catch {
    // No readable system settings file (the common case): start with an empty object.
  }
  const existingHooks = existing.hooks && typeof existing.hooks === 'object' && !Array.isArray(existing.hooks)
    ? existing.hooks as Record<string, unknown> : {};
  const existingPre = Array.isArray(existingHooks.PreToolUse) ? existingHooks.PreToolUse : [];
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-qwen-hook-'));
  let cleaned = false;
  hook.cleanup = () => {
    if (cleaned) return;
    cleaned = true;
    try { fs.rmSync(directory, { recursive: true, force: true }); } catch { /* best effort */ }
  };
  try {
    const file = path.join(directory, 'settings.json');
    fs.writeFileSync(file, JSON.stringify({
      ...existing,
      disableAllHooks: false,
      hooks: {
        ...existingHooks,
        PreToolUse: [...existingPre, {
          matcher: nativeMatcher,
          hooks: [{
            type: 'command', command: hook.command, timeout: 600,
            env: { PLANGENT_NATIVE_TOOL_URL: hook.url, PLANGENT_NATIVE_TOOL_TOKEN: hook.token },
          }],
        }],
      },
    }, null, 2));
    env.QWEN_CODE_SYSTEM_SETTINGS_PATH = file;
    return hook;
  } catch (error) {
    hook.cleanup();
    throw error;
  }
}

/**
 * Antigravity reads lifecycle hooks from `<gemini-dir>/config/hooks.json`.
 * Launch it against a session-local copy of the Gemini configuration with our
 * PreToolUse gate merged in, keeping the user's settings and customizations.
 */
export function configureAntigravityHook(env: NodeJS.ProcessEnv, sessionId: string): NativeToolHook {
  const hook = configureHookEnvironment(env, sessionId);
  const tempRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-antigravity-'));
  hook.cleanup = () => {
    try { fs.rmSync(tempRoot, { recursive: true, force: true }); } catch { /* best effort */ }
  };
  try {
    const realGemini = path.join(os.homedir(), '.gemini');
    const sourceConfig = path.join(realGemini, 'config');
    const targetConfig = path.join(tempRoot, 'config');
    fs.mkdirSync(targetConfig, { recursive: true });
    try {
      if (fs.existsSync(sourceConfig)) {
        for (const entry of fs.readdirSync(sourceConfig)) {
          if (entry === 'hooks.json') continue;
          try {
            fs.cpSync(path.join(sourceConfig, entry), path.join(targetConfig, entry), { recursive: true });
          } catch { /* skip an unreadable customization */ }
        }
      }
    } catch { /* continue with the session-local configuration */ }
    let existingHooks: Record<string, unknown> = {};
    try {
      const parsed = JSON.parse(fs.readFileSync(path.join(sourceConfig, 'hooks.json'), 'utf8')) as unknown;
      if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) existingHooks = parsed as Record<string, unknown>;
    } catch { /* no readable hooks file */ }
    fs.writeFileSync(path.join(targetConfig, 'hooks.json'), JSON.stringify({
      ...existingHooks,
      'plangent-restrictions': {
        enabled: true,
        PreToolUse: [{
          matcher: nativeMatcher,
          hooks: [{ type: 'command', command: hook.command, timeout: 600 }],
        }],
      },
    }, null, 2));
    for (const [from, to] of [
      [path.join(realGemini, 'antigravity-cli', 'settings.json'), path.join(tempRoot, 'antigravity-cli', 'settings.json')],
      [path.join(realGemini, 'settings.json'), path.join(tempRoot, 'settings.json')],
    ]) {
      try {
        if (!fs.existsSync(from)) continue;
        fs.mkdirSync(path.dirname(to), { recursive: true });
        fs.copyFileSync(from, to);
      } catch { /* optional settings file */ }
    }
    hook.args = ['--gemini-dir', tempRoot];
    return hook;
  } catch (error) {
    hook.cleanup();
    throw error;
  }
}

/**
 * OpenCode has an ordered V2 permission ruleset rather than command hooks.
 * Asking for every action routes its native tools through ACP permission
 * requests, where Plangent applies the actual restriction rules.
 */
export function configureOpenCodePermissions(env: NodeJS.ProcessEnv): void {
  let existing: Record<string, unknown> = {};
  if (env.OPENCODE_CONFIG_CONTENT) {
    try {
      const parsed = JSON.parse(env.OPENCODE_CONFIG_CONTENT) as unknown;
      if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) existing = parsed as Record<string, unknown>;
    } catch {
      throw new Error('OPENCODE_CONFIG_CONTENT должен быть JSON-объектом');
    }
  }
  const askAll = { action: '*', resource: '*', effect: 'ask' };
  const permissions = [...(Array.isArray(existing.permissions) ? existing.permissions : []), askAll];
  const existingAgents = existing.agents && typeof existing.agents === 'object' && !Array.isArray(existing.agents)
    ? { ...(existing.agents as Record<string, unknown>) } : {};
  for (const id of ['build', 'plan', 'general', 'explore', 'title', 'summary', 'compaction']) {
    const agent = existingAgents[id] && typeof existingAgents[id] === 'object' && !Array.isArray(existingAgents[id])
      ? { ...(existingAgents[id] as Record<string, unknown>) } : {};
    const agentPermissions = Array.isArray(agent.permissions) ? agent.permissions : [];
    existingAgents[id] = { ...agent, permissions: [...agentPermissions, askAll] };
  }
  env.OPENCODE_CONFIG_CONTENT = JSON.stringify({ ...existing, permissions, agents: existingAgents });
}

/** Trust the command Plangent supplied. Other Codex hooks keep their existing trust state. */
export async function ensureCodexHook(connection: AdapterConnection, cwd: string, command: string): Promise<void> {
  try {
    const { hooks } = await connection.listCodexHooks(cwd);
    const own = hooks.find(hook => hook.command === command && hook.matcher === nativeMatcher
      && hook.eventName === 'preToolUse' && hook.source === 'sessionFlags' && hook.enabled);
    if (own) {
      if (own.trustStatus === 'trusted') return;
      const { trusted } = await connection.trustCodexHooks(cwd, [{ key: own.key, currentHash: own.currentHash }]);
      if (trusted) return;
    }
  } catch (error) {
    throw new Error('Codex ACP не подключил проверку ограничений. Проверьте версию адаптера и настройки hooks.', { cause: error });
  }
  throw new Error('Codex ACP не подтвердил проверку ограничений.');
}
