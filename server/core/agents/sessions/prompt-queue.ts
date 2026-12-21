import * as agents from '../../../infrastructure/agents/adapter';
export type { QueuedPrompt } from '../../../infrastructure/agents/adapter';
export const queuedPrompts = agents.queuedPrompts;
export const enqueue = agents.enqueuePrompt;
export const editQueued = agents.editQueuedPrompt;
