import { rootForWorkspace } from '../../workspaces';
import { getProject } from '../../projects';
import { repositoryInfo } from '../../../infrastructure/git/operations';
import { DomainError } from '../../../models/domain-error';
import { IntegrationError } from '../../integrations';
import { resolveCodeHost } from '../../git';
import type { CodeHost, HostDiscussion } from '../../../models/code-host';

/** A colleague's discussion on the current branch's merge request, kept apart from the developer's threads with the agent. */
export interface ExternalNote { id: number; author: string; body: string; /** Written by the connected account, so it can be edited or deleted. */ mine: boolean }
export interface ExternalThread {
  id: string;
  resolved: boolean;
  /** Null for a general (not line-bound) discussion. */
  path: string | null;
  line: number | null;
  side: 'new' | 'old';
  notes: ExternalNote[];
}
export interface ExternalThreads {
  mr: { iid: number; title: string; url: string; state: string } | null;
  threads: ExternalThread[];
}

/** Only open threads whose last word is not ours are imported as new review cards. */
export function shouldImportThread(thread: ExternalThread): boolean {
  return !thread.resolved && thread.notes.at(-1)?.mine !== true;
}

/** Notes that appeared in the hosting thread since the card was last synchronized. */
export function newExternalNotes(previous: ExternalNote[], thread: ExternalThread): ExternalNote[] {
  const known = new Set(previous.map(note => note.id));
  return thread.notes.filter(note => !known.has(note.id));
}

/** Initial card text: the colleague's remarks, or the whole thread when only our notes remain. */
export function externalThreadText(thread: ExternalThread): string {
  const colleagues = thread.notes.filter(note => !note.mine).map(note => note.body.trim()).filter(Boolean);
  const all = thread.notes.map(note => note.body.trim()).filter(Boolean);
  return (colleagues.length ? colleagues : all).join('\n\n') || 'Комментарий из МР GitLab';
}

/** Text queued in the card so the agent sees new colleague comments in the next round. */
export function externalColleagueText(notes: ExternalNote[]): string {
  const body = notes.map(note => `**${note.author}:** ${note.body}`).join('\n\n');
  return `${notes.length > 1 ? 'Новые комментарии из GitLab' : 'Новый комментарий из GitLab'}:\n\n${body}`;
}

export function toThread(d: HostDiscussion, me?: number): ExternalThread | null {
  const notes = d.notes.filter(n => !n.system);
  if (!notes.length) return null;
  const position = notes.find(n => n.position)?.position;
  const side = position && position.new_line == null && position.old_line != null ? 'old' : 'new';
  return {
    id: d.id,
    resolved: notes.some(n => n.resolved),
    path: position ? (side === 'old' ? position.old_path : position.new_path) : null,
    line: position ? (side === 'old' ? position.old_line : position.new_line) ?? null : null,
    side,
    notes: notes.map(n => ({ id: n.id, author: n.author.name || n.author.username, body: n.body, mine: me !== undefined && n.author.id === me })),
  };
}

interface Dependencies {
  branch: (projectId: string) => Promise<string | null>;
  resolve: (projectId: string) => Promise<{ host: CodeHost }>;
}
const defaults: Dependencies = {
  async branch(projectId) {
    const project = getProject(projectId);
    if (!project || project.kind !== 'project') throw new DomainError('Project not found', 404);
    return (await repositoryInfo(project.repo_path))?.branch ?? null;
  },
  resolve: resolveCodeHost,
};

export function createExternalThreads(dependencies: Dependencies = defaults) {
  async function currentRequest(projectId: string) {
    const branch = await dependencies.branch(projectId);
    if (!branch) throw new DomainError('Выберите локальную рабочую ветку');
    const { host } = await dependencies.resolve(projectId);
    return { host, mr: await host.findMergeRequestForBranch(branch) };
  }
  return {
    /** Pulled on demand only: there is no background sync with the hosting. */
    async pull(projectId: string): Promise<ExternalThreads> {
      const { host, mr } = await currentRequest(projectId);
      if (!mr) return { mr: null, threads: [] };
      const [discussions, me] = await Promise.all([host.listDiscussions(mr.iid), host.currentUser().then(u => u.id, () => undefined)]);
      const threads = discussions.map(d => toThread(d, me)).filter((t): t is ExternalThread => !!t);
      return { mr: { iid: mr.iid, title: mr.title, url: mr.web_url, state: mr.state }, threads };
    },
    /** The reply is sent to the hosting, so it needs the developer's explicit confirmation. */
    async reply(projectId: string, discussionId: unknown, body: unknown, confirmed: unknown) {
      if (typeof discussionId !== 'string' || !discussionId) throw new DomainError('Invalid discussion');
      if (typeof body !== 'string' || !body.trim() || body.length > 100000) throw new DomainError('Введите текст ответа');
      if (confirmed !== true) throw new DomainError('Подтвердите отправку ответа в GitLab');
      const { host, mr } = await currentRequest(projectId);
      if (!mr) throw new IntegrationError('Для текущей ветки нет МР', 'not_found', 404);
      if (!(await host.listDiscussions(mr.iid)).some(d => d.id === discussionId))
        throw new DomainError('Обсуждение не найдено в МР текущей ветки. Подтяните замечания заново.', 404);
      await host.replyToDiscussion(mr.iid, discussionId, body);
      return this.pull(projectId);
    },
    /** Only the connected account's own, non-system notes of this MR may be changed. */
    async ownNote(projectId: string, discussionId: unknown, noteId: unknown) {
      if (typeof discussionId !== 'string' || !discussionId) throw new DomainError('Invalid discussion');
      if (typeof noteId !== 'number' || !Number.isSafeInteger(noteId)) throw new DomainError('Invalid note');
      const { host, mr } = await currentRequest(projectId);
      if (!mr) throw new IntegrationError('Для текущей ветки нет МР', 'not_found', 404);
      const [discussions, me] = await Promise.all([host.listDiscussions(mr.iid), host.currentUser()]);
      const note = discussions.find(d => d.id === discussionId)?.notes.find(n => n.id === noteId);
      if (!note) throw new DomainError('Комментарий не найден в МР текущей ветки. Подтяните замечания заново.', 404);
      if (note.system || note.author.id !== me.id) throw new DomainError('Можно менять только свои комментарии', 403);
      return { host, iid: mr.iid };
    },
    async edit(projectId: string, discussionId: unknown, noteId: unknown, body: unknown) {
      if (typeof body !== 'string' || !body.trim() || body.length > 100000) throw new DomainError('Введите текст комментария');
      const { host, iid } = await this.ownNote(projectId, discussionId, noteId);
      await host.updateNote(iid, discussionId as string, noteId as number, body);
      return this.pull(projectId);
    },
    async remove(projectId: string, discussionId: unknown, noteId: unknown, confirmed: unknown) {
      if (confirmed !== true) throw new DomainError('Подтвердите удаление комментария в GitLab');
      const { host, iid } = await this.ownNote(projectId, discussionId, noteId);
      await host.deleteNote(iid, discussionId as string, noteId as number);
      return this.pull(projectId);
    },
    async resolve(projectId: string, discussionId: unknown, resolved: unknown) {
      if (typeof discussionId !== 'string' || !discussionId) throw new DomainError('Invalid discussion');
      if (typeof resolved !== 'boolean') throw new DomainError('Invalid resolved');
      const { host, mr } = await currentRequest(projectId);
      if (!mr) throw new IntegrationError('Для текущей ветки нет МР', 'not_found', 404);
      if (!(await host.listDiscussions(mr.iid)).some(d => d.id === discussionId))
        throw new DomainError('Обсуждение не найдено в МР текущей ветки. Подтяните замечания заново.', 404);
      await host.resolveDiscussion(mr.iid, discussionId, resolved);
      return this.pull(projectId);
    },
  };
}
let service: ReturnType<typeof createExternalThreads> | undefined;
export const externalThreads = (workspaceId?: string) => workspaceId ? createExternalThreads({ ...defaults, branch: async projectId => (await repositoryInfo(rootForWorkspace(projectId, workspaceId)))?.branch ?? null }) : service ??= createExternalThreads();
