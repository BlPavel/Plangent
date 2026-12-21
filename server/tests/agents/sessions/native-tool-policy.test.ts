import test from 'node:test';
import assert from 'node:assert/strict';
import path from 'node:path';
import { describeNativeTool } from '../../../core/agents/sessions/native-tool-policy';
import { evaluateSessionPermission, type RestrictionRule } from '../../../core/agents/sessions/permissions';

const root = path.resolve('repo');
const scope = { root, writable: [root] };
const rule = (kind: RestrictionRule['kind'], pattern: string, action: RestrictionRule['action'], title: string): RestrictionRule =>
  ({ id: kind + '-' + pattern, kind, pattern, matchMode: kind === 'command' ? 'substring' : 'glob', action, title });

function decisions(input: unknown, rules: RestrictionRule[], policy: 'allow-all' | 'ask' | 'read-only' = 'allow-all') {
  const descriptor = describeNativeTool(input);
  assert.equal(descriptor.error, undefined, descriptor.error);
  return descriptor.operations.map(operation => ({
    operation,
    outcome: evaluateSessionPermission(policy, { toolCall: { ...operation.toolCall, toolCallId: descriptor.toolCallId ?? 't' } },
      rules, scope, 'chat', operation.redirectCommands, descriptor.cwd),
  }));
}

test('Codex native shell commands evaluate file and command rules with the actual cwd', () => {
  const readme = path.join(root, 'README.md');
  const ask = decisions({
    hook_event_name: 'PreToolUse', cwd: root, tool_name: 'Bash', tool_use_id: 'call_read',
    tool_input: { command: `Get-Content -LiteralPath '${readme}' -TotalCount 5` },
  }, [rule('read_file', 'README.md', 'ask', 'Read README')]);
  assert.equal(ask.length, 1);
  assert.equal(ask[0].operation.label, 'shell');
  assert.equal(ask[0].outcome.outcome, 'ask');
  assert.equal(ask[0].outcome.matchedRule?.title, 'Read README');

  const denied = decisions({
    hook_event_name: 'PreToolUse', cwd: root, tool_name: 'Bash',
    tool_input: { command: 'git status --short' },
  }, [rule('command', 'git status --short', 'deny', 'No git status')]);
  assert.equal(denied[0].outcome.outcome, 'deny');
  assert.equal(denied[0].outcome.matchedRule?.title, 'No git status');

  const subdir = decisions({
    hook_event_name: 'PreToolUse', cwd: root, tool_name: 'Bash',
    tool_input: { workdir: 'docs', command: 'Get-Content secret.txt' },
  }, [rule('read_file', 'docs/secret.txt', 'ask', 'Docs secret')]);
  assert.equal(subdir[0].outcome.outcome, 'ask');
  assert.equal(subdir[0].outcome.matchedRule?.title, 'Docs secret');

  // Codex reads exported skills under .agents / .codex via shell utilities.
  const skillRead = decisions({
    hook_event_name: 'PreToolUse', cwd: root, tool_name: 'exec_command',
    tool_input: { cmd: `Get-Content -LiteralPath '${path.join(root, '.agents', 'skills', 'lib-architecture', 'SKILL.md')}' -Encoding utf8` },
  }, []);
  assert.equal(skillRead[0].outcome.outcome, 'allow');

  // rg --files still enforces read_file rules on its directory target.
  const rgFiles = decisions({
    hook_event_name: 'PreToolUse', cwd: root, tool_name: 'exec_command',
    tool_input: { cmd: `rg --files --encoding utf-8 -g '*outlook*' '${path.join(root, 'secrets')}'` },
  }, [rule('read_file', 'secrets/**', 'ask', 'Ask secrets')]);
  assert.equal(rgFiles[0].outcome.outcome, 'ask');
  assert.equal(rgFiles[0].outcome.matchedRule?.title, 'Ask secrets');
});

test('Codex view_image, apply_patch and write_stdin are covered by file restrictions', () => {
  const image = decisions({
    cwd: root, tool_name: 'view_image', tool_input: { path: path.join(root, 'docs', 'diagram.png') },
  }, [rule('read_file', 'docs/**', 'deny', 'No docs')]);
  assert.equal(image[0].operation.label, 'read');
  assert.equal(image[0].outcome.outcome, 'deny');
  assert.equal(image[0].outcome.matchedRule?.title, 'No docs');

  const patch = {
    cwd: root, tool_name: 'apply_patch',
    tool_input: { input: '*** Begin Patch\n*** Add File: docs/notes.md\n+hello\n*** Update File: README.md\n@@\n-old\n+new\n*** End Patch' },
  };
  const patchDenied = decisions(patch, [rule('write_file', 'docs/**', 'deny', 'No docs writes')]);
  assert.equal(patchDenied[0].operation.label, 'write');
  assert.equal(patchDenied[0].outcome.outcome, 'deny');
  assert.equal(patchDenied[0].outcome.matchedRule?.title, 'No docs writes');
  const patchAsked = decisions(patch, [rule('write_file', 'README.md', 'ask', 'Ask README write')]);
  assert.equal(patchAsked[0].outcome.outcome, 'ask');
  assert.equal(patchAsked[0].outcome.matchedRule?.title, 'Ask README write');

  const stdin = decisions({
    cwd: root, tool_name: 'write_stdin', tool_input: { session_id: 1, chars: 'Get-Content README.md\n' },
  }, [rule('read_file', 'README.md', 'ask', 'Read README')]);
  assert.equal(stdin[0].operation.label, 'stdin');
  assert.equal(stdin[0].outcome.outcome, 'ask');
  const poll = describeNativeTool({ cwd: root, tool_name: 'write_stdin', tool_input: { session_id: 1, chars: '' } });
  assert.equal(poll.error, undefined);
  assert.equal(poll.operations.length, 0);
});

test('Claude native tools use the same policy evaluation and ignore harmless tools', () => {
  const read = decisions({
    hook_event_name: 'PreToolUse', cwd: root, tool_name: 'Read',
    tool_input: { file_path: path.join(root, 'README.md'), limit: 5 }, tool_use_id: 'toolu_read',
  }, [rule('read_file', 'README.md', 'ask', 'Ask README read')]);
  assert.equal(read[0].operation.label, 'read');
  assert.equal(read[0].outcome.outcome, 'ask');
  assert.equal(read[0].outcome.matchedRule?.title, 'Ask README read');

  const write = decisions({
    hook_event_name: 'PreToolUse', cwd: root, tool_name: 'Edit',
    tool_input: { file_path: path.join(root, 'README.md'), old_string: 'a', new_string: 'b' },
  }, [rule('write_file', 'README.md', 'deny', 'Deny README edit')]);
  assert.equal(write[0].operation.label, 'write');
  assert.equal(write[0].outcome.outcome, 'deny');

  const bash = decisions({
    hook_event_name: 'PreToolUse', cwd: root, tool_name: 'Bash',
    tool_input: { command: `Get-Content -LiteralPath '${path.join(root, 'README.md')}' -TotalCount 5` },
  }, [rule('read_file', 'README.md', 'deny', 'Deny README shell')]);
  assert.equal(bash[0].outcome.outcome, 'deny');
  assert.equal(bash[0].outcome.matchedRule?.title, 'Deny README shell');

  const grep = decisions({
    hook_event_name: 'PreToolUse', cwd: root, tool_name: 'Grep',
    tool_input: { pattern: 'secret', path: path.join(root, 'secrets') },
  }, [rule('read_file', 'secrets/**', 'ask', 'Ask secrets search')]);
  assert.equal(grep[0].operation.label, 'search');
  assert.equal(grep[0].outcome.outcome, 'ask');
  assert.equal(grep[0].outcome.matchedRule?.title, 'Ask secrets search');

  const harmless = describeNativeTool({ cwd: root, tool_name: 'TodoWrite', tool_input: { todos: [] } });
  assert.equal(harmless.error, undefined);
  assert.equal(harmless.operations.length, 0);

  const unknownRead = decisions({
    cwd: root, tool_name: 'mcp__filesystem__read_file',
    tool_input: { arguments: { path: path.join(root, 'README.md') } },
  }, [rule('read_file', 'README.md', 'ask', 'Ask unknown read')]);
  assert.equal(unknownRead[0].outcome.outcome, 'ask');
});

test('Antigravity hook payloads use the native policy gate', () => {
  const command = decisions({
    hookEventName: 'PreToolUse', cwd: root, toolCall: { id: 'toolu_1', name: 'run_command', args: { CommandLine: `Get-Content -LiteralPath '${path.join(root, 'README.md')}' -TotalCount 5` } },
  }, [rule('read_file', 'README.md', 'ask', 'Ask README')]);
  assert.equal(command[0].operation.label, 'shell');
  assert.equal(command[0].outcome.outcome, 'ask');
  assert.equal(command[0].outcome.matchedRule?.title, 'Ask README');

  // Read-only sessions allow filtered Get-ChildItem listings via PreToolUse.
  const listReadOnly = decisions({
    hookEventName: 'PreToolUse', cwd: root, toolCall: {
      id: 'toolu_gci', name: 'run_command',
      args: { CommandLine: "Get-ChildItem -Path . -Recurse -File | Where-Object { $_.FullName -notmatch 'node_modules|\\.git' } | Select-Object -First 50 -ExpandProperty FullName" },
    },
  }, [], 'read-only');
  assert.equal(listReadOnly[0].operation.label, 'shell');
  assert.equal(listReadOnly[0].outcome.outcome, 'allow');

  const read = decisions({
    hookEventName: 'PreToolUse', cwd: root, toolCall: { id: 'toolu_2', name: 'view_file', args: { Path: path.join(root, 'README.md') } },
  }, [rule('read_file', 'README.md', 'deny', 'Deny README')]);
  assert.equal(read[0].operation.label, 'read');
  assert.equal(read[0].outcome.outcome, 'deny');

  // Antigravity edit_file sends code snippets in Target / Replacement / Edits;
  // those must never be mistaken for outside-scope file paths under allow-all/allow-edits.
  for (const args of [
    { Path: path.join(root, 'src', 'app.ts'), Target: '/** Header */\nconst a = 1;', Replacement: '/** Header */\nconst a = 2;' },
    { Path: path.join(root, 'src', 'app.ts'), Edits: [{ Target: '/// Doc\nimport x from "../../../outside";', Replacement: '../other.ts' }] },
  ]) {
    const edit = decisions({
      hookEventName: 'PreToolUse', cwd: root, toolCall: { id: 'toolu_edit', name: 'edit_file', args },
    }, [], 'allow-all');
    assert.equal(edit[0].operation.label, 'write');
    assert.equal(edit[0].outcome.outcome, 'allow', JSON.stringify(args));
  }
});
