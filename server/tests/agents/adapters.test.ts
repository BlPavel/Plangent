import test from 'node:test';
import assert from 'node:assert/strict';

test('agents adapter restores public errors from native failures', async () => {
  const { restoreAgentsError, AgentCliMissingError } = await import('../../infrastructure/agents/adapter');
  const { DomainError } = await import('../../models/domain-error');
  const { SecretVaultError } = await import('../../infrastructure/secrets');

  const conflict = restoreAgentsError({ code: 'conflict', message: 'Занято', status: 409 });
  assert.ok(conflict instanceof DomainError);
  assert.equal((conflict as InstanceType<typeof DomainError>).status, 409);

  const cancelled = restoreAgentsError({ code: 'cancelled', message: 'cancelled', status: 499 });
  assert.equal((cancelled as Error & { code?: string; status?: number }).code, 'cancelled');
  assert.equal((cancelled as Error & { status?: number }).status, 499);

  const missing = restoreAgentsError({
    code: 'agent_cli_missing',
    message: 'CLI не установлен',
    status: 400,
    details: JSON.stringify({
      command: '/opt/bin/codex',
      install: { package: '@scope/codex@1.2.3', bin: 'codex', command: '/opt/bin/codex' },
    }),
  });
  assert.ok(missing instanceof AgentCliMissingError);
  assert.equal((missing as InstanceType<typeof AgentCliMissingError>).command, '/opt/bin/codex');
  assert.deepEqual((missing as InstanceType<typeof AgentCliMissingError>).plan, {
    package: '@scope/codex',
    version: '1.2.3',
    bin: 'codex',
    command: '/opt/bin/codex',
  });
  assert.deepEqual((missing as InstanceType<typeof AgentCliMissingError>).install, {
    package: '@scope/codex@1.2.3',
    command: '/opt/bin/codex',
    bin: 'codex',
  });

  const bareMissing = restoreAgentsError({
    code: 'agent_cli_missing',
    message: 'Для запуска агента нужен Node.js/npm (npx). Установите Node.js и повторите.',
    status: 400,
    details: JSON.stringify({ command: 'npx' }),
  });
  assert.ok(bareMissing instanceof AgentCliMissingError);
  assert.equal((bareMissing as InstanceType<typeof AgentCliMissingError>).plan, null);
  assert.match(bareMissing.message, /Node\.js\/npm/);

  const vault = restoreAgentsError({ code: 'vault_unavailable', message: 'Vault', status: 503 });
  assert.ok(vault instanceof SecretVaultError);

  const internal = restoreAgentsError({ code: 'internal', message: 'Сбой', status: 500 });
  assert.equal(internal.message, 'Сбой');
  assert.equal((internal as Error & { code?: string }).code, 'internal');
  assert.equal((internal as Error & { status?: number }).status, 500);
});

test('settings adapter restores public errors from native failures', async () => {
  const { restoreSettingsError } = await import('../../infrastructure/settings/adapter');
  const { DomainError } = await import('../../models/domain-error');
  const { ProjectError } = await import('../../models/project-error');
  const { SecretVaultError } = await import('../../infrastructure/secrets');

  assert.ok(restoreSettingsError({ code: 'conflict', message: 'Занято', status: 409 }) instanceof DomainError);
  assert.ok(restoreSettingsError({ code: 'agent_not_configured', message: 'Нет агента', status: 400 }) instanceof DomainError);
  assert.ok(restoreSettingsError({ code: 'vault_unavailable', message: 'Vault', status: 503 }) instanceof SecretVaultError);
  assert.ok(restoreSettingsError({ code: 'not_found', message: 'Нет проекта', status: 404 }, { projectCodes: ['not_found'] }) instanceof ProjectError);
  const unknown = restoreSettingsError({ code: 'validation', message: 'Некорректно', status: 400 });
  assert.equal(unknown.message, 'Некорректно');
  assert.equal((unknown as Error & { status?: number }).status, 400);
});
