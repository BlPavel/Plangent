import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

test('feedback capture: passive task/message/review hooks, GitLab confirmation and analyzer passport', async (t) => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-feedback-capture-'));
  process.env.PLANGENT_DATA_DIR = path.join(root, 'data');
  const repoDir = path.join(root, 'repo');
  const groupDir = path.join(root, 'group');
  fs.mkdirSync(repoDir, { recursive: true });
  fs.mkdirSync(groupDir, { recursive: true });

  const { getDb } = await import('../../infrastructure/db/schema');
  await import('../../core-services');
  const { createProject } = await import('../../core/projects');
  const { createTask } = await import('../../core/tasks');
  const agents = await import('../../core/agents');
  const host = await import('../../core/agents/sessions/host');
  const sessions = await import('../../core/agents/sessions/sessions');
  const plan = await import('../../core/preparation/plans');
  const planReviewsModule = await import('../../core/review/plan/index');
  const codeReviews = await import('../../core/review/code/reviews');
  const { createCodeReviewRepository } = await import('../../infrastructure/db/repositories/review/code/service-repository');
  const feedback = await import('../../core/feedback');
  const feedbackRepo = await import('../../infrastructure/db/repositories/feedback');

  sessions.initSessions();
  host.configureSessionHost({ mcp: () => [] });

  const db = getDb();
  const group = createProject({ kind: 'group', name: 'Feedback Group', repo_path: groupDir });
  const project = createProject({ name: 'Feedback Project', repo_path: repoDir, group_id: group.id });
  const agent = await agents.createAgent({
    name: 'Feedback Mock',
    command: process.execPath,
    acp_command: process.execPath,
    acp_args: [path.resolve('server/tests/support/mock-acp-agent.mjs')],
  });

  function createWorkspaceTask(key: string) {
    const task = createTask({ project_id: project.id, key });
    const workspacePath = path.join(root, 'workspace-' + key);
    fs.mkdirSync(workspacePath, { recursive: true });
    db.prepare(`INSERT INTO workspaces(id,project_id,task_id,branch,base_branch,path,status)
      VALUES (?,?,?,?,?,?,?)`).run('ws-' + task.id, project.id, task.id, 'work/' + key, 'main', workspacePath, 'ready');
    return task;
  }

  function rawRows(where = '1 = 1', ...params: unknown[]): {
    id: string;
    project_id: string;
    group_id: string | null;
    task_id: string | null;
    stage: string;
    source: string;
    origin_ref: string;
    developer_text: string;
    agent_context: string;
    project_cycle_id: string | null;
    group_cycle_id: string | null;
    processed: number;
  }[] {
    return db.prepare(`SELECT * FROM feedback_raw WHERE ${where} ORDER BY rowid`).all(...params) as never;
  }

  async function until(check: () => boolean, label: string): Promise<void> {
    const deadline = Date.now() + 15_000;
    while (!check()) {
      if (Date.now() > deadline) throw new Error('Timed out: ' + label);
      await new Promise(resolve => setTimeout(resolve, 25));
    }
  }

  function turnCount(sessionId: string): number {
    return sessions.history(sessionId).filter(event => event.type === 'turn_end').length;
  }

  try {
    await t.test('autonomous task turn on a tracked stage enters feedback_cycle_tasks with its model', async () => {
      const task = createWorkspaceTask('AUTO');
      const session = agents.createAgentSession({
        project_id: project.id,
        task_id: task.id,
        agent_id: agent.id,
        model: 'autonomous-model',
        role: 'executor',
        policy: 'read-only',
      });
      await host.sendPrompt(session.id, [{ type: 'text', text: 'Autonomous execution turn' }]);
      await until(() => turnCount(session.id) >= 1, 'autonomous turn end');
      const projectCycle = feedback.ensureActiveCycle('project', project.id);
      const groupCycle = feedback.ensureActiveCycle('group', group.id);
      const projectTasks = feedbackRepo.listCycleTasks(projectCycle.id);
      const groupTasks = feedbackRepo.listCycleTasks(groupCycle.id);
      const projectTask = projectTasks.find(row => row.task_id === task.id);
      const groupTask = groupTasks.find(row => row.task_id === task.id);
      assert.ok(projectTask);
      assert.ok(groupTask);
      assert.deepEqual(projectTask.models, ['autonomous-model']);
      assert.deepEqual(groupTask.models, ['autonomous-model']);
      assert.equal(rawRows('task_id = ?', task.id).length, 0);
    });

    await t.test('developer chat captures the second message with clean context and stage mapping', async () => {
      const task = createWorkspaceTask('ARCH');
      const session = agents.createAgentSession({
        project_id: project.id,
        task_id: task.id,
        agent_id: agent.id,
        model: 'chat-model',
        role: 'material-author',
        policy: 'read-only',
        metadata: { material_type: 'architecture' },
      });
      const firstText = 'First message: discuss the architecture';
      await host.sendPrompt(session.id, [{ type: 'text', text: firstText }], false, { fromDeveloper: true });
      await until(() => turnCount(session.id) >= 1, 'first developer turn');
      assert.equal(rawRows('project_id = ? AND task_id = ?', project.id, task.id).length, 0);
      assert.ok(feedbackRepo.listCycleTasks(feedback.ensureActiveCycle('project', project.id).id)
        .some(row => row.task_id === task.id && row.models.includes('chat-model')));

      // Tool events are persisted between the agent reply and the next developer message.
      sessions.addEvent(session.id, 'tool_call', { title: 'read_file', status: 'completed' });
      sessions.addEvent(session.id, 'tool_call_update', { title: 'read_file', status: 'completed' });
      const secondText = 'Second developer message with the full text that must be kept intact.';
      await host.sendPrompt(session.id, [{ type: 'text', text: secondText }], false, { fromDeveloper: true });
      await until(() => turnCount(session.id) >= 2, 'second developer turn');

      const taskRows = rawRows('project_id = ? AND task_id = ?', project.id, task.id);
      assert.equal(taskRows.length, 1);
      const row = taskRows[0];
      const secondUserEvent = [...sessions.history(session.id)].reverse().find(event => event.type === 'user')!;
      assert.equal(row.origin_ref, `chat:${session.id}:${secondUserEvent.seq}`);
      assert.equal(row.developer_text, secondText);
      assert.match(row.agent_context, /hello world/);
      assert.doesNotMatch(row.agent_context, /read_file|tool_call/);
      assert.equal(row.stage, 'architecture');
      assert.equal(row.source, 'developer');
      assert.equal(row.task_id, task.id);
      assert.equal(row.group_id, group.id);
      assert.equal(row.project_cycle_id, feedback.ensureActiveCycle('project', project.id).id);
      assert.equal(row.group_cycle_id, feedback.ensureActiveCycle('group', group.id).id);

      // Interview answers are skipped by the host hook.
      await host.sendPrompt(session.id, [{
        type: 'text',
        text: 'Interview answers',
        _meta: { plangent_interview: { round_seq: 1, answers: [] } },
      }], false, { fromDeveloper: true });
      await until(() => turnCount(session.id) >= 3, 'interview turn');
      assert.equal(rawRows('project_id = ? AND task_id = ?', project.id, task.id).length, 1);

      // Analysis sessions and unmapped material authors are not captured.
      feedback.captureDeveloperMessage({
        sessionId: 'analyst-session', projectId: project.id, taskId: task.id, role: 'analyst',
        metadata: {}, agentId: agent.id, model: 'chat-model', seq: 1,
        developerText: 'Analyst remark should be ignored', previousAgentText: 'Analyst answer',
      });
      feedback.captureDeveloperMessage({
        sessionId: 'other-author', projectId: project.id, taskId: task.id, role: 'material-author',
        metadata: { material_type: 'execute' }, agentId: agent.id, model: 'chat-model', seq: 1,
        developerText: 'Unmapped material remark', previousAgentText: 'Material answer',
      });
      assert.equal(rawRows('origin_ref IN (?, ?)', 'chat:analyst-session:1', 'chat:other-author:1').length, 0);

      // QA material author maps to the qa stage; long agent context is truncated to 2000 chars.
      const longAgentText = 'A'.repeat(2500);
      const fullDeveloperText = 'QA developer remark\nwith a second line';
      feedback.captureDeveloperMessage({
        sessionId: 'qa-session', projectId: project.id, taskId: task.id, role: 'material-author',
        metadata: { material_type: 'qa' }, agentId: agent.id, model: 'chat-model', seq: 7,
        developerText: fullDeveloperText, previousAgentText: longAgentText,
      });
      const qaRow = rawRows('origin_ref = ?', 'chat:qa-session:7')[0];
      assert.ok(qaRow);
      assert.equal(qaRow.stage, 'qa');
      assert.equal(qaRow.developer_text, fullDeveloperText);
      assert.equal(qaRow.agent_context.length, 2000);
      assert.equal(qaRow.agent_context, 'A'.repeat(2000));
    });

    await t.test('a developer message queued during an active turn is captured when its turn actually starts', async () => {
      const slowAgent = await agents.createAgent({
        name: 'Feedback Slow Queue Mock',
        command: process.execPath,
        acp_command: process.execPath,
        acp_args: [path.resolve('server/tests/support/mock-acp-agent.mjs'), '--slow-prompt'],
      });
      const task = createWorkspaceTask('QUEUE');
      const session = agents.createAgentSession({
        project_id: project.id,
        task_id: task.id,
        agent_id: slowAgent.id,
        model: 'queue-model',
        role: 'material-author',
        policy: 'read-only',
        metadata: { material_type: 'architecture' },
      });
      await host.sendPrompt(session.id, [{ type: 'text', text: 'First active turn message' }], false, { fromDeveloper: true });
      const queuedText = 'Queued developer message captured at turn start';
      await host.sendPrompt(session.id, [{ type: 'text', text: queuedText }], false, { fromDeveloper: true });
      await until(() => turnCount(session.id) >= 2, 'queued developer turn end');
      const rows = rawRows('task_id = ? AND developer_text = ?', task.id, queuedText);
      assert.equal(rows.length, 1);
      const userEvent = [...sessions.history(session.id)].reverse()
        .find(event => event.type === 'user' && event.payload.text === queuedText);
      assert.ok(userEvent);
      assert.equal(rows[0].origin_ref, `chat:${session.id}:${userEvent.seq}`);
      assert.match(rows[0].agent_context, /hello world/);
      await host.closeSession(session.id);
    });

    await t.test('plan review remarks are captured and rejected remarks are removed from the raw queue', async () => {
      const task = createTask({ project_id: project.id, key: 'PLAN' });
      plan.createPlan({ task_id: task.id, content: '- [ ] First\n- [ ] Second' });
      const service = planReviewsModule.planReviews();
      const opened = service.create(project.id, task.id);
      const remark = service.addRemark(project.id, task.id, opened.review.id, {
        steps: ['p1'],
        kind: 'order',
        text: 'The steps are in the wrong order',
      });
      const captured = rawRows('origin_ref = ?', `plan_remark:${remark.id}`);
      assert.equal(captured.length, 1);
      assert.equal(captured[0].stage, 'planning');
      assert.equal(captured[0].source, 'agent_reviewer');
      assert.equal(captured[0].task_id, task.id);
      assert.equal(captured[0].developer_text, remark.text);
      assert.match(captured[0].agent_context, /order/);
      assert.match(captured[0].agent_context, /p1/);

      service.decision(project.id, task.id, opened.review.id, remark.id, {
        status: 'rejected',
        comment: 'Intentional order',
      });
      assert.equal(rawRows('origin_ref = ?', `plan_remark:${remark.id}`).length, 0);
    });

    await t.test('code review captures fix cards and GitLab threads, skips questions, and confirms implement', async () => {
      const discussion = {
        id: 'disc-1',
        notes: [{
          id: 101,
          body: 'Please rename this variable',
          author: { id: 2, name: 'Colleague', username: 'colleague' },
          system: false,
          resolved: false,
          position: null,
        }],
      };
      const hostApi = {
        findMergeRequestForBranch: async () => ({
          iid: 7, title: 'MR title', web_url: 'https://example.invalid/mr/7', state: 'opened',
        }),
        listDiscussions: async () => [discussion],
        currentUser: async () => ({ id: 1 }),
      };
      const repositoryInfo = { branch: 'feature', head: 'a'.repeat(40) };
      const records = createCodeReviewRepository();
      const service = codeReviews.createReviewService(records, {
        repository: async () => repositoryInfo as never,
        branches: async () => ['feature'],
        resolveHost: async () => ({ host: hostApi as never }),
      });

      const question = await service.addDraft(project.id, { scope: 'general', kind: 'question', text: 'Only a question?' });
      assert.equal(rawRows('origin_ref = ?', `code_review_item:${question.item.id}`).length, 0);

      const fix = await service.addDraft(project.id, { scope: 'general', kind: 'fix', text: 'This must be fixed' });
      const fixRows = rawRows('origin_ref = ?', `code_review_item:${fix.item.id}`);
      assert.equal(fixRows.length, 1);
      assert.equal(fixRows[0].stage, 'review');
      assert.equal(fixRows[0].source, 'developer');
      assert.equal(fixRows[0].developer_text, 'This must be fixed');

      // Editing a draft synchronizes its unprocessed signal: text updates, fix→question removes it,
      // and question→fix adds it back under the same origin_ref.
      await service.updateDraft(project.id, fix.review.id, fix.item.id, { text: 'This must be fixed ASAP' });
      assert.equal(rawRows('origin_ref = ?', `code_review_item:${fix.item.id}`)[0].developer_text, 'This must be fixed ASAP');
      await service.updateDraft(project.id, fix.review.id, fix.item.id, { kind: 'question', text: 'Just a question now' });
      assert.equal(rawRows('origin_ref = ?', `code_review_item:${fix.item.id}`).length, 0);
      const questionDraft = await service.addDraft(project.id, { scope: 'general', kind: 'question', text: 'Initial question' });
      assert.equal(rawRows('origin_ref = ?', `code_review_item:${questionDraft.item.id}`).length, 0);
      await service.updateDraft(project.id, questionDraft.review.id, questionDraft.item.id, { kind: 'fix', text: 'Converted to fix' });
      const convertedRows = rawRows('origin_ref = ?', `code_review_item:${questionDraft.item.id}`);
      assert.equal(convertedRows.length, 1);
      assert.equal(convertedRows[0].developer_text, 'Converted to fix');

      // A task remark added to an already open branch review keeps the item's task origin.
      const task = createTask({ project_id: project.id, key: 'CR-TASK' });
      const taskDraft = await service.addDraft(project.id, {
        scope: 'general', kind: 'fix', text: 'Task remark in open branch review',
      }, 'task', task.id);
      assert.equal(taskDraft.review.id, fix.review.id);
      const taskRows = rawRows('origin_ref = ?', `code_review_item:${taskDraft.item.id}`);
      assert.equal(taskRows.length, 1);
      assert.equal(taskRows[0].task_id, task.id);

      const imported = await service.importExternal(project.id);
      assert.ok(imported.review);
      const gitlabItem = (await service.detail(project.id, imported.review.id)).items
        .find(item => item.external_source === 'gitlab')!;
      assert.ok(gitlabItem);
      const threadRows = rawRows('origin_ref = ?', `gitlab_thread:${gitlabItem.id}`);
      assert.equal(threadRows.length, 1);
      assert.equal(threadRows[0].source, 'gitlab');
      assert.equal(threadRows[0].stage, 'review');
      assert.match(threadRows[0].developer_text, /Please rename this variable/);

      // The extractor filters the imported GitLab question as noise.
      const filtered = feedbackRepo.commitExtractionBatch([], [threadRows[0].id]);
      assert.deepEqual(filtered.claimedRawIds, [threadRows[0].id]);
      assert.equal(filtered.created, 0);
      assert.equal(rawRows('origin_ref = ?', `gitlab_thread:${gitlabItem.id}`)[0].processed, 1);

      // Once the imported question has been discussed, an implementation request confirms it.
      records.store.updateItem(gitlabItem.id, { status: 'answered' });
      await service.addMessage(project.id, imported.review.id, gitlabItem.id, {
        kind: 'implement',
        text: 'Yes, please implement this',
      });
      const confirmedRows = rawRows('origin_ref = ?', `gitlab_thread:${gitlabItem.id}`);
      assert.equal(confirmedRows.length, 1);
      assert.equal(confirmedRows[0].processed, 0);
      assert.match(confirmedRows[0].developer_text, /\[confirmed: implement\]/);
      assert.match(confirmedRows[0].developer_text, /Please rename this variable/);
    });

    await t.test('capture_enabled=false suppresses records and hook failures do not break reviews or chat', async () => {
      const before = rawRows('project_id = ?', project.id).length;
      feedback.saveFeedbackSettings('project', project.id, { settings: { capture_enabled: false } });
      try {
        feedback.captureDeveloperMessage({
          sessionId: 'disabled-session', projectId: project.id, taskId: null, role: 'executor',
          metadata: {}, agentId: agent.id, model: 'chat-model', seq: 1,
          developerText: 'Disabled capture remark', previousAgentText: 'Agent answer',
        });
        feedback.captureReviewRemark({
          projectId: project.id, taskId: null, stage: 'review', source: 'developer',
          originRef: 'disabled-remark', text: 'Disabled review remark', context: 'context',
        });
        assert.equal(rawRows('project_id = ?', project.id).length, before);
      } finally {
        feedback.saveFeedbackSettings('project', project.id, { settings: { capture_enabled: true } });
      }

      const reviewDependencies = await import('../../core/review/dependencies');
      const originalReviewFeedback = reviewDependencies.moduleDependencies.feedback;
      const task = createTask({ project_id: project.id, key: 'HOOKFAIL' });
      plan.createPlan({ task_id: task.id, content: '- [ ] First' });
      const service = planReviewsModule.planReviews();
      const opened = service.create(project.id, task.id);
      const errorLog = console.error;
      console.error = () => {};
      try {
        reviewDependencies.moduleDependencies.feedback = {
          onPlanRemark: () => { throw new Error('capture hook failed'); },
          onPlanRemarkRejected: () => { throw new Error('capture reject hook failed'); },
          onCodeReviewItem: () => { throw new Error('capture hook failed'); },
          onGitLabNote: () => { throw new Error('capture hook failed'); },
          onGitLabConfirmed: () => { throw new Error('capture hook failed'); },
          onCodeReviewItemRejected: () => { throw new Error('capture hook failed'); },
        };
        const remark = service.addRemark(project.id, task.id, opened.review.id, {
          steps: ['p1'], kind: 'risk', text: 'Review still works',
        });
        assert.equal(remark.text, 'Review still works');
        service.decision(project.id, task.id, opened.review.id, remark.id, { status: 'rejected', comment: 'No' });

        const agentsDependencies = await import('../../core/agents/dependencies');
        const originalAgentFeedback = agentsDependencies.moduleDependencies.feedback;
        agentsDependencies.moduleDependencies.feedback = {
          onSessionTurnStarted: () => { throw new Error('turn hook failed'); },
          onDeveloperMessage: () => { throw new Error('message hook failed'); },
        };
        try {
          const chatTask = createWorkspaceTask('HOOKCHAT');
          const session = agents.createAgentSession({
            project_id: project.id, task_id: chatTask.id, agent_id: agent.id,
            model: 'chat-model', role: 'executor', policy: 'read-only', metadata: {},
          });
          await host.sendPrompt(session.id, [{ type: 'text', text: 'Chat still works' }], false, { fromDeveloper: true });
          await until(() => turnCount(session.id) >= 1, 'chat turn with throwing hooks');
          assert.ok(sessions.history(session.id).some(event => event.type === 'assistant'));
          await host.closeSession(session.id);
        } finally {
          agentsDependencies.moduleDependencies.feedback = originalAgentFeedback;
        }
      } finally {
        console.error = errorLog;
        reviewDependencies.moduleDependencies.feedback = originalReviewFeedback;
      }
    });

    await t.test('a local project edit approved from a group analyzer chat lands in the project cycle passport only', async () => {
      const projectCycle = feedback.ensureActiveCycle('project', project.id);
      const groupCycle = feedback.ensureActiveCycle('group', group.id);
      const analyzerSession = sessions.createSession({
        project_id: group.id,
        agent_id: agent.id,
        role: 'feedback-analyzer',
        policy: 'read-only',
        metadata: { feedback_scope: 'group', feedback_scope_id: group.id },
      });
      feedback.recordAppliedProposalToPassport({
        id: 'proposal-capture-1',
        session_id: analyzerSession.id,
        title: 'Clarify the implementation checklist',
        explanation: 'Reduce incomplete fixes',
        feedback_categories: ['incomplete-fix', 'code-style'],
      } as never, {
        id: 'item-capture-1',
        type: 'instruction',
        slug: 'main',
        title: 'Main instruction',
        scope: 'project',
        targets: [project.id],
      } as never);

      const projectPassport = feedbackRepo.listCycles('project', project.id)
        .find(cycle => cycle.id === projectCycle.id)?.passport ?? [];
      const groupPassport = feedbackRepo.listCycles('group', group.id)
        .find(cycle => cycle.id === groupCycle.id)?.passport ?? [];
      assert.equal(projectPassport.length, 1);
      assert.equal(projectPassport[0].proposal_id, 'proposal-capture-1');
      assert.equal(projectPassport[0].source, 'proposal');
      assert.equal(projectPassport[0].target_kind, 'instruction');
      assert.deepEqual(projectPassport[0].target_categories, ['incomplete-fix', 'code-style']);
      assert.equal(groupPassport.some(entry => entry.proposal_id === 'proposal-capture-1'), false);

      // Global edits from the same group analyzer chat go to the session's feedback scope (group).
      feedback.recordAppliedProposalToPassport({
        id: 'proposal-capture-global',
        session_id: analyzerSession.id,
        title: 'Global style rule',
        feedback_categories: ['code-style'],
      } as never, {
        id: 'item-capture-global',
        type: 'skill',
        slug: 'style',
        title: 'Style skill',
        scope: 'global',
        targets: [],
      } as never);
      const updatedGroupPassport = feedbackRepo.listCycles('group', group.id)
        .find(cycle => cycle.id === groupCycle.id)?.passport ?? [];
      assert.equal(updatedGroupPassport.some(entry => entry.proposal_id === 'proposal-capture-global'), true);
      assert.equal(updatedGroupPassport.find(entry => entry.proposal_id === 'proposal-capture-global')?.target_kind, 'skill');
    });
  } finally {
    await host.shutdownSessions().catch(() => {});
  }
});
