const http = require('node:http');
const fs = require('node:fs');

let rejectDecision = 'block';
function block(reason) {
  process.stdout.write(JSON.stringify({ decision: rejectDecision, reason }));
}

try {
  const url = new URL(process.env.PLANGENT_NATIVE_TOOL_URL);
  if (url.protocol !== 'http:' || url.hostname !== '127.0.0.1' || !process.env.PLANGENT_NATIVE_TOOL_TOKEN) {
    throw new Error('Local Plangent endpoint unavailable');
  }
  const body = fs.readFileSync(0);
  try {
    const parsed = JSON.parse(body.toString('utf8'));
    // Antigravity names the block/deny decision "deny"; Codex, Claude and Qwen use "block".
    if (parsed && typeof parsed === 'object' && !Array.isArray(parsed) && parsed.toolCall) rejectDecision = 'deny';
  } catch { /* the server still rejects malformed hook input */ }
  const request = http.request(url, {
    method: 'POST',
    headers: {
      Authorization: `Bearer ${process.env.PLANGENT_NATIVE_TOOL_TOKEN}`,
      'Content-Type': 'application/json',
      'Content-Length': body.length,
    },
  }, response => {
    let json = '';
    response.setEncoding('utf8');
    response.on('data', chunk => { json += chunk; });
    response.on('error', () => block('Plangent could not confirm the operation.'));
    response.on('end', () => {
      try {
        if (response.statusCode !== 200) throw new Error('Policy check unavailable');
        const decision = JSON.parse(json);
        if (decision.allowed === true) process.stdout.write('{}');
        else block(decision.reason || 'Plangent refused the operation.');
      } catch {
        block('Plangent could not confirm the operation.');
      }
    });
  });
  request.setTimeout(540_000, () => request.destroy(new Error('Policy check timed out')));
  request.on('error', () => block('Plangent could not confirm the operation.'));
  request.end(body);
} catch {
  block('Plangent could not confirm the operation.');
}
