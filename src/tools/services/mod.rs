//! Сервисные модули: cron, docker, github, http, notebook, ocr, task.
//!
//! Логика живёт здесь, а `Tool`-обёртки для LLM — в
//! `src/tools/service_tools.rs`. Так все инструменты проекта собраны под
//! `src/tools/`, а корень `src/` не разрастается.

pub mod cron_tools;
pub mod docker_tools;
pub mod github_tools;
pub mod http_tools;
pub mod notebook_tools;
pub mod ocr_tool;
pub mod task_tools;
