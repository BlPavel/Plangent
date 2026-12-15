import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

test('queue orchestrator instruction: registered text type with built-in default, project-group-global cascade and no agent files', async () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-orchestrator-instruction-'));
  const cwd = process.cwd();
  process.chdir(root);
  process.env.PLANGENT_DATA_DIR = path.join(root, 'data');
  const { getDb } = await import('../../infrastructure/db/schema');
  const { createProject } = await import('../../core-services').then(() => import('../../core/projects'));
  const library = await import('../../core-services').then(() => import('../../core/library/index'));
  const files = await import('../../core-services').then(() => import('../../core/library/library-manager'));
  const { syncItem } = await import('../../core-services').then(() => import('../../core/library/syncer'));
  const { instructionTextState } = await import('../../core-services').then(() => import('../../core/library/instruction-texts'));
  const { resolveQueueOrchestratorInstruction } = await import('../../core-services').then(() => import('../../core/library/index'));
  const { DEFAULT_QUEUE_ORCHESTRATOR_INSTRUCTION } = await import('../../core-services').then(() => import('../../core/library/builtins'));
  const { librarySectionForType } = await import('../../../common/library-registry');
  try {
    const group = createProject({ name: 'Group', kind: 'group', hide_from_git: false });
    const project = createProject({ name: 'Project', repo_path: path.join(root, 'project'), group_id: group.id, hide_from_git: false });

    assert.equal(librarySectionForType('global', 'queue-orchestrator-instruction'), 'queue-orchestrator');
    assert.equal(librarySectionForType('project', 'queue-orchestrator-instruction'), 'queue-orchestrator');
    assert.match(DEFAULT_QUEUE_ORCHESTRATOR_INSTRUCTION, /read-only/i);
    assert.match(DEFAULT_QUEUE_ORCHESTRATOR_INSTRUCTION, /escalat/i);
    assert.match(DEFAULT_QUEUE_ORCHESTRATOR_INSTRUCTION, /terminal/i);

    assert.equal(resolveQueueOrchestratorInstruction(project.id), DEFAULT_QUEUE_ORCHESTRATOR_INSTRUCTION);
    const globalDefault = instructionTextState('queue-orchestrator-instruction', 'global');
    assert.equal(globalDefault.content, DEFAULT_QUEUE_ORCHESTRATOR_INSTRUCTION);
    assert.equal(globalDefault.default_content, DEFAULT_QUEUE_ORCHESTRATOR_INSTRUCTION);
    assert.equal(globalDefault.source.level, 'default');
    assert.equal(globalDefault.own, null);
    const projectDefault = instructionTextState('queue-orchestrator-instruction', 'project', project.id);
    assert.equal(projectDefault.content, DEFAULT_QUEUE_ORCHESTRATOR_INSTRUCTION);
    assert.equal(projectDefault.source.level, 'default');
    assert.equal(projectDefault.own, null);

    const make = async (scope: 'global' | 'project', targets: string[], content: string) => {
      const item = library.createLibraryItem({ type: 'queue-orchestrator-instruction', slug: 'queue_orchestrator_instruction', title: 'Оркестратор очереди', scope, targets });
      files.writeItemContent(item, content);
      await syncItem(item);
      return item;
    };

    const global = await make('global', [], 'Global orchestrator rules');
    assert.equal(resolveQueueOrchestratorInstruction(project.id), 'Global orchestrator rules');
    const globalState = instructionTextState('queue-orchestrator-instruction', 'global');
    assert.equal(globalState.content, 'Global orchestrator rules');
    assert.equal(globalState.source.item_id, global.id);
    assert.equal(globalState.own?.id, global.id);
    const projectGlobal = instructionTextState('queue-orchestrator-instruction', 'project', project.id);
    assert.equal(projectGlobal.content, 'Global orchestrator rules');
    assert.equal(projectGlobal.source.level, 'global');
    assert.equal(projectGlobal.source.item_id, global.id);

    await make('project', [group.id], 'Group orchestrator rules');
    assert.equal(resolveQueueOrchestratorInstruction(project.id), 'Group orchestrator rules');
    const projectGroup = instructionTextState('queue-orchestrator-instruction', 'project', project.id);
    assert.equal(projectGroup.content, 'Group orchestrator rules');
    assert.equal(projectGroup.source.level, 'group');
    assert.equal(projectGroup.source.project_id, group.id);
    assert.equal(projectGroup.inherited?.content, 'Group orchestrator rules');

    const own = await make('project', [project.id], 'Project orchestrator rules');
    assert.equal(resolveQueueOrchestratorInstruction(project.id), 'Project orchestrator rules');
    const projectOwn = instructionTextState('queue-orchestrator-instruction', 'project', project.id);
    assert.equal(projectOwn.content, 'Project orchestrator rules');
    assert.equal(projectOwn.source.level, 'own');
    assert.equal(projectOwn.own?.content, 'Project orchestrator rules');
    assert.equal(projectOwn.inherited?.content, 'Group orchestrator rules');

    library.updateLibraryItem(own.id, { enabled: false });
    assert.equal(resolveQueueOrchestratorInstruction(project.id), 'Group orchestrator rules');

    // The instruction is service-only: it never appears in agent folders.
    for (const dir of ['.claude', '.agents']) {
      assert.equal(fs.existsSync(path.join(project.repo_path, dir)), false);
    }
  } finally {
    getDb().close();
    process.chdir(cwd);
    fs.rmSync(root, { recursive: true, force: true });
  }
});
