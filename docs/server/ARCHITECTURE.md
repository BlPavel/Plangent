# Server architecture

The server in `server/` is a modular monolith. `index.ts` assembles the
application; `core-services.ts` wires callbacks between domains.

`common/library-registry.ts` provides pure executable library policy to both
applications. It imports contract types only and contains no server dependencies.
The declarative rules of library item types (`scopes`, `singlePerLevel`, `text`)
live in `common/library-types.json`: the TypeScript registry reads it for the
client and Node, while `plangent-settings` embeds the same file with
`include_str!` for Rust validation and resolution.

| Layer | Responsibility | Allowed dependencies |
| --- | --- | --- |
| `api/` | HTTP routes, WebSocket delivery, MCP tools | core, models, contracts |
| `core/<domain>/` | Domain rules and workflows | earlier core public APIs, infrastructure, models |
| `infrastructure/` | Persistence, processes and external services | infrastructure, models |
| `models/` | Server types and contract re-exports | contracts |

Import another core module through its `index.ts`. Runtime dependencies follow
the order in `scripts/eslint-server-layers.mjs`; inject callbacks from the
composition root for collaboration in the opposite direction. Type-only imports
still use public APIs. Core accesses SQL only through its own
`infrastructure/db/repositories/<domain>/`; keep SQL and transactions there.
Infrastructure never imports core or API. No DI container is required.

Core modules:

- `shared/`: domain-independent helpers.
- `files/`: safe paths, reads, trees, search and watchers. `repository-state.ts` shares
  working-tree change snapshots of the Code screen's reads for roots under a recursive watcher
  (relevant workspace changes drop them; noise directories, `.plangent` service files and
  write-only Git metadata do not). They use the native changes-only read without branch and
  upstream queries, so tree levels stay fast while an agent edits files; checks before Git
  writes call `infrastructure/git` directly.
- `integrations/`: a thin facade over the Rust integrations domain; keeps the
  public functions for accounts, connections and authorization lifecycle.
- `settings/`: application/git settings, agent choices, level resolution and
  agent restriction rules. `library.ts` is the instruction and skill facade: reads,
  availability validation, resolution (`direct → group → global → built-in`),
  built-in defaults/protocols and the editor text state delegate to `NativeSettings`
  and `plangent-builtins`; mutations delegate to `NativeWorkflows` through
  `infrastructure/workflows/adapter.ts`, log `exclude_warnings` and broadcast
  `library_changed` after a committed change.
- `projects/`: projects, groups, workspace roots, explicit references, remote URLs and documentation `sources/`.
- `agents/`: `catalog/`, `sessions/`, selection, launch, turn waiting, one-shot work and
  the Node facade over the Rust chat service. `contexts.ts` configures the `NativeChat`
  bridge and registers the isolated Node contexts; domain owners register their own
  `prepareTurn` handlers through `registerChatContext` in `core-services.ts`.
  `sessions/code-fixer.ts` owns the code-fixer briefing.
- `tasks/`: tasks, moves and task files.
- `workspaces/`: task working folders and recovery.
- `git/`: `repo/`, `commits/`, `hosts/`, `merge-requests/`, `conflicts/`, `finish/`.
  Git workflows keep their application checks and queues here; every Git command
  goes through `infrastructure/git/adapter.ts`.
- `preparation/`: analysis, materials, plans and preparation prompts.
  `interview-instruction.ts` owns interview rounds, pending checks, focus and guidance;
  the interview text is resolved through `core/settings` with the built-in default as
  fallback.
- `execution/`: orchestrator, queue and step context.
- `review/`: shared `kernel/` and `code/`, `plan/`, `branch/` workflows.
  `review-workspace.ts` prepares and restores review-worktree instruction overlays through
  `infrastructure/agent-instructions/adapter.ts`, reading items from `core/settings`.
- `work/`: errands, task chat, work launch and state. `library-proposals.ts` owns proposal
  records, creation, rejection and atomic application; `applyProposal` delegates to
  `InstructionWorkflows::apply_library_proposal`, publishes the committed `stale` proposal
  before throwing `ProposalConflict` (409), and on `applied` logs warnings, broadcasts
  `library_changed` and publishes the updated proposal. `librarian-context.ts` supplies the
  librarian section briefing and tool context.
- `commands/`: thin facade over the Rust commands module for project launch commands.
  `listProjectLaunchCommands` resolves the main folder or workspace through
  `rootForWorkspace` and delegates to `listLaunchCommands` in the native adapter;
  the `LaunchCommand` contract and the HTTP route stay unchanged.
- `assistant/`: thin facade over `NativeAssistant` and `AssistantWorkflows`; lists
  Assistant agents, exposes proposals, applies them through the transactional workflow
  and broadcasts `settings_proposal` and `settings_changed`.
- `terminals/`: terminal domain lifecycle.

Delivery lives in `api/http/` (including `routes/`, `typed-route.ts` and
`local-origin.ts`), `api/ws/` and `api/mcp/`. Infrastructure owns `db/`
(connection, transactions, ordered `migrations/` and per-domain `repositories/`,
including `repositories/work/library-proposals.ts`), `git/`, `agent-instructions/`,
`agents/`, `code-hosts/`, `http-client/` (re-exports of the native helpers),
`integrations/`, `settings/` and `projects/` (the native domain adapters),
`workflows/adapter.ts` (the native workflows adapter), `commands/` (the native
adapter for the command runner, restriction engine and project launch-command
discovery), `native/` (addon loading), `acp/`, `docs-sources/`, `secrets/`,
`files/`, `agent-proxy/` and `terminal/`.
`infrastructure/agent-instructions/adapter.ts` is the single consumer of the native
`NativeAgentInstructions` class. `infrastructure/settings/adapter.ts` delegates reads,
validation and defaults to `NativeSettings` and cross-domain agent mutations to
`NativeWorkflows`. `infrastructure/workflows/adapter.ts` exposes instruction mutations,
proposal application and instruction synchronization from `NativeWorkflows`.

Integration tests live in `server/tests/<domain>/`; `tests/support/` provides
isolated databases, Git repositories and the mock ACP agent.
Client tests live in `client/tests/`. `scripts/` owns build/runtime setup,
route checking and ESLint boundary rules.

## Rust modules

The server moves to Rust module by module. A module owns its domain entirely and
exposes a typed public API; the Node.js server keeps routes, roles,
confirmations, database migrations and UI contracts.

### Five levels and horizontal DAG dependencies

Local Cargo dependencies follow five levels. `npm run check:rust`
(`scripts/check-rust.cjs`) checks `checkLocalDependencies`: every local
dependency of any kind, including dev, build and optional ones, must target a
crate whose level is less than or equal to the dependant's level. A Level 0
crate must have no local dependencies at all. Within one level the crate graph
must stay an acyclic DAG; Cargo guarantees that during dependency resolution.
Horizontal links inside Levels 1–3 are allowed and do not go through traits or
Node composition.

- **Level 0 — platform, utilities and static built-ins** (no local dependencies):
  - `server/plangent-platform/` — the platform crate: no domain logic. `db`
    defines the shared `DbError` and `db::sqlite::SqliteDatabase`, a `rusqlite`
    (bundled SQLite) connection with `WAL`, `foreign_keys` and `busy_timeout`,
    serialized access, savepoint-nested transactions and an explicit `close()`
    that releases the OS file handle. `secrets` defines the `SecretVault` trait
    with the Rust `DevFileVault` (`.dev-secret-key`) and `InMemoryVault`;
    ciphertexts are binary-compatible with `infrastructure/secrets/`
    (`plangent-v1:<kind>`). A later `db::postgres` joins next to `db::sqlite`
    without touching the domains.
  - `server/plangent-utils/` — lightweight helpers for shared OS detection (`os`),
    path containment/normalization (`paths`), `@key` slugification (`slugify`) and
    user regular-expression validation (`regex`).
  - `server/plangent-builtins/` — static built-in instruction texts and protocol
    constants compiled with `include_str!` from `.md` files: `BuiltinInstructionKind`,
    `default_instruction_text`, `default_instruction_text_by_type` (exact mapping of the
    text types; `None` for non-text types such as `skill`, `command`,
    `review-skill` and unknown identifiers), plus `PLAN_PROTOCOL_LOCKED`,
    `CODE_FIXER_PROTOCOL`, `REVIEW_SKILL_AUTHORING`, `PLAN_REVIEW_SKILL_AUTHORING`,
    `ARCHITECTURE_PROTOCOL`, `QA_PROTOCOL` and the architecture/QA review-skill
    authoring guides. It has no business logic, I/O or local dependencies.
- **Level 1 — base domains, runtimes and configs** (horizontal DAG links allowed;
  local dependencies only on Level 0 and other Level 1 crates):
  - `server/plangent-commands/` — the commands module with three independent
    submodules: `policy/` (pure permission and filesystem-operation evaluation over
    effective restriction rules passed with every request, shell command parsing for
    plain reads, read-only Git and plain writes, path-aware glob/substring/regex
    matching), `runner/` (the heavy-slot FIFO queue, command execution with
    timeout/cancellation and temporary full-output logs) and `launch/` (stateless
    project launch-command discovery into `LaunchCommand`: bounded BFS over project
    folders, twelve manifest providers, `mise` config and file tasks, JS-compatible
    key ordering, ranking and deduplication). It depends directly on
    `plangent-terminals` and uses `SystemProcessTree` without a DI trait.
  - `server/plangent-files/` — the read-only working-tree filesystem module
    (bounded reads, trees, search and watchers).
  - `server/plangent-git/` — the Git module. It runs the Git CLI, parses output,
    serializes checkout writes and network operations, redacts diagnostics and
    keeps conflict, worktree and repository state. Its consumers call the typed
    `Git` interfaces, never the CLI or Git metadata.
  - `server/plangent-integrations/` — the integrations module: organizations,
    accounts, connections, encrypted login sessions, presets, validation and the
    authenticated HTTP client (`reqwest` with rustls and system roots, manual
    same-origin redirects, cookie isolation, cancellation). See
    [integrations](integrations.md). It does not depend on `plangent-projects`;
    `unchecked::delete_connection_in_tx` is called by `ConnectionWorkflows`.
  - `server/plangent-projects/` — the projects module: the lifecycle of projects,
    groups and reference sources, managed group/source folders and group
    `README.md`, folder access roots for agents and Git inspection/cloning when
    creating a project. It directly depends on `plangent-git` and
    `plangent-integrations` (`Arc<Integrations>`, `Git`). Cross-domain validation
    and cross-domain mutations (validated `git_settings`, connection deletion) move
    to `plangent-workflows`; `Projects` keeps `clear_default_agent` and
    `is_connection_in_use_in_tx`, while project writes live in
    `plangent_projects::unchecked`. Node-provided `ActiveTasksCounter` and
    `DocsSourceHooks` remain Rust ↔ Node boundary ports.
  - `server/plangent-settings/` — the settings module: application settings,
    hierarchical Git settings, agent choices, the agent proxy and three-level
    (`global → group → project`) agent restriction rules (command, file read and
    file write rules with `ask`/`deny` actions, project-level exclusion and atomic
    detach). It owns the agent catalog and presets and the instruction library:
    metadata, stored text content, agent overrides, type validation from
    `common/library-types.json`, resolution `direct → group → global →
    plangent-builtins` and code/material review skill resolution. Instructions are
    stored in SQLite only; the crate performs no file I/O. `Settings` takes
    `Arc<Projects>` directly and `Arc<dyn SecretVault>`. Cross-domain catalog
    mutations (`update_agent`, `soft_delete_agent`, `finish_agent_deletion`,
    `save_agent_proxy`) and transactional instruction primitives live in
    `plangent_settings::unchecked` and are called only by Level 3 workflows.
  - `server/plangent-terminals/` — the terminals module: PTY sessions, event
    delivery and process trees behind the typed `Terminals` interfaces and
    `SystemProcessTree`.
  - `server/plangent-agents/` — the agent runtime module: the authenticated
    loopback proxy gateway, ACP client/adapter pool and probes, session storage
    and lifecycle, CLI/pinned adapter management and subscription limits. It is a
    pure runtime engine that knows nothing about Plangent tasks, roles or
    briefings; it depends directly on `plangent-settings` (`Arc<Settings>`) and
    `plangent-terminals` (`SystemProcessTree`). Only the Node boundary traits
    `ReviewSessionCleaner` and `SessionHostCallbacks` remain.
  - `server/plangent-agent-instructions/` — the agent instruction layout module
    without database access: it synchronizes `skill`, `command` and `main`
    instructions according to each agent's `LayoutProfile` (`SKILL.md` with YAML
    frontmatter, marker sections with preserved line endings, cleanup of
    `plangent-*` files and the `.git/info/exclude` block directly through
    `plangent-git`) and prepares/restores temporary workspace overlays. It depends
    locally on `plangent-utils` and `plangent-git`.
- **Level 2 — application domains** (horizontal DAG links allowed; local
  dependencies only on Levels 0–1 and on each other acyclically):
  - `server/plangent-chat/` — the shared chat runtime. `ChatService` owns the
    `context_key → ChatContext` registry, prompt dispatch/queueing, turn state,
    cancellation, permissions, snapshots and lifecycle; `agent_bridge.rs`
    implements `plangent_agents::SessionHostCallbacks`; `policy.rs` coordinates
    ACP/`PreToolUse`/filesystem authorization through `plangent-commands`
    (including `AllProjectsReadOnly` and `require_verified_fs_interception`);
    `message_builder.rs`, `recovery.rs` and `shell_execution.rs` own prompt
    assembly, bounded recovery and `run_command` integration. It depends directly
    on `plangent-agents`, `plangent-commands`, `plangent-settings` and
    `plangent-projects`, knows no domain role names and consumes domain behavior
    only through `ChatContext`, `ContextKeyResolver` and `ChatEventSink`.
  - `server/plangent-assistant/` — the Plangent Assistant domain: `help/`
    knowledge base access with path-traversal guards, safe inspection and
    redaction, settings proposals with snapshots/diff/cumulative planning and
    staleness checks, and `AssistantChatContext` (`FixedReadOnly`,
    `AllProjectsReadOnly`, verified interception). It registers its context
    directly in Rust and performs no cross-domain writes; applying proposals
    belongs to Level 3.
- **Level 3 — `server/plangent-workflows/`** — the cross-domain workflow layer over
  Levels 0–2. It exports independent compact services instead of a single God
  facade:
  - `InstructionWorkflows` owns instruction mutations (`save_library_item`,
    `apply_library_proposal`, `remove_library_item`, `set_library_override`) and
    synchronization (`sync_all_instructions`, `sync_excludes`,
    `sync_workspace_instructions`, `cleanup_agent_layout`, `resync_after_regroup`).
    Every mutation opens one `SqliteDatabase::in_transaction` (`BEGIN IMMEDIATE`),
    performs all reads/writes through `plangent_settings::unchecked::*_in_tx` on
    that transaction, projects files synchronously through
    `plangent-agent-instructions` before `COMMIT`, and restores files from its
    backup journal plus rolls back SQLite on any validation, database, projection
    or commit failure (restoration failures are attached to the original error).
    After a successful commit it updates `.git/info/exclude` best-effort per
    repository; partial failures become `exclude_warnings` in the committed
    `LibraryMutationResult` and never cancel the change. A stale proposal snapshot
    or `instruction_snapshot` is marked `stale` and committed separately, returning
    `ApplyLibraryProposalOutcome::Stale { proposal_id, reason }`; an applied
    proposal records `status = 'applied'` and `applied_item_id` in the same
    transaction. Transactional ports `WorkspaceRootsLookup` (Node `workspaces`
    table) and `LibraryProposalBridge` (Node-owned `library_proposals` table) stay
    temporary Rust ↔ Node boundary traits. `resync_after_regroup_in_tx` performs
    the regroup synchronization strictly inside a caller-supplied transaction and
    backup journal without reacquiring the SQLite mutex.
  - `AssistantWorkflows::apply_settings_proposal` applies one Assistant settings
    proposal atomically: pre-transaction guards (`prepare_agent_mutation` for
    `use_proxy`, `instructions.lock_write()` and workspace-root snapshot for
    `group_id`), one `BEGIN IMMEDIATE` transaction checking the stored snapshot
    for staleness, all writes through `*_in_tx` primitives (`plangent-settings`,
    `plangent-projects`, `plangent-assistant`), `resync_after_regroup_in_tx`
    before `COMMIT` with a shared file backup journal, and best-effort post-commit
    excludes, group README updates and agent cache refresh. Public contract errors
    of `Settings`/`Projects`/`plangent-assistant` stay mapped to their HTTP
    statuses.
  - `ConnectionWorkflows::delete_connection` opens one `BEGIN IMMEDIATE`
    transaction, checks `Projects::is_connection_in_use_in_tx`, then calls
    `plangent_integrations::unchecked::delete_connection_in_tx`, returning
    `409 Conflict` when a project still references the connection and preventing a
    race with `projects.connection_id` writes.
  - `ProjectWorkflows` validates `git_settings` through
    `Settings::validate_git_settings` before calling
    `plangent_projects::unchecked::{create_project, update_project,
    create_project_from_folder}`, and resynchronizes group instruction files when
    `group_id` changes.
  - `AgentWorkflows` coordinates `create_agent`, `update_agent`, `delete_agent` and
    `save_agent_proxy`. It holds `Agents::prepare_agent_mutation` across mutations
    that change proxy routing, cleans the previous `before_layout` files before
    re-syncing instructions, and marks deletion finished only after layout cleanup
    and `.git/info/exclude` synchronization both succeed so a failed deletion can
    be retried.
- **Level 4 — `server/plangent-node/`** — the shared Node-API module
  (`server/native/plangent-node.node`, loaded by `infrastructure/native/addon.ts`).
  It may depend on Levels 0–3. It converts requests, results and errors across the
  boundary, carries progress and cancellation, and hosts `NativeRuntime` composing
  the single `SqliteDatabase`, `SecretVault`, `Integrations`, `Projects`,
  `Settings`, `Agents`, `AgentInstructions`, `ChatService`, `Assistant` and the
  Level 3 workflow services over one shared connection. It exports `NativeSettings`,
  `NativeProjects`, `NativeWorkflows`, `NativeAgents`, `NativeAgentInstructions`,
  `NativeCommands`, `NativeChat`, `NativeAssistant`, `Git`, `Terminals`,
  `Integrations` and `Files`. The remaining temporary Rust ↔ Node bridges live
  here: `SqliteActiveTasksCounter`, `PrevalidatedDocsHooks`,
  `SqliteReviewSessionCleaner`, JS chat context bridges and MCP config, session
  event fan-out, `SqliteWorkspaceRootsLookup` and `SqliteLibraryProposalBridge`.
  Node keeps routes, roles, confirmation UI contracts, database migrations and the
  domain-owned context registrations (`registerChatContext` from the owning core
  module); the shared chat mechanics and Assistant domain run in Rust.

### Dependency injection rule

Internal Rust ↔ Rust DI traits are removed: there are no bridge traits between
Rust crates for single-domain composition. Cross-domain operations are either
direct Level 1 → Level 1 calls inside the horizontal DAG, direct calls to
Level 0 crates, or Level 3 workflow orchestration. Traits remain only for real
polymorphism (`SecretVault`, repository/HTTP/host interfaces) and for the
temporary Rust ↔ Node boundary ports listed above. Composition and process-wide
handles live only in `plangent-node`; Node adapters in `infrastructure/*/adapter.ts`
are the single entry points to those handles.

### Protection of `unchecked` modules

Narrow single-domain write primitives (`plangent_integrations::unchecked`,
`plangent_projects::unchecked`, `plangent_settings::unchecked`) are public for
Level 3 workflows and carry the contract that the caller must satisfy
cross-domain invariants before calling. Since `plangent-node` (Level 4) could
technically reference them, `scripts/check-rust.cjs` runs `checkUncheckedUsage`
immediately after `checkLocalDependencies` (both part of `npm run check:rust`).
It scans `.rs` files in every package whose level is not 3, rejects references or
imports of `::unchecked` / `unchecked::` / `use … unchecked`, and only permits
tests of the Level 1 crate that owns an `unchecked` module (`tests/` directories
and `#[cfg(test)]` items). Level 3 is the sole production caller of `unchecked`.

Database domains use one crate layout (`plangent-integrations`,
`plangent-settings`, `plangent-projects`): `lib.rs` (re-exports), `api.rs` (the
facade assembling services over caller-provided database, vault and transports),
`models/` (data types and errors only), `services/` (business rules),
`repositories/` (a DBMS-neutral trait; `sqlite.rs` is the only file with SQL),
`unchecked.rs` where cross-domain primitives are needed, and — only in domains
that make external HTTP calls — `http/` (transport, cookies and response rules).
`plangent-commands` is not a database domain: it has no `plangent-platform`
dependency, keeps no rules or project state, and splits its three independent
submodules.

Each section crosses into Node.js through exactly one adapter. For Git it is
`infrastructure/git/adapter.ts`: it loads the addon by the packaged path and
returns the shapes existing server callers already use, while
`infrastructure/git/operations.ts` keeps the server-facing helpers (validated
paths, queues of application scenarios, worktree and operation state) on top of
it. For terminals it is `infrastructure/terminal/adapter.ts`. For integrations
it is `infrastructure/integrations/adapter.ts`: it opens the native database only
after the Node-owned migrations, mirrors the active secret vault (native for
`dev-file` and `in-memory`, JS callbacks for Electron safeStorage), binds the
caller's `AbortSignal` to the native operation registry and restores
`IntegrationError`, `IntegrationHttpError` and `SecretVaultError`. The former
TypeScript domain shrank to thin facades over the adapter: `core/integrations/`
and the helpers left in `infrastructure/http-client/` keep the public names the
routes, projects, documentation sources and code hosts already import.

For settings it is `infrastructure/settings/adapter.ts`: it delegates app
settings, Git settings, agent selection, the agent proxy, restriction rules,
instruction reads/resolution and built-in defaults/protocols to `NativeSettings`
(and cross-domain agent mutations to `NativeWorkflows`) in the shared
`NativeRuntime` and restores the public error classes. For projects it is
`infrastructure/projects/adapter.ts`: it delegates the project lifecycle, access
roots and Git folder setup through `NativeWorkflows`/`NativeProjects`, passes the
synchronous Node `docs-sources` hooks per call and restores `ProjectError`,
`ExistingCloneError`, `GitOperationError` and `IntegrationError`. For
instructions it is `infrastructure/workflows/adapter.ts`: it delegates
`InstructionWorkflows` and `AgentWorkflows`/`ProjectWorkflows` mutations to
`NativeWorkflows`, decodes `LibraryMutationResult` with `exclude_warnings` and
distinguishes `applied` from committed `stale`. For instruction file layout it is
`infrastructure/agent-instructions/adapter.ts`, consuming
`NativeAgentInstructions`. For commands it is
`infrastructure/commands/adapter.ts`: the only caller of `NativeCommands`, it
converts requests and results to the Rust JSON contract, binds an `AbortSignal`
to `cancelCommand(operationId)` and restores native failures with their stable
`code` and `status`. It also exposes `listLaunchCommands(root)`, which passes
Node's default collation locale to `listLaunchCommands(root, locale)` for ordering
mise file tasks and decodes the `LaunchCommand[]` JSON returned by the crate's
`launch/` submodule. The process-wide commands facade shares the heavy-slot queue
and temporary logs across sessions; process-tree termination uses
`SystemProcessTree` directly from `plangent-terminals`. Session policy,
permission cards, `run_command`/`command_output` and recovery belong to
`plangent-chat` (`policy.rs`, `shell_execution.rs`, `recovery.rs`) over that
commands facade, while Node supplies only domain `ChatContext` profiles and
`prepareTurn`/`prepareCommand` handlers.

For chat it is `infrastructure/chat/adapter.ts`: it owns the single `NativeChat`
bridge, registers each Node `context_key` through `JsChatContextBridge`,
forwards events to `core/agents`/WebSockets/`core/feedback`, and resolves legacy
sessions with `ContextKeyResolver`. For the Assistant it is
`infrastructure/assistant/adapter.ts`: it configures MCP servers for the Rust
`AssistantChatContext`, lists agent compatibility through `NativeAssistant`, and
delegates proposal application to `NativeWorkflows`. The Assistant context itself
is registered directly in Rust in `plangent-node`'s runtime; Node never evaluates
its policy or turn state.

The former monolithic Node instruction-library module is dissolved. Its storage
and resolution moved to `plangent-settings` (SQLite), its built-in texts to
`plangent-builtins` (Level 0), its transactional mutations and file
synchronization to `plangent-workflows` (`InstructionWorkflows`), and its Node
parts to `core/settings/library.ts`, `core/work/library-proposals.ts`,
`core/work/librarian-context.ts`, `core/review/review-workspace.ts`,
`core/preparation/interview-instruction.ts` and
`core/agents/sessions/code-fixer.ts`. The one-time SQLite content backfill and
legacy plan-review conversion run from `server/infrastructure/db/migrations/025-library-content-sqlite.ts`
(called by `001-schema.ts`). See [Library](library.md).

Build the addon with `npm run build:native`; it is part of `dev`, `build`,
`test` and the Electron build.
`server/target/` and `server/native/` are generated and ignored by Git. See
[Git](git.md) for the module boundary and [testing](testing.md) for its tests.

Rules and verification:

- [Database](database.md): migrations and repositories.
- [Agents](agents.md): sessions, permissions and process lifetime.
- [MCP](mcp.md): registry and role authorization.
- [Library](library.md): instructions, skills, shared registry and save operations.
- [Reviews](review.md): shared kernel and domain workflows.
- [Git](git.md): repository operations and finishing work.
- [Integrations](integrations.md): connections, secrets and documentation sources.
- [Testing](testing.md): checks and isolated fixtures.
- [Common contract](../CONTRACTS.md): HTTP types and endpoint registration.

`npm run lint` enforces boundaries; `npm run typecheck` checks types,
`npm run check:routes` checks HTTP registrations, and `npm test` checks behavior.
