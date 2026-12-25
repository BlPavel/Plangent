import type { LibraryItemType, LibraryScope } from '../contracts';
import libraryTypeRules from './library-types.json';

type LibraryTypeRule = { scopes: readonly LibraryScope[]; singlePerLevel: boolean; text: boolean };
type LibraryTypeLabels = { title: string; editorTitle?: string; formTitle?: string; listTitle?: string };

const rules = libraryTypeRules as Record<LibraryItemType, LibraryTypeRule>;

/** UI labels only: validation policy (scopes, singlePerLevel, text) comes from library-types.json. */
const labels = {
  skill: { title: 'скилл', formTitle: 'Скилл', listTitle: 'Скиллы' },
  command: { title: 'команда', formTitle: 'Команда', listTitle: 'Команды' },
  main: { title: 'main', formTitle: 'Главный файл', listTitle: 'Главный файл' },
  'instruction-guide': { title: 'руководство по инструкциям', editorTitle: 'Руководство по инструкциям' },
  'code-fixer-instruction': { title: 'Агент доработки', editorTitle: 'Агент доработки' },
  'commit-rules': { title: 'правила коммитов', editorTitle: 'Правила коммитов' },
  'mr-rules': { title: 'правила МР', editorTitle: 'Правила МР' },
  'mr-reply-instruction': { title: 'ответы в GitLab', editorTitle: 'Ответы в GitLab' },
  'plan-template': { title: 'шаблон плана', editorTitle: 'Шаблон плана' },
  'plan-review-instruction': { title: 'ревью плана', editorTitle: 'Ревью плана' },
  'mr-review-instruction': { title: 'ревью кода', editorTitle: 'Ревью кода' },
  'interview-instruction': { title: 'Уточняющее интервью', editorTitle: 'Уточняющее интервью' },
  'architecture-template': { title: 'Как писать архитектуру', editorTitle: 'Как писать архитектуру' },
  'qa-template': { title: 'Как писать QA', editorTitle: 'Как писать QA' },
  'architecture-review-instruction': { title: 'Ревью архитектуры', editorTitle: 'Ревью архитектуры' },
  'qa-review-instruction': { title: 'Ревью QA', editorTitle: 'Ревью QA' },
  'review-skill': { title: 'скилл ревью', formTitle: 'Скилл ревью', listTitle: 'Скиллы ревью' },
  'plan-review-skill': { title: 'скилл ревью плана', formTitle: 'Ревью плана', listTitle: 'Ревью плана' },
  'architecture-review-skill': { title: 'Ревью архитектуры', formTitle: 'Ревью архитектуры', listTitle: 'Ревью архитектуры' },
  'qa-review-skill': { title: 'Ревью QA', formTitle: 'Ревью QA', listTitle: 'Ревью QA' },
  'queue-orchestrator-instruction': { title: 'Оркестратор очереди', editorTitle: 'Оркестратор очереди' },
} satisfies Record<LibraryItemType, LibraryTypeLabels>;

type LibraryTypeLabelsMap = typeof labels;

/** Shared policy only. Built-in content and installation belong to the server. */
export const LIBRARY_TYPES = Object.fromEntries(
  (Object.keys(labels) as LibraryItemType[]).map(type => [type, { ...rules[type], ...labels[type] }]),
) as { [K in LibraryItemType]: LibraryTypeLabelsMap[K] & LibraryTypeRule };

/** The item form exposes lists/templates; other texts have dedicated editors. Order is UI order. */
export const LIBRARY_FORM_TYPES: LibraryItemType[] = ['skill', 'command', 'main', 'plan-template', 'review-skill',
  'architecture-template', 'qa-template', 'architecture-review-skill', 'qa-review-skill', 'plan-review-skill'];
export function libraryTypeLabel(type: LibraryItemType, usage: 'form' | 'list'): string {
  const definition: LibraryTypeLabels & LibraryTypeRule = LIBRARY_TYPES[type];
  if (definition.formTitle) return usage === 'form' ? definition.formTitle : definition.listTitle ?? definition.formTitle;
  return definition.editorTitle ?? definition.title;
}

export type TextInstructionType =
  | 'instruction-guide'
  | 'code-fixer-instruction'
  | 'commit-rules'
  | 'mr-rules'
  | 'mr-reply-instruction'
  | 'plan-template'
  | 'plan-review-instruction'
  | 'mr-review-instruction'
  | 'interview-instruction'
  | 'architecture-template'
  | 'qa-template'
  | 'architecture-review-instruction'
  | 'qa-review-instruction'
  | 'queue-orchestrator-instruction';
export const TEXT_INSTRUCTION_TYPES = (Object.keys(LIBRARY_TYPES) as LibraryItemType[]).filter(type => LIBRARY_TYPES[type].text) as TextInstructionType[];
export const isLibraryItemType = (type: string): type is LibraryItemType => Object.hasOwn(LIBRARY_TYPES, type);
export const isTextInstructionType = (type: string): type is TextInstructionType => isLibraryItemType(type) && LIBRARY_TYPES[type].text;
export const isGlobalOnlyType = (type: string): boolean => isLibraryItemType(type) && !LIBRARY_TYPES[type].scopes.includes('project');

function section<T extends LibraryItemType>(title: string, types: T[]) { return { title, types }; }
export const LIBRARY_SECTIONS = {
  global: {
    skills: section('Скиллы', ['skill']), 'instruction-guide': section('Руководство по инструкциям', ['instruction-guide']),
    'code-fixer': section('Агент доработки', ['code-fixer-instruction']), 'commit-rules': section('Коммиты', ['commit-rules']),
    'mr-rules': section('МР', ['mr-rules']),
    'mr-reply': section('Ответы в GitLab', ['mr-reply-instruction']),
    'plan-template': section('Шаблон плана', ['plan-template']), 'architecture-template': section('Как писать', ['architecture-template']),
    'qa-template': section('Как писать', ['qa-template']), 'plan-review': section('Ревью плана', ['plan-review-instruction']),
    'mr-review': section('Код', ['mr-review-instruction']), 'architecture-review': section('Ревью', ['architecture-review-instruction']),
    'qa-review': section('Ревью', ['qa-review-instruction']), interview: section('Уточняющее интервью', ['interview-instruction']),
    'queue-orchestrator': section('Оркестратор очереди', ['queue-orchestrator-instruction']),
  },
  project: {
    items: section('Элементы', ['main', 'skill', 'review-skill', 'command']),
    'review-skills': section('Скиллы ревью', ['review-skill']),
    guide: section('Руководство для агента', ['instruction-guide']), fixer: section('Агент доработки', ['code-fixer-instruction']),
    commits: section('Коммиты', ['commit-rules']), mr: section('Merge request', ['mr-rules']),
    'mr-reply': section('Ответы в GitLab', ['mr-reply-instruction']),
    'plan-template': section('Шаблон плана', ['plan-template']), 'architecture-template': section('Как писать', ['architecture-template']),
    'qa-template': section('Как писать', ['qa-template']),
    'mr-review': section('Код', ['mr-review-instruction']), 'plan-review': section('Ревью плана', ['plan-review-instruction']),
    'architecture-review': section('Ревью', ['architecture-review-instruction']), 'qa-review': section('Ревью', ['qa-review-instruction']),
    'queue-orchestrator': section('Оркестратор очереди', ['queue-orchestrator-instruction']),
  },
};
export function librarySection(scope: LibraryScope, id: string) {
  const sections: Record<string, { title: string; types: LibraryItemType[] }> = LIBRARY_SECTIONS[scope];
  return Object.hasOwn(sections, id) ? sections[id] : undefined;
}
export function librarySectionForType(scope: LibraryScope, type: LibraryItemType): string | undefined {
  return Object.entries(LIBRARY_SECTIONS[scope]).find(([, value]) => (value.types as readonly LibraryItemType[]).includes(type))?.[0];
}
