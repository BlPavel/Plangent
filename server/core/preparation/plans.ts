import * as queries from '../../infrastructure/db/repositories/preparation/plans';
import { emitPlanSaved } from './plan-events';
import { v4 as uuidv4 } from 'uuid';
import fs from 'node:fs';
import path from 'node:path';
import { DomainError } from '../../models/domain-error';
import { getProject, groupMembers } from '../projects';
import { getTask, listMultitaskRepoRecords } from '../tasks';
import { Plan, PlanFrontmatter, PlanStep } from '../../models';

function parsePlanRow(row: Record<string, unknown>): Plan {
  return row as unknown as Plan;
}

export function getLatestPlan(task_id: string): Plan | null {
  const row = queries.rowSelectPlans(task_id) as Record<string, unknown> | undefined;
  return row ? parsePlanRow(row) : null;
}

export function getPlan(id: string): Plan | null {
  const row = queries.rowSelectPlans2(id) as Record<string, unknown> | undefined;
  return row ? parsePlanRow(row) : null;
}

export function listPlans(task_id: string): Plan[] {
  const rows = queries.rowsSelectPlans(task_id) as Record<string, unknown>[];
  return rows.map(parsePlanRow);
}

export interface PlanAuthor { author: Plan['author']; session_id?: string | null }

export function createPlan(data: { task_id: string; content: string } & Partial<PlanAuthor>): Plan {
  assertValidGroupPlan(data.task_id, data.content);
  const id = uuidv4();
    const latest = getLatestPlan(data.task_id);
  const version = latest ? latest.version + 1 : 1;
  const { content } = assignMissingIds(data.content);
  queries.createPlanInsertPlans(id, data.task_id, content, version, data.author === 'agent' ? data.session_id ?? null : null, data.author ?? 'developer');
  const plan = getPlan(id)!;
  emitPlanSaved({ taskId: plan.task_id, content: plan.content, previousContent: latest?.content ?? '', version: plan.version, sessionId: plan.session_id, idMap: {} });
  return plan;
}

export function updatePlan(id: string, content: string, writer: PlanAuthor = { author: 'developer' }, idMap: Record<string, string> = {}, removedSteps: string[] = []): Plan | null {
    const previous = getPlan(id);
  if (previous) assertValidGroupPlan(previous.task_id, content);
  content = assignMissingIds(content).content;
  queries.updatePlanUpdatePlans(content, writer.author === 'agent' ? writer.session_id ?? null : null, writer.author, id);
  const plan = getPlan(id);
  if (plan && previous && (previous.content !== content || Object.keys(idMap).length))
    emitPlanSaved({ taskId: plan.task_id, content, previousContent: previous.content, version: plan.version, sessionId: plan.session_id, idMap, removedSteps });
  return plan;
}

// Parse YAML frontmatter block
function parseFrontmatter(content: string): { meta: PlanFrontmatter; body: string } {
  if (!content.startsWith('---')) return { meta: {}, body: content };
  const rest = content.slice(3);
  const endIdx = rest.indexOf('\n---');
  if (endIdx === -1) return { meta: {}, body: content };
  const yamlStr = rest.slice(0, endIdx);
  const body = rest.slice(endIdx + 4).replace(/^\n/, '');
  const meta: PlanFrontmatter = {};
  for (const line of yamlStr.split('\n')) {
    const m = line.match(/^(\w+)\s*:\s*(.+)$/);
    if (!m) continue;
    const [, key, val] = m;
    const trimmed = val.trim();
    if (key === 'plangent') meta.plangent = parseInt(trimmed, 10);
    else if (key === 'key') meta.key = trimmed;
    else if (key === 'title') meta.title = trimmed;
    else if (key === 'status') meta.status = trimmed as PlanFrontmatter['status'];
  }
  return { meta, body };
}

// Pattern: - [ ] (p1) text @parallel:groupA @repo:projectKey
// or:      - [x] text (no id yet)
const STEP_REGEX = /^(\s*-\s*)\[([ x])\]\s+(?:\(([^)]+)\)\s+)?(.+)$/i;

function parseStepTags(raw: string): { text: string; parallelGroup?: string; repoKey?: string } {
  const text = raw.trim();
  let parallelGroup: string | undefined;
  let repoKey: string | undefined;
  const pattern = /(?:^|\s+)@(parallel|repo):(\S+)(?=\s|$)/gi;
  const matches = [...text.matchAll(pattern)];
  if (!matches.length) return { text, parallelGroup, repoKey };
  let stripped = '';
  let last = 0;
  for (const match of matches) {
    const start = match.index!;
    const end = start + match[0].length;
    stripped += text.slice(last, start);
    if (match[1].toLowerCase() === 'parallel') parallelGroup ??= match[2];
    else repoKey ??= match[2];
    last = end;
  }
  stripped += text.slice(last);
  return { text: stripped.trim(), parallelGroup, repoKey };
}

/** Whether the folder is the root of a Git repository (including linked worktrees). */
export function isGitProjectFolder(repoPath: string): boolean {
  if (!repoPath) return false;
  try {
    return fs.existsSync(path.join(repoPath, '.git'));
  } catch {
    return false;
  }
}

/**
 * A group task plan is written for the whole group: every step must name a Git
 * project of the group with @repo:<project_key>. After execution has fixed the
 * multitask repository set, steps may only refer to those repositories.
 */
export function assertValidGroupPlan(taskId: string, content: string): void {
  const task = getTask(taskId);
  if (!task) return;
  const project = getProject(task.project_id);
  if (!project || project.kind !== 'group') return;
  const steps = parsePlanSteps(content);
  if (!steps.length) return;
  const members = groupMembers(project.id).filter(member => member.kind === 'project');
  const byKey = new Map<string, typeof members[number]>();
  for (const member of members) if (member.key) byKey.set(member.key.toLowerCase(), member);
  const fixed = listMultitaskRepoRecords(taskId);
  const fixedProjectIds = fixed.length ? new Set(fixed.map(record => record.project_id)) : null;
  for (const step of steps) {
    const label = step.id ? `(${step.id})` : `#${step.index + 1}`;
    if (!step.repoKey) {
      throw new DomainError(`Step ${label} must specify @repo:<project_key>`, 400);
    }
    const member = byKey.get(step.repoKey.toLowerCase());
    if (!member) {
      throw new DomainError(`Step ${label} references unknown repository @repo:${step.repoKey} in group «${project.name}»`, 400);
    }
    if (!isGitProjectFolder(member.repo_path)) {
      throw new DomainError(`Step ${label} references non-Git project @repo:${step.repoKey}; only Git repositories can be used in the plan`, 400);
    }
    if (fixedProjectIds && !fixedProjectIds.has(member.id)) {
      throw new DomainError(`Step ${label} references repository @repo:${step.repoKey} outside the fixed multitask composition`, 409);
    }
  }
}

export function parseAnalysisLinks(text: string): string[] {
  return [...new Set([...text.matchAll(/\[\[([^\]\r\n]+)\]\]/g)].map(m => m[1].trim()))];
}

export function parsePlanSteps(content: string): PlanStep[] {
  const { body } = parseFrontmatter(content);
  const lines = body.split('\n');
  const steps: PlanStep[] = [];
  let index = 0;
  let sectionRepoKey: string | undefined;
  // Links belong to a step through its description: the lines below it up to the next step or heading.
  let described: PlanStep | undefined;
  for (const line of lines) {
    const m = line.match(STEP_REGEX);
    if (!m) {
      if (/^#{1,6}\s/.test(line)) {
        described = undefined;
        const headingRepo = /@repo:(\S+)/i.exec(line);
        sectionRepoKey = headingRepo?.[1];
      } else if (described) described.analysisLinks = [...new Set([...described.analysisLinks ?? [], ...parseAnalysisLinks(line)])];
      continue;
    }
    const done = m[2].toLowerCase() === 'x';
    const stepId = m[3] || undefined;
    const tags = parseStepTags(m[4]);
    const repoKey = tags.repoKey ?? sectionRepoKey;
    described = {
      text: tags.text,
      done,
      index: index++,
      id: stepId,
      analysisLinks: parseAnalysisLinks(tags.text),
      parallelGroup: tags.parallelGroup,
      ...(repoKey !== undefined ? { repoKey } : {}),
    };
    steps.push(described);
  }
  return steps;
}

// Assign stable (pN) ids to checkbox lines that are missing them.
// Returns the new content and whether any changes were made.
export function assignMissingIds(content: string): { content: string; changed: boolean } {
  const lines = content.split('\n');
  let maxId = 0;
  for (const line of lines) {
    const m = line.match(/\(p(\d+)\)/i);
    if (m) maxId = Math.max(maxId, parseInt(m[1], 10));
  }

  let changed = false;
  const result = lines.map(line => {
    // Parse the whole step so extra spaces cannot make an existing id look missing.
    const m = line.match(STEP_REGEX);
    if (!m || m[3]) return line;
    changed = true;
    maxId++;
    return line.replace(/^(\s*-\s*\[[ x]\]\s+)/i, `$1(p${maxId}) `);
  });
  return { content: result.join('\n'), changed };
}

/**
 * Numbers every step by its position (p1, p2, …), so a step inserted in the middle doesn't read
 * "p1 p2 p3 p5 p4". Only safe while no execution refers to the old ids; `idMap` maps old → new.
 */
export function renumberSteps(content: string): { content: string; idMap: Record<string, string> } {
  const idMap: Record<string, string> = {};
  let n = 0;
  const result = content.split('\n').map(line => line.replace(/^(\s*-\s*\[[ x]\]\s+)(?:\((p\d+)\)\s+)?/i, (_m, head: string, old?: string) => {
    const id = `p${++n}`;
    if (old && old.toLowerCase() !== id) idMap[old.toLowerCase()] = id;
    return `${head}(${id}) `;
  }));
  return { content: result.join('\n'), idMap };
}

export function setStepDone(content: string, stepIndex: number, done: boolean): string {
  const { body } = parseFrontmatter(content);
  const frontmatterLen = content.length - body.length;
  const frontmatter = content.slice(0, frontmatterLen);

  const lines = body.split('\n');
  let idx = 0;
  const updated = lines.map(line => {
    const m = line.match(STEP_REGEX);
    if (m) {
      if (idx === stepIndex) {
        idx++;
        return line.replace(/\[[ x]\]/i, done ? '[x]' : '[ ]');
      }
      idx++;
    }
    return line;
  });
  return frontmatter + updated.join('\n');
}

export function markStepDone(content: string, stepIndex: number): string {
  return setStepDone(content, stepIndex, true);
}
