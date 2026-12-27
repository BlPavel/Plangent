import fs from 'node:fs';
import path from 'node:path';
import { connectMockAgent, PROTOCOL_VERSION } from './mock-acp-protocol.mjs';

let cancelled = false;
let mcpServers = [];
let workspaceCwd = '';
let mode = '';

const wait = ms => new Promise(resolve => setTimeout(resolve, ms));

function plangentServer() {
  const server = mcpServers.find(item => item.name === 'plangent');
  if (!server) throw new Error('Plangent MCP server is not configured for this mock agent');
  return server;
}

async function callMcpTool(name, args = {}) {
  const server = plangentServer();
  const response = await fetch(server.url, {
    method: 'POST',
    headers: {
      'Content-Type': 'application/json',
      Accept: 'application/json, text/event-stream',
      ...Object.fromEntries((server.headers ?? []).map(({ name: header, value }) => [header, value])),
    },
    body: JSON.stringify({
      jsonrpc: '2.0',
      id: 1,
      method: 'tools/call',
      params: { name, arguments: args },
    }),
  });
  const body = await response.json();
  if (!response.ok || body.error || body.result?.isError) {
    throw new Error(`MCP tool ${name} failed: ${JSON.stringify(body.error ?? body.result ?? body)}`);
  }
  const text = body.result?.content?.[0]?.text ?? '{}';
  return JSON.parse(text);
}

function promptFocus(text) {
  const match = /Фокус:\n([^\n]+)/.exec(text);
  return match?.[1]?.trim() ?? '';
}

function decisionIteration(text) {
  const match = /Итерация: #(\d+) \(([^)]+)\)/.exec(text);
  if (!match) throw new Error('Decision prompt has no iteration id: ' + text.slice(0, 400));
  return match[2].trim();
}

function writeFiles(files) {
  for (const [name, content] of Object.entries(files)) {
    if (content === null) fs.rmSync(path.join(workspaceCwd, name), { force: true });
    else fs.writeFileSync(path.join(workspaceCwd, name), content);
  }
}

const findingOne = {
  id: 'finding-1',
  title: 'Parser loses trailing tokens',
  category: 'correctness',
  severity: 'high',
  locations: [{ file: 'app.txt', startLine: 1, endLine: 1 }],
  description: 'Trailing tokens after a separator are silently ignored.',
  recommendation: 'Keep the tail after the separator and cover it with a test.',
  status: 'open',
  linkedTaskIds: [],
  createdAt: new Date().toISOString(),
};

const consolidatedFindingTwo = {
  id: 'finding-2',
  title: 'Error path shadows the original cause',
  category: 'reliability',
  severity: 'medium',
  locations: [{ file: 'value.txt', startLine: 1, endLine: 1 }],
  description: 'The wrapped error hides the failing input value.',
  recommendation: 'Preserve the original value in the error context.',
  status: 'open',
  linkedTaskIds: [],
  createdAt: new Date().toISOString(),
};

async function handleOrchestrator(text) {
  if (text.includes('# Фаза 0: разведка и планирование')) {
    if (text.includes('изменения в коде')) {
      mode = 'code';
      await callMcpTool('iterative_save_recon', {
        directions: [{ id: 'd1', title: 'Speed up the application', scope: 'app', lens: 'latency' }],
        extracted_constraints: 'EXTRACTED_CONSTRAINTS_MCP_9F',
        check_commands: ['node bench.cjs', 'node check.cjs'],
      });
    } else {
      mode = 'report';
      await callMcpTool('iterative_save_recon', {
        directions: [{ id: 'r1', title: 'Audit parser paths', scope: 'app', lens: 'bugs' }],
        extracted_constraints: 'REPORT_CONSTRAINTS_MCP_9F',
      });
    }
    return;
  }

  if (text.includes('# Планирование следующей итерации')) {
    const report = mode === 'report' || text.includes('Формат результата: отчёт');
    if (report) {
      if (!text.includes('report:one')) {
        await callMcpTool('iterative_dispatch_iteration', {
          kind: 'execute',
          focus: 'report:one',
          lens: 'bugs',
          direction_id: 'r1',
          strategy: 'stacking',
        });
      } else if (!text.includes('report:consolidate')) {
        await callMcpTool('iterative_dispatch_iteration', {
          kind: 'consolidate',
          focus: 'report:consolidate',
          direction_id: 'r1',
          strategy: 'synthesis',
        });
      } else {
        await callMcpTool('iterative_finish_run', {
          reason: 'Report cycle complete',
          final_summary: 'REPORT_FINAL_SUMMARY_MCP_9F',
        });
      }
      return;
    }
    if (!text.includes('case:opt1')) {
      await callMcpTool('iterative_dispatch_iteration', {
        kind: 'execute',
        focus: 'case:opt1',
        lens: 'latency',
        direction_id: 'd1',
        strategy: 'stacking',
      });
    } else if (!text.includes('case:opt2')) {
      await callMcpTool('iterative_dispatch_iteration', {
        kind: 'execute',
        focus: 'case:opt2',
        lens: 'throughput',
        direction_id: 'd1',
        strategy: 'stacking',
      });
    } else if (!text.includes('case:alt')) {
      await callMcpTool('iterative_dispatch_iteration', {
        kind: 'execute',
        focus: 'case:alt',
        lens: 'memory',
        direction_id: 'd1',
        strategy: 'branching',
      });
    } else {
      await callMcpTool('iterative_finish_run', {
        reason: 'Cycle complete',
        final_summary: 'FINAL_SUMMARY_MCP_9F',
      });
    }
    return;
  }

  if (text.includes('# Решение по итогам итерации')) {
    const iterationId = decisionIteration(text);
    const focus = promptFocus(text);
    if (focus === 'case:opt1') {
      await callMcpTool('iterative_record_decision', {
        iteration_id: iterationId,
        decision: 'accept',
        reason: 'Iteration one accepted',
        direction_status: 'in_progress',
      });
    } else if (focus === 'case:opt2') {
      await callMcpTool('iterative_record_decision', {
        iteration_id: iterationId,
        decision: 'accept',
        reason: 'Iteration two accepted after repair',
        direction_status: 'in_progress',
      });
    } else if (focus === 'case:alt') {
      await callMcpTool('iterative_record_decision', {
        iteration_id: iterationId,
        decision: 'alternative',
        reason: 'Viable alternative from branching',
        direction_status: 'in_progress',
        pros: 'Less heap memory',
        cons: 'Extra cache invalidation',
      });
    } else if (focus === 'report:one') {
      await callMcpTool('iterative_record_decision', {
        iteration_id: iterationId,
        decision: 'accept',
        reason: 'Useful findings collected',
        direction_status: 'in_progress',
      });
    } else if (focus === 'report:consolidate') {
      await callMcpTool('iterative_record_decision', {
        iteration_id: iterationId,
        decision: 'accept',
        reason: 'Consolidated report published',
        direction_status: 'done',
      });
    } else {
      await callMcpTool('iterative_record_decision', {
        iteration_id: iterationId,
        decision: 'revert',
        reason: 'Unknown focus',
      });
    }
    return;
  }

  if (text.includes('# Обращение Исполнителя за помощью')) {
    const match = /Итерация #(\d+) \(([^)]+)\)/.exec(text);
    if (!match) throw new Error('Help prompt has no iteration id: ' + text.slice(0, 400));
    const state = await callMcpTool('iterative_get_state', {});
    if (!state.runId) throw new Error('iterative_get_state returned no run');
    await callMcpTool('iterative_reply_executor', {
      iteration_id: match[2].trim(),
      message: 'MCP_HELP_REPLY_MCP_9F',
    });
    return;
  }

  throw new Error('Unexpected orchestrator prompt: ' + text.slice(0, 500));
}

async function handleExecutor(text) {
  if (text.includes('# Внутренний ремонт итерации')) {
    const focus = promptFocus(text);
    if (focus === 'case:opt2') {
      writeFiles({ 'app.txt': 'two-fixed\n', 'value.txt': '190\n', 'fail.flag': null });
      return;
    }
    throw new Error('Unexpected repair prompt for focus ' + focus);
  }
  const focus = promptFocus(text);
  const report = text.includes('Режим: только исследование / отчёт (read-only)');
  if (report) {
    if (focus === 'report:one') {
      await callMcpTool('iterative_report_iteration', {
        summary: 'Audit pass one: parser findings',
        trade_offs: 'Static reading only',
        covered_index: ['COVER_PARSER_MCP_9F'],
        findings: [findingOne],
        checked_areas: [{ id: 'area-1', area: 'Error paths', note: 'No issues found in fallback branches' }],
      });
      return;
    }
    if (focus === 'report:consolidate') {
      await callMcpTool('iterative_publish_report', {
        executive_summary: '# Audit report\n\nConsolidated parser and error handling audit.\n\n```mermaid\nflowchart TD\n  Parser["Parser"] --> Report["Report"]\n```',
        findings: [findingOne, consolidatedFindingTwo],
        checked_areas: [
          { id: 'area-1', area: 'Error paths', note: 'No issues found in fallback branches' },
          { id: 'area-2', area: 'Config loader', note: 'Checked manually' },
        ],
      });
      return;
    }
    throw new Error('Unexpected report focus: ' + focus);
  }

  if (focus === 'case:opt1') {
    writeFiles({ 'app.txt': 'one\n', 'value.txt': '150\n', 'fail.flag': null });
    await callMcpTool('iterative_report_iteration', {
      summary: 'Iteration one: faster path',
      trade_offs: 'none',
      covered_index: ['COVER_AUTH_MCP_9F'],
    });
    return;
  }
  if (focus === 'case:opt2') {
    writeFiles({ 'app.txt': 'two\n', 'value.txt': '200\n', 'fail.flag': 'fail' });
    await callMcpTool('iterative_report_iteration', {
      summary: 'Iteration two: batch path',
      trade_offs: 'more memory',
      covered_index: ['COVER_BATCH_MCP_9F'],
    });
    return;
  }
  if (focus === 'case:alt') {
    writeFiles({ 'app.txt': 'alt\n', 'value.txt': '140\n', 'fail.flag': null });
    await callMcpTool('iterative_report_iteration', {
      summary: 'Alternative: compact index',
      trade_offs: 'index upkeep',
      covered_index: ['COVER_ALT_MCP_9F'],
    });
    return;
  }
  throw new Error('Unexpected executor focus: ' + focus);
}

connectMockAgent({
  onNotification(method) {
    if (method === 'session/cancel') cancelled = true;
  },
  async onRequest(method, params) {
    switch (method) {
      case 'initialize':
        return { protocolVersion: PROTOCOL_VERSION, agentCapabilities: { mcpCapabilities: { http: true } } };
      case 'session/new':
        workspaceCwd = params.cwd;
        mcpServers = params.mcpServers ?? [];
        return {
          sessionId: 'mock-iterative-session',
          modes: { currentModeId: 'default', availableModes: [{ id: 'default', name: 'Default' }] },
        };
      case 'session/set_mode':
      case 'session/set_config_option':
      case 'session/set_model':
      case 'session/close':
        return {};
      case 'session/prompt': {
        cancelled = false;
        const text = (params.prompt ?? [])
          .map(block => block.text ?? '')
          .filter(block => !block.startsWith('Use native file tools or a single plain shell command for file reads'))
          .join('');
        if (text.includes('get_task_review_brief') || text.includes('finish with submit_task_review')) {
          await callMcpTool('submit_task_review', { summary: 'FINAL_REVIEW_SUMMARY_MCP_9F' });
          return { stopReason: 'end_turn' };
        }
        if (text.includes('# Фаза 0: разведка и планирование')
          || text.includes('# Планирование следующей итерации')
          || text.includes('# Решение по итогам итерации')
          || text.includes('# Обращение Исполнителя за помощью')) {
          await handleOrchestrator(text);
          return { stopReason: 'end_turn' };
        }
        if (text.includes('# Итеративная задача Plangent') || text.includes('# Внутренний ремонт итерации')) {
          await handleExecutor(text);
          return { stopReason: 'end_turn' };
        }
        if (cancelled) return { stopReason: 'cancelled' };
        await wait(20);
        return { stopReason: 'end_turn' };
      }
      default:
        throw Object.assign(new Error(`Method not found: ${method}`), { code: -32601 });
    }
  },
});
