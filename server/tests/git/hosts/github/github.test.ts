import '../../../../core-services';
import test from 'node:test';
import assert from 'node:assert/strict';
import { GitHub } from '../../../../infrastructure/code-hosts/github';
import { IntegrationHttpError } from '../../../../infrastructure/http-client/integration-client';

import { IntegrationError } from '../../../../core/integrations';
import { integrationPresets } from '../../../../core/integrations/presets';
import { validateAuthConfig } from '../../../../core/integrations';

const pr = (over: Record<string, unknown> = {}) => ({
  number: 7, title: 'Add thing', body: 'Body', html_url: 'https://github.com/o/r/pull/7', state: 'open', merged_at: null, updated_at: '2026-01-01T00:00:00Z',
  user: { id: 5, login: 'dev' }, head: { ref: 'feature/x', sha: 'h'.repeat(40) }, base: { ref: 'main', sha: 'b'.repeat(40) }, ...over,
});
const fake = (routes: (url: string, method: string, body: unknown) => unknown, calls: { url: string; method: string; body?: unknown }[] = []) =>
  new GitHub('c', 'o/r', async (_id, url, options) => {
    const body = options?.body ? JSON.parse(String(options.body)) : undefined;
    calls.push({ url, method: options?.method ?? 'GET', body });
    const result = routes(url, options?.method ?? 'GET', body);
    if (result instanceof Error) throw result;
    return { status: 200, headers: new Headers(), body: JSON.stringify(result), url, redirects: [] } as never;
  });

test('GitHub: create PR maps to the host contract, reviewers and labels are best effort', async () => {
  const calls: { url: string; method: string; body?: unknown }[] = [];
  const host = fake((url, method) => {
    if (url.endsWith('/requested_reviewers')) return new IntegrationHttpError(new IntegrationError('x', 'remote_error', 502), url, 422);
    return method === 'POST' && url === '/repos/o/r/pulls' ? pr() : [];
  }, calls);
  const mr = await host.createMergeRequest({ source_branch: 'feature/x', target_branch: 'main', title: 'Add thing', description: 'Body', reviewer_logins: ['dev'], labels: 'a, b', squash: true });
  assert.deepEqual(calls[0], { url: '/repos/o/r/pulls', method: 'POST', body: { title: 'Add thing', head: 'feature/x', base: 'main', body: 'Body' } });
  assert.deepEqual(calls[1].body, { reviewers: ['dev'] });
  assert.equal(calls[2].url, '/repos/o/r/issues/7/labels');
  assert.deepEqual(calls[2].body, { labels: ['a', 'b'] });
  assert.equal(mr.iid, 7);
  assert.equal(mr.state, 'opened');
  assert.equal(mr.web_url, 'https://github.com/o/r/pull/7');
  assert.equal(mr.source_branch, 'feature/x');
  assert.equal(mr.sha, 'h'.repeat(40));
});

test('GitHub: a rejected PR creation reaches the caller and skips follow-up requests', async () => {
  const calls: { url: string; method: string }[] = [];
  const path = '/repos/o/r/pulls';
  const refusal = new IntegrationHttpError(new IntegrationError('Creation refused', 'remote_error', 502), path, 422);
  const host = fake(() => refusal, calls);

  await assert.rejects(host.createMergeRequest({
    source_branch: 'feature/x', target_branch: 'main', title: 'Add thing', reviewer_logins: ['dev'], labels: 'a',
  }), { message: 'Creation refused', code: 'remote_error', status: 502, remote_status: 422 });
  assert.equal(calls.length, 1);
  assert.equal(calls[0].url, path);
  assert.equal(calls[0].method, 'POST');
});

test('GitHub: updateMergeRequest patches title/body and maps the PR response', async () => {
  const calls: { url: string; method: string; body?: unknown }[] = [];
  const host = fake((url, method) => method === 'PATCH' ? pr({ title: 'Updated', body: 'New body' }) : pr(), calls);
  const mr = await host.updateMergeRequest(7, { title: 'Updated', description: 'New body' });
  assert.deepEqual(calls, [{ url: '/repos/o/r/pulls/7', method: 'PATCH', body: { title: 'Updated', body: 'New body' } }]);
  assert.equal(mr.iid, 7);
  assert.equal(mr.title, 'Updated');
  assert.equal(mr.description, 'New body');
  calls.length = 0;
  await host.updateMergeRequest(7, { description: 'Only body' });
  assert.deepEqual(calls[0], { url: '/repos/o/r/pulls/7', method: 'PATCH', body: { body: 'Only body' } });
  await assert.rejects(host.updateMergeRequest(0, { description: 'x' }), /Invalid pull request number/);
});

test('GitHub: state mapping, branch lookup, refs and unsupported review operations', async () => {
  const calls: { url: string; method: string }[] = [];
  const host = fake(url => url.includes('?state=open') ? [pr()] : pr({ state: 'closed', merged_at: '2026-01-02T00:00:00Z' }), calls);
  assert.equal((await host.getMergeRequest(7)).state, 'merged');
  assert.equal((await fake(() => pr({ state: 'closed' })).getMergeRequest(7)).state, 'closed');
  assert.equal((await host.findMergeRequestForBranch('feature/x'))?.iid, 7);
  assert.equal(calls[1].url, '/repos/o/r/pulls?state=open&head=o%3Afeature%2Fx');
  assert.equal(host.mergeRequestRef(7), 'refs/pull/7/head');
  await assert.rejects(host.getMergeRequest(0), /Invalid pull request number/);
  assert.equal(await fake(() => []).findMergeRequestForBranch('none'), null);
  await assert.rejects(host.listReviewRequests(), /не поддерживается/);
  await assert.rejects(host.createDiscussion(), /не поддерживается/);
  assert.throws(() => new GitHub('c', 'only-owner', async () => { throw new Error('Unexpected request'); }), /owner\/repo/);
});

test('GitHub preset: bearer token, Accept header and a valid saved shape', () => {
  const preset = integrationPresets.find(p => p.id === 'github-token')!;
  assert.doesNotThrow(() => validateAuthConfig(preset.auth_strategy, preset.auth_config));
  assert.equal(preset.code_host, 'github');
  assert.equal(preset.auth_config.token_header, 'Authorization');
  assert.equal(preset.auth_config.token_prefix, 'Bearer ');
  assert.equal(preset.auth_config.check_path, '/user');
});
