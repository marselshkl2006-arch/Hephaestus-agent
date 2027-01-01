# Техдолг Hephaestus-agent-rs

Дата среза: 2026-11-29. Ветка `feat/workspace-vision`.

## Текущее состояние

- **Предупреждений собственного кода: 0** (было 84).
- Остаётся одно внешнее: `sqlx-postgres v0.8.0` будет отклонён будущей
  версией Rust. Лечится обновлением зависимости, не нашего кода.
- `cargo build` — 0 ошибок.
- `cargo test --workspace` — 166 + 7 + 3 passed, 3/4/7 ignored.

## Что удалено

- Ветка `database_tools`: `src/database_tools.rs` (287 строк) и 5
  `Db*Tool`-обёрток в `extra_tools` — дубль живого
  `src/tools/db_universal.rs`.
- Мёртвые функции/константы: `ask_dangerous`, `ask_input`,
  `create_cron_tools`, `TIMEOUT_SECONDS`, `with_retry`,
  `create_github_tools`, `show_startup_banner`, `create_http_tools`,
  `current_epoch`, `auto_detect_provider`, `ShellKind::as_str`,
  `LAST_PROVIDER`, `LAST_MODEL`, `stream_ollama`, `complete_streaming`,
  `CAP_PROJECT`, `create_task_manager`, `create_task_tools`,
  `McpSlot::mark_dead`, `spawn_transcribe`, `TypedCache`, `create_cache`.
- `caching.rs`: `CacheType`, поля `CacheConfig::{cache_type, disk_path}`,
  методы `Cache::{apply_ttl, update_ttl, keys}`.
- `security.rs`: `ActionRisk::Medium`, поля `system_paths`/
  `sensitive_patterns`, методы `check_file_*` (заменены живым
  `check_bash_command`).
- `llm.rs`: дефолтный `LLMClient::chat`, вариант `LLMError::Config`.
- `session.rs`: `SessionManager::delete`.
- `tools/file_cache.rs`: `get_if_fresh`, `invalidate`, `stats`.
- `tools/mod.rs`: поле `ToolsEnv::llm_config` (не читалось).
- `task_tools.rs`: поле `Task::created_at`.
- `voice_worker.rs`: полезная нагрузка `VoiceCmd::Start` (не читалась).
- `streaming.rs` сведён к `stream_emulated()`; шапка исправлена.

## Структурная консолидация

Три корневые «свалки» обёрток перенесены под `src/tools/` и названы по
домену:

- `src/extra_tools.rs` → `src/tools/service_tools.rs`
  (`create_extra_tools` → `create_service_tools`): cron, docker, github,
  http, notebook, ocr, task.
- `src/extra_tools2.rs` → `src/tools/integration_tools.rs`
  (`create_extra_tools2` → `create_integration_tools`): vector_search,
  repomap, model_detector, monitoring, package_tools, project_analyzer.
- `src/extra_tools3.rs` → `src/tools/state_tools.rs`
  (`create_extra_tools3` → `create_state_tools`): caching, доска задач,
  learning.

`main.rs` больше не объявляет эти модули; единственная точка регистрации
инструментов — `src/tools/mod.rs`. Сами сервисные модули (`cron_tools`,
`docker_tools`, ...) пока остаются на верхнем уровне `src/`.

## Что оставлено и помечено `#[allow(dead_code)]`

Это не забытый мусор, а API с тестами или намеренно удерживаемое
состояние. Каждое место помечено комментарием в коде.

- `confirmation::ask_confirmation` — используется тестом.
- `shell::quote_arg` — 3 теста.
- `state_db::SessionHandle::load_messages` — тесты состояния.
- `tty_guard::looks_interactive` — 5 тестов.
- `http_tools`: `HttpResult::headers`, поля `HttpTools`, методы
  `with_timeout`/`with_user_agent`/`check_status` — тесты конструктора.
- `caching`: `with_defaults`, `get_typed`, `set_typed`, `contains` — тесты.
- `tools/file_tools`: `FileReadTool::new`, `FileEditTool::new` — тест
  пагинации чтения.
- `tools/doc_generator::DocEntry::name` — тесты извлечения.
- `logging_system`: уровень `Critical`, `LoggerConfig` (размер/бэкапы),
  `critical`/`log_session_event`/`rotate_logs`, free-функции
  `debug_with`/`warning_with`/`critical`/`critical_with` — публичный API
  логгера, пока не подключён.
- `task_manager`: `impl Task` и `impl TaskManager` — публичный API доски,
  подключена только часть (`board_*`).
- `goal_mode`: `GoalStep::{tool, params}`, `Goal::description`,
  `GoalStepStatus::Pending`, `GoalStatus::Planning` — зарезервировано под
  будущий планировщик.
- `mcp::Transport::Stdio::child` — держит дочерний процесс живым.
  Удалять нельзя.
- `voice_interface::VoiceConfig::{sample_rate, channels}` — конфиг аудио.

## Что осталось структурно

1. `logging_system::rotate_logs` не вызывается из `log()`, потому что
   ротация переименовывает файл, а `file_handle` остаётся открытым на
   старый inode. Включать только вместе с закрытием/переоткрытием
   хэндлов.
2. Сервисные модули (`cron_tools`, `docker_tools`, `github_tools`,
   `http_tools`, `notebook_tools`, `ocr_tool`, `task_tools`) всё ещё лежат
   в корне `src/`, хотя их обёртки уже в `src/tools/service_tools.rs`.
   Следующий шаг — перенести их под `src/tools/services/`, когда API
   стабилизируется.
3. `sqlx-postgres 0.8.0` — обновить до версии без future-incompat.
