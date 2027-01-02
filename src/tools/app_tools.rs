//! `app_launch` — запуск GUI-приложения из агента.
//!
//! Приложение задаётся desktop-id (`featherpad`, `org.kde.kate.desktop`) —
//! тогда `Exec=` читается из `.desktop`-файла в стандартных каталогах
//! (`~/.local/share/applications`, `/usr/share/applications`, flatpak) — или
//! именем/путём исполняемого файла. Процесс отвязывается от агента через
//! `setsid`, чтобы не умирать вместе с инструментом. Опционально
//! `wait_window` ждёт появления окна с подстрокой в заголовке/классе (и
//! фокусирует его), чтобы следующий `computer_batch` сразу шёл в нужное окно.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde_json::{json, Value};

use crate::permissions::{Outcome, PermissionManager};
use crate::tools::window_tools::{focus_window, list_windows};
use crate::tools::{Tool, ToolResult};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchPlan {
    pub program: String,
    pub args: Vec<String>,
    pub source: String,
}

fn application_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
        dirs.push(PathBuf::from(xdg).join("applications"));
    }
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        dirs.push(home.join(".local/share/applications"));
        dirs.push(home.join(".local/share/flatpak/exports/share/applications"));
    }
    dirs.push(PathBuf::from("/usr/local/share/applications"));
    dirs.push(PathBuf::from("/usr/share/applications"));
    dirs.push(PathBuf::from("/var/lib/flatpak/exports/share/applications"));
    dirs
}

fn parse_desktop_exec(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut has_token = false;
    for ch in line.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
            has_token = true;
            continue;
        }
        match ch {
            '\\' if !in_single => {
                escaped = true;
                has_token = true;
            }
            '\'' if !in_double => {
                in_single = !in_single;
                has_token = true;
            }
            '"' if !in_single => {
                in_double = !in_double;
                has_token = true;
            }
            c if c.is_whitespace() && !in_single && !in_double => {
                if has_token {
                    out.push(std::mem::take(&mut cur));
                    has_token = false;
                }
            }
            c => {
                cur.push(c);
                has_token = true;
            }
        }
    }
    if has_token {
        out.push(cur);
    }
    // Полевые коды .desktop (%f, %F, %u, %U, %i, %c, %k, ...) — не аргументы.
    out.into_iter()
        .filter(|t| !(t.starts_with('%') && !t.starts_with("%%")))
        .map(|t| t.replace("%%", "%"))
        .collect()
}

fn parse_desktop_file(path: &Path) -> Result<Vec<String>, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("не удалось прочитать {}: {e}", path.display()))?;
    let mut in_desktop_entry = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            in_desktop_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_desktop_entry {
            continue;
        }
        if let Some(rest) = line.strip_prefix("Exec=") {
            let argv = parse_desktop_exec(rest);
            if argv.is_empty() {
                return Err(format!("пустой Exec= в {}", path.display()));
            }
            return Ok(argv);
        }
    }
    Err(format!("в {} нет секции [Desktop Entry] с Exec=", path.display()))
}

fn resolve_launch(app: &str) -> Result<LaunchPlan, String> {
    let looks_like_path = app.contains('/');
    if !looks_like_path && !app.contains(char::is_whitespace) {
        let names = if app.ends_with(".desktop") {
            vec![app.to_string()]
        } else {
            vec![format!("{app}.desktop"), app.to_string()]
        };
        for dir in application_dirs() {
            for name in &names {
                let cand = dir.join(name);
                if cand.is_file() {
                    if let Ok(argv) = parse_desktop_file(&cand) {
                        let mut it = argv.into_iter();
                        let program = it.next().unwrap_or_default();
                        let args: Vec<String> = it.collect();
                        return Ok(LaunchPlan {
                            program,
                            args,
                            source: format!("desktop:{}", cand.display()),
                        });
                    }
                }
            }
        }
    }
    Ok(LaunchPlan {
        program: app.to_string(),
        args: Vec::new(),
        source: "exec".to_string(),
    })
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    if name.contains('/') {
        let p = PathBuf::from(name);
        return p.is_file().then_some(p);
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

fn launch_sync(
    app: &str,
    extra_args: &[String],
    wait_window: Option<&str>,
    timeout_ms: u64,
    focus: bool,
) -> Result<String, String> {
    if app.trim().is_empty() {
        return Err("app пуст — укажи desktop-id или имя программы".to_string());
    }
    let mut plan = resolve_launch(app.trim())?;
    plan.args.extend(extra_args.iter().cloned());

    let use_setsid = find_in_path("setsid");
    let mut cmd = if let Some(setsid) = &use_setsid {
        let mut c = Command::new(setsid);
        c.arg(&plan.program).args(&plan.args);
        c
    } else {
        let mut c = Command::new(&plan.program);
        c.args(&plan.args);
        c
    };
    // Qt-приложения (Featherpad и т.п.) отдают AT-SPI-дерево только с
    // принудительно включённым мостом доступности — иначе computer_observe
    // видит лишь OCR-строки.
    cmd.env("QT_LINUX_ACCESSIBILITY_ALWAYS_ON", "1");
    cmd.env("QT_ACCESSIBILITY", "1");
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let mut child = cmd.spawn().map_err(|e| {
        format!(
            "не удалось запустить «{}» ({}): {e}",
            plan.program, plan.source
        )
    })?;
    let pid = child.id();
    std::thread::sleep(Duration::from_millis(150));
    if let Ok(Some(status)) = child.try_wait() {
        if !status.success() {
            return Err(format!(
                "«{}» завершилось сразу после запуска ({status})",
                plan.program
            ));
        }
    }

    let mut out = format!(
        "Приложение «{app}» запущено (pid {pid}, {} {}).",
        plan.program,
        plan.args.join(" ")
    );
    if let Some(needle) = wait_window.map(str::trim).filter(|s| !s.is_empty()) {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let mut found = None;
        loop {
            if let Ok(windows) = list_windows() {
                if let Some(w) = windows.into_iter().find(|w| w.matches(needle)) {
                    found = Some(w);
                    break;
                }
            }
            if Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        match found {
            Some(w) if focus => {
                let focused = focus_window(needle)?;
                out.push_str(&format!(
                    "\nОкно найдено и сфокусировано: «{}» ({}).",
                    focused.title, focused.class
                ));
            }
            Some(w) => {
                out.push_str(&format!(
                    "\nОкно найдено: «{}» ({}), id {}.",
                    w.title, w.class, w.id
                ));
            }
            None => {
                return Err(format!(
                    "приложение запущено (pid {pid}), но окно с «{needle}» не появилось за {timeout_ms} мс. Проверь window_list (возможно, окно открылось в другом приложении или долго стартует)."
                ));
            }
        }
    }
    Ok(out)
}

async fn allow(permissions: &PermissionManager, tool: &str, summary: &str, reason: &str) -> Result<(), String> {
    match permissions.request(tool, summary, reason, "computer_apps").await {
        Outcome::Granted => Ok(()),
        Outcome::Denied => Err(format!(
            "🚫 Пользователь не разрешил {summary}. Не повторяй без новой команды человека."
        )),
        Outcome::Expired => Err(format!(
            "⏳ Нет ответа на запрос «{summary}» — действие отменено."
        )),
    }
}

pub struct AppLaunchTool {
    permissions: Arc<PermissionManager>,
}

impl AppLaunchTool {
    pub fn new(permissions: Arc<PermissionManager>) -> Self {
        Self { permissions }
    }
}

#[async_trait]
impl Tool for AppLaunchTool {
    fn name(&self) -> &'static str {
        "app_launch"
    }

    fn description(&self) -> &'static str {
        "Запустить GUI-приложение: app — desktop-id (например, featherpad, \
         org.kde.kate.desktop) или имя/путь программы; args — дополнительные \
         аргументы (например, путь к файлу). С wait_window — дождаться окна с \
         подстрокой в заголовке/классе и сфокусировать его (focus=false — только \
         дождаться). Возвращает pid и найденное окно."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "app": {
                    "type": "string",
                    "description": "Desktop-id (featherpad, org.kde.kate.desktop) или имя/путь программы"
                },
                "args": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Дополнительные аргументы запуска (например, [\"/tmp/file.txt\"])"
                },
                "wait_window": {
                    "type": "string",
                    "description": "Подстрока заголовка/класса окна, появление которого ждать"
                },
                "timeout_ms": {
                    "type": "integer",
                    "description": "Сколько ждать окно, мс (500..60000, по умолчанию 10000)"
                },
                "focus": {
                    "type": "boolean",
                    "description": "Сфокусировать найденное окно (по умолчанию true)"
                }
            },
            "required": ["app"]
        })
    }

    async fn execute(&self, args: &Value) -> ToolResult {
        let Some(app) = args.get("app").and_then(|v| v.as_str()).map(str::trim) else {
            return ToolResult::error("нужен app — desktop-id или имя программы");
        };
        if app.is_empty() {
            return ToolResult::error("app пуст — укажи desktop-id или имя программы");
        }
        let extra_args: Vec<String> = match args.get("args") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(items)) => {
                let mut out = Vec::with_capacity(items.len());
                for it in items {
                    match it.as_str() {
                        Some(s) => out.push(s.to_string()),
                        None => return ToolResult::error("args должен быть массивом строк"),
                    }
                }
                out
            }
            Some(_) => return ToolResult::error("args должен быть массивом строк"),
        };
        let wait_window = match args.get("wait_window") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if !s.trim().is_empty() => Some(s.clone()),
            Some(_) => return ToolResult::error("wait_window должен быть непустой строкой"),
        };
        let timeout_ms = match args.get("timeout_ms") {
            None | Some(Value::Null) => 10_000u64,
            Some(v) => match v.as_u64() {
                Some(n) if (500..=60_000).contains(&n) => n,
                _ => return ToolResult::error("timeout_ms должен быть целым числом 500..60000"),
            },
        };
        let focus = match args.get("focus") {
            None | Some(Value::Null) => true,
            Some(Value::Bool(b)) => *b,
            Some(_) => return ToolResult::error("focus должен быть true/false"),
        };
        let summary = format!("запустить приложение «{app}»");
        if let Err(e) = allow(&self.permissions, "app_launch", &summary, "запуск GUI-приложения").await {
            return ToolResult::error(e);
        }
        let app_s = app.to_string();
        let res = tokio::task::spawn_blocking(move || {
            launch_sync(&app_s, &extra_args, wait_window.as_deref(), timeout_ms, focus)
        })
        .await;
        match res {
            Ok(Ok(text)) => ToolResult::success(text),
            Ok(Err(e)) => ToolResult::error(format!("app_launch: {e}")),
            Err(e) => ToolResult::error(format!("app_launch: {e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_desktop_exec_with_quotes_and_field_codes() {
        assert_eq!(
            parse_desktop_exec("featherpad %F"),
            vec!["featherpad".to_string()]
        );
        assert_eq!(
            parse_desktop_exec("env FOO=bar \"/opt/My App/bin/app\" --flag 'a b' %U"),
            vec![
                "env".to_string(),
                "FOO=bar".to_string(),
                "/opt/My App/bin/app".to_string(),
                "--flag".to_string(),
                "a b".to_string()
            ]
        );
        assert_eq!(
            parse_desktop_exec("prog --title=\"Hello world\" %% %u"),
            vec!["prog".to_string(), "--title=Hello world".to_string(), "%".to_string()]
        );
    }

    #[test]
    fn parses_desktop_entry_exec_only() {
        let dir = std::env::temp_dir().join(format!("heph_app_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("sample.desktop");
        std::fs::write(
            &path,
            "[Desktop Action new]\nExec=wrong\n[Desktop Entry]\nName=Sample\nExec=sample-bin --open %F\n",
        )
        .unwrap();
        assert_eq!(
            parse_desktop_file(&path).unwrap(),
            vec!["sample-bin".to_string(), "--open".to_string()]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
