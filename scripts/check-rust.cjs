const { spawnSync } = require('node:child_process');
const { existsSync } = require('node:fs');
const path = require('node:path');
const { cargoBinary } = require('./cargo.cjs');

const server = path.resolve(__dirname, '..', 'server');
const cargo = cargoBinary();
const env = { ...process.env };
const pathKey = Object.keys(env).find(key => key.toUpperCase() === 'PATH') ?? 'PATH';
if (path.isAbsolute(cargo)) {
  env[pathKey] = [path.dirname(cargo), env[pathKey]].filter(Boolean).join(path.delimiter);
}

function run(args, { capture = false, executable = cargo, allowFailure = false } = {}) {
  console.log(`> ${path.basename(executable)} ${args.join(' ')}`);
  const result = spawnSync(executable, args, {
    cwd: server,
    env,
    encoding: 'utf8',
    stdio: capture ? ['ignore', 'pipe', 'inherit'] : 'inherit',
  });
  if (result.error) throw result.error;
  if (result.status !== 0 && !allowFailure) process.exit(result.status ?? 1);
  return result;
}

function auditDependencies() {
  const version = '0.22.2';
  const installRoot = path.join(server, 'target', 'rust-check-tools', `cargo-deny-${version}`);
  const filename = process.platform === 'win32' ? 'cargo-deny.exe' : 'cargo-deny';
  const executable = path.join(installRoot, 'bin', filename);
  if (!existsSync(executable)) {
    const install = run(
      ['install', '--locked', '--root', installRoot, '--version', version, 'cargo-deny'],
      { allowFailure: true },
    );
    // Another audit can finish installing this version while Cargo is running.
    if (install.status !== 0 && !existsSync(executable)) process.exit(install.status ?? 1);
  }

  run(['--locked', '--config', 'deny.toml', 'check', 'advisories', 'sources'], { executable });
}

// Dependency levels of the Rust workspace: level 0 — foundation crates with no
// local dependencies; level 1 — domain crates that may depend only on level 0
// (domain ↔ domain links are forbidden); level 2 — reserved for Rust
// orchestrators that may depend on levels 0 and 1 (level 2 ↔ level 2 links are
// forbidden by default); level 3 — the Node-API bridge that may depend on all
// lower levels. Every local dependency must target a strictly lower level.
const DEPENDENCY_LEVELS = {
  'plangent-platform': 0,
  'plangent-utils': 0,
  'plangent-agent-instructions': 1,
  'plangent-agents': 1,
  'plangent-commands': 1,
  'plangent-files': 1,
  'plangent-git': 1,
  'plangent-integrations': 1,
  'plangent-projects': 1,
  'plangent-settings': 1,
  'plangent-terminals': 1,
  'plangent-node': 3,
};

// Level 2 ↔ Level 2 links are forbidden unless listed explicitly here as
// `from->to`. Level 1 ↔ Level 1 and other same-level links have no exceptions.
const SAME_LEVEL_EXCEPTIONS = new Set();

// `levels` can be overridden by tests to exercise reserved levels that have no
// workspace crates yet.
function checkLocalDependencies(packages, levels = DEPENDENCY_LEVELS, sameLevelExceptions = SAME_LEVEL_EXCEPTIONS) {
  for (const pkg of packages) {
    if (!(pkg.name in levels)) {
      throw new Error(`Unknown Rust package ${pkg.name}: add it to DEPENDENCY_LEVELS in scripts/check-rust.cjs.`);
    }
  }

  for (const [name, level] of Object.entries(levels)) {
    const pkg = packages.find(candidate => candidate.name === name);
    if (!pkg) throw new Error(`Missing ${name} in the Rust workspace.`);

    // Local dependencies of any kind (normal, dev, build, optional, target).
    for (const dependency of pkg.dependencies.filter(candidate => candidate.path)) {
      const dependencyLevel = levels[dependency.name];
      const explicitlyAllowed = dependencyLevel === level && level === 2
        && sameLevelExceptions.has(`${name}->${dependency.name}`);
      if (dependencyLevel !== undefined && (dependencyLevel < level || explicitlyAllowed)) continue;

      const kind = dependency.kind ?? 'normal';
      const target = dependencyLevel === undefined
        ? `${dependency.name} (unknown level)`
        : `${dependency.name} (level ${dependencyLevel})`;
      const allowed = Object.keys(levels).filter(key => levels[key] < level);
      throw new Error(
        `Dependency level violation: ${name} (level ${level}) cannot depend on ${target}, kind ${kind}. ` +
        `Allowed local dependencies: ${allowed.length ? allowed.join(', ') : 'none'}.`,
      );
    }
  }
}

function main(args) {
  const skipTests = args.includes('--skip-tests');
  args = args.filter(argument => argument !== '--skip-tests');
  const [flag, name] = args;
  if (flag === '--deps' && args.length === 1) {
    auditDependencies();
    return;
  }
  if (args.length && (args.length !== 2 || !['-p', '--package'].includes(flag) || !name)) {
    throw new Error('Usage: npm run check:rust [-- --skip-tests] [-- -p <package>] or npm run check:rust:deps');
  }

  const metadata = run(['metadata', '--format-version', '1', '--no-deps'], { capture: true });
  const { packages } = JSON.parse(metadata.stdout);
  if (name && !packages.some(pkg => pkg.name === name)) {
    throw new Error(`Unknown Rust package: ${name}. Available: ${packages.map(pkg => pkg.name).join(', ')}`);
  }
  checkLocalDependencies(packages);

  const selected = name ? ['-p', name] : ['--workspace'];
  run(['fmt', ...(name ? selected : ['--all']), '--', '--check']);
  run(['clippy', '--locked', ...selected, '--all-targets', '--', '-D', 'warnings']);
  if (!skipTests) run(['test', '--locked', ...selected]);
  if (!name || name === 'plangent-node') {
    run(['build', '--locked', '-p', 'plangent-node']);
  }
}

if (require.main === module) {
  try {
    main(process.argv.slice(2));
  } catch (error) {
    console.error(error.message);
    process.exitCode = 1;
  }
}

module.exports = { checkLocalDependencies, DEPENDENCY_LEVELS };
