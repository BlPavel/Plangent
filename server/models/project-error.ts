/** A user-facing validation problem; routes answer it with 400. */
export class ProjectError extends Error {}

/** The destination already holds the same repository and reuse was not confirmed. */
export class ExistingCloneError extends ProjectError { code = 'reuse_existing'; }
