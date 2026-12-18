const { randomBytes } = require('node:crypto');
const { concurrently } = require('concurrently');

const token = process.env.PLANGENT_UI_TOKEN?.trim() || randomBytes(32).toString('hex');
const protectedEnv = { PLANGENT_UI_TOKEN: token };

const { result } = concurrently([
  { name: 'server', command: 'tsx watch server/index.ts', env: protectedEnv },
  { name: 'client', command: 'vite --config client/vite.config.ts', env: { PLANGENT_UI_TOKEN: '' } },
  { name: 'electron', command: 'electron .', env: protectedEnv },
], {
  killOthersOn: ['success', 'failure'],
  prefixColors: ['blue', 'green', 'cyan'],
});

result.then(() => process.exit(0), () => process.exit(1));
