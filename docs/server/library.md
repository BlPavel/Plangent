# Instructions and skills

`common/library-registry.ts` is the shared executable registry. It describes
section IDs separately for global and project editors, their target types,
labels, allowed scopes and text types. The declarative rules of item types —
`scopes`, `singlePerLevel` and `text` — live in `common/library-types.json`.
The TypeScript registry imports that file and adds UI labels and
`LIBRARY_SECTIONS`; client and server import it directly and it has no server
dependencies or built-in text. On the Rust side `plangent-settings` embeds the
same `common/library-types.json` with `include_str!` for validation and
resolution, and a unit test asserts that every `LibraryItemType` variant matches
the JSON keys so the UI and Rust rules cannot drift apart. A group's editor uses
project scope.

The review instructions (`mr-review-instruction`, `plan-review-instruction`,
`architecture-review-instruction`, `qa-review-instruction`) and the templates
exist at every level like the code-fixer instruction: the nearest of project,
group, global and built-in text applies (`resolve_instruction_text` in
`plangent-settings`; `core/settings/library.ts` exposes it to Node, and the
review resolvers take the project id). Project settings expose code review
skills (`review-skill`) in Instructions → Items, with a project default and a
librarian chat scoped to the review skill tab. A missing launch choice uses the
project default. An empty or unavailable choice leaves the reviewer with the
effective code review instruction.

## Ownership and storage

The instruction library is split by architectural level:

- **`plangent-builtins` (Level 0, static):** the single source of built-in
  default texts (`commit-rules`, `mr-rules`, `mr-reply-instruction`, `code-fixer-instruction`,
  `instruction-guide`, `mr-review-instruction`, `plan-template`,
  `plan-review-instruction`, `queue-orchestrator-instruction`,
  `interview-instruction`, `architecture-template`,
  `architecture-review-instruction`, `qa-template`, `qa-review-instruction`)
  and immutable protocol constants (`PLAN_PROTOCOL_LOCKED`,
  `CODE_FIXER_PROTOCOL`, `REVIEW_SKILL_AUTHORING`,
  `PLAN_REVIEW_SKILL_AUTHORING`, `ARCHITECTURE_PROTOCOL`, `QA_PROTOCOL`, and
  the architecture/QA review-skill authoring guides). Texts are compiled in
  with `include_str!`; `default_instruction_text_by_type` returns `None` for
  non-text types (`skill`, `command`, `review-skill`, skills) and unknown
  identifiers. The crate has no local dependencies, I/O or business logic.
- **`plangent-settings` (Level 1, SQLite):** owns the instruction domain
  (`services/instructions.rs`, SQL repository and models). The tables
  `library_items`, `library_item_targets`, `library_item_exclusions` and
  `library_overrides` store item metadata, scope/targets/exclusions and the
  text content (`content TEXT NOT NULL DEFAULT ''` in both `library_items` and
  `library_overrides`). Validation uses `common/library-types.json`: allowed
  `scopes`, `singlePerLevel` uniqueness conflicts (409), `targets` rules,
  `own_only` only on groups, and no `source` in `targets`. The crate performs
  no file I/O.
  `Settings` exposes `list_library_items`, `get_library_item`,
  `library_items_for`, `resolve_instruction_text`, `instruction_text_state`,
  `list_review_skills`, `resolve_code_review_skill`,
  `resolve_material_review_skill` and `validate_library_availability`.
  Resolution follows `direct → group → global → plangent-builtins` with
  disabled or excluded items skipped; a saved empty plan template is a valid
  empty value and does not fall back to the built-in text.
  `resolve_code_review_skill` uses `project.git_settings.review_skill_id` for
  `Default`, while `None` and an unavailable/disabled/excluded `Skill(id)`
  return `Ok(None)` without fallback; `resolve_material_review_skill` falls
  back to the nearest available skill.
  Transactional primitives live in `plangent_settings::unchecked`:
  `get_library_item_in_tx`, `list_library_items_with_content_in_tx`,
  `library_items_for_in_tx`, `resolve_instruction_text_in_tx`,
  `instruction_text_for_in_tx`, `save_library_item_in_tx`,
  `remove_or_exclude_library_item_in_tx` and `set_library_override_in_tx`.
  They operate on the supplied `&mut SqliteTransaction<'_>` and never
  re-acquire the `SqliteDatabase` mutex.
- **`plangent-workflows` (Level 3):** `InstructionWorkflows` orchestrates
  cross-domain mutations and filesystem projection on top of `Settings`,
  `Projects`, `AgentInstructions` and the temporary boundary ports
  `WorkspaceRootsLookup` and `LibraryProposalBridge`.
- **Node facades:** `core/settings/library.ts` is the read/validation/resolution
  and defaults facade (including `library_changed` broadcast after committed
  mutations and logging `exclude_warnings`); `core/work/library-proposals.ts`
  owns proposal creation/application/rejection and exposes
  `libraryToolContext`/`libraryToolItem`; `core/work/librarian-context.ts`
  supplies the librarian section briefing; `core/review/review-workspace.ts`
  prepares and restores review-worktree overlays;
  `core/preparation/interview-instruction.ts` owns interview rounds and
  guidance; `core/agents/sessions/code-fixer.ts` owns the code-fixer briefing.
  `infrastructure/settings/adapter.ts` and
  `infrastructure/workflows/adapter.ts` are the only Node callers of
  `NativeSettings`/`NativeWorkflows` for instructions, and
  `infrastructure/agent-instructions/adapter.ts` is the single consumer of
  `NativeAgentInstructions`.

## Saves, detaches, exclusions and overrides

Mutations (`save_library_item`, `remove_library_item`, `set_library_override`
and `apply_library_proposal`) are executed by `InstructionWorkflows` in one
SQLite `BEGIN IMMEDIATE` transaction. Validation of availability, uniqueness
and ownership happens before mutation. A save removes the previous installation
from projections, writes metadata/content and synchronizes the new installation.
A detached copy preserves metadata and overrides, excludes the group item from
that project only, and leaves other projects unchanged; the project's file
exclusions are added for the parent item on that project. Creating, updating and
detaching overrides (`set_library_override_in_tx`) distinguish an explicit empty
override `""` from an absent override, and all inserts into `library_overrides`
supply the schema-required `file_path` compatibility value (`''`).

Inside the transaction every snapshot read and file projection uses the
`*_in_tx` primitives on the same transaction, so projections observe
uncommitted changes before `COMMIT`. Files are synchronized synchronously
through `plangent-agent-instructions` before `COMMIT` and their original bytes
are accumulated in a backup journal (`FileBackupEntry[]`). If database
validation/writes, file projection or `COMMIT` fail, SQLite rolls back and
`InstructionWorkflows` calls `rollback_files` to restore the original file bytes
in reverse order; restoration failures are attached to the original error. This
compensates synchronous failures; it is not a crash recovery log.

After a successful `COMMIT`, `.git/info/exclude` is updated on a best-effort
basis for every affected repository. Failures are collected per repository as
`ExcludeSyncWarning` and returned in the committed
`LibraryMutationResult { item, exclude_warnings }`: a failure in one repository
does not abort the others and does not undo the committed instruction. Callers
must still publish `library_changed` for the committed change, log the warnings,
and may retry excludes via `sync_excludes` or the next `sync_all_instructions`
(startup or next mutation).

`applyProposal` calls `InstructionWorkflows::apply_library_proposal`, which
validates that the proposal is still `pending` and that both `snapshot` and
`instruction_snapshot` (the effective text/source at creation) still match.
Stale snapshots are marked `stale` and committed in a separate transaction,
returning `ApplyLibraryProposalOutcome::Stale { proposal_id, reason }` without
changing the instruction or files on disk. The Node facade reads the committed
proposal, broadcasts `library_proposal` **before** throwing `ProposalConflict`
(409), so clients receive the status change. A failed apply leaves the proposal
`pending` and rolls back SQLite and files. A successful apply saves the
instruction, projects files and marks status `applied` with `applied_item_id` in
the same transaction; Node then broadcasts `library_changed` and
`library_proposal`. `library_changed` is emitted only after a committed change.

## One-time SQLite content migration

`server/infrastructure/db/migrations/025-library-content-sqlite.ts` is called
from `001-schema.ts`:

- `addLibraryContentColumns` idempotently adds `content TEXT NOT NULL DEFAULT ''`
  to `library_items` and `library_overrides` (keeping the override schema's
  `file_path` compatibility column).
- `backfillLibraryContentToSqlite` runs inside one immediate transaction guarded
  by the `library-content-sqlite-backfill` marker in `app_settings`. When the
  marker exists it does nothing, so newer SQLite edits are never overwritten by
  a repeated startup. On the first run it transfers each item's text and each
  override's text from the legacy file layout (computing override paths by
  `item` type/slug/id and `agent_type`, distinguishing an existing empty file
  from a missing file and deleting dangling override rows), converts legacy
  project `plan-review-instruction` items into `plan-review-skill` items with
  generated slug/title/description once (guarded by
  `plan-review-levels-to-skills`), and records both markers. After this
  migration the runtime reads and writes instruction content only in SQLite.

## Resolution, text state and editor contract

`instructionTextState(type, scope, projectId?)` returns effective text/source,
the current level's own item (including disabled items), built-in text and
inherited text/source. Selection rules: available enabled direct item, group
item, global item, then built-in text. Global scope ignores the code-context
project. Global-only types reject project scope. The plan template has a
built-in text like the other templates; a saved empty plan template is a valid
result and disables it.

`GET /api/library/instruction-text` exposes this state. The editor loads it in
one request, reloads on `library_changed`, rejects late responses after owner
changes and retains drafts by scope/project/type with their original text.
An external source change marks a dirty draft stale instead of replacing it.

Proposal `base_content` remains the diff base in the repository
`infrastructure/db/repositories/work/library-proposals.ts`. The editable item's
`snapshot` remains independent and detects item conflicts. New text proposals
also retain `instruction_snapshot`, the effective text/source at creation, to
detect changes to inherited or built-in instructions. Older proposal records
remain readable without this optional snapshot. Section metadata is supplied on
every librarian turn and retained when continuing in a new context; proposals of
unrelated types are rejected using the shared registry.

## File projection and agent lifecycle

Only ordinary skills, commands and main sections are installed in agent
directories. Internal Plangent texts and review skills retain their runtime
consumers; built-in texts stay in `plangent-builtins`. Their file layout belongs
to the Rust crate `plangent-agent-instructions` (Level 1, no database): it
renders `SKILL.md` frontmatter, merges marker sections while preserving line
endings, cleans only `plangent-*` files, updates the managed
`# >>> plangent` / `# <<< plangent` block in `.git/info/exclude` directly through
`plangent-git` (plain folders outside Git are skipped without error, while real
Git and I/O failures propagate), and manages temporary review-worktree overlays
with their `<root>.instructions.json` manifest. Review worktrees still return
`Conflict` when installed instruction files were changed outside Plangent, and
their overlay is restored by `restoreReviewLibrary` in
`core/review/review-workspace.ts`.

Adding, updating or deleting an agent runs through `AgentWorkflows` and
resynchronizes instructions through `InstructionWorkflows` (`sync_all_instructions`).
Old layouts are cleaned via `cleanup_agent_layout(&before_layout)` before
syncing; deletion cleans the deleted agent's layout and requires successful
`.git/info/exclude` synchronization before marking deletion finished so a
retry can resume cleanup. Files under layouts of inactive or deleted agents are
removed while their directories are still known, before the managed Git exclude
block drops their patterns. Projects with `hide_from_git` therefore keep
Plangent-managed skills and commands out of Git status after agent changes and
stale layouts are cleaned. `server/index.ts` runs `syncAllInstructions()` on
startup.
