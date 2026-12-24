import { moduleDependencies } from './dependencies';
import { assertDocumentWithoutProtocol } from './document-protocol';
import fs from 'fs';
import { validateAnalysisLinks } from './analysis-context';
import path from 'path';
import { Task, Plan } from '../../models';
import { createPlan, updatePlan, assignMissingIds, parsePlanSteps, getLatestPlan, renumberSteps } from './plans';
import { broadcast } from '../shared';
import type { remapQueuePoints } from '../execution';
import type { repairMojibake } from '../execution';

import { getTaskDirectory, getPlanFilePath, migratePlanFile, deleteTaskDirectory } from '../tasks';
import { gitAdapter, isNotRepository } from '../../infrastructure/git/adapter';
export { getPlanFilePath } from '../tasks';
const PLAN_FILE_HINT = '<!-- Plangent: строки "- [ ] ..." - это шаги очереди. Не удаляйте скобки [ ]. -->';

const watchers = new Map<string, fs.FSWatcher>();
// Track writes made by Plangent to avoid echo on fs.watch
const plangentWriteTimestamps = new Map<string, number>();



function ensurePlanFileHint(content: string): string {
  if (content.includes(PLAN_FILE_HINT)) return content;

  if (!content.startsWith('---')) return `${PLAN_FILE_HINT}\n${content}`;

  const rest = content.slice(3);
  const endIdx = rest.indexOf('\n---');
  if (endIdx === -1) return `${PLAN_FILE_HINT}\n${content}`;

  const frontmatterEnd = 3 + endIdx + 4;
  const body = content.slice(frontmatterEnd).replace(/^\n/, '');
  return `${content.slice(0, frontmatterEnd)}\n${PLAN_FILE_HINT}\n${body}`;
}

// A plan file as an agent left it: shell tools may have broken its encoding (see encoding.ts), and a
// read-modify-write can duplicate Plangent's hint line.
function cleanDiskPlan(content: string): string {
  let seenHint = false;
  return moduleDependencies.execution.repairMojibake(content).split('\n').filter(line => {
    if (line.trim() !== PLAN_FILE_HINT) return true;
    if (seenHint) return false;
    seenHint = true;
    return true;
  }).join('\n');
}

// Write plan content to .plangent/<key>/plan.md, assigning missing ids first.
// Returns the (possibly modified) content written to disk. The local exclude is
// awaited after the write: the file watcher must see DB and disk already in sync.
export async function materializePlanFile(task: Task, plan: Plan, repoPath: string): Promise<string> {
  migratePlanFile(repoPath, task.key);
  const filePath = getPlanFilePath(repoPath, task.key);
  fs.mkdirSync(path.dirname(filePath), { recursive: true });

  const { content: withIds, changed } = assignMissingIds(plan.content);
  const finalContent = ensurePlanFileHint(changed ? withIds : plan.content);

  if (changed || finalContent !== plan.content) {
    updatePlan(plan.id, finalContent, plan);
  }

  markPlangentWrite(filePath);
  fs.writeFileSync(filePath, finalContent, 'utf-8');
  await ensureGitExclude(repoPath);
  return finalContent;
}

function markPlangentWrite(filePath: string): void {
  plangentWriteTimestamps.set(filePath, Date.now());
}

function isPlangentWrite(filePath: string): boolean {
  const ts = plangentWriteTimestamps.get(filePath);
  if (!ts) return false;
  return Date.now() - ts < 600;  // 600ms grace window
}

// Watch the plan file for changes and sync them back to DB.
//
// We watch the task DIRECTORY (filtering by filename) rather than the file
// itself: agent file tools (and editors) often save atomically via a temp file +
// rename, which silently kills a file-level fs.watch after the first change — that
// caused only the first checked step to ever sync. A directory watch survives those
// atomic replacements and keeps catching every subsequent edit.
export function watchPlanFile(
  task: Task,
  planId: string,
  repoPath: string,
): void {
  const dir = getTaskDirectory(repoPath, task.key);
  const filePath = getPlanFilePath(repoPath, task.key);
  const fileName = 'plan.md';
  if (!fs.existsSync(dir)) return;
  stopWatchPlanFile(task.id);

  let debounce: NodeJS.Timeout | null = null;

  const watcher = fs.watch(dir, (_event, filename) => {
    // Some platforms report the changed filename; when they do, ignore other files.
    if (filename && filename !== fileName) return;
    if (isPlangentWrite(filePath)) {
      try { if (fs.readFileSync(filePath, 'utf8') === getLatestPlan(task.id)?.content) return; } catch { return; }
    }

    if (debounce) clearTimeout(debounce);
    debounce = setTimeout(() => {
      if (!fs.existsSync(filePath)) return;
      let content: string;
      let raw: string;
      try {
        raw = fs.readFileSync(filePath, 'utf-8');
      } catch { return; }
      content = cleanDiskPlan(raw);

      // Assign missing ids if the agent added new steps
      const { content: withIds, changed: idsAdded } = assignMissingIds(content);
      const changed = idsAdded || content !== raw;
      if (changed) {
        markPlangentWrite(filePath);
        try {
          fs.writeFileSync(filePath, withIds, 'utf-8');
        } catch { return; }
        content = withIds;
      }

      // Sync to DB
      if (content === getLatestPlan(task.id)?.content) return;
      updatePlan(planId, content);

      // Emit live point-update events
      const steps = parsePlanSteps(content);
      broadcast({
        type: 'plan_updated',
        taskId: task.id,
        content,
        steps: steps.map(s => ({ id: s.id, done: s.done, text: s.text, analysisLinks: s.analysisLinks, parallelGroup: s.parallelGroup })),
      });

      // Let the orchestrator react (auto-complete finished sessions).    }, 300);
  });

  watchers.set(task.id, watcher);
}

// Repositories whose local exclude already contains the service folder. The
// pattern survives for the process lifetime, so repeated materializations do not
// queue a Git write each time.
const planExcludes = new Set<string>();

// Add .plangent/ to the local exclude so plan files never appear in Git status.
// A folder outside Git has nothing to exclude; other failures are reported.
async function ensureGitExclude(repoPath: string): Promise<void> {
  if (!fs.existsSync(repoPath)) return;
  const key = path.resolve(repoPath);
  if (planExcludes.has(key)) return;
  try {
    await gitAdapter().repository.updateExcludes(repoPath, { add: { pattern: '.plangent/' } });
    planExcludes.add(key);
  } catch (error) {
    if (!isNotRepository(error)) throw error;
    planExcludes.add(key);
  }
}

/** Hides the task service folder before any task material is written. */
export const ensurePlanExclude = ensureGitExclude;

const dirWatchers = new Map<string, fs.FSWatcher>();

// Watch the task directory for the first creation of plan.md by an agent.
// On appearance: ingests into DB, assigns ids, broadcasts, then hands off to watchPlanFile.
export async function watchPlanDirForCreate(task: Task, repoPath: string): Promise<void> {
  const dir = getTaskDirectory(repoPath, task.key);
  fs.mkdirSync(dir, { recursive: true });
  await ensureGitExclude(repoPath);

  const planFilePath = getPlanFilePath(repoPath, task.key);
  const fileName = 'plan.md';

  // Stop any previous dir watcher for this task
  const prev = dirWatchers.get(task.id);
  if (prev) { prev.close(); dirWatchers.delete(task.id); }

  let debounce: NodeJS.Timeout | null = null;

  const checkAndIngest = () => {
    if (!fs.existsSync(planFilePath)) return;
    let content: string;
    try { content = cleanDiskPlan(fs.readFileSync(planFilePath, 'utf-8')); } catch { return; }
    if (!content.trim()) return;

    const w = dirWatchers.get(task.id);
    if (w) { w.close(); dirWatchers.delete(task.id); }

    const { content: withIds } = assignMissingIds(content);
    const withHint = ensurePlanFileHint(withIds);
    const newPlan = createPlan({ task_id: task.id, content: withHint });

    markPlangentWrite(planFilePath);
    try { fs.writeFileSync(planFilePath, withHint, 'utf-8'); } catch { /* ignore */ }

    const steps = parsePlanSteps(withHint);
    broadcast({
      type: 'plan_updated',
      taskId: task.id,
      content: withHint,
      steps: steps.map(s => ({ id: s.id, done: s.done, text: s.text, analysisLinks: s.analysisLinks, parallelGroup: s.parallelGroup })),
    });
    watchPlanFile(task, newPlan.id, repoPath);
  };

  const watcher = fs.watch(dir, (_event, filename) => {
    if (filename !== fileName) return;
    if (debounce) clearTimeout(debounce);
    debounce = setTimeout(checkAndIngest, 400);
  });

  dirWatchers.set(task.id, watcher);
}

/**
 * A plan handed over by the planner (MCP submit_plan): checked, numbered, stored and written to
 * the plan file. Ids are Plangent's, so ones the agent invented are dropped and renumbered.
 */
export async function submitPlan(task: Task, repoPath: string, content: string, renumber: boolean, sessionId?: string): Promise<{ steps: string[]; removed: string[] }> {
  assertDocumentWithoutProtocol(content);
  validateAnalysisLinks(task.id, content);
  const previous = getLatestPlan(task.id);
  const known = new Set(parsePlanSteps(previous?.content ?? '').map(s => s.id?.toLowerCase()).filter(Boolean));
  const signature = (step: { text: string; parallelGroup?: string; analysisLinks?: string[] }) =>
    JSON.stringify([step.text.trim(), step.parallelGroup ?? '', step.analysisLinks ?? []]);
  const previousSteps = new Map(parsePlanSteps(previous?.content ?? '').filter(s => s.id).map(s => [s.id!.toLowerCase(), s]));
  let cleaned = content.replace(/\r\n/g, '\n').split('\n')
    .map(line => line.replace(/^(\s*-\s*\[[ x]\]\s+)\((p\d+)\)\s+/i, (whole, head: string, id: string) => (known.has(id.toLowerCase()) ? whole : head)))
    .join('\n');
  if (!parsePlanSteps(cleaned).length) throw new Error('The plan has no steps. A step is a line "- [ ] step text".');
  const currentSteps = parsePlanSteps(cleaned);
  const submitted = new Set(currentSteps.map(s => s.id?.toLowerCase()));
  const removed = [...known].filter(id => !submitted.has(id)) as string[];
  const changed = currentSteps.filter(step => {
    if (!step.id) return false;
    const before = previousSteps.get(step.id.toLowerCase());
    return before !== undefined && signature(before) !== signature(step);
  }).map(step => step.id!.toLowerCase());
  // With nothing executing yet, ids follow the order of the steps; otherwise they must stay put.
  let idMap: Record<string, string> = {};
  if (renumber) ({ content: cleaned, idMap } = renumberSteps(cleaned));
  moduleDependencies.execution.reconcileDeviationsWithPlan(task.id, { changed, removed });
  moduleDependencies.execution.remapQueuePoints(task.id, idMap);

  const dirWatcher = dirWatchers.get(task.id);
  if (dirWatcher) { dirWatcher.close(); dirWatchers.delete(task.id); }
  const writer = sessionId ? { author: 'agent' as const, session_id: sessionId } : { author: 'developer' as const, session_id: null };
  const plan = previous ? updatePlan(previous.id, cleaned, writer, idMap, removed)! : createPlan({ task_id: task.id, content: cleaned, ...writer });
  const written = await materializePlanFile(task, plan, repoPath);
  watchPlanFile(task, plan.id, repoPath);

  const steps = parsePlanSteps(written);
  broadcast({ type: 'plan_updated', taskId: task.id, content: written, idMap,
    steps: steps.map(s => ({ id: s.id, done: s.done, text: s.text, analysisLinks: s.analysisLinks, parallelGroup: s.parallelGroup })) });
  return { steps: steps.map(s => `(${s.id}) ${s.text}`), removed };
}

export function stopWatchPlanFile(taskId: string): void {
  const w = watchers.get(taskId);
  if (w) { w.close(); watchers.delete(taskId); }
}

export function deletePlanFile(task: Task, repoPath: string): void {
  stopWatchPlanFile(task.id);
  migratePlanFile(repoPath, task.key);
  const watcher = dirWatchers.get(task.id);
  if (watcher) { watcher.close(); dirWatchers.delete(task.id); }
  deleteTaskDirectory(task, repoPath);
}
