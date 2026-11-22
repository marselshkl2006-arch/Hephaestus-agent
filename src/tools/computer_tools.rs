//! Инструменты computer use: мышь и клавиатура.
//!
//! Поверх `hephaestus-computer` (enigo). Каждое действие — маленькое и
//! явное: один клик/одна комбинация/один текст. Политика безопасности —
//! общая система разрешений:
//! - `computer_mouse` — перемещение, клики, прокрутка;
//! - `computer_keyboard` — ввод текста и горячие клавиши.
//!
//! Разрешение спрашивается один раз на категорию; ответ «всегда»
//! действует до конца сессии. Модель обязана сначала посмотреть на экран
//! (`screen_capture`), потом действовать, потом проверить результат.

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::Value;

use crate::permissions::{Outcome, PermissionManager};
use crate::tools::{Tool, ToolResult};

fn denied(what: &str) -> String {
    format!("🚫 Пользователь не разрешил {what}. Не повторяй без новой команды человека.")
}

fn expired(what: &str) -> String {
    format!("⏳ Нет ответа на запрос «{what}» — действие отменено.")
}

/// Общая проверка разрешения; `true` — можно выполнять.
async fn allow(
    permissions: &PermissionManager,
    tool: &str,
    summary: &str,
    reason: &str,
    always_key: &str,
) -> Result<(), String> {
    match permissions.request(tool, summary, reason, always_key).await {
        Outcome::Granted => Ok(()),
        Outcome::Denied => Err(denied(summary)),
        Outcome::Expired => Err(expired(summary)),
    }
}

fn join_error(e: hephaestus_computer::ComputerError) -> String {
    format!("computer use: {e}")
}

/// Пересчёт координат из сетки снимка экрана в сетку ввода enigo.
///
/// На Linux с дробным масштабированием (GNOME/Wayland) xcap отдаёт
/// ЛОГИЧЕСКИЕ пиксели (например, 1807×1129), а X11-ввод работает в
/// ФИЗИЧЕСКИХ (2880×1800). Без пересчёта клик уезжает в 1.6 раза.
/// На Windows/macOS множитель обычно 1.0 — функция ничего не меняет.
async fn to_input_coords(x: i32, y: i32) -> Result<(i32, i32), String> {
    let monitors = tokio::task::spawn_blocking(hephaestus_vision::screen::list_monitors)
        .await
        .map_err(|e| format!("координатная сетка: {e}"))?
        .map_err(|e| e.to_string())?;
    let logical = monitors
        .iter()
        .find(|m| m.primary)
        .or_else(|| monitors.first())
        .ok_or_else(|| "нет мониторов для пересчёта координат".to_string())?;
    if logical.width == 0 || logical.height == 0 {
        return Ok((x, y));
    }

    let info = tokio::task::spawn_blocking(hephaestus_computer::info)
        .await
        .map_err(|e| format!("координатная сетка: {e}"))?
        .map_err(|e| e.to_string())?;
    if info.screen_width <= 0 || info.screen_height <= 0 {
        return Ok((x, y));
    }

    let sx = info.screen_width as f64 / logical.width as f64;
    let sy = info.screen_height as f64 / logical.height as f64;
    let ix = (x as f64 * sx).round().clamp(i32::MIN as f64, i32::MAX as f64) as i32;
    let iy = (y as f64 * sy).round().clamp(i32::MIN as f64, i32::MAX as f64) as i32;
    Ok((ix, iy))
}

/// `computer_info` — размер экрана и позиция курсора.
pub struct ComputerInfoTool;

#[async_trait]
impl Tool for ComputerInfoTool {
    fn name(&self) -> &'static str {
        "computer_info"
    }

    fn description(&self) -> &'static str {
        "Размер основного экрана и текущая позиция курсора. Ничего не нажимает. \
         Используй, чтобы понять систему координат перед mouse_move/click."
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({"type": "object", "properties": {}})
    }

    async fn execute(&self, _args: &Value) -> ToolResult {
        let info = tokio::task::spawn_blocking(hephaestus_computer::info).await;
        let info = match info {
            Ok(Ok(info)) => info,
            Ok(Err(e)) => return ToolResult::error(join_error(e)),
            Err(e) => return ToolResult::error(format!("computer_info: {e}")),
        };

        // Логическая сетка снимка экрана — в ней модель видит координаты.
        let capture = tokio::task::spawn_blocking(hephaestus_vision::screen::list_monitors)
            .await
            .ok()
            .and_then(|r| r.ok())
            .and_then(|ms| {
                ms.iter()
                    .find(|m| m.primary)
                    .or_else(|| ms.first())
                    .map(|m| (m.width, m.height))
            });

        let mut text = format!(
            "Экран ввода: {}×{}; курсор: ({}, {}).\n\
             Координаты абсолютные, (0,0) — левый верхний угол.",
            info.screen_width, info.screen_height, info.mouse_x, info.mouse_y
        );
        if let Some((w, h)) = capture {
            if w > 0 && h > 0 {
                let sx = info.screen_width as f64 / w as f64;
                let sy = info.screen_height as f64 / h as f64;
                text.push_str(&format!(
                    "\nСнимок screen_capture (нативный): {w}×{h}. \
                     Бери координаты со снимка — mouse_move/mouse_click сами \
                     пересчитают их в сетку ввода (масштаб {sx:.2}×{sy:.2})."
                ));
            }
        }
        ToolResult::success(text)
    }
}

/// `mouse_move` — переместить курсор.
pub struct MouseMoveTool {
    permissions: Arc<PermissionManager>,
}

impl MouseMoveTool {
    pub fn new(permissions: Arc<PermissionManager>) -> Self {
        Self { permissions }
    }
}

#[async_trait]
impl Tool for MouseMoveTool {
    fn name(&self) -> &'static str {
        "mouse_move"
    }

    fn description(&self) -> &'static str {
        "Переместить курсор мыши в абсолютные координаты экрана. Сначала посмотри \
         на экран (screen_capture), чтобы координаты были настоящими."
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "x": {"type": "integer", "description": "Абсолютная X-координата"},
                "y": {"type": "integer", "description": "Абсолютная Y-координата"}
            },
            "required": ["x", "y"]
        })
    }

    async fn execute(&self, args: &Value) -> ToolResult {
        let (Some(x), Some(y)) = (
            args.get("x").and_then(|v| v.as_i64()),
            args.get("y").and_then(|v| v.as_i64()),
        ) else {
            return ToolResult::error("нужны целые x и y");
        };
        let (Ok(x), Ok(y)) = (i32::try_from(x), i32::try_from(y)) else {
            return ToolResult::error("x/y вне диапазона i32");
        };
        if let Err(e) = allow(
            &self.permissions,
            "mouse_move",
            &format!("переместить курсор в ({x}, {y})"),
            "управление мышью",
            "computer_mouse",
        )
        .await
        {
            return ToolResult::error(e);
        }
        let (ix, iy) = match to_input_coords(x, y).await {
            Ok(v) => v,
            Err(e) => return ToolResult::error(e),
        };
        match tokio::task::spawn_blocking(move || hephaestus_computer::move_mouse(ix, iy)).await {
            Ok(Ok(())) => {
                if (ix, iy) == (x, y) {
                    ToolResult::success(format!("Курсор перемещён в ({x}, {y})."))
                } else {
                    ToolResult::success(format!(
                        "Курсор перемещён в ({x}, {y}) по снимку (ввод: {ix}, {iy})."
                    ))
                }
            }
            Ok(Err(e)) => ToolResult::error(join_error(e)),
            Err(e) => ToolResult::error(format!("mouse_move: {e}")),
        }
    }
}

/// `mouse_click` — клик(и), опционально с перемещением.
pub struct MouseClickTool {
    permissions: Arc<PermissionManager>,
}

impl MouseClickTool {
    pub fn new(permissions: Arc<PermissionManager>) -> Self {
        Self { permissions }
    }
}

#[async_trait]
impl Tool for MouseClickTool {
    fn name(&self) -> &'static str {
        "mouse_click"
    }

    fn description(&self) -> &'static str {
        "Клик мышью: left/right/middle, count 1–5. Если переданы x и y — сначала \
         перемещает курсор. После клика сделай screen_capture, чтобы проверить результат."
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "button": {"type": "string", "enum": ["left", "right", "middle"], "description": "Кнопка (по умолчанию left)"},
                "count": {"type": "integer", "minimum": 1, "maximum": 5, "description": "Сколько кликов (по умолчанию 1)"},
                "x": {"type": "integer", "description": "Абсолютная X (необязательно)"},
                "y": {"type": "integer", "description": "Абсолютная Y (необязательно)"}
            }
        })
    }

    async fn execute(&self, args: &Value) -> ToolResult {
        let button_str = args
            .get("button")
            .and_then(|v| v.as_str())
            .unwrap_or("left")
            .to_string();
        let button = match hephaestus_computer::MouseButton::parse(&button_str) {
            Ok(b) => b,
            Err(e) => return ToolResult::error(e.to_string()),
        };
        let count = args.get("count").and_then(|v| v.as_u64()).unwrap_or(1);
        let count = u8::try_from(count).unwrap_or(0);
        if !(1..=5).contains(&count) {
            return ToolResult::error("count должен быть от 1 до 5");
        }

        let x = args.get("x").and_then(|v| v.as_i64());
        let y = args.get("y").and_then(|v| v.as_i64());
        let at = match (x, y) {
            (Some(x), Some(y)) => {
                let (Ok(x), Ok(y)) = (i32::try_from(x), i32::try_from(y)) else {
                    return ToolResult::error("x/y вне диапазона i32");
                };
                Some((x, y))
            }
            (None, None) => None,
            _ => return ToolResult::error("передай либо оба x и y, либо ни одного"),
        };

        // Координаты из снимка → сетка ввода (дробное масштабирование).
        let target_at = match at {
            Some((x, y)) => match to_input_coords(x, y).await {
                Ok(v) => Some(v),
                Err(e) => return ToolResult::error(e),
            },
            None => None,
        };

        let where_txt = at
            .map(|(x, y)| format!("в ({x}, {y})"))
            .unwrap_or_else(|| "в текущей позиции".to_string());
        if let Err(e) = allow(
            &self.permissions,
            "mouse_click",
            &format!("клик {button_str} ×{count} {where_txt}"),
            "управление мышью",
            "computer_mouse",
        )
        .await
        {
            return ToolResult::error(e);
        }

        match tokio::task::spawn_blocking(move || {
            hephaestus_computer::click(button, count, target_at)
        })
        .await
        {
            Ok(Ok(())) => ToolResult::success(format!(
                "Клик {button_str} ×{count} выполнен {where_txt}. Проверь экран."
            )),
            Ok(Err(e)) => ToolResult::error(join_error(e)),
            Err(e) => ToolResult::error(format!("mouse_click: {e}")),
        }
    }
}

/// `mouse_scroll` — прокрутка.
pub struct MouseScrollTool {
    permissions: Arc<PermissionManager>,
}

impl MouseScrollTool {
    pub fn new(permissions: Arc<PermissionManager>) -> Self {
        Self { permissions }
    }
}

#[async_trait]
impl Tool for MouseScrollTool {
    fn name(&self) -> &'static str {
        "mouse_scroll"
    }

    fn description(&self) -> &'static str {
        "Прокрутить колесо: положительное значение — вниз/вправо, отрицательное — \
         вверх/влево. Максимум ±50 за вызов."
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "amount": {"type": "integer", "description": "Величина прокрутки, ±50"},
                "horizontal": {"type": "boolean", "description": "Горизонтальная прокрутка (по умолчанию false)"}
            },
            "required": ["amount"]
        })
    }

    async fn execute(&self, args: &Value) -> ToolResult {
        let Some(amount) = args.get("amount").and_then(|v| v.as_i64()) else {
            return ToolResult::error("нужен целый amount");
        };
        let Ok(amount) = i32::try_from(amount) else {
            return ToolResult::error("amount вне диапазона i32");
        };
        let horizontal = args
            .get("horizontal")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        if let Err(e) = allow(
            &self.permissions,
            "mouse_scroll",
            &format!(
                "прокрутить {} на {amount}",
                if horizontal { "вбок" } else { "вертикально" }
            ),
            "управление мышью",
            "computer_mouse",
        )
        .await
        {
            return ToolResult::error(e);
        }

        match tokio::task::spawn_blocking(move || hephaestus_computer::scroll(amount, horizontal))
            .await
        {
            Ok(Ok(())) => ToolResult::success(format!("Прокрутка {amount} выполнена.")),
            Ok(Err(e)) => ToolResult::error(join_error(e)),
            Err(e) => ToolResult::error(format!("mouse_scroll: {e}")),
        }
    }
}

/// `type_text` — ввод текста.
pub struct TypeTextTool {
    permissions: Arc<PermissionManager>,
}

impl TypeTextTool {
    pub fn new(permissions: Arc<PermissionManager>) -> Self {
        Self { permissions }
    }
}

#[async_trait]
impl Tool for TypeTextTool {
    fn name(&self) -> &'static str {
        "type_text"
    }

    fn description(&self) -> &'static str {
        "Напечатать текст в активное окно. Поддерживает Unicode/кириллицу. \
         НЕ используй для горячих клавиш — для них press_keys. Перед вводом убедись \
         через screen_capture, что фокус в нужном поле."
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "text": {"type": "string", "description": "Текст для ввода (до 10 000 символов)"}
            },
            "required": ["text"]
        })
    }

    async fn execute(&self, args: &Value) -> ToolResult {
        let Some(text) = args.get("text").and_then(|v| v.as_str()) else {
            return ToolResult::error("нужен text");
        };
        if text.is_empty() {
            return ToolResult::error("текст пуст");
        }
        let preview: String = text.chars().take(40).collect();
        let more = if text.chars().count() > 40 { "…" } else { "" };
        if let Err(e) = allow(
            &self.permissions,
            "type_text",
            &format!("напечатать «{preview}{more}»"),
            "управление клавиатурой",
            "computer_keyboard",
        )
        .await
        {
            return ToolResult::error(e);
        }

        let text = text.to_string();
        match tokio::task::spawn_blocking(move || hephaestus_computer::type_text(&text)).await {
            Ok(Ok(())) => ToolResult::success(format!("Введён текст ({} символов).", {
                let t = args.get("text").and_then(|v| v.as_str()).unwrap_or("");
                t.chars().count()
            })),
            Ok(Err(e)) => ToolResult::error(join_error(e)),
            Err(e) => ToolResult::error(format!("type_text: {e}")),
        }
    }
}

/// `press_keys` — комбинация клавиш.
pub struct PressKeysTool {
    permissions: Arc<PermissionManager>,
}

impl PressKeysTool {
    pub fn new(permissions: Arc<PermissionManager>) -> Self {
        Self { permissions }
    }
}

#[async_trait]
impl Tool for PressKeysTool {
    fn name(&self) -> &'static str {
        "press_keys"
    }

    fn description(&self) -> &'static str {
        "Нажать комбинацию клавиш (chord): [\"ctrl\",\"shift\",\"t\"] или строкой \
         \"ctrl+shift+t\". Клавиши нажимаются по порядку, отпускаются в обратном. \
         Имена: ctrl, shift, alt, meta/win, enter, tab, esc, space, backspace, delete, \
         home, end, pgup, pgdn, up/down/left/right, f1–f12, буква/символ."
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "keys": {
                    "description": "Массив клавиш или строка через +",
                    "oneOf": [
                        {"type": "array", "items": {"type": "string"}},
                        {"type": "string"}
                    ]
                }
            },
            "required": ["keys"]
        })
    }

    async fn execute(&self, args: &Value) -> ToolResult {
        let keys: Vec<String> = match args.get("keys") {
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .collect(),
            Some(Value::String(s)) => s
                .split('+')
                .map(|p| p.trim().to_string())
                .filter(|p| !p.is_empty())
                .collect(),
            _ => return ToolResult::error("keys: нужен массив строк или строка через +"),
        };
        if keys.is_empty() {
            return ToolResult::error("keys пуст");
        }
        let combo = keys.join("+");

        if let Err(e) = allow(
            &self.permissions,
            "press_keys",
            &format!("нажать комбинацию {combo}"),
            "управление клавиатурой",
            "computer_keyboard",
        )
        .await
        {
            return ToolResult::error(e);
        }

        match tokio::task::spawn_blocking(move || hephaestus_computer::press_keys(&keys)).await {
            Ok(Ok(())) => ToolResult::success(format!("Нажата комбинация {combo}.")),
            Ok(Err(e)) => ToolResult::error(join_error(e)),
            Err(e) => ToolResult::error(format!("press_keys: {e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Живая проверка пересчёта: правый нижний угол нативного снимка
    /// должен попасть в правый нижний угол сетки ввода (допуск 2 px).
    #[tokio::test]
    #[ignore = "требует графическую сессию"]
    async fn maps_capture_corner_to_input_space() {
        let info = hephaestus_computer::info().expect("система ввода");
        let monitors = hephaestus_vision::screen::list_monitors().expect("мониторы");
        let m = monitors
            .iter()
            .find(|m| m.primary)
            .or_else(|| monitors.first())
            .expect("хотя бы один монитор");

        let (x0, y0) = to_input_coords(0, 0).await.expect("origin");
        assert_eq!((x0, y0), (0, 0));

        let (x1, y1) = to_input_coords(m.width as i32, m.height as i32)
            .await
            .expect("corner");
        println!(
            "снимок {}×{} → ввод ({x1}, {y1}) при экране {}×{}",
            m.width, m.height, info.screen_width, info.screen_height
        );
        assert!((x1 - info.screen_width).abs() <= 2);
        assert!((y1 - info.screen_height).abs() <= 2);
    }
}
