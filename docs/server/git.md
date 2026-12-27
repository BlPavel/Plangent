# Server Git

`core/git/` owns workflows. Git itself lives in the Rust module
`server/plangent-git`, reached through the Node-API module
`server/plangent-node` and `infrastructure/git/adapter.ts`. The module runs the
Git CLI, parses its output, serializes checkout writes and network operations,
redacts diagnostics and reports typed errors; the server never starts Git for
application operations itself.

- `repo/`: checked actions, task branches, base commits, statistics and review worktrees.
- `commits/`: message validation, cleanup and generation.
- `hosts/`: code host selection through the model interface.
- `merge-requests/`: create/find task merge requests.
- `conflicts/`: conflict resolution cards for a stopped merge/rebase. Each stop of a rebase is a step; the state returns the operation, the files with their agent note and message thread, the agent state, mode (`auto` or `check`), optional error, local step history, defaults and the last result card. Outcomes are `resolved` (validated free of conflict markers), `question`, `recommend` and `failed` (the agent could not resolve it safely). The conflict-resolver agent may edit any files inside the worktree, including related non-conflicted files; it cannot write Git, run other shell commands or delete/move files.
  - Plangent owns every Git write. `POST .../conflicts/file` accepts a validated worktree file (`accept`/`manual`), takes one recorded side (`ours`/`theirs`) or asks the agent again (`redo`/`discuss`); `continue` stages related files changed since the resolution baseline and continues, and `abort` resets the checkout. A result card (`success`/`aborted`) stays until dismissed.
  - In `check` mode resolved files wait for the developer's «Принять» and «Продолжить». In `auto` mode Plangent applies validated `resolved` files, stages related changes and continues by itself; it pauses on `question`, `recommend`, `failed`, a missing report or an error. A failed automatic step keeps the index and cards intact, stores the error, stops the loop and offers «Повторить»; the dropdown mode can switch a running resolution.
  - `POST /api/projects/:projectId/git/merge` and `/rebase` are manual quick Git operations that return `{ output, conflict }`; `conflict_auto_start` may launch the configured conflict agent on conflicts. The «с агентом» UI flow creates the same operation and starts the agent with the chosen agent pick, context and mode. Conflict settings live with Git settings: `conflict_agent_*`, `conflict_mode` (`auto` by default) and `conflict_auto_start` (off by default).
- `finish/`: commit/push/MR stages and committer sessions.

`infrastructure/git/operations.ts` keeps the server-facing shapes on top of the
adapter: validated relative paths, repository reads, application queues of
scenarios that pair Git with database state, worktree state and the guarded
writes. `serializeGit` serializes an application scenario; the native module
owns the lower-level checkout and common-directory locks. `finish` reassembles a
reviewed list in one `apply_commit_plan` call, so the branch, HEAD, snapshot and
publication checks, reset, staging and commits happen under one native lock;
the outcome keeps the commits that were actually created when a hook, a
cancellation or a timeout stops the plan. `rollback_commits` takes them back
without touching working files.

Routes and MCP tools call core workflows. Preserve progress, cancellation and
workspace ownership checks. Provider REST calls belong in
`infrastructure/code-hosts/`, using `infrastructure/http-client/`.
`core/workspaces/` owns task working folders. A workspace lives in `DATA_DIR/workspaces/<project>/<task>`.
For a repository on another disk, new workspaces use `DATA_DIR/../.plangent-workspaces/<project>/<task>`
and dependency files can be copied when hard links are unavailable. In packaged Electron, the folder
is under Plangent's writable user data directory. Existing workspaces next to their repositories keep
their saved paths and can still be removed or recreated. Removal first closes the workspace's terminals (`closeTerminals`, injected
from `index.ts`: a shell keeps its folder open on Windows), then deletes the emptied folders. A removal that failed
half-way leaves a folder git no longer knows: it is not treated as a worktree (no Git command runs there, it would find
an enclosing repository), its leftovers are deleted and the next attempt completes. Creating a workspace only adds the worktree
(status `ready`, `setup_done = 0`) so chat and reading start at once; the slow setup waits until
work really starts: `ensureWorkspaceSetup` runs in the background at queue start, when an errand is
created and when a previously prepared workspace is reopened or recreated. The folder stays `ready`
meanwhile; a failure is only stored in `error`. Reading and editing never wait; `run_command` awaits it. Setup copies configured files,
hard-links dependency folders (`workspace_link_dirs`) from the main folder (native
builds, package-manager state and caches are copied or skipped, other disks fall
back to copying) and runs the setup command. Each active workspace of a project
gets a `port_slot`; `workspaceEnv` shifts `workspace_ports` by slot × 10 for its
terminals, setup command and agents.

Workspace creation records preparation before fetching, including Git's diagnostic output on failure.
Plan tasks keep the task and its failed workspace so the task page shows the error with a retry action;
starting analysis, planning or a material chat retries the failed workspace first and fails without
creating an agent session when Git is still unreachable. Errands keep their agent choices and requested
place in the session until preparation succeeds. `POST .../tasks/:taskId/retry-preparation` retries
failed preparation for either kind after network/VPN access is restored. It also recovers older stranded
errands without a session using the project's defaults. The chat shows the preparation error and retry
action instead of waiting indefinitely.

Workspace removal keeps the local branch with every commit, including unpushed ones.
This applies to closing or deleting a task, cancelling an errand with discard, and
recreating the workspace. Uncommitted files (changed tracked files and new files git
would commit) need an explicit `discard`. Git-ignored files go with the folder unreported.
`GET .../tasks/:taskId/close-check` reports changed files and unpushed commits.

Finishing (`finish/`) treats a failed step as a state the developer can leave, never a dead end:

- Git or a repository hook rejecting an agent's commit returns the hook output to the agent
  (`MAX_HOOK_ATTEMPTS` tries, then it must stop). The run stays `running` between tries; after the last one it is
  parked at `confirmation` with status `error`, the proposal kept (commits made so far with their SHA, the rest
  without) so the developer can edit titles and save, ask the agent again (no note needed after a failure),
  or commit without hooks (`skipHooks` on `PUT .../commits`: the developer only, an agent's call ignores it).
- A hook that rewrites working files after a commit stops the run with `hook_changes`; `adopt-hook-changes`
  takes the commits back, adds the rewritten files to the list and the developer saves again.
- `cancel` closes a run without touching Git (it works whatever state the folder is in; `reset` also takes back
  the commits). `rollback` and `cancel` only need HEAD and the branch to be the run's, not the files: moving
  HEAD never changes files. Reassembling commits still requires the reviewed files.
- A task's run that completes closes its work after the repository lock is released, as the manual close does
  (`work.closeWork`, injected from the composition root). If closing fails, the work stays open with a notification.
- A refused request (stale state, validation) never overwrites the stored cause of a failure.
- A committer turn that ends in `commits` without a result marks the run `error`.
- A run whose task or working folder is gone (`task_id` empty while `options.task_id` is set, or a removed
  workspace) is not active: it blocks nothing, the next start and the next application start cancel it.
  Deleting a task first detaches its working folders from finish runs (`tasks` repository).
- New working folders receive the git-ignored files of the project's hooks folder (`core.hooksPath` inside the
  project, e.g. husky's `_`) from the main folder (`copyHookSupportFiles`), whatever tool generated them;
  tracked hook scripts stay as the branch has them.

Agents never run writing Git commands in a shell. Plangent checks roles,
project scope and workflow state. `git_action` covers commit, amend and squash;
stage, unstage and discard; branch create, rename and delete; switch, fetch,
pull (fast-forward or rebase) and push (normal or force-with-lease); stash,
merge, rebase, cherry-pick, revert and reset (soft, mixed or hard); continuing
or aborting a stopped merge/rebase/cherry-pick/revert; and tag create, delete
and push. The chat's Git button approves all supported `git_action` operations
for that turn, including discard, merge, rebase, stash drop and tag deletion.
If the button is off, each operation asks for approval. Private MR reviews and
source projects cannot use the tool. The native module resolves caller-supplied
revisions to exact commits, serializes the writes, refuses them while another
merge, rebase, cherry-pick or revert is unfinished, and applies the project
commit-message policy to commits, amends and squashes. Squashing combines the
recent commits into one tree while keeping working files and the index intact;
amending, cherry-picking, reverting and resetting follow Git's normal
index/worktree rules.

`core/work/branch.ts` changes a task's existing workspace branch through
`POST /api/projects/:projectId/tasks/:taskId/switch-branch`. The queue and agents
must be stopped, the worktree must be clean, and the branch must be free in
other tasks and worktrees. A new branch starts at the selected base branch,
or the current workspace branch when the base is omitted.
The workspace identity, folder, base branch and task baseline are preserved;
old branches and their commits remain. Task and workspace branch names are
saved in one transaction and published through their existing update events.
Git progress and cancellation cross the Node-API boundary; the native module
holds the checkout and common-directory locks, while `serializeGit` keeps the
application scenarios in order.

`server/tests/git/` covers actions, concurrency, conflicts, commit rules,
merge requests and finishing with isolated repositories.
See [integrations](integrations.md) for connections and [testing](testing.md).
