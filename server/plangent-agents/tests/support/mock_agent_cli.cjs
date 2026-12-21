// Mock agent CLI used by limits integration tests. It implements the account
// usage endpoints of Claude Code, Codex app-server, Antigravity and OpenCode,
// optionally records invocation/environment diagnostics, and can hang to test
// the CLI timeout.
const fs = require('node:fs');
const readline = require('node:readline');

const args = process.argv.slice(2);
const log = process.env.MOCK_CLI_LOG;
if (log) {
  try {
    fs.appendFileSync(
      log,
      JSON.stringify({
        args,
        hasProxy: Boolean(process.env.HTTPS_PROXY),
        proxy: process.env.HTTPS_PROXY || null,
        noProxy: process.env.NO_PROXY || null,
        marker: process.env.MOCK_EXPECT_PROXY || null,
        uiToken: process.env.PLANGENT_UI_TOKEN || null,
      }) + '\n',
    );
  } catch {
    // ignore log failures
  }
}
if (process.env.MOCK_EXPECT_PROXY === '1') {
  if (!String(process.env.HTTPS_PROXY || '').startsWith('http://plangent:')) {
    process.stderr.write('missing local proxy environment');
    process.exit(2);
  }
  if (process.env.NO_PROXY !== '127.0.0.1,localhost,::1') {
    process.stderr.write('bad NO_PROXY');
    process.exit(2);
  }
  if (process.env.PLANGENT_UI_TOKEN) {
    process.stderr.write('developer UI token leaked');
    process.exit(2);
  }
}
if (process.env.MOCK_CLI_HANG === '1') {
  setInterval(() => {}, 1000);
} else {
  run();
}

function send(message) {
  process.stdout.write(JSON.stringify(message) + '\n');
}

function run() {
  if (args.includes('--output-format') && args.includes('--input-format')) {
    // Claude Code stream-json control protocol.
    const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
    rl.on('line', line => {
      let message;
      try {
        message = JSON.parse(line);
      } catch {
        return;
      }
      if (message.type === 'control_request' && message.request_id === 'init') {
        send({
          type: 'control_response',
          response: { request_id: 'init', subtype: 'success', response: {} },
        });
        return;
      }
      if (message.type === 'control_request' && message.request_id === 'usage') {
        send({
          type: 'control_response',
          response: {
            request_id: 'usage',
            subtype: 'success',
            response: {
              rate_limits: {
                limits: [
                  {
                    kind: 'session',
                    percent: 25,
                    resets_at: '2026-12-04T15:34:10Z',
                  },
                ],
              },
            },
          },
        });
      }
    });
    return;
  }
  if (args[0] === 'app-server') {
    // Codex app-server JSON-RPC.
    const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
    rl.on('line', line => {
      let message;
      try {
        message = JSON.parse(line);
      } catch {
        return;
      }
      if (message.id === 1 && message.method === 'initialize') {
        send({ id: 1, result: {} });
        return;
      }
      if (message.id === 2 && message.method === 'account/rateLimits/read') {
        send({
          id: 2,
          result: {
            rateLimitsByLimitId: {
              codex: {
                limitId: 'codex',
                limitName: 'Codex',
                primary: { usedPercent: 12, windowDurationMins: 300, resetsAt: 1797512482 },
                secondary: { usedPercent: 44, windowDurationMins: 10080, resetsAt: 0 },
              },
            },
          },
        });
      }
    });
    return;
  }
  if (args.includes('/usage')) {
    process.stdout.write(
      JSON.stringify({
        status: 'SUCCESS',
        command: {
          name: 'usage',
          data: {
            groups: [
              {
                name: 'Gemini Models',
                buckets: [
                  {
                    id: 'gemini-5h',
                    window: '5h',
                    remaining_fraction: 0.75,
                    reset_time: '2026-12-04T15:34:10Z',
                  },
                ],
              },
            ],
          },
        },
      }) + '\n',
    );
    process.exit(0);
  }
  if (args[0] === 'api' && args[1] === 'get') {
    process.stdout.write(
      JSON.stringify({
        data: {
          go: {
            rolling: { percent: 11.4, limited: false, resetsAt: 1797512482000 },
            weekly: { percent: 100, limited: true, resetsAt: 1797811200000 },
            monthly: { percent: 4, limited: false, resetsAt: 1800080426000 },
          },
        },
      }) + '\n',
    );
    process.exit(0);
  }
  process.exit(1);
}
