import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

test('plan review: the global instruction is general, project and group skills are chosen on top, none is synced', async () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-plan-instruction-'));
  const cwd = process.cwd();
  process.chdir(root);
  process.env.PLANGENT_DATA_DIR = path.join(root, 'data');
  const { getDb } = await import('../../infrastructure/db/schema');
  const { createProject } = await import('../../core-services').then(() => import('../../core/projects'));
  const library = await import('../../core-services').then(() => import('../../core/settings'));
  const { resolvePlanReviewInstruction, DEFAULT_PLAN_REVIEW_INSTRUCTION, planReviewSkills, resolvePlanReviewSkill } = library;
  try {
    const group = createProject({ name: 'Group', kind: 'group' });
    const project = createProject({ name: 'Project', repo_path: path.join(root, 'project'), group_id: group.id });
    const other = createProject({ name: 'Other', repo_path: path.join(root, 'other') });
    assert.match(DEFAULT_PLAN_REVIEW_INSTRUCTION, /^# Plan review/);
    assert.equal(resolvePlanReviewInstruction(project.id), DEFAULT_PLAN_REVIEW_INSTRUCTION);
    assert.equal(resolvePlanReviewSkill(project.id), null);

    const instruction = await library.saveLibraryItem({ type: 'plan-review-instruction', slug: 'global-plan', title: 'Global', scope: 'global', content: 'Global' });
    const shared = await library.saveLibraryItem({ type: 'plan-review-skill', slug: 'group-skill', title: 'Group', scope: 'project', targets: [group.id], content: 'Group' });
    const direct = await library.saveLibraryItem({ type: 'plan-review-skill', slug: 'project-skill', title: 'Project', scope: 'project', targets: [project.id], content: 'Project' });
    assert.equal(resolvePlanReviewInstruction(project.id), 'Global');
    // The project's own skill comes first; an unknown choice falls back to it.
    assert.deepEqual(planReviewSkills(project.id).map(s => s.title), ['Project', 'Group']);
    assert.equal(resolvePlanReviewSkill(project.id, shared.id)!.content, 'Group');
    assert.equal(resolvePlanReviewSkill(project.id, 'missing')!.content, 'Project');
    assert.equal(resolvePlanReviewSkill(other.id, direct.id), null);
    // Service-only types never touch agent directories.
    assert.equal(fs.existsSync(path.join(project.repo_path, '.claude')), false);
    assert.equal(fs.existsSync(path.join(project.repo_path, '.agents')), false);
    await library.saveLibraryItem({ enabled: false }, { id: direct.id });
    assert.equal(resolvePlanReviewSkill(project.id)!.content, 'Group');
    await library.saveLibraryItem({ enabled: false }, { id: instruction.id });
    assert.equal(resolvePlanReviewInstruction(project.id), DEFAULT_PLAN_REVIEW_INSTRUCTION);
  } finally { getDb().close(); process.chdir(cwd); fs.rmSync(root, { recursive: true, force: true }); }
});
