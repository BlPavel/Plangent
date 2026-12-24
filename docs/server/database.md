# Server database

`infrastructure/db/schema.ts` lazily opens `DATA_DIR/plangent.db`, enables WAL,
foreign keys and `busy_timeout`, and runs migrations. `closeDb()` first runs the
registered `onDbClose` handlers — native modules release their own SQLite file
handle before `better-sqlite3` closes, so the data directory can be removed on
Windows — and releases it.
`inTransaction()` runs synchronous atomic work; nested calls use savepoints.

Ordered files live in `infrastructure/db/migrations/`; the runner is in
`001-schema.ts`. Preserve upgrades from existing databases and cover renamed
tables, removed legacy data and retained relationships. Node owns the
production migrations even for domains whose SQL lives in Rust; for example
`022-restriction-rules.ts` creates the `restriction_rules` table.
`023-migrate-dangerous-commands.ts` converts legacy project command patterns
to project-level confirmation rules and removes the migrated config field in
one transaction. Existing project rules with the same command substring take
precedence.
`027-deviation-workflow.ts` rebuilds `task_deviations` with the developer
decision/fix fields and `disputed` status while preserving rows, and adds
`task_deviation_messages` for developer notes on deviation cards.

SQL belongs in the repository of the domain that owns the table. For domains
still implemented in TypeScript it lives in
`infrastructure/db/repositories/<domain>/`; core imports only its own
repositories. Expose explicit operations preserving conditions such as
updating only running work; wrap multi-write changes in transactions.
Repositories depend on database helpers and models, never core.

Domains moved to Rust keep their SQL in `<crate>/src/repositories/sqlite.rs`
behind a DBMS-neutral repository trait; the Node side keeps only the migrations
and the thin adapter. Each crate's `init_sqlite_schema` defines a minimal DDL
fixture for standalone `cargo test` runs, while `plangent-node`'s shared
`NativeRuntime` opens the already migrated database and hands one
`SqliteDatabase` connection to the domain repositories:

- `server/plangent-integrations/src/repositories/sqlite.rs` implements
  `IntegrationsRepository` for the `integration_*` tables.
- `server/plangent-settings/src/repositories/sqlite.rs` implements
  `SettingsRepository` for `app_settings` and `RestrictionRulesRepository` for
  `restriction_rules` (three-level `global → group → project` agent
  restrictions with `excluded` project lists and `detached_from` provenance).
- `server/plangent-projects/src/repositories/sqlite.rs` implements
  `ProjectsRepository` for the `projects` table, including groups, reference
  sources, Git settings, documentation selection and sync state.

`server/tests/support/database.ts` supplies isolated databases.
`npm test` covers persistence/migrations; `npm run lint` rejects SQL and direct
database access in core. See [testing](testing.md).
