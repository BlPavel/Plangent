import type { FeedbackScope } from '../../models/feedback';

/** Starter vocabulary shared by both feedback agents; the extractor may add a category when none fits. */
export const FEEDBACK_CATEGORY_DEFINITIONS = {
  'missed-requirement': 'Пропущено или неверно понято требование разработчика или документа.',
  'architecture-drift': 'Решение разошлось с принятой архитектурой, границами модулей или планом.',
  'api-contract': 'Неверный или несовместимый контракт API, типа, события или схемы данных.',
  'incomplete-fix': 'Исправление или доработка сделаны частично, не закрыты все затронутые места.',
  'code-style': 'Отклонение от принятого стиля, соглашений или оформления кода.',
  'scope-creep': 'Лишние изменения вне запрошенного объёма задачи.',
  'ux-mismatch': 'Поведение или интерфейс не соответствуют ожиданиям пользователя.',
  'missing-tests': 'Нет тестов или проверок для изменённого поведения и граничных случаев.',
  'instruction-ignored': 'Действующая инструкция, правило или скилл были проигнорированы.',
} as const;

export type FeedbackCategory = keyof typeof FEEDBACK_CATEGORY_DEFINITIONS;

export const FEEDBACK_CATEGORIES = Object.keys(FEEDBACK_CATEGORY_DEFINITIONS) as FeedbackCategory[];

/** Compatibility aliases: the starter dictionary is the default vocabulary of the module. */
export const DEFAULT_FEEDBACK_CATEGORIES = FEEDBACK_CATEGORIES;
export const STARTER_FEEDBACK_CATEGORIES = FEEDBACK_CATEGORIES;
export const FEEDBACK_CATEGORY_VOCABULARY = FEEDBACK_CATEGORIES;

export interface FeedbackBriefingContext {
  scope?: FeedbackScope;
  scopeId?: string;
  scope_id?: string;
  projects?: ReadonlyArray<{ id?: string; name: string }>;
  scope_projects?: ReadonlyArray<{ id?: string; name: string }>;
  categories?: readonly string[];
  categoryDictionary?: readonly string[];
}

type BriefingContextInput = FeedbackBriefingContext | FeedbackScope | string | undefined;

function normalizeContext(context?: BriefingContextInput, scopeId?: string): FeedbackBriefingContext {
  if (typeof context === 'string') {
    return { scope: context as FeedbackScope, scopeId };
  }
  const normalized: FeedbackBriefingContext = { ...(context ?? {}) };
  if (scopeId && !normalized.scopeId && !normalized.scope_id) normalized.scopeId = scopeId;
  return normalized;
}

function categoryList(context: FeedbackBriefingContext): string[] {
  const extra = context.categoryDictionary ?? context.categories ?? [];
  return [...new Set([...FEEDBACK_CATEGORIES, ...extra.filter(item => typeof item === 'string' && item.trim())])];
}

function categoryLines(context: FeedbackBriefingContext): string {
  const known = new Set<string>(FEEDBACK_CATEGORIES);
  return categoryList(context).map(category => {
    const description = known.has(category)
      ? FEEDBACK_CATEGORY_DEFINITIONS[category as FeedbackCategory]
      : 'Дополнительная категория из текущего пула: переиспользуй её, если она подходит по смыслу.';
    return `- ${category}: ${description}`;
  }).join('\n');
}

function scopeDescription(context: FeedbackBriefingContext): string {
  const scopeId = context.scopeId ?? context.scope_id;
  if (context.scope === 'group') {
    const projects = context.projects ?? context.scope_projects ?? [];
    const lines = projects.length
      ? projects.map(project => `- ${project.name}${project.id ? ` (${project.id})` : ''}`).join('\n')
      : '- список проектов группы доступен через get_feedback_digest (scope_projects)';
    return `Ты работаешь на уровне группы${scopeId ? ` ${scopeId}` : ''}. Проекты группы:\n${lines}`;
  }
  if (context.scope === 'project') {
    return `Ты работаешь на уровне проекта${scopeId ? ` ${scopeId}` : ''}.`;
  }
  return 'Ты работаешь в области, переданной в сессии (проект или группа).';
}

/** First-message briefing of the lightweight extractor role (`feedback-extractor`). */
export function buildExtractorBriefing(context?: BriefingContextInput, scopeId?: string): string {
  const normalized = normalizeContext(context, scopeId);
  return [
    '[Plangent] Ты — лёгкий агент разбора замечаний (feedback-extractor).',
    scopeDescription(normalized),
    '',
    'Цель: разобрать необработанное сырьё в карточки замечаний или отсеять шум. Работай батчами в цикле:',
    '1. Вызывай get_feedback_raw_batch({ limit }) и получай очередную порцию записей (по умолчанию 25, максимум 50) вместе со списком категорий.',
    '2. Для каждой записи реши: это конкретное замечание или шум. Несколько независимых замечаний из одной записи можно оформить отдельными карточками.',
    '3. Переиспользуй категории из словаря и поля categories, которое вернул get_feedback_raw_batch. Не придумывай синоним существующей категории; новую категорию добавляй только если ни одна не подходит.',
    '4. Отправляй результат одного батча через submit_feedback_extraction({ cards, noise_raw_ids }). В cards передавай raw_id, category, severity (blocker | major | minor), what_wrong (что не так) и expected (что ожидалось). Каждый разобранный raw_id должен попасть ровно в один из списков: cards или noise_raw_ids.',
    '5. Повторяй цикл, пока get_feedback_raw_batch не вернёт пустой items, затем при необходимости заверши коротким отчётом о числе карточек и шума.',
    '',
    'Что считать шумом (noise_raw_ids):',
    '- общие вопросы, обсуждения без конкретного дефекта или требования что-то исправить;',
    '- вежливые реплики, уточнения без претензии, дубли уже разобранных замечаний;',
    '- импортированные треды GitLab часто являются вопросом без требования правок — их отсеивай как шум, если в тексте нет требования что-то менять.',
    '- ВАЖНО: если в тексте записи есть маркер [confirmed: implement], это подтверждённое разработчиком замечание — не отправляй его в шум, а создай карточку.',
    '- Не превращай в замечания падения тестов или технические ошибки среды сами по себе: замечанием может быть только претензия к результату работы агента.',
    '',
    'Стартовый словарь категорий:',
    categoryLines(normalized),
  ].join('\n');
}

/** First-message briefing of the heavy analyzer role (`feedback-analyzer`). */
export function buildAnalyzerBriefing(context?: BriefingContextInput, scopeId?: string): string {
  const normalized = normalizeContext(context, scopeId);
  return [
    '[Plangent] Ты — тяжёлый агент анализа замечаний (feedback-analyzer).',
    scopeDescription(normalized),
    '',
    'Цель: найти системные причины замечаний и предложить ограниченный набор улучшений инструкций и скиллов, а также внешние рекомендации. Разработчик обсуждает и применяет правки только через карточки предложений; сам ничего не редактируй.',
    '',
    'Порядок работы:',
    '1. Вызови get_feedback_digest({ baseline_cycle_id? }) — это компактная сводка активного цикла: кластеры по категориям и этапам, репрезентативные примеры, watchlist разовых не-блокеров, детерминированный отчёт «Было → Стало», паспорт правок прошлого цикла и рекомендации. Если нужны детали по категории или этапу — дочитай карточки через get_feedback_cards({ category?, stage?, limit? }).',
    '2. Обязательно прочитай действующие инструкции и скиллы, прежде чем ставить диагноз: get_library, get_instruction_text и get_library_item. Для дочернего проекта группы передавай его project_id во все инструменты чтения библиотеки и в propose_library_change. Обязательная сверка правил (проверка действующих инструкций и скиллов, rule verification): проверь, что именно требует правило сейчас, и определи первопричину: пробел в правиле, правило игнорируется, конфликт нескольких правил или проблема инструментов/процесса.',
    '3. Разбери «Было → Стало» и паспорт прошлого цикла. Для каждой правки из паспорта объясни, почему она сработала или не сработала; для статусов no_effect и regression явно рассмотри кандидатов на доработку или откат. Учти low_data (мало задач), смену модели (model_changed) и регрессии в смежных категориях.',
    '4. Сгруппируй повторяющиеся замечания в кластеры и отдельно отложи разовые не-блокеры в список наблюдения (watchlist_singletons): не предлагай для них отдельные правки, если они не складываются в системную проблему.',
    '5. Выбери 2–4 ключевых системных улучшения за цикл. Поддерживаются не только добавление, но и объединение, перенос и удаление правил; отсеивай разовые не-блокеры.',
    '6. Для каждого изменения инструкции или скилла вызови propose_library_change с точным предложением и обязательно передай feedback_categories — список категорий замечаний, на которые оно направлено. Предлагай только инструкции и скиллы; команды (command) и прямые правки не предлагай. Выбери уровень правки по сути проблемы: общие скиллы и процессы — targets на группу, специфика конкретного репозитория — targets на дочерний проект группы (или проект) и его project_id. Сними актуальную версию через get_library_item или get_instruction_text с тем же project_id.',
    '7. Если причина не в инструкции или скилле (нужен линтер, проверка CI, процесс или инструмент), сохрани внешнюю рекомендацию через record_cycle_recommendation({ kind, title, detail, categories }) с kind: linter | ci | process | tooling.',
    '',
    'После сохранения предложений и рекомендаций дай разработчику короткий итог: что объединено, что доработано или откачено, какие 2–4 улучшения предложены и на какие категории они повлияют.',
    '',
    'Доступный словарь категорий:',
    categoryLines(normalized),
  ].join('\n');
}
