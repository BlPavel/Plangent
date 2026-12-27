# Server reviews

`core/review/kernel/` supplies shared threads, messages, batches, reply kinds
and brief building. Domain workflows retain ownership checks, state transitions
and persistence; consumers use each module's public API.

- `review/code/`: developer code discussions, task verification and imported
  colleagues' MR discussions. Task reviewers report structured findings.
- `review/plan/`: plan, architecture and QA rounds. Developers decide reviewer
  cards before dispatch to the matching author. Plan/material saves remap
  references, mark outdated findings and record applied cards. Preserve history.
  Completed work keeps existing cards resolvable (accept or close), without
  starting new rounds or sending cards for changes.
- `review/branch/`: colleagues' merge requests, private worktrees, threads,
  questions and publication through the code host.

Code can launch a read-only agent review without a task through
`review/code/agent-review.ts`. The `worktree` range compares HEAD with the working
tree (including staged, unstaged and untracked files); `branch` compares the
merge-base with an exact local/remote branch against the same working tree.
Preview only reads Git. Launch pins the base, a snapshot tree and per-file diffs
in session metadata and creates a round even before any findings exist.
The launch may carry free-text `context` from the developer; the brief returns it as `developer_context`.
Code, task and MR reviews always include the common code review instruction.
Each reviewer can add a selected code review skill. A batch starts its reviewers
in order, and more reviewers can be added to the current review. Their findings
share the review, and follow-up questions on those findings go to the author.
Review skills are available to developer-configured reviews. An errand's
automatic review after completion runs the reviewers chosen when it was
created, in order: each reviewer keeps its own skill and optional own context
overriding the errand's shared review context (legacy errands with one
`review_agent` still run without a skill).

The current code review belongs to its checkout and branch (or detached HEAD).
A new workspace on the same branch starts with its own review. Reviews of
removed workspaces remain available in project history as read-only entries.
Legacy reviews without a recorded workspace remain in the main checkout's scope.
In a task, an additional reviewer can override the launch context. A review
step in the execution queue stores its own context and starts with the review agent from the
project settings (`review_agent_*`, then the project/group default); its agent can be changed on the step. Both are passed through
`developer_context` in the review brief.
The existing `task-reviewer` role and its three MCP review tools dispatch by
`metadata.code_review`; task review context and queue behavior remain task-owned.
A task review launched by hand (`launchIndependentReview`) takes a range: `task` (default, everything since
the work's base commit), `worktree` (uncommitted changes against HEAD) or `branch` (merge-base with a ref, plus
uncommitted), an agent/model/effort and free-text `context` (brief: `developer_context`). The agent is the explicit
pick, else the review agent chosen when the work was created (`tasks.review_agent`; older errands keep it in their
session's metadata; for an errand with several saved reviewers, the first one), else the project's review agent from the settings
(`review_agent_*`). Reviewers are always read-only. The agent that executes remarks is configured separately
(`fixer_agent_*` and its `fixer_agent_policy` permissions); when no fixer agent is set it falls back to the review
agent, then the project/group default. Legacy `review_agent_policy` is read as `fixer_agent_policy`.
The fixer permissions default to `allow-all` («Без вопросов»), like queue steps, so fixing review
remarks (including GitLab MR remarks) does not ask for command approvals unless the developer
chooses stricter permissions. The task brief always carries
`developer_requests`: the developer's own messages to the errand/task/executor chats, the statement the reviewer
checks against. The brief also carries the task's recorded plan deviations with their statuses, so the reviewer
checks the code against a known departure instead of reporting it as unplanned. Deviations are informational;
developers can dispute them (`disputed`) and their resolution (`superseded`, resolution and resolver, including
human decisions and plan edits) stays in the journal history. A range with no changes does not start.
An errand is completed explicitly through `complete_step`; ordinary replies, discussions, clarification
questions and progress reports leave it in progress, with the chat as its primary action and no ready-for-check notification.
The errand's stage moves to verification only after explicit completion; a ready chat alone does not open it.
After that tool's turn finishes without cancellation or
error, the errand sets `work_done` in its session's metadata and, with `auto_review`, starts one automatic review.
Later turns are follow-ups and launch nothing. A completed errand stays in verification during
follow-up chat turns, including questions, permissions, errors and review fixes; agent activity
does not restart its execution stage or repeat its ready-for-check notification. Completed
plans also keep verification during follow-ups; open steps and a new running queue retain execution.
A task with a plan gets
the same review (`core/work/plan-tasks.ts`) after its queue first finishes without failures; it runs only while the
task has no review yet. The queue itself carries no automatic review stage. Both kinds choose their branch at
creation (`POST /api/projects/:projectId/errands`, `.../plan-tasks`) through `core/work/place.ts`. An errand chooses
its review then too: `review_reviewers` stores all reviewers in launch order with their agent, model, effort, config,
skill and optional own context, and `review_context` stores the shared context; the legacy single `review_agent`
remains accepted and stored as the first reviewer (`tasks.review_agent`). A task chooses it (`auto_review`,
`review_agent`) when its queue starts (`.../queue/start`). The same mark (or, for a plan, any filled plan)
gives the work's state `canCheck`, which opens Проверка; it stays closed only while a queue runs.
A plan with open steps keeps the work's stage in Выполнение however many queues have run.
Remarks of a task go to its follow-up agent (`task-chat`, `core/work/task-chat.ts`): the newest one takes every round;
«Выбрать агента» and «Сменить агента» save the agent, model and effort for the next «Отправить».
On send, the client uses `POST .../tasks/:taskId/chat` with `replace` to create the selected chat while the previous one is idle.
The old chat stays as a journal. Without an explicit choice, the first «Отправить» creates the chat from the project's fixer agent settings (`fixer_agent_*`, falling back to the review agent, then the project/group default).
An errand has no such replacement: it picks its agent at «изменить» or changes it in its chat (`switchAgent`).
Developers may edit draft code review findings, including agent findings linked to a round; editing preserves their author and round. Sent and processed items cannot be edited.
Findings belong to the pinned review/round. Changed HEAD/branch or stale line
content rejects findings; a turn ending without submission is an interrupted
review, not a successful empty report. History includes reports with no findings.
The Review tab opens colleagues' MRs only; manual branch-pair entry, listing,
fetch and open endpoints have been removed. MR workflows still share the branch
comparison and worktree infrastructure.

MR worktrees install current project/group library main sections, skills and commands before
opening an idle agent thread, including reused threads. Local instruction files and skill/command
directories are copied only from active agents' layout profiles; global agent folders are left
to the adapters. No dependency setup, environment files or other workspace copy patterns run.
Changed instructions restart the idle agent context while retaining its conversation history so
its skill catalog is rediscovered. Busy threads prevent refreshing their shared worktree.
A sidecar records original and installed instruction files: refresh removes the previous overlay,
and finishing restores the pinned files before ordinary Git worktree removal. External changes
to installed instructions block overwrite/removal. Code and the reviewed Git range stay pinned.

Branch review remarks stay drafts until the developer publishes them. A rejected remark
is kept (`rejected`) and never published. A conversation about a remark or a colleague's
thread is a question thread linked by `remark_id` / `thread_id`: its messages queue and go
to the agent in one batch; the agent may rewrite a discussed remark with
`revise_review_remark`, and the first text stays in `original`.

Compose review protocols, library instructions and task-specific briefs per
workflow. Plan, architecture and QA review protocols tell the reviewer to write
cards, the overview and answers for the developer in their language, Russian by
default. MCP access is scoped to the review and delivered batch. Failed
dispatch retains unsent work. Domain services check queue conflicts,
cancellation and target/recipient matching.

Repositories live in `infrastructure/db/repositories/review/`.
`server/tests/review/` covers transitions, ownership, material coverage and
publication. Run `npm test`; see [MCP](mcp.md) and [Git](git.md).

Code review items can be closed before dispatch, while queued, or while the agent is working.
Closing preserves queued replies but excludes the item from future batches. A late agent reply
is recorded without reopening the item. Explicitly adding a developer reply reopens the discussion.

A draft of the review agent (not outdated) accepts a developer reply before it is sent, like a branch review remark
accepts a discussion: the reply queues, the item becomes a question and the next batch carries the thread. An
`implement` reply is not allowed on a draft; the developer's own drafts are still edited, not replied to.

An implement reply from the developer converts a code review question into a fix item in the
same transaction as saving the reply. Ordinary discussion replies preserve the question kind.

Successfully finishing a code review immediately closes the agent processes referenced by its
rounds, including earlier agents, and awaits shutdown before returning. Review and chat history
remain stored. Validation failures leave the agents running.

Colleagues' GitLab merge request discussions are synchronized into the current branch's open code
review (created on first import if needed) as ordinary `question` cards marked
`external_source: 'gitlab'`. New imports skip resolved threads and threads whose last note belongs
to the connected account. A card is bound to its working-copy line, file or general scope while
keeping the original MR path, line, author comments and resolution; repeated imports match by
`external_discussion_id`, auto-close cards when the thread is resolved or last answered by us
unless the card is waiting for the developer's decision,
queue new colleague comments into the thread for the next agent round, and reopen closed cards when
the colleague writes again. The edited `external_reply_draft` is stored on the card. The review
agent receives MR cards in the normal batch with the colleague's comment history; it gives the
developer analysis in `text` and a ready-to-send reply to the colleague in `external_reply`, which
`reply_review_item` saves as the draft. When the agent has an assigned GitLab item,
`get_review` includes the effective `mr-reply-instruction` for `external_reply` only.
Its built-in text requests replies in Russian. Git → «Ответы в GitLab» exposes the
instruction in global, group and project settings. Sending a single reply or selected drafts in bulk goes
through the code host, optionally resolves the discussion and refreshes notes; the reply UI resolves
the linked discussion by default so the developer can opt out explicitly. Publication
preserves pending developer decisions, and bulk sending keeps already sent results when
another reply fails. Finishing a review without carrying items forward resolves all linked
GitLab discussions that are still open. A GitLab remark is assessed without code changes until the developer's
current round includes an explicit implementation request. The developer can close a pending
remark as rejected to keep the code as is, then edit or publish the existing GitLab draft
independently. Rejecting a remark does not generate a draft.
