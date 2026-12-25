import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';

const { checkLocalDependencies, checkUncheckedUsage, DEPENDENCY_LEVELS } = require('../../../scripts/check-rust.cjs');

type LocalDependency = { name: string; path?: string; kind?: string };
type RustPackage = { name: string; dependencies: LocalDependency[]; manifest_path?: string };

const levels = {
  'level0-platform': 0,
  'level0-utils': 0,
  'level0-builtins': 0,
  'level1-owner': 1,
  'level1-other': 1,
  'level1-a': 1,
  'level1-b': 1,
  'level2-a': 2,
  'level2-b': 2,
  'level3-wf': 3,
  'level4-node': 4,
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

function tempPackages(
  t: { after(fn: () => void): void },
  definitions: Array<{ name: string; files: Record<string, string> }>,
): RustPackage[] {
  const root = mkdtempSync(path.join(tmpdir(), 'plangent-check-rust-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  return definitions.map(definition => {
    const directory = path.join(root, definition.name);
    mkdirSync(directory, { recursive: true });
    const manifest = path.join(directory, 'Cargo.toml');
    writeFileSync(manifest, `[package]\nname = "${definition.name}"\nversion = "0.0.0"\n`, 'utf8');
    for (const [relative, content] of Object.entries(definition.files)) {
      const target = path.join(directory, relative);
      mkdirSync(path.dirname(target), { recursive: true });
      writeFileSync(target, content, 'utf8');
    }
    return { name: definition.name, manifest_path: manifest, dependencies: [] };
  });
}

test('allows higher levels to depend on lower levels and horizontal links for levels above 0', () => {
  assert.doesNotThrow(() => checkLocalDependencies(workspace([
    ['level1-owner', 'level0-platform'],
    ['level1-owner', 'level0-utils'],
    ['level1-owner', 'level1-other'],
    ['level1-other', 'level0-builtins'],
    ['level2-a', 'level0-platform'],
    ['level2-a', 'level1-a'],
    ['level2-a', 'level2-b'],
    ['level3-wf', 'level0-utils'],
    ['level3-wf', 'level1-a'],
    ['level3-wf', 'level2-a'],
    ['level3-wf', 'level3-wf'],
    ['level4-node', 'level0-utils'],
    ['level4-node', 'level1-a'],
    ['level4-node', 'level2-a'],
    ['level4-node', 'level3-wf'],
    ['level4-node', 'level4-node'],
  ]), levels));
});

test('rejects all local dependencies of Level 0 crates, including other Level 0 crates', () => {
  for (const [from, to] of [
    ['level0-platform', 'level0-utils'],
    ['level0-platform', 'level0-builtins'],
    ['level0-utils', 'level0-platform'],
    ['level0-builtins', 'level1-a'],
  ]) {
    assert.throws(
      () => checkLocalDependencies(workspace([[from, to]]), levels),
      new RegExp(`Dependency level violation: ${from} \\(level 0\\) cannot depend on ${to} \\(level \\d\\)`),
    );
  }
});

test('rejects upward dependencies', () => {
  for (const [from, to] of [
    ['level0-platform', 'level1-a'],
    ['level1-a', 'level2-a'],
    ['level1-a', 'level3-wf'],
    ['level1-a', 'level4-node'],
    ['level2-a', 'level3-wf'],
    ['level2-a', 'level4-node'],
    ['level3-wf', 'level4-node'],
  ]) {
    assert.throws(
      () => checkLocalDependencies(workspace([[from, to]]), levels),
      new RegExp(`Dependency level violation: ${from} \\(level \\d+\\) cannot depend on ${to} \\(level \\d+\\)`),
    );
  }
});

test('rejects local dependencies with unknown levels and ignores non-local dependencies', () => {
  assert.throws(
    () => checkLocalDependencies([
      ...workspace([]),
      { name: 'level1-extra', dependencies: [{ name: 'level0-platform', path: '../plangent-platform' }] },
    ], levels),
    /Unknown Rust package level1-extra: add it to DEPENDENCY_LEVELS/,
  );

  const packages = workspace([]).map(pkg => pkg.name === 'level1-a'
    ? { ...pkg, dependencies: [{ name: 'serde' }] }
    : pkg);
  assert.doesNotThrow(() => checkLocalDependencies(packages, levels));

  assert.throws(
    () => checkLocalDependencies([
      ...workspace([]),
      {
        name: 'level1-extra',
        dependencies: [{ name: 'external-only', path: '../external-only' }],
      },
    ], { ...levels, 'level1-extra': 1 }),
    /cannot depend on external-only \(unknown level\)/,
  );
});

test('rejects a workspace missing a crate declared in the dependency levels', () => {
  const packages = workspace([]).filter(pkg => pkg.name !== 'level1-a');
  assert.throws(
    () => checkLocalDependencies(packages, levels),
    /Missing level1-a in the Rust workspace/,
  );
});

test('places crates in the five-level scheme with Level 2 reserved and plangent-node at Level 4', () => {
  assert.equal(DEPENDENCY_LEVELS['plangent-platform'], 0);
  assert.equal(DEPENDENCY_LEVELS['plangent-utils'], 0);
  assert.equal(DEPENDENCY_LEVELS['plangent-builtins'], 0);
  for (const crate of [
    'plangent-agent-instructions',
    'plangent-agents',
    'plangent-commands',
    'plangent-files',
    'plangent-git',
    'plangent-integrations',
    'plangent-projects',
    'plangent-settings',
    'plangent-terminals',
  ]) {
    assert.equal(DEPENDENCY_LEVELS[crate], 1, `${crate} must be at Level 1`);
  }
  assert.equal(DEPENDENCY_LEVELS['plangent-node'], 4);
  for (const level of Object.values(DEPENDENCY_LEVELS) as number[]) {
    assert.ok(level >= 0 && level <= 4);
  }
});

test('checkUncheckedUsage allows ::unchecked in Level 3 workflows and owner Level 1 tests', t => {
  const packages = tempPackages(t, [
    {
      name: 'level1-owner',
      files: {
        'src/lib.rs': [
          'pub mod unchecked;',
          '',
          '#[cfg(test)]',
          'mod tests {',
          '    #[test]',
          '    fn calls_unchecked() { crate::unchecked::save(); }',
          '}',
          '',
        ].join('\n'),
        'src/unchecked.rs': 'pub fn save() {}\n',
        'tests/integration.rs': 'use level1_owner::unchecked;\n#[test]\nfn works() { level1_owner::unchecked::save(); }\n',
      },
    },
    {
      name: 'level3-wf',
      files: {
        'src/lib.rs': 'pub fn run() { plangent_settings::unchecked::save(); }\n',
      },
    },
  ]);
  assert.doesNotThrow(() => checkUncheckedUsage(packages, levels));
});

test('checkUncheckedUsage rejects ::unchecked references in Level 4 and other Level 1 crates', t => {
  const packages = tempPackages(t, [
    {
      name: 'level4-node',
      files: {
        'src/lib.rs': 'pub fn bridge() { plangent_settings::unchecked::save(); }\n',
      },
    },
    {
      name: 'level1-other',
      files: {
        'src/lib.rs': 'pub fn call() { plangent_settings::unchecked::save(); }\n',
      },
    },
  ]);
  assert.throws(
    () => checkUncheckedUsage(packages, levels),
    /Unchecked usage violation: level4-node \(level 4\) references ::unchecked in src\/lib\.rs:1/,
  );
  assert.throws(
    () => checkUncheckedUsage([packages[1]], levels),
    /Unchecked usage violation: level1-other \(level 1\) references ::unchecked in src\/lib\.rs:1/,
  );
});

test('checkUncheckedUsage rejects unchecked imports in tests of non-owner crates', t => {
  const packages = tempPackages(t, [
    {
      name: 'level4-node',
      files: {
        'src/lib.rs': 'pub fn ok() {}\n',
        'tests/integration.rs': 'use plangent_settings::unchecked;\n#[test]\nfn works() {}\n',
      },
    },
    {
      name: 'level1-other',
      files: {
        'src/lib.rs': 'pub fn ok() {}\n',
        'tests/integration.rs': 'fn call() { plangent_settings::unchecked::save(); }\n',
      },
    },
  ]);
  assert.throws(
    () => checkUncheckedUsage([packages[0]], levels),
    /Unchecked usage violation: level4-node \(level 4\) references .*unchecked.* in tests\/integration\.rs:1/,
  );
  assert.throws(
    () => checkUncheckedUsage([packages[1]], levels),
    /Unchecked usage violation: level1-other \(level 1\) references ::unchecked in tests\/integration\.rs:1/,
  );
});

test('checkUncheckedUsage rejects unchecked imports in Level 2 crates', t => {
  const packages = tempPackages(t, [
    {
      name: 'level2-a',
      files: {
        'src/lib.rs': [
          'use plangent_settings::{unchecked};',
          'pub fn call() { unchecked::save(); }',
          '',
        ].join('\n'),
      },
    },
  ]);
  assert.throws(
    () => checkUncheckedUsage(packages, levels),
    /Unchecked usage violation: level2-a \(level 2\) references .*unchecked.* in src\/lib\.rs:1/,
  );
});

test('checkUncheckedUsage rejects non-test code in the owner crate but ignores comments and strings', t => {
  const owner = tempPackages(t, [
    {
      name: 'level1-owner',
      files: {
        'src/lib.rs': 'pub mod unchecked;\npub fn production() { crate::unchecked::save(); }\n',
        'src/unchecked.rs': 'pub fn save() {}\n',
      },
    },
  ]);
  assert.throws(
    () => checkUncheckedUsage(owner, levels),
    /Unchecked usage violation: level1-owner \(level 1\) references ::unchecked in src\/lib\.rs:2/,
  );

  const clean = tempPackages(t, [
    {
      name: 'level4-node',
      files: {
        'src/lib.rs': [
          '// plangent_settings::unchecked::save();',
          'const TEXT: &str = "plangent_settings::unchecked::save()";',
          'pub fn ok() {}',
          '',
        ].join('\n'),
      },
    },
  ]);
  assert.doesNotThrow(() => checkUncheckedUsage(clean, levels));
});
