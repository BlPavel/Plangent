# Server agents

Agent persistence and processes live in Rust: `plangent-settings` owns the
agent catalog, presets and proxy settings; `plangent-agents` owns session
storage, the ACP adapter pool and transport, the proxy gateway, CLI/install
management and subscription limits. Node keeps thin adapters
(`infrastructure/settings/adapter.ts`, `infrastructure/agents/adapter.ts`),
the role/briefing/permission host in `core/agents/sessions/host.ts` and the
public `core/settings` and `core/agents` facades. Consumers import those
facades, not the native addon directly.

Deleting an agent soft-deletes its catalog record (`deleted_at`) and clears
project defaults and cached ACP options. Deleted agents are excluded from reads,
selection and new launches, including old chats. Existing sessions and events
remain; session metadata keeps `deletedAgentName` for history labels. Switching
the chat to an available agent clears that label and retains the conversation.
If cleanup fails after soft-deletion, retrying deletion resumes the cleanup.
The internal deleted name is suffixed with its id to allow a replacement with
the same display name. Built-in agents are not reseeded over deleted records.
Deletion locks launches/probes, refuses active turns, loading sessions, queued
prompts and permission requests with HTTP 409, and closes idle sessions first.

## Agent proxy

The global proxy lives in `core/settings/agent-proxy.ts`; `Agent.use_proxy`
selects it per agent (off for existing and new agents). Credentials are encrypted
with the configured secret vault and never returned by the settings API. The
address accepts HTTP, HTTPS, SOCKS5 and SOCKS5h; an optional PEM CA augments trust
for the HTTPS connection to the proxy. TLS verification remains enabled.

`plangent-agents/src/proxy/` runs an authenticated loopback HTTP/CONNECT gateway
through the same Node facade. It dials only the configured upstream, with no
direct fallback. SOCKS5 resolves provider hostnames remotely. Adapters receive
only temporary local credentials; corporate credentials stay in the server. The
gateway supports streaming and CONNECT tunnels, including TLS/WebSocket traffic.
Saving proxy settings closes existing tunnels; clearing the address blocks
selected agents. A proxied launch also installs the saved upstream into the
gateway when it has none yet, before handing the loopback URL to the agent, so a
proxy stored before an application restart is active while existing routes and
tunnels stay untouched.

`resolvedAgentEnv` in `plangent-agents` applies this route after host, agent, project and workspace
environment layers, replacing both cases of proxy variables and inherited
`NO_PROXY` exceptions. Only loopback bypasses the proxy for Plangent MCP. Claude
also receives these values in programmatic settings, above user/project settings.
The same resolver covers sessions, options probes and usage-limit CLI launches.
The switch closes idle sessions before changing their route and refuses changes
during an active turn or options probe. The adapter pool separates environments.
Codex's adapter session config disables alternative system-proxy/PAC features;
Claude is also configured to resolve target hostnames through the proxy.

Shell commands through `run_command`, terminals, Git, agent installation updates
and other application integrations keep their own network environment. Installing
an adapter during a proxied launch inherits that launch's proxy environment.

This is application routing for clients that honor their proxy settings, not an
OS sandbox for arbitrary code. Codex and Claude native runtime smoke tests use
fake credentials and local APIs; opt in with `PLANGENT_PROXY_CLI_TESTS=1` when
their adapters are installed under `data/adapters/` (Claude smoke path: Windows).

Transport tests cover HTTP/HTTPS, CA verification, authenticated SOCKS5, streaming,
unavailable/auth-rejecting proxies, credential isolation and closing old tunnels.

On every platform, the saved preset update commands for Codex, Claude,
Qwen and OpenCode install the CLI with npm under `data/agent-cli` (inside
Plangent's user data in the desktop build). Plangent puts that directory's
platform bin folders first on its default PATH (`bin` on POSIX, the prefix and
its `bin` on Windows) so subsequent launches use the installed CLI. Agent and
project PATH overrides still apply. Custom update commands run as configured.
Pinned ACP adapters are installed separately by version under `data/adapters`;
other agent records and open sessions can continue using earlier versions.

A missing launch command does not have to be installed by hand. When the agent's
`update_command` is a plain `npm install -g <package>`, the agent screen offers
«Установить», and a new chat offers the same before its first turn. The app
setting `agent_cli_install` controls the behaviour: `ask` (default) confirms
first, `auto` installs immediately and `never` only shows the manual command.
Installation uses `installAgentCli` without a shell, into `data/agent-cli`;
arbitrary update commands are never run automatically. Missing Node/npm, or a
preset without an npm source, is reported with the command to run manually.
Installing does not authenticate the agent: subscription CLIs still need their
own interactive login. After an install the cached ACP options are cleared.

Agent presets use the shared `AgentPreset` contract. Optional `env` defaults
are copied into the settings form when a preset is applied; credentials in
shipped presets stay empty. Applying a preset clears model/effort overrides
from the previous adapter.

The `claude-api` preset connects an Anthropic-compatible API through the
Claude ACP adapter. Its default `ANTHROPIC_BASE_URL` is
`https://api.anthropic.com`; `command` and `update_command` stay empty so no
Claude CLI login or account usage is required. Put the provider key in
`ANTHROPIC_AUTH_TOKEN` or `ANTHROPIC_API_KEY` (leave `CLAUDE_CODE_OAUTH_TOKEN`
and the unused key empty). Optional model and context overrides use the same
Claude Code environment variables: `ANTHROPIC_MODEL`,
`ANTHROPIC_DEFAULT_OPUS_MODEL`, `ANTHROPIC_DEFAULT_SONNET_MODEL`,
`ANTHROPIC_DEFAULT_HAIKU_MODEL`, `ANTHROPIC_DEFAULT_FABLE_MODEL`,
`CLAUDE_CODE_SUBAGENT_MODEL`, `CLAUDE_CODE_AUTO_COMPACT_WINDOW`,
`CLAUDE_CODE_MAX_CONTEXT_TOKENS`, `CLAUDE_CODE_EFFORT_LEVEL` and
`API_TIMEOUT_MS`. Provider-specific model mappings and context caps from the
provider documentation go into these variables; Plangent does not ship
provider-specific presets.

The `deepseek` preset uses the same Claude ACP adapter with DeepSeek's
Anthropic-compatible endpoint and model environment variables, including its
background/subagent models. The model id stays `deepseek-flash`
(`deepseek-flash[1m]` for the 1M context window): DeepSeek serves newer model
versions such as V4.1-Flash-1214 through this alias without an API change. Its
`command` stays empty so Claude account usage is not displayed as DeepSeek
usage. Set `ANTHROPIC_AUTH_TOKEN` in the agent's environment to a DeepSeek API
key before starting a conversation.

Gemini (Antigravity) uses `agy acp --process-per-session` for stdio ACP and
session-scoped HTTP MCP servers. Install Antigravity CLI using Google's installer
and sign in with `agy acp --login`. The CLI reports the available models and
thinking levels for the signed-in account. Library instructions use `AGENTS.md`
(global: `~/.gemini/AGENTS.md`), and skills and commands export as skills under
`.agents/skills` (global: `~/.gemini/config/skills`). See the
[Antigravity ACP guide](https://antigravity.google/docs/ide/extensions/acp).

Qwen Code uses its native stdio ACP mode, `qwen --acp`. The `qwen` preset
provides `npm install -g @qwen-code/qwen-code@latest` as its install/update
command. Install the CLI and configure authentication by running `qwen`
interactively before checking or launching the agent in Plangent. The preset
does not override the CLI's saved provider, model or credentials. Library
instructions use `QWEN.md` (global: `~/.qwen/QWEN.md`); skills and commands
export as skills under `.qwen/skills` (global: `~/.qwen/skills`).
References: [Qwen ACP setup](https://qwenlm.github.io/qwen-code-docs/en/users/integration-jetbrains/),
[authentication](https://qwenlm.github.io/qwen-code-docs/en/users/configuration/auth/),
[skills](https://qwenlm.github.io/qwen-code-docs/en/users/features/skills/).

OpenCode uses its native stdio ACP mode, `opencode acp`. The `opencode` preset
installs `@opencode/cli` (use `opencode-ai` for OpenCode 1.x). Install the CLI
and run `opencode auth login` interactively before checking or launching the
agent; provider credentials stay in `~/.local/share/opencode/auth.json` and are
not copied into Plangent. Subscription usage comes from OpenCode's own account
endpoint via `opencode api get /api/experimental/usage/limits`: the Go rolling
(5 hours), weekly and monthly meters are shown when the Console workspace is
signed in and has Go; Console budgets are not shown. Library instructions use
`AGENTS.md` (global: `~/.config/opencode/AGENTS.md`); skills and commands export
under `.opencode/skills` and `.opencode/commands` (global:
`~/.config/opencode/skills`, `~/.config/opencode/commands`).
References: [ACP](https://opencode.ai/docs/cli/acp/),
[rules](https://opencode.ai/docs/rules/),
[skills](https://opencode.ai/docs/skills/),
[commands](https://opencode.ai/docs/commands/).

Use `selectAgent` and the settings resolver for agent choice.
`createAgentSession` translates mode/config preferences; `runAgentWork`
starts or prompts a session through the Rust `Agents` facade and records
delivery failures. Register `waitForAgentTurn` before launch and dispose its
listeners. Use the shared one-shot helper instead of creating another adapter
launcher.

Roles select instructions and [MCP](mcp.md) tools; read-only policy restricts
writes. Session permissions check shell/file access. Agents may read Git state,
but writing Git operations go through Plangent's checked tools and
[Git workflows](git.md), never shell commands. Chat Git actions are available
in ordinary projects. The chat's Git button approves every `git_action` for the
message's turn. Without that permission, each Git action asks for approval.

Each turn includes shell and Git guidance based on the MCP tools available to
the session, including ordinary chats, errands and plan execution.
The guidance tells the agent to recover from tool selection and argument errors
and to report blockers when an operation cannot proceed.
It also asks agents to reference project files and line locations as Markdown
links with project-relative paths and optional `#L12` anchors instead of bare
paths or inline code. The client opens these links in the code panel; ordinary
web links remain external and open in the browser.
If the adapter ends without a reply (including an adapter-side `cancelled` or
`refusal` stop when the developer did not cancel) immediately after a native
shell routing refusal, a Git routing refusal, a read-only/policy/hook denial, an
interrupted parallel tool batch, a recognized permission failure or an unknown
Plangent tool name, Plangent sends an internal follow-up in the active turn (up
to four bounded recoveries per turn when the agent makes progress between
refusals, stopping after a zero-progress retry). It directs the agent to use the
permitted tool for a routing refusal (clarifying it was automatic routing rather
than a developer cancellation and to re-run interrupted read/search calls),
check the advertised tool name for a name error, or skip an operation denied by
the permission check. For unfinished work sessions (`executor`, `errand`,
`code-fixer`), if an adapter hid an ACP routing refusal behind a generic user-
declined message and the agent stopped without calling the Plangent tool,
Plangent sends one routing clarification follow-up before ending the turn. If
the adapter again ends silently at a tool failure, the chat displays a notice.
Cancelling the turn suppresses the follow-up.
The adapter receives the working directory and file permissions separately.
External references enter the prompt only through explicit `@key` mentions.
Role and task briefings still
accompany the first message and are resent when conversation context is restored.

Agents run shell commands through the Plangent MCP tool `run_command`
(`sessions/shell-commands.ts`), not their own shell. Once a session has the
tool, permission evaluation refuses the agent's native `execute` calls with a
pointer to the tool, except a single read-only `git` command and one plain file
read, listing or search (`isPlainReadCommand`: `cat`, `Get-Content`, `ls`, `rg`
and similar, optionally with literal PowerShell arrays and pure read-only pipe
filters such as `Select-Object`, `Out-String`,
validated pure `Where-Object` predicates, read-only `ForEach-Object` property
projections or `head`, without operators, file redirection, expansion or options
that run or follow anything). Writable sessions can also use a single literal PowerShell
`Set-Content`, `Add-Content` or `New-Item -ItemType File` command. The target
must use an absolute path under a writable root with an existing parent. The
policy checks both the supplied path and the resolved parent, excludes
protected project directories, and rejects existing links as file targets. The
ask policy still requires approval. Agents without a native read tool read
files that way, in any policy. The tool applies the session policy like a
native command: every policy except `allow-all` asks the developer, read-only
refuses. The folder must lie inside the session's folders. The agent marks a
command `heavy` (default) or light. Heavy commands take one of a limited number
of slots shared by all sessions, first come first served and held in memory by
the single process-wide `plangent-commands` facade; the limit is the app
setting `command_slots`, and empty means a quarter of the cores, at least two.
The command runs through the platform shell from the requested `cwd`, with
project/workspace environment overrides and without the developer UI token
(`PLANGENT_UI_TOKEN`; the legacy `VITE_PLANGENT_UI_TOKEN` is also stripped).
On Windows the runner uses `cmd.exe`, so PowerShell cmdlets such as `Remove-Item`
need an explicit `powershell.exe -NoProfile -NonInteractive -Command` invocation.
Command timeout defaults to 20
minutes and is at most one hour; a queued command waits up to the larger of 10
minutes and its own timeout. The run timeout starts after the slot is acquired.
Cancelling the turn or closing the MCP request (for example, an adapter timeout
or disconnect) cancels the command and releases its slot. Output is cleaned and
shortened by the native runner, keeping the start and the end; the full log
stays in a temporary file for `command_output` and is readable only by its
owning session. Queue timeout, run timeout and cancellation are separate result
statuses, not exit codes. File reads and edits use the agent's native file tools
under the session's file permissions; command redirection does not require a
read-only sandbox and does not put file operations in the command queue. ACP
`terminal` is not used: the Claude and Codex adapters never call it.

Permission and filesystem checks are pure functions of the native
`server/plangent-commands/` crate, called through
`infrastructure/commands/adapter.ts`. `core/agents/sessions/permissions.ts` and
`shell-commands.ts` keep their public functions and request the project's
effective rules for every operation; confirmations, approval cards and the
`AbortSignal` binding remain in Node.js. The native evaluator applies system
invariants (no writing Git in shell, protected `.git`/`.agents`/`.codex`/`.aws`
paths for writes and arbitrary shell commands — while plain reads still allow
reading exported skills under `.agents`/`.codex` like native reads — `FolderScope`,
role and read-only policy), then restriction rules, then
the native `execute` redirect to `run_command`, then the session policy.
Restriction rules win over automatic allows: matching `deny` rules refuse
immediately, and matching `ask` rules ask the developer even in `allow-all`.
When the developer rejects an `ask` restriction, matching operations for the
same rule are refused for the rest of the current turn without another
approval card, with a denial reason that tells the agent not to retry or switch
tools.
Commands are matched by case-insensitive substring or regular expression; file
rules are glob masks resolved against the session root and the actual command
`cwd`, with existing path ancestors resolved through links so symlinks and
junctions cannot escape the scope. The session root is passed separately from
the writable folders, so a private MR review still resolves rules such as
`secrets/**` against its review worktree even though it has no writable roots.
Recursive search scopes are checked for intersection with read rules before any
automatic allow, and redirection targets extracted from arbitrary shell commands
are checked independently of whether the file name has an extension. Shell
commands are also inspected for path arguments and checked against both
`read_file` and `write_file` rules.

Conflict-resolver sessions may edit any file inside their worktree, not only
the conflicted files: completing a merge or rebase can require updating imports,
call sites, types or tests in non-conflicted files. Their writes stay inside the
worktree scope and are still subject to restriction rules and protected paths;
deleting or moving files, writing through shell commands, running other shell
commands and any Git writes remain refused. Plangent validates the agent's file
reports, stages or resolves sides on the developer's request, and continues or
aborts the operation itself; with `conflict_mode=auto` it applies `resolved`
reports and continues, pausing on `question`, `recommend`, `failed` or errors.

Restriction rules are managed by the developer only at three levels in the
settings API and UI: `global`, `group` and `project`, inherited
`global → group → project` with project-level exclusion and atomic detach into
a project copy. Each rule has a `command`, `read_file` or `write_file` kind, a
pattern, `substring`/`regex` (commands) or `glob` (files) match mode, an `ask`
or `deny` action, an enabled flag and a title. `plangent-settings` validates,
stores and resolves them in the `restriction_rules` table. A Node-owned
migration moves legacy project command patterns into project confirmation rules. The
HTTP routes `/api/settings/restrictions*` are guarded by `localOrigin` plus the
per-process `developerAuth`: the request must carry the
`X-Plangent-Developer-Token` header matching the server's `PLANGENT_UI_TOKEN`
(supplied by Electron or generated for the process). The Electron renderer
receives the token through the preload developer IPC channel
(`getDeveloperToken`). In `npm run electron:dev`, the launcher supplies the
same token to the backend and the Electron main process. In browser development,
the developer supplies the configured server token through the URL
fragment `#plangent-developer-token=<token>` (or kept in tab `sessionStorage`),
which is never sent to Vite or the API. `client/vite.config.ts` sets
`envPrefix: []`, so `VITE_*` values such as a developer token never appear in
resources served by the unauthenticated local Vite server. There are no MCP
tools for reading or changing saved restriction rules. The restriction librarian
can record proposals in its chat, with the scope fixed by the originating
settings page. The developer can edit a proposal and apply or reject it through
the token-protected settings API. Global restriction chats use a temporary
working folder without project files, references or project environment. The
developer token is removed from agent environments and shell commands. A matching rule's title is
shown in the approval card and denial reason; the rule pattern is never sent to
the agent or included in the permission event. Rules take effect for open
sessions on the next operation without a restart.

ACP filesystem access is intercepted through the standard `clientCapabilities.fs`
handshake: the Rust ACP transport in `plangent-agents` advertises
`fs.readTextFile` and `fs.writeTextFile` when callbacks are supplied and handles
`fs/read_text_file` / `fs/write_text_file`; its adapter pool routes both by ACP
session id to the owning chat or rejects an unknown or released session with an
access-denied error. `core/agents/sessions/host.ts` resolves the requested link
chain once, evaluates that physical target with `evaluateFsOperation` against
the session scope and current effective rules, and serves the same physical
target for reads (including `line`/`limit`) and writes; swapping a symlink while
approval is pending cannot redirect an approved operation to another file. `ask`
shows the same developer approval card and `deny` returns an access-denied error.
Native harness tools that can run without an ACP approval callback are gated
by a shared local `PreToolUse` endpoint (`POST /mcp/native-tool`, bearer token
scoped to the server process; `codex-restriction-hook.cjs`). The endpoint
resolves the Plangent chat from the harness session id (or an explicit
`/mcp/native-tool/:sessionId` route for single-session harnesses), maps the
tool call with `native-tool-policy.ts` to the same shell/read/write/search/edit
shape as ACP requests, evaluates the current effective rules, waits for a
developer approval on `ask`, and blocks on `deny` or any failed check.
`native-tool-hook.ts` installs that gate per harness:

- Claude Code, DeepSeek, GLM and Kimi (the `claude-agent-acp` family) receive
  a `PreToolUse` hook in programmatic settings and forwarded file deny rules in
  `permissions.deny`. Hook-approved calls are recognized by the ACP permission
  path so the developer is asked once. Purpose-built sessions without a hook
  keep SDK `permissions.ask` fallback rules for built-in reads, searches,
  writes and shell tools.
- Codex receives a `CODEX_CONFIG` `PreToolUse` hook covering shell commands,
  patches, `view_image`, `write_stdin` and other tools; Plangent verifies and
  trusts its generated hook through `_codex/hooks/list` and
  `_codex/hooks/trust` before opening the session and blocks if it cannot.
- Qwen Code receives the same hook through a session-local system settings
  file (`QWEN_CODE_SYSTEM_SETTINGS_PATH`).
- Antigravity receives a session-local `config/hooks.json` through its
  `--gemini-dir` launch copy under `data/antigravity/<session-id>`, preserving
  the user's settings and hooks. Antigravity stores its conversations inside
  that directory, so the copy persists across process restarts and idle stops
  and is removed when the Plangent session is deleted or switched to another
  agent.
- OpenCode receives a session-local `OPENCODE_CONFIG_CONTENT` permission
  ruleset that asks for every tool action, routing its native tools through
  ACP permission requests. Plangent's own MCP tools (`plangent_*`) are allowed
  after the catch-all ask rule: OpenCode Code Mode reports permission requests
  for nested tools under the outer `execute` tool call, where the ACP
  permission path cannot recognize them, while the MCP server itself enforces
  the session role and policy.

Other adapters and tools rely on permission requests or filesystem callbacks
before accessing local files; an adapter operation that bypasses both ACP and
any supported harness hook is outside Plangent's interception boundary. The
opt-in Claude smoke test `PLANGENT_RESTRICTION_CLI_TESTS=1` (with the adapter
installed under `data/adapters/`) verifies that a `deny` rule on `.env`
physically blocks the built-in `Read` tool on the SDK side: it requires a
`Read` tool-call attempt and a failed tool result from Claude's own permission
rule (`permission-rule`), not merely a refusal text or a Plangent ACP denial.

New-session pickers leave the mode automatic unless the developer explicitly selects one.
An empty mode is not a saved preference: the server selects a compatible mode from the
session's policy (workspace writes for allow-edits/allow-all when available). The mode
reported by an options probe must not become an implicit read-only preference. Explicit
read-only/discussion choices remain effective for ordinary chats and errands. Existing
sessions keep their saved choices; change their mode explicitly when needed.

An errand's chat can change its agent (`POST /api/agent-sessions/:id/agent`,
`switchAgent`): between turns only. The old ACP session closes, `acp_session_id` and
the options the old agent reported are cleared, and the new agent starts at once;
the conversation goes to it with the next message through `needsContext`.

`plangent-agents` owns adapter processes, protocol transport, probes, shutdown
and the compatibility-keyed process pool. The pool shares a process for
compatible pinned Codex ACP 2.x (from 2.1.1) and Claude ACP 0.x (from 0.85.1)
launches, including provider presets using Claude ACP. Sharing additionally
requires advertised `session/close` support. Custom launchers and other adapters
remain isolated. The compatibility key includes the resolved command, arguments,
client version and the complete effective environment (including
project/workspace overrides and credentials), hashed in memory. Models, modes,
directories, MCP tokens and permissions remain session-scoped. Options probes
still use a short-lived isolated process.

The pool initializes once, routes notifications, permissions and filesystem
requests (`fs/read_text_file`, `fs/write_text_file`) by ACP session id, and
serializes session creation/loading; prompts in different chats remain
concurrent. Updates received before a new session's response are buffered and
delivered only to its returned id; unknown permission or filesystem requests
are denied.
Closing, switching or idling a chat releases only its session. The final owner
stops the whole process tree. A failed session close removes the process from
reuse but leaves siblings working until they release it. Process/transport
failure fails all affected chats and releases pending permissions; the next
message starts a new process and uses the existing session restoration rules.
When an adapter reports that a saved conversation is gone (`Resource not found`,
`no rollout found` or Antigravity's `Session not found`), Plangent starts a
fresh adapter session, records a notice and marks `needsContext` so the host
replays the chat history with the next message. There is no new limit or queue
for agent turns.

Adapter, probe, one-shot, limit and CLI processes resolve their command against
the supplied environment, trying executable extensions from `PATHEXT` before an
extensionless path on Windows so npm shell shims are not executed directly. On
Windows they are created with `CREATE_NO_WINDOW` (the former Node launcher's
`windowsHide: true`), so the packaged desktop app has no console window whose
closure would terminate an agent.

ACP notifications are stored as session events and broadcast to clients. The
adapters stream command output as `tool_call_update` chunks carrying
`_meta.terminal_output_delta`; a chat renders a tool call from its `tool_call`
and its final status/output update, so chunk-only updates are neither stored
nor broadcast. Any update with state or an unknown field is kept, so a future
adapter field costs the optimization, never data.

Completed executor, task-reviewer and plan-reviewer work uses a
one-minute idle deadline, including preflight and architecture/QA review.
Other idle sessions use five minutes. Active turns and pending permissions
must finish before shutdown. Non-resumable adapters are stopped too; a later
message starts a new conversation when session loading is unavailable.

`completeAgentWork` and `markAgentWorkFinished` (`core/work/completion.ts`)
record completed work for this policy. Idle-policy and session tests run through
`npm test`.

`complete_step` records completion once. Repeated calls after completed work have no
side effects and emit no completion card. Follow-up turns receive a reminder to
continue reading, editing and discussing without calling it again. Errands commit
completion after a successful turn; cancelled or failed completion turns may be retried.

Code fixer sessions with allow-edits or allow-all use an execution mode with workspace writes.
Their review picker leaves mode selection to the server. Ignore a saved read-only, plan or
discuss preference for these sessions: older clients inherited it from the option probe.
Explicit read-only policies and other session roles keep their mode preferences.
Review and fixer agents are configured separately: `review_agent_*` selects the read-only
reviewer, while `fixer_agent_*` selects the code fixer and `fixer_agent_policy` sets its
permissions (default `allow-all` / «Без вопросов», like queue steps). An unset fixer agent falls back to the review agent. Stored legacy
`review_agent_policy` values are read as `fixer_agent_policy`.

Queue execution uses its own inherited role settings, `queue_agent_*` (agent, model and
effort; global → group → project). The client preselects that agent and its model/effort
in the queue builder when steps are added; without a configured queue agent it keeps the
project/group default agent. Already queued steps keep the agent chosen on the step. The
queue orchestrator keeps its separate `orchestrator_agent_*` settings, `orchestrator_enabled`
switch and the `queue-orchestrator-instruction` text, collected with the queue execution
agent on the settings page «Очередь».

The queue orchestrator owns a developer-facing chat for the unfinished run (running, paused
or stopped), keeping the same chat across stop/start; it is archived only when the run
finishes. When enabled, executor questions and errors go through the orchestrator; a serious
proposal waits for the developer in the orchestrator chat (`orchestrator_waiting`). A
developer message there resumes the waiting incident as a human-decided turn, and terminal
supervisor tools apply the decision to the step. When the orchestrator is disabled, out of
interventions or fails, questions fall back to the executor chat where they arose.

Deviations are informational and never block the queue. `request_deviation` asks the active
orchestrator to allow a departure (without an active orchestrator the executor records it);
the journal stores who proposed and decided it, including explicit human decisions.
Developers can acknowledge a deviation, discuss it in the responsible chat, or dispute it
(`disputed`, with what to redo). While the queue runs or pauses, a dispute is handed to the
orchestrator (or directly to the executor when the orchestrator is disabled), which can pass
the fix request with `send_deviation_fix`; the executor reports `report_deviation_fix` as
`fixed` or `cannot_fix` (the card then asks for a human decision). A finished queue turns
discussions into plain developer threads on the card. Obsolete deviations are closed as
`superseded` with a reason by `resolve_deviation` (or an executor without an orchestrator),
and plan edits supersede deviations attached to rewritten or removed steps. History is kept.
