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

function checkLocalDependencies(packages) {
  for (const name of ['plangent-git', 'plangent-terminals']) {
    const pkg = packages.find(pkg => pkg.name === name);
    if (!pkg) throw new Error(`Missing ${name} in the Rust workspace.`);

    const local = pkg.dependencies.filter(dependency => dependency.path);
    if (local.length) {
      const names = local.map(dependency => `${dependency.name} (${dependency.kind ?? 'normal'})`);
      throw new Error(`${name} cannot depend on local Rust packages: ${names.join(', ')}`);
    }
  }
}

function main(args) {
  const [flag, name] = args;
  if (flag === '--deps' && args.length === 1) {
    auditDependencies();
    return;
  }
  if (args.length && (args.length !== 2 || !['-p', '--package'].includes(flag) || !name)) {
    throw new Error('Usage: npm run check:rust [-- -p <package>] or npm run check:rust:deps');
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
  run(['test', '--locked', ...selected]);
  if (!name || name === 'plangent-node') {
    run(['build', '--locked', '-p', 'plangent-node']);
  }
}

try {
  main(process.argv.slice(2));
} catch (error) {
  console.error(error.message);
  process.exitCode = 1;
}
