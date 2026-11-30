const { existsSync } = require('node:fs');
const { homedir } = require('node:os');
const path = require('node:path');

function cargoBinary() {
  if (process.env.CARGO) return process.env.CARGO;
  const executable = process.platform === 'win32' ? 'cargo.exe' : 'cargo';
  const candidates = [process.env.CARGO_HOME, path.join(homedir(), '.cargo')]
    .filter(Boolean)
    .map(directory => path.join(directory, 'bin', executable));
  return candidates.find(candidate => existsSync(candidate)) ?? 'cargo';
}

module.exports = { cargoBinary };
