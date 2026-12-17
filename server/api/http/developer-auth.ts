import { randomBytes, timingSafeEqual } from 'node:crypto';
import type { NextFunction, Request, Response } from 'express';
import { localOrigin } from './local-origin';

const configuredToken = process.env.PLANGENT_UI_TOKEN?.trim();
const developerToken = configuredToken || randomBytes(32).toString('hex');

function tokenMatches(candidate: string | undefined): boolean {
  if (!candidate) return false;
  const provided = Buffer.from(candidate, 'utf8');
  const expected = Buffer.from(developerToken, 'utf8');
  return provided.length === expected.length && timingSafeEqual(provided, expected);
}

/** Developer-only settings mutations: local origin plus the per-process UI token. */
export function developerAuth(req: Request, res: Response, next: NextFunction): void {
  localOrigin(req, res, () => {
    if (!tokenMatches(req.get('x-plangent-developer-token'))) {
      res.status(403).json({ error: 'Developer token required' });
      return;
    }
    next();
  });
}
