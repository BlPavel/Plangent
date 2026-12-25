import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

test('MR review: a global instruction with a built-in text applies to every review, skills are optional and come on top', async () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-mr-instruction-'));
  const cwd = process.cwd();
  process.chdir(root);
  process.env.PLANGENT_DATA_DIR = path.join(root, 'data');
  const { getDb } = await import('../../infrastructure/db/schema');
  const { createProject, updateProject } = await import('../../core-services').then(() => import('../../core/projects'));
  const library = await import('../../core-services').then(() => import('../../core/settings'));
  const texts = library;
  const { resolveMrReviewInstruction, DEFAULT_MR_REVIEW_INSTRUCTION, resolveReviewSkill } = library;
  try {
    const project = createProject({ name: 'Project', repo_path: path.join(root, 'project') });
    assert.match(DEFAULT_MR_REVIEW_INSTRUCTION, /^# Code review/);
    assert.equal(resolveMrReviewInstruction(project.id), DEFAULT_MR_REVIEW_INSTRUCTION);
    // No skill is no longer replaced by a "standard" one: the instruction works alone.
    assert.equal(resolveReviewSkill(project.id, null), null);
    assert.ok(texts.isTextInstructionType('mr-review-instruction'));
    assert.equal(texts.isGlobalOnlyType('mr-review-instruction'), false);
    assert.equal(texts.instructionTextFor('mr-review-instruction', project.id).level, 'default');

    const instruction = await library.saveLibraryItem({ type: 'mr-review-instruction', slug: 'mr_review_instruction', title: 'Ревью МР', scope: 'global', content: 'Only check security' });
    assert.equal(resolveMrReviewInstruction(project.id), 'Only check security');
    assert.equal(texts.instructionTextFor('mr-review-instruction', project.id).content, 'Only check security');
    // The project's own text is the nearest level and wins over the global one.
    const own = await library.saveLibraryItem({ type: 'mr-review-instruction', slug: 'mr_review_instruction', title: 'Ревью МР', scope: 'project', targets: [project.id], content: 'Only check performance' });
    assert.equal(resolveMrReviewInstruction(project.id), 'Only check performance');
    // It is a text for the app, never written into an agent's folders.
    assert.ok(!fs.existsSync(path.join(project.repo_path, '.claude')));

    const skill = await library.saveLibraryItem({ type: 'review-skill', slug: 'project-focus', title: 'Focus', scope: 'project', targets: [project.id], content: 'Mind the module boundaries' });
    assert.equal(resolveReviewSkill(project.id, skill.id)?.content, 'Mind the module boundaries');
    assert.equal(resolveReviewSkill(project.id), null);
    await updateProject(project.id, { git_settings: { review_skill_id: skill.id } });
    assert.equal(resolveReviewSkill(project.id)?.id, skill.id);
    assert.equal(resolveReviewSkill(project.id, ''), null);
    assert.equal(resolveReviewSkill(project.id, 'missing'), null);
  } finally {
    getDb().close();
    process.chdir(cwd);
    fs.rmSync(root, { recursive: true, force: true });
  }
});
