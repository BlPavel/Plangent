# Итеративные задачи

Итеративная задача — исследовательская или инженерная работа, которую Plangent ведёт циклами: разведка → направления → итерации с проверками → решения → консолидация → отчёт/финальное ревью.

## Параметры создания (`IterativeTaskInput`)

- `title`, `external_key`, **`goal`** — цель работы.
- **`max_iterations`** — бюджет итераций (включая консолидацию).
- **`output_mode`**: `code` — результат в коде/ветке; `report` — исследовательский отчёт без изменения кода.
- **`constraints`** — ограничения и требования (текст).
- **`check_commands`** — команды проверки. Для каждой: `label`, `command`, `kind` (`test | benchmark | lint | typecheck | custom`), `heavy`, `source` (`developer | project | orchestrator`). Команды проекта и разработчика объединяются с предложенными оркестратором; по метрикам (benchmark) учитывается направление «больше/меньше — лучше».
- **`max_fix_attempts`** — сколько раз чинить падение проверок в одной итерации (repair-цикл в той же сессии исполнителя).
- **`max_no_progress`** — порог итераций без прогресса; при достижении прогон останавливается (`max_no_progress`).
- **`pause_after_recon`** — пауза после фазы разведки.
- `place`/`base_branch`/`branch_name`/`branch` — где работать (для `code`), `auto_start` — сразу запустить. Для `report` ветка не создаётся, достаточно `base_branch` при необходимости.

Настройки рабочего места, агента, ограничений и политики берутся из обычных настроек проекта/группы/global (как у задач).

## Фазы и статусы

Фазы (`phase`): `reconnaissance` → `paused_recon` → `planning` → `executing` → `checking` → `repairing` → `deciding` → `consolidating` → `reviewing` → `done`.

Статусы (`status`): `idle`, `running`, `paused`, `waiting_developer`, `finished`, `stopped`, `failed`.

- **Разведка**: оркестратор изучает репозиторий, формулирует направления (`directions`: `title`, `scope`, `lens`, статус `pending | in_progress | done | dead_end`, заметки, позиция), извлечённые ограничения и команды проверки.
- **Итерация** (`IterativeIteration`): `kind` — `execute` или `consolidate`; `focus`, `lens`, `directionId`, `strategy`; `baseSha` → `resultSha`; статусы `running | checking | repairing | deciding | accepted | alternative | reverted | failed`; `fixAttempts`, `summary`, `tradeOffs`, `effectSummary`, `effectImproved`, `pros`, `cons`, `coveredIndex`, результаты проверок `checks` (`passed`, `exitCode`, `durationMs`, `summary`, `logId`, метрики), `sanityWarnings`, `decisionReason`.
- **Стратегии**: `stacking` — развивать текущий результат; `branching` — ветвить альтернативу от базы; `synthesis` — объединить лучшее из нескольких направлений.
- **Решения** (`decisions`): `accept` (принять итерацию), `alternative` (сохранить как жизнеспособную альтернативу), `revert` (откатить); с причиной, статусом направления и оценкой trade-offs.
- **Контрольные точки (checkpoint)**: перед итерацией фиксируется базовый коммит; жизнеспособные альтернативы сохраняются во внутренних Git-ссылках `refs/plangent/iterative/...`, их можно посмотреть (`diff` между base и альтернативой) и переключить рабочую ветку на сохранённый снапшот (409 при грязном worktree или активном прогоне).
- **Детерминированные предупреждения** (sanity-check по diff): пропуск/удаление тестов, правка бенчмарка — попадают в `sanityWarnings`.
- **Находки** (`findings`): `title`, `category`, `severity` (`critical | high | medium | low | info`), `locations`, `description`, `recommendation`, статус `open | converted | dismissed`, связанные задачи. **Проверенные области** (`checkedAreas`).
- **Финализация**: итоговая сводка (`finalSummary`), финальное ревью (уровень 2, отдельная сессия ревью, `finalReviewSummary`), отчёт.

## Роли и инструменты

- **`iterative-orchestrator`** — ведёт прогон: `iterative_get_state`, `iterative_save_recon`, `iterative_dispatch_iteration`, `iterative_record_decision`, `iterative_finish_run`, `iterative_reply_executor`, `iterative_escalate_developer`. Единый чат оркестратора доступен разработчику (`POST .../iterative/orchestrator-chat`), в нём же вопросы и эскалации (`waiting_developer`).
- **`iterative-executor`** — выполняет итерацию: `iterative_report_iteration`, `iterative_request_help`.
- **`iterative-consolidator`** — собирает итоговый отчёт и публикует находки: `iterative_report_iteration`, `iterative_publish_report`.

## Управление прогоном

- `POST .../iterative-tasks` — создать задачу и прогон (опционально `auto_start`).
- `GET .../iterative` — состояние прогона.
- `start` — запустить/продолжить; `pause` — мягкая пауза (текущая итерация завершается, затем `paused`); `resume`; `stop` (`finalize?: boolean` — остановить цикл и перейти к финализации либо сразу остановить).
- `orchestrator-chat` — получить/создать чат оркестратора текущего прогона.
- `alternatives/:iterationId/diff` и `alternatives/:iterationId/switch` — diff и переключение на альтернативу.
- `report/create-task` — создать задачу Plangent (`task | errand | iterative`) из выбранных находок отчёта (`findingIds`, `targetKind`, опционально ветка/запуск).
- `report/export` — экспортировать Markdown отчёта (всего или выбранных находок) в буфер/файл (`targetPath`).

Каталог настроек, отдельного от Git/Feedback, у итеративных задач нет: всё поведение задаётся параметрами прогона и обычными настройками проекта.
