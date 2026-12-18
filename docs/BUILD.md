# Сборка и релиз

Сервер и общий исполняемый реестр `common/` компилируются с сохранением
структуры каталогов: точка входа — `server/dist/server/index.js`, реестр —
`server/dist/common/library-registry.js`. `npm start`, Docker и Electron используют
эту точку входа. MCP-прокси копируется в `server/dist/server/api/mcp/`.

Инструкция для разработчиков: как запустить проект локально, собрать
десктопное приложение и выпустить релиз.

## Требования

- Node.js 22+ (его требует ACP-адаптер Claude). Модуль `better-sqlite3`
  должен соответствовать ABI того процесса, в котором работает сервер.
- Rust и Cargo через rustup. Версия и компоненты заданы в `rust-toolchain.toml`.
  Команда `npm run build:native` собирает `server/plangent-node` в Node-API
  addon `server/native/plangent-node.node` и входит в `dev`, `build`, `test`
  и Electron-сборку. Проверки Rust запускаются через `npm run check:rust`.
  `server/target/` и `server/native/` не коммитятся.
- На macOS для сборки нативных модулей нужны Xcode Command Line Tools
  (`xcode-select --install`).
- На Windows — Visual Studio Build Tools (обычно ставятся автоматически при
  `npm install`, если модули не находят прекомпилированный бинарник).

## Запуск в dev-режиме

```bash
npm install
npm run electron:dev
```

Поднимает сервер (`tsx watch server/index.ts`), Vite dev-сервер клиента и
Electron-окно параллельно, с горячей перезагрузкой.

При таком запуске Electron получает токен для раздела «Ограничения»
автоматически. Для доступа к этому разделу в обычном браузере при `npm run dev`
задайте серверу `PLANGENT_UI_TOKEN` и один раз откройте адрес клиента с
фрагментом `#plangent-developer-token=<токен>`. Клиент запомнит токен до
закрытия вкладки и уберёт его из адресной строки.

### Частая ошибка: NODE_MODULE_VERSION mismatch

`better-sqlite3` скомпилирован под конкретный ABI. В dev-режиме сервер
(`tsx watch`) запускается под системным Node, а `npm run electron:build` /
`electron:release` пересобирают `better-sqlite3` под ABI самого Electron
через `@electron/rebuild`. Если после сборки
приложения снова запустить `npm run electron:dev`, сервер упадёт с ошибкой
вида:

```
The module '.../better-sqlite3/build/Release/better_sqlite3.node'
was compiled against a different Node.js version using NODE_MODULE_VERSION ...
```

Лечится пересборкой под системный Node:

```bash
npm rebuild better-sqlite3
```

Терминал работает через Rust-крейт `plangent-terminals` в составе нативного
аддона `plangent-node`, поэтому `node-pty` и отдельный `postinstall` не нужны.

## Локальная сборка приложения

```bash
npm run electron:build
```

Собирает клиент и сервер, пересобирает нативные модули под Electron ABI и
запускает `electron-builder`. На выходе — неподписанный `.dmg` (на macOS) или
`.exe`-инсталлятор (на Windows) в `dist/`. Сборка под конкретную ОС
делается только на этой же ОС — кросс-компиляции нет.

### Windows: ошибка MSB8040 про Spectre-библиотеки

На Windows `@electron/rebuild` пересобирает `better-sqlite3` через
MSBuild. Если установлено несколько версий Visual Studio Build Tools, MSBuild
может выбрать toolset, для которого не установлены Spectre-библиотеки, и сборка
упадёт с ошибкой:

```text
error MSB8040: для этого проекта требуются библиотеки с устранением рисков Spectre
```

Для текущей Windows-машины рабочий вариант — явно выбрать установленный MSVC
toolset `14.41.34120`, у которого есть `lib\spectre`:

```powershell
$env:VCToolsVersion='14.41.34120'
npm run electron:build
```

Чтобы закрепить это для новых терминалов:

```powershell
setx VCToolsVersion 14.41.34120
```

После `setx` нужно закрыть PowerShell и открыть заново. Альтернатива — через
Visual Studio Installer установить компонент `MSVC ... библиотеки C++ x64/x86,
защищенные от Spectre` именно для той версии MSVC, которую выбирает сборка.

## Иконка

Источник иконки — `assets/icon.svg` (векторный) и растеризованный
`assets/icon.png` (1024×1024), на который ссылается `build.icon` в
`package.json`. `electron-builder` сам генерирует из него `.icns` (macOS) и
`.ico` (Windows) — отдельные файлы под каждую платформу готовить не нужно.

Чтобы поменять иконку: отредактируйте `assets/icon.svg`, затем перегенерируйте
PNG, например через `sips` на macOS:

```bash
sips -s format png assets/icon.svg --out assets/icon.png -Z 1024
```

## Версия

Единственный источник версии — поле `"version"` в `package.json`; его читает
`server/core/shared/app-version.ts` (`APP_VERSION`). Оттуда же версию берут
`/api/health` (см. `server/api/http/server.ts`), подвал бокового меню,
`clientInfo` агентов и MCP-сервер. Автообновление сравнивает её с последним
релизом. Дублировать версию в коде не нужно: поднимаются только `package.json`
и его поле в `package-lock.json`. Тег релиза `vX.Y.Z` должен совпадать с этой
версией.

## Релиз в GitHub Releases

Релиз собирается и публикуется автоматически через
`.github/workflows/release.yml` при пуше тега вида `vX.Y.Z`:

```bash
npm version 0.2.0   # обновит package.json и создаст git-тег v0.2.0
git push --follow-tags
```

Workflow работает в четыре шага, используя встроенный `GITHUB_TOKEN`, без
дополнительной настройки секретов:

1. `rust` запускает проверки Rust и аудит Cargo-зависимостей.
2. `draft` создаёт один черновик GitHub Release для тега после успешных проверок.
3. `build` собирает `.dmg`, `.zip` (macOS) и `.exe` на `macos-latest`/`windows-latest`
   и загружает их вместе с `latest.yml` / `latest-mac.yml` в этот черновик через
   `electron-builder --publish=always` (скрипт `electron:release`,
   `build.publish.releaseType: "draft"`).
4. `publish` публикует черновик, только если обе сборки прошли успешно.

Вручную ничего публиковать не нужно. Черновик создаётся заранее специально: без
него параллельные сборки создают каждая свой релиз и делят файлы между ними, и
автообновление не находит `latest.yml`. Если сборка упала, черновик останется —
после исправления перезапустите workflow (Re-run all jobs), он переиспользует
черновик.

## Автообновление

`electron/updater.ts`, работает только в собранном приложении:

- через 10 с после запуска и затем раз в 4 часа проверяет последний
  опубликованный релиз (`owner`/`repo` берутся из `app-update.yml`, который
  electron-builder кладёт в `resources/` из настройки `build.publish`);
- **Windows** — `electron-updater` в фоне скачивает установщик; когда он
  готов, внизу бокового меню появляется кнопка «Обновить Plangent» (ручной
  проверки нет). Если не нажимать, обновление ставится при выходе из приложения;
- **macOS** — Squirrel.Mac не обновляет неподписанные приложения, поэтому
  `.zip` скачивается нашим кодом (без флага карантина → без Gatekeeper),
  проверяется по sha512 из `latest-mac.yml`, распаковывается `ditto`, а после
  выхода приложения скрипт подменяет `.app` на новый. Если приложение запущено
  не из записываемой папки (из `.dmg`, через App Translocation), вместо
  этого показывается кнопка «Скачать обновление» со ссылкой на страницу релиза;
- перед перезапуском приложение спрашивает подтверждение, если выполняются
  очереди задач (`GET /api/queues/active`), и останавливает бэкенд до запуска
  установщика.

Журнал — `updater.log` в папке данных пользователя (`app.getPath('userData')`).

Сборки не подписаны сертификатом разработчика — при первом запуске
пользователи увидят предупреждение Gatekeeper (macOS) или SmartScreen
(Windows). Шаги обхода описаны в README.
