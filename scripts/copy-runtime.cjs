const fs = require('node:fs');
fs.mkdirSync('server/dist/server/api/mcp', { recursive: true });
fs.copyFileSync('server/api/mcp/stdio-proxy.cjs', 'server/dist/server/api/mcp/stdio-proxy.cjs');
fs.copyFileSync('server/api/mcp/codex-restriction-hook.cjs', 'server/dist/server/api/mcp/codex-restriction-hook.cjs');
const native = 'server/native/plangent-node.node';
if (fs.existsSync(native)) {
  fs.mkdirSync('server/dist/server/native', { recursive: true });
  fs.copyFileSync(native, 'server/dist/server/native/plangent-node.node');
}
