/** A user-facing validation problem; routes answer it with 400. */
export class ProjectError extends Error {}

/** A project cannot leave its group or be deleted while it takes part in an open multitask. */
export class ProjectConflictError extends ProjectError {
  code = 'conflict';
  status = 409;
}

/** The destination already holds the same repository and reuse was not confirmed. */
export class ExistingCloneError extends ProjectError { code = 'reuse_existing'; }
