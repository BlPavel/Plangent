import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import type { FeedbackCard, FeedbackCardDraft } from '../../models/feedback';

test('feedback MCP roles, extraction, digest and analyzer proposals', async (t) => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-feedback-mcp-'));
  process.env.PLANGENT_DATA_DIR = path.join(root, 'data');
  for (const name of ['group', 'project', 'sibling', 'outsider', 'late', 'dg1', 'dg2']) {
    fs.mkdirSync(path.join(root, name), { recursive: true });
  }

  const { getDb } = await import('../../infrastructure/db/schema');
  await import('../../core-services');
  const { createProject } = await import('../../core/projects');
  const agents = await import('../../core/agents');
  const host = await import('../../core/agents/sessions/host');
  const sessions = await import('../../core/agents/sessions/sessions');
  const feedback = await import('../../core/feedback');
  const feedbackRepo = await import('../../infrastructure/db/repositories/feedback');
  const proposals = await import('../../core/work');
  const library = await import('../../core/settings');
  const { allowed, callTool } = await import('../../api/mcp/server');
  const { tools } = await import('../../api/mcp/tools');
  const { sessionIdlePolicy, COMPLETED_WORK_IDLE_MS, CHAT_IDLE_MS } = await import('../../core/agents/sessions/idle-policy');

  sessions.initSessions();
  host.configureSessionHost({ mcp: () => [] });
  const agent = await agents.createAgent({
    name: 'Feedback MCP Mock',
    command: process.execPath,
    acp_command: process.execPath,
    acp_args: [path.resolve('server/tests/support/mock-acp-agent.mjs')],
  });

  const group = createProject({ kind: 'group', name: 'Feedback Group', repo_path: path.join(root, 'group') });
  const project = createProject({ name: 'Feedback Project', repo_path: path.join(root, 'project'), group_id: group.id });
  const sibling = createProject({ name: 'Feedback Sibling', repo_path: path.join(root, 'sibling'), group_id: group.id });
  const outsider = createProject({ name: 'Feedback Outsider', repo_path: path.join(root, 'outsider') });

  const extractor = sessions.createSession({
    project_id: project.id,
    agent_id: agent.id,
    role: 'feedback-extractor',
    policy: 'allow-all',
    metadata: { feedback_scope: 'project', feedback_scope_id: project.id },
  });
  const analyzer = sessions.createSession({
    project_id: group.id,
    agent_id: agent.id,
    role: 'feedback-analyzer',
    policy: 'allow-all',
    metadata: { feedback_scope: 'group', feedback_scope_id: group.id },
  });

  function addRaw(input: {
    id?: string;
    projectId: string;
    groupId?: string | null;
    taskId?: string | null;
    stage?: 'architecture' | 'planning' | 'implementation' | 'review' | 'qa';
    source?: 'developer' | 'agent_reviewer' | 'gitlab';
    projectCycleId?: string | null;
    groupCycleId?: string | null;
    text?: string;
  }): string {
    const id = input.id ?? `raw-${Math.random().toString(36).slice(2)}`;
    feedbackRepo.insertRawFeedback({
      id,
      project_id: input.projectId,
      group_id: input.groupId ?? null,
      task_id: input.taskId ?? null,
      stage: input.stage ?? 'implementation',
      source: input.source ?? 'developer',
      agent_id: 'agent-1',
      model: 'model-1',
      origin_ref: `origin:${id}`,
      developer_text: input.text ?? 'Please fix this',
      agent_context: 'Agent context',
      project_cycle_id: input.projectCycleId ?? null,
      group_cycle_id: input.groupCycleId ?? null,
    });
    return id;
  }

  async function toolText(sessionId: string, name: string, args: Record<string, unknown> = {}): Promise<unknown> {
    sessions.updateSession(sessionId, { status: 'thinking' });
    const result = await callTool(sessionId, name, args);
    if (result.isError) throw new Error(result.content[0]?.text ?? 'Tool failed');
    return JSON.parse(result.content[0].text);
  }

  try {
    await t.test('feedback roles are forced read-only, get the expected tools and idle policy', () => {
      assert.equal(extractor.policy, 'read-only');
      assert.equal(analyzer.policy, 'read-only');
      assert.throws(() => sessions.updateSession(extractor.id, { policy: 'allow-all' }), /read-only/);
      assert.throws(() => sessions.updateSession(analyzer.id, { policy: 'allow-all' }), /read-only/);
      assert.deepEqual(allowed(extractor), ['get_feedback_raw_batch', 'submit_feedback_extraction']);
      assert.deepEqual(allowed(analyzer), [
        'get_feedback_digest',
        'get_feedback_cards',
        'record_cycle_recommendation',
        'get_library',
        'get_library_item',
        'get_instruction_text',
        'propose_library_change',
      ]);
      assert.equal(sessionIdlePolicy(extractor).work_finished_idle_timeout_ms, COMPLETED_WORK_IDLE_MS);
      assert.equal(sessionIdlePolicy(analyzer).work_finished_idle_timeout_ms, CHAT_IDLE_MS);
      assert.ok('feedback_categories' in (tools.propose_library_change.fields.proposal as { properties: Record<string, unknown> }).properties);
    });

    await t.test('extractor processes only its scope, rejects foreign raw ids and is idempotent', async () => {
      const projectCycle = feedback.ensureActiveCycle('project', project.id);
      const groupCycle = feedback.ensureActiveCycle('group', group.id);
      const ownRaw = addRaw({
        id: 'raw-own',
        projectId: project.id,
        groupId: group.id,
        taskId: 't1',
        projectCycleId: projectCycle.id,
        groupCycleId: groupCycle.id,
        text: 'Fix the style here',
      });
      const noiseRaw = addRaw({
        id: 'raw-noise',
        projectId: project.id,
        groupId: group.id,
        projectCycleId: projectCycle.id,
        groupCycleId: groupCycle.id,
        text: 'Is this supposed to work?',
      });
      const foreignRaw = addRaw({
        id: 'raw-foreign',
        projectId: sibling.id,
        groupId: group.id,
        projectCycleId: feedback.ensureActiveCycle('project', sibling.id).id,
        groupCycleId: groupCycle.id,
        text: 'Other project remark',
      });

      const batch = await toolText(extractor.id, 'get_feedback_raw_batch', { limit: 10 }) as {
        items: { id: string }[];
        categories: string[];
        remaining: number;
      };
      assert.deepEqual(batch.items.map(item => item.id), ['raw-own', 'raw-noise']);
      assert.equal(batch.remaining, 2);
      assert.ok(batch.categories.includes('missed-requirement'));
      assert.ok(batch.categories.includes('instruction-ignored'));

      await assert.rejects(
        () => tools.submit_feedback_extraction.handle(extractor, {
          cards: [{
            raw_id: foreignRaw,
            category: 'code-style',
            severity: 'major',
            what_wrong: 'Wrong',
            expected: 'Right',
          }],
          noise_raw_ids: [],
        }, () => {}),
        /scope/,
      );

      const submitted = await toolText(extractor.id, 'submit_feedback_extraction', {
        cards: [{
          raw_id: ownRaw,
          category: 'code-style',
          severity: 'major',
          what_wrong: 'Wrong spacing',
          expected: 'Follow project style',
        }],
        noise_raw_ids: [noiseRaw],
      }) as { created: number; noise: number; remaining: number };
      assert.deepEqual(submitted, { created: 1, noise: 1, remaining: 0 });

      const projectCards = feedbackRepo.listFeedbackCards({ scope: 'project', scopeId: project.id, cycleId: projectCycle.id });
      const groupCards = feedbackRepo.listFeedbackCards({ scope: 'group', scopeId: group.id, cycleId: groupCycle.id });
      assert.equal(projectCards.length, 1);
      assert.equal(groupCards.length, 1);
      assert.equal(projectCards[0].project_cycle_id, projectCycle.id);
      assert.equal(projectCards[0].group_cycle_id, groupCycle.id);
      assert.equal((projectCards[0] as unknown as Record<string, unknown>).developer_text, undefined);
      assert.equal(projectCards[0].category, 'code-style');
      assert.equal(projectCards[0].stage, 'implementation');
      assert.equal(projectCards[0].source, 'developer');
      assert.equal(projectCards[0].agent_id, 'agent-1');
      assert.equal(projectCards[0].model, 'model-1');

      const repeated = await toolText(extractor.id, 'submit_feedback_extraction', {
        cards: [{
          raw_id: ownRaw,
          category: 'code-style',
          severity: 'major',
          what_wrong: 'Wrong spacing',
          expected: 'Follow project style',
        }],
        noise_raw_ids: [noiseRaw],
      }) as { created: number; noise: number; remaining: number };
      assert.deepEqual(repeated, { created: 0, noise: 0, remaining: 0 });
      assert.equal(feedbackRepo.listFeedbackCards({ scope: 'project', scopeId: project.id, cycleId: projectCycle.id }).length, 1);
    });

    await t.test('late extraction stays bound to the closed source cycle and refreshes its summary', () => {
      const lateProject = createProject({ name: 'Late Project', repo_path: path.join(root, 'late') });
      const sourceCycle = feedback.ensureActiveCycle('project', lateProject.id);
      const rawId = addRaw({
        id: 'raw-late',
        projectId: lateProject.id,
        projectCycleId: sourceCycle.id,
      });
      const closed = feedback.closeCycle(sourceCycle.id);
      const lateExtractor = sessions.createSession({
        project_id: lateProject.id,
        agent_id: agent.id,
        role: 'feedback-extractor',
        policy: 'read-only',
        metadata: { feedback_scope: 'project', feedback_scope_id: lateProject.id },
      });
      const result = feedback.submitExtractionForSession(lateExtractor, {
        cards: [{
          raw_id: rawId,
          category: 'incomplete-fix',
          severity: 'blocker',
          what_wrong: 'Only half fixed',
          expected: 'Fix all call sites',
        }],
        noise_raw_ids: [],
      });
      assert.equal(result.created, 1);
      assert.equal(feedbackRepo.listFeedbackCards({ scope: 'project', scopeId: lateProject.id, cycleId: sourceCycle.id }).length, 1);
      assert.equal(feedbackRepo.listFeedbackCards({ scope: 'project', scopeId: lateProject.id, cycleId: closed.next_cycle.id }).length, 0);
      assert.equal(feedbackRepo.getCycle(sourceCycle.id)?.summary?.remarks_total, 1);
    });

    await t.test('digest clusters repeat remarks, puts single non-blockers on watchlist and includes group projects', async () => {
      const digestGroup = createProject({ kind: 'group', name: 'Digest Group', repo_path: path.join(root, 'dg') });
      const dg1 = createProject({ name: 'DG1', repo_path: path.join(root, 'dg1'), group_id: digestGroup.id });
      const dg2 = createProject({ name: 'DG2', repo_path: path.join(root, 'dg2'), group_id: digestGroup.id });
      const groupCycle = feedback.ensureActiveCycle('group', digestGroup.id);
      const p1Cycle = feedback.ensureActiveCycle('project', dg1.id);
      const p2Cycle = feedback.ensureActiveCycle('project', dg2.id);
      const addCard = (name: string, projectId: string, projectCycleId: string, input: Partial<FeedbackCardDraft>) => {
        const rawId = addRaw({
          id: `raw-${name}`,
          projectId,
          groupId: digestGroup.id,
          taskId: input.task_id ?? `task-${name}`,
          projectCycleId,
          groupCycleId: groupCycle.id,
        });
        const card: FeedbackCardDraft = {
          raw_id: rawId,
          project_id: projectId,
          group_id: digestGroup.id,
          task_id: input.task_id ?? `task-${name}`,
          stage: input.stage ?? 'implementation',
          source: input.source ?? 'developer',
          agent_id: 'a1',
          model: 'm1',
          category: input.category ?? 'code-style',
          severity: input.severity ?? 'major',
          what_wrong: input.what_wrong ?? 'Wrong',
          expected: input.expected ?? 'Right',
          project_cycle_id: projectCycleId,
          group_cycle_id: groupCycle.id,
        };
        assert.equal(feedbackRepo.commitExtractionBatch([card], [rawId]).created, 1);
      };
      addCard('c1', dg1.id, p1Cycle.id, { category: 'code-style', severity: 'major', task_id: 't1' });
      addCard('c2', dg2.id, p2Cycle.id, { category: 'code-style', severity: 'blocker', task_id: 't2', stage: 'review' });
      addCard('c3', dg1.id, p1Cycle.id, { category: 'missing-tests', severity: 'major', task_id: 't3' });
      addCard('c4', dg2.id, p2Cycle.id, { category: 'architecture-drift', severity: 'blocker', task_id: 't4' });

      const digestAnalyzer = sessions.createSession({
        project_id: digestGroup.id,
        agent_id: agent.id,
        role: 'feedback-analyzer',
        policy: 'read-only',
        metadata: { feedback_scope: 'group', feedback_scope_id: digestGroup.id, briefing: feedback.buildAnalyzerBriefing({
          scope: 'group',
          scopeId: digestGroup.id,
          projects: [{ id: dg1.id, name: dg1.name }, { id: dg2.id, name: dg2.name }],
        }) },
      });
      const digest = await toolText(digestAnalyzer.id, 'get_feedback_digest') as {
        cycle: { id: string };
        clusters: { category: string; count: number; task_count: number; critical_count: number; project_count: number; by_stage: Record<string, number>; examples: FeedbackCard[] }[];
        watchlist_singletons: FeedbackCard[];
        scope_projects: { id: string; name: string }[];
        recommendations: unknown[];
      };
      assert.equal(digest.cycle.id, groupCycle.id);
      assert.deepEqual(digest.clusters.map(cluster => cluster.category), ['code-style', 'architecture-drift']);
      const style = digest.clusters[0];
      assert.equal(style.count, 2);
      assert.equal(style.task_count, 2);
      assert.equal(style.critical_count, 1);
      assert.equal(style.project_count, 2);
      assert.equal(style.by_stage.review, 1);
      assert.equal(style.by_stage.implementation, 1);
      assert.equal(style.examples.length, 2);
      assert.equal(style.examples[0].severity, 'blocker');
      assert.deepEqual(digest.watchlist_singletons.map(card => card.category), ['missing-tests']);
      assert.deepEqual(new Set(digest.scope_projects.map(item => item.id)), new Set([dg1.id, dg2.id]));

      const filteredCards = await toolText(digestAnalyzer.id, 'get_feedback_cards', { category: 'code-style', limit: 1 }) as FeedbackCard[];
      assert.equal(filteredCards.length, 1);
      assert.equal(filteredCards[0].category, 'code-style');

      const recommendation = await toolText(digestAnalyzer.id, 'record_cycle_recommendation', {
        kind: 'linter',
        title: 'Enable formatter check',
        detail: 'Run the formatter check in CI',
        categories: ['code-style'],
      }) as { id: string; kind: string; categories: string[] };
      assert.equal(recommendation.kind, 'linter');
      assert.deepEqual(recommendation.categories, ['code-style']);
      assert.equal(feedbackRepo.getCycle(groupCycle.id)?.recommendations.length, 1);
    });

    await t.test('analyzer proposes instructions/skills with feedback_categories and group/child targets only', () => {
      const proposal = proposals.proposeLibraryChange(analyzer.id, {
        action: 'create',
        type: 'skill',
        slug: 'feedback-style-skill',
        title: 'Style skill',
        content: 'Follow the repository style.',
        explanation: 'Reduce code-style remarks',
        targets: [project.id],
        feedback_categories: ['code-style', 'code-style', ' missing-tests '],
      });
      assert.deepEqual(proposal.targets, [project.id]);
      assert.deepEqual(proposal.feedback_categories, ['code-style', 'missing-tests']);
      assert.equal(proposals.getProposal(proposal.id).feedback_categories?.length, 2);

      const groupTarget = proposals.proposeLibraryChange(analyzer.id, {
        action: 'create',
        type: 'skill',
        slug: 'feedback-group-skill',
        title: 'Group skill',
        content: 'Shared process rule.',
        explanation: 'Reduce missing tests',
        targets: [group.id],
        feedback_categories: ['missing-tests'],
      });
      assert.deepEqual(groupTarget.targets, [group.id]);

      assert.throws(() => proposals.proposeLibraryChange(analyzer.id, {
        action: 'create',
        type: 'command',
        slug: 'feedback-command',
        title: 'Command',
        content: 'Should be forbidden.',
        explanation: 'Commands are not allowed',
        targets: [group.id],
      }), /command|instructions and skills/);

      assert.throws(() => proposals.proposeLibraryChange(analyzer.id, {
        action: 'create',
        type: 'skill',
        slug: 'feedback-outsider',
        title: 'Outsider',
        content: 'Not in group.',
        explanation: 'Out of scope',
        targets: [outsider.id],
      }), /group|child/i);

      assert.throws(() => proposals.proposeLibraryChange(analyzer.id, {
        action: 'create',
        type: 'skill',
        slug: 'feedback-invalid-categories',
        title: 'Invalid categories',
        content: 'Text',
        explanation: 'Invalid categories',
        targets: [group.id],
        feedback_categories: [''],
      }), /feedback_categories/);
    });

    await t.test('group analyzer can select a child project for library reads and proposal base text', async () => {
      const childOwnSkill = await library.saveLibraryItem({
        type: 'skill', slug: 'child-own-skill', title: 'Child own skill',
        scope: 'project', targets: [project.id], content: 'Child own skill content',
      });
      await library.saveLibraryItem({
        type: 'plan-template', slug: 'plan_template', title: 'Group plan template',
        scope: 'project', targets: [group.id], content: 'GROUP TEMPLATE',
      });
      const childInstruction = await library.saveLibraryItem({
        type: 'plan-template', slug: 'plan_template', title: 'Child plan template',
        scope: 'project', targets: [project.id], content: 'CHILD TEMPLATE',
      });

      const groupCatalog = await toolText(analyzer.id, 'get_library') as { items: { id: string }[] };
      assert.equal(groupCatalog.items.some(item => item.id === childOwnSkill.id), false);
      const childCatalog = await toolText(analyzer.id, 'get_library', { project_id: project.id }) as { items: { id: string }[] };
      assert.equal(childCatalog.items.some(item => item.id === childOwnSkill.id), true);

      const childItem = await toolText(analyzer.id, 'get_library_item', {
        id: childOwnSkill.id, project_id: project.id,
      }) as { content: string };
      assert.equal(childItem.content, 'Child own skill content');
      await assert.rejects(() => toolText(analyzer.id, 'get_library_item', { id: childOwnSkill.id }), /available/);

      const groupText = await toolText(analyzer.id, 'get_instruction_text', { type: 'plan-template' }) as { content: string };
      assert.equal(groupText.content, 'GROUP TEMPLATE');
      const childText = await toolText(analyzer.id, 'get_instruction_text', {
        type: 'plan-template', project_id: project.id,
      }) as { content: string };
      assert.equal(childText.content, 'CHILD TEMPLATE');
      await assert.rejects(() => toolText(analyzer.id, 'get_library', { project_id: outsider.id }), /child|group/i);

      const proposal = await toolText(analyzer.id, 'propose_library_change', {
        project_id: project.id,
        proposal: {
          action: 'update', type: 'plan-template', slug: 'plan_template', item_id: childInstruction.id,
          title: 'Child plan template', content: 'UPDATED CHILD TEMPLATE',
          explanation: 'Update child template', targets: [project.id], feedback_categories: ['code-style'],
        },
      }) as { project_id: string; targets: string[]; base_content?: string; instruction_snapshot?: { content: string } };
      assert.equal(proposal.project_id, group.id);
      assert.deepEqual(proposal.targets, [project.id]);
      assert.equal(proposal.base_content, 'CHILD TEMPLATE');
      assert.equal(proposal.instruction_snapshot?.content, 'CHILD TEMPLATE');
    });

    await t.test('briefings cover the category vocabulary, noise rules, rule verification and before/after review', () => {
      const extractorBriefing = feedback.buildExtractorBriefing('project', project.id);
      for (const category of [
        'missed-requirement',
        'architecture-drift',
        'api-contract',
        'incomplete-fix',
        'code-style',
        'scope-creep',
        'ux-mismatch',
        'missing-tests',
        'instruction-ignored',
      ]) {
        assert.ok(extractorBriefing.includes(category), category);
      }
      assert.match(extractorBriefing, /get_feedback_raw_batch/);
      assert.match(extractorBriefing, /submit_feedback_extraction/);
      assert.match(extractorBriefing, /\[confirmed: implement\]/);
      assert.match(extractorBriefing, /noise_raw_ids/);
      assert.match(extractorBriefing, /GitLab/);

      const analyzerBriefing = feedback.buildAnalyzerBriefing({ scope: 'group', scopeId: group.id });
      assert.match(analyzerBriefing, /get_feedback_digest/);
      assert.match(analyzerBriefing, /get_feedback_cards/);
      assert.match(analyzerBriefing, /get_library/);
      assert.match(analyzerBriefing, /get_instruction_text/);
      assert.match(analyzerBriefing, /get_library_item/);
      assert.match(analyzerBriefing, /propose_library_change/);
      assert.match(analyzerBriefing, /feedback_categories/);
      assert.match(analyzerBriefing, /record_cycle_recommendation/);
      assert.match(analyzerBriefing, /Было → Стало/);
      assert.match(analyzerBriefing, /доработк/i);
      assert.match(analyzerBriefing, /откат/i);
      assert.match(analyzerBriefing, /сверь|прочитай/i);
      assert.match(analyzerBriefing, /2–4/);
      assert.match(analyzerBriefing, /no_effect/);
      assert.match(analyzerBriefing, /regression/);
      assert.match(analyzerBriefing, /watchlist|разов/i);
      assert.match(analyzerBriefing, /command/);
    });
  } finally {
    getDb().exec('DELETE FROM feedback_runs; DELETE FROM feedback_cycle_tasks; DELETE FROM feedback_cards; DELETE FROM feedback_raw; DELETE FROM feedback_cycles;');
  }
});
