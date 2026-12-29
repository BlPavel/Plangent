import fs from 'node:fs';
import { connectMockAgent, PROTOCOL_VERSION } from './mock-acp-protocol.mjs';

let cancelled = false;
let mcpServers = [];
let workspaceCwd = '';
let currentMode = 'read-only';
let shellFailure = '';

async function callMcpTool(name, args = {}) {
  const mcp = mcpServers.find(server => server.name === 'plangent');
  if (!mcp) throw new Error('Missing Plangent MCP server for ' + name);
  const response = await fetch(mcp.url, {
    method: 'POST',
    headers: {
      'Content-Type': 'application/json', Accept: 'application/json, text/event-stream',
      ...Object.fromEntries(mcp.headers.map(({ name, value }) => [name, value])),
    },
    body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name, arguments: args } }),
  });
  const body = await response.json();
  if (!response.ok || body.error || body.result?.isError) {
    throw new Error('Mock MCP ' + name + ' failed: ' + JSON.stringify(body));
  }
  const resultText = body.result?.content?.[0]?.text;
  if (resultText === undefined) return body.result;
  try { return JSON.parse(resultText); } catch { return resultText; }
}

function reportedModes() {
  if (!process.argv.includes('--codex-modes')) return {};
  const options = ['read-only', 'workspace-write', 'danger-full-access'].map(value => ({ value, name: value }));
  return {
    ...(!process.argv.includes('--config-only') ? { modes: { currentModeId: currentMode, availableModes: options.map(o => ({ id: o.value, name: o.name })) } } : {}),
    configOptions: [{ id: 'mode', category: 'mode', type: 'select', name: 'Mode', currentValue: currentMode, options }],
  };
}

const wait = ms => new Promise(resolve => setTimeout(resolve, ms));

connectMockAgent({
  onNotification(method) {
    if (method === 'session/cancel') cancelled = true;
  },
  async onRequest(method, params, client) {
    switch (method) {
      case 'initialize':
        return { protocolVersion: PROTOCOL_VERSION, agentCapabilities: { loadSession: !process.argv.includes('--no-load'), mcpCapabilities: { http: true } } };
      case 'session/new':
        workspaceCwd = params.cwd;
        mcpServers = params.mcpServers;
        return {
          sessionId: 'mock-session',
          modes: { currentModeId: 'default', availableModes: [{ id: 'default', name: 'Default' }] },
          ...reportedModes(),
          ...(process.argv.includes('--config-only') ? { modes: undefined } : {}),
        };
      case 'session/load':
        workspaceCwd = params.cwd;
        mcpServers = params.mcpServers ?? [];
        if (process.argv.includes('--session-titles')) {
          await client.notify('session/update', {
            sessionId: params.sessionId,
            update: { sessionUpdate: 'session_info_update', title: 'Restored chat title' },
          });
        }
        return reportedModes();
      case 'session/close':
        return {};
      case 'session/set_mode':
        currentMode = params.modeId;
        return {};
      case 'session/set_config_option':
        currentMode = params.value;
        return { configOptions: reportedModes().configOptions ?? [] };
      case 'session/set_model':
        return {};
      case 'session/prompt': {
        cancelled = false;
        const text = (params.prompt ?? [])
          .map(block => block.text ?? '')
          .filter(block => !block.startsWith('Use native file tools or a single plain shell command for file reads'))
          .join('');
        if (process.argv.includes('--fail-prompt')) throw new Error('Mock prompt failure');
        if (process.argv.includes('--mock-preparation-author')) {
          if (text.includes('mock-save-plan-and-hold')) {
            await callMcpTool('submit_plan', { content: '- [ ] (p1) First task\n- [ ] (p2) Second task' });
            while (!cancelled) await wait(20);
            return { stopReason: 'cancelled' };
          }
          if (text.includes('mock-save-plan-and-fail')) {
            await callMcpTool('submit_plan', { content: '- [ ] (p1) First task\n- [ ] (p2) Second task' });
            throw new Error('Mock author save failure');
          }
          if (text.includes('mock-save-plan')) {
            await callMcpTool('submit_plan', { content: '- [ ] (p1) First task\n- [ ] (p2) Second task' });
          }
          if (text.includes('mock-save-material')) {
            const material = await callMcpTool('get_material', {});
            await callMcpTool('submit_material', {
              content: material.material === 'qa' ? '**Q1** Criterion one' : '**D1** Decision one',
            });
          }
        }
        if (process.argv.includes('--mock-plan-review') && text.includes('get_plan_review_brief')) {
          const brief = await callMcpTool('get_plan_review_brief', {});
          if (!process.argv.includes('--mock-plan-review-empty')) {
            if (brief.target === 'architecture' || brief.target === 'qa') {
              await callMcpTool('add_plan_remark', {
                steps: [], kind: 'suggestion', text: 'Mock suggestion', suggestion: 'Apply it',
              });
            } else {
              const step = /\(p\d+\)/.exec(String(brief.plan?.content ?? ''))?.[0] ?? '(p1)';
              await callMcpTool('add_plan_remark', {
                steps: [step.slice(1, -1)], kind: 'risk', text: 'Mock risk', suggestion: 'Fix risk',
              });
            }
          }
          const gateArg = process.argv.find(arg => arg.startsWith('--mock-plan-review-gate='));
          if (gateArg) {
            const gate = gateArg.slice('--mock-plan-review-gate='.length);
            while (!fs.existsSync(gate) && !cancelled) await wait(20);
            if (cancelled) return { stopReason: 'cancelled' };
          }
          await callMcpTool('set_plan_review_overview', { overview: 'Mock review', coverage: [] });
          return { stopReason: 'end_turn' };
        }
        if (text === 'shell-routing-stop') {
          const response = await client.request('session/request_permission', {
            sessionId: params.sessionId,
            toolCall: { toolCallId: 'shell-route', title: 'npm test', kind: 'execute', rawInput: { command: 'npm test' } },
            options: [{ optionId: 'no', kind: 'reject_once', name: 'Reject' }],
          });
          if (response.outcome.optionId !== 'no') throw new Error('Expected the shell command to be refused');
          shellFailure = 'routing';
          return { stopReason: 'end_turn' };
        }
        if (text === 'shell-routing-cancelled-stop') {
          const command = 'Remove-Item plangent-routing-test.txt';
          const response = await client.request('session/request_permission', { sessionId: params.sessionId,
            toolCall: { toolCallId: 'shell-route-rm', title: command, kind: 'execute', rawInput: { command } },
            options: [{ optionId: 'no', kind: 'reject_once', name: 'Reject' }],
          });
          if (response.outcome.optionId !== 'no') throw new Error('Expected Remove-Item to be refused');
          await client.notify('session/update', { sessionId: params.sessionId, update: {
            sessionUpdate: 'tool_call', toolCallId: 'shell-route-rm', title: command, kind: 'execute', status: 'failed',
            rawOutput: 'The user declined this tool call',
          } });
          await client.notify('session/update', { sessionId: params.sessionId, update: {
            sessionUpdate: 'tool_call', toolCallId: 'sibling-glob', title: 'glob', kind: 'search', status: 'failed',
            rawOutput: 'Tool execution interrupted.',
          } });
          shellFailure = 'routing-cancelled';
          return { stopReason: 'cancelled' };
        }
        if (text === 'shell-routing-multi-stop') {
          const response = await client.request('session/request_permission', { sessionId: params.sessionId,
            toolCall: { toolCallId: 'shell-route-1', title: 'Remove-Item tmp.txt', kind: 'execute', rawInput: { command: 'Remove-Item tmp.txt' } },
            options: [{ optionId: 'no', kind: 'reject_once', name: 'Reject' }],
          });
          if (response.outcome.optionId !== 'no') throw new Error('Expected Remove-Item to be refused');
          shellFailure = 'routing-multi-1';
          return { stopReason: 'cancelled' };
        }
        if (text === 'tool-interrupted-stop') {
          await client.notify('session/update', { sessionId: params.sessionId, update: {
            sessionUpdate: 'tool_call', toolCallId: 'interrupted-glob', title: 'glob', kind: 'search', status: 'failed',
            rawOutput: 'Tool execution interrupted.',
          } });
          shellFailure = 'tool-interrupted';
          return { stopReason: 'end_turn' };
        }
        if (text === 'read-only-hook-stop') {
          await client.notify('session/update', { sessionId: params.sessionId, update: {
            sessionUpdate: 'tool_call', toolCallId: 'interrupted-listing', title: 'get children', kind: 'execute', status: 'failed',
            rawOutput: 'Tool execution interrupted. get children tool call denied by pre-tool hook: Shell command refused by read-only session policy.',
          } });
          shellFailure = 'read-only-hook';
          return { stopReason: 'refusal' };
        }
        if (text === 'shell-permission-stop' || text === 'shell-permission-stop-again' || text === 'shell-permission-parallel-stop') {
          shellFailure = text;
          await client.notify('session/update', {
            sessionId: params.sessionId,
            update: {
              sessionUpdate: 'tool_call', toolCallId: 'shell-denial', title: 'List files', kind: 'execute', status: 'failed',
              rawOutput: 'permission check failed for unsandboxed "gh issue list": user denied permission to run command',
            },
          });
          if (text === 'shell-permission-parallel-stop') {
            await client.notify('session/update', {
              sessionId: params.sessionId,
              update: { sessionUpdate: 'tool_call', toolCallId: 'sibling-call', title: 'Read README', kind: 'read', status: 'completed' },
            });
          }
          return { stopReason: 'end_turn' };
        }
        if (text === 'mcp-unknown-stop' || text === 'mcp-unknown-bare-stop' || text === 'mcp-permission-stop' || text === 'mcp-permission-error') {
          shellFailure = text;
          const unknownTool = text === 'mcp-unknown-bare-stop'
            ? 'unknown tool: "get_material" — check spelling'
            : 'unknown tool: "mcp_plangent_get_material" — check spelling';
          const permissionDenial = 'permission check failed for mcp "plangent/get_material": user denied permission for mcp(plangent/get_material)';
          if (text === 'mcp-permission-error') throw new Error(permissionDenial);
          await client.notify('session/update', {
            sessionId: params.sessionId,
            update: {
              sessionUpdate: 'tool_call', toolCallId: 'mcp-failure', title: 'mcp_plangent_get_material', kind: 'other', status: 'failed',
              rawOutput: text === 'mcp-permission-stop' ? unknownTool + '\n' + permissionDenial : unknownTool,
            },
          });
          return { stopReason: 'end_turn' };
        }
        if (text.startsWith('Continue the last developer request.')) {
          const refusal = shellFailure;
          shellFailure = '';
          if (refusal === 'shell-permission-stop-again') return { stopReason: 'end_turn' };
          if (refusal === 'routing-multi-1') {
            if (!text.includes('Use the permitted tool') || !text.includes('Remove-Item tmp.txt')) {
              throw new Error('Unexpected first multi-routing recovery prompt: ' + text);
            }
            // Simulate making progress (completing a tool call), then hitting a second routing refusal (docker ps).
            await client.notify('session/update', { sessionId: params.sessionId, update: {
              sessionUpdate: 'tool_call', toolCallId: 'mcp-run-1', title: 'plangent.run_command', kind: 'other', status: 'completed',
            } });
            const second = await client.request('session/request_permission', { sessionId: params.sessionId,
              toolCall: { toolCallId: 'shell-route-2', title: 'docker ps', kind: 'execute', rawInput: { command: 'docker ps' } },
              options: [{ optionId: 'no', kind: 'reject_once', name: 'Reject' }],
            });
            if (second.outcome.optionId !== 'no') throw new Error('Expected docker ps to be refused');
            shellFailure = 'routing-multi-2';
            return { stopReason: 'cancelled' };
          }
          if (refusal === 'routing-multi-2') {
            if (!text.includes('Use the permitted tool') || !text.includes('docker ps')) {
              throw new Error('Unexpected second multi-routing recovery prompt: ' + text);
            }
            await client.notify('session/update', { sessionId: params.sessionId, update: {
              sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'continued after multi routing' },
            } });
            return { stopReason: 'end_turn' };
          }
          const hint = refusal === 'routing' || refusal === 'routing-cancelled' ? 'Use the permitted tool'
            : refusal === 'tool-interrupted' ? 'interrupted before completing'
            : refusal === 'read-only-hook' ? 'this session is read-only'
            : refusal === 'mcp-unknown-stop' || refusal === 'mcp-unknown-bare-stop' ? 'call_mcp_tool'
            : 'Do not retry it';
          if (!refusal || !text.includes(hint)) throw new Error('Unexpected tool recovery prompt: ' + text);
          if (refusal === 'read-only-hook' && text.includes('run_command')) {
            throw new Error('A read-only session must use its file tools');
          }
          if (refusal === 'routing-cancelled') {
            const mcp = mcpServers.find(server => server.name === 'plangent');
            const command = process.platform === 'win32'
              ? 'powershell.exe -NoProfile -NonInteractive -Command "Remove-Item -LiteralPath plangent-routing-test.txt"'
              : 'rm plangent-routing-test.txt';
            if (process.platform === 'win32' && !text.includes('powershell.exe -NoProfile -NonInteractive -Command')) {
              throw new Error('The routing follow-up omitted the PowerShell invocation');
            }
            const response = await fetch(mcp.url, {
              method: 'POST',
              headers: { 'Content-Type': 'application/json', Accept: 'application/json, text/event-stream',
                ...Object.fromEntries(mcp.headers.map(({ name, value }) => [name, value])) },
              body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'tools/call', params: {
                name: 'run_command', arguments: { command, heavy: false },
              } }),
            });
            const body = await response.json();
            if (body.result?.isError || JSON.parse(body.result?.content[0].text ?? '{}').status !== 'ok') {
              throw new Error('The routed MCP command failed: ' + JSON.stringify(body));
            }
          }
          await client.notify('session/update', {
            sessionId: params.sessionId,
            update: {
              sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: `continued after ${refusal}` },
            },
          });
          return { stopReason: 'end_turn' };
        }
        if (text === 'terminal-deltas') {
          const toolCallId = 'exec-stream';
          await client.notify('session/update', {
            sessionId: 'mock-session',
            update: {
              sessionUpdate: 'tool_call', toolCallId, title: 'Get-Content big-file.txt', kind: 'execute', status: 'in_progress',
              rawInput: { command: 'Get-Content big-file.txt' },
            },
          });
          for (let index = 0; index < 500; index++) {
            await client.notify('session/update', {
              sessionId: 'mock-session',
              update: {
                sessionUpdate: 'tool_call_update', toolCallId,
                _meta: { terminal_output_delta: { data: `line ${index}\n`, terminal_id: toolCallId } },
              },
            });
          }
          await client.notify('session/update', {
            sessionId: 'mock-session',
            update: {
              sessionUpdate: 'tool_call_update', toolCallId,
              _meta: {
                terminal_output_delta: { data: 'done\n', terminal_id: toolCallId },
                terminal_exit: { exit_code: 0, signal: null, terminal_id: toolCallId },
              },
            },
          });
          await client.notify('session/update', {
            sessionId: 'mock-session',
            update: { sessionUpdate: 'tool_call_update', toolCallId, rawInput: { keep: true } },
          });
          await client.notify('session/update', {
            sessionId: 'mock-session',
            update: {
              sessionUpdate: 'tool_call_update', toolCallId, status: 'completed', rawOutput: { kept: true },
              _meta: { terminal_exit: { exit_code: 0, signal: null, terminal_id: toolCallId } },
            },
          });
          return { stopReason: 'end_turn' };
        }
        if (process.argv.includes('--inspect-mode')) {
          await client.notify('session/update', {
            sessionId: 'mock-session',
            update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: currentMode } },
          });
          return { stopReason: 'end_turn' };
        }
        if ((process.argv.includes('--hold-task-review') && text.includes('get_task_review_brief'))
          || (process.argv.includes('--hold-plan-review') && text.includes('get_plan_review_brief'))
          || (process.argv.includes('--hold-fixer') && /Review #\d+, round/.test(text))
          || (process.argv.includes('--hold-plan-fixer') && text.includes('get_plan_review_items'))) {
          while (!cancelled) await wait(20);
          return { stopReason: 'cancelled' };
        }
        if (process.argv.includes('--hold-incident') && text.includes('An incident occurred in queue step session')) {
          while (!cancelled) await wait(20);
          return { stopReason: 'cancelled' };
        }
        if (process.argv.includes('--request-help')) {
          const mcp = mcpServers.find(s => s.name === 'plangent');
          if (mcp) {
            const response = await fetch(mcp.url, {
              method: 'POST',
              headers: { 'Content-Type': 'application/json', Accept: 'application/json, text/event-stream', ...Object.fromEntries(mcp.headers.map(h => [h.name, h.value])) },
              body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name: 'request_help', arguments: { question: 'Need help with the step' } } }),
            });
            await response.text();
          }
          return { stopReason: 'end_turn' };
        }
        if (process.argv.includes('--l2-record') && text.includes('Stage boundary L2 review')) {
          const index = process.argv.indexOf('--l2-record');
          const projectId = process.argv[index + 1] ?? '';
          const mcp = mcpServers.find(s => s.name === 'plangent');
          const response = await fetch(mcp.url, {
            method: 'POST',
            headers: { 'Content-Type': 'application/json', Accept: 'application/json, text/event-stream',
              ...Object.fromEntries(mcp.headers.map(({ name, value }) => [name, value])) },
            body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'tools/call', params: {
              name: 'record_deviation', arguments: {
                session_id: 'handoff', project_id: projectId,
                summary: 'L2 handoff deviation', reason: 'Verified upstream implementation',
              },
            } }),
          });
          const result = await response.json();
          if (!response.ok || result.error || result.result?.isError) throw new Error(JSON.stringify(result));
          await client.notify('session/update', {
            sessionId: params.sessionId,
            update: {
              sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'L2 handoff text for downstream repositories.' },
            },
          });
          return { stopReason: 'end_turn' };
        }
        if (process.argv.includes('--l2-escalate') && text.includes('Stage boundary L2 review')) {
          const mcp = mcpServers.find(s => s.name === 'plangent');
          const response = await fetch(mcp.url, {
            method: 'POST',
            headers: { 'Content-Type': 'application/json', Accept: 'application/json, text/event-stream',
              ...Object.fromEntries(mcp.headers.map(({ name, value }) => [name, value])) },
            body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'tools/call', params: {
              name: 'escalate_to_developer', arguments: { session_id: 'handoff', summary: 'Critical L2 blocker' },
            } }),
          });
          const result = await response.json();
          if (!response.ok || result.error || result.result?.isError) throw new Error(JSON.stringify(result));
          return { stopReason: 'end_turn' };
        }
        if (process.argv.includes('--hold-task-sync') && text.includes('Upstream repositories changed')) {
          while (!cancelled) await wait(20);
          return { stopReason: 'cancelled' };
        }
        if (process.argv.includes('--hold-executor') && text.includes('Execute the steps:')) {
          while (!cancelled) await wait(20);
          return { stopReason: 'cancelled' };
        }
        if (process.argv.includes('--inspect-workspace')) {
          await client.notify('session/update', {
            sessionId: 'mock-session',
            update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: JSON.stringify({ cwd: workspaceCwd, prompt: params.prompt }) } },
          });
          return { stopReason: 'end_turn' };
        }
        if (process.argv.includes('--session-titles')) {
          await client.notify('session/update', {
            sessionId: 'mock-session',
            update: { sessionUpdate: 'session_info_update', title: text.slice(0, 120) },
          });
        }
        if (text === 'permission' || text === 'permission-other') {
          await client.request('session/request_permission', {
            sessionId: 'mock-session',
            toolCall: { toolCallId: 't', title: 'npm test', kind: text === 'permission' ? 'execute' : 'other' },
            options: [{ optionId: 'yes', kind: 'allow_once', name: 'Allow' }, { optionId: 'no', kind: 'reject_once', name: 'Reject' }],
          });
        }
        if (process.argv.includes('--slow-prompt')) await wait(400);
        for (const chunk of ['hello ', 'world']) {
          await client.notify('session/update', {
            sessionId: 'mock-session',
            update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: chunk } },
          });
          if (process.argv.includes('--session-titles')) {
            await client.notify('session/update', {
              sessionId: 'mock-session',
              update: { sessionUpdate: 'session_info_update', title: '  Meaningful chat title  ' },
            });
          }
          await wait(60);
        }
        if (text.includes('complete_step tool')) {
          const mcp = mcpServers.find(s => s.name === 'plangent');
          const name = 'complete_step';
          const args = {
            summary: 'Done',
            ...(process.argv.includes('--complete-with-deviation') ? { deviations: [{ summary: 'Local deviation', reason: 'Mock deviation' }] } : {}),
          };
          const response = await fetch(mcp.url, {
            method: 'POST',
            headers: { 'Content-Type': 'application/json', Accept: 'application/json, text/event-stream', ...Object.fromEntries(mcp.headers.map(h => [h.name, h.value])) },
            body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name, arguments: args } }),
          });
          const result = await response.json();
          if (!response.ok || result.error || result.result?.isError) throw new Error(JSON.stringify(result));
          if (text.includes('fail after complete_step tool')) throw new Error('Failure after completion');
          if (text.includes('hold after complete_step tool')) {
            while (!cancelled) await wait(20);
          }
        }
        return { stopReason: cancelled ? 'cancelled' : 'end_turn' };
      }
      default:
        throw Object.assign(new Error(`Method not found: ${method}`), { code: -32601 });
    }
  },
});
