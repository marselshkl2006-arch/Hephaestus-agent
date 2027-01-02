use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use async_trait::async_trait;

pub mod file_tools;
pub mod bash_tool;
pub mod git_tool;
pub mod file_cache;
pub mod skill_tools;
pub mod web_tools;
pub mod async_executor;
pub mod workflow_tool;
pub mod background_agent;
pub mod secret_store;
pub mod ask_user;
pub mod diagram_tool;
pub mod result_verifier;
pub mod config_tools;
pub mod test_tools;
pub mod worktree_tools;
pub mod doc_generator;
pub mod subagent;
pub mod md_skills;
pub mod search_tools;
pub mod db_universal;
pub mod vision_tools;
pub mod computer_tools;
pub mod clipboard_tools;
pub mod app_tools;
pub mod window_tools;
pub mod services;

mod service_tools;
mod integration_tools;
mod state_tools;

use file_tools::*;
use bash_tool::BashTool;
use git_tool::GitTool;
pub use file_cache::FileCache;
use skill_tools::{SkillFindTool, SkillListTool, SkillSaveTool};
use web_tools::{WebFetchTool, WebSearchTool};
use crate::skill_learner::SkillLearner;

#[derive(Debug, Clone)]
pub struct ToolResult {
    pub success: bool,
    pub output: String,
    pub error: Option<String>,
    pub images: Vec<String>,
}

impl ToolResult {
    pub fn success(output: impl Into<String>) -> Self {
        Self {
            success: true,
            output: output.into(),
            error: None,
            images: Vec::new(),
        }
    }



    pub fn error(error: impl Into<String>) -> Self {
        Self {
            success: false,
            output: String::new(),
            error: Some(error.into()),
            images: Vec::new(),
        }
    }
}

#[async_trait]
pub trait Tool: Send + Sync {
    async fn execute(&self, args: &Value) -> ToolResult;
    fn name(&self) -> &'static str;

    /// Версия реализации инструмента (semver-подобная строка).
    /// Инструменты, которым не важно версионирование, могут не переопределять.
    fn version(&self) -> &'static str {
        "1.0.0"
    }

    /// Версия схемы аргументов инструмента. Увеличивайте при несовместимых
    /// изменениях набора/формата аргументов (`args`), чтобы вызывающий код
    /// (LLM tool-calling слой, кэш описаний инструментов и т.п.) мог
    /// обнаружить рассинхронизацию.
    fn schema_version(&self) -> u32 {
        1
    }

    /// Человеко-читаемое описание — то, что видит модель в списке
    /// доступных инструментов. Дефолт пустой не потому что это ок, а
    /// чтобы существующие реализации Tool продолжали компилироваться,
    /// пока описания не дописаны по одному — см. TOOL_SCHEMAS_TODO.md.
    fn description(&self) -> &'static str {
        ""
    }

    /// JSON Schema параметров в формате `{"type":"object","properties":{...}}`
    /// (то, что уходит как `function.parameters` в OpenAI-совместимый
    /// tool-calling запрос). Дефолт — пустой объект БЕЗ required: модель
    /// сможет вызвать инструмент, но не будет знать точные имена
    /// параметров, пока схема не дописана — лучше, чем инструмент,
    /// который LLM вообще не видит (было так до этого фикса), но это
    /// временное состояние, не финальное.
    fn parameters_schema(&self) -> Value {
        serde_json::json!({"type": "object", "properties": {}})
    }
}

/// Метаданные зарегистрированного инструмента — для отображения в REPL
/// (`/tools`), логирования и обнаружения несовместимых версий схемы.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ToolMetadata {
    pub name: String,
    pub version: &'static str,
    pub schema_version: u32,
}

/// Белый список инструментов из HEPHAESTUS_TOOL_WHITELIST (через запятую).
/// None/пусто — ограничений нет (доступны все зарегистрированные).
fn tool_whitelist() -> Option<Vec<String>> {
    std::env::var("HEPHAESTUS_TOOL_WHITELIST")
        .ok()
        .map(|s| {
            s.split(',')
                .map(|n| n.trim().to_string())
                .filter(|n| !n.is_empty())
                .collect::<Vec<_>>()
        })
        .filter(|v| !v.is_empty())
}

/// Инструменты, отключённые по умолчанию для coding-агента (чтобы не
/// раздувать контекст LLM 80+ лишними схемами; включаются через HEPHAESTUS_ALL_TOOLS=1
/// или явный HEPHAESTUS_TOOL_WHITELIST).
/// Отключаем по умолчанию только обёртки над CLI-утилитами (git, docker,
/// run_tests, worktree), которые дублируют обычный `bash`. Всё остальное
/// доступно; вернуть их можно через HEPHAESTUS_ALL_TOOLS=1.
fn is_bloated_tool(name: &str) -> bool {
    if std::env::var("HEPHAESTUS_ALL_TOOLS").as_deref() == Ok("1") {
        return false;
    }
    name.starts_with("docker_")
        || matches!(name, "git" | "worktree" | "run_tests")
}

/// Разрешён ли вызов инструмента `name` в этой сессии.
fn tool_allowed(name: &str) -> bool {
    match tool_whitelist() {
        Some(allow) => allow.iter().any(|n| n == name),
        None => !is_bloated_tool(name),
    }
}

pub struct ToolRegistry {
    // RwLock (а не владеющий HashMap) — реестр должен допускать
    // ДИНАМИЧЕСКУЮ регистрацию после первичной сборки: инструменты с
    // MCP-серверов (src/mcp.rs) подключаются при старте и по /mcp reload,
    // когда SharedToolRegistry уже отдан Agent'у. Критические секции
    // короткие — только доступ к map, никаких await под локом.
    tools: std::sync::RwLock<HashMap<String, Arc<dyn Tool>>>,
}

impl ToolRegistry {
    pub fn new() -> Self {
        Self {
            tools: std::sync::RwLock::new(HashMap::new()),
        }
    }

    /// Publish exactly one implementation for each public tool name.
    /// A duplicate used to silently replace an already registered tool.
    pub fn register(&self, name: &str, tool: Arc<dyn Tool>) -> bool {
        if name != tool.name() {
            crate::logging_system::get_logger().warning(
                &format!("tool '{name}' rejected: implementation declares '{}'", tool.name()),
                None,
            );
            return false;
        }
        let mut tools = match self.tools.write() {
            Ok(t) => t,
            Err(_) => return false,
        };
        if tools.contains_key(name) {
            crate::logging_system::get_logger().warning(
                &format!("tool '{name}' rejected: name is already registered"), None,
            );
            return false;
        }
        tools.insert(name.to_string(), tool);
        true
    }

    /// Убрать инструмент из реестра (используется /mcp reload перед
    /// переподключением серверов). true — был и удалён.
    pub fn remove(&self, name: &str) -> bool {
        self.tools
            .write()
            .map(|mut t| t.remove(name).is_some())
            .unwrap_or(false)
    }

    pub async fn execute(&self, name: &str, args: &Value) -> Option<ToolResult> {
        // WHITELIST ИСПОЛНЕНИЯ: HEPHAESTUS_TOOL_WHITELIST раньше фильтровал
        // только схемы, отправляемые LLM, а исполнение шло по всему
        // реестру — модель могла «вспомнить» инструмент вне списка
        // (например, bash или file_write в CU-сессии) и он выполнялся.
        // Теперь вызов инструмента вне белого списка отклоняется ДО
        // выполнения с понятной ошибкой для модели.
        if !tool_allowed(name) {
            crate::logging_system::warning(&format!(
                "[whitelist] вызов '{name}' заблокирован: инструмента нет в HEPHAESTUS_TOOL_WHITELIST"
            ));
            let allowed = tool_whitelist().map(|v| v.join(", ")).unwrap_or_default();
            let hint = if tool_allowed("computer_batch") {
                " Для действий на экране вызови СРАЗУ инструмент computer_batch \
                 с аргументами-объектом: expect_window (строка), focus_first=true, \
                 keep_focus=true, steps — JSON-МАССИВ объектов шагов (НЕ строка)."
            } else {
                ""
            };
            return Some(ToolResult::error(format!(
                "🚫 Инструмент {name} запрещён в этой сессии (HEPHAESTUS_TOOL_WHITELIST). \
                 Не вызывай {name} снова; доступны только: {allowed}.{hint}"
            )));
        }
        // Клонируем Arc под коротким read-локом; сам вызов инструмента —
        // БЕЗ лока (await с RwLockReadGuard был бы препятствием для
        // параллельных вызовов и риском дедлока).
        let tool = self.tools.read().ok()?.get(name).cloned()?;
        let mut result = tool.execute(args).await;
        // error_handler.rs (итерация 7): единая точка, через которую
        // проходит вызов КАЖДОГО инструмента — добавляем категорию
        // ошибки и подсказку "можно повторить", не трогая ни один
        // из ~88 отдельных инструментов по одному.
        if !result.success {
            if let Some(raw) = &result.error {
                result.error = Some(crate::error_handler::friendly_message(raw));
            }
        }
        Some(result)
    }

    pub fn list(&self) -> Vec<String> {
        self.tools.read().map(|t| t.keys().cloned().collect()).unwrap_or_default()
    }

    /// Список инструментов с версией реализации и версией схемы аргументов.
    pub fn list_metadata(&self) -> Vec<ToolMetadata> {
        let mut out: Vec<ToolMetadata> = self
            .tools
            .read()
            .map(|t| {
                t.iter()
                    .map(|(name, tool)| ToolMetadata {
                        name: name.clone(),
                        version: tool.version(),
                        schema_version: tool.schema_version(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    /// Схемы всех зарегистрированных инструментов в формате OpenAI
    /// function-calling ({"type":"function","function":{...}}) — то,
    /// что напрямую уходит в поле "tools" запроса к LLM API. Раньше
    /// этот массив нигде не строился вообще, и agent::chat() отправлял
    /// запросы без единого инструмента в поле "tools" — LLM физически
    /// не могла вызвать ни один инструмент, независимо от того, сколько
    /// их зарегистрировано в реестре (см. CHANGELOG/STATUS).
    pub fn to_api_schemas(&self) -> Vec<Value> {
        let tools = match self.tools.read() {
            Ok(t) => t,
            Err(_) => return Vec::new(),
        };
        let mut names: Vec<&String> = tools.keys().collect();
        if let Some(allow) = tool_whitelist() {
            names.retain(|name| allow.iter().any(|n| n == *name));
        } else {
            names.retain(|name| !is_bloated_tool(name));
        }
        names.sort(); // стабильный порядок — не обязательно для API, но упрощает диагностику/логи
        names
            .into_iter()
            .map(|name| {
                let tool = &tools[name];
                serde_json::json!({
                    "type": "function",
                    "function": {
                        "name": name,
                        "description": tool.description(),
                        "parameters": tool.parameters_schema(),
                    }
                })
            })
            .collect()
    }
}

/// Разделяемый снаружи реестр инструментов — обёртка над `Arc<OnceLock<ToolRegistry>>`.
///
/// Нужен для «мета-инструментов», которым для работы требуется вызывать
/// другие инструменты реестра (`parallel_exec`, `workflow_run`,
/// `background_run`): сам реестр ещё строится в момент, когда такие
/// инструменты в него регистрируются, поэтому прямая ссылка на готовый
/// `ToolRegistry` в момент конструирования недоступна — `OnceLock`
/// заполняется один раз, когда регистрация полностью завершена
/// (см. `create_tools`).
#[derive(Clone)]
pub struct SharedToolRegistry(Arc<OnceLock<ToolRegistry>>);

impl SharedToolRegistry {
    pub async fn execute(&self, name: &str, args: &Value) -> Option<ToolResult> {
        match self.0.get() {
            Some(registry) => registry.execute(name, args).await,
            None => Some(ToolResult::error("Реестр инструментов ещё не инициализирован")),
        }
    }

    /// Динамическая регистрация ПОСЛЕ сборки реестра — так в общий набор
    /// попадают инструменты с MCP-серверов (см. src/mcp.rs).
    pub fn register(&self, name: &str, tool: Arc<dyn Tool>) -> bool {
        if let Some(registry) = self.0.get() {
            registry.register(name, tool)
        } else {
            crate::logging_system::warning(
                &format!("register('{}') до инициализации реестра — проигнорировано", name),
            );
            false
        }
    }

    /// Удалить инструмент (например, при /mcp reload).
    pub fn remove(&self, name: &str) -> bool {
        self.0.get().map(|r| r.remove(name)).unwrap_or(false)
    }

    pub fn list(&self) -> Vec<String> {
        self.0.get().map(|r| r.list()).unwrap_or_default()
    }

    pub fn list_metadata(&self) -> Vec<ToolMetadata> {
        self.0.get().map(|r| r.list_metadata()).unwrap_or_default()
    }

    /// См. ToolRegistry::to_api_schemas — то же самое через Shared-обёртку,
    /// т.к. agent::Agent держит именно SharedToolRegistry, не голый ToolRegistry.
    pub fn to_api_schemas(&self) -> Vec<Value> {
        self.0.get().map(|r| r.to_api_schemas()).unwrap_or_default()
    }
}

/// Окружение для create_tools — один параметр вместо растущего списка:
/// всё, что нужно инструментам, кроме аргументов вызова.
pub struct ToolsEnv {
    pub workdir: crate::workdir::WorkDir,
    pub monitoring: Arc<crate::monitoring::MonitoringSystem>,
    pub permissions: Arc<crate::permissions::PermissionManager>,
    /// Движок декларативных правил (permissions-as-data): allow/ask/deny
    /// по glob-паттернам из config.toml + правила сессии. См. permissions.rs.
    pub engine: Arc<crate::permissions::PermissionEngine>,
    /// Универсальные БД-подключения ([databases.NAME] из config.toml) —
    /// для db_query/db_redis/db_connections (db_universal.rs).
    pub databases: Arc<db_universal::DbConnections>,
    /// Общий план задачи: ОДИН экземпляр на Agent и инструменты
    /// (todo_write пишет его, подсказка в system prompt читает).
    pub todos: Arc<crate::todo_tools::TodoBoard>,
    pub subagents: Arc<crate::tools::subagent::SubAgentRunner>,
}

/// `env.workdir` — общая ДИНАМИЧЕСКАЯ рабочая директория (src/workdir.rs):
/// все инструменты, работающие с путями/процессами, резолвят
/// относительные пути через неё. Смена `/work_dir` (REPL) или
/// `/workdir <путь>` (Telegram) действует на все инструменты сразу,
/// без пересоздания реестра — именно этого не хватало, когда корень
/// был заморожен на момент старта процесса и Telegram-бот физически
/// не мог работать с файлами там, где ждёт пользователь.
///
/// `env.permissions` — подтверждения опасных действий как в opencode
/// ("один раз / всегда / нет"): см. src/permissions.rs.
pub fn create_tools(env: ToolsEnv) -> SharedToolRegistry {
    let ToolsEnv { workdir, monitoring, permissions, engine, databases, todos, subagents } = env;
    let registry = ToolRegistry::new();

    let cache = FileCache::default();
    registry.register("file_read", Arc::new(FileReadTool::with_cache(cache.clone(), workdir.clone(), engine.clone(), permissions.clone())));
    registry.register("file_write", Arc::new(FileWriteTool::new(workdir.clone(), engine.clone())));
    registry.register("file_edit", Arc::new(FileEditTool::with_cache(cache.clone(), workdir.clone(), engine.clone())));
    registry.register("file_delete", Arc::new(FileDeleteTool::new(workdir.clone(), permissions.clone(), engine.clone())));
    registry.register("file_move", Arc::new(FileMoveTool::new(workdir.clone())));
    registry.register("file_copy", Arc::new(FileCopyTool::new(workdir.clone())));
    registry.register("file_exists", Arc::new(FileExistsTool::new(workdir.clone())));
    // glob — улучшенная версия из search_tools (лимиты, время изменения,
    // сортировка по свежести; поведение старого покрывается).
    registry.register("glob", Arc::new(search_tools::GlobTool::new(workdir.clone())));
    // grep — поиск по содержимому как инструмент первого класса
    // (раньше модель была вынуждена гонять bash-grep).
    registry.register("grep", Arc::new(search_tools::GrepTool::new(workdir.clone())));
    registry.register("bash", Arc::new(BashTool::new(workdir.clone(), permissions.clone(), engine.clone())));
    registry.register("git", Arc::new(GitTool::new(workdir.clone())));

    // Универсальные БД (db_universal.rs): db_query (sqlite/pg/mysql),
    // db_redis, db_connections. Сами подключения — из config.toml.
    for (name, tool) in db_universal::create_db_tools(databases.clone(), permissions.clone(), engine.clone()) {
        registry.register(name, tool);
    }

    // План задачи агента (todo_write/todo_read) — общий список с Agent.
    registry.register("todo_write", Arc::new(crate::todo_tools::TodoWriteTool::new(todos.clone())));
    registry.register("todo_read", Arc::new(crate::todo_tools::TodoReadTool::new(todos)));

    // Суб-агенты: параллельные задачи со своим контекстом.
    for (name, tool) in crate::tools::subagent::create_subagent_tools(subagents.clone()) {
        registry.register(name, tool);
    }

    // MD-скиллы (прогрессивная подгрузка).
    for (name, tool) in crate::tools::md_skills::create_md_skill_tools() {
        registry.register(name, tool);
    }

    // Файловая память фактами + MEMORY.md индекс.
    for (name, tool) in crate::memory_tools::create_memory_file_tools() {
        registry.register(name, tool);
    }


    let skill_learner = Arc::new(std::sync::Mutex::new(SkillLearner::new()));
    registry.register("skill_list", Arc::new(SkillListTool::new(skill_learner.clone())));
    registry.register("skill_find", Arc::new(SkillFindTool::new(skill_learner.clone())));
    registry.register("skill_save", Arc::new(SkillSaveTool::new(skill_learner)));

    registry.register("web_fetch", Arc::new(WebFetchTool::new()));
    registry.register("web_search", Arc::new(WebSearchTool::new()));

    // memory_tools.rs — на верхнем уровне src/ (не tools/), т.к. историю
    // памяти логично держать вне дерева "исполняемых инструментов". Общий
    // Arc<MemorySystem> строится внутри create_memory_tools() один раз —
    // все 5 memory_* инструментов работают с одним и тем же хранилищем,
    // не пятью независимыми копиями.
    for (name, tool) in crate::memory_tools::create_memory_tools(None) {
        registry.register(name, tool);
    }

    // Мета-инструменты — держат "пустую" ссылку на реестр (OnceLock), которая
    // становится валидной сразу после `cell.0.set(registry)` ниже.
    let cell: SharedToolRegistry = SharedToolRegistry(Arc::new(OnceLock::new()));

    registry.register("parallel_exec", Arc::new(async_executor::ParallelExecTool::new(cell.clone())));
    registry.register("workflow_run", Arc::new(workflow_tool::WorkflowRunTool::new(cell.clone())));

    let board = background_agent::BackgroundBoard::default();
    registry.register(
        "background_run",
        Arc::new(background_agent::BackgroundRunTool::new(cell.clone(), board.clone())),
    );
    registry.register(
        "background_status",
        Arc::new(background_agent::BackgroundStatusTool::new(board.clone())),
    );
    registry.register(
        "background_list",
        Arc::new(background_agent::BackgroundListTool::new(board)),
    );

    registry.register("secret_set", Arc::new(secret_store::SecretSetTool::new()));
    registry.register("secret_get", Arc::new(secret_store::SecretGetTool::new()));
    registry.register("secret_list", Arc::new(secret_store::SecretListTool::new()));
    registry.register("secret_delete", Arc::new(secret_store::SecretDeleteTool::new()));

    registry.register("ask_user", Arc::new(ask_user::AskUserTool::new()));

    // Зрение: камера и экран. Захват — блокирующий, внутри инструментов
    // уходит в spawn_blocking; доступ спрашивается через PermissionManager.
    registry.register("camera_list", Arc::new(vision_tools::CameraListTool));
    registry.register(
        "camera_capture",
        Arc::new(vision_tools::CameraCaptureTool::new(permissions.clone())),
    );
    registry.register("screen_list", Arc::new(vision_tools::ScreenListTool));
    registry.register(
        "screen_capture",
        Arc::new(vision_tools::ScreenCaptureTool::new(permissions.clone())),
    );

    // Computer use: мышь и клавиатура (enigo). Разрешения — отдельно для
    // мыши и клавиатуры, чтобы «всегда» не выдавало сразу всё.
    registry.register("computer_info", Arc::new(computer_tools::ComputerInfoTool));
    registry.register(
        "mouse_move",
        Arc::new(computer_tools::MouseMoveTool::new(permissions.clone())),
    );
    registry.register(
        "mouse_click",
        Arc::new(computer_tools::MouseClickTool::new(permissions.clone())),
    );
    registry.register(
        "mouse_scroll",
        Arc::new(computer_tools::MouseScrollTool::new(permissions.clone())),
    );
    registry.register(
        "type_text",
        Arc::new(computer_tools::TypeTextTool::new(permissions.clone())),
    );
    registry.register(
        "press_keys",
        Arc::new(computer_tools::PressKeysTool::new(permissions.clone())),
    );
    registry.register(
        "computer_batch",
        Arc::new(computer_tools::ComputerBatchTool::new(permissions.clone())),
    );
    // Observation v2: структурированное наблюдение экрана (AT-SPI + OCR +
    // set-of-marks) — текст для основной модели, без VL-сайдкара.
    registry.register(
        "computer_observe",
        Arc::new(crate::observe::ComputerObserveTool::new(permissions.clone())),
    );
    // Окна: список/фокус через kdotool (KWin Wayland), с X11-фолбэком.
    registry.register("window_list", Arc::new(window_tools::WindowListTool));
    registry.register(
        "window_focus",
        Arc::new(window_tools::WindowFocusTool::new(permissions.clone())),
    );
    // Буфер обмена (wl-clipboard): чтение/запись текста без ввода в окно.
    registry.register(
        "clipboard_get",
        Arc::new(clipboard_tools::ClipboardGetTool::new(permissions.clone())),
    );
    registry.register(
        "clipboard_set",
        Arc::new(clipboard_tools::ClipboardSetTool::new(permissions.clone())),
    );
    // Запуск GUI-приложений (desktop-id или программа) с ожиданием окна.
    registry.register(
        "app_launch",
        Arc::new(app_tools::AppLaunchTool::new(permissions.clone())),
    );

    registry.register("diagram", Arc::new(diagram_tool::DiagramTool::new()));
    registry.register("verify_result", Arc::new(result_verifier::VerifyResultTool::new()));
    registry.register("config_get", Arc::new(config_tools::ConfigGetTool::new()));
    registry.register("config_set", Arc::new(config_tools::ConfigSetTool::new()));
    registry.register("run_tests", Arc::new(test_tools::RunTestsTool::new(workdir.clone())));
    registry.register("worktree", Arc::new(worktree_tools::WorktreeTool::new()));
    registry.register("doc_generator", Arc::new(doc_generator::DocGeneratorTool::new()));
    // Документы офисных форматов из markdown (docx/odt/xlsx/csv/html/md).
    registry.register("document_create", Arc::new(doc_generator::DocumentCreateTool::new(workdir.clone())));

    // --- Итерация 5: инструменты, ранее написанные в src/*.rs, но никогда
    // не подключённые ни через `mod`, ни через ToolRegistry (см. STATUS_RU.md).
    // Обёртки над ними — в src/tools/service_tools.rs; сами сервисные
    // модули (cron_tools, docker_tools, ...) остаются на верхнем уровне.
    for (name, tool) in service_tools::create_service_tools() {
        registry.register(name, tool);
    }

    // --- Итерация 6: vector_search, repomap, model_detector, monitoring,
    // package_tools, project_analyzer — обёртки в src/tools/integration_tools.rs.
    for (name, tool) in integration_tools::create_integration_tools(workdir.clone(), monitoring) {
        registry.register(name, tool);
    }

    // --- Итерация 7: caching.rs, task_manager.rs (доска "board_*"),
    // learning.rs — обёртки в src/tools/state_tools.rs.
    for (name, tool) in state_tools::create_state_tools() {
        registry.register(name, tool);
    }

    // Прикрепляем реестр суб-агентам (для build_sub_agent).
    subagents.attach_registry(cell.clone());

    // Реестр построен полностью — публикуем его для мета-инструментов.
    let _ = cell.0.set(registry);
    cell
}
