//! Инструменты окон: список окон, активное окно и переключение фокуса.
//!
//! На KDE Plasma (и X11, и Wayland) используется `kdotool` поверх KWin
//! Scripting API. X11-утилиты `xdotool`/`wmctrl` слепы к Wayland-окнам
//! (Chrome, Konsole/QTerminal): `xdotool getactivewindow` возвращает
//! скрытое X11-окно без имени. Если `kdotool` недоступен — падаем на
//! `xdotool` (только для чисто-X11 сессий).
//!
//! Зачем: перед любым вводом (клик/клавиши/текст) агент должен знать,
//! какое окно активно, и уметь детерминированно сфокусировать нужное —
//! иначе ввод уходит в чужое окно (например, в терминал).
//!
//! Поиск kdotool: `$HEPHAESTUS_KDOTOOL`, затем `~/.local/bin/kdotool`,
//! затем `kdotool` в `PATH`.

use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde_json::Value;

use crate::permissions::{Outcome, PermissionManager};
use crate::tools::{Tool, ToolResult};

/// Описание окна: внутренний id (KWin uuid или X11 id), класс и заголовок.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowInfo {
    pub id: String,
    pub class: String,
    pub title: String,
}

impl WindowInfo {
    /// Подстрока в заголовке или классе, без учёта регистра.
    pub fn matches(&self, needle: &str) -> bool {
        let n = needle.trim().to_lowercase();
        if n.is_empty() {
            return false;
        }
        self.title.to_lowercase().contains(&n) || self.class.to_lowercase().contains(&n)
    }

    #[allow(dead_code)]
    pub fn describe(&self) -> String {
        format!("«{}» ({}, id {})", self.title, self.class, self.id)
    }
}

fn kdotool_path() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("HEPHAESTUS_KDOTOOL") {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let p = PathBuf::from(home).join(".local/bin/kdotool");
        if p.is_file() {
            return Some(p);
        }
    }
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|dir| dir.join("kdotool"))
            .find(|p| p.is_file())
    })
}

fn command_exists(name: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| {
            std::env::split_paths(&paths)
                .map(|dir| dir.join(name))
                .any(|p| p.is_file())
        })
        .unwrap_or(false)
}

/// Запуск внешней команды с таймаутом 4 с (на Linux — через `timeout`),
/// чтобы зависший композитор/скрипт не подвесил агента.
fn run_cmd(bin: &PathBuf, args: &[&str]) -> Result<String, String> {
    let out = if cfg!(target_os = "linux") {
        Command::new("timeout")
            .arg("4")
            .arg(bin)
            .args(args)
            .output()
    } else {
        Command::new(bin).args(args).output()
    }
    .map_err(|e| format!("не удалось запустить {}: {e}", bin.display()))?;

    if !out.status.success() {
        let code = out.status.code().unwrap_or(-1);
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let name = bin.file_name().and_then(|s| s.to_str()).unwrap_or("?");
        let msg = if code == 124 {
            format!("{name} {} не ответил за 4 с", args.join(" "))
        } else {
            format!("{name} {} завершился с ошибкой ({code}): {err}", args.join(" "))
        };
        return Err(msg);
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn run_kdotool(args: &[&str]) -> Result<String, String> {
    let bin = kdotool_path()
        .ok_or_else(|| "kdotool не найден (положи бинарник в ~/.local/bin/kdotool)".to_string())?;
    run_cmd(&bin, args)
}

fn run_xdotool(args: &[&str]) -> Result<String, String> {
    let bin = std::env::var_os("PATH")
        .and_then(|paths| {
            std::env::split_paths(&paths)
                .map(|dir| dir.join("xdotool"))
                .find(|p| p.is_file())
        })
        .ok_or_else(|| "xdotool не найден".to_string())?;
    run_cmd(&bin, args)
}

fn kdotool_list_windows() -> Result<Vec<WindowInfo>, String> {
    let ids = run_kdotool(&["search", "--name", ".*"])?;
    let mut out = Vec::new();
    for id in ids.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let title = run_kdotool(&["getwindowname", id]).unwrap_or_default();
        // Панели/рабочий стол KDE не имеют заголовка — не показываем их
        // как окна-кандидаты для фокуса.
        if title.is_empty() {
            continue;
        }
        let class = run_kdotool(&["getwindowclassname", id]).unwrap_or_default();
        out.push(WindowInfo {
            id: id.to_string(),
            class,
            title,
        });
    }
    Ok(out)
}

fn xdotool_list_windows() -> Result<Vec<WindowInfo>, String> {
    let ids = run_xdotool(&["search", "--onlyvisible", "--name", ".*"])?;
    let mut out = Vec::new();
    for id in ids.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let title = run_xdotool(&["getwindowname", id]).unwrap_or_default();
        if title.is_empty() {
            continue;
        }
        let class = run_xdotool(&["getwindowclassname", id]).unwrap_or_default();
        out.push(WindowInfo {
            id: id.to_string(),
            class,
            title,
        });
    }
    Ok(out)
}

/// Список открытых окон с непустым заголовком.
pub fn list_windows() -> Result<Vec<WindowInfo>, String> {
    if kdotool_path().is_some() {
        return kdotool_list_windows();
    }
    if command_exists("xdotool") {
        return xdotool_list_windows();
    }
    Err("нет kdotool (~/.local/bin/kdotool) и xdotool — список окон недоступен".to_string())
}

/// Текущее активное окно. Ошибка — если окно определить нельзя или у него
/// нет заголовка (признак слепого X11-фолбэка при Wayland-сессии).
pub fn active_window() -> Result<WindowInfo, String> {
    if kdotool_path().is_some() {
        let id = run_kdotool(&["getactivewindow"])?;
        let id = id.lines().next().unwrap_or("").trim().to_string();
        if id.is_empty() {
            return Err("kdotool getactivewindow вернул пустой id".to_string());
        }
        let title = run_kdotool(&["getwindowname", &id]).unwrap_or_default();
        if title.is_empty() {
            return Err(format!("активное окно {id} без заголовка"));
        }
        let class = run_kdotool(&["getwindowclassname", &id]).unwrap_or_default();
        return Ok(WindowInfo { id, class, title });
    }
    let id = run_xdotool(&["getactivewindow"])?
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .to_string();
    if id.is_empty() {
        return Err("xdotool getactivewindow вернул пустой id".to_string());
    }
    let title = run_xdotool(&["getwindowname", &id]).unwrap_or_default();
    if title.is_empty() {
        return Err(
            "активное X11-окно без имени (вероятно Wayland-окно; нужен kdotool)".to_string(),
        );
    }
    let class = run_xdotool(&["getwindowclassname", &id]).unwrap_or_default();
    Ok(WindowInfo { id, class, title })
}

/// Геометрия окна в логической сетке KDE по его id (kdotool
/// getwindowgeometry): `(x, y, width, height)`. None — если kdotool
/// недоступен или вывод не разобрался.
pub fn window_geometry_logical(id: &str) -> Option<(f64, f64, f64, f64)> {
    if kdotool_path().is_none() {
        return None;
    }
    let out = run_kdotool(&["getwindowgeometry", id]).ok()?;
    let mut x = None;
    let mut y = None;
    let mut w = None;
    let mut h = None;
    for line in out.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("Position:") {
            let mut parts = rest.split(',');
            x = parts.next().and_then(|s| s.trim().parse::<f64>().ok());
            y = parts.next().and_then(|s| s.trim().parse::<f64>().ok());
        } else if let Some(rest) = line.strip_prefix("Geometry:") {
            let mut parts = rest.trim().split('x');
            w = parts.next().and_then(|s| s.trim().parse::<f64>().ok());
            h = parts.next().and_then(|s| s.trim().parse::<f64>().ok());
        }
    }
    Some((x?, y?, w?, h?))
}

/// Логическая сетка активного экрана по KWin (`workspace.activeScreen`),
/// например 1800×1125 при физических 2880×1800 и масштабе 1.6. xcap в
/// `list_monitors` на KDE/Wayland отдаёт неточные 1807×1129, из-за чего
/// плывут и пересчёт координат ввода, и привязка AT-SPI/OCR к снимку.
pub fn logical_screen_grid() -> Option<(f64, f64)> {
    if kdotool_path().is_none() {
        return None;
    }
    let js = "let s = workspace.activeScreen; \
              if (s && s.geometry) { \
                  output_result(s.geometry.width + \"x\" + s.geometry.height); \
              }";
    let out = run_kdotool(&["kwinscript", "--inline", js]).ok()?;
    let line = out.lines().rev().find(|l| l.contains('x'))?.trim();
    let mut parts = line.split('x');
    let w = parts.next()?.trim().parse::<f64>().ok()?;
    let h = parts.next()?.trim().parse::<f64>().ok()?;
    (w > 0.0 && h > 0.0).then_some((w, h))
}

/// Позиция курсора в логической сетке рабочего стола (kdotool/KWin).
pub fn cursor_location_logical() -> Option<(i32, i32)> {
    if kdotool_path().is_none() {
        return None;
    }
    let out = run_kdotool(&["getmouselocation"]).ok()?;
    let x = out
        .split_whitespace()
        .find_map(|p| p.strip_prefix("x:"))
        .and_then(|v| v.parse::<i32>().ok())?;
    let y = out
        .split_whitespace()
        .find_map(|p| p.strip_prefix("y:"))
        .and_then(|v| v.parse::<i32>().ok())?;
    Some((x, y))
}

/// Строка для вывода computer_info / screen_capture: какое окно активно.
pub fn active_window_summary() -> String {
    match active_window() {
        Ok(w) => format!("Активное окно: «{}» ({}).", w.title, w.class),
        Err(e) => format!("Активное окно: не удалось определить ({e})."),
    }
}

fn activate_window(w: &WindowInfo) -> Result<(), String> {
    if kdotool_path().is_some() {
        run_kdotool(&["windowactivate", &w.id]).map(|_| ())
    } else {
        run_xdotool(&["windowactivate", &w.id]).map(|_| ())
    }
}

/// Сфокусировать окно, у которого заголовок или класс содержит `query`
/// (без учёта регистра). Точное совпадение заголовка/класса приоритетнее.
/// Возвращает активное окно только после ПОДТВЕРЖДЕНИЯ, что фокус перешёл.
pub fn focus_window(query: &str) -> Result<WindowInfo, String> {
    let q = query.trim();
    if q.is_empty() {
        return Err("пустой запрос окна (нужна подстрока заголовка или класса)".to_string());
    }
    let windows = list_windows()?;
    if windows.is_empty() {
        return Err("список окон пуст — нечего фокусировать".to_string());
    }
    let ql = q.to_lowercase();
    let matches: Vec<&WindowInfo> = windows.iter().filter(|w| w.matches(q)).collect();
    if matches.is_empty() {
        let titles = windows
            .iter()
            .take(12)
            .map(|w| format!("«{}» ({})", w.title, w.class))
            .collect::<Vec<_>>()
            .join("; ");
        return Err(format!(
            "окно с «{q}» в заголовке/классе не найдено. Открытые окна: {titles}"
        ));
    }
    let target = matches
        .iter()
        .find(|w| w.title.to_lowercase() == ql || w.class.to_lowercase() == ql)
        .copied()
        .unwrap_or(matches[0]);

    activate_window(target)?;

    // Ждём подтверждения фокуса (KWin применяет активацию асинхронно).
    const FOCUS_SETTLE: Duration = Duration::from_millis(300);
    let deadline = Instant::now() + Duration::from_millis(1500);
    loop {
        match active_window() {
            // KWin уже считает окно активным, но приложению (Chrome/Figma)
            // нужно время перестроить ввод: первый Ctrl+... сразу после
            // активации может потеряться (наблюдалось: Ctrl+T превратился
            // в T и включил Text tool в Figma вместо новой вкладки Chrome).
            Ok(cur) if cur.id == target.id => {
                std::thread::sleep(FOCUS_SETTLE);
                return Ok(cur);
            }
            Ok(cur) if Instant::now() >= deadline => {
                return Err(format!(
                    "окно «{}» найдено, но фокус не перешёл: активно «{}» ({})",
                    target.title, cur.title, cur.class
                ));
            }
            Err(_) if Instant::now() >= deadline => {
                return Err(format!(
                    "окно «{}» найдено, но не удалось проверить активное окно",
                    target.title
                ));
            }
            _ => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

/// `window_list` — список открытых окон и активное окно.
pub struct WindowListTool;

#[async_trait]
impl Tool for WindowListTool {
    fn name(&self) -> &'static str {
        "window_list"
    }

    fn description(&self) -> &'static str {
        "Показать активное окно и список открытых окон (id | класс | заголовок). \
         Ничего не меняет. Используй перед window_focus и computer_batch, чтобы \
         выбрать нужное окно и убедиться, куда уйдёт ввод."
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({"type": "object", "properties": {}})
    }

    async fn execute(&self, _args: &Value) -> ToolResult {
        let res = tokio::task::spawn_blocking(|| -> Result<String, String> {
            let active = active_window().ok();
            let windows = list_windows()?;
            let mut lines = Vec::new();
            match &active {
                Some(a) => lines.push(format!(
                    "Активное окно: {} | {} | {}",
                    a.id, a.class, a.title
                )),
                None => lines.push("Активное окно: не удалось определить".to_string()),
            }
            lines.push(format!("Открытые окна ({}):", windows.len()));
            for (i, w) in windows.iter().enumerate() {
                let mark = match &active {
                    Some(a) if a.id == w.id => " ← активное",
                    _ => "",
                };
                lines.push(format!("{}. {} | {} | {}{}", i + 1, w.id, w.class, w.title, mark));
            }
            Ok(lines.join("\n"))
        })
        .await;
        match res {
            Ok(Ok(text)) => ToolResult::success(text),
            Ok(Err(e)) => ToolResult::error(e),
            Err(e) => ToolResult::error(format!("window_list: {e}")),
        }
    }
}

/// `window_focus` — переключить фокус на окно по подстроке заголовка/класса.
pub struct WindowFocusTool {
    permissions: Arc<PermissionManager>,
}

impl WindowFocusTool {
    pub fn new(permissions: Arc<PermissionManager>) -> Self {
        Self { permissions }
    }
}

#[async_trait]
impl Tool for WindowFocusTool {
    fn name(&self) -> &'static str {
        "window_focus"
    }

    fn description(&self) -> &'static str {
        "Переключить фокус на окно, у которого заголовок или класс содержит подстроку \
         title (без учёта регистра; точное совпадение приоритетнее). Возвращает \
         заголовок активного окна только после подтверждения, что фокус перешёл; \
         если окна нет или фокус не сменился — ошибка со списком окон. Обязательно \
         вызывай перед вводом, если не уверен, какое окно сейчас активно."
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "title": {
                    "type": "string",
                    "description": "Подстрока заголовка или класса окна (например, уникальный фрагмент заголовка окна Figma/Chrome)"
                }
            },
            "required": ["title"]
        })
    }

    async fn execute(&self, args: &Value) -> ToolResult {
        let Some(query) = args.get("title").and_then(|v| v.as_str()).map(str::trim) else {
            return ToolResult::error("нужен title — подстрока заголовка или класса окна");
        };
        if query.is_empty() {
            return ToolResult::error("title пуст — укажи подстроку заголовка или класса окна");
        }
        let query = query.to_string();
        let summary = format!("переключить фокус на окно «{query}»");
        match self
            .permissions
            .request("window_focus", &summary, "смена активного окна", "computer_window")
            .await
        {
            Outcome::Granted => {}
            Outcome::Denied => {
                return ToolResult::error(format!(
                    "🚫 Пользователь не разрешил {summary}. Не повторяй без новой команды человека."
                ))
            }
            Outcome::Expired => {
                return ToolResult::error(format!("⏳ Нет ответа на запрос «{summary}» — действие отменено."))
            }
        }
        match tokio::task::spawn_blocking(move || focus_window(&query)).await {
            Ok(Ok(w)) => ToolResult::success(format!(
                "Фокус переключён на окно «{}» ({}). Активное окно подтверждено.",
                w.title, w.class
            )),
            Ok(Err(e)) => ToolResult::error(format!("❌ Не удалось переключить фокус: {e}")),
            Err(e) => ToolResult::error(format!("window_focus: {e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_title_or_class_case_insensitively() {
        let w = WindowInfo {
            id: "{abc}".into(),
            class: "google-chrome".into(),
            title: "Figma — сайт о себе - Google Chrome".into(),
        };
        assert!(w.matches("Figma"));
        assert!(w.matches("figma"));
        assert!(w.matches("Chrome"));
        assert!(w.matches("google-chrome"));
        assert!(!w.matches("Konsole"));
        assert!(!w.matches("   "));
    }

    #[test]
    #[ignore = "требует графическую сессию с kdotool"]
    fn live_active_window_is_detected() {
        let w = active_window().expect("активное окно должно определяться");
        assert!(!w.title.is_empty());
        assert!(!w.id.is_empty());
        let all = list_windows().expect("список окон");
        assert!(all.iter().any(|x| x.id == w.id));
    }
}
