import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';

const node = (code: string) => `node -e "${code.replace(/"/g, '\\"')}"`;

type CodedError = Error & { code?: string; status?: number };

function expectError(work: () => unknown): CodedError {
  try {
    work();
  } catch (error) {
    assert.ok(error instanceof Error, 'expected an Error');
    return error as CodedError;
  }
  return assert.fail('expected operation to throw');
}

test('commands adapter evaluates rules, runs and cancels commands and reads logs', async (t) => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-commands-adapter-'));
  process.env.PLANGENT_DATA_DIR = path.join(root, 'data');
  const repoRoot = path.join(root, 'project');
  fs.mkdirSync(repoRoot, { recursive: true });

  await import('../../core-services');
  const { createProject } = await import('../../core/projects');
  const settings = await import('../../core/settings');
  const commands = await import('../../infrastructure/commands/adapter');
  const { closeDb } = await import('../../infrastructure/db/schema');

  try {
    const group = createProject({ kind: 'group', name: 'Group' });
    const project = createProject({ name: 'Project', repo_path: repoRoot, group_id: group.id });

    await t.test('restriction rules support CRUD, resolution, exclude and partial detach', () => {
      assert.ok(settings.automaticCommandSlotLimit() >= 2);
      assert.equal(settings.automaticCommandSlotLimit(), commands.autoSlotLimit());

      const secrets = settings.createRestrictionRule({
        scope: 'global',
        target_id: null,
        kind: 'read_file',
        pattern: '.env',
        match_mode: 'glob',
        action: 'ask',
        enabled: true,
        title: 'Secrets',
        description: 'Do not read environment files',
      });
      const network = settings.createRestrictionRule({
        scope: 'group',
        target_id: group.id,
        kind: 'command',
        pattern: 'curl',
        match_mode: 'substring',
        action: 'ask',
        enabled: true,
        title: 'Network access',
        description: '',
      });
      const lockfiles = settings.createRestrictionRule({
        scope: 'project',
        target_id: project.id,
        kind: 'write_file',
        pattern: '*.lock',
        match_mode: 'glob',
        action: 'deny',
        enabled: true,
        title: 'Lockfiles',
        description: '',
      });

      assert.equal(
        settings.listRestrictionRules('global').find(entry => entry.rule.id === secrets.id)?.rule.title,
        'Secrets',
      );

      const effective = settings.effectiveRestrictionRules(project.id);
      assert.equal(effective.find(entry => entry.rule.id === secrets.id)?.origin, 'global');
      assert.equal(effective.find(entry => entry.rule.id === network.id)?.origin, 'group');
      assert.equal(effective.find(entry => entry.rule.id === lockfiles.id)?.origin, 'project');

      const updated = settings.updateRestrictionRule(lockfiles.id, {
        scope: 'project',
        target_id: project.id,
        kind: 'write_file',
        pattern: '*.lock',
        match_mode: 'glob',
        action: 'deny',
        enabled: true,
        title: 'Updated lockfiles',
        description: 'Changed',
      });
      assert.equal(updated.title, 'Updated lockfiles');
      assert.equal(
        settings.effectiveRestrictionRules(project.id).find(entry => entry.rule.id === lockfiles.id)?.rule.title,
        'Updated lockfiles',
      );

      const excluded = settings.setRestrictionRuleExcluded(network.id, project.id, true);
      assert.ok(excluded.excluded.includes(project.id));
      assert.equal(
        settings.effectiveRestrictionRules(project.id).some(entry => entry.rule.id === network.id),
        false,
      );
      const restored = settings.setRestrictionRuleExcluded(network.id, project.id, false);
      assert.equal(restored.excluded.includes(project.id), false);
      assert.equal(
        settings.effectiveRestrictionRules(project.id).some(entry => entry.rule.id === network.id),
        true,
      );

      const detached = settings.detachRestrictionRule(secrets.id, project.id, { action: 'deny' });
      assert.equal(detached.scope, 'project');
      assert.equal(detached.target_id, project.id);
      assert.equal(detached.detached_from, secrets.id);
      assert.equal(detached.action, 'deny');
      assert.equal(detached.kind, secrets.kind);
      assert.equal(detached.pattern, secrets.pattern);
      assert.equal(detached.match_mode, secrets.match_mode);
      assert.equal(detached.enabled, secrets.enabled);
      assert.equal(detached.title, secrets.title);
      assert.equal(detached.description, secrets.description);
      const parent = settings
        .listRestrictionRules('global')
        .find(entry => entry.rule.id === secrets.id)?.rule;
      assert.ok(parent?.excluded.includes(project.id));
      const afterDetach = settings.effectiveRestrictionRules(project.id);
      assert.equal(afterDetach.some(entry => entry.rule.id === secrets.id), false);
      assert.equal(afterDetach.find(entry => entry.rule.id === detached.id)?.origin, 'project');

      const invalid = expectError(() => settings.createRestrictionRule({
        scope: 'global',
        target_id: null,
        kind: 'command',
        pattern: '[',
        match_mode: 'regex',
        action: 'ask',
        enabled: true,
        title: 'Broken regex',
        description: '',
      }));
      assert.equal(invalid.code, 'validation');
      assert.equal(invalid.status, 400);

      const missing = expectError(() => settings.deleteRestrictionRule('missing-rule'));
      assert.equal(missing.code, 'not_found');
      assert.equal(missing.status, 404);
    });

    await t.test('runtime rules are evaluated for permission and filesystem operations', () => {
      const effective = settings.effectiveRestrictionRules(project.id);
      const rules = effective.map(({ rule }) => ({
        id: rule.id,
        kind: rule.kind,
        pattern: rule.pattern,
        matchMode: rule.match_mode,
        action: rule.action,
        title: rule.title,
      }));
      const scope = { writable: [repoRoot] };

      const readDenied = commands.evaluatePermission({
        policy: 'allow-all',
        toolCall: {
          kind: 'execute',
          title: 'Shell command',
          rawInput: { command: 'cat .env' },
        },
        scope,
        rules,
      });
      assert.equal(readDenied.outcome, 'deny');
      assert.equal(readDenied.reasonKind, 'restriction_rule');
      assert.equal(readDenied.matchedRule?.title, 'Secrets');
      assert.equal(readDenied.matchedRule?.action, 'deny');
      assert.equal(readDenied.matchedRule?.kind, 'read_file');

      const networkAsked = commands.evaluatePermission({
        policy: 'allow-all',
        toolCall: {
          kind: 'execute',
          title: 'Shell command',
          rawInput: { command: 'curl https://example.invalid' },
        },
        scope,
        rules,
      });
      assert.equal(networkAsked.outcome, 'ask');
      assert.equal(networkAsked.reasonKind, 'restriction_rule');
      assert.equal(networkAsked.matchedRule?.title, 'Network access');

      const fsReadDenied = commands.evaluateFsOperation({
        policy: 'allow-all',
        operation: 'read',
        path: '.env',
        scope,
        rules,
      });
      assert.equal(fsReadDenied.outcome, 'deny');
      assert.equal(fsReadDenied.matchedRule?.title, 'Secrets');

      const fsWriteDenied = commands.evaluateFsOperation({
        policy: 'allow-all',
        operation: 'write',
        path: 'package.lock',
        scope,
        rules,
      });
      assert.equal(fsWriteDenied.outcome, 'deny');
      assert.equal(fsWriteDenied.matchedRule?.title, 'Updated lockfiles');
    });

    await t.test('commands run, expose logs by owner and cancel through AbortSignal', async () => {
      const base = {
        owner: 'session-1',
        cwd: repoRoot,
        heavy: false,
        timeoutMs: 15000,
        slotLimit: 1,
      };
      const result = await commands.runCommand({
        ...base,
        command: node('console.log(1+1)'),
      });
      assert.equal(result.exitCode, 0);
      assert.equal(result.output.trim(), '2');
      assert.equal(result.timedOut, false);
      assert.equal(result.cancelled, false);
      assert.equal(result.queueTimedOut, false);
      assert.deepEqual(commands.slotStatus(1).running, []);

      const slice = commands.readCommandLog('session-1', result.id, { from: 1, count: 1 });
      assert.equal(slice.text.trim(), '2');
      assert.ok(slice.totalLines >= 1);
      const missingLog = expectError(() => commands.readCommandLog(
        'another-session',
        result.id,
        {},
      ));
      assert.equal(missingLog.code, 'not_found');
      assert.equal(missingLog.status, 404);
      const invalidGrep = expectError(() => commands.readCommandLog(
        'session-1',
        result.id,
        { grep: '[' },
      ));
      assert.equal(invalidGrep.code, 'validation');
      assert.equal(invalidGrep.status, 400);

      const controller = new AbortController();
      const running = commands.runCommand({
        ...base,
        owner: 'session-1',
        command: node('setTimeout(function(){}, 20000)'),
        signal: controller.signal,
      });
      setTimeout(() => controller.abort(), 150);
      const stopped = await running;
      assert.equal(stopped.cancelled, true);
      assert.equal(stopped.timedOut, false);
      assert.equal(stopped.queueTimedOut, false);
      assert.deepEqual(commands.slotStatus(1).running, []);

      const preAborted = new AbortController();
      preAborted.abort();
      const skipped = await commands.runCommand({
        ...base,
        owner: 'session-1',
        command: node('console.log("never")'),
        signal: preAborted.signal,
      });
      assert.equal(skipped.cancelled, true);
      assert.equal(skipped.output.trim(), '');
    });

    await t.test('deleting a project rule removes it from effective rules', () => {
      const own = settings
        .effectiveRestrictionRules(project.id)
        .find(entry => entry.origin === 'project' && entry.rule.kind === 'write_file');
      assert.ok(own, 'expected the project write rule');
      settings.deleteRestrictionRule(own.rule.id);
      assert.equal(
        settings.effectiveRestrictionRules(project.id).some(entry => entry.rule.id === own.rule.id),
        false,
      );
      const missing = expectError(() => settings.updateRestrictionRule(own.rule.id, {
        scope: 'project',
        target_id: project.id,
        kind: 'write_file',
        pattern: '*.lock',
        match_mode: 'glob',
        action: 'deny',
        enabled: true,
        title: 'Missing',
        description: '',
      }));
      assert.equal(missing.code, 'not_found');
      assert.equal(missing.status, 404);
    });
  } finally {
    closeDb();
    fs.rmSync(root, { recursive: true, force: true });
  }
});
