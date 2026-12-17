// Small stdio bridge for ACP adapters without HTTP MCP support. No credentials in argv.
// Uses node:http(s) on purpose: Node's fetch has a default 5-minute headers timeout,
// which would cut long run_command calls (tests, builds) shorter than their own timeout.
const http = require('node:http');
const https = require('node:https');
const readline = require('node:readline');
const { URL } = require('node:url');

const url = new URL(process.env.PLANGENT_MCP_URL);
const transport = url.protocol === 'https:' ? https : http;

function post(line) {
  return new Promise((resolve, reject) => {
    const request = transport.request(url, {
      method: 'POST',
      headers: {
        'Content-Type': 'application/json',
        Accept: 'application/json, text/event-stream',
        Authorization: `Bearer ${process.env.PLANGENT_MCP_TOKEN}`,
        'Content-Length': Buffer.byteLength(line),
      },
    }, response => {
      const chunks = [];
      response.on('data', chunk => chunks.push(chunk));
      response.on('error', reject);
      response.on('end', () => {
        const body = Buffer.concat(chunks).toString('utf8');
        if (!response.statusCode || response.statusCode < 200 || response.statusCode >= 300) {
          reject(new Error(`MCP HTTP ${response.statusCode}`));
          return;
        }
        try { resolve(JSON.parse(body)); } catch (error) { reject(error); }
      });
    });
    request.setTimeout(0);
    request.on('error', reject);
    request.end(line);
  });
}

readline.createInterface({ input: process.stdin }).on('line', async line => {
  let request;
  try {
    request = JSON.parse(line);
    const response = await post(line);
    if (request.id === undefined) return;
    process.stdout.write(JSON.stringify(response) + '\n');
  } catch (error) {
    if (request?.id !== undefined) process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: request.id, error: { code: -32603, message: String(error) } }) + '\n');
  }
});
