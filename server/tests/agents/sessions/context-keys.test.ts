import '../../../core-services';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { chatProfileForSession, resolveContextKey } from '../../../core/agents';
import type { AgentSession } from '../../../models';

function session(metadata: Record<string, unknown>, role: AgentSession['role'] = 'chat'): AgentSession {
  return {
    id: 'session-1',
    project_id: 'project-1',
    task_id: null,
    step_ids: [],
    role,
    agent_id: 'agent-1',
    model: 'mock',
    acp_session_id: null,
    title: 'Session',
    status: 'ready',
    reason: '',
    policy: 'read-only',
    metadata,
    created_at: '',
    updated_at: '',
  };
}

test('branch review marker resolves to read-only branch-review for both string and legacy boolean markers', () => {
  for (const marker of ['review-1', true]) {
    const record = session({ mr_private: true, branch_review: marker });
    assert.equal(resolveContextKey(record), 'branch-review');
    const profile = chatProfileForSession(record);
    assert.equal(profile.policy_mode, 'fixed_read_only');
    assert.equal(profile.auto_title, false);
    assert.equal(profile.allow_git_for_turn, false);
  }
  assert.equal(resolveContextKey(session({ mr_private: true })), 'mr-private');
  assert.equal(resolveContextKey(session({ mr_private: true, branch_review: '  ' })), 'mr-private');
  assert.equal(resolveContextKey(session({ mr_private: true, branch_review: 'review-1', context_key: 'chat' })), 'chat');
});
