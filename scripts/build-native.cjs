// Builds the Node-API addon with Cargo and places the shared library where the
// server adapter and Electron packaging look for it.
const { spawnSync } = require('node:child_process');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

const root = path.resolve(__dirname, '..');
const serverDir = path.join(root, 'server');
const manifest = path.join(serverDir, 'Cargo.toml');
const output = path.join(serverDir, 'native', 'plangent-node.node');

function cargoBinary() {
  if (process.env.CARGO) return process.env.CARGO;
  const executable = process.platform === 'win32' ? 'cargo.exe' : 'cargo';
  const candidates = [
    process.env.CARGO_HOME && path.join(process.env.CARGO_HOME, 'bin', executable),
    path.join(os.homedir(), '.cargo', 'bin', executable),
  ].filter(Boolean);
  return candidates.find(candidate => fs.existsSync(candidate)) ?? 'cargo';
}

const args = [
  'build',
  '--release',
  '--locked',
  '--manifest-path', manifest,
  '-p', 'plangent-node',
  '--message-format=json-render-diagnostics',
];
const result = spawnSync(cargoBinary(), args, {
  cwd: root,
  encoding: 'utf8',
  maxBuffer: 64 * 1024 * 1024,
  env: process.env,
});
if (result.error) {
  console.error(`Не удалось запустить Cargo: ${result.error.message}`);
  console.error('Установите Rust (https://rustup.rs) и повторите сборку.');
  process.exit(1);
}
if (result.stderr) process.stderr.write(result.stderr);
if (result.status !== 0) {
  console.error('Сборка нативного Git-модуля завершилась с ошибкой.');
  process.exit(result.status ?? 1);
}

let artifact;
for (const line of result.stdout.split(/\r?\n/)) {
  if (!line.trim()) continue;
  let message;
  try { message = JSON.parse(line); } catch { continue; }
  if (message.reason !== 'compiler-artifact') continue;
  if (message.target?.name !== 'plangent_node') continue;
  artifact = (message.filenames ?? []).find(file => /\.(?:dll|dylib|so)$/.test(file));
}
if (!artifact || !fs.existsSync(artifact)) {
  console.error('Cargo не вернул путь к собранной библиотеке plangent_node.');
  process.exit(1);
}

fs.mkdirSync(path.dirname(output), { recursive: true });
try {
  fs.copyFileSync(artifact, output);
} catch (error) {
  console.error(`Не удалось записать ${path.relative(root, output)}: ${error.message}`);
  console.error('Закройте запущенный сервер или Electron и повторите сборку.');
  process.exit(1);
}
console.log(`Нативный Git-модуль: ${path.relative(root, output)}`);

// The server's runtime copy is loaded by `server/dist` and packaged into Electron.
const runtime = path.join(serverDir, 'dist', 'server', 'native');
if (fs.existsSync(path.join(serverDir, 'dist', 'server'))) {
  fs.mkdirSync(runtime, { recursive: true });
  try {
    fs.copyFileSync(artifact, path.join(runtime, 'plangent-node.node'));
  } catch (error) {
    console.error(`Не удалось обновить runtime-копию нативного модуля: ${error.message}`);
    process.exit(1);
  }
}
