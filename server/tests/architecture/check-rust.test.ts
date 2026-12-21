import test from 'node:test';
import assert from 'node:assert/strict';

const { checkLocalDependencies, DEPENDENCY_LEVELS } = require('../../../scripts/check-rust.cjs');

type LocalDependency = { name: string; path?: string; kind?: string };
type RustPackage = { name: string; dependencies: LocalDependency[] };

const levels = {
  'level0-platform': 0,
  'level0-utils': 0,
  'level1-a': 1,
  'level1-b': 1,
  'level2-a': 2,
  'level2-b': 2,
  'level3-node': 3,
};

function workspace(links: Array<[string, string]>, dependencyLevels = levels): RustPackage[] {
  const byPackage = new Map<string, LocalDependency[]>();
  for (const [from, to] of links) {
    byPackage.set(from, [...(byPackage.get(from) ?? []), { name: to, path: `../${to}` }]);
  }
  return Object.keys(dependencyLevels).map(name => ({
    name,
    dependencies: byPackage.get(name) ?? [],
  }));
}

test('allows higher levels to depend on lower levels', () => {
  assert.doesNotThrow(() => checkLocalDependencies(workspace([
    ['level1-a', 'level0-platform'],
    ['level1-a', 'level0-utils'],
    ['level2-a', 'level0-platform'],
    ['level2-a', 'level1-a'],
    ['level3-node', 'level0-utils'],
    ['level3-node', 'level1-a'],
    ['level3-node', 'level2-a'],
  ]), levels));
});

test('rejects Level 1 -> Level 1 dependencies', () => {
  assert.throws(
    () => checkLocalDependencies(workspace([['level1-a', 'level1-b']]), levels),
    /Dependency level violation: level1-a \(level 1\) cannot depend on level1-b \(level 1\)/,
  );
});

test('rejects Level 2 -> Level 2 dependencies by default', () => {
  assert.throws(
    () => checkLocalDependencies(workspace([['level2-a', 'level2-b']]), levels),
    /Dependency level violation: level2-a \(level 2\) cannot depend on level2-b \(level 2\)/,
  );
  assert.doesNotThrow(() => checkLocalDependencies(
    workspace([['level2-a', 'level2-b']]),
    levels,
    new Set(['level2-a->level2-b']),
  ));
  assert.throws(
    () => checkLocalDependencies(
      workspace([['level1-a', 'level1-b']]),
      levels,
      new Set(['level1-a->level1-b']),
    ),
    /Dependency level violation: level1-a \(level 1\) cannot depend on level1-b \(level 1\)/,
  );
});

test('rejects reverse and upward dependencies', () => {
  for (const [from, to] of [
    ['level0-platform', 'level0-utils'],
    ['level0-platform', 'level1-a'],
    ['level1-a', 'level2-a'],
    ['level2-a', 'level3-node'],
  ]) {
    assert.throws(
      () => checkLocalDependencies(workspace([[from, to]]), levels),
      new RegExp(`Dependency level violation: ${from} \\(level \\d\\) cannot depend on ${to} \\(level \\d\\)`),
    );
  }
});

test('rejects local dependencies with unknown levels and ignores non-local dependencies', () => {
  assert.throws(
    () => checkLocalDependencies([
      ...workspace([]),
      { name: 'level1-a-extra', dependencies: [{ name: 'level0-platform', path: '../plangent-platform' }] },
    ], levels),
    /Unknown Rust package level1-a-extra: add it to DEPENDENCY_LEVELS/,
  );

  const packages = workspace([]).map(pkg => pkg.name === 'level1-a'
    ? { ...pkg, dependencies: [{ name: 'serde' }] }
    : pkg);
  assert.doesNotThrow(() => checkLocalDependencies(packages, levels));
});

test('rejects a workspace missing a crate declared in the dependency levels', () => {
  const packages = workspace([]).filter(pkg => pkg.name !== 'level1-a');
  assert.throws(
    () => checkLocalDependencies(packages, levels),
    /Missing level1-a in the Rust workspace/,
  );
});

test('reserves Level 2 and places the Node bridge at Level 3', () => {
  assert.equal(DEPENDENCY_LEVELS['plangent-agents'], 1);
  assert.equal(DEPENDENCY_LEVELS['plangent-agent-instructions'], 1);
  assert.equal(DEPENDENCY_LEVELS['plangent-node'], 3);
  for (const level of Object.values(DEPENDENCY_LEVELS)) {
    assert.ok(level === 0 || level === 1 || level === 2 || level === 3);
  }
});
