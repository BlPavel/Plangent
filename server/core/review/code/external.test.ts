import '../../../core-services';
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { createExternalThreads, shouldImportThread, toThread } from './external';
import type { HostDiscussion, HostNote, MergeRequest } from '../../../models/code-host';
import { createReviewService } from './reviews';
import { createCodeReviewRepository } from '../../../infrastructure/db/repositories/review/code/service-repository';
import { createReviewStore } from '../../../infrastructure/db/repositories/review/code';
import { createTestDatabase } from '../../../tests/support/database';
import type { AgentSession } from '../../agents';

const user = { id: 1, name: 'Иван', username: 'ivan' };
const refs = { base_sha: 'a', start_sha: 'a', head_sha: 'b' };
const added: HostDiscussion = { id: 'd1', notes: [{ id: 1, body: 'почему так?', author: user, position: { ...refs, position_type: 'text', old_path: 'a.ts', new_path: 'a.ts', new_line: 7 } }] };
const removed: HostDiscussion = { id: 'd2', notes: [{ id: 2, body: 'зачем удалили', author: user, position: { ...refs, position_type: 'text', old_path: 'b.ts', new_path: 'b.ts', old_line: 3, new_line: null } }] };
const general: HostDiscussion = { id: 'd3', notes: [{ id: 3, body: 'в целом ок', author: user }, { id: 4, body: 'merged', author: user, system: true }] };
const system: HostDiscussion = { id: 'd4', notes: [{ id: 5, body: 'added commit', author: user, system: true }] };

function setup(mr: object | null = { iid: 5, title: 'T', web_url: 'u', state: 'opened' }) {
  const replies: unknown[][] = [], resolutions: unknown[][] = [], edits: unknown[][] = [];
  const host = {
    findMergeRequestForBranch: async (b: string) => (b === 'feature' ? mr : null),
    listDiscussions: async () => [added, removed, general, system],
    replyToDiscussion: async (...args: unknown[]) => { replies.push(args); },
    resolveDiscussion: async (...args: unknown[]) => { resolutions.push(args); },
    currentUser: async () => user,
    updateNote: async (...args: unknown[]) => { edits.push(args); },
    deleteNote: async (...args: unknown[]) => { edits.push(['delete', ...args]); },
  };
  return { replies, resolutions, edits, service: createExternalThreads({ branch: async () => 'feature', resolve: async () => ({ host: host as never }) }) };
}

test('discussions map to threads by side, system notes are dropped', () => {
  assert.deepEqual([toThread(added)?.path, toThread(added)?.line, toThread(added)?.side], ['a.ts', 7, 'new']);
  assert.deepEqual([toThread(removed)?.path, toThread(removed)?.line, toThread(removed)?.side], ['b.ts', 3, 'old']);
  assert.equal(toThread(general)?.path, null);
  assert.equal(toThread(general)?.notes.length, 1);
  assert.equal(toThread(system), null);
});

test('pull returns threads of the current branch MR, none without an MR', async () => {
  const pulled = await setup().service.pull('p');
  assert.equal(pulled.mr?.iid, 5);
  assert.equal(pulled.threads.length, 3);
  assert.deepEqual(await setup(null).service.pull('p'), { mr: null, threads: [] });
});

test('reply needs confirmation and a discussion of this MR', async () => {
  const { service, replies } = setup();
  await assert.rejects(service.reply('p', 'd1', 'ok', undefined), /Подтвердите/);
  await assert.rejects(service.reply('p', 'nope', 'ok', true), /не найдено/);
  await assert.rejects(service.reply('p', 'd1', '  ', true), /текст/);
  assert.equal(replies.length, 0);
  await service.reply('p', 'd1', 'исправлю', true);
  assert.deepEqual(replies, [[5, 'd1', 'исправлю']]);
});

test('resolve toggles a discussion of this MR only', async () => {
  const { service, resolutions } = setup();
  await assert.rejects(service.resolve('p', 'nope', true), /не найдено/);
  await assert.rejects(service.resolve('p', 'd1', 'yes'), /Invalid resolved/);
  assert.equal(resolutions.length, 0);
  await service.resolve('p', 'd1', true);
  assert.deepEqual(resolutions, [[5, 'd1', true]]);
});

test('notes are marked mine and only own notes can be edited or deleted', async () => {
  const { service, edits } = setup();
  const pulled = await service.pull('p');
  assert.equal(pulled.threads[0].notes[0].mine, true);
  const other: HostDiscussion = { id: 'd9', notes: [{ id: 9, body: 'x', author: { id: 2, name: 'Пётр', username: 'petr' } }] };
  assert.equal(toThread(other, 1)?.notes[0].mine, false);
  assert.equal(toThread(other)?.notes[0].mine, false);
  await assert.rejects(service.edit('p', 'd1', 99, 'x'), /не найден/);
  await assert.rejects(service.edit('p', 'd1', 1, '  '), /текст/);
  await assert.rejects(service.remove('p', 'd1', 1, undefined), /Подтвердите/);
  assert.equal(edits.length, 0);
  await service.edit('p', 'd1', 1, 'новое');
  await service.remove('p', 'd1', 1, true);
  assert.deepEqual(edits, [[5, 'd1', 1, 'новое'], ['delete', 5, 'd1', 1]]);
});

const colleague = { id: 2, name: 'Пётр', username: 'petr' };
const mrFixture: MergeRequest = {
  iid: 5, title: 'Feature MR', description: '', web_url: 'https://gitlab.example/mr/5', state: 'opened',
  author: colleague, source_branch: 'feature', target_branch: 'main', sha: 'b',
  updated_at: '2026-01-01T00:00:00Z', diff_refs: refs,
};
function hostNote(id: number, body: string, extra: Partial<HostNote> = {}): HostNote {
  return { id, body, author: colleague, ...extra };
}
function mineNote(id: number, body: string, extra: Partial<HostNote> = {}): HostNote {
  return { id, body, author: user, ...extra };
}
function onLine(path: string, line: number, side: 'new' | 'old' = 'new'): HostNote['position'] {
  return { ...refs, position_type: 'text', old_path: path, new_path: path,
    old_line: side === 'old' ? line : null, new_line: side === 'new' ? line : null };
}

async function importSetup(discussions: HostDiscussion[], mr: MergeRequest | null = mrFixture) {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'plangent-external-review-'));
  const db = createTestDatabase();
  db.prepare('INSERT ' + 'INTO projects(id,name,repo_path,kind) VALUES (\'project\',\'Review\',?,\'project\')').run(root);
  const git = (...args: string[]) => execFileSync('git', ['-c', 'core.autocrlf=false', ...args],
    { cwd: root, encoding: 'utf8', windowsHide: true }).trim();
  git('init', '-b', 'feature'); git('config', 'user.name', 'Test'); git('config', 'user.email', 'test@example.invalid');
  await fs.writeFile(path.join(root, 'code.ts'), 'first line\nsecond line\nthird line\n');
  git('add', '.'); git('commit', '-m', 'Initial');
  const state = { discussions: structuredClone(discussions), mr };
  const control = { fail: null as string | null, failResolve: null as string | null, nextNoteId: 100 };
  const calls = { replies: [] as unknown[][], resolutions: [] as unknown[][] };
  const host = {
    findMergeRequestForBranch: async (branch: string) => branch === 'feature' ? state.mr : null,
    listDiscussions: async () => state.discussions,
    replyToDiscussion: async (iid: number, discussionId: string, body: string) => {
      if (control.fail === discussionId) throw new Error('GitLab недоступен');
      calls.replies.push([iid, discussionId, body]);
      const note = { id: control.nextNoteId++, body, author: user };
      state.discussions.find(discussion => discussion.id === discussionId)?.notes.push(note);
      return note;
    },
    resolveDiscussion: async (iid: number, discussionId: string, resolved: boolean) => {
      if (control.failResolve === discussionId) throw new Error('GitLab недоступен');
      calls.resolutions.push([iid, discussionId, resolved]);
      for (const note of state.discussions.find(discussion => discussion.id === discussionId)?.notes ?? [])
        (note as HostNote & { resolved?: boolean }).resolved = resolved;
    },
    currentUser: async () => user,
    updateNote: async () => {},
    deleteNote: async () => {},
  };
  const store = createReviewStore(db);
  const service = createReviewService(createCodeReviewRepository(db), { resolveHost: async () => ({ host: host as never }) });
  return {
    root, db, service, store, state, control, calls,
    cleanup: async () => { db.close(); await fs.rm(root, { recursive: true, force: true }); },
  };
}

test('import filters resolved and mine threads and binds line, file and general cards', async () => {
  const s = await importSetup([]);
  try {
    const resolved: HostDiscussion = { id: 'resolved', notes: [{ ...hostNote(1, 'Уже решено', { position: onLine('code.ts', 2) }), resolved: true }] };
    const mine: HostDiscussion = { id: 'mine', notes: [hostNote(2, 'Вопрос', { position: onLine('code.ts', 1) }), mineNote(3, 'Я ответил', { position: onLine('code.ts', 1) })] };
    s.state.discussions = [resolved, mine, { id: 'system', notes: [hostNote(4, 'merged', { system: true })] }];
    const filtered = await s.service.importExternal('project');
    assert.equal(filtered.mr?.iid, 5);
    assert.equal(filtered.review, null);
    assert.deepEqual(filtered.stats, { added: 0, updated: 0, closed: 0 });
    assert.equal(s.store.listReviews('project').length, 0, 'filtered-only import must not create an empty review');

    const lineNew: HostDiscussion = { id: 'line-new', notes: [hostNote(11, 'Почему так?', { position: onLine('code.ts', 2) })] };
    const lineOld: HostDiscussion = { id: 'line-old', notes: [hostNote(12, 'Зачем удалили?', { position: onLine('code.ts', 1, 'old') })] };
    const fileOnly: HostDiscussion = { id: 'file-thread', notes: [hostNote(13, 'Файл целиком', { position: onLine('code.ts', 99) })] };
    const missingFile: HostDiscussion = { id: 'missing-file', notes: [hostNote(14, 'Нет файла', { position: onLine('missing.ts', 1) })] };
    const general: HostDiscussion = { id: 'general-thread', notes: [hostNote(15, 'Общее замечание')] };
    s.state.discussions = [resolved, mine, { id: 'system', notes: [hostNote(4, 'merged', { system: true })] }, lineNew, lineOld, fileOnly, missingFile, general];
    assert.equal(shouldImportThread(toThread(resolved, user.id)!), false);
    assert.equal(shouldImportThread(toThread(mine, user.id)!), false);
    const imported = await s.service.importExternal('project');
    assert.equal(imported.review?.branch, 'feature');
    assert.deepEqual(imported.stats, { added: 5, updated: 0, closed: 0 });
    const items = s.store.listItems(imported.review!.id);
    assert.equal(items.length, 5);
    const byId = new Map(items.map(item => [item.external_discussion_id!, item]));
    for (const item of items) {
      assert.equal(item.kind, 'question');
      assert.equal(item.author, 'developer');
      assert.equal(item.status, 'draft');
      assert.equal(item.external_source, 'gitlab');
      assert.equal(item.external_mr_iid, 5);
      assert.equal(item.external_mr_url, mrFixture.web_url);
      assert.equal(item.external_resolved, false);
      assert.equal(item.external_reply_draft, null);
    }
    const newItem = byId.get('line-new')!;
    assert.equal(newItem.scope, 'line');
    assert.equal(newItem.file, 'code.ts');
    assert.equal(newItem.side, 'new');
    assert.equal(newItem.line_start, 2);
    assert.equal(newItem.line_end, 2);
    assert.equal(newItem.code_snippet, 'second line');
    assert.equal(newItem.external_path, 'code.ts');
    assert.equal(newItem.external_line, 2);
    assert.equal(newItem.external_notes[0].author, 'Пётр');
    assert.equal(newItem.external_notes[0].mine, false);
    assert.match(newItem.text, /Почему так/);

    const oldItem = byId.get('line-old')!;
    assert.equal(oldItem.scope, 'line');
    assert.equal(oldItem.side, 'old');
    assert.equal(oldItem.line_start, 1);
    assert.equal(oldItem.code_snippet, 'first line');
    assert.equal(oldItem.external_line, 1);

    const fileItem = byId.get('file-thread')!;
    assert.equal(fileItem.scope, 'file');
    assert.equal(fileItem.file, 'code.ts');
    assert.equal(fileItem.line_start, null);
    assert.equal(fileItem.external_path, 'code.ts');
    assert.equal(fileItem.external_line, 99);

    const absent = byId.get('missing-file')!;
    assert.equal(absent.scope, 'general');
    assert.equal(absent.file, null);
    assert.equal(absent.external_path, 'missing.ts');
    assert.equal(absent.external_line, 1);

    const plain = byId.get('general-thread')!;
    assert.equal(plain.scope, 'general');
    assert.equal(plain.external_path, null);
    assert.equal(plain.external_line, null);
    assert.equal(byId.has('resolved'), false);
    assert.equal(byId.has('mine'), false);
  } finally { await s.cleanup(); }
});

test('re-import updates cards without duplicates, auto-closes and reopens on new colleague comments', async () => {
  const discussion = (): HostDiscussion => ({
    id: 'd1', notes: [hostNote(31, 'Поправьте это', { position: onLine('code.ts', 2) })],
  });
  const s = await importSetup([discussion()]);
  try {
    const first = await s.service.importExternal('project');
    const review = first.review!;
    assert.equal(first.stats.added, 1);
    const item = s.store.listItems(review.id)[0];
    const again = await s.service.importExternal('project');
    assert.deepEqual(again.stats, { added: 0, updated: 0, closed: 0 });
    assert.equal(s.store.listItems(review.id).length, 1, 'same discussion is not duplicated');

    s.state.discussions = [{ id: 'd1', notes: [{ ...hostNote(31, 'Поправьте это', { position: onLine('code.ts', 2) }), resolved: true }] }];
    const resolved = await s.service.importExternal('project');
    assert.equal(resolved.stats.closed, 1);
    assert.equal(resolved.stats.updated, 1);
    assert.equal(s.store.getItem(item.id)!.closed, true);
    assert.equal(s.store.getItem(item.id)!.external_resolved, true);

    s.state.discussions = [{ id: 'd1', notes: [
      hostNote(31, 'Поправьте это', { position: onLine('code.ts', 2) }),
      hostNote(32, 'Добавил подробности', { position: onLine('code.ts', 2) }),
    ] }];
    const reopened = await s.service.importExternal('project');
    assert.equal(reopened.stats.closed, 0);
    assert.equal(reopened.stats.updated, 1);
    const openItem = s.store.getItem(item.id)!;
    assert.equal(openItem.closed, false);
    assert.equal(openItem.external_resolved, false);
    assert.equal(openItem.external_notes.length, 2);
    const messages = s.store.listMessages(review.id, item.id);
    assert.equal(messages.length, 1);
    assert.equal(messages[0].author, 'developer');
    assert.equal(messages[0].sent, false);
    assert.match(messages[0].text, /Добавил подробности/);

    await s.service.importExternal('project');
    assert.equal(s.store.listMessages(review.id, item.id).length, 1, 'new comments are queued only once');

    s.state.discussions = [{ id: 'd1', notes: [
      hostNote(31, 'Поправьте это', { position: onLine('code.ts', 2) }),
      hostNote(32, 'Добавил подробности', { position: onLine('code.ts', 2) }),
      mineNote(33, 'Ответил в GitLab', { position: onLine('code.ts', 2) }),
    ] }];
    const answered = await s.service.importExternal('project');
    assert.equal(answered.stats.closed, 1);
    assert.equal(s.store.getItem(item.id)!.closed, true);
    assert.equal(s.store.getItem(item.id)!.external_notes.length, 3);

    s.state.discussions = [{ id: 'd1', notes: [
      hostNote(31, 'Поправьте это', { position: onLine('code.ts', 2) }),
      hostNote(32, 'Добавил подробности', { position: onLine('code.ts', 2) }),
      mineNote(33, 'Ответил в GitLab', { position: onLine('code.ts', 2) }),
      hostNote(34, 'Ещё вопрос', { position: onLine('code.ts', 2) }),
    ] }];
    const openAgain = await s.service.importExternal('project');
    assert.equal(openAgain.stats.updated, 1);
    assert.equal(s.store.getItem(item.id)!.closed, false);
    const nextMessages = s.store.listMessages(review.id, item.id);
    assert.equal(nextMessages.length, 2);
    assert.match(nextMessages[1].text, /Ещё вопрос/);
  } finally { await s.cleanup(); }
});

test('get_review describes GitLab remarks and reply_review_item saves external_reply as the draft', async () => {
  const db = createTestDatabase();
  const records = createCodeReviewRepository(db);
  const { store } = records;
  db.prepare('INSERT ' + 'INTO projects(id,name,repo_path,kind) VALUES (\'project\',\'Review\',?,\'project\')').run(process.cwd());
  const service = createReviewService(records, { repository: async () => null });
  const review = store.createReview({ project_id: 'project', branch: null, head_commit: '', head_start: '',
    origin: 'project', origin_id: 'project' });
  const round = store.createRound({ review_id: review.id, snapshot_tree: '', session_id: 'session' });
  const item = store.createItem({
    review_id: review.id, round_id: round.id, scope: 'general', kind: 'question', text: 'Почему так?',
    author: 'developer', status: 'sent', external_source: 'gitlab', external_discussion_id: 'd1',
    external_mr_iid: 5, external_mr_url: 'https://gitlab.example/mr/5', external_path: 'code.ts', external_line: 2,
    external_notes: [{ id: 11, author: 'Пётр', body: 'Почему так?', mine: false }], external_resolved: false, external_reply_draft: null,
  });
  const session = { id: 'session', project_id: 'project', role: 'code-fixer' } as AgentSession;
  try {
    const brief = await service.getAgentReview(session);
    assert.match(brief.protocol.join('\n'), /external_reply/);
    assert.match(brief.protocol.join('\n'), /GitLab/);
    assert.match(brief.protocol.join('\n'), /Write the GitLab reply in Russian/);
    assert.match(brief.protocol.join('\n'), /«Исправлено\.»/);
    const assigned = brief.assigned[0] as Record<string, any>;
    assert.equal(assigned.external_source, 'gitlab');
    assert.equal(assigned.external_notes[0].author, 'Пётр');
    assert.equal(assigned.external.discussion_id, 'd1');
    assert.equal(assigned.external.mr_iid, 5);
    await assert.rejects(service.replyItem(session, item.id, { kind: 'change', text: 'Правка' }), /explicit implementation request/);
    await assert.rejects(service.replyItem(session, item.id, { kind: 'answer', text: 'Ответ', external_reply: 'x'.repeat(100001) }), /too long/);
    assert.equal(store.getItem(item.id)!.status, 'sent');
    const updated = await service.replyItem(session, item.id, { kind: 'answer', text: 'Всё верно', external_reply: ' Спасибо, здесь всё корректно. ' });
    assert.equal(updated.status, 'answered');
    assert.equal(updated.external_reply_draft, 'Спасибо, здесь всё корректно.');
    assert.equal(store.getItem(item.id)!.external_reply_draft, 'Спасибо, здесь всё корректно.');
    const nextBrief = await service.getAgentReview(session);
    assert.doesNotMatch(nextBrief.protocol.join('\n'), /Write the GitLab reply in Russian/);
    await service.addMessage('project', review.id, item.id, { kind: 'implement', text: 'Уточни обработку параметра' });
    const nextRound = store.createRound({ review_id: review.id, snapshot_tree: '', session_id: session.id });
    store.sendMessages(item.id, nextRound.id);
    store.updateItem(item.id, { round_id: nextRound.id, status: 'sent' });
    assert.equal((await service.replyItem(session, item.id, { kind: 'change', text: 'Правка внесена' })).status, 'done');
  } finally { db.close(); }
});

test('GitLab publication and leaving a remark unchanged are independent decisions', async () => {
  const s = await importSetup([{ id: 'd1', notes: [hostNote(1, 'Проверьте', { position: onLine('code.ts', 2) })] }]);
  try {
    const { review } = await s.service.importExternal('project');
    const [item] = s.store.listItems(review!.id);
    s.store.updateItem(item.id, { status: 'needs_decision' });
    const first = await s.service.sendExternalReply('project', review!.id, item.id, { body: 'Есть возражение', confirmed: true });
    assert.equal(first.closed, false);
    await s.service.importExternal('project');
    assert.equal(s.store.getItem(item.id)?.closed, false);
    const kept = await s.service.closeItem('project', review!.id, item.id, 'reject');
    assert.equal(kept.status, 'rejected');
    assert.equal(kept.closed, true);
    assert.equal(kept.external_reply_draft, null);
    assert.equal(s.calls.replies.length, 1);
    await s.service.updateExternalReply('project', review!.id, item.id, 'Проверили оба случая');
    const { results } = await s.service.sendExternalReplies('project', review!.id, {
      confirmed: true, items: [{ item_id: item.id, body: 'Проверили оба случая' }],
    });
    assert.equal(results[0].item?.status, 'rejected');
    assert.equal(results[0].item?.closed, true);
    assert.equal(results[0].item?.external_reply_draft, null);
    assert.equal(s.calls.resolutions.length, 0);
  } finally { await s.cleanup(); }
});

test('external replies send singly and in bulk, close answered cards and keep partial results', async () => {
  const s = await importSetup([
    { id: 'd1', notes: [hostNote(1, 'Первый вопрос', { position: onLine('code.ts', 2) })] },
    { id: 'd2', notes: [hostNote(2, 'Второй вопрос', { position: onLine('code.ts', 3) })] },
  ]);
  try {
    const imported = await s.service.importExternal('project');
    const review = imported.review!;
    const byDiscussion = () => new Map(s.store.listItems(review.id).map(item => [item.external_discussion_id!, item]));
    const first = byDiscussion().get('d1')!;
    const second = byDiscussion().get('d2')!;

    const saved = await s.service.updateExternalReply('project', review.id, first.id, 'Черновик 1');
    assert.equal(saved.external_reply_draft, 'Черновик 1');
    assert.equal(s.store.getItem(first.id)!.external_reply_draft, 'Черновик 1');
    await assert.rejects(s.service.updateExternalReply('project', review.id, first.id, 42), /Invalid external reply draft/);

    await assert.rejects(s.service.sendExternalReply('project', review.id, first.id, { body: 'Ответ', confirmed: false }), /Подтвердите/);
    assert.equal(s.calls.replies.length, 0);
    const sent = await s.service.sendExternalReply('project', review.id, first.id, { body: 'Ответ 1', resolve: true, confirmed: true });
    assert.deepEqual(s.calls.replies[0], [5, 'd1', 'Ответ 1']);
    assert.deepEqual(s.calls.resolutions[0], [5, 'd1', true]);
    assert.equal(sent.closed, true);
    assert.equal(sent.status, 'answered');
    assert.equal(sent.external_reply_draft, null);
    assert.equal(sent.external_resolved, true);
    assert.ok(sent.external_notes.some(note => note.mine && note.body === 'Ответ 1'));

    s.state.discussions.push({ id: 'd3', notes: [hostNote(3, 'Третий вопрос', { position: onLine('code.ts', 1) })] });
    const thirdImport = await s.service.importExternal('project');
    assert.equal(thirdImport.stats.added, 1);
    const third = byDiscussion().get('d3')!;
    await s.service.updateExternalReply('project', review.id, second.id, 'Черновик 2');
    await s.service.updateExternalReply('project', review.id, third.id, 'Черновик 3');
    s.control.fail = 'd3';
    await assert.rejects(s.service.sendExternalReplies('project', review.id, { confirmed: false, items: [] }), /Подтвердите/);
    const bulk = await s.service.sendExternalReplies('project', review.id, {
      confirmed: true,
      items: [
        { item_id: second.id, body: 'Ответ 2' },
        { item_id: third.id, body: 'Ответ 3', resolve: true },
      ],
    });
    assert.equal(bulk.results.length, 2);
    assert.equal(bulk.results[0].item_id, second.id);
    assert.equal(bulk.results[0].ok, true);
    assert.equal(bulk.results[0].item?.closed, true);
    assert.equal(bulk.results[1].item_id, third.id);
    assert.equal(bulk.results[1].ok, false);
    assert.match(bulk.results[1].error ?? '', /недоступен/);
    assert.equal(s.store.getItem(second.id)!.closed, true);
    assert.equal(s.store.getItem(second.id)!.status, 'answered');
    assert.equal(s.store.getItem(second.id)!.external_reply_draft, null);
    assert.equal(s.store.getItem(second.id)!.external_resolved, false);
    assert.ok(s.store.getItem(second.id)!.external_notes.some(note => note.mine && note.body === 'Ответ 2'));
    assert.equal(s.store.getItem(third.id)!.closed, false);
    assert.equal(s.store.getItem(third.id)!.external_reply_draft, 'Черновик 3');
    assert.deepEqual(s.calls.replies.map(reply => [reply[1], reply[2]]), [['d1', 'Ответ 1'], ['d2', 'Ответ 2']]);

    s.state.mr = null;
    await assert.rejects(s.service.sendExternalReplies('project', review.id, { confirmed: true, items: [{ item_id: third.id, body: 'x' }] }), /нет МР/);
    await assert.rejects(s.service.sendExternalReply('project', review.id, third.id, { body: 'x', confirmed: true }), /нет МР/);
  } finally { await s.cleanup(); }
});

test('finishing a review resolves linked GitLab discussions', async () => {
  const s = await importSetup([
    { id: 'd1', notes: [hostNote(1, 'Первый вопрос', { position: onLine('code.ts', 2) })] },
    { id: 'd2', notes: [hostNote(2, 'Второй вопрос', { position: onLine('code.ts', 3) })] },
  ]);
  try {
    const { review } = await s.service.importExternal('project');
    const [first, second] = s.store.listItems(review!.id);
    s.store.updateItem(first.id, { status: 'done' });
    s.store.updateItem(second.id, { status: 'needs_decision' });
    const finished = await s.service.finish('project', review!.id, 'close');
    assert.equal(finished.review.status, 'closed');
    assert.deepEqual(s.calls.resolutions.map(resolution => `${resolution[0]}:${resolution[1]}:${resolution[2]}`).sort(),
      ['5:d1:true', '5:d2:true']);
    for (const item of [first, second]) {
      const stored = s.store.getItem(item.id)!;
      assert.equal(stored.closed, true);
      assert.equal(stored.status, 'rejected');
      assert.equal(stored.external_resolved, true);
    }
    assert.ok(s.state.discussions.every(discussion =>
      discussion.notes.every(note => (note as HostNote & { resolved?: boolean }).resolved === true)));
  } finally { await s.cleanup(); }
});

test('finishing after replies sent without resolving still resolves GitLab discussions', async () => {
  const s = await importSetup([{ id: 'd1', notes: [hostNote(1, 'Вопрос', { position: onLine('code.ts', 2) })] }]);
  try {
    const { review } = await s.service.importExternal('project');
    const [item] = s.store.listItems(review!.id);
    await s.service.sendExternalReply('project', review!.id, item.id, { body: 'Ответ', confirmed: true });
    assert.equal(s.store.getItem(item.id)!.closed, true);
    assert.equal(s.store.getItem(item.id)!.external_resolved, false);
    assert.equal(s.calls.resolutions.length, 0);
    const finished = await s.service.finish('project', review!.id, 'require_resolved');
    assert.equal(finished.review.status, 'closed');
    assert.deepEqual(s.calls.resolutions, [[5, 'd1', true]]);
    assert.equal(s.store.getItem(item.id)!.external_resolved, true);
  } finally { await s.cleanup(); }
});

test('carrying a review forward leaves linked GitLab discussions open', async () => {
  const s = await importSetup([{ id: 'd1', notes: [hostNote(1, 'Вопрос', { position: onLine('code.ts', 2) })] }]);
  try {
    const { review } = await s.service.importExternal('project');
    const carried = await s.service.finish('project', review!.id, 'carry');
    assert.equal(carried.review.status, 'closed');
    assert.ok(carried.next_review);
    assert.equal(s.calls.resolutions.length, 0);
    const next = s.store.listItems(carried.next_review!.id);
    assert.equal(next.length, 1);
    assert.equal(next[0].external_source, 'gitlab');
    assert.equal(next[0].external_resolved, false);
  } finally { await s.cleanup(); }
});

test('a GitLab resolution failure keeps the review open for retry', async () => {
  const s = await importSetup([
    { id: 'd1', notes: [hostNote(1, 'Первый вопрос', { position: onLine('code.ts', 2) })] },
    { id: 'd2', notes: [hostNote(2, 'Второй вопрос', { position: onLine('code.ts', 3) })] },
  ]);
  try {
    const { review } = await s.service.importExternal('project');
    const [first, second] = s.store.listItems(review!.id);
    const firstDiscussion = first.external_discussion_id!;
    const failingDiscussion = second.external_discussion_id!;
    s.control.failResolve = failingDiscussion;
    await assert.rejects(s.service.finish('project', review!.id, 'close'), /GitLab недоступен/);
    assert.equal(s.store.getReview(review!.id)!.status, 'open');
    assert.ok(s.store.listItems(review!.id).every(item => !item.closed));
    assert.deepEqual(s.calls.resolutions, [[5, firstDiscussion, true]]);
    s.control.failResolve = null;
    const retried = await s.service.finish('project', review!.id, 'close');
    assert.equal(retried.review.status, 'closed');
    assert.deepEqual(s.calls.resolutions.map(resolution => `${resolution[0]}:${resolution[1]}:${resolution[2]}`).sort(),
      [`5:${firstDiscussion}:true`, `5:${failingDiscussion}:true`].sort());
    assert.ok(s.store.listItems(review!.id).every(item => item.external_resolved && item.closed));
  } finally { await s.cleanup(); }
});
