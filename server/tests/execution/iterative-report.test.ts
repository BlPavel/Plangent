import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import type { IterativeCheckedArea, IterativeFinding, IterativeRun } from '@contracts';

const temporary = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-iterative-report-'));
process.env.PLANGENT_DATA_DIR = path.join(temporary, 'data');

function finding(id: string, overrides: Partial<IterativeFinding> = {}): IterativeFinding {
  return {
    id,
    iterationId: null,
    title: `Finding ${id}`,
    category: 'performance',
    severity: 'high',
    locations: [{ file: 'src/tasks.ts', startLine: 10, endLine: 25 }],
    description: `Description of ${id}`,
    recommendation: `Recommendation for ${id}`,
    status: 'open',
    linkedTaskIds: [],
    createdAt: '2026-01-01 10:00:00.000',
    ...overrides,
  };
}

function area(id: string, label: string, note: string): IterativeCheckedArea {
  return { id, area: label, note };
}

test('audit report store materializes and exports deduplicated report across worktree removal', async t => {
  await import('../../core-services');
  const { initializeAgentPresets } = await import('../../core/settings');
  initializeAgentPresets();
  const { initSessions } = await import('../../core/agents');
  initSessions();
  const { closeDb } = await import('../../infrastructure/db/schema');
  const projects = await import('../../core/projects');
  const tasks = await import('../../core/tasks');
  const taskFiles = await import('../../core/tasks/task-files');
  const workspaces = await import('../../core/workspaces');
  const repository = await import('../../infrastructure/db/repositories/execution/iterative');
  const report = await import('../../core/execution/iterative/report');

  try {
    const repoPath = path.join(temporary, 'repo');
    fs.mkdirSync(repoPath, { recursive: true });
    const git = (...args: string[]) => execFileSync('git', ['-c', 'core.autocrlf=false', ...args], {
      cwd: repoPath, encoding: 'utf8', windowsHide: true, stdio: 'pipe',
    }).trim();
    git('init', '-b', 'main');
    git('config', 'user.name', 'Report Test');
    git('config', 'user.email', 'report@example.invalid');
    fs.writeFileSync(path.join(repoPath, 'src.ts'), 'export const value = 1;\n');
    fs.writeFileSync(path.join(repoPath, '.gitignore'), '.plangent/\n');
    git('add', '-A');
    git('commit', '-q', '-m', 'base');

    const project = projects.createProject({ name: 'Iterative report', repo_path: repoPath, hide_from_git: false });
    const task = tasks.createTask({ project_id: project.id, key: 'Audit-7', title: 'Audit report' });
    const run: IterativeRun = {
      id: 'run-report',
      taskId: task.id,
      projectId: project.id,
      goal: 'Провести аудит производительности SQLite',
      outputMode: 'report',
      constraints: '',
      extractedConstraints: '',
      checkCommands: [],
      baselineChecks: [],
      maxIterations: 5,
      maxFixAttempts: 2,
      maxNoProgress: 2,
      pauseAfterRecon: false,
      status: 'running',
      phase: 'executing',
      currentIteration: 1,
      noProgressCount: 0,
      pauseRequested: false,
      orchestratorSessionId: null,
      baseCommit: null,
      activeCheckpointSha: null,
      finalSummary: null,
      stopReason: null,
      finalReviewSessionId: null,
      finalReviewSummary: null,
      directions: [],
      iterations: [],
      findings: [],
      checkedAreas: [],
      createdAt: '2026-01-01 09:00:00.000',
      updatedAt: '2026-01-01 09:00:00.000',
    };
    repository.createIterativeRun(run);
    const reportPath = taskFiles.getIterativeReportPath(repoPath, task.key);

    // Intermediate iteration findings are persisted and materialized synchronously.
    const first = finding('f1', {
      title: 'N+1 queries in task list',
      category: 'performance',
      severity: 'high',
      locations: [{ file: 'src/tasks.ts', startLine: 10, endLine: 25 }],
      description: 'Запрос выполняется в цикле.',
      recommendation: 'Загрузить задачи пачкой.',
    });
    const second = finding('f2', {
      title: 'Unbounded cache growth',
      category: 'memory',
      severity: 'medium',
      locations: [{ file: 'src/cache.ts', startLine: 42 }],
      description: 'Кэш не ограничен по размеру.',
      recommendation: 'Добавить LRU-лимит.',
    });
    const saved = report.saveIterationFindings(run.id, [first, second], [area('a1', 'Auth flow', 'Проверено вручную')]);
    assert.deepEqual(saved.findings.map(item => item.id), ['f1', 'f2']);
    assert.deepEqual(saved.checkedAreas.map(item => item.id), ['a1']);
    assert.ok(fs.existsSync(reportPath), 'report file must be materialized after adding findings');
    let markdown = fs.readFileSync(reportPath, 'utf8');
    assert.ok(markdown.includes(run.goal));
    assert.ok(markdown.includes('N+1 queries in task list'));
    assert.ok(markdown.includes('Загрузить задачи пачкой.'));
    assert.ok(markdown.includes('src/tasks.ts:10-25'));
    assert.ok(markdown.includes('Auth flow'));
    assert.ok(markdown.includes('_Итоговое резюме ещё не сформировано._'));
    assert.ok(markdown.includes('Unbounded cache growth'));

    const third = finding('f3', {
      title: 'Missing index on events',
      category: 'database',
      severity: 'low',
      locations: [{ file: 'src/events.ts', startLine: 7, endLine: 9 }],
      description: 'Таблица растёт, индекс отсутствует.',
      recommendation: 'Добавить индекс по task_id.',
    });
    report.saveIterationFindings(run.id, [third], [area('a2', 'Cache invalidation', '')]);
    markdown = fs.readFileSync(reportPath, 'utf8');
    assert.ok(markdown.includes('Missing index on events'));
    assert.ok(markdown.includes('Cache invalidation'));
    assert.ok(markdown.includes('Auth flow'));

    // Consolidation deduplicates findings and checked areas, stores the summary with Mermaid and rewrites the artifact.
    const summary = [
      '## Итог',
      '',
      '```mermaid',
      'flowchart LR',
      '  API --> DB',
      '```',
      '',
      'Главный вывод: узкое место в запросах к БД.',
    ].join('\n');
    const duplicate = finding('f1-duplicate', {
      title: 'n+1 queries in task list',
      category: 'PERFORMANCE',
      locations: [{ file: 'src/tasks.ts', startLine: 10, endLine: 25 }],
      description: 'Дубликат той же проблемы.',
      recommendation: 'Загрузить пачкой.',
    });
    const consolidated = report.publishConsolidatedReport(run.id, {
      summary,
      findings: [first, duplicate, third],
      checkedAreas: [
        area('a1', 'Auth flow', 'Проверено вручную'),
        area('a1-dup', 'auth flow', 'Дубль'),
        area('a2', 'Cache invalidation', ''),
      ],
    });
    assert.equal(consolidated.finalSummary, summary);
    assert.deepEqual(consolidated.findings.map(item => item.id), ['f1', 'f3']);
    assert.deepEqual(consolidated.checkedAreas.map(item => item.id), ['a1', 'a2']);
    assert.ok(consolidated.checkedAreas[0].note.includes('Проверено вручную'));
    assert.ok(consolidated.checkedAreas[0].note.includes('Дубль'));
    markdown = fs.readFileSync(reportPath, 'utf8');
    assert.ok(markdown.includes('```mermaid'));
    assert.ok(markdown.includes('flowchart LR'));
    assert.ok(markdown.includes('Главный вывод: узкое место в запросах к БД.'));
    assert.equal(markdown.split('N+1 queries in task list').length - 1, 1);
    assert.ok(!markdown.includes('n+1 queries in task list'));
    assert.ok(markdown.includes('Проверено — проблем не найдено (2)'));
    assert.equal(markdown.split('Auth flow').length - 1, 1);
    assert.ok(markdown.includes('Missing index on events'));
    assert.deepEqual(repository.getIterativeRun(run.id)?.findings.map(item => item.id), ['f1', 'f3']);

    // Markdown export can be generated whole or filtered by findingIds.
    const fullExport = report.exportReport(run.id);
    assert.ok(fullExport.markdown.includes('N+1 queries in task list'));
    assert.ok(fullExport.markdown.includes('Missing index on events'));
    assert.equal(fullExport.savedPath, undefined);
    const filtered = report.exportReport(run.id, { findingIds: ['f3'] });
    assert.ok(filtered.markdown.includes('Missing index on events'));
    assert.ok(!filtered.markdown.includes('N+1 queries in task list'));
    assert.ok(filtered.markdown.includes('Главный вывод'));
    assert.throws(() => report.exportReport(run.id, { findingIds: ['missing'] }), /не найдена/i);

    // Export writes a safe targetPath (project-relative and absolute outside the project).
    const relativeTarget = path.join('docs', 'audit-report.md');
    const relativeExport = report.exportReport(run.id, { targetPath: relativeTarget });
    assert.equal(relativeExport.savedPath, path.resolve(repoPath, relativeTarget));
    assert.equal(fs.readFileSync(relativeExport.savedPath!, 'utf8'), relativeExport.markdown);
    assert.deepEqual(relativeExport.markdown, fullExport.markdown);
    const absoluteTarget = path.join(temporary, 'external-exports', 'audit.md');
    const selectedExport = report.exportReport(run.id, { findingIds: ['f1'], targetPath: absoluteTarget });
    assert.equal(selectedExport.savedPath, path.resolve(absoluteTarget));
    assert.equal(fs.readFileSync(absoluteTarget, 'utf8'), selectedExport.markdown);
    assert.ok(selectedExport.markdown.includes('N+1 queries in task list'));
    assert.ok(!selectedExport.markdown.includes('Missing index on events'));
    assert.throws(() => report.exportReport(run.id, { targetPath: '../escape.md' }), /внутри проекта/);
    assert.throws(() => report.exportReport(run.id, { targetPath: 'docs/report.txt' }), /\.md/);
    assert.throws(() => report.exportReport(run.id, { targetPath: path.join(repoPath, '.git', 'report.md') }), /\.git/);

    // Findings are atomically marked converted with linked task ids and the artifact is refreshed.
    const converted = report.markFindingsConverted(run.id, ['f1'], 'created-task-1');
    const convertedFinding = converted.findings.find(item => item.id === 'f1');
    assert.equal(convertedFinding?.status, 'converted');
    assert.deepEqual(convertedFinding?.linkedTaskIds, ['created-task-1']);
    assert.equal(converted.findings.find(item => item.id === 'f3')?.status, 'open');
    const convertedAgain = report.markFindingsConverted(run.id, ['f1'], ['created-task-2']);
    assert.deepEqual(convertedAgain.findings.find(item => item.id === 'f1')?.linkedTaskIds,
      ['created-task-1', 'created-task-2']);
    markdown = fs.readFileSync(reportPath, 'utf8');
    assert.ok(markdown.includes('преобразована в задачи'));
    assert.ok(markdown.includes('created-task-1, created-task-2'));

    // The report file and SQLite rows survive removal of the task's worktree.
    const workspace = await workspaces.createReadonlyWorkspace(task.id, { baseRef: 'main' });
    assert.equal(workspace.mode, 'readonly');
    assert.ok(fs.existsSync(workspace.path));
    assert.ok(path.resolve(reportPath).startsWith(path.resolve(repoPath) + path.sep));
    assert.ok(!path.resolve(reportPath).startsWith(path.resolve(workspace.path) + path.sep));
    await workspaces.removeWorkspace(workspace.id, { discard: true });
    assert.equal(fs.existsSync(workspace.path), false);
    assert.ok(fs.existsSync(reportPath), 'report artifact must stay after worktree removal');
    assert.ok(fs.readFileSync(reportPath, 'utf8').includes('created-task-2'));
    const persisted = repository.getIterativeRun(run.id);
    assert.equal(persisted?.finalSummary, summary);
    assert.deepEqual(persisted?.findings.map(item => item.id), ['f1', 'f3']);
    assert.equal(persisted?.findings.find(item => item.id === 'f1')?.status, 'converted');
    assert.deepEqual(persisted?.findings.find(item => item.id === 'f1')?.linkedTaskIds,
      ['created-task-1', 'created-task-2']);
    assert.deepEqual(persisted?.checkedAreas.map(item => item.id), ['a1', 'a2']);

    // Explicit materialization returns the artifact path.
    const rendered = report.materializeReport(run.id);
    assert.equal(rendered.path, reportPath);
    assert.equal(rendered.markdown, fs.readFileSync(reportPath, 'utf8'));
  } finally {
    closeDb();
    fs.rmSync(temporary, { recursive: true, force: true });
  }
});
