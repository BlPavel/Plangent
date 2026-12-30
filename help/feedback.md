# Замечания (feedback)

Контур «Замечания» собирает сигналы о качестве работы агентов и инструкций, превращает их в карточки замечаний, считает метрики по циклам и сравнивает «Было → Стало», предлагая улучшения через библиотеку. Настройки раздела хранятся в `app_settings` под ключами `feedback_settings` (global) и `feedback_settings:<scopeId>` (группа/проект) и доступны на уровнях **global, group, project**.

## Сбор сигналов

- **`capture_enabled`** (по умолчанию `true`) — пассивно сохранять в локальную базу реплики разработчика из рабочих чатов, замечания ревью и треды GitLab. Отключение останавливает запись новых сигналов, уже собранные данные остаются. Ответы интервью (сообщения с `_meta.plangent_interview`) не считаются замечаниями разработчика и отфильтровываются.
- Сырые сигналы (`RawFeedbackItem`) привязаны к проекту/группе, задаче, стадии, источнику и модели.

## Карточка замечания (`FeedbackCard`)

Поля: `project_id`, `group_id`, `task_id`, `stage` (`architecture | planning | implementation | review | qa`), `source` (`developer | agent_reviewer | gitlab`), `agent_id`, `model`, `category`, `severity` (`blocker | major | minor`), `what_wrong`, `expected`, `project_cycle_id`, `group_cycle_id`, `created_at`.

## Циклы и метрики

- Циклы ведутся отдельно для **проекта** и **группы** (`scope = 'project' | 'group'`, `scope_id`). Активный цикл создаётся автоматически; ручное закрытие цикла фиксирует паспорт, считает сводку и открывает следующий цикл.
- **Паспорт цикла** (`CyclePassportEntry`): `source` (`proposal | manual`), `target_kind` (`instruction | skill | external`), `target_ref`, `summary`, `target_categories`. Ручные правки паспорта разрешены; при закрытии цикла паспорт фиксируется.
- **Метрики цикла** (`CycleMetricsSummary`): число задач, замечаний и замечаний на задачу, число/доля критичных, разбивка по стадиям, число GitLab-замечаний, разбивка по категориям, использованные модели.
- **Сравнение «Было → Стало»** (`FeedbackComparison`): текущий цикл сравнивается с выбранным закрытым (по умолчанию последним). Для каждой записи паспорта — частота замечаний до/после и статус эффекта (`improved | low_data | no_effect | regression`), плюс регрессии по категориям. Если задач в выборке меньше **`min_sample_tasks`**, статус выборки `low_data` («Мало данных»). При смене моделей выставляется `model_changed`.
- **Рекомендации** (`CycleRecommendation`): `kind` (`linter | ci | process | tooling`), `title`, `detail`, `categories`.
- История циклов и запусков хранится; дашборд отдаёт `GET /api/feedback/dashboard` (активный цикл, метрики, необработанные сигналы, сравнение, история, последний запуск).

## Запуски разбора и анализа

`POST /api/feedback/runs` с `kind`: `extract` (разобрать сырые сигналы в карточки), `analyze` (проанализировать цикл и предложить улучшения), `extract_and_analyze`. Одновременно в одной области допустим один активный запуск (иначе 409). Запуск выполняется отдельной агентской сессией и отменяется `POST /api/feedback/runs/:runId/cancel`.

- **Разбор (extractor)**: лёгкий агент по брифингу забирает пачки сырых сигналов (`get_feedback_raw_batch`) и присылает карточки (`submit_feedback_extraction`) до исчерпания пачек. Карточки дедуплицируются и привязываются к циклам; счётчики `raw_processed`, `cards_created`, `noise_filtered` видны в `FeedbackRun`.
- **Анализ (analyzer)**: агент получает сводку активного цикла (`get_feedback_digest`), карточки (`get_feedback_cards`), при необходимости смотрит библиотеку (`get_library`, `get_instruction_text`) и записывает рекомендации (`record_cycle_recommendation`), а улучшения инструкций/скиллов предлагает через `propose_library_change` (библиотечные предложения — отдельный контур, применяет разработчик).
- Инструменты ролей: `feedback-extractor` — `get_feedback_raw_batch`, `submit_feedback_extraction`; `feedback-analyzer` — `get_feedback_digest`, `get_feedback_cards`, `record_cycle_recommendation`, `get_library`, `get_library_item`, `get_instruction_text`, `propose_library_change`.
- Удерживание сырья: **`raw_buffer_days`** — сколько дней хранить обработанные сырые записи (0 — удалять сразу после разбора).

## Настройки (`feedback_settings`)

Наследование: **project → group → global → default**; каждое поле переопределяется независимо; сброс (`reset`) удаляет переопределение уровня и возвращает наследование. Для агентов явный `null` — это отдельное переопределение «не задан» (отличается от отсутствия ключа).

| Ключ | Тип и значения | По умолчанию | Смысл |
| --- | --- | --- | --- |
| `capture_enabled` | boolean | `true` | Собирать замечания из рабочих чатов, ревью и GitLab. |
| `extractor_agent` | `{ agent_id, model?, effort? } \| null` | `null` | Агент для разбора сырых сигналов в карточки (лёгкая модель). Если не выбран — агент по умолчанию проекта или первый активный. |
| `analyzer_agent` | `{ agent_id, model?, effort? } \| null` | `null` | Агент для анализа цикла, сравнения «Было → Стало» и предложений улучшений (модель посильнее). Если не выбран — агент по умолчанию проекта. |
| `min_sample_tasks` | целое ≥ 1 | `5` | Минимальное число задач в выборке; иначе сравнение получает статус «Мало данных». |
| `raw_buffer_days` | целое ≥ 0 | `7` | Сколько дней хранить обработанные сырые записи (0 — удалять сразу). |

Валидация: `min_sample_tasks ≥ 1`, `raw_buffer_days ≥ 0`, `agent_id` непустой и существует в каталоге агентов, лишние поля отклоняются. API: `GET /api/feedback/settings?scope=global|group|project&scopeId=…` возвращает `own`, эффективные `values` и `sources` по каждому ключу (`own | group | global | default`); `PUT` принимает `settings` (частичный патч) и `reset` (список ключей). Пустой собственный объект удаляется из `app_settings`.

## Что Помощник может менять

Карточкой `feedback_settings_update` (`scope = 'global' | 'group' | 'project'`): любые из пяти полей (`settings`) и `reset`. Доступ к инспекции `feedback_settings` — через `get_plangent_target_settings`; секретов здесь нет. Разбор и анализ Помощник не запускает и библиотеку не меняет — только объясняет и настраивает параметры.
