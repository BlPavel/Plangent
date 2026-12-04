# Платформенный слой `plangent-platform` и перенос домена интеграций в Rust

## Цель

Заложить в Rust workspace `server/` общий платформенный крейт `plangent-platform` (слой БД и хранилище секретов) и перенести целиком домен интеграций вместе с хранением и аутентифицированным HTTP-клиентом в новый доменный крейт `plangent-integrations`, подключённый к Node-серверу через общую библиотеку `plangent-node`. Доменная логика `plangent-integrations` изолируется от конкретной СУБД за интерфейсом репозитория, чтобы в будущем можно было перейти с SQLite на другую БД (например, PostgreSQL) без переписывания бизнес-логики, а слоевая структура крейта (`lib.rs`, `api.rs`, `models/`, `services/`, `repositories/`) закрепляется как единый шаблон для следующих БД-доменов. Все существующие потребители — HTTP API (`/api/integrations/*`), проекты, источники документации (`docs-sources`), адаптеры код-хостов (`gitlab`, `github`) и Electron (`SafeStorageVault`) — сохраняют прежние контракты и поведение без изменений. Вне скоупа остаются входящие транспорты (HTTP/WS/MCP), перенос `docs-sources` и `code-hosts`, а также внутренняя шина событий (`events`), см. [[цель-границы-задачи-и-стратегия-миграции]].

## Текущая ситуация

Сейчас в `server/Cargo.toml` входят три крейта: доменные `plangent-git` и `plangent-terminals`, а также общий N-API мост `plangent-node` (`server/native/plangent-node.node`, загружаемый через `server/infrastructure/native/addon.ts`). Проверка `scripts/check-rust.cjs` запрещает любые локальные Cargo-зависимости у доменных крейтов, так как общего платформенного уровня ещё нет.

Домен интеграций полностью реализован на TypeScript и распределён по слоям Node-сервера (подробная инвентаризация — в [[текущее-устройство-и-границы-модуля-интеграций]]):

- **Прикладная логика (`server/core/integrations/`):** CRUD организаций, учёток и подключений, валидация `AuthConfig`, пресеты (`presets.ts`), управление сессиями и дедупликация логинов (`sessions.ts`), выполнение `authenticatedRequest` и `checkConnection` (`http-client.ts`).
- **HTTP-клиент (`server/infrastructure/http-client/`):** `config.ts`, стратегии входа `basic`/`form`/`token`/`auto` (`strategies.ts`), ручные редиректы и cookie-изоляция (`integration-client.ts`), `IntegrationHttpError` и `redact`.
- **Персистентность (`server/infrastructure/db/`):** единое соединение `better-sqlite3` в `schema.ts` (`WAL`, `foreign_keys = ON`, без `busy_timeout`), миграции в `001-schema.ts` и `006-migrateIntegrations.ts` (4 таблицы `integration_*` и колонка `projects.connection_id`), SQL-репозитории в `repositories/integrations/`.
- **Секреты (`server/infrastructure/secrets/index.ts`):** интерфейс `SecretVault` с тремя реализациями (`SafeStorageVault` из Electron, `DevFileVault` с `.dev-secret-key`, `InMemoryVault`), бинарный формат `plangent-v1:<kind>\0<payload>`.
- **Внешние потребители:** маршруты `server/api/http/routes/integrations.ts` (контракты в `contracts/integrations.d.ts`), `server/core/projects/index.ts`, `server/core/projects/sources/` + `server/infrastructure/docs-sources/` и `server/core/git/hosts/` + `server/infrastructure/code-hosts/`.

Главные ограничения текущего устройства: отсутствие общего слоя БД и секретов в Rust, совместный доступ Node (`better-sqlite3`) и Rust к одному файлу `plangent.db` в переходный период (включая требование освобождать файловый дескриптор до удаления каталога на Windows) и необходимость поддерживать Electron `SafeStorageVault` через границу N-API без блокировки главного потока Node.js (см. [[риски-и-открытые-решения-для-этапа-архитектуры]]).

## Трёхуровневая архитектура Rust workspace

```mermaid
flowchart TD
    NODE["plangent-node (Уровень 2: композиция и N-API)"]
    GIT["plangent-git (Уровень 1: домен)"]
    TERM["plangent-terminals (Уровень 1: домен)"]
    INT["plangent-integrations (Уровень 1: домен)"]
    PLAT["plangent-platform (Уровень 0: платформа)"]

    NODE -->|Секция Git| GIT
    NODE -->|Секция Terminals| TERM
    NODE -->|Секция Integrations| INT
    NODE -->|db::sqlite, secrets| PLAT
    INT -->|db::sqlite, secrets| PLAT
```

Зависимости внутри `server/Cargo.toml` подчиняются трёхуровневой модели (см. [[платформенный-слой-plangent-platform-и-правила-зависимостей-rust]]):

- **Уровень 0 (`plangent-platform`, новый):** не имеет локальных Cargo-зависимостей (включая `dev`/`build`/`optional`). Не содержит доменной логики, доменного SQL и входящих транспортов.
- **Уровень 1 (`plangent-git`, `plangent-terminals`, новый `plangent-integrations`):** могут локально зависеть только от `plangent-platform` (или не иметь локальных зависимостей вовсе). Зависимости домен ↔ домен запрещены.
- **Уровень 2 (`plangent-node`, изменён; в будущем `plangent-server`):** собирает платформу и доменные крейты, подключает внешние адаптеры (`JsSecretVault`) и междоменные проверки (`ProjectsUsageChecker`).

Правило принудительно проверяется в `scripts/check-rust.cjs` (`checkLocalDependencies`).

## Устройство `plangent-platform`

```mermaid
flowchart TD
    subgraph PLAT["plangent-platform"]
        DB["db (DbError, DbResult)"]
        SQLITE_MOD["db::sqlite (SqliteDatabase)"]
        SEC["secrets (SecretVault, DevFileVault, InMemoryVault)"]
    end

    SQLITE["rusqlite (bundled SQLite)"]
    CRYPTO["aes-gcm + getrandom"]

    DB --> SQLITE_MOD
    SQLITE_MOD -->|WAL, foreign_keys, busy_timeout, savepoints| SQLITE
    SEC -->|AES-256-GCM, plangent-v1| CRYPTO
```

`plangent-platform` включает только два модуля, необходимых на текущем этапе:

- **`db`:** содержит общие типы ошибок (`DbError`, `DbResult`) и подмодуль конкретного драйвера `db::sqlite` (`SqliteDatabase` на базе `rusqlite` со встроенным `bundled` SQLite). При открытии файла или `:memory:` применяет прагмы `journal_mode = WAL`, `foreign_keys = ON`, `busy_timeout = 5000`. Доступ сериализуется через внутренний `Mutex<Option<Connection>>`, обеспечивая вложенные транзакции на базе SQLite `SAVEPOINT` и явное синхронное закрытие `close()` для немедленного освобождения файлового дескриптора. Выделение `db::sqlite` позволяет в будущем добавить рядом `db::postgres` без поломки существующего API и без ORM.
- **`secrets`:** определяет trait `SecretVault`, типы `VaultKind` и `SecretVaultError`, а также чистые Rust-реализации `DevFileVault` (ключ `.dev-secret-key` в `DATA_DIR`) и `InMemoryVault`. Формат шифротекста `plangent-v1:<kind>\0<iv(12)><tag(16)><ciphertext>` бинарно совместим с существующим `server/infrastructure/secrets/index.ts`. Внешние реализации (например, Electron `SafeStorageVault`) подключаются через trait `SecretVault` на уровне `plangent-node`.

## Устройство `plangent-integrations`

`plangent-integrations` (`#![forbid(unsafe_code)]`) построен по классической слоевой схеме (`lib.rs` + `api.rs` + `models/` + `services/` + `repositories/` + `http/`), где каждый слой имеет однозначную и самоочевидную роль. Базовый каркас (`lib.rs`, `api.rs`, `models/`, `services/`, `repositories/`) служит единым шаблоном для всех последующих БД-доменов (`settings`, `projects`, `tasks`, `library`), а слой `http/` добавляется только в доменах, выполняющих внешние HTTP-запросы.

```mermaid
flowchart TD
    API["api.rs (фасад Integrations)"]

    subgraph SERVICES["services/ (бизнес-логика и правила)"]
        ORG["organizations.rs (организации)"]
        CRED["credentials.rs (учётки, пароли, ревизии)"]
        CONN["connections.rs (подключения, own-учётки)"]
        AUTH["auth.rs (вход, сессии, SingleFlight)"]
        REQ["requests.rs (authenticated_request, check_connection)"]
        VAL["validation.rs + presets.rs (URL, AuthConfig, redact, шаблоны)"]
    end

    subgraph IO["Внешние ресурсы"]
        REPO["repositories/ (trait IntegrationsRepository + sqlite.rs)"]
        HTTP["http/ (transport.rs, cookies.rs, response_rules.rs)"]
    end

    MODELS["models/ (только типы данных и IntegrationError)"]

    API --> SERVICES
    API --> MODELS
    ORG --> REPO
    CRED --> REPO
    CONN --> REPO
    AUTH --> REPO
    AUTH --> HTTP
    REQ --> AUTH
    REQ --> HTTP
    REQ --> REPO
    SERVICES --> MODELS
    REPO --> MODELS
    HTTP --> MODELS
```

Разделение ответственности между слоями и файлами:

| Слой / файл | За что отвечает | О чём **НЕ** знает |
| --- | --- | --- |
| **`lib.rs` и `api.rs`** | Точка входа и публичный фасад `Integrations` (по аналогии с `Git` и `Terminals`). Собирает сервисы с переданными реализациями БД, секретов и HTTP-транспорта, делегирует публичные вызовы. | Не содержит собственной бизнес-логики и SQL. |
| **`models/`** (`types.rs`, `error.rs`) | Только структуры данных, enum'ы (`Organization`, `Credential`, `Connection`, `AuthConfig`, `ResponseRule`, `HttpReply`, `ConnectionCheck`, `IntegrationPreset`) и `IntegrationError`. | О БД, сети, валидации, пресетах и любой бизнес-логике. |
| **`services/organizations.rs`** | CRUD организаций, проверка принадлежности учётки, сброс `inherit`-подключений при смене учётки организации. | О HTTP, сессиях и деталях SQLite. |
| **`services/credentials.rs`** | CRUD учёток, запрет секретов в обычных полях, смена пароля (`set_password` через `SecretVault` с инкрементом `revision`), запрет прямого удаления `own`-учётки. | О HTTP, сессиях и деталях SQLite. |
| **`services/connections.rs`** | CRUD подключений, жизненный цикл `own`-учёток, разрешение `effective_credential`, проверка `ConnectionUsageChecker` (`409 in_use`) при удалении. | О HTTP, сессиях и деталях SQLite. |
| **`services/auth.rs`** | Сборка и проверка актуальности `AuthContext` (`signature`, `revision`), чтение/шифрование/очистка `AuthSession`, дедупликация параллельных логинов (`SingleFlight` по `connection_id`), стратегии входа (`basic`, `form`, `token`, `auto`) и оптимистичный перевод учётки в `needs_update`. | О CRUD организаций/подключений и `check_details`. |
| **`services/requests.rs`** | Два сценария для внешних потребителей: `authenticated_request` (получить сессию у `auth`, отправить запрос через `http`, при протухшей сессии выполнить один релогин, классифицировать 403/5xx, сохранить обновлённые cookies) и `check_connection` (`check_path`, `user_path`, опциональные `check_details`, запись статуса проверки в БД). | О деталях SQL, парсинге cookies и переборе стратегий `auto`. |
| **`services/validation.rs` и `presets.rs`** | Бизнес-правила: нормализация URL (`normalize_base_url`, `relative_path`, `request_url`), валидация `AuthConfig`, маскирование секретов (`redact`) и встроенные пресеты (`atlassian-server-dc`, `gitlab-token`, `github-token`). | О БД и сети. |
| **`repositories/`** (`mod.rs`, `sqlite.rs`) | Работа с БД на нативном SQL без ORM. `mod.rs` задаёт СУБД-независимый trait `IntegrationsRepository` и `ConnectionUsageChecker`; `sqlite.rs` — единственное место с SQL под SQLite и `plangent_platform::db::sqlite` (плюс DDL-фикстура 4 таблиц для автономных тестов). В будущем рядом добавляется `postgres.rs`. | О HTTP, стратегиях входа и бизнес-правилах валидации. |
| **`http/`** (`mod.rs`, `transport.rs`, `cookies.rs`, `response_rules.rs`) | Чистый сетевой слой: `transport.rs` отправляет запросы через `reqwest` (`rustls-tls-native-roots`, `Policy::none()`), проходит вручную до 10 редиректов строго в пределах `base_url` (запрет чужого origin и credentials в URL), обрабатывает таймаут и `CancellationToken`; `cookies.rs` парсит `Set-Cookie` и фильтрует куки (`Domain`, `Path`, `Secure`, `Expires`/`Max-Age`) для `form`-входа; `response_rules.rs` проверяет HTTP-ответ по `ResponseRule` (`matches`). | О БД, организациях, учётках, `SecretVault` и `SingleFlight`. |

**Ключевые гарантии границ:**
- **Независимость от СУБД:** при переезде на PostgreSQL меняются только `plangent-platform::db::postgres` и новый файл `repositories/postgres.rs`; `models/`, `services/`, `http/` и `api.rs` остаются без изменений.
- **Отсутствие взаимоблокировок (lock ordering):** вызовы `SecretVault::encrypt`/`decrypt` и сетевые запросы `http/` всегда выполняются **вне** вызовов `repositories/` и транзакций БД.

## Потребители и граница Node-API

```mermaid
flowchart LR
    ROUTES["api/http/routes/integrations.ts"]
    PROJ["core/projects/ + docs-sources/"]
    HOSTS["core/git/hosts/ + code-hosts/"]
    CORE["core/integrations/ (тонкий фасад)"]
    HTTP_UTIL["infrastructure/http-client/ (тонкие реэкспорты)"]
    ADAPTER["infrastructure/integrations/adapter.ts (новый)"]
    ADDON["infrastructure/native/addon.ts"]
    NAPI["plangent-node::integrations (новый)"]
    RUST["plangent-integrations::api"]

    ROUTES -->|CRUD, check, presets, storage| CORE
    PROJ -->|requireConnection, listConnections, authenticatedRequest| CORE
    PROJ -->|relativePath, requestUrl, IntegrationHttpError| HTTP_UTIL
    HOSTS -->|listConnections, requireConnection, authenticatedRequest| CORE
    HOSTS -->|IntegrationHttpError, HttpReply| HTTP_UTIL
    CORE --> ADAPTER
    HTTP_UTIL --> ADAPTER
    ADAPTER -->|NativeIntegrations| ADDON
    ADDON -->|N-API| NAPI
    NAPI --> RUST
```

- `server/api/http/routes/integrations.ts` и `contracts/integrations.d.ts` не меняются: все 22 маршрута и коды ошибок (`IntegrationError`, `SecretVaultError` → `503 vault_unavailable`, прочие → `500 internal`) сохраняются.
- `server/core/integrations/` становится тонким фасадом над `server/infrastructure/integrations/adapter.ts`.
- `server/infrastructure/http-client/` сохраняет только публичные типы и реэкспорты, необходимые оставшимся Node-потребителям (`IntegrationHttpError`, `HttpReply`, `redact`, `relativePath`, `requestUrl`, `normalizeBaseUrl`, `matches`), делегируя вычисления в адаптер; собственная реализация `fetch`/стратегий/cookies удаляется.
- `server/infrastructure/db/repositories/integrations/` удаляется полностью.
- `server/infrastructure/integrations/adapter.ts` — единственная точка связи Node-сервера с секцией `Integrations` нативного аддона. Адаптер восстанавливает экземпляры `IntegrationError`, `IntegrationHttpError` (с `remote_status` и case-insensitive `Headers`), `SecretVaultError`, преобразует `HttpReply.headers` в `Headers`, привязывает `AbortSignal` к отмене операции и синхронизирует жизненный цикл БД и `SecretVault`.

## Выполнение аутентифицированного HTTP-запроса и отмена

```mermaid
sequenceDiagram
    participant Caller as Потребитель (Route / DocsSource / GitLab)
    participant Adapter as integrations/adapter.ts
    participant Napi as plangent-node::Integrations
    participant Req as services::requests
    participant Auth as services::auth
    participant Http as http::transport
    participant Remote as Внешний HTTP-сервис

    Caller->>Adapter: authenticatedRequest(id, path, options)
    Adapter->>Napi: beginOperation()
    Napi-->>Adapter: opId
    Note over Adapter,Napi: Подписка AbortSignal на cancelOperation(opId)
    Adapter->>Napi: authenticatedRequest(opId, requestJson)
    Napi->>Req: authenticated_request(id, path, options + cancelToken)
    Req->>Auth: acquire_session(id)
    Note over Auth: Расшифровка учётки и сессии через Repository и SecretVault, SingleFlight при логине
    opt Нет кэшированной сессии
        Auth->>Http: send(login_step)
        Http->>Remote: HTTP-запрос логина (basic / form / token / auto)
        Remote-->>Http: Ответ + Set-Cookie
        Http-->>Auth: HttpReply + обновлённые cookies
    end
    Auth-->>Req: (AuthContext, AuthSession)
    Req->>Http: send(ctx, session, path, options)
    Http->>Remote: HTTP-запрос (до 10 same-origin редиректов)
    alt Истёкшая сессия (401 / invalid_session / html_instead_of_json)
        Req->>Auth: refresh_session(ctx, session)
        Auth->>Http: SingleFlight relogin
        Req->>Http: Повторный HTTP-запрос
    end
    alt Отмена по AbortSignal
        Adapter->>Napi: cancelOperation(opId)
        Napi->>Http: cancelToken.cancel()
        Http-->>Req: Err(IntegrationError::Cancelled)
        Req-->>Napi: Err(IntegrationError::Cancelled)
        Napi-->>Adapter: NativeCallResult(error: cancelled)
        Adapter-->>Caller: signal.throwIfAborted() (учётка не инвалидируется)
    else Успех (2xx)
        Req->>Auth: persist_session(ctx, session)
        Req-->>Napi: Ok(HttpReply)
        Napi-->>Adapter: NativeCallResult(json: HttpReply)
        Adapter-->>Caller: HttpReply с объектом Headers
    else Ошибка (401/403/409/422/502)
        Req-->>Napi: Err(IntegrationError)
        Napi-->>Adapter: NativeCallResult(error: NativeError + details)
        Adapter-->>Caller: IntegrationHttpError(code, status, url, remote_status, headers)
    end
    Adapter->>Napi: finishOperation(opId)
```

Гарантии сценария:

- Параллельные запросы к одному `connection_id` делят один логин или релогин через `SingleFlight` внутри `services::auth`; при смене пароля/настроек во время запроса (`!is_current(ctx)`) устаревший запрос завершается `409 configuration_changed` и не может перевести свежую учётку в `needs_update`.
- Для стратегии `auto` явная ошибка пароля (`invalid_password`) прерывает перебор стратегий; для `token` 401 переводит учётку в `needs_update`, а 403 (`forbidden`) и сетевые сбои (`network`) не инвалидируют её.
- `finishOperation(opId)` вызывается в `finally` адаптера при любом исходе, освобождая токен отмены и подписку `AbortSignal`.

## Хранение, секреты и жизненный цикл БД

```mermaid
sequenceDiagram
    participant App as server/index.ts / Тест
    participant Schema as db/schema.ts (better-sqlite3)
    participant Secrets as infrastructure/secrets/
    participant Adapter as integrations/adapter.ts
    participant Napi as plangent-node::Integrations
    participant Sqlite as plangent-platform::db::sqlite

    App->>Secrets: configureSecretVault(vault)
    App->>Schema: getDb()
    Schema->>Schema: open plangent.db (WAL, FK, busy_timeout=5000) + migrate()
    App->>Adapter: Первый вызов интеграций
    Adapter->>Schema: getDb() (гарантия миграций)
    Adapter->>Napi: open(dbPath)
    Napi->>Sqlite: SqliteDatabase::open(dbPath) (WAL, FK, busy_timeout=5000)
    Adapter->>Napi: configureVault(nativeConfig или JS callbacks)
    Note over Adapter,Schema: Регистрация close-хука в schema.ts
    App->>Schema: closeDb()
    Schema->>Adapter: onDbClose()
    Adapter->>Napi: close()
    Napi->>Sqlite: SqliteDatabase::close() (освобождение дескриптора)
    Schema->>Schema: better-sqlite3.close()
```

- **Владение миграциями:** в переходный период миграции запускает только Node (`server/infrastructure/db/schema.ts`). Адаптер перед открытием нативной БД всегда вызывает `getDb()`, гарантируя существование файла и всех таблиц.
- **Синхронизация закрытия (критично для Windows):** `schema.ts` поддерживает регистрацию обработчиков `onDbClose`. При вызове `closeDb()` (включая `server/tests/support/environment.cjs`) сначала синхронно закрывается `SqliteDatabase` в Rust, затем `better-sqlite3`, после чего каталог `DATA_DIR` свободно удаляется.
- **Синхронизация `SecretVault` без deadlock:** адаптер сверяет активный экземпляр `getSecretVault()` при обращении и настраивает vault в `plangent-node`:
  - `DevFileVault` и `InMemoryVault` исполняются нативно в `plangent-platform::secrets` (для `InMemoryVault` передаётся его 32-байтовый ключ, обеспечивая бинарную совместимость с JS-инстансом).
  - `SafeStorageVault` (Electron) или произвольный внешний JS-vault подключается в двух режимах: синхронные N-API вызовы (`setPassword`, `storageStatus`) используют синхронный JS-коллбэк на текущем `Env` без ожидания event loop; асинхронные вызовы (`authenticatedRequest`, `checkConnection`) работают в Tokio-пуле и вызывают JS-коллбэки через `ThreadsafeFunction` + `oneshot`-канал, пока главный поток Node.js свободен.

## Контракты

### `plangent-platform` (Rust)

```rust
// plangent-platform::db

#[derive(Debug, thiserror::Error)]
pub enum DbError {
    /// Не удалось открыть подключение к БД или применить базовые настройки.
    Open { target: String, message: String },
    /// Ошибка выполнения запроса или транзакции.
    Query { message: String },
    /// Соединение уже закрыто вызовом `close()`.
    Closed,
}

pub type DbResult<T> = Result<T, DbError>;

// plangent-platform::db::sqlite

/// Потокобезопасная обёртка над соединением SQLite (WAL, foreign_keys, busy_timeout).
#[derive(Clone)]
pub struct SqliteDatabase { /* Arc<Mutex<Option<Connection>>> */ }

impl SqliteDatabase {
    /// Открывает файл SQLite и настраивает `WAL`, `foreign_keys = ON`, `busy_timeout = 5000`.
    pub fn open(path: impl AsRef<std::path::Path>) -> DbResult<Self>;

    /// Открывает изолированную in-memory БД для автономных тестов.
    pub fn open_in_memory() -> DbResult<Self>;

    /// Выполняет синхронную операцию на соединении под внутренней блокировкой.
    pub fn with_connection<T>(
        &self,
        work: impl FnOnce(&rusqlite::Connection) -> DbResult<T>,
    ) -> DbResult<T>;

    /// Выполняет атомарную работу в транзакции; вложенные вызовы используют SAVEPOINT.
    pub fn in_transaction<T>(
        &self,
        work: impl FnOnce(&rusqlite::Connection) -> DbResult<T>,
    ) -> DbResult<T>;

    /// Синхронно закрывает соединение и освобождает файловый дескриптор ОС.
    pub fn close(&self);
}
```

```rust
// plangent-platform::secrets

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum VaultKind {
    #[serde(rename = "safe-storage")]
    SafeStorage,
    #[serde(rename = "dev-file")]
    DevFile,
    #[serde(rename = "in-memory")]
    InMemory,
}

#[derive(Debug, thiserror::Error)]
#[error("Secret vault unavailable or ciphertext cannot be decrypted")]
pub struct SecretVaultError;

pub type SecretResult<T> = Result<T, SecretVaultError>;

/// Контракт шифрования секретов (пароли, токены, cookies сессий).
/// Вызовы никогда не должны удерживать блокировки БД.
pub trait SecretVault: Send + Sync {
    fn kind(&self) -> VaultKind;
    fn is_available(&self) -> bool;
    fn encrypt(&self, plain: &str) -> SecretResult<Vec<u8>>;
    fn decrypt(&self, blob: &[u8]) -> SecretResult<String>;
}

/// Локальное dev-хранилище AES-256-GCM с файлом `.dev-secret-key` в `data_dir`.
/// Формат: `plangent-v1:dev-file\0<iv(12)><tag(16)><ciphertext>`.
pub struct DevFileVault { /* data_dir: PathBuf */ }
impl DevFileVault {
    pub fn new(data_dir: impl Into<std::path::PathBuf>) -> Self;
}

/// In-memory хранилище AES-256-GCM для тестов.
/// Формат: `plangent-v1:in-memory\0<iv(12)><tag(16)><ciphertext>`.
pub struct InMemoryVault { /* key: [u8; 32] */ }
impl InMemoryVault {
    pub fn new() -> Self;
    /// Создаёт хранилище с заданным 32-байтовым ключом (для паритета с JS-тестами).
    pub fn from_key(key: [u8; 32]) -> Self;
}
```

### `plangent-integrations`: модели, репозитории и сетевой транспорт (Rust)

```rust
// plangent-integrations::models

pub type IntegrationsResult<T> = Result<T, IntegrationError>;

#[derive(Debug, thiserror::Error)]
pub enum IntegrationError {
    /// Ошибка валидации входных данных (HTTP 400, code = "validation").
    Validation { message: String },
    /// Сущность не найдена (HTTP 404, code = "not_found").
    NotFound { message: String },
    /// Подключение или own-учётка используются (HTTP 409, code = "in_use").
    InUse { message: String },
    /// Учётка требует обновления пароля/токена (HTTP 409, code = "needs_update").
    NeedsUpdate { message: String },
    /// Настройки или ревизия изменились во время запроса (HTTP 409, code = "configuration_changed").
    ConfigurationChanged { message: String },
    /// Неверные учётные данные или токен (HTTP 401, code = "invalid_credentials").
    InvalidCredentials { message: String },
    /// Нет прав доступа (HTTP 403, code = "forbidden").
    Forbidden { message: String },
    /// Неподдерживаемый способ входа или недопустимый редирект (HTTP 422, code = "unsupported_auth").
    UnsupportedAuth { message: String },
    /// Сетевая ошибка или таймаут (HTTP 502, code = "network").
    Network { message: String },
    /// Ошибка удалённого сервиса (HTTP 502, code = "remote_error").
    RemoteError { message: String },
    /// HTTP-ошибка с контекстом ответа (URL, статус, заголовки удалённого сервиса).
    Http {
        source: Box<IntegrationError>,
        url: String,
        remote_status: Option<u16>,
        headers: Option<Vec<(String, String)>>,
    },
    /// Запрос отменён через CancellationToken; не инвалидирует учётку.
    Cancelled,
    /// Хранилище секретов недоступно (HTTP 503, code = "vault_unavailable").
    VaultUnavailable,
    /// Внутренняя ошибка БД или среды (HTTP 500, code = "internal").
    Internal { message: String },
}

/// Кооперативный токен отмены HTTP-запроса.
#[derive(Clone, Default)]
pub struct CancellationToken { /* Arc<AtomicBool> + tokio::sync::Notify */ }
impl CancellationToken {
    pub fn new() -> Self;
    pub fn cancel(&self);
    pub fn is_cancelled(&self) -> bool;
}

pub struct RequestOptions {
    pub method: Option<String>,
    pub headers: std::collections::BTreeMap<String, String>,
    pub body: Option<String>,
    pub cancel: Option<CancellationToken>,
}

pub struct HttpReply {
    pub status: u16,
    /// Список пар (имя, значение) для точного восстановления `Headers` на границе Node.
    pub headers: Vec<(String, String)>,
    pub body: String,
    pub url: String,
    pub redirects: Vec<String>,
}

pub struct SecretStorageStatus {
    pub kind: plangent_platform::secrets::VaultKind,
    pub available: bool,
    pub insecure_dev_storage: bool,
}
```

```rust
// plangent-integrations::repositories

/// Внутренняя запись учётки (с `secret_blob`), не покидает границу домена.
pub struct CredentialRecord {
    pub credential: IntegrationCredential,
    pub secret_blob: Option<Vec<u8>>,
}

/// Внутренняя запись зашифрованной сессии.
pub struct SessionRecord {
    pub connection_id: String,
    pub credential_id: String,
    pub credential_revision: i64,
    pub secret_blob: Vec<u8>,
    pub expires_at: Option<String>,
}

/// СУБД-независимый контракт хранилища интеграций.
/// Реализуется в `repositories::sqlite` (сейчас) и в будущем в `repositories::postgres`.
pub trait IntegrationsRepository: Send + Sync {
    // Организации
    fn list_organizations(&self) -> IntegrationsResult<Vec<IntegrationOrganization>>;
    fn get_organization(&self, id: &str) -> IntegrationsResult<Option<IntegrationOrganization>>;
    /// Атомарно сохраняет организацию и при смене `credential_id` сбрасывает зависимые `inherit`-подключения.
    fn save_organization(
        &self,
        id: &str,
        name: &str,
        credential_id: Option<&str>,
        invalidate_inherited: bool,
    ) -> IntegrationsResult<IntegrationOrganization>;
    /// Атомарно инвалидирует зависимые подключения/учётки и удаляет организацию.
    fn delete_organization(&self, id: &str) -> IntegrationsResult<()>;

    // Учётки
    /// Возвращает все учётки, кроме `own`-учёток конкретных подключений.
    fn list_public_credentials(&self) -> IntegrationsResult<Vec<IntegrationCredential>>;
    fn get_credential_record(&self, id: &str) -> IntegrationsResult<Option<CredentialRecord>>;
    /// Атомарно сохраняет учётку; при смене `username` увеличивает `revision`, ставит `needs_update` и чистит сессии.
    fn save_credential(
        &self,
        id: &str,
        organization_id: Option<&str>,
        name: &str,
        username: &str,
        username_changed: bool,
    ) -> IntegrationsResult<IntegrationCredential>;
    /// Атомарно обновляет `secret_blob`, переводит в `ready`, увеличивает `revision` и инвалидирует зависимые сессии/статусы.
    fn set_credential_secret(
        &self,
        id: &str,
        secret_blob: &[u8],
    ) -> IntegrationsResult<IntegrationCredential>;
    /// Оптимистично переводит учётку и зависимые подключения в `needs_update`, только если `revision` совпадает.
    fn mark_credential_needs_update_if_revision_matches(
        &self,
        id: &str,
        revision: i64,
    ) -> IntegrationsResult<bool>;
    fn delete_credential(&self, id: &str) -> IntegrationsResult<()>;

    // Подключения
    fn list_connections(&self) -> IntegrationsResult<Vec<IntegrationConnection>>;
    fn get_connection(&self, id: &str) -> IntegrationsResult<Option<IntegrationConnection>>;
    /// Атомарно сохраняет подключение (включая создание/обновление `own`-учётки, сброс статуса/сессии и удаление прежней `own`-учётки).
    fn save_connection(&self, write: SaveConnectionWrite) -> IntegrationsResult<IntegrationConnection>;
    /// Атомарно удаляет подключение и, если оно в режиме `own`, его собственную учётку.
    fn delete_connection(
        &self,
        id: &str,
        own_credential_id: Option<&str>,
    ) -> IntegrationsResult<()>;
    fn record_connection_check(
        &self,
        id: &str,
        status: ConnectionCheckStatus,
        message: &str,
    ) -> IntegrationsResult<()>;

    // Сессии
    fn load_session(&self, connection_id: &str) -> IntegrationsResult<Option<SessionRecord>>;
    fn save_session(
        &self,
        connection_id: &str,
        credential_id: &str,
        credential_revision: i64,
        secret_blob: &[u8],
    ) -> IntegrationsResult<()>;
    fn delete_session(&self, connection_id: &str) -> IntegrationsResult<()>;
    fn clear_session_if_credential_matches(
        &self,
        connection_id: &str,
        credential_id: &str,
        credential_revision: i64,
    ) -> IntegrationsResult<()>;
}

/// Проверка использования подключения внешними доменами (например, `projects`).
pub trait ConnectionUsageChecker: Send + Sync {
    fn is_connection_in_use(&self, connection_id: &str) -> IntegrationsResult<bool>;
}
```

```rust
// plangent-integrations::http

/// Низкоуровневый транспорт одного HTTP-запроса без автоматических редиректов.
pub struct RawHttpRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
    pub timeout: std::time::Duration,
}

pub struct RawHttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

pub trait HttpTransport: Send + Sync {
    fn send<'a>(
        &'a self,
        request: RawHttpRequest,
        cancel: Option<&'a CancellationToken>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = IntegrationsResult<RawHttpResponse>> + Send + 'a>>;
}
```

### `plangent-integrations`: публичный фасад `api` (Rust)

```rust
// plangent-integrations::api

/// Фасад домена интеграций: собирает `services`, `repositories` и `http`.
pub struct Integrations { /* services */ }

impl Integrations {
    /// Обобщённый конструктор для любой СУБД и любого HTTP-транспорта (включая PostgreSQL и mock-тесты).
    pub fn new(
        repo: std::sync::Arc<dyn crate::repositories::IntegrationsRepository>,
        vault: std::sync::Arc<dyn plangent_platform::secrets::SecretVault>,
        usage_checker: std::sync::Arc<dyn crate::repositories::ConnectionUsageChecker>,
        transport: std::sync::Arc<dyn crate::http::HttpTransport>,
    ) -> Self;

    /// Удобная фабрика для стандартного рантайма на SQLite + `ReqwestTransport`.
    pub fn with_sqlite(
        db: plangent_platform::db::sqlite::SqliteDatabase,
        vault: std::sync::Arc<dyn plangent_platform::secrets::SecretVault>,
        usage_checker: std::sync::Arc<dyn crate::repositories::ConnectionUsageChecker>,
    ) -> IntegrationsResult<Self>;

    /// Применяет минимальную DDL-схему 4 таблиц `integration_*` (для автономных тестов на SQLite `:memory:`).
    pub fn init_sqlite_schema(
        db: &plangent_platform::db::sqlite::SqliteDatabase,
    ) -> IntegrationsResult<()>;

    pub fn storage_status(&self) -> SecretStorageStatus;
    pub fn storage_status_with(
        &self,
        vault: &dyn plangent_platform::secrets::SecretVault,
    ) -> SecretStorageStatus;

    // Организации (`services::organizations`)
    pub fn list_organizations(&self) -> IntegrationsResult<Vec<IntegrationOrganization>>;
    pub fn get_organization(&self, id: &str) -> IntegrationsResult<Option<IntegrationOrganization>>;
    pub fn save_organization(
        &self,
        input: serde_json::Value,
        id: Option<&str>,
    ) -> IntegrationsResult<IntegrationOrganization>;
    pub fn delete_organization(&self, id: &str) -> IntegrationsResult<()>;

    // Учётки (`services::credentials`)
    pub fn list_credentials(&self) -> IntegrationsResult<Vec<IntegrationCredential>>;
    pub fn get_credential(&self, id: &str) -> IntegrationsResult<Option<IntegrationCredential>>;
    pub fn save_credential(
        &self,
        input: serde_json::Value,
        id: Option<&str>,
    ) -> IntegrationsResult<IntegrationCredential>;
    pub fn set_password(&self, id: &str, password: &str) -> IntegrationsResult<IntegrationCredential>;
    /// Вариант для синхронного вызова из N-API с локальным `SecretVault` на потоке JS.
    pub fn set_password_with(
        &self,
        id: &str,
        password: &str,
        vault: &dyn plangent_platform::secrets::SecretVault,
    ) -> IntegrationsResult<IntegrationCredential>;
    pub fn delete_credential(&self, id: &str) -> IntegrationsResult<()>;

    // Подключения (`services::connections`)
    pub fn list_connections(&self) -> IntegrationsResult<Vec<IntegrationConnection>>;
    pub fn get_connection(&self, id: &str) -> IntegrationsResult<Option<IntegrationConnection>>;
    pub fn require_connection(&self, id: &str) -> IntegrationsResult<IntegrationConnection>;
    pub fn effective_credential(
        &self,
        connection: &IntegrationConnection,
    ) -> IntegrationsResult<Option<IntegrationCredential>>;
    pub fn save_connection(
        &self,
        input: serde_json::Value,
        id: Option<&str>,
    ) -> IntegrationsResult<IntegrationConnection>;
    pub fn delete_connection(&self, id: &str) -> IntegrationsResult<()>;

    // Запросы и проверка (`services::requests`)
    pub async fn authenticated_request(
        &self,
        connection_id: &str,
        path: &str,
        options: RequestOptions,
    ) -> IntegrationsResult<HttpReply>;
    pub async fn check_connection(&self, connection_id: &str) -> IntegrationsResult<ConnectionCheck>;

    // Правила, пресеты и утилиты (`services::validation`, `services::presets`, `http::response_rules`)
    pub fn list_presets() -> Vec<IntegrationPreset>;
    pub fn normalize_base_url(value: &serde_json::Value) -> IntegrationsResult<NormalizedBaseUrl>;
    pub fn relative_path(value: &serde_json::Value) -> IntegrationsResult<String>;
    pub fn request_url(base: &str, path: &str) -> IntegrationsResult<String>;
    pub fn validate_auth_config(
        strategy: AuthStrategy,
        value: &serde_json::Value,
    ) -> IntegrationsResult<AuthConfig>;
    pub fn matches(reply: &HttpReply, rule: Option<&ResponseRule>) -> IntegrationsResult<bool>;
    pub fn redact(value: &serde_json::Value, secret_headers: &[String]) -> serde_json::Value;
}
```

### `plangent-node` и TypeScript-адаптер

В `server/infrastructure/native/addon.ts` добавляется конструктор `Integrations: NativeIntegrationsConstructor`:

```ts
export interface NativeExternalVaultCallbacks {
  kind: 'safe-storage' | 'dev-file' | 'in-memory';
  isAvailable(): boolean;
  encrypt(plain: string): Buffer;
  decrypt(blob: Buffer): string;
}

export type NativeVaultConfig =
  | { kind: 'dev-file'; dataDir: string }
  | { kind: 'in-memory'; key?: Buffer }
  | { kind: 'external'; callbacks: NativeExternalVaultCallbacks };

export interface NativeIntegrations {
  open(dbPath: string): NativeCallResult;
  close(): void;
  configureVault(config: NativeVaultConfig): NativeCallResult;
  storageStatus(syncCallbacks?: NativeExternalVaultCallbacks): NativeCallResult;

  // Организации, учётки, подключения (синхронные, JSON-пейлоад, NativeCallResult)
  listOrganizations(): NativeCallResult;
  getOrganization(id: string): NativeCallResult;
  saveOrganization(inputJson: string, id?: string | null): NativeCallResult;
  deleteOrganization(id: string): NativeCallResult;

  listCredentials(): NativeCallResult;
  getCredential(id: string): NativeCallResult;
  saveCredential(inputJson: string, id?: string | null): NativeCallResult;
  setPassword(
    id: string,
    password: string,
    syncCallbacks?: NativeExternalVaultCallbacks,
  ): NativeCallResult;
  deleteCredential(id: string): NativeCallResult;

  listConnections(): NativeCallResult;
  getConnection(id: string): NativeCallResult;
  requireConnection(id: string): NativeCallResult;
  effectiveCredential(connectionJson: string): NativeCallResult;
  saveConnection(inputJson: string, id?: string | null): NativeCallResult;
  deleteConnection(id: string): NativeCallResult;

  // Асинхронные HTTP-операции и отмена
  beginOperation(): string;
  cancelOperation(operationId: string): void;
  finishOperation(operationId: string): void;
  authenticatedRequest(
    operationId: string,
    connectionId: string,
    path: string,
    optionsJson?: string | null,
  ): Promise<NativeCallResult>;
  checkConnection(operationId: string, connectionId: string): Promise<NativeCallResult>;

  // Пресеты и утилиты
  listPresets(): NativeCallResult;
  normalizeBaseUrl(valueJson: string): NativeCallResult;
  relativePath(valueJson: string): NativeCallResult;
  requestUrl(base: string, path: string): NativeCallResult;
  validateAuthConfig(strategy: string, valueJson: string): NativeCallResult;
  matches(replyJson: string, ruleJson?: string | null): NativeCallResult;
  redact(valueJson: string, secretHeadersJson: string): NativeCallResult;
}
```

Кодирование ошибок в `NativeError` (`plangent-node/src/bridge/mod.rs`):
- `IntegrationError::VaultUnavailable` → `code: "vault_unavailable"`, `status: 503` (адаптер восстанавливает `SecretVaultError`).
- `IntegrationError::Cancelled` → `code: "cancelled"`, `status: 499` (адаптер проверяет `signal.throwIfAborted()`).
- `IntegrationError::Http { source, url, remote_status, headers }` → `code` и `status` из `source`, `details` содержит JSON `{ "http": true, "url", "remote_status", "headers" }` (адаптер восстанавливает `IntegrationHttpError` с `new Headers(headers)`).
- Остальные варианты `IntegrationError` → соответствующие `code` и HTTP `status` (адаптер восстанавливает `IntegrationError`).

### Неизменяемые внешние контракты

- HTTP API `server/api/http/routes/integrations.ts` и схемы `contracts/integrations.d.ts` (22 маршрута под `/api/integrations/*`) остаются без изменений.
- Публичные сигнатуры `server/core/integrations/index.ts`, `http-client.ts`, `presets.ts`, `strategies.ts` и вспомогательные экспорты `server/infrastructure/http-client/` (`IntegrationHttpError`, `HttpReply`, `redact`, `relativePath`, `requestUrl`, `normalizeBaseUrl`, `matches`) сохраняются для всех оставшихся TS-потребителей.

## Файловая структура

```text
scripts/
├── check-rust.cjs                                  (изменён)
└── build-native.cjs                                (изменён)

docs/server/
├── ARCHITECTURE.md                                 (изменён)
└── integrations.md                                 (изменён)

server/
├── Cargo.toml                                      (изменён)
├── plangent-platform/                              (новый)
│   ├── Cargo.toml                                  (новый)
│   └── src/
│       ├── lib.rs                                  (новый)
│       ├── db/
│       │   ├── mod.rs                              (новый)
│       │   └── sqlite.rs                           (новый)
│       └── secrets/
│           └── mod.rs                              (новый)
├── plangent-integrations/                          (новый)
│   ├── Cargo.toml                                  (новый)
│   └── src/
│       ├── lib.rs                                  (новый)
│       ├── api.rs                                  (новый)
│       ├── models/
│       │   ├── mod.rs                              (новый)
│       │   ├── types.rs                            (новый)
│       │   └── error.rs                            (новый)
│       ├── services/
│       │   ├── mod.rs                              (новый)
│       │   ├── organizations.rs                    (новый)
│       │   ├── credentials.rs                      (новый)
│       │   ├── connections.rs                      (новый)
│       │   ├── auth.rs                             (новый)
│       │   ├── requests.rs                         (новый)
│       │   ├── validation.rs                       (новый)
│       │   └── presets.rs                          (новый)
│       ├── repositories/
│       │   ├── mod.rs                              (новый)
│       │   └── sqlite.rs                           (новый)
│       └── http/
│           ├── mod.rs                              (новый)
│           ├── transport.rs                        (новый)
│           ├── cookies.rs                          (новый)
│           └── response_rules.rs                   (новый)
├── plangent-node/
│   ├── Cargo.toml                                  (изменён)
│   └── src/
│       ├── lib.rs                                  (изменён)
│       ├── bridge/
│       │   └── mod.rs                              (изменён)
│       └── integrations/
│           ├── mod.rs                              (новый)
│           └── vault.rs                            (новый)
├── infrastructure/
│   ├── native/
│   │   └── addon.ts                                (изменён)
│   ├── db/
│   │   ├── schema.ts                               (изменён)
│   │   └── repositories/
│   │       └── integrations/                       (удалён)
│   ├── secrets/
│   │   └── index.ts                                (изменён)
│   ├── integrations/                               (новый)
│   │   └── adapter.ts                              (новый)
│   └── http-client/
│       ├── config.ts                               (изменён)
│       ├── strategies.ts                           (изменён)
│       └── integration-client.ts                   (изменён)
└── core/
    └── integrations/
        ├── index.ts                                (изменён)
        ├── http-client.ts                          (изменён)
        ├── presets.ts                              (изменён)
        ├── strategies.ts                           (изменён)
        └── sessions.ts                             (удалён)
```

## Архитектурные решения

### **D1** Трёхуровневая модель зависимостей Rust workspace и минимальный состав `plangent-platform`
1. **Выбрано:** выделение нижнего крейта `plangent-platform` (0 локальных зависимостей) только с модулями `db` (`db::sqlite`) и `secrets`; доменные крейты (Уровень 1) могут локально зависеть только от `plangent-platform`, а `plangent-node` (Уровень 2) собирает платформу и домены.
2. **Почему подходит:** исключает дублирование SQLite- и crypto-инфраструктуры в каждом переносимом БД-домене, сохраняет запрет связей домен ↔ домен и не тянет преждевременные подсистемы (`events`, `axum`).
3. **Последствия:** `scripts/check-rust.cjs` обновляется под трёхуровневую проверку; `plangent-git` и `plangent-terminals` не меняют свои зависимости.
4. **Отклонённая альтернатива:** держать SQLite и секреты внутри `plangent-integrations` или добавлять в `plangent-platform` сразу шину событий и HTTP-сервер — первое приведёт к дублированию уже в следующем домене, второе создаст риск циклов зависимостей и неиспользуемого кода.

### **D2** Node остаётся единственным владельцем миграций SQLite в переходный период
1. **Выбрано:** миграции `plangent.db` по-прежнему выполняет `server/infrastructure/db/schema.ts` при `getDb()`; `plangent-platform::db::sqlite` открывает уже мигрированную БД, а `plangent-integrations::Integrations::init_sqlite_schema` предоставляет минимальный DDL 4 таблиц `integration_*` для автономных `cargo test` в `:memory:`.
2. **Почему подходит:** существующие миграции затрагивают ~20 таблиц всех доменов и legacy-данные; перенос runner'а сейчас не даёт ценности другим доменам и увеличивает риск регрессий.
3. **Последствия:** адаптер интеграций обязан вызывать `getDb()` до открытия `SqliteDatabase`; при финальном удалении Node-сервера runner миграций перенесётся в `plangent-platform` или `plangent-server`.
4. **Отклонённая альтернатива:** перенести все миграции в `plangent-platform` в этой задаче — чрезмерное расширение объёма задачи.

### **D3** Синхронизация жизненного цикла БД и защита от `SQLITE_BUSY` / блокировки файлов на Windows
1. **Выбрано:** обе стороны (`better-sqlite3` в `schema.ts` и `rusqlite` в `plangent-platform::db::sqlite`) выставляют `WAL`, `foreign_keys = ON` и `busy_timeout = 5000`; `schema.ts` регистрирует хуки `onDbClose`, через которые `closeDb()` синхронно закрывает `SqliteDatabase` в Rust до закрытия `better-sqlite3`. В тестах (включая `integrations.test.ts`) закрытие выполняется через `closeDb()`.
2. **Почему подходит:** в переходный период оба рантайма читают и пишут один файл `plangent.db`; на Windows незакрытый файловый дескриптор в Rust блокирует `fs.rmSync(root)` в тестовых фикстурах.
3. **Последствия:** адаптер лениво переоткрывает нативную БД при следующем обращении после `closeDb()`.
4. **Отклонённая альтернатива:** закрывать соединение только при выходе процесса (`Drop`) — несовместимо с тестами, удаляющими временный `DATA_DIR` внутри одного процесса Node.

### **D4** Двухрежимный мост `SecretVault` через N-API без риска deadlock
1. **Выбрано:** `DevFileVault` и `InMemoryVault` реализуются нативно в `plangent-platform::secrets` с бинарной совместимостью формата `plangent-v1:...` (для `InMemoryVault` поддерживается передача 32-байтового ключа из JS). Внешний `SafeStorageVault` (Electron) пробрасывается в `plangent-node` в двух режимах: синхронные N-API методы (`setPassword`, `storageStatus`) используют синхронный JS-коллбэк на текущем `Env` через `set_password_with`/`storage_status_with`, а асинхронные (`authenticatedRequest`, `checkConnection`) работают в Tokio и вызывают JS-коллбэк через `ThreadsafeFunction` + `oneshot`. Все вызовы `SecretVault` выполняются вне блокировок БД.
2. **Почему подходит:** `setPassword` в TS-фасаде и тестах вызывается синхронно; попытка вызвать `ThreadsafeFunction` с блокирующим ожиданием из синхронного N-API метода привела бы к гарантированному deadlock на главном потоке Node.js.
3. **Последствия:** `SafeStorageVault` работает без изменения API Electron и без перевода `setPassword` на `async`; после отказа от N-API в `plangent-server` остаётся чистый trait `SecretVault`.
4. **Отклонённая альтернатива:** пробрасывать все vault-операции через `ThreadsafeFunction` или оставить шифрование в TS — первое ведёт к deadlock в синхронных вызовах, второе разрывает целостность домена `plangent-integrations`.

### **D5** Кросс-доменная проверка `projects.connection_id` на уровне композиции
1. **Выбрано:** `plangent-integrations` принимает trait `ConnectionUsageChecker` (по умолчанию `NoopUsageChecker` для автономных тестов); конкретная реализация `ProjectsUsageChecker` живёт на уровне композиции (`plangent-node`) и выполняет read-only проверку `SELECT 1 FROM projects WHERE connection_id = ?1 LIMIT 1` через общее соединение `SqliteDatabase`.
2. **Почему подходит:** `plangent-integrations` не знает о таблице чужого домена `projects` и остаётся полностью автономным, а `delete_connection` сохраняет проверку `409 in_use` без обратных JS-коллбэков.
3. **Последствия:** при последующем переносе `projects` в Rust реализация `ConnectionUsageChecker` в `plangent-server` переключится на домен `plangent-projects` без изменений в `plangent-integrations`.
4. **Отклонённая альтернатива:** оставить SQL-запрос к `projects` внутри `plangent-integrations` — нарушает границы доменов.

### **D6** HTTP-клиент на `reqwest` + `rustls-tls-native-roots` без OpenSSL и с ручными редиректами
1. **Выбрано:** `http::transport` использует `reqwest` с `default-features = false`, `rustls-tls-native-roots`, `redirect::Policy::none()`, ручной цикл до 10 same-origin редиректов и собственный парсер/фильтр cookies (`http::cookies`).
2. **Почему подходит:** поддерживает корпоративные корневые CA из системного хранилища ОС (Windows/macOS/Linux) за VPN, не требует OpenSSL (не ломает сборку Windows/macOS) и точно воспроизводит правила безопасности редиректов и cookie-изоляции.
3. **Последствия:** новые Cargo-зависимости (`rusqlite`, `reqwest`, `rustls-native-certs`, `aes-gcm`) проверяются через `npm run check:rust:deps` (`server/deny.toml`).
4. **Отклонённая альтернатива:** `native-tls` (тянет OpenSSL на Linux) или встроенный `reqwest::cookie::Jar` (не даёт нужного контроля сериализации в `integration_sessions` и строгой фильтрации `Domain`).

### **D7** Отмена запросов через реестр операций `plangent-node` и `SingleFlight` для логинов
1. **Выбрано:** `plangent-integrations` принимает `CancellationToken` в `RequestOptions`; `plangent-node` управляет активными токенами через реестр операций (`beginOperation` / `cancelOperation` / `finishOperation`) по образцу `OperationRegistry` из `plangent-git`. Дедупликация одновременных логинов выполняется внутри `services::auth` через `SingleFlight` по `connection_id`, не привязывая общий логин к отмене одного из ожидающих запросов.
2. **Почему подходит:** переиспользует уже принятый в проекте паттерн отмены `AbortSignal` через N-API и сохраняет инвариант «отмена не инвалидирует учётку».
3. **Последствия:** адаптер обязан вызывать `finishOperation` в `finally` и пробрасывать `signal.throwIfAborted()` при получении `cancelled`.
4. **Отклонённая альтернатива:** игнорировать `AbortSignal` в Rust и обрывать только Promise в JS — оставит висящие сетевые запросы и риск ложной инвалидации учётки.

### **D8** Сохранение TS-контрактов через тонкий фасад и единый адаптер
1. **Выбрано:** все вызовы из Node-сервера идут через `server/infrastructure/integrations/adapter.ts`; `server/core/integrations/` и оставшиеся утилиты `server/infrastructure/http-client/` становятся тонкими обёртками, восстанавливающими `IntegrationError`, `IntegrationHttpError` (с `Headers`) и `HttpReply`. В `scripts/build-native.cjs` сообщения обобщаются с «нативный Git-модуль» на «нативный модуль Plangent».
2. **Почему подходит:** маршруты, `docs-sources`, `gitlab`, `github` и существующие тесты продолжают работать без правок своих контрактов.
3. **Последствия:** вся бизнес-логика и SQL существуют в одном экземпляре (в Rust), а слой TS-обёрток полностью исчезнет при переходе на standalone `plangent-server`.
4. **Отклонённая альтернатива:** дублировать утилиты (`redact`, `matches`, `normalizeBaseUrl`) на TS ради экономии N-API вызовов — создаёт расхождение поведения между Node-потребителями и Rust-ядром.

### **D9** Изоляция домена от конкретной СУБД через `repositories/` без ORM
1. **Выбрано:** в `repositories/mod.rs` вводится СУБД-независимый trait `IntegrationsRepository` с доменными атомарными операциями; весь нативный SQL и зависимость от `plangent_platform::db::sqlite::SqliteDatabase` полностью сосредоточены в `repositories/sqlite.rs`. В `plangent-platform::db` конкретный драйвер размещён в подмодуле `db::sqlite`.
2. **Почему подходит:** позволяет в будущем перевести сервер на PostgreSQL (или другую СУБД), добавив `plangent-platform::db::postgres` и `repositories/postgres.rs` без изменений в `models/`, `services/`, `http/` и `api.rs`, сохраняя полный контроль над нативным SQL без ORM.
3. **Последствия:** в будущем при добавлении асинхронного драйвера (например, PostgreSQL) методы `IntegrationsRepository` могут быть переведены на `async` на границе репозитория; бизнес-правила и инварианты останутся неизменными.
4. **Отклонённая альтернатива:** передавать `SqliteDatabase` и `&rusqlite::Connection` напрямую в `services/` (жёстко привязывает домен к SQLite) либо подключать ORM вроде SeaORM в `plangent-platform` (лишняя сложность и потеря контроля над SQLite-прагмами и транзакциями).

### **D10** Стандартная слоевая структура БД-доменов Rust (`lib.rs`, `api.rs`, `models/`, `services/`, `repositories/`)
1. **Выбрано:** структурировать `plangent-integrations` (и последующие БД-домены) по явной слоевой схеме: `lib.rs` (реэкспорты), `api.rs` (фасад домена), `models/` (только типы данных и ошибки, без бизнес-логики), `services/` (бизнес-логика и правила: `organizations`, `credentials`, `connections`, `auth`, `requests`, `validation`, `presets`), `repositories/` (доступ к БД: trait + `sqlite.rs`) и опциональный `http/` (чистый сетевой слой: `transport.rs`, `cookies.rs`, `response_rules.rs`).
2. **Почему подходит:** структура читается с первого взгляда без абстрактных терминов, исключает дублирование имён и даёт предсказуемую повторяемость при переносе следующих доменов (`settings`, `projects`, `tasks`, `library`).
3. **Последствия:** правило раскладки фиксируется в `docs/server/ARCHITECTURE.md` как шаблон для новых БД-крейтов в `server/`.
4. **Отклонённая альтернатива:** использовать терминологию `ports`/`adapters`/`registry` или копировать старое деление TypeScript-файлов — хуже читается на верхнем уровне и смешивает модели с правилами валидации.
