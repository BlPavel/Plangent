import type { RestrictionAction, RestrictionKind, RestrictionMatchMode, RestrictionScope } from '@contracts'

export const KIND_LABELS: Record<RestrictionKind, string> = { command: 'Команда', read_file: 'Чтение файла', write_file: 'Запись файла' }
export const ACTION_LABELS: Record<RestrictionAction, string> = { ask: 'Спрашивать', deny: 'Запрещать' }
export const ORIGIN_LABELS: Record<RestrictionScope, string> = { global: 'Глобальное', group: 'Группа', project: 'Проект' }
export const MODE_LABELS: Record<RestrictionMatchMode, string> = { glob: 'Маска пути', substring: 'Подстрока', regex: 'Регулярное выражение' }
