import { DomainError } from '../../models/domain-error';

/**
 * A failed Git operation with the same shape the server has always exposed:
 * a developer-facing message, redacted output and a machine-readable code.
 */
export class GitOperationError extends DomainError {
  constructor(message: string, public output = '', public code = 'git_failed') { super(message, 409); }
}
