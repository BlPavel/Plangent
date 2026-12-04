# Server integrations

The integrations domain lives in the Rust crate `server/plangent-integrations`,
reached through the Node-API module `server/plangent-node` and the single
adapter `infrastructure/integrations/adapter.ts`. `core/integrations/` and the
helpers left in `infrastructure/http-client/` are thin facades: they keep the
public functions, types and error shapes the routes, projects, documentation
sources and code hosts already import, and delegate every rule and query to the
native domain. Public models never contain passwords, tokens or session
cookies.

Inside the crate, `services/` owns the rules — organizations, accounts,
connections, login and session lifecycle (`auth.rs`), authenticated requests
and connection checks (`requests.rs`), URL and `AuthConfig` validation, redaction
and the built-in presets. Storage goes through the DBMS-neutral
`IntegrationsRepository` trait; `repositories/sqlite.rs` is the only place with
SQL, so switching to another database later changes only that file and a new
platform driver. Whether a connection is used by a project is checked through
the `ConnectionUsageChecker` trait, implemented at the `plangent-node`
composition level, so the domain never reads another domain's table. Node keeps
the schema during the transition: the adapter calls `getDb()` before opening the
native database, and `closeDb()` closes the native file handle first through
`onDbClose`, so the data directory can be removed on Windows.

Presets are copied into settings; editing shipped presets does not rewrite
saved connections. Service roots are HTTP(S) origins; endpoints include any
installation context path. Add templates in
`server/plangent-integrations/src/services/presets.rs` using configuration
rather than provider branches.

Basic, form, auto and token authentication share encrypted secret storage.
Auto tries configured strategies; definite password rejection invalidates that
account and dependent sessions. Network/access errors do not invalidate it.
Token auth uses a configured header/prefix and the separate write-only password
endpoint: 401 invalidates the token, 403 does not. Never put secrets in presets,
URLs or public config; `redact` masks diagnostics. Management routes enforce
local origins.

`infrastructure/secrets/` still provides the Node-side vaults. Electron injects
safeStorage after startup and rejects unavailable/plaintext backends.
Development uses a local AES-GCM key file; tests use in-memory vaults. The
adapter mirrors the active vault into the addon: `dev-file` and `in-memory` run
natively, sharing the same key and the `plangent-v1` ciphertext format;
`SafeStorageVault` crosses the boundary through JS callbacks — synchronous for
`setPassword` and `storageStatus`, threadsafe from the Tokio pool for the
asynchronous HTTP calls. Foreign ciphertext requires replacement credentials.

The authenticated HTTP client lives in the crate's `http/`: `reqwest` with
rustls and the system root store, timeouts, at most ten redirects followed
manually and strictly within the connection's origin, cookie filtering for
`form` logins, and response rules for login detection. On the Node side,
`authenticatedRequest` binds the caller's `AbortSignal` to the addon's
operation registry: a cancelled request throws the caller's own `AbortError` and
never invalidates the account. Parallel requests to one connection share a
single login; changing the password or settings while a request runs ends it
with `configuration_changed` instead of corrupting the fresh account state.

`core/projects/sources/` owns source configuration, selection and sync lifecycle;
`infrastructure/docs-sources/` owns extraction, traversal, conversion and
publication. Add templates in `core/projects/sources/presets.ts`.
Configured endpoints, JSON paths and link patterns support provider-neutral APIs.
Missing children support means document-only selection; missing versions use
body hashes. Probe diagnoses settings without writing files.

Sources publish under `DATA_DIR/sources/<id>/` with stable Markdown paths,
indexes and a manifest. Agents receive local paths through explicit `@key`
references. Reject traversal and symlink ancestors. One job runs per source.
Cancellation/failed discovery preserves the previous snapshot; individual
download failures retain prior documents. Publication is atomic per file,
not across the snapshot. More than 500 downloads requires confirmation;
saved plans expire after ten minutes or settings/manifest changes.
WebSocket progress/status survives closing the view; startup resets interrupted jobs.

`infrastructure/code-hosts/` implements `models/code-host.ts`.
Host selection uses the project's connection, then its group's, then a unique
matching GitLab origin connection. Git CLI authentication is configured separately.

`npm test` covers integrations, sources and vaults through the server boundary;
`cargo test -p plangent-integrations` runs the domain's own tests against an
in-memory SQLite repository and a minimal local HTTP server.
`npm run test:integrations-ui` covers configuration and progress.
See the [user guide](../CONNECTIONS-USER-GUIDE.md) for setup and troubleshooting.
