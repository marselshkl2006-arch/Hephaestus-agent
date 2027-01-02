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

use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde_json::Value;

use crate::permissions::{Outcome, PermissionManager};
use crate::tools::{window_tools, Tool, ToolResult};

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

/// Масштаб сетки нативного снимка экрана → сетка ввода enigo.
///
/// Модель видит координаты на нативном снимке `screen_capture` — на этой
/// машине это физические 2880×1800 (PNG). Enigo на KDE/Wayland принимает
/// ЛОГИЧЕСКИЕ координаты (≈1807×1129, их и показывает kdotool), а сам
/// переводит их в физические. Поэтому координату со снимка пересчитываем
/// в логическую сетку: `x_логич = x_снимка * logical_width / snap_width`
/// (здесь ≈ /1.59). Старые шаблоны в логической сетке сконвертированы в
/// пиксели нативного снимка (×1.59), так что оба варианта согласованы.
///
/// `HEPHAESTUS_ENIGO_SCALE` — аварийный ручной делитель (по умолчанию 1.0).
#[derive(Debug, Clone, Copy)]
struct CoordMap {
    sx: f64,
    sy: f64,
    extra: f64,
}

impl CoordMap {
    fn map(&self, x: i32, y: i32) -> (i32, i32) {
        let ix = ((x as f64 * self.sx) / self.extra)
            .round()
            .clamp(i32::MIN as f64, i32::MAX as f64) as i32;
        let iy = ((y as f64 * self.sy) / self.extra)
            .round()
            .clamp(i32::MIN as f64, i32::MAX as f64) as i32;
        (ix, iy)
    }
}

/// Нативная сетка снимка (кэшируется на процесс: захват кадра небыстрый,
/// а координатная сетка нужна на каждом клике/батче).
fn native_snapshot_grid() -> Result<(u32, u32), String> {
    static GRID: OnceLock<Result<(u32, u32), String>> = OnceLock::new();
    GRID.get_or_init(|| {
        hephaestus_vision::screen::native_screen_size(None).map_err(|e| e.to_string())
    })
    .clone()
}

/// Логическая сетка монитора (то, что принимает enigo на KDE/Wayland).
pub(crate) fn logical_monitor_grid(info: &hephaestus_computer::ComputerInfo) -> (f64, f64) {
    static LOGICAL: OnceLock<Option<(u32, u32)>> = OnceLock::new();
    // KWin знает точную логическую сетку (1800×1125 при scale 1.6);
    // xcap на KDE/Wayland врёт на несколько пикселей (1807×1129).
    let from_kwin = *LOGICAL.get_or_init(|| {
        if let Some((w, h)) = window_tools::logical_screen_grid() {
            return Some((w.round() as u32, h.round() as u32));
        }
        hephaestus_vision::screen::list_monitors()
            .ok()
            .and_then(|ms| {
                ms.iter()
                    .find(|m| m.primary)
                    .or_else(|| ms.first())
                    .map(|m| (m.width, m.height))
            })
            .filter(|(w, h)| *w > 0 && *h > 0)
    });
    match from_kwin {
        Some((w, h)) => (w as f64, h as f64),
        None => (info.screen_width as f64, info.screen_height as f64),
    }
}

/// Вычислить масштаб один раз (блокирующе).
fn coord_map_blocking() -> Result<Option<CoordMap>, String> {
    let info = hephaestus_computer::info().map_err(|e| e.to_string())?;
    if info.screen_width <= 0 || info.screen_height <= 0 {
        return Ok(None);
    }
    let (snap_w, snap_h) = match native_snapshot_grid() {
        Ok((w, h)) if w > 0 && h > 0 => (w as f64, h as f64),
        // Если захват недоступен — работаем в сетке ввода как есть.
        _ => (info.screen_width as f64, info.screen_height as f64),
    };
    let (logical_w, logical_h) = logical_monitor_grid(&info);
    let sx = logical_w / snap_w;
    let sy = logical_h / snap_h;
    let extra: f64 = std::env::var("HEPHAESTUS_ENIGO_SCALE")
        .ok()
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|v| *v > 0.0)
        .unwrap_or(1.0);
    Ok(Some(CoordMap { sx, sy, extra }))
}

/// Пересчёт координат из сетки снимка в сетку ввода (блокирующе).
fn to_input_coords_blocking(x: i32, y: i32) -> Result<(i32, i32), String> {
    Ok(match coord_map_blocking()? {
        Some(map) => map.map(x, y),
        None => (x, y),
    })
}

/// То же для async-инструментов: вычисления уходят в spawn_blocking.
async fn to_input_coords(x: i32, y: i32) -> Result<(i32, i32), String> {
    tokio::task::spawn_blocking(move || to_input_coords_blocking(x, y))
        .await
        .map_err(|e| format!("координатная сетка: {e}"))?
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

        // Реальная сетка нативного снимка screen_capture (в ней модель видит
        // координаты) и логическая сетка ввода enigo (kdotool/KWin).
        let capture = match native_snapshot_grid() {
            Ok((w, h)) if w > 0 && h > 0 => Some((w, h)),
            _ => None,
        };
        let (logical_w, logical_h) = logical_monitor_grid(&info);
        let cursor = crate::tools::window_tools::cursor_location_logical()
            .map(|(lx, ly)| {
                let sx = capture.map(|(w, _)| w as f64 / logical_w).unwrap_or(1.0);
                let sy = capture.map(|(_, h)| h as f64 / logical_h).unwrap_or(1.0);
                ((lx as f64 * sx).round() as i32, (ly as f64 * sy).round() as i32)
            })
            .unwrap_or((info.mouse_x, info.mouse_y));

        let mut text = format!(
            "Экран ввода: {}×{}; курсор на снимке: ({}, {}).\n\
             Координаты абсолютные, (0,0) — левый верхний угол.",
            info.screen_width, info.screen_height, cursor.0, cursor.1
        );
        if let Some((w, h)) = capture {
            if w > 0 && h > 0 {
                let sx = logical_w / w as f64;
                let sy = logical_h / h as f64;
                text.push_str(&format!(
                    "\nСнимок screen_capture (нативный): {w}×{h}. \
                     Логическая сетка ввода: {}×{}. Координаты со снимка \
                     передавай в mouse_move/mouse_click/computer_batch напрямую — \
                     инструменты сами пересчитают их в логическую сетку \
                     (масштаб {sx:.2}×{sy:.2}).",
                    logical_w as u32, logical_h as u32
                ));
            }
        }
        // Какое окно реально получит ввод — без этого агент не видел, куда
        // уйдут клики/текст (ввод мог уйти в терминал при потерянном фокусе).
        let window_line = tokio::task::spawn_blocking(
            crate::tools::window_tools::active_window_summary,
        )
        .await
        .unwrap_or_else(|_| "Активное окно: не удалось определить.".to_string());
        text.push('\n');
        text.push_str(&window_line);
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

/// Максимум шагов в одном батче.
const BATCH_MAX_STEPS: usize = 200;
/// Максимальная пауза после шага и для `wait`.
const BATCH_MAX_DELAY_MS: u64 = 2_000;
/// Пауза после шага по умолчанию.
const BATCH_DEFAULT_DELAY_MS: u64 = 80;

/// Одно действие батча (после валидации).
#[derive(Debug, Clone)]
enum BatchAction {
    Click {
        x: Option<i32>,
        y: Option<i32>,
        button: hephaestus_computer::MouseButton,
        count: u8,
    },
    Move {
        x: i32,
        y: i32,
    },
    Press {
        keys: Vec<String>,
    },
    KeyDown {
        keys: Vec<String>,
    },
    KeyUp {
        keys: Vec<String>,
    },
    Drag {
        from_x: i32,
        from_y: i32,
        to_x: i32,
        to_y: i32,
        button: hephaestus_computer::MouseButton,
        duration_ms: u64,
    },
    Type {
        text: String,
    },
    Scroll {
        amount: i32,
        horizontal: bool,
    },
    Wait {
        ms: u64,
    },
    WaitForChange {
        timeout_ms: u64,
        min_change_percent: f64,
    },
    WaitForIdle {
        timeout_ms: u64,
        stable_ms: u64,
        tolerance_percent: f64,
    },
    Focus {
        title: String,
    },
}

impl BatchAction {
    fn label(&self) -> String {
        match self {
            Self::Click { x, y, button, count } => {
                let btn = match button {
                    hephaestus_computer::MouseButton::Left => "left",
                    hephaestus_computer::MouseButton::Right => "right",
                    hephaestus_computer::MouseButton::Middle => "middle",
                };
                match (x, y) {
                    (Some(x), Some(y)) => format!("клик {btn} ×{count} в ({x}, {y})"),
                    _ => format!("клик {btn} ×{count} в текущей позиции"),
                }
            }
            Self::Move { x, y } => format!("курсор в ({x}, {y})"),
            Self::Press { keys } => format!("клавиши {}", keys.join("+")),
            Self::KeyDown { keys } => format!("удержать {}", keys.join("+")),
            Self::KeyUp { keys } => format!("отпустить {}", keys.join("+")),
            Self::Drag {
                from_x,
                from_y,
                to_x,
                to_y,
                button,
                duration_ms,
            } => {
                let btn = match button {
                    hephaestus_computer::MouseButton::Left => "left",
                    hephaestus_computer::MouseButton::Right => "right",
                    hephaestus_computer::MouseButton::Middle => "middle",
                };
                format!(
                    "перетащить {btn} ({from_x}, {from_y})→({to_x}, {to_y}) за {duration_ms} мс"
                )
            }
            Self::Type { text } => {
                let total = text.chars().count();
                let preview: String = text
                    .chars()
                    .take(30)
                    .map(|c| if c == '\n' { ' ' } else { c })
                    .collect();
                let more = if total > 30 { "…" } else { "" };
                format!("текст «{preview}{more}» ({total} симв.)")
            }
            Self::Scroll { amount, horizontal } => {
                if *horizontal {
                    format!("прокрутка {amount} вбок")
                } else {
                    format!("прокрутка {amount}")
                }
            }
            Self::Wait { ms } => format!("пауза {ms} мс"),
            Self::WaitForChange {
                timeout_ms,
                min_change_percent,
            } => format!(
                "ждать изменения экрана до {timeout_ms} мс (≥{min_change_percent}% пикселей)"
            ),
            Self::WaitForIdle {
                timeout_ms,
                stable_ms,
                tolerance_percent,
            } => format!(
                "ждать стабилизации экрана до {timeout_ms} мс (стабильно {stable_ms} мс, допуск {tolerance_percent}%)"
            ),
            Self::Focus { title } => format!("фокус на окно «{title}»"),
        }
    }
}

#[derive(Debug, Clone)]
struct BatchStep {
    action: BatchAction,
    delay_ms: Option<u64>,
}

/// Полностью провалидированный план батча. Валидация ВСЕХ шагов идёт до
/// выполнения первого действия: опечатка в шаге 15 не оставит экран
/// наполовину изменённым.
#[derive(Debug, Clone)]
struct BatchSpec {
    steps: Vec<BatchStep>,
    expect_window: String,
    keep_focus: bool,
    focus_first: bool,
    delay_ms: u64,
}

fn step_err(n: usize, msg: impl std::fmt::Display) -> String {
    format!("шаг {n}: {msg}")
}

fn parse_i32_field(
    step: &serde_json::Map<String, Value>,
    n: usize,
    field: &str,
) -> Result<Option<i32>, String> {
    match step.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let raw = v
                .as_i64()
                .ok_or_else(|| step_err(n, format!("{field} должен быть целым числом")))?;
            let val = i32::try_from(raw)
                .map_err(|_| step_err(n, format!("{field}={raw} вне диапазона i32")))?;
            Ok(Some(val))
        }
    }
}

fn parse_keys_field(
    step: &serde_json::Map<String, Value>,
    n: usize,
    action: &str,
) -> Result<Vec<String>, String> {
    let keys: Vec<String> = match step.get("keys") {
        // Массив может содержать как отдельные клавиши ["ctrl","a"], так и
        // готовые аккорды ["ctrl+a"] — модель часто пишет второе.
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|v| v.as_str())
            .flat_map(|s| s.split('+'))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        Some(Value::String(s)) => s
            .split('+')
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty())
            .collect(),
        _ => {
            return Err(step_err(
                n,
                format!("{action}: keys — массив строк или строка через +"),
            ))
        }
    };
    if keys.is_empty() {
        return Err(step_err(n, format!("{action}: keys пуст")));
    }
    if keys.len() > 5 {
        return Err(step_err(
            n,
            format!("{action}: не больше 5 клавиш в комбинации"),
        ));
    }
    for k in &keys {
        hephaestus_computer::parse_key(k)
            .map_err(|e| step_err(n, format!("{action}: {e}")))?;
    }
    Ok(keys)
}

/// Каноническое имя клавиши для проверки баланса key_down/key_up.
fn canonical_key_name(name: &str) -> String {
    match name.trim().to_lowercase().as_str() {
        "ctrl" | "control" | "ctl" => "ctrl".to_string(),
        "shift" => "shift".to_string(),
        "alt" | "option" | "opt" => "alt".to_string(),
        "meta" | "win" | "super" | "cmd" | "command" => "meta".to_string(),
        "enter" | "return" => "enter".to_string(),
        "esc" | "escape" => "esc".to_string(),
        "space" | "пробел" => "space".to_string(),
        "backspace" | "bs" => "backspace".to_string(),
        "delete" | "del" => "delete".to_string(),
        other => other.to_string(),
    }
}

fn parse_action(n: usize, step: &serde_json::Map<String, Value>) -> Result<BatchAction, String> {
    let action = step
        .get("action")
        .and_then(|v| v.as_str())
        .ok_or_else(|| step_err(n, "нужно поле action (строка)"))?
        .trim()
        .to_lowercase();

    match action.as_str() {
        "click" => {
            let x = parse_i32_field(step, n, "x")?;
            let y = parse_i32_field(step, n, "y")?;
            if x.is_some() != y.is_some() {
                return Err(step_err(n, "click: передай либо оба x и y, либо ни одного"));
            }
            let button = match step.get("button").and_then(|v| v.as_str()) {
                Some(b) => hephaestus_computer::MouseButton::parse(b)
                    .map_err(|e| step_err(n, format!("click: {e}")))?,
                None => hephaestus_computer::MouseButton::Left,
            };
            let count = match step.get("count") {
                None | Some(Value::Null) => 1,
                Some(v) => {
                    let c = v
                        .as_u64()
                        .ok_or_else(|| step_err(n, "click: count должен быть целым 1–5"))?;
                    if !(1..=5).contains(&c) {
                        return Err(step_err(n, "click: count должен быть от 1 до 5"));
                    }
                    c as u8
                }
            };
            Ok(BatchAction::Click { x, y, button, count })
        }
        "move" => {
            let x = parse_i32_field(step, n, "x")?
                .ok_or_else(|| step_err(n, "move: нужно поле x"))?;
            let y = parse_i32_field(step, n, "y")?
                .ok_or_else(|| step_err(n, "move: нужно поле y"))?;
            Ok(BatchAction::Move { x, y })
        }
        "press" => {
            let keys = parse_keys_field(step, n, "press")?;
            Ok(BatchAction::Press { keys })
        }
        "key_down" => {
            let keys = parse_keys_field(step, n, "key_down")?;
            Ok(BatchAction::KeyDown { keys })
        }
        "key_up" => {
            let keys = parse_keys_field(step, n, "key_up")?;
            Ok(BatchAction::KeyUp { keys })
        }
        "drag" => {
            let from_x = parse_i32_field(step, n, "x")?
                .ok_or_else(|| step_err(n, "drag: нужно поле x (начальная точка)"))?;
            let from_y = parse_i32_field(step, n, "y")?
                .ok_or_else(|| step_err(n, "drag: нужно поле y (начальная точка)"))?;
            let to_x = parse_i32_field(step, n, "to_x")?
                .ok_or_else(|| step_err(n, "drag: нужно поле to_x (конечная точка)"))?;
            let to_y = parse_i32_field(step, n, "to_y")?
                .ok_or_else(|| step_err(n, "drag: нужно поле to_y (конечная точка)"))?;
            if from_x == to_x && from_y == to_y {
                return Err(step_err(n, "drag: начальная и конечная точки совпадают"));
            }
            let button = match step.get("button").and_then(|v| v.as_str()) {
                Some(b) => hephaestus_computer::MouseButton::parse(b)
                    .map_err(|e| step_err(n, format!("drag: {e}")))?,
                None => hephaestus_computer::MouseButton::Left,
            };
            let duration_ms = match step.get("duration_ms") {
                None | Some(Value::Null) => 400,
                Some(v) => {
                    let d = v
                        .as_u64()
                        .ok_or_else(|| step_err(n, "drag: duration_ms должен быть целым 50–10000"))?;
                    if !(50..=10_000).contains(&d) {
                        return Err(step_err(
                            n,
                            "drag: duration_ms должен быть от 50 до 10000",
                        ));
                    }
                    d
                }
            };
            Ok(BatchAction::Drag {
                from_x,
                from_y,
                to_x,
                to_y,
                button,
                duration_ms,
            })
        }
        "type" => {
            let text = step
                .get("text")
                .and_then(|v| v.as_str())
                .ok_or_else(|| step_err(n, "type: нужно поле text (строка)"))?;
            if text.is_empty() {
                return Err(step_err(n, "type: текст пуст"));
            }
            if text.chars().count() > 10_000 {
                return Err(step_err(
                    n,
                    "type: текст длиннее 10 000 символов — разбей на шаги",
                ));
            }
            if text.contains('\0') {
                return Err(step_err(n, "type: текст содержит NUL"));
            }
            Ok(BatchAction::Type { text: text.to_string() })
        }
        "scroll" => {
            let raw = step
                .get("amount")
                .and_then(|v| v.as_i64())
                .ok_or_else(|| step_err(n, "scroll: нужно целое поле amount"))?;
            let amount = i32::try_from(raw)
                .map_err(|_| step_err(n, "scroll: amount вне диапазона i32"))?;
            if amount == 0 || amount.abs() > 50 {
                return Err(step_err(n, "scroll: amount должен быть ненулевым, ±50"));
            }
            let horizontal = match step.get("horizontal") {
                Some(Value::Bool(b)) => *b,
                None | Some(Value::Null) => false,
                Some(_) => return Err(step_err(n, "scroll: horizontal должен быть true/false")),
            };
            Ok(BatchAction::Scroll { amount, horizontal })
        }
        "wait" => {
            let ms = step
                .get("ms")
                .and_then(|v| v.as_u64())
                .ok_or_else(|| step_err(n, "wait: нужно целое поле ms (1–10000)"))?;
            if !(1..=10_000).contains(&ms) {
                return Err(step_err(n, "wait: ms должен быть от 1 до 10000"));
            }
            Ok(BatchAction::Wait { ms })
        }
        "wait_for_change" => {
            let timeout_ms = match step.get("timeout_ms") {
                None | Some(Value::Null) => 3000,
                Some(v) => {
                    let t = v.as_u64().ok_or_else(|| {
                        step_err(n, "wait_for_change: timeout_ms должен быть целым 100–15000")
                    })?;
                    if !(100..=15_000).contains(&t) {
                        return Err(step_err(
                            n,
                            "wait_for_change: timeout_ms должен быть от 100 до 15000",
                        ));
                    }
                    t
                }
            };
            let min_change_percent = match step.get("min_change_percent") {
                None | Some(Value::Null) => 0.2,
                Some(v) => {
                    let p = v.as_f64().ok_or_else(|| {
                        step_err(
                            n,
                            "wait_for_change: min_change_percent должен быть числом 0.01–50",
                        )
                    })?;
                    if !(0.01..=50.0).contains(&p) {
                        return Err(step_err(
                            n,
                            "wait_for_change: min_change_percent должен быть от 0.01 до 50",
                        ));
                    }
                    p
                }
            };
            Ok(BatchAction::WaitForChange {
                timeout_ms,
                min_change_percent,
            })
        }
        "wait_for_idle" => {
            let timeout_ms = match step.get("timeout_ms") {
                None | Some(Value::Null) => 5000,
                Some(v) => {
                    let t = v.as_u64().ok_or_else(|| {
                        step_err(n, "wait_for_idle: timeout_ms должен быть целым 100–15000")
                    })?;
                    if !(100..=15_000).contains(&t) {
                        return Err(step_err(
                            n,
                            "wait_for_idle: timeout_ms должен быть от 100 до 15000",
                        ));
                    }
                    t
                }
            };
            let stable_ms = match step.get("stable_ms") {
                None | Some(Value::Null) => 400,
                Some(v) => {
                    let s = v.as_u64().ok_or_else(|| {
                        step_err(n, "wait_for_idle: stable_ms должен быть целым 50–5000")
                    })?;
                    if !(50..=5000).contains(&s) {
                        return Err(step_err(
                            n,
                            "wait_for_idle: stable_ms должен быть от 50 до 5000",
                        ));
                    }
                    s
                }
            };
            if stable_ms >= timeout_ms {
                return Err(step_err(
                    n,
                    format!(
                        "wait_for_idle: stable_ms ({stable_ms}) должен быть меньше timeout_ms ({timeout_ms})"
                    ),
                ));
            }
            let tolerance_percent = match step.get("tolerance_percent") {
                None | Some(Value::Null) => 0.1,
                Some(v) => {
                    let p = v.as_f64().ok_or_else(|| {
                        step_err(
                            n,
                            "wait_for_idle: tolerance_percent должен быть числом 0–10",
                        )
                    })?;
                    if !(0.0..=10.0).contains(&p) {
                        return Err(step_err(
                            n,
                            "wait_for_idle: tolerance_percent должен быть от 0 до 10",
                        ));
                    }
                    p
                }
            };
            Ok(BatchAction::WaitForIdle {
                timeout_ms,
                stable_ms,
                tolerance_percent,
            })
        }
        "focus" => {
            let title = step
                .get("title")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| step_err(n, "focus: нужно непустое поле title"))?;
            Ok(BatchAction::Focus { title: title.to_string() })
        }
        other => Err(step_err(
            n,
            format!(
                "неизвестное действие «{other}» (допустимо: click, move, press, key_down, key_up, drag, type, scroll, wait, wait_for_change, wait_for_idle, focus)"
            ),
        )),
    }
}

/// Разобрать `steps`, пришедший строкой: чистый JSON-массив, массив в
/// markdown-обёртке ```json ... ```, JSON внутри текста или массив с
/// типичными огрехами модели (лишняя `]` в конце, висячая запятая).
/// Ошибка — только если массив так и не найден.
fn decode_steps_string(raw: &str) -> Result<Value, String> {
    fn try_parse(text: &str) -> Option<Value> {
        let trimmed = text.trim();
        if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
            return Some(v);
        }
        // Первый сбалансированный `[...]` (строки и экранирование учтены):
        // спасает от хвостов вроде "...]]" или приписок после массива.
        let bytes = trimmed.as_bytes();
        let start = trimmed.find('[')?;
        let mut depth = 0usize;
        let mut in_str = false;
        let mut escape = false;
        for (i, &b) in bytes.iter().enumerate().skip(start) {
            if in_str {
                if escape {
                    escape = false;
                } else if b == b'\\' {
                    escape = true;
                } else if b == b'"' {
                    in_str = false;
                }
                continue;
            }
            match b {
                b'"' => in_str = true,
                b'[' | b'{' => depth += 1,
                b']' | b'}' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        let candidate = &trimmed[start..=i];
                        if let Ok(v) = serde_json::from_str::<Value>(candidate) {
                            return Some(v);
                        }
                        // Висячие запятые перед ] или } — типичная огрехa LLM.
                        let repaired = remove_trailing_commas(candidate);
                        if let Ok(v) = serde_json::from_str::<Value>(&repaired) {
                            return Some(v);
                        }
                        return None;
                    }
                }
                _ => {}
            }
        }
        None
    }

    let trimmed = raw.trim();
    let unfenced = trimmed
        .strip_prefix("```json")
        .or_else(|| trimmed.strip_prefix("```"))
        .unwrap_or(trimmed)
        .trim();
    let unfenced = unfenced.strip_suffix("```").unwrap_or(unfenced).trim();
    for candidate in [trimmed, unfenced] {
        if let Some(v) = try_parse(candidate) {
            return match v {
                // Модель могла завернуть объект {"steps": [...]} внутрь строки.
                Value::Object(ref o) if o.get("steps").map(|s| s.is_array()).unwrap_or(false) => {
                    Ok(o["steps"].clone())
                }
                other => Ok(other),
            };
        }
    }
    Err("нужно поле steps — массив шагов (строку не удалось разобрать как JSON-массив)".to_string())
}

/// Удалить запятые, за которыми (через пробелы/переводы строк) сразу идёт
/// закрывающая `]` или `}` — вне строковых литералов.
fn remove_trailing_commas(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut in_str = false;
    let mut escape = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if in_str {
            out.push(c);
            if escape {
                escape = false;
            } else if c == '\\' {
                escape = true;
            } else if c == '"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if c == '"' {
            in_str = true;
            out.push(c);
            i += 1;
            continue;
        }
        if c == ',' {
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            if j < chars.len() && (chars[j] == ']' || chars[j] == '}') {
                i += 1; // пропускаем запятую
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

fn parse_batch(args: &Value) -> Result<BatchSpec, String> {
    let obj = args
        .as_object()
        .ok_or_else(|| "аргументы должны быть JSON-объектом".to_string())?;
    // Модель иногда присылает steps JSON-строкой вместо массива. Это
    // неоднозначности не создаёт — мягко разбираем строку как JSON-массив
    // (в т.ч. в ```-обёртке), чтобы не терять весь батч из-за формата.
    let decoded: Value;
    let steps_val: &Value = match obj.get("steps") {
        Some(Value::String(s)) => {
            decoded = decode_steps_string(s)?;
            &decoded
        }
        Some(v) => v,
        None => return Err("нужно поле steps — массив шагов".to_string()),
    };
    let arr = steps_val
        .as_array()
        .ok_or_else(|| "нужно поле steps — массив шагов".to_string())?;
    if arr.is_empty() {
        return Err("steps пуст — нужен хотя бы один шаг".to_string());
    }
    if arr.len() > BATCH_MAX_STEPS {
        return Err(format!(
            "слишком много шагов: {} (максимум {BATCH_MAX_STEPS})",
            arr.len()
        ));
    }

    let mut steps = Vec::with_capacity(arr.len());
    for (i, sv) in arr.iter().enumerate() {
        let n = i + 1;
        let step = sv
            .as_object()
            .ok_or_else(|| step_err(n, "шаг должен быть JSON-объектом"))?;
        let action = parse_action(n, step)?;
        let delay_ms = match step.get("delay_ms") {
            None | Some(Value::Null) => None,
            Some(v) => {
                let d = v
                    .as_u64()
                    .ok_or_else(|| step_err(n, "delay_ms должен быть целым 0–2000"))?;
                if d > BATCH_MAX_DELAY_MS {
                    return Err(step_err(
                        n,
                        format!("delay_ms={d} больше {BATCH_MAX_DELAY_MS}"),
                    ));
                }
                Some(d)
            }
        };
        steps.push(BatchStep { action, delay_ms });
    }

    // Удержания клавиш (key_down/key_up) должны быть сбалансированы внутри
    // одного батча: иначе при ошибке/остановке клавиша останется зажатой
    // в системе и сломает последующий ввод. Проверяем до выполнения.
    {
        let mut held: Vec<String> = Vec::new();
        for (i, s) in steps.iter().enumerate() {
            let n = i + 1;
            match &s.action {
                BatchAction::KeyDown { keys } => {
                    for k in keys {
                        let c = canonical_key_name(k);
                        if held.contains(&c) {
                            return Err(step_err(
                                n,
                                format!("key_down: клавиша «{c}» уже удерживается"),
                            ));
                        }
                        held.push(c);
                    }
                }
                BatchAction::KeyUp { keys } => {
                    let canon: Vec<String> = keys.iter().map(|k| canonical_key_name(k)).collect();
                    // Дубликаты в одном key_up бессмысленны.
                    for (j, c) in canon.iter().enumerate() {
                        if canon[..j].contains(c) {
                            return Err(step_err(
                                n,
                                format!("key_up: клавиша «{c}» указана дважды"),
                            ));
                        }
                        let pos = held.iter().position(|h| h == c).ok_or_else(|| {
                            step_err(n, format!("key_up: клавиша «{c}» не была нажата key_down"))
                        })?;
                        held.remove(pos);
                    }
                }
                _ => {}
            }
        }
        if !held.is_empty() {
            return Err(format!(
                "key_down без парного key_up в батче: {} (удержание должно быть сбалансировано внутри одного батча)",
                held.join(", ")
            ));
        }
    }

    // Окно ОБЯЗАТЕЛЬНО: батч без привязки к активному окну мог бы
    // отправить ввод в первое попавшееся (терминал/чужое окно). Модель
    // всегда может узнать окно через window_list или computer_info.
    let expect_window = match obj.get("expect_window") {
        Some(Value::String(s)) => {
            let t = s.trim().to_string();
            if t.is_empty() { None } else { Some(t) }
        }
        _ => None,
    }
    .ok_or_else(|| {
        "нужно непустое поле expect_window — подстрока заголовка или класса окна, \
         в котором работать (узнай активное окно через window_list/computer_info)"
            .to_string()
    })?;
    let keep_focus = match obj.get("keep_focus") {
        None | Some(Value::Null) => true,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err("keep_focus должен быть true/false".to_string()),
    };
    let focus_first = match obj.get("focus_first") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err("focus_first должен быть true/false".to_string()),
    };
    let delay_ms = match obj.get("delay_ms") {
        None | Some(Value::Null) => BATCH_DEFAULT_DELAY_MS,
        Some(v) => {
            let d = v
                .as_u64()
                .ok_or_else(|| "delay_ms должен быть целым 0–2000".to_string())?;
            if d > BATCH_MAX_DELAY_MS {
                return Err(format!("delay_ms={d} больше {BATCH_MAX_DELAY_MS}"));
            }
            d
        }
    };

    Ok(BatchSpec {
        steps,
        expect_window,
        keep_focus,
        focus_first,
        delay_ms,
    })
}

fn summarize_counts(steps: &[BatchStep]) -> String {
    let mut counts: [(&str, usize); 11] = [
        ("клики", 0),
        ("перемещения", 0),
        ("клавиши", 0),
        ("удержания", 0),
        ("перетаскивания", 0),
        ("текст", 0),
        ("прокрутка", 0),
        ("паузы", 0),
        ("ожидание изменения", 0),
        ("ожидание стабилизации", 0),
        ("фокус", 0),
    ];
    for s in steps {
        let idx = match s.action {
            BatchAction::Click { .. } => 0,
            BatchAction::Move { .. } => 1,
            BatchAction::Press { .. } => 2,
            BatchAction::KeyDown { .. } | BatchAction::KeyUp { .. } => 3,
            BatchAction::Drag { .. } => 4,
            BatchAction::Type { .. } => 5,
            BatchAction::Scroll { .. } => 6,
            BatchAction::Wait { .. } => 7,
            BatchAction::WaitForChange { .. } => 8,
            BatchAction::WaitForIdle { .. } => 9,
            BatchAction::Focus { .. } => 10,
        };
        counts[idx].1 += 1;
    }
    counts
        .iter()
        .filter(|(_, n)| *n > 0)
        .map(|(name, n)| format!("{name}×{n}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Что считается «нужным окном» во время батча.
#[derive(Debug, Clone)]
enum ExpectedWindow {
    /// Подстрока заголовка/класса (ожидание из expect_window).
    Pattern(String),
    /// Конкретное окно, выбранное шагом focus.
    ExactId { id: String, title: String },
}

impl ExpectedWindow {
    fn matches(&self, w: &window_tools::WindowInfo) -> bool {
        match self {
            Self::Pattern(p) => w.matches(p),
            Self::ExactId { id, .. } => &w.id == id,
        }
    }

    fn describe(&self) -> String {
        match self {
            Self::Pattern(p) => format!("окно с «{p}» в заголовке/классе"),
            Self::ExactId { title, .. } => format!("окно «{title}»"),
        }
    }
}

fn current_window_text() -> String {
    match window_tools::active_window() {
        Ok(w) => format!("«{}» ({})", w.title, w.class),
        Err(e) => format!("не удалось определить ({e})"),
    }
}

/// Ширина уменьшенного кадра для сравнения «экран изменился/стабилен»:
/// 960 px быстрее снимается и сравнивается, шум сглаживается, мелкие
/// изменения UI (диалог, поле, текст) остаются заметными.
const WAIT_FRAME_WIDTH: u32 = 960;
/// Допуск по каналу R/G/B (0–255) при сравнении кадров: отсекает
/// компрессионный/антиалиасинговый шум, но не реальные изменения UI.
const WAIT_CHANNEL_TOLERANCE: u8 = 24;
/// Интервал опроса экрана в wait-действиях, мс.
const WAIT_POLL_MS: u64 = 100;

/// Результат одного шага батча: новое активное окно (после `focus`) и/или
/// пояснение для журнала (wait_for_change / wait_for_idle).
struct StepOutcome {
    window: Option<window_tools::WindowInfo>,
    detail: Option<String>,
}

impl StepOutcome {
    fn none() -> Self {
        Self {
            window: None,
            detail: None,
        }
    }
}

fn capture_wait_frame() -> Result<hephaestus_vision::RgbaFrame, String> {
    hephaestus_vision::screen::capture_screen_rgba(None, WAIT_FRAME_WIDTH)
        .map_err(|e| format!("снимок экрана для ожидания: {e}"))
}

/// Ждать, пока экран изменится относительно `baseline` не меньше чем на
/// `min_change_percent` процентов пикселей. При срабатывании обновляет
/// baseline на новый кадр (следующий wait_for_change в этом же батче будет
/// ждать уже следующего изменения). При таймауте — ошибка с диагностикой.
fn wait_for_change(
    baseline: &mut Option<hephaestus_vision::RgbaFrame>,
    timeout_ms: u64,
    min_change_percent: f64,
) -> Result<String, String> {
    let base = baseline
        .clone()
        .ok_or_else(|| "wait_for_change: базовый кадр не снят".to_string())?;
    let threshold = (min_change_percent / 100.0).clamp(0.0, 1.0);
    let started = Instant::now();
    let mut last_fraction = 0.0f64;
    let mut frames = 0u32;
    loop {
        let cur = capture_wait_frame()?;
        frames += 1;
        let frac = base.changed_fraction(&cur, WAIT_CHANNEL_TOLERANCE);
        last_fraction = last_fraction.max(frac);
        if frac >= threshold {
            let elapsed = started.elapsed().as_millis();
            *baseline = Some(cur);
            return Ok(format!(
                "экран изменился на {:.2}% пикселей (порог {min_change_percent:.2}%) за {elapsed} мс, кадров {frames}",
                frac * 100.0
            ));
        }
        let elapsed = started.elapsed().as_millis() as u64;
        if elapsed >= timeout_ms {
            break;
        }
        let remain = timeout_ms - elapsed;
        std::thread::sleep(Duration::from_millis(WAIT_POLL_MS.min(remain)));
    }
    Err(format!(
        "экран НЕ изменился за {timeout_ms} мс: максимальное отличие от базового кадра {:.2}% пикселей (порог {min_change_percent:.2}%, кадров {frames}). Проверь, сработало ли предыдущее действие (окно/фокус), или увеличь timeout_ms",
        last_fraction * 100.0
    ))
}

/// Ждать, пока экран перестанет меняться: изменение между соседними
/// кадрами ≤ `tolerance_percent` процентов пикселей дольше `stable_ms`.
/// Baseline обновляется на последний кадр.
fn wait_for_idle(
    baseline: &mut Option<hephaestus_vision::RgbaFrame>,
    timeout_ms: u64,
    stable_ms: u64,
    tolerance_percent: f64,
) -> Result<String, String> {
    let threshold = (tolerance_percent / 100.0).clamp(0.0, 1.0);
    let started = Instant::now();
    let mut prev = capture_wait_frame()?;
    let mut stable_since = Instant::now();
    let mut frames = 1u32;
    let mut last_frac = 0.0f64;
    loop {
        let elapsed = started.elapsed().as_millis() as u64;
        if elapsed >= timeout_ms {
            break;
        }
        let remain = timeout_ms - elapsed;
        std::thread::sleep(Duration::from_millis(WAIT_POLL_MS.min(remain)));
        let cur = capture_wait_frame()?;
        frames += 1;
        let frac = prev.changed_fraction(&cur, WAIT_CHANNEL_TOLERANCE);
        last_frac = frac;
        if frac <= threshold {
            if stable_since.elapsed().as_millis() as u64 >= stable_ms {
                let elapsed = started.elapsed().as_millis();
                *baseline = Some(cur);
                return Ok(format!(
                    "экран стабилен {stable_ms} мс (последнее изменение {:.2}% пикселей, допуск {tolerance_percent:.2}%) — всего {elapsed} мс, кадров {frames}",
                    frac * 100.0
                ));
            }
        } else {
            stable_since = Instant::now();
        }
        prev = cur;
    }
    Err(format!(
        "экран НЕ стабилизировался за {timeout_ms} мс: последнее изменение между кадрами {:.2}% пикселей (допуск {tolerance_percent:.2}%, требуется стабильность {stable_ms} мс, кадров {frames}). Приложение всё ещё меняет картинку (анимация/загрузка) — подожди ещё или проверь состояние",
        last_frac * 100.0
    ))
}

fn execute_batch_step(
    action: &BatchAction,
    coord_map: Option<&CoordMap>,
    wait_baseline: &mut Option<hephaestus_vision::RgbaFrame>,
) -> Result<StepOutcome, String> {
    match action {
        BatchAction::Click { x, y, button, count } => {
            let at = match (x, y) {
                (Some(x), Some(y)) => Some(match coord_map {
                    Some(m) => m.map(*x, *y),
                    None => (*x, *y),
                }),
                _ => None,
            };
            hephaestus_computer::click(*button, *count, at).map_err(join_error)?;
            Ok(StepOutcome::none())
        }
        BatchAction::Move { x, y } => {
            let (ix, iy) = match coord_map {
                Some(m) => m.map(*x, *y),
                None => (*x, *y),
            };
            hephaestus_computer::move_mouse(ix, iy).map_err(join_error)?;
            Ok(StepOutcome::none())
        }
        BatchAction::Press { keys } => {
            hephaestus_computer::press_keys(keys).map_err(join_error)?;
            Ok(StepOutcome::none())
        }
        BatchAction::KeyDown { keys } => {
            hephaestus_computer::key_down(keys).map_err(join_error)?;
            Ok(StepOutcome::none())
        }
        BatchAction::KeyUp { keys } => {
            hephaestus_computer::key_up(keys).map_err(join_error)?;
            Ok(StepOutcome::none())
        }
        BatchAction::Drag {
            from_x,
            from_y,
            to_x,
            to_y,
            button,
            duration_ms,
        } => {
            let (fx, fy) = match coord_map {
                Some(m) => m.map(*from_x, *from_y),
                None => (*from_x, *from_y),
            };
            let (tx, ty) = match coord_map {
                Some(m) => m.map(*to_x, *to_y),
                None => (*to_x, *to_y),
            };
            hephaestus_computer::drag(*button, (fx, fy), (tx, ty), *duration_ms)
                .map_err(join_error)?;
            Ok(StepOutcome::none())
        }
        BatchAction::Type { text } => {
            hephaestus_computer::type_text(text).map_err(join_error)?;
            Ok(StepOutcome::none())
        }
        BatchAction::Scroll { amount, horizontal } => {
            hephaestus_computer::scroll(*amount, *horizontal).map_err(join_error)?;
            Ok(StepOutcome::none())
        }
        BatchAction::Wait { ms } => {
            std::thread::sleep(Duration::from_millis(*ms));
            Ok(StepOutcome::none())
        }
        BatchAction::WaitForChange {
            timeout_ms,
            min_change_percent,
        } => {
            let detail = wait_for_change(wait_baseline, *timeout_ms, *min_change_percent)?;
            Ok(StepOutcome {
                window: None,
                detail: Some(detail),
            })
        }
        BatchAction::WaitForIdle {
            timeout_ms,
            stable_ms,
            tolerance_percent,
        } => {
            let detail = wait_for_idle(wait_baseline, *timeout_ms, *stable_ms, *tolerance_percent)?;
            Ok(StepOutcome {
                window: None,
                detail: Some(detail),
            })
        }
        BatchAction::Focus { title } => {
            let w = window_tools::focus_window(title)?;
            Ok(StepOutcome {
                window: Some(w),
                detail: None,
            })
        }
    }
}

/// Отпустить клавиши, оставшиеся зажатыми после key_down при аварийной
/// остановке батча. Возвращает строку для отчёта (или None, если держать
/// было нечего).
fn release_held_keys(held: &mut Vec<String>) -> Option<String> {
    if held.is_empty() {
        return None;
    }
    let to_release = std::mem::take(held);
    match hephaestus_computer::key_up(&to_release) {
        Ok(()) => Some(format!(
            "Удержанные клавиши отпущены: {}.",
            to_release.join("+")
        )),
        Err(e) => Some(format!(
            "ВНИМАНИЕ: не удалось отпустить удержанные клавиши {}: {e}. Отпусти их вручную.",
            to_release.join("+")
        )),
    }
}

/// Синхронное выполнение батча (вызывается в spawn_blocking).
/// Возвращает (успех, отчёт).
fn run_batch(spec: &BatchSpec) -> (bool, String) {
    let total = spec.steps.len();
    let mut expected: Option<ExpectedWindow> =
        Some(ExpectedWindow::Pattern(spec.expect_window.clone()));
    let mut log: Vec<String> = Vec::new();

    // 1. Проверка/установка фокуса до первого действия (expect_window
    // обязателен — см. parse_batch).
    let active_before: Option<window_tools::WindowInfo>;
    {
        let pat = &spec.expect_window;
        match window_tools::active_window() {
            Ok(active) => {
                if active.matches(pat) {
                    active_before = Some(active);
                } else if spec.focus_first {
                    match window_tools::focus_window(pat) {
                        Ok(focused) => {
                            log.push(format!(
                                "0. фокус переключён: «{}» ({}) → «{}» ({})",
                                active.title, active.class, focused.title, focused.class
                            ));
                            active_before = Some(focused);
                        }
                        Err(e) => {
                            return (
                                false,
                                format!(
                                    "❌ Батч не выполнен (0/{total} шагов): не удалось сфокусировать окно с «{pat}»: {e}.\nАктивное окно: {}.",
                                    current_window_text()
                                ),
                            );
                        }
                    }
                } else {
                    return (
                        false,
                        format!(
                            "❌ Батч не выполнен (0/{total} шагов): активно окно «{}» ({}), а ожидалось окно с «{pat}» в заголовке/классе. Ни одно действие не выполнено. Сфокусируй нужное окно (window_focus) или повтори батч с focus_first=true.",
                            active.title, active.class
                        ),
                    );
                }
            }
            Err(e) => {
                return (
                    false,
                    format!(
                        "❌ Батч не выполнен (0/{total} шагов): не удалось определить активное окно для проверки expect_window: {e}"
                    ),
                );
            }
        }
    }

    // 2. Координатная сетка считается один раз до выполнения (если нужна).
    let has_coords = spec.steps.iter().any(|s| {
        matches!(
            s.action,
            BatchAction::Click { x: Some(_), .. }
                | BatchAction::Move { .. }
                | BatchAction::Drag { .. }
        )
    });
    let coord_map = if has_coords {
        match coord_map_blocking() {
            Ok(m) => m,
            Err(e) => {
                return (
                    false,
                    format!(
                        "❌ Батч не выполнен (0/{total} шагов): не удалось определить координатную сетку: {e}."
                    ),
                );
            }
        }
    } else {
        None
    };

    // 2b. Базовый кадр для wait_for_change снимается ДО первого действия
    // батча: типичный сценарий «клик → wait_for_change» ждёт изменения
    // относительно состояния до клика. После срабатывания baseline
    // обновляется на новый кадр (см. wait_for_change).
    let needs_baseline = spec
        .steps
        .iter()
        .any(|s| matches!(s.action, BatchAction::WaitForChange { .. }));
    let mut wait_baseline: Option<hephaestus_vision::RgbaFrame> = if needs_baseline {
        match capture_wait_frame() {
            Ok(f) => Some(f),
            Err(e) => {
                return (
                    false,
                    format!(
                        "❌ Батч не выполнен (0/{total} шагов): не удалось снять базовый кадр для wait_for_change: {e}."
                    ),
                );
            }
        }
    } else {
        None
    };

    // 3. Шаги строго по порядку; стоп на первой ошибке.
    let mut held: Vec<String> = Vec::new();
    for (i, step) in spec.steps.iter().enumerate() {
        let n = i + 1;

        // Wait-шаги не вводят ничего в окно и не требуют, чтобы прежнее
        // окно оставалось активным: предыдущее действие (например, клик по
        // «ОК») могло штатно закрыть диалог, а wait_for_change как раз
        // ждёт изменения экрана после этого.
        let is_wait_step = matches!(
            step.action,
            BatchAction::Wait { .. }
                | BatchAction::WaitForChange { .. }
                | BatchAction::WaitForIdle { .. }
        );
        if spec.keep_focus && !is_wait_step {
            if let Some(exp) = &expected {
                match window_tools::active_window() {
                    Ok(active) if exp.matches(&active) => {}
                    Ok(active) => {
                        let done = log.len();
                        let release_note = release_held_keys(&mut held)
                            .map(|s| format!("\n{s}"))
                            .unwrap_or_default();
                        let report = format!(
                            "❌ Батч остановлен перед шагом {n}/{total}: активно окно «{}» ({}), а ожидалось {}.\nВыполнено шагов до остановки: {done}.\n{}{release_note}\nАктивное окно сейчас: «{}» ({}).",
                            active.title,
                            active.class,
                            exp.describe(),
                            render_log(&log),
                            active.title,
                            active.class
                        );
                        return (false, report);
                    }
                    Err(e) => {
                        let done = log.len();
                        let release_note = release_held_keys(&mut held)
                            .map(|s| format!("\n{s}"))
                            .unwrap_or_default();
                        let report = format!(
                            "❌ Батч остановлен перед шагом {n}/{total}: не удалось проверить активное окно ({e}) — ввод не выполнен.\nВыполнено шагов до остановки: {done}.\n{}{release_note}",
                            render_log(&log)
                        );
                        return (false, report);
                    }
                }
            }
        }

        let label = step.action.label();
        match execute_batch_step(&step.action, coord_map.as_ref(), &mut wait_baseline) {
            Ok(outcome) => {
                match &step.action {
                    BatchAction::KeyDown { keys } => {
                        for k in keys {
                            held.push(canonical_key_name(k));
                        }
                    }
                    BatchAction::KeyUp { keys } => {
                        for k in keys {
                            let c = canonical_key_name(k);
                            if let Some(pos) = held.iter().position(|h| h == &c) {
                                held.remove(pos);
                            }
                        }
                    }
                    _ => {}
                }
                if let Some(w) = outcome.window {
                    if spec.keep_focus {
                        expected = Some(ExpectedWindow::ExactId {
                            id: w.id.clone(),
                            title: w.title.clone(),
                        });
                    }
                    log.push(format!(
                        "{n}. {label} — ок (активно «{}»)",
                        w.title
                    ));
                } else if let Some(detail) = outcome.detail {
                    log.push(format!("{n}. {label} — ок: {detail}"));
                } else {
                    log.push(format!("{n}. {label} — ок"));
                }
                let delay = step.delay_ms.unwrap_or(spec.delay_ms);
                if delay > 0
                    && !matches!(
                        step.action,
                        BatchAction::Wait { .. }
                            | BatchAction::WaitForChange { .. }
                            | BatchAction::WaitForIdle { .. }
                    )
                {
                    std::thread::sleep(Duration::from_millis(delay));
                }
            }
            Err(e) => {
                let done = log.len();
                let release_note = release_held_keys(&mut held)
                    .map(|s| format!("\n{s}"))
                    .unwrap_or_default();
                let report = format!(
                    "❌ Батч остановлен на шаге {n}/{total} ({label}): {e}.\nВыполнено шагов до остановки: {done}.\n{}{release_note}\nАктивное окно сейчас: {}.",
                    render_log(&log),
                    current_window_text()
                );
                return (false, report);
            }
        }
    }

    let mut out = format!("✅ Батч выполнен: {total}/{total} шагов.");
    if let Some(b) = &active_before {
        out.push_str(&format!("\nАктивное окно до: «{}» ({}).", b.title, b.class));
    }
    out.push_str(&format!("\nАктивное окно после: {}.", current_window_text()));
    if !log.is_empty() {
        out.push_str("\nЖурнал шагов:\n");
        out.push_str(&log.join("\n"));
    }
    (true, out)
}

fn render_log(log: &[String]) -> String {
    if log.is_empty() {
        "Выполненных шагов нет.".to_string()
    } else {
        format!("Журнал выполненных шагов:\n{}", log.join("\n"))
    }
}

/// `computer_batch` — детерминированная последовательность действий
/// computer use за один вызов инструмента.
///
/// Зачем: одиночные вызовы (клик → ответ LLM → клавиши → ответ LLM → …)
/// медленные и хрупкие; батч валидирует ВСЕ шаги до выполнения, проверяет
/// активное окно (expect_window/keep_focus), останавливается на первой
/// ошибке и возвращает подробный отчёт по каждому шагу.
pub struct ComputerBatchTool {
    permissions: Arc<PermissionManager>,
}

impl ComputerBatchTool {
    pub fn new(permissions: Arc<PermissionManager>) -> Self {
        Self { permissions }
    }
}

#[async_trait]
impl Tool for ComputerBatchTool {
    fn name(&self) -> &'static str {
        "computer_batch"
    }

    fn description(&self) -> &'static str {
        "Детерминированно выполнить НЕСКОЛЬКО действий computer use за один вызов: \
         steps — настоящий JSON-МАССИВ объектов шагов (НЕ строка!), выполняются строго по порядку; при первой ошибке батч \
         останавливается и возвращает отчёт по каждому шагу. Все шаги валидируются \
         ДО выполнения (опечатка в любом шаге — не выполняется ничего). \
         Поддерживаемые action: \
         click (x,y — необязательные координаты со снимка screen_capture; button left/right/middle; count 1–5), \
         move (x,y), press (keys — массив или строка через +), \
         key_down/key_up (keys — удержать/отпустить клавиши; обязаны быть сбалансированы внутри батча), \
         drag (x,y — начало, to_x,to_y — конец, button, duration_ms 50–10000; плавное перетаскивание), \
         type (text), scroll (amount ±50, horizontal), wait (ms 1–10000), \
         wait_for_change (timeout_ms 100–15000, по умолчанию 3000; min_change_percent 0.01–50, \
         по умолчанию 0.2 — ждать, пока экран изменится относительно кадра ДО начала батча, \
         например после клика открылся диалог; при таймауте шаг завершает батч ошибкой), \
         wait_for_idle (timeout_ms 100–15000, по умолчанию 5000; stable_ms 50–5000, по умолчанию 400; \
         tolerance_percent 0–10, по умолчанию 0.1 — ждать, пока экран перестанет меняться; полезно \
         после запуска приложения/загрузки), focus (title — переключить окно). \
         expect_window (ОБЯЗАТЕЛЕН) — подстрока заголовка/класса окна, которое должно \
         быть активно перед началом (иначе батч не выполняется); focus_first=true — \
         сначала сфокусировать это окно; keep_focus=true (по умолчанию) — проверять, \
         что фокус всё ещё в этом окне, перед каждым шагом (после шага focus \
         проверяется уже новое окно; keep_focus=false отключает проверку). \
         delay_ms — пауза после шага (по умолчанию 80). \
         Предпочитай этот инструмент длинной серии одиночных вызовов: один вызов = \
         весь сценарий, без потери фокуса между шагами."
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "expect_window": {
                    "type": "string",
                    "description": "ОБЯЗАТЕЛЬНО: подстрока заголовка или класса окна, которое должно быть активно (уникальный фрагмент, например часть заголовка Figma/Chrome; узнай через window_list/computer_info). Если не совпадает — батч не выполняется."
                },
                "focus_first": {
                    "type": "boolean",
                    "description": "Сначала сфокусировать окно expect_window (по умолчанию false)."
                },
                "keep_focus": {
                    "type": "boolean",
                    "description": "Проверять активное окно перед каждым шагом (по умолчанию true)."
                },
                "delay_ms": {
                    "type": "integer",
                    "minimum": 0,
                    "maximum": 2000,
                    "description": "Пауза после каждого шага, мс (по умолчанию 80)."
                },
                "steps": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": 200,
                    "description": "JSON-МАССИВ объектов шагов (не строка); выполняются строго по порядку.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "action": {
                                "type": "string",
                                "enum": ["click", "move", "press", "key_down", "key_up", "drag", "type", "scroll", "wait", "wait_for_change", "wait_for_idle", "focus"],
                                "description": "Тип действия"
                            },
                            "x": {"type": "integer", "description": "X-координата со снимка (click/move; для drag — начало перетаскивания)"},
                            "y": {"type": "integer", "description": "Y-координата со снимка (click/move; для drag — начало перетаскивания)"},
                            "to_x": {"type": "integer", "description": "X-координата конца перетаскивания (drag)"},
                            "to_y": {"type": "integer", "description": "Y-координата конца перетаскивания (drag)"},
                            "duration_ms": {"type": "integer", "minimum": 50, "maximum": 10000, "description": "Длительность перетаскивания drag, мс (по умолчанию 400)"},
                            "button": {"type": "string", "enum": ["left", "right", "middle"], "description": "Кнопка мыши для click/drag (по умолчанию left)"},
                            "count": {"type": "integer", "minimum": 1, "maximum": 5, "description": "Число кликов для click (по умолчанию 1)"},
                            "keys": {
                                "description": "Клавиши для press/key_down/key_up: массив строк или строка через +",
                                "oneOf": [
                                    {"type": "array", "items": {"type": "string"}},
                                    {"type": "string"}
                                ]
                            },
                            "text": {"type": "string", "description": "Текст для type (до 10 000 символов)"},
                            "amount": {"type": "integer", "description": "Прокрутка для scroll (ненулевая, ±50)"},
                            "horizontal": {"type": "boolean", "description": "Горизонтальная прокрутка (по умолчанию false)"},
                            "ms": {"type": "integer", "minimum": 1, "maximum": 10000, "description": "Пауза в мс для wait"},
                            "timeout_ms": {"type": "integer", "minimum": 100, "maximum": 15000, "description": "Максимальное ожидание для wait_for_change (по умолчанию 3000) / wait_for_idle (по умолчанию 5000)"},
                            "min_change_percent": {"type": "number", "minimum": 0.01, "maximum": 50, "description": "wait_for_change: доля пикселей экрана в процентах, которая должна измениться (по умолчанию 0.2)"},
                            "stable_ms": {"type": "integer", "minimum": 50, "maximum": 5000, "description": "wait_for_idle: сколько мс экран должен не меняться (по умолчанию 400)"},
                            "tolerance_percent": {"type": "number", "minimum": 0, "maximum": 10, "description": "wait_for_idle: допустимый процент изменившихся пикселей между кадрами (по умолчанию 0.1)"},
                            "title": {"type": "string", "description": "Подстрока заголовка/класса окна для focus"},
                            "delay_ms": {"type": "integer", "minimum": 0, "maximum": 2000, "description": "Пауза после этого шага, мс"}
                        },
                        "required": ["action"]
                    }
                }
            },
            "required": ["steps", "expect_window"]
        })
    }

    async fn execute(&self, args: &Value) -> ToolResult {
        let spec = match parse_batch(args) {
            Ok(s) => s,
            Err(e) => {
                return ToolResult::error(format!(
                    "❌ Батч не выполнен: ошибка в описании — {e}. Ни одно действие не выполнено."
                ))
            }
        };

        let summary = format!(
            "выполнить батч из {} действий ({}) в окне с «{}»{}",
            spec.steps.len(),
            summarize_counts(&spec.steps),
            spec.expect_window,
            if spec.focus_first {
                " (со сменой фокуса)"
            } else {
                ""
            }
        );
        if let Err(e) = allow(
            &self.permissions,
            "computer_batch",
            &summary,
            "управление мышью и клавиатурой",
            "computer_batch",
        )
        .await
        {
            return ToolResult::error(e);
        }

        match tokio::task::spawn_blocking(move || run_batch(&spec)).await {
            Ok((true, report)) => ToolResult::success(report),
            Ok((false, report)) => ToolResult::error(report),
            Err(e) => ToolResult::error(format!("computer_batch: {e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Живая проверка пересчёта: правый нижний угол нативного снимка
    /// должен попасть в правый нижний угол сетки ввода (допуск 2 px).
    #[tokio::test]
    #[ignore = "требует графическую сессию"]
    async fn maps_capture_corner_to_input_space() {
        let info = hephaestus_computer::info().expect("система ввода");
        let (snap_w, snap_h) =
            hephaestus_vision::screen::native_screen_size(None).expect("нативный снимок");
        let monitors = hephaestus_vision::screen::list_monitors().expect("мониторы");
        let logical = monitors
            .iter()
            .find(|m| m.primary)
            .or_else(|| monitors.first())
            .expect("хотя бы один монитор");

        let (x0, y0) = to_input_coords(0, 0).await.expect("origin");
        assert_eq!((x0, y0), (0, 0));

        let (x1, y1) = to_input_coords(snap_w as i32, snap_h as i32)
            .await
            .expect("corner");
        println!(
            "снимок {}×{} → логический ввод ({x1}, {y1}) при мониторе {}×{} (экран enigo {}×{})",
            snap_w,
            snap_h,
            logical.width,
            logical.height,
            info.screen_width,
            info.screen_height
        );
        assert!((x1 - logical.width as i32).abs() <= 3);
        assert!((y1 - logical.height as i32).abs() <= 3);
    }

    #[test]
    fn batch_parses_and_validates_all_steps_upfront() {
        let ok = parse_batch(&json!({
            "expect_window": "Figma",
            "steps": [
                {"action": "click", "x": 100, "y": 200},
                {"action": "press", "keys": "ctrl+b"},
                {"action": "type", "text": "Привет"},
                {"action": "wait", "ms": 100},
                {"action": "scroll", "amount": -3},
                {"action": "focus", "title": "Chrome"},
                {"action": "move", "x": 5, "y": 6}
            ]
        }))
        .expect("валидный батч");
        assert_eq!(ok.steps.len(), 7);
        assert!(ok.keep_focus, "keep_focus по умолчанию true при expect_window");
        assert!(!ok.focus_first);
        assert_eq!(ok.delay_ms, 80);

        let err = parse_batch(&json!({
            "expect_window": "Figma",
            "steps": [
                {"action": "click", "x": 10, "y": 20},
                {"action": "press", "keys": "ctrl+несуществующая"}
            ]
        }))
        .expect_err("неизвестная клавиша должна отклонить весь батч");
        assert!(
            err.contains("шаг 2"),
            "ошибка должна указывать номер шага: {err}"
        );
    }

    #[test]
    fn batch_rejects_malformed_steps() {
        let cases = [
            (json!({"expect_window": "Test", "steps": []}), "steps пуст"),
            (json!({"expect_window": "Test", "steps": [{"action": "click", "x": 10}]}), "оба x и y"),
            (json!({"expect_window": "Test", "steps": [{"action": "click", "x": 10, "y": 20, "count": 9}]}), "count"),
            (json!({"expect_window": "Test", "steps": [{"action": "type", "text": ""}]}), "текст пуст"),
            (json!({"expect_window": "Test", "steps": [{"action": "scroll", "amount": 51}]}), "amount"),
            (json!({"expect_window": "Test", "steps": [{"action": "wait", "ms": 0}]}), "ms"),
            (json!({"expect_window": "Test", "steps": [{"action": "unknown"}]}), "неизвестное действие"),
            (json!({"expect_window": "Test", "steps": [{"action": "press", "keys": []}]}), "keys пуст"),
            (
                json!({"expect_window": "Test", "steps": [{"action": "move", "x": 1, "y": 2}], "keep_focus": "да"}),
                "keep_focus",
            ),
            // Без expect_window батч запрещён: ввод нельзя слать вслепую.
            (json!({"steps": [{"action": "wait", "ms": 5}]}), "expect_window"),
            (json!({"expect_window": "   ", "steps": [{"action": "wait", "ms": 5}]}), "expect_window"),
        ];
        for (input, needle) in cases {
            let err = parse_batch(&input).expect_err(&format!("должно упасть: {input}"));
            assert!(err.contains(needle), "ожидалось «{needle}» в ошибке: {err}");
        }
    }

    #[test]
    fn batch_tolerates_steps_as_json_string() {
        let raw = r#"[{"action":"click","x":10,"y":20},{"action":"press","keys":"ctrl+a"},{"action":"type","text":"5"}]"#;
        for wrapped in [
            json!(raw),
            json!(format!("```json\n{raw}\n```")),
            json!(format!("Вот шаги: {raw}")),
            // Типичные огрехи модели: лишняя закрывающая скобка и объект-обёртка.
            json!(format!("{raw}]")),
            json!(format!("{{\"steps\":{raw}}}")),
            json!(r#"[{"action":"wait","ms":5},]"#),
        ] {
            let spec = parse_batch(&json!({"expect_window": "Figma", "steps": wrapped}))
                .expect("steps строкой должен разбираться");
            assert!(spec.steps.len() >= 1);
            assert_eq!(spec.expect_window, "Figma");
        }
        let err = parse_batch(&json!({"expect_window": "Figma", "steps": "не json"})).unwrap_err();
        assert!(err.contains("нужно поле steps — массив шагов"), "{err}");
        let err = parse_batch(&json!({"expect_window": "Figma", "steps": "{}"})).unwrap_err();
        assert!(err.contains("нужно поле steps — массив шагов"), "{err}");
    }

    #[test]
    fn batch_defaults_keep_focus_to_expect_window() {
        let spec = parse_batch(
            &json!({"expect_window": "Chrome", "steps": [{"action": "wait", "ms": 5}]}),
        )
        .unwrap();
        assert!(spec.keep_focus);
        assert_eq!(spec.expect_window, "Chrome");
        let spec = parse_batch(
            &json!({"expect_window": "Chrome", "keep_focus": false, "steps": [{"action": "wait", "ms": 5}]}),
        )
        .unwrap();
        assert!(!spec.keep_focus);
    }

    #[test]
    fn batch_action_labels_are_readable() {
        let spec = parse_batch(&json!({"expect_window": "Test", "steps": [
            {"action": "click", "x": 110, "y": 388},
            {"action": "press", "keys": "ctrl+shift+t"},
            {"action": "type", "text": "© 2025 Гефест"}
        ]}))
        .unwrap();
        assert_eq!(spec.steps[0].action.label(), "клик left ×1 в (110, 388)");
        assert_eq!(spec.steps[1].action.label(), "клавиши ctrl+shift+t");
        assert!(spec.steps[2].action.label().contains("© 2025 Гефест"));
    }

    #[test]
    fn batch_accepts_chords_inside_keys_array() {
        let spec = parse_batch(&json!({
            "expect_window": "Test",
            "steps": [
                {"action": "press", "keys": ["ctrl+a"]},
                {"action": "press", "keys": ["a", "Control"]},
                {"action": "press", "keys": ["ctrl+s"]}
            ]
        }))
        .expect("аккорды внутри массива должны разбираться");
        match &spec.steps[0].action {
            BatchAction::Press { keys } => assert_eq!(keys, &vec!["ctrl".to_string(), "a".to_string()]),
            other => panic!("ожидался Press, получено {other:?}"),
        }
    }

    #[test]
    fn batch_parses_drag_and_held_keys() {
        let spec = parse_batch(&json!({
            "expect_window": "Blender",
            "steps": [
                {"action": "drag", "x": 100, "y": 200, "to_x": 400, "to_y": 200},
                {"action": "drag", "x": 10, "y": 20, "to_x": 30, "to_y": 40, "button": "right", "duration_ms": 700},
                {"action": "key_down", "keys": "shift"},
                {"action": "click", "x": 50, "y": 60},
                {"action": "key_up", "keys": ["shift"]}
            ]
        }))
        .expect("валидный батч с drag и удержанием");
        assert_eq!(spec.steps.len(), 5);
        assert_eq!(
            spec.steps[0].action.label(),
            "перетащить left (100, 200)→(400, 200) за 400 мс"
        );
        assert_eq!(
            spec.steps[1].action.label(),
            "перетащить right (10, 20)→(30, 40) за 700 мс"
        );
        assert_eq!(spec.steps[2].action.label(), "удержать shift");
        assert_eq!(spec.steps[4].action.label(), "отпустить shift");
        let summary = summarize_counts(&spec.steps);
        assert!(summary.contains("перетаскивания×2"), "{summary}");
        assert!(summary.contains("удержания×2"), "{summary}");
    }

    #[test]
    fn batch_rejects_unbalanced_held_keys_and_bad_drag() {
        let cases = [
            (
                json!({"expect_window": "Test", "steps": [{"action": "key_down", "keys": "ctrl"}]}),
                "без парного key_up",
            ),
            (
                json!({"expect_window": "Test", "steps": [{"action": "key_up", "keys": "ctrl"}]}),
                "не была нажата key_down",
            ),
            (
                json!({"expect_window": "Test", "steps": [
                    {"action": "key_down", "keys": "ctrl"},
                    {"action": "key_down", "keys": "control"}
                ]}),
                "уже удерживается",
            ),
            (
                json!({"expect_window": "Test", "steps": [
                    {"action": "key_down", "keys": ["ctrl", "shift"]},
                    {"action": "key_up", "keys": "ctrl"}
                ]}),
                "без парного key_up",
            ),
            (
                json!({"expect_window": "Test", "steps": [{"action": "drag", "x": 1, "y": 2}]}),
                "to_x",
            ),
            (
                json!({"expect_window": "Test", "steps": [{"action": "drag", "x": 1, "y": 2, "to_x": 3, "to_y": 4, "duration_ms": 10}]}),
                "duration_ms",
            ),
            (
                json!({"expect_window": "Test", "steps": [{"action": "drag", "x": 5, "y": 5, "to_x": 5, "to_y": 5}]}),
                "совпадают",
            ),
        ];
        for (input, needle) in cases {
            let err = parse_batch(&input).expect_err(&format!("должно упасть: {input}"));
            assert!(err.contains(needle), "ожидалось «{needle}» в ошибке: {err}");
        }
    }

    #[test]
    fn batch_parses_wait_for_change_and_idle() {
        let spec = parse_batch(&json!({
            "expect_window": "zenity",
            "steps": [
                {"action": "click", "x": 100, "y": 200},
                {"action": "wait_for_change"},
                {"action": "wait_for_change", "timeout_ms": 5000, "min_change_percent": 1.5},
                {"action": "wait_for_idle"},
                {"action": "wait_for_idle", "timeout_ms": 8000, "stable_ms": 600, "tolerance_percent": 0.3}
            ]
        }))
        .expect("валидный батч с ожиданиями");
        assert_eq!(spec.steps.len(), 5);
        match &spec.steps[1].action {
            BatchAction::WaitForChange { timeout_ms, min_change_percent } => {
                assert_eq!(*timeout_ms, 3000);
                assert!((*min_change_percent - 0.2).abs() < 1e-9);
            }
            other => panic!("ожидался WaitForChange, получено {other:?}"),
        }
        match &spec.steps[2].action {
            BatchAction::WaitForChange { timeout_ms, min_change_percent } => {
                assert_eq!(*timeout_ms, 5000);
                assert!((*min_change_percent - 1.5).abs() < 1e-9);
            }
            other => panic!("ожидался WaitForChange, получено {other:?}"),
        }
        match &spec.steps[3].action {
            BatchAction::WaitForIdle { timeout_ms, stable_ms, tolerance_percent } => {
                assert_eq!(*timeout_ms, 5000);
                assert_eq!(*stable_ms, 400);
                assert!((*tolerance_percent - 0.1).abs() < 1e-9);
            }
            other => panic!("ожидался WaitForIdle, получено {other:?}"),
        }
        assert_eq!(
            spec.steps[1].action.label(),
            "ждать изменения экрана до 3000 мс (≥0.2% пикселей)"
        );
        assert_eq!(
            spec.steps[3].action.label(),
            "ждать стабилизации экрана до 5000 мс (стабильно 400 мс, допуск 0.1%)"
        );
        let summary = summarize_counts(&spec.steps);
        assert!(summary.contains("ожидание изменения×2"), "{summary}");
        assert!(summary.contains("ожидание стабилизации×2"), "{summary}");
        assert!(summary.contains("клики×1"), "{summary}");
    }

    #[test]
    fn batch_rejects_bad_wait_for_change_and_idle() {
        let cases = [
            (
                json!({"expect_window": "Test", "steps": [{"action": "wait_for_change", "timeout_ms": 50}]}),
                "timeout_ms",
            ),
            (
                json!({"expect_window": "Test", "steps": [{"action": "wait_for_change", "timeout_ms": 20000}]}),
                "timeout_ms",
            ),
            (
                json!({"expect_window": "Test", "steps": [{"action": "wait_for_change", "min_change_percent": 0.0}]}),
                "min_change_percent",
            ),
            (
                json!({"expect_window": "Test", "steps": [{"action": "wait_for_change", "min_change_percent": 99}]}),
                "min_change_percent",
            ),
            (
                json!({"expect_window": "Test", "steps": [{"action": "wait_for_idle", "stable_ms": 10}]}),
                "stable_ms",
            ),
            (
                json!({"expect_window": "Test", "steps": [{"action": "wait_for_idle", "timeout_ms": 500, "stable_ms": 500}]}),
                "меньше timeout_ms",
            ),
            (
                json!({"expect_window": "Test", "steps": [{"action": "wait_for_idle", "tolerance_percent": 20}]}),
                "tolerance_percent",
            ),
            (
                json!({"expect_window": "Test", "steps": [{"action": "wait_for_idle", "timeout_ms": 10}]}),
                "timeout_ms",
            ),
        ];
        for (input, needle) in cases {
            let err = parse_batch(&input).expect_err(&format!("должно упасть: {input}"));
            assert!(err.contains(needle), "ожидалось «{needle}» в ошибке: {err}");
        }
    }
}
