<p align="center">
  <img src="assets/banner.svg" alt="whycodes — быстрый, независимый от поставщика кодирующий агент для терминала, написанный на Rust" width="720">
</p>

<p align="center">
  <a href="https://github.com/whycorporation/whycodes/actions/workflows/ci.yml"><img src="https://github.com/whycorporation/whycodes/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/whycorporation/whycodes/releases"><img src="https://img.shields.io/github/v/release/whycorporation/whycodes" alt="Release"></a>
  <a href="https://crates.io/crates/whycodes-cli"><img src="https://img.shields.io/crates/v/whycodes-cli" alt="crates.io"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="License: MIT"></a>
  <a href="https://discord.gg/H2KsKYEdT8"><img src="https://img.shields.io/badge/Discord-join-5865F2?logo=discord&logoColor=white" alt="Discord WhyCodes"></a>
  <a href="https://ratatui.rs/"><img src="https://ratatui.rs/built-with-ratatui/badge.svg" alt="Built With Ratatui"></a>
</p>

<p align="center">
  <a href="README.md">English</a> · <a href="README.zh-CN.md">简体中文</a> · Русский · <a href="README.es.md">Español</a>
</p>

**Быстрый, независимый от поставщика кодирующий агент для терминала, написанный на Rust.**

WhyCodes читает, пишет и правит файлы, запускает команды, ищет по рабочей
области и управляет LLM через многоходовое использование инструментов —
в полноэкранном TUI или как машиночитаемый одноразовый CLI. Акцент на
небольшой нативный размер, экономный в простое TUI и рабочий процесс,
не привязанный к одному поставщику моделей.

<p align="center">
  <img src="assets/tui-demo.svg" alt="TUI whycodes: от главного экрана до завершённого хода с поиском, правкой и тестами" width="820">
</p>

## Почему WhyCodes

- **Запускается мгновенно.** `whycodes --version` отвечает за 1.4 ms на Linux.
- **Ничего не тратит в простое.** TUI рисует только при изменениях: сессия
  в простое отрисовывает 0 кадров в секунду.
- **Остаётся компактным.** Десять сессий в простое занимают вместе 41.9 MB,
  около 3.1 MB на каждую дополнительную; восстановленная сессия из 3000
  сообщений занимает 34.7 MB.
- **Работает с выбранной вами моделью.** Облачные API, локальный сервер
  моделей или любой OpenAI-совместимый endpoint — переключение на каждый
  запуск или прямо посреди сессии.

Замерено на одной машине; метод и оговорки в разделе
[Производительность](#производительность).

## Особенности

- **Один нативный бинарник.** Больше ничего устанавливать не нужно: поиск
  выполняется в процессе, а в Windows команды работают без WSL (через Git
  for Windows, если он установлен, иначе во встроенной bash-совместимой
  оболочке).
- **Кроссплатформенность.** Один и тот же процесс на Linux, macOS и Windows.
- **Любой поставщик.** Anthropic, OpenAI, Google, GitHub Copilot, Groq, xAI,
  DeepSeek, Ollama, OpenRouter, Mistral, Together, локальные серверы, такие
  как LM Studio, vLLM и llama.cpp, или любой OpenAI-совместимый endpoint.
- **Под ваш проект.** Загружает инструкции проекта из `AGENTS.md` и
  подключается к существующим MCP-инструментам и языковым серверам по LSP.
- **Помнит вашу работу.** Сохраняемые сессии, которые можно ветвить и
  возобновлять, память между сессиями (`MEMORY.md`, семантический recall)
  и опциональный индекс кода.

## Установка

### Скрипт установки (Linux, macOS)

```bash
curl -fsSL https://why.codes/install | bash
```

### Скрипт установки (Windows)

```powershell
irm https://why.codes/install.ps1 | iex
```

Добавляет `%LOCALAPPDATA%\Programs\whycodes` в пользовательский PATH. WSL
не требуется.

### Homebrew (macOS; Linuxbrew x86_64)

```bash
brew tap whycorporation/whycodes https://github.com/whycorporation/whycodes
brew install whycorporation/whycodes/whycodes
```

<details>
<summary>Homebrew сообщает, что tap не доверенный</summary>

Homebrew 6+ отклоняет недоверенные сторонние tap. Полностью квалифицированная
установка выше доверяет только этой formula. Если tap уже добавлен и вы
увидели эту ошибку:

```bash
brew trust --formula whycorporation/whycodes/whycodes
brew install whycodes
```

</details>

### Cargo (crates.io)

```bash
cargo install whycodes-cli --locked
```

Собирает бинарник `whycodes` из исходников (нужен Rust 1.91+) и кладёт его в
`~/.cargo/bin`. На Linux и macOS используется системная libsqlite3
(pkg-config); добавьте `--features bundled-sqlite`, чтобы встроить SQLite.
Для обновления запустите ту же команду ещё раз.

### Из исходников

```bash
# Нужен libsqlite3 (pkg-config). Полностью статический бинарник:
# cargo build --release -p whycodes-cli --features bundled-sqlite
cargo build --release -p whycodes-cli
```

Обновление: `whycodes upgrade` (установка скриптом / cargo) или `brew upgrade
whycodes` (Homebrew). Интерактивные сессии TUI проверяют GitHub на новую
версию и спрашивают на главном экране перед установкой; передайте
`--no-auto-update`, чтобы пропустить проверку. Скрипты установки сверяют
артефакты релиза с опубликованным `SHA256SUMS`. Скачиваемые бинарники и
инструкции по удалению:
[docs/packaging.md](docs/packaging.md). Как подписываются бинарники для
Windows: [Code signing policy](docs/code-signing-policy.md).

Конфиг и сессии лежат в `~/.whycodes` (`%USERPROFILE%\.whycodes` в Windows)
или в `$WHYCODES_HOME`, если переменная задана.

<details>
<summary>Обновление с 0.6.4 и более ранних версий</summary>

0.6.5 перенесла конфиг и сессии из платформенного каталога, который
использовался раньше
(`~/.config/whycodes` или `~/.config/com.whycorporation.whycodes` в Linux,
`~/Library/Application Support/com.whycorporation.whycodes` в macOS,
`%APPDATA%\whycorporation\whycodes` в Windows). Первый запуск копирует
`config.toml`, `auth.json` и `whycodes.db`, если новый каталог пуст, и
оставляет старые файлы на месте.

</details>

<details>
<summary>Дополнения оболочки</summary>

```bash
eval "$(whycodes completions zsh)"    # ~/.zshrc
eval "$(whycodes completions bash)"   # ~/.bashrc
whycodes completions fish > ~/.config/fish/completions/whycodes.fish
```

</details>

## Быстрый старт

```bash
export ANTHROPIC_API_KEY="sk-ant-..."

whycodes -d ./my-project                            # интерактивный TUI
whycodes generate "Explain main.rs" -d ./my-project # одноразовый запуск
whycodes generate "Summarize the last commit" --format json
whycodes --continue                                 # продолжить последнюю сессию
whycodes -P openai -m gpt-5 generate "Refactor this module"
```

Нет API-ключа? Запустите модель локально:

```bash
whycodes -P ollama -m qwen2.5-coder               # Ollama
whycodes provider discover --save                 # находит LM Studio, vLLM, llama.cpp
```

Используете [OmniRoute](https://github.com/cheaper-inference/OmniRoute)? Начиная
с v3.8.53 whycodes встроен в него как CLI-агент:

```bash
omniroute setup-whycodes                          # настроить whycodes для OmniRoute
omniroute run whycodes -P omniroute -m <model>    # запуск через OmniRoute
```

OAuth-вход по подписке (`whycodes auth login <provider>`) доступен только
после установки локального плагина `kind: "auth"` — WhyCodes не поставляет
сторонние OAuth-клиенты. См. [docs/auth.md](docs/auth.md).

Полное руководство — справочник CLI, клавиши TUI, slash-команды, агенты,
инструменты и конфигурация — в **[docs/guide.md](docs/guide.md)**.

## Возможности

| | |
|---|---|
| **Агенты** | `build` (полный доступ), `plan` и `ask` (только чтение), а также `whycodes`, который объясняет и чинит собственный конфиг; субагенты `general`, `explore` и `scout` через инструмент `task`, по желанию возвращающие типизированный результат; параллельные воркеры в git worktree через `swarm`, за которыми можно следить и которыми можно управлять из хаба агентов (`/agents`) |
| **Модели** | Prewalk планирует ход на сильной модели и передаёт правки более дешёвой; смена поставщика или модели на каждый запуск или посреди сессии (`/models`); опциональное нативное сжатие контекста на стороне поставщика для Anthropic |
| **Инструменты** | Правка/патч файлов, Jupyter-ноутбуки как ячейки, поиск в процессе, shell, git и GitHub, веб-загрузка/поиск, браузер на CDP, фоновые задачи с `wait`, планирование и список дел; `ast_grep` / `ast_edit` в сборках с feature `ast-tools` |
| **Сессии** | Сохраняются по проекту; возобновление через `--continue` / `--resume`, ветвление и возврат к прежним ходам через `/branch` и `/tree`, импорт транскриптов из других агентских CLI, обмен через локальный сервер |
| **Управление** | Поставить сообщение в очередь после хода (`/queue`) или прервать между вызовами инструментов (`/now`); правила потока, прерывающие модель, когда её вывод совпадает (`whycodes rules`) |
| **Память** | Редактируемый человеком `MEMORY.md`, семантические факты с эмбеддингами, опциональный RAG-индекс кода — всё по проекту, всё опционально |
| **Headless / CI** | `generate` с `--format json` или `stream-json` (NDJSON), несколько промптов параллельно, ненулевой код выхода при ошибке; `whycodes slop` сообщает ΔLOC / многословность / эрозию по diff |
| **Безопасность** | Пресеты подтверждений (`--approval-mode auto\|important\|manual`), разрешения по инструменту, анализ риска shell-команд, опциональная ОС-песочница (bubblewrap в Linux, Seatbelt в macOS), HTTP-белый список доменов и хуки инструментов |
| **Расширяемость** | MCP-серверы (stdio и HTTP), языковые серверы LSP, навыки, shell-плагины, свои slash-команды, темы |
| **Встраивание** | SDK на Rust и TypeScript поверх протокола демона v1 (`whycodes serve`) |

## Производительность

Замер 2026-10-16 на одной машине (Ryzen 7 3800X): Windows 11 нативно
и Linux под WSL2. Метод, прошлые прогоны и оговорки в
[docs/benchmarks.md](docs/benchmarks.md):

| Метрика | Windows | Linux (WSL2) |
|---|---|---|
| `--version` | **12.9 ms** | **1.4 ms** |
| Первый кадр (harness, in-proc) | **0.25 ms** | **0.08 ms** |
| Перерисовки в простое (3 с) | **0.0 /s** | **0.0 /s** |
| PSS 1 сессии в простое | — (только `/proc`) | **13.6 MB** |
| PSS 10 сессий в простое | — | **41.9 MB** (~3.1 MB каждая дополнительная) |
| PSS восстановленной сессии из 3000 сообщений | — | **34.7 MB** |

TUI рисует только при изменениях, поэтому сессия в простое ничего не
перерисовывает. Восстановленная сессия из 3000 сообщений занимает 34.7 MB,
до октябрьской работы над памятью было 216 MB. Harness первого кадра
измеряет одну отрисовку заставки, а не полный главный экран.

CI падает при покрытии строк рабочей области ниже 98.5% и держит двадцать
четыре crate на 100% покрытия строк продакшен-кода — см.
[docs/coverage.md](docs/coverage.md).

## Документация

| Документ | О чём |
|---|---|
| [docs/guide.md](docs/guide.md) | Использование: CLI, TUI, агенты, инструменты, конфиг, SDK |
| [docs/tools/](docs/tools/README.md) | По странице на каждый встроенный инструмент |
| [docs/config.md](docs/config.md) | Все ключи конфига со значениями по умолчанию и переменными окружения |
| [docs/providers.md](docs/providers.md) | Каталог поставщиков: особенности, аутентификация, работа с моделями |
| [docs/auth.md](docs/auth.md) | API-ключи, OAuth, импорт учётных данных |
| [docs/architecture.md](docs/architecture.md) | Карта crate и слои |
| [docs/internals/](docs/internals/) | Цикл хода, шлюз разрешений, сжатие контекста, кэш промптов, повторы, MCP |
| [docs/roadmap.md](docs/roadmap.md) | Текущий фокус и отложенная работа |
| [docs/knowhow.md](docs/knowhow.md) | Добытые потом баги (TUI, tty, тихие выходы) |
| [docs/tui-term-matrix.md](docs/tui-term-matrix.md) | Ручная проверка TUI на Alacritty / Kitty / VTE |
| [docs/benchmarks.md](docs/benchmarks.md) | Измерение старта, RSS, перерисовок в простое |
| [docs/coverage.md](docs/coverage.md) | Измерение покрытия строк |
| [docs/budgets.md](docs/budgets.md) | Бюджеты качества CI |
| [docs/packaging.md](docs/packaging.md) | Homebrew, установщики, счётчики загрузок релиза |
| [docs/code-signing-policy.md](docs/code-signing-policy.md) | Code signing policy (политика подписи кода) |

## Участие

Вклады приветствуются. [CONTRIBUTING.md](CONTRIBUTING.md) — короткий путь
от клона до слитого изменения; [AGENTS.md](AGENTS.md) содержит правила для
кодирующих агентов в этом репозитории. Участвуя, вы соглашаетесь с
[Кодексом поведения](CODE_OF_CONDUCT.md). Помощь и отчёты об ошибках:
[SUPPORT.md](SUPPORT.md). Уязвимости сообщайте через
[SECURITY.md](SECURITY.md), не через публичные issue.

## Сообщество

<p>
  <a href="https://discord.gg/H2KsKYEdT8"><img src="https://img.shields.io/badge/Discord-join-5865F2?logo=discord&logoColor=white" alt="Discord WhyCodes"></a>
  <a href="https://t.me/whycodesai"><img src="https://img.shields.io/badge/Telegram-whycodesai-26A5E4?logo=telegram&logoColor=white" alt="Telegram WhyCodes"></a>
  <a href="https://x.com/whydotcodes"><img src="https://img.shields.io/badge/X-@whydotcodes-black" alt="Подписаться на @whydotcodes в X"></a>
  <a href="https://www.youtube.com/@whycodesai"><img src="https://img.shields.io/badge/YouTube-@whycodesai-FF0000?logo=youtube&logoColor=white" alt="YouTube WhyCodes"></a>
  <a href="https://olud.ai/tool/whycodes.html"><img src="https://olud.ai/badge.php?tool=whycodes" alt="olud.ai"></a>
</p>

Сайт: [why.codes](https://why.codes).

## Спонсоры

WhyCodes разрабатывается независимо и нуждается в финансировании, чтобы
продолжать выпускать версии. Спонсируйте проект на
[GitHub Sponsors](https://github.com/sponsors/whycorporation).

<a href="https://github.com/sponsors/whycorporation"><img src="https://img.shields.io/badge/sponsor-whycorporation-ea4aaa" alt="Спонсировать WhyCodes"></a>

## История звёзд

<p align="center">
  <a href="https://www.star-history.com/?repos=whycorporation%2Fwhycodes&type=date&legend=top-left">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=whycorporation/whycodes&type=date&theme=dark&legend=top-left" />
      <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=whycorporation/whycodes&type=date&legend=top-left" />
      <img alt="Star History Chart" src="https://api.star-history.com/chart?repos=whycorporation/whycodes&type=date&legend=top-left" />
    </picture>
  </a>
</p>

## Лицензия

[MIT](LICENSE)
