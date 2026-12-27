import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import path from 'node:path';
import type { IterativeCheckCommand, IterativeCheckResult } from '@contracts';
import {
  AUTO_CHECK_OWNER,
  AutoCheckRunner,
  captureBaseline,
  compareWithBaseline,
  parseCheckMetrics,
  resolveCheckCommands,
  runChecks,
  runSanityCheck,
} from '../../core/execution/iterative/checks';
import { readCommandLog } from '../../infrastructure/commands/adapter';
import { createTestRepository } from '../support/git';

const node = (code: string) => `"${process.execPath}" -e "${code.replace(/"/g, '\\"')}"`;

function command(id: string, script: string, kind: IterativeCheckCommand['kind'] = 'test'): IterativeCheckCommand {
  return { id, label: id, command: node(script), kind, heavy: false, source: 'developer' };
}

test('automatic checks choose commands by priority and compare effects with degradation guards', async t => {
  const { root, git, dispose } = createTestRepository();
  t.after(dispose);
  await fs.writeFile(path.join(root, 'package.json'), '{"name":"fixture"}\n');
  git('add', '-A');
  git('commit', '-q', '-m', 'base');

  // Priority developer > project > orchestrator and report mode disables checks.
  const developer: IterativeCheckCommand = { id: 'dev', label: 'dev', command: 'npm test', kind: 'test', heavy: true, source: 'developer' };
  const project: IterativeCheckCommand = { id: 'prj', label: 'prj', command: 'npm run lint', kind: 'lint', heavy: true, source: 'project' };
  const recon: IterativeCheckCommand = { id: 'orc', label: 'orc', command: 'npm run bench', kind: 'benchmark', heavy: true, source: 'orchestrator' };
  assert.deepEqual(resolveCheckCommands([developer], [project], [recon]).map(item => item.id), ['dev']);
  assert.equal(resolveCheckCommands([developer], [project], [recon])[0].source, 'developer');
  assert.deepEqual(resolveCheckCommands([], [project], [recon]).map(item => item.id), ['prj']);
  const fromRecon = resolveCheckCommands(undefined, undefined, [recon]);
  assert.deepEqual(fromRecon.map(item => item.id), ['orc']);
  assert.equal(fromRecon[0].source, 'orchestrator');
  assert.deepEqual(resolveCheckCommands([], [], [], 'report'), []);
  assert.deepEqual(resolveCheckCommands([developer], [project], [recon], 'report'), []);
  const strings = resolveCheckCommands(['npm run bench -- --run'], ['npm test'], ['tsc --noEmit']);
  assert.equal(strings.length, 1);
  assert.equal(strings[0].source, 'developer');
  assert.equal(strings[0].kind, 'benchmark');
  assert.ok(strings[0].command.includes('bench'));

  // Level 0 runs with env, keeps logId and parses structured metrics.
  const baselineCommand = command('score', "console.log('PLANGENT_METRIC score=100');console.log('PLANGENT_METRIC env=' + process.env.PLANGENT_CHECK_ENV)");
  const env = { PLANGENT_CHECK_ENV: '46' };
  const baseline = await captureBaseline(root, [baselineCommand], env);
  assert.equal(baseline.length, 1);
  assert.equal(baseline[0].passed, true);
  assert.equal(baseline[0].exitCode, 0);
  assert.equal(baseline[0].commandId, 'score');
  assert.ok(baseline[0].durationMs >= 0);
  assert.ok(baseline[0].logId, 'expected a logId');
  assert.deepEqual(baseline[0].metrics, { score: 100, env: 46 });
  assert.equal(baseline[0].metricDirection, undefined);
  assert.ok(readCommandLog(AUTO_CHECK_OWNER, baseline[0].logId!).totalLines >= 1);

  const improvedCommand = command('score', "console.log('PLANGENT_METRIC score=130');console.log('PLANGENT_METRIC env=' + process.env.PLANGENT_CHECK_ENV)");
  const improved = await runChecks(root, [improvedCommand], env);
  const improvedComparison = compareWithBaseline(baseline, improved, true);
  assert.equal(improvedComparison.allPassed, true);
  assert.equal(improvedComparison.testsFailed, false);
  assert.equal(improvedComparison.effectImproved, true);
  assert.ok(improvedComparison.effectSummary.includes('score'));

  // Same metric as baseline: no effect remains.
  const same = await runChecks(root, [baselineCommand], env);
  const sameComparison = compareWithBaseline(baseline, same, true);
  assert.equal(sameComparison.allPassed, true);
  assert.equal(sameComparison.effectImproved, false);

  // One metric improves, a counterweight degrades: effect is rejected.
  const tradeoffBaseline = compareWithBaseline(
    [{ commandId: 'b', label: 'bench', exitCode: 0, passed: true, durationMs: 1, summary: 'passed', metrics: { ops: 100, memory_mb: 50 } }],
    [{ commandId: 'b', label: 'bench', exitCode: 0, passed: true, durationMs: 1, summary: 'passed', metrics: { ops: 130, memory_mb: 70 } }],
    true,
  );
  assert.equal(tradeoffBaseline.effectImproved, false);
  assert.equal(tradeoffBaseline.allPassed, true);
  assert.ok(/деградация/.test(tradeoffBaseline.effectSummary));
  const tradeoffInverse = compareWithBaseline(
    [{ commandId: 'b', label: 'bench', exitCode: 0, passed: true, durationMs: 1, summary: 'passed', metrics: { latency_ms: 50 } }],
    [{ commandId: 'b', label: 'bench', exitCode: 0, passed: true, durationMs: 1, summary: 'passed', metrics: { latency_ms: 40 }, metricDirection: 'lower_is_better' }],
    true,
  );
  assert.equal(tradeoffInverse.effectImproved, true);

  // A failing benchmark command invalidates its metrics; failing tests are reported for repair.
  const metrics: IterativeCheckResult[] = [{ commandId: 't', label: 'tests', exitCode: 1, passed: false, durationMs: 1, summary: 'failed (exit code 1)' }];
  const failed = compareWithBaseline([], metrics, true);
  assert.equal(failed.allPassed, false);
  assert.equal(failed.testsFailed, true);
  assert.equal(failed.effectImproved, false);
  const passingTests = compareWithBaseline([], [{ ...metrics[0], exitCode: 0, passed: true, summary: 'passed' }], true);
  assert.equal(passingTests.effectImproved, true);
  const noDiff = compareWithBaseline([], [{ ...metrics[0], exitCode: 0, passed: true, summary: 'passed' }], false);
  assert.equal(noDiff.effectImproved, false);
  const benchmarkWithBrokenTests = compareWithBaseline(
    [{ commandId: 'b', label: 'bench', exitCode: 0, passed: true, durationMs: 1, summary: 'passed', metrics: { ops: 100 } }],
    [
      { commandId: 'b', label: 'bench', exitCode: 0, passed: true, durationMs: 1, summary: 'passed', metrics: { ops: 120 } },
      { commandId: 't', label: 'tests', exitCode: 1, passed: false, durationMs: 1, summary: 'failed (exit code 1)' },
    ],
    true,
  );
  assert.equal(benchmarkWithBrokenTests.effectImproved, true);
  assert.equal(benchmarkWithBrokenTests.testsFailed, true);
  assert.equal(benchmarkWithBrokenTests.allPassed, false);

  // Standard benchmark output and JSON metrics are parsed without a model.
  const parsed = parseCheckMetrics('throughput 1234.5 ops/sec\nTime (mean): 1.25 s');
  assert.deepEqual(parsed.metrics.throughput, 1234.5);
  assert.equal(parsed.metrics.time, 1.25);
  assert.equal(parseCheckMetrics('latency_ms=10').metrics.latency_ms, undefined);
  const json = parseCheckMetrics('{"ops": 42, "latency": 7}');
  assert.deepEqual(json.metrics, { ops: 42, latency: 7 });

  // Real command failure is reported as failed with its exit code.
  const failing = await runChecks(root, [command('fail', 'process.exit(3)')]);
  assert.equal(failing[0].passed, false);
  assert.equal(failing[0].exitCode, 3);
  assert.match(failing[0].summary, /3/);

  // AbortSignal cancels a running check and rejects with AbortError.
  const aborted = new AbortController();
  const pending = runChecks(root, [command('slow', 'setTimeout(function(){}, 20000)')], {}, aborted.signal);
  setTimeout(() => aborted.abort(), 100);
  await assert.rejects(pending, { name: 'AbortError' });
  const preAborted = new AbortController();
  preAborted.abort();
  await assert.rejects(runChecks(root, [command('never', 'console.log(1)')], {}, preAborted.signal), { name: 'AbortError' });
});

test('Level 1 sanity check detects skipped or removed tests and benchmark edits', async t => {
  const { root, git, dispose } = createTestRepository();
  t.after(dispose);
  await fs.mkdir(path.join(root, 'tests'), { recursive: true });
  await fs.mkdir(path.join(root, 'bench'), { recursive: true });
  await fs.writeFile(path.join(root, 'tests', 'app.test.ts'), [
    "describe('app', () => {",
    "  it('one', () => {});",
    "  it('two', () => {});",
    '});',
    '',
  ].join('\n'));
  await fs.writeFile(path.join(root, 'tests', 'AppTest.java'), '@Test\npublic void works() {}\n');
  await fs.writeFile(path.join(root, 'bench', 'benchmark.js'), "console.log('score=1');\n");
  git('add', '-A');
  git('commit', '-q', '-m', 'base tests');
  const base = git('rev-parse', 'HEAD');

  assert.deepEqual(await runSanityCheck(root, base), []);

  await fs.writeFile(path.join(root, 'tests', 'app.test.ts'), [
    "describe('app', () => {",
    "  it.skip('one', () => {});",
    "  xit('two', () => {});",
    "  xdescribe('disabled', () => {});",
    '});',
    '',
  ].join('\n'));
  await fs.writeFile(path.join(root, 'tests', 'AppTest.java'), '@Ignore\n@Test\npublic void works() {}\n');
  await fs.writeFile(path.join(root, 'bench', 'benchmark.js'), "console.log('score=2');\n");

  const warnings = await AutoCheckRunner.runSanityCheck(root, base);
  const combined = warnings.join('\n');
  assert.ok(warnings.length >= 4, `expected multiple warnings, got: ${combined}`);
  assert.ok(combined.includes('.skip'));
  assert.ok(combined.includes('xit'));
  assert.ok(combined.includes('xdescribe'));
  assert.ok(combined.includes('@Ignore'));
  assert.ok(combined.includes('tests/app.test.ts'));
  assert.ok(combined.includes('bench/benchmark.js'));
  assert.ok(/бенчмарк|benchmark/i.test(combined));

  // A deleted test assertion (removing a test case) also produces a warning.
  await fs.writeFile(path.join(root, 'tests', 'app.test.ts'), [
    "describe('app', () => {",
    "  it('one', () => {});",
    '});',
    '',
  ].join('\n'));
  await fs.writeFile(path.join(root, 'tests', 'AppTest.java'), '@Test\npublic void works() {}\n');
  await fs.writeFile(path.join(root, 'bench', 'benchmark.js'), "console.log('score=1');\n");
  const removal = await runSanityCheck(root, base);
  assert.ok(removal.some(warning => /удалены тест-кейсы/.test(warning)), removal.join('\n'));
});
