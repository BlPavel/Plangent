import './core-services';
import { initializeAgentPresets } from './core/settings';
import { recoverWorkspaces } from './core/workspaces/recovery';
import { initWorkEvents } from './core/work/events';
import { initTaskFiles } from './core/tasks/task-files-startup';
import { initQueues } from './core/execution/queue';
import { initIterativeRuns } from './core/execution';
import { configureSessionHost, shutdownSessions } from './core/agents';
import { sessionMcpConfig } from './api/mcp/server';
import { shutdownTerminals } from './core/terminals';
import { shutdownFiles } from './core/files';
import { createApp } from './api/http/server';
import { DATA_DIR, getDb } from './infrastructure/db/schema';
import { configureSecretVault, DevFileVault, SecretVault } from './infrastructure/secrets';
import { resetInterruptedDocsSyncs } from './core/projects/sources';
import { syncAllInstructions } from './core/settings';
import { recoverInterruptedFeedbackRuns, runRetentionCleanup } from './core/feedback';
import { agentCliPath, initSessions, shutdown as shutdownAgents } from './infrastructure/agents/adapter';

process.on('uncaughtException', (err) => {
  console.error('[uncaughtException]', err.message);
});
process.on('unhandledRejection', (reason) => {
  console.error('[unhandledRejection]', reason);
});

const DEFAULT_PORT = parseInt(process.env.PORT ?? '3001', 10);

/** Starts the local API and returns the port actually assigned by the OS. */
export async function startServer(port = DEFAULT_PORT, vault?: SecretVault): Promise<number> {
  // App-managed CLIs live outside the system prefix; make them discoverable on every platform.
  process.env.PATH = agentCliPath(process.env.PATH);
  configureSecretVault(vault ?? new DevFileVault(DATA_DIR));
  getDb();
  try {
    recoverInterruptedFeedbackRuns();
  } catch (e) {
    console.error('[startup] feedback run recovery failed:', e);
  }
  try {
    runRetentionCleanup();
  } catch (e) {
    console.error('[startup] feedback retention cleanup failed:', e);
  }
  initializeAgentPresets();
  initSessions();
  resetInterruptedDocsSyncs();
  initQueues();
  await initIterativeRuns();
  await initTaskFiles();
  await recoverWorkspaces();
  initWorkEvents();
  configureSessionHost({ mcp: sessionMcpConfig });
  // `core-services` already supplies `closeTerminals` to the workspaces module.
  try {
    await syncAllInstructions();
  } catch (e) {
    console.error('[startup] syncAll failed:', e);
  }

  const { server } = createApp();

  return new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(port, '127.0.0.1', () => {
      const address = server.address();
      if (!address || typeof address === 'string') {
        reject(new Error('Could not determine the server port'));
        return;
      }
      const actualPort = address.port;
      // The orchestration callback is passed to child agents after startup.
      process.env.PLANGENT_URL = `http://127.0.0.1:${actualPort}`;
      console.log(`Plangent running at http://localhost:${actualPort}`);
      console.log(`WebSocket PTY: ws://localhost:${actualPort}/ws/pty?session=<id>`);
      resolve(actualPort);
    });
  });
}

export async function shutdown(): Promise<void> {
  await shutdownSessions().catch(() => {});
  await shutdownAgents().catch(() => {});
  shutdownFiles();
  await Promise.all([shutdownTerminals()]);
}
process.once('SIGTERM', () => { void shutdown().finally(() => process.exit()); });
process.once('SIGINT', () => { void shutdown().finally(() => process.exit()); });

if (require.main === module) {
  startServer().catch(err => {
    console.error('Fatal:', err);
    process.exit(1);
  });
}
