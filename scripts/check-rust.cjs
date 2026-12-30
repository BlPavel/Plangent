const { spawnSync } = require('node:child_process');
const { existsSync, readFileSync, readdirSync } = require('node:fs');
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

// Dependency levels of the Rust workspace:
// level 0 — static foundation and platform crates with no local dependencies;
// level 1 — base domain crates, runtimes and configs (horizontal DAG links allowed);
// level 2 — application domains over base crates (horizontal DAG links allowed);
// level 3 — cross-domain workflows (plangent-workflows);
// level 4 — the entry/boundary crate plangent-node.
// A crate at level 0 must not have local dependencies; a crate at level > 0
// may depend only on local crates whose level is <= its own.
const DEPENDENCY_LEVELS = {
  'plangent-platform': 0,
  'plangent-utils': 0,
  'plangent-builtins': 0,
  'plangent-agent-instructions': 1,
  'plangent-agents': 1,
  'plangent-assistant': 2,
  'plangent-chat': 2,
  'plangent-commands': 1,
  'plangent-files': 1,
  'plangent-git': 1,
  'plangent-integrations': 1,
  'plangent-projects': 1,
  'plangent-settings': 1,
  'plangent-terminals': 1,
  'plangent-workflows': 3,
  'plangent-node': 4,
};

const UNCHECKED_OWNER_LEVEL = 1;
const WORKFLOW_LEVEL = 3;

// `levels` can be overridden by tests to exercise reserved levels that have no
// workspace crates yet.
function checkLocalDependencies(packages, levels = DEPENDENCY_LEVELS) {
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
      if (level > 0 && dependencyLevel !== undefined && dependencyLevel <= level) continue;

      const kind = dependency.kind ?? 'normal';
      const target = dependencyLevel === undefined
        ? `${dependency.name} (unknown level)`
        : `${dependency.name} (level ${dependencyLevel})`;
      const allowed = level > 0
        ? Object.keys(levels).filter(key => levels[key] <= level)
        : [];
      throw new Error(
        `Dependency level violation: ${name} (level ${level}) cannot depend on ${target}, kind ${kind}. ` +
        `Allowed local dependencies: ${allowed.length ? allowed.join(', ') : 'none'}.`,
      );
    }
  }
}

function listRustFiles(root) {
  const files = [];
  const visit = directory => {
    let entries;
    try {
      entries = readdirSync(directory, { withFileTypes: true });
    } catch {
      return;
    }
    for (const entry of entries) {
      if (entry.isDirectory()) {
        if (['target', 'node_modules'].includes(entry.name)) continue;
        visit(path.join(directory, entry.name));
      } else if (entry.isFile() && entry.name.endsWith('.rs')) {
        files.push(path.join(directory, entry.name));
      }
    }
  };
  visit(root);
  return files;
}

// Replaces comments and string/char literal contents with spaces, keeping
// newlines so reported line numbers still match the source file.
function stripCommentsAndStrings(source) {
  const chars = [];
  const blank = text => {
    for (const character of text) chars.push(character === '\n' ? '\n' : ' ');
  };
  let i = 0;
  while (i < source.length) {
    const ch = source[i];
    const next = source[i + 1];
    if (ch === '/' && next === '/') {
      let end = i;
      while (end < source.length && source[end] !== '\n') end++;
      blank(source.slice(i, end));
      i = end;
      continue;
    }
    if (ch === '/' && next === '*') {
      let depth = 1;
      let end = i + 2;
      while (end < source.length && depth > 0) {
        if (source[end] === '/' && source[end + 1] === '*') { depth++; end += 2; }
        else if (source[end] === '*' && source[end + 1] === '/') { depth--; end += 2; }
        else end++;
      }
      blank(source.slice(i, end));
      i = end;
      continue;
    }
    const previous = i > 0 ? source[i - 1] : '';
    if ((ch === 'r' || (ch === 'b' && next === 'r')) && !/[A-Za-z0-9_]/.test(previous)) {
      const start = ch === 'b' ? i + 1 : i;
      let cursor = start + 1;
      while (source[cursor] === '#') cursor++;
      if (source[cursor] === '"') {
        const hashes = cursor - start - 1;
        const closing = `"${'#'.repeat(hashes)}`;
        const closeIndex = source.indexOf(closing, cursor + 1);
        const end = closeIndex === -1 ? source.length : closeIndex + closing.length;
        blank(source.slice(i, end));
        i = end;
        continue;
      }
    }
    if (ch === '"') {
      let end = i + 1;
      while (end < source.length) {
        if (source[end] === '\\') { end += 2; continue; }
        if (source[end] === '"') { end++; break; }
        end++;
      }
      blank(source.slice(i, end));
      i = end;
      continue;
    }
    chars.push(ch);
    i++;
  }
  return chars.join('');
}

// Blanks `#[cfg(test)]` items in a source already stripped of comments and strings.
function stripCfgTest(source) {
  const chars = source.split('');
  const marker = '#[cfg(test)]';
  let search = 0;
  while (true) {
    const found = source.indexOf(marker, search);
    if (found === -1) break;
    let brace = -1;
    let semicolon = -1;
    for (let i = found + marker.length; i < source.length; i++) {
      if (source[i] === ';') { semicolon = i; break; }
      if (source[i] === '{') { brace = i; break; }
    }
    let end;
    if (semicolon !== -1 && (brace === -1 || semicolon < brace)) {
      end = semicolon;
    } else if (brace !== -1) {
      let depth = 0;
      let index = brace;
      for (; index < source.length; index++) {
        if (source[index] === '{') depth++;
        else if (source[index] === '}') {
          depth--;
          if (depth === 0) break;
        }
      }
      end = Math.min(index, source.length - 1);
    } else {
      end = source.length - 1;
    }
    for (let index = found; index <= end; index++) {
      if (chars[index] !== '\n') chars[index] = ' ';
    }
    search = end + 1;
  }
  return chars.join('');
}

function ownsUncheckedModule(files) {
  return files.some(file => {
    const normalized = file.replace(/\\/g, '/');
    if (/\/unchecked\.rs$/.test(normalized) || /\/unchecked\/mod\.rs$/.test(normalized)) return true;
    const source = stripCommentsAndStrings(readFileSync(file, 'utf8'));
    return /\bmod\s+unchecked\s*(?:;|\{)/.test(source);
  });
}

const UNCHECKED_REFERENCE_PATTERNS = [
  /::\s*unchecked\b/g,
  /\bunchecked\s*::/g,
  /\buse\b[^;]*\bunchecked\b/g,
];

function firstUncheckedReference(source) {
  let first = null;
  for (const pattern of UNCHECKED_REFERENCE_PATTERNS) {
    pattern.lastIndex = 0;
    let match;
    while ((match = pattern.exec(source)) !== null) {
      if (match[0].length === 0) {
        pattern.lastIndex++;
        continue;
      }
      if (first === null || match.index < first.index) first = { index: match.index, text: match[0] };
    }
  }
  return first;
}

// Forbids direct references/imports of `::unchecked` outside Level 3
// workflows. Tests (`tests/` directories and `#[cfg(test)]` modules) of the
// Level 1 crate that owns an `unchecked` module are allowed.
function checkUncheckedUsage(packages, levels = DEPENDENCY_LEVELS) {
  for (const pkg of packages) {
    if (!(pkg.name in levels)) {
      throw new Error(`Unknown Rust package ${pkg.name}: add it to DEPENDENCY_LEVELS in scripts/check-rust.cjs.`);
    }
    const level = levels[pkg.name];
    if (level === WORKFLOW_LEVEL || !pkg.manifest_path) continue;

    const packageRoot = path.dirname(pkg.manifest_path);
    const files = listRustFiles(packageRoot);
    const ownsUnchecked = level === UNCHECKED_OWNER_LEVEL && ownsUncheckedModule(files);
    for (const file of files) {
      const relative = path.relative(packageRoot, file).replace(/\\/g, '/');
      const inTestsDirectory = relative.split('/').slice(0, -1).includes('tests');
      if (ownsUnchecked && inTestsDirectory) continue;
      const original = readFileSync(file, 'utf8');
      let source = stripCommentsAndStrings(original);
      if (ownsUnchecked) source = stripCfgTest(source);
      const reference = firstUncheckedReference(source);
      if (!reference) continue;
      const line = source.slice(0, reference.index).split('\n').length;
      const snippet = (original.split('\n')[line - 1] ?? reference.text).trim();
      throw new Error(
        `Unchecked usage violation: ${pkg.name} (level ${level}) references ${reference.text} ` +
        `in ${relative}:${line}. Use plangent-workflows instead of unchecked outside Level 3. ${snippet}`,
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
  checkUncheckedUsage(packages);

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

module.exports = { checkLocalDependencies, checkUncheckedUsage, DEPENDENCY_LEVELS };
