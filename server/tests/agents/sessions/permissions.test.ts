import '../../../core-services';
import test from 'node:test';
import { configureApplicationTools } from '../../../core/agents/sessions/permissions';
import { isPlangentToolCall } from '../../../api/mcp/plangent-tools';
configureApplicationTools(isPlangentToolCall);
import assert from 'node:assert/strict';
import path from 'node:path';
import { commandBriefing, permissionDecision, type RestrictionRule } from '../../../core/agents/sessions/permissions';
import type { RequestPermissionRequest } from '../../../models/acp';
const request = (kind: string, title: string): RequestPermissionRequest => ({ sessionId: 's', options: [], toolCall: { toolCallId: 't', kind: kind as 'execute', title } });
const rule = (
  kind: RestrictionRule['kind'],
  pattern: string,
  action: RestrictionRule['action'],
  matchMode: RestrictionRule['matchMode'] = kind === 'command' ? 'substring' : 'glob',
  title = pattern,
): RestrictionRule => ({ id: `${kind}:${pattern}:${action}:${matchMode}`, kind, pattern, matchMode, action, title });
test('read-only rejects writes and commands even when disguised as read tools', () => {
  assert.equal(permissionDecision('read-only', request('edit', 'update file')), 'deny');
  assert.equal(permissionDecision('read-only', request('execute', 'npm test')), 'deny');
  assert.equal(permissionDecision('read-only', request('read', 'Read file')), 'allow');
});

test('additional git inspection forms do not allow writes', () => {
  for (const command of ['branch -a', 'branch --show-current', 'branch --sort=-committerdate', 'tag', 'tag --list', 'tag --sort=-creatordate', 'tag -l v1.*', 'remote -v', 'remote show origin', 'remote get-url origin', 'stash list', 'stash show', 'worktree list', 'config --get user.name', 'config --list', 'reflog show', 'rev-parse HEAD', 'ls-files', 'merge-base HEAD main'])
    assert.equal(permissionDecision('allow-all', request('execute', `git ${command}`)), 'allow', command);
  for (const command of ['branch new', 'branch -D main', 'tag new', 'tag -d v1.0', 'tag -a v1.0 -m msg', 'remote add origin url', 'stash drop', 'worktree add dir', 'config user.name value', 'reflog expire --all', 'grep -O pattern', 'diff --textconv', 'cat-file --filters HEAD:file'])
    assert.equal(permissionDecision('allow-all', request('execute', `git ${command}`)), 'deny', command);
});

test('read-only git with adapter workdir metadata, pipes and plain reads of exported skills are allowed', () => {
  const scope = { writable: [path.resolve('repo')] };
  const call = (rawInput: Record<string, unknown>): RequestPermissionRequest =>
    ({ sessionId: 's', options: [], toolCall: { toolCallId: 't', kind: 'execute', title: 'Shell', rawInput } });

  for (const rawInput of [
    { command: "git -C D:\\projects\\Plangent log -8 --oneline --decorate --date=short --pretty='%h %ad %s'", workdir: 'D:\\projects\\Plangent', description: 'Recent log' },
    { command: 'git -C D:\\projects\\Plangent tag --sort=-creatordate | Select-Object -First 5', cwd: 'D:\\projects\\Plangent' },
    { command: 'git log -5 --pretty="%h %ad %s"', directory: 'D:\\projects\\Plangent' },
    { command: 'git show HEAD~1:README.md', workdir: 'D:\\projects\\Plangent' },
    { command: 'git grep -n "\\.agents|\\.codex" server/', workdir: 'D:\\projects\\Plangent' },
    { command: "rg -n 'Команда Git отклонена' client server" },
    { command: "Get-Content -LiteralPath 'D:/projects/repo/.agents/skills/lib-architecture/SKILL.md' -Encoding utf8" },
    { command: 'cat .codex/skills/lib-architecture/SKILL.md' },
  ]) {
    assert.equal(permissionDecision('allow-all', call(rawInput), [], scope, 'chat', true), 'allow', JSON.stringify(rawInput));
    assert.equal(permissionDecision('read-only', call(rawInput), [], scope, 'analyst', false), 'allow', JSON.stringify(rawInput));
  }
  assert.equal(permissionDecision('allow-all', call({ command: 'cat .git/config' }), [], scope, 'chat', true), 'deny');
  assert.equal(permissionDecision('allow-all', call({ command: 'cat .aws/credentials' }), [], scope, 'chat', true), 'deny');
});
test('restriction rules stop automatic approval while deny wins over ask', () => {
  for (const command of ['rm -rf test', 'Remove-Item foo -Recurse']) {
    const commandRule = rule('command', command === 'rm -rf test' ? 'rm -rf' : 'remove-item', 'ask');
    assert.equal(permissionDecision('allow-all', request('execute', command)), 'allow', command);
    assert.equal(permissionDecision('allow-all', request('execute', command), [commandRule]), 'ask', command);
  }
  assert.equal(permissionDecision('allow-all', request('execute', 'npm test')), 'allow');
  const deploy = rule('command', 'deploy prod', 'ask');
  assert.equal(permissionDecision('allow-all', request('execute', 'deploy prod'), [deploy]), 'ask');
  assert.equal(permissionDecision('allow-all', request('execute', 'deploy prod'), [deploy, rule('command', 'deploy', 'deny')]), 'deny');
});
test('file rules cover plain shell reads and native edits under automatic approval', () => {
  const scope = { writable: [path.resolve('repo')] };
  for (const action of ['ask', 'deny'] as const) {
    for (const command of ['cat .env', 'rg secret .env']) {
      const call: RequestPermissionRequest = { sessionId: 's', options: [], toolCall: { toolCallId: 't', kind: 'execute', rawInput: { command } } };
      assert.equal(permissionDecision('allow-all', call, [rule('read_file', '.env', action)], scope, 'chat', true), action, command);
    }
  }
  const read = (command: string): RequestPermissionRequest => ({ sessionId: 's', options: [], toolCall: { toolCallId: 't', kind: 'execute', rawInput: { command } } });
  assert.equal(permissionDecision('allow-all', read('cat README.md'), [rule('read_file', '.env', 'deny')], scope, 'chat', true), 'allow');
  assert.equal(permissionDecision('read-only', read('cat .env'), [rule('read_file', '.env', 'ask')], scope, 'chat', true), 'ask');
  const edit = (file: string): RequestPermissionRequest => ({ sessionId: 's', options: [], toolCall: { toolCallId: 't', kind: 'edit', title: 'Write', locations: [{ path: file }],
    content: [{ type: 'diff', path: file, oldText: '', newText: 'x' }] } });
  assert.equal(permissionDecision('allow-all', edit('migrations/001.sql'), [rule('write_file', 'migrations/**', 'deny')], scope), 'deny');
  assert.equal(permissionDecision('allow-all', edit('src/a.ts'), [rule('write_file', 'migrations/**', 'deny')], scope), 'allow');
});
test("Plangent's own tools pass under every policy, lookalikes do not", () => {
  const args = (rawInput: Record<string, unknown>, title = JSON.stringify(rawInput)): RequestPermissionRequest =>
    ({ sessionId: 's', options: [], toolCall: { toolCallId: 't', kind: 'other', title, rawInput } });
  for (const policy of ['ask', 'allow-edits', 'read-only'] as const) {
    assert.equal(permissionDecision(policy, args({ summary: 'done' })), 'allow', policy);
    assert.equal(permissionDecision(policy, args({ verdict: 'approved' })), policy === 'read-only' ? 'deny' : 'ask', policy);
    assert.equal(permissionDecision(policy, args({})), 'allow', policy);
    assert.equal(permissionDecision(policy, request('other', 'mcp__plangent__complete_step')), 'allow', policy);
  }
  assert.equal(permissionDecision('ask', args({ summary: 'x', command: 'rm' })), 'ask');
  assert.equal(permissionDecision('ask', args({ summary: 'x' }, 'Run shell')), 'ask');
  assert.equal(permissionDecision('read-only', { sessionId: 's', options: [], toolCall: { toolCallId: 't', kind: 'execute', title: '{"summary":"x"}', rawInput: { summary: 'x' } } }), 'deny');
  // Codex names MCP calls "mcp.<server>.<tool>" with { server, tool, arguments } as input.
  assert.equal(permissionDecision('read-only', { sessionId: 's', options: [], toolCall: { toolCallId: 't', kind: 'execute', title: 'mcp.plangent.get_plan', rawInput: { server: 'plangent', tool: 'get_plan', arguments: {} } } }), 'allow');
  assert.equal(permissionDecision('read-only', { sessionId: 's', options: [], toolCall: { toolCallId: 't', kind: 'execute', rawInput: { server: 'other', tool: 'submit_plan', arguments: {} } } }), 'deny');
  // Antigravity calls lazy MCP tools via call_mcp_tool with { ServerName, ToolName, Arguments }.
  assert.equal(permissionDecision('read-only', { sessionId: 's', options: [], toolCall: { toolCallId: 't', kind: 'execute', title: 'call_mcp_tool', rawInput: { ServerName: 'plangent', ToolName: 'get_material', Arguments: {} } } }, undefined, undefined, 'material-author'), 'allow');
  assert.equal(permissionDecision('allow-all', { sessionId: 's', options: [], toolCall: { toolCallId: 't', kind: 'execute', title: 'call_mcp_tool', rawInput: { ServerName: 'plangent', ToolName: 'run_command', Arguments: { command: 'npm test', heavy: true } } } }, undefined, undefined, 'chat', true), 'allow');
  assert.equal(permissionDecision('read-only', { sessionId: 's', options: [], toolCall: { toolCallId: 't', kind: 'execute', title: 'call_mcp_tool', rawInput: { ServerName: 'other', ToolName: 'get_material', Arguments: {} } } }), 'deny');
  assert.equal(permissionDecision('allow-all', { sessionId: 's', options: [], toolCall: { toolCallId: 't', kind: 'execute', title: 'call_mcp_tool', rawInput: { ServerName: 'plangent', ToolName: 'get_material', CommandLine: 'npm test' } } }, undefined, undefined, 'chat', true), 'deny');
});
test('automatic approval stops at the project folder', () => {
  const root = path.resolve('repo');
  const edit = (file: string): RequestPermissionRequest => ({ sessionId: 's', options: [], toolCall: { toolCallId: 't', kind: 'edit', title: 'Write',
    locations: [{ path: file }], content: [{ type: 'diff', path: file, oldText: '', newText: 'hi' }] } });
  assert.equal(permissionDecision('allow-all', edit(path.join(root, 'src', 'a.ts')), undefined, { writable: [root] }), 'allow');
  assert.equal(permissionDecision('allow-edits', edit('src/a.ts'), undefined, { writable: [root] }), 'allow');
  assert.equal(permissionDecision('allow-all', edit(path.resolve('repo-typo', 'a.ts')), undefined, { writable: [root] }), 'ask');
  assert.equal(permissionDecision('allow-edits', edit(path.join(root, '..', 'x.ts')), undefined, { writable: [root] }), 'ask');
});
test('a group writes in all its projects, never in reference sources', () => {
  const group = path.resolve('groups', 'g'), shell = path.resolve('shell'), uiKit = path.resolve('libs', 'ui-kit');
  const scope = { writable: [group, shell], readOnly: [uiKit] };
  const edit = (file: string): RequestPermissionRequest => ({ sessionId: 's', options: [], toolCall: { toolCallId: 't', kind: 'edit', title: 'Write', locations: [{ path: file }] } });
  assert.equal(permissionDecision('allow-all', edit(path.join(shell, 'a.ts')), undefined, scope), 'allow');
  assert.equal(permissionDecision('allow-all', edit(path.join(uiKit, 'a.ts')), undefined, scope), 'deny');
  assert.equal(permissionDecision('ask', edit(path.join(uiKit, 'a.ts')), undefined, scope), 'deny');
  assert.equal(permissionDecision('allow-all', edit(path.resolve('other', 'a.ts')), undefined, scope), 'ask');
});
test('edit policy only auto-approves known edit and read operations', () => {
  assert.equal(permissionDecision('allow-edits', request('edit', 'Edit file')), 'allow');
  assert.equal(permissionDecision('allow-edits', request('execute', 'npm test')), 'ask');
  assert.equal(permissionDecision('ask', request('read', 'Read file')), 'ask');
});

test('literal shell file writes respect the session policy and writable paths', () => {
  const root = process.cwd();
  const file = path.join(root, 'sample file.txt');
  const scope = { writable: [root], readOnly: [path.join(root, 'docs')] };
  const write = (command: string) => ({ ...request('execute', 'Write file'),
    toolCall: { toolCallId: 't', kind: 'execute' as const, rawInput: { command } } });
  for (const command of [
    `New-Item -Path '${file}' -ItemType File`,
    `Set-Content -LiteralPath '${file}' -Value 'updated' -Encoding utf8`,
    `Add-Content -LiteralPath '${file}' -Value 'more'`,
  ]) {
    assert.equal(permissionDecision('allow-edits', write(command), undefined, scope, 'chat', true), 'allow', command);
    assert.equal(permissionDecision('ask', write(command), undefined, scope, 'chat', true), 'ask', command);
    assert.equal(permissionDecision('read-only', write(command), undefined, scope, 'executor', true), 'deny', command);
  }
  for (const target of ['relative.txt', path.join(root, '.git', 'config'), path.join(root, '.agents', 'skill.md'),
    path.join(root, 'docs', 'file.txt'), path.resolve(root, '..', 'outside.txt')]) {
    assert.equal(permissionDecision('allow-all', write(`Set-Content -LiteralPath '${target}' -Value 'text'`), undefined, scope, 'chat', true), 'deny', target);
  }
  for (const command of [
    `Set-Content -LiteralPath '${file}' -Value 'text'; npm test`,
    `Set-Content -LiteralPath '${file}' -Value (Get-Content source.txt)`,
    'npm test',
  ]) {
    assert.equal(permissionDecision('allow-all', write(command), undefined, scope, 'chat', true), 'deny', command);
  }
});

test('shell git writes are denied for every role and policy', () => {
  for (const role of [undefined, 'executor', 'analyst', 'code-fixer', 'librarian', 'planner']) {
    for (const policy of ['ask', 'allow-all', 'allow-edits', 'read-only'] as const) {
      for (const command of ['commit', 'push', 'merge', 'rebase', 'reset', 'checkout', 'switch', 'stash', 'tag new', 'cherry-pick', 'am', 'apply --index', 'add', 'pull', 'clean', 'branch new', 'custom-alias']) {
        for (const prefix of ['git ', 'git -C "some repo" ', 'cmd /c git ', '& "C:\\Program Files\\Git\\bin\\git.exe" --literal-pathspecs '])
          assert.equal(permissionDecision(policy, request('execute', prefix + command), undefined, undefined, role), 'deny', prefix + command);
      }
      for (const command of ['status', 'diff', 'log', 'show', 'blame', 'grep'])
        assert.equal(permissionDecision(policy, request('execute', 'git ' + command), undefined, undefined, role), policy === 'allow-all' ? 'allow' : policy === 'read-only' ? 'deny' : 'ask');
    }
  }
  assert.equal(permissionDecision('allow-all', { ...request('execute', 'Run command'), toolCall: { toolCallId: 't', kind: 'execute', rawInput: { command: 'git status && git commit -m x' } } }), 'deny');
  assert.equal(permissionDecision('allow-all', request('execute', 'powershell -Command "git commit -m x"')), 'deny');
  assert.equal(permissionDecision('allow-all', request('execute', 'git status && rm -rf test'), [rule('command', 'rm -rf', 'ask')]), 'ask');
  assert.equal(permissionDecision('allow-all', request('execute', 'git -c alias.x=commit x')), 'deny');
  assert.equal(permissionDecision('allow-all', request('execute', 'git diff --output=patch')), 'deny');
  assert.equal(permissionDecision('allow-all', { sessionId: 's', options: [], toolCall: { toolCallId: 't', kind: 'execute', title: 'mcp__plangent__git_action', rawInput: { command: 'git commit -m bad' } } }), 'deny');
  for (const command of ['git log --graph', 'git branch -a'])
    assert.equal(permissionDecision('ask', { sessionId: 's', options: [], toolCall: { toolCallId: 't', kind: 'execute', rawInput: { command } } }), 'allow');
  assert.equal(permissionDecision('ask', request('execute', 'git status && echo hi')), 'ask');
  assert.equal(permissionDecision('ask', request('execute', 'git status > file')), 'ask');
  assert.equal(permissionDecision('allow-all', request('edit', 'Document git commit')), 'allow');
});
test('with run_command available the agent own shell is refused, everything else is unchanged', () => {
  for (const policy of ['allow-all', 'allow-edits', 'ask'] as const) {
    assert.equal(permissionDecision(policy, request('execute', 'npm test'), undefined, undefined, 'chat', true), 'deny', policy);
    assert.equal(permissionDecision(policy, request('execute', 'rm -rf build'), undefined, undefined, 'chat', true), 'deny', policy);
    assert.equal(permissionDecision(policy, request('read', 'Read file'), undefined, undefined, 'chat', true), policy === 'ask' ? 'ask' : 'allow', policy);
    for (const role of ['chat', 'errand', 'executor']) {
      const edit: RequestPermissionRequest = { sessionId: 's', options: [], toolCall: { toolCallId: 'edit', kind: 'edit',
        locations: [{ path: 'src/file.ts' }], content: [{ type: 'diff', path: 'src/file.ts', oldText: 'before', newText: 'after' }] } };
      const scope = { writable: [path.resolve('repo')] };
      assert.equal(permissionDecision(policy, edit, undefined, scope, role, true), policy === 'ask' ? 'ask' : 'allow', role + ': ' + policy);
      assert.equal(permissionDecision('read-only', edit, undefined, scope, role, true), 'deny', role);
    }
  }
  assert.equal(permissionDecision('allow-all', { sessionId: 's', options: [], toolCall: { toolCallId: 't', kind: 'execute', rawInput: { command: 'git status' } } }, undefined, undefined, 'chat', true), 'allow');
  assert.equal(permissionDecision('allow-all', request('execute', 'npm test'), undefined, undefined, 'chat', false), 'allow');
});
test('plain file reads use the agent own shell even when run_command is available', () => {
  const run = (command: unknown, policy: 'ask' | 'read-only' = 'ask', redirect = true) =>
    permissionDecision(policy, { sessionId: 's', options: [], toolCall: { toolCallId: 't', kind: 'execute', rawInput: { command } } }, undefined, undefined, 'chat', redirect);
  for (const command of ['cat README.md', 'Get-Content -Raw "docs/a b.md"', 'rg -n "foo" server', 'ls -la src', 'type README.md',
    'rg -n "node-pty|pty-manager|process-tree" server scripts package.json docs electron',
    "Get-ChildItem -LiteralPath 'D:\\projects\\my\\pul\\pul-docs' -Depth 2 -Name",
    'Get-ChildItem -Path "server" -Depth 2 | Select-Object FullName',
    "Get-ChildItem -Path . -Recurse -File | Where-Object { $_.FullName -notmatch 'node_modules|\\.git' } | Select-Object -First 50 -ExpandProperty FullName",
    "Get-ChildItem -Path . -Exclude @('node_modules', '.git') -ErrorAction SilentlyContinue",
    'Get-ChildItem -Recurse -File | ForEach-Object { $_.FullName } | Select-Object -First 20',
    'Get-ChildItem -Path server -Depth 2 | Out-String -Width 200',
    'rg -n "foo|bar" server | head -n 20',
    'Select-String -Path client\\src\\**\\*, client\\tests\\* -Pattern "proxy|AgentProxy" -SimpleMatch:$false',
    'powershell.exe -NoProfile -Command "Get-Content README.md"', ['powershell.exe', '-Command', 'Get-Content README.md']]) {
    assert.equal(run(command), 'allow', String(command));
    assert.equal(run(command, 'read-only'), 'allow', String(command));
  }
  for (const command of ['cat a > b', 'cat a | sh', 'cat a | sort -o out.txt', 'cat a || echo hi',
    'Get-ChildItem | ForEach-Object { rm $_ }', 'Get-ChildItem | Where-Object { $_.Delete() }', 'rg "$(rm -rf /)" server', 'cat $(rm x)', 'cat a; rm b',
    'rg --pre ./run foo', 'tail -f log', 'Get-Content a -Wait',
    'cat $HOME/.ssh/id_rsa', 'Select-String -Path a -Pattern "x" -SimpleMatch:$env:SECRET',
    'Select-String -Path a -Pattern "x" -SimpleMatch:$false; rm b',
    'sed -i s/a/b/ file', 'npm test', 'powershell -Command "Remove-Item a"', 'cat a && npm test', '']) {
    assert.notEqual(run(command), 'allow', command);
    assert.notEqual(run(command, 'read-only'), 'allow', command);
  }
});

test('CommandLine rawInput (Antigravity) supports plain reads, read-only git and literal writes', () => {
  const root = process.cwd();
  const file = path.join(root, 'sample-agy.txt');
  const scope = { writable: [root] };
  const agyCall = (CommandLine: string, toolSummary = 'Shell task'): RequestPermissionRequest => ({
    sessionId: 's', options: [],
    toolCall: { toolCallId: 't', kind: 'execute', title: toolSummary, rawInput: { CommandLine, WaitMsBeforeAsync: 5000, toolSummary } },
  });
  assert.equal(permissionDecision('allow-all', agyCall("Get-ChildItem -LiteralPath 'D:\\projects\\my\\pul\\pul-docs' -Depth 2 -Name"), undefined, scope, 'chat', true), 'allow');
  assert.equal(permissionDecision('allow-all', agyCall('Get-ChildItem -Path "server" -Depth 2 | Select-Object FullName'), undefined, scope, 'chat', true), 'allow');
  assert.equal(permissionDecision('allow-all', agyCall('rg -n "foo|bar" server'), undefined, scope, 'chat', true), 'allow');
  assert.equal(permissionDecision('ask', agyCall('git status', 'Git status check'), undefined, scope, 'chat', true), 'allow');
  assert.equal(permissionDecision('read-only', agyCall('git log -n 25 --oneline', 'Recent git history'), undefined, scope, 'analyst', false), 'allow');
  assert.equal(permissionDecision('read-only', agyCall("Get-ChildItem -LiteralPath 'D:\\projects\\my\\pul\\pul-docs' -Depth 2 -Name", 'List git repository'), undefined, scope, 'analyst', false), 'allow');
  assert.equal(permissionDecision('read-only', agyCall('git remote -v', 'Inspect git remotes'), undefined, scope, 'analyst', false), 'allow');
  assert.equal(permissionDecision('read-only', agyCall('gh issue list --repo owner/repo --state all --limit 50', 'List GitHub issues'), undefined, scope, 'analyst', false), 'deny');
  assert.equal(permissionDecision('ask', agyCall('git grep -n "core/settings" server/', 'Search settings'), undefined, scope, 'chat', true), 'allow');
  assert.equal(permissionDecision('ask', agyCall('git grep -n "foo|bar" server/', 'Search files'), undefined, scope, 'chat', true), 'allow');
  assert.equal(permissionDecision('ask', agyCall('Select-String -Path client\\src\\**\\*, client\\tests\\* -Pattern "proxy|AgentProxy" -SimpleMatch:$false', 'Search proxy'), undefined, scope, 'chat', true), 'allow');
  assert.equal(permissionDecision('allow-edits', agyCall(`Set-Content -LiteralPath '${file}' -Value 'ok'`), undefined, scope, 'chat', true), 'allow');
  assert.equal(permissionDecision('allow-all', agyCall('npm test', 'Run tests'), undefined, scope, 'chat', true), 'deny');
  assert.equal(permissionDecision('allow-all', agyCall('git grep -n foo | sh', 'Search'), undefined, scope, 'chat', true), 'deny');
});

test('commandBriefing explains read-only shell limits and lazy Plangent MCP invocation', () => {
  const readOnly = commandBriefing({ policy: 'read-only' } as Parameters<typeof commandBriefing>[0]);
  assert.match(readOnly, /This session is read-only/);
  assert.match(readOnly, /call_mcp_tool/);
  assert.match(readOnly, /"plangent" MCP server/);
  const writable = commandBriefing({ policy: 'allow-all' } as Parameters<typeof commandBriefing>[0]);
  assert.doesNotMatch(writable, /This session is read-only/);
  assert.match(writable, /call_mcp_tool/);
  assert.match(readOnly, /\[src\/app\.ts:42\]\(src\/app\.ts#L42\)/);
  assert.match(readOnly, /open in the code panel/);
  assert.match(readOnly, /open in the browser/);
});
