# Server architecture

The server in `server/` is a modular monolith. `index.ts` assembles the
application; `core-services.ts` wires callbacks between domains.

`common/library-registry.ts` provides pure executable library policy to both
applications. It imports contract types only and contains no server dependencies.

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
- `settings/`: application/git settings, agent choices and level resolution.
- `projects/`: projects, groups, workspace roots, explicit references, remote URLs and documentation `sources/`.
- `library/`: items, levels, synchronization, proposals and built-in texts.
- `agents/`: `catalog/`, `sessions/`, selection, launch, turn waiting and one-shot work.
- `tasks/`: tasks, moves and task files.
- `workspaces/`: task working folders and recovery.
- `git/`: `repo/`, `commits/`, `hosts/`, `merge-requests/`, `conflicts/`, `finish/`.
  Git workflows keep their application checks and queues here; every Git command
  goes through `infrastructure/git/adapter.ts`.
- `preparation/`: analysis, materials, plans and preparation prompts.
- `execution/`: orchestrator, queue and step context.
- `review/`: shared `kernel/` and `code/`, `plan/`, `branch/` workflows.
- `work/`: errands, task chat, work launch and state.
- `commands/`: auto-discovered project launch commands (package scripts, mise tasks,
  manifests). Implemented in Node for now; it is to move into the future Rust
  commands module while keeping the `DiscoveredCommand` contract and route.
- `terminals/`: terminal domain lifecycle.

Delivery lives in `api/http/` (including `routes/`, `typed-route.ts` and
`local-origin.ts`), `api/ws/` and `api/mcp/`.
Infrastructure owns `db/` (connection, transactions, ordered `migrations/` and
per-domain `repositories/`), `git/`, `code-hosts/`, `http-client/` (re-exports
of the native helpers), `integrations/` (the native integrations adapter),
`native/` (addon loading), `acp/`, `docs-sources/`, `secrets/`, `files/`,
`agent-proxy/` and `terminal/`.
Integration tests live in `server/tests/<domain>/`; `tests/support/` provides
isolated databases, Git repositories and the mock ACP agent.
Client tests live in `client/tests/`. `scripts/` owns build/runtime setup,
route checking and ESLint boundary rules.

## Rust modules

The server moves to Rust module by module. A module owns its domain entirely and
exposes a typed public API; the Node.js server keeps routes, roles,
confirmations, database migrations and UI contracts.

Local Cargo dependencies follow three levels; `npm run check:rust`
(`scripts/check-rust.cjs`) enforces the rule for every dependency kind,
including dev, build and optional ones:

- Level 0 — `server/plangent-platform/`, the platform crate: no local
  dependencies and no domain logic. `db` defines the shared `DbError` and
  `db::sqlite::SqliteDatabase`, a `rusqlite` (bundled SQLite) connection with
  `WAL`, `foreign_keys` and `busy_timeout`, serialized access,
  savepoint-nested transactions and an explicit `close()` that releases the OS
  file handle. `secrets` defines the `SecretVault` trait with the Rust
  `DevFileVault` (`.dev-secret-key`) and `InMemoryVault`; ciphertexts are
  binary-compatible with `infrastructure/secrets/` (`plangent-v1:<kind>`). A
  later `db::postgres` joins next to `db::sqlite` without touching the domains.
  Alongside it, `server/plangent-utils/` is a lightweight Level 0 crate with
  shared OS detection (`os`) and path containment/normalization utilities
  (`paths`) for domains that need neither the database nor secret storage.
- Level 1 — the domain crates `server/plangent-files/`, `server/plangent-git/`,
  `server/plangent-terminals/` and `server/plangent-integrations/`. Each may depend
  locally only on Level 0 crates (`plangent-platform`, `plangent-utils`);
  domain ↔ domain links are forbidden.
- Level 2 — `server/plangent-node/`, the shared Node-API module
  (`server/native/plangent-node.node`, loaded by `infrastructure/native/addon.ts`).
  It converts the requests, results and errors of every section across the
  boundary, carries progress and cancellation, and hosts what only the
  composition level may know: the JS secret-vault bridge (synchronous and
  threadsafe callbacks) and cross-domain checks such as `ProjectsUsageChecker`.

Database domains use one crate layout — the template for the next domains
(`settings`, `projects`, `tasks`, `library`): `lib.rs` (re-exports), `api.rs`
(the facade assembling the services over caller-provided database, vault,
usage checker and transport), `models/` (data types and errors only),
`services/` (business rules), `repositories/` (a DBMS-neutral trait; `sqlite.rs`
is the only file with SQL) and — only in domains that make external HTTP calls —
`http/` (transport, cookies and response rules).

- `server/plangent-git/` — the Git module. It runs the Git CLI, parses output,
  serializes checkout writes and network operations, redacts diagnostics and
  keeps conflict, worktree and repository state. Its consumers call the typed
  `Git` interfaces, never the CLI or Git metadata.
- `server/plangent-terminals/` — the terminals module: PTY sessions, event
  delivery and process trees behind the typed `Terminals` interfaces.
- `server/plangent-integrations/` — the integrations module: organizations,
  accounts, connections, encrypted login sessions, presets, validation and the
  authenticated HTTP client (`reqwest` with rustls and system roots, manual
  same-origin redirects, cookie isolation, cancellation). See
  [integrations](integrations.md).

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
