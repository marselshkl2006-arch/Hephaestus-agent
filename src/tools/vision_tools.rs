//! Инструменты зрения: камера и экран.
//!
//! Тонкая обёртка над `hephaestus-vision`: захват выполняется в
//! `spawn_blocking` (V4L2/ffmpeg и xcap — блокирующие API), а готовый PNG
//! кладётся в `ToolResult::images` как data URL. `Agent::chat()` после
//! tool-результатов добавляет отдельное user-сообщение с изображениями —
//! именно его видит мультимодальная модель.
//!
//! Разрешения: камера и экран — потенциально личные данные, поэтому оба
//! захвата спрашивают через `PermissionManager` (ключи `camera`/`screen`,
//! «всегда» действует до конца сессии).

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::Value;

use crate::permissions::{Outcome, PermissionManager};
use crate::tools::{Tool, ToolResult};
use hephaestus_vision::{ImageFormat, screen::CaptureRegion};

const DEFAULT_CAMERA_WIDTH: u32 = 1024;
/// 0 = нативное разрешение снимка. Для computer use важно, чтобы
/// координаты на изображении совпадали с логической сеткой экрана:
/// масштабирование снимка ломает попадание кликов.
const DEFAULT_SCREEN_WIDTH: u32 = 0;

fn deny_text(what: &str) -> String {
    format!(
        "🚫 Пользователь не разрешил {what}. Не повторяй запрос без новой команды человека."
    )
}

/// `camera_list` — какие камеры есть в системе.
pub struct CameraListTool;

#[async_trait]
impl Tool for CameraListTool {
    fn name(&self) -> &'static str {
        "camera_list"
    }

    fn description(&self) -> &'static str {
        "Список доступных веб-камер (индекс + название). Вызови перед camera_capture, \
         если не знаешь индекс камеры."
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({"type": "object", "properties": {}})
    }

    async fn execute(&self, _args: &Value) -> ToolResult {
        let res = tokio::task::spawn_blocking(hephaestus_vision::camera::list_cameras).await;
        match res {
            Ok(Ok(cams)) => {
                let lines: Vec<String> = cams
                    .iter()
                    .map(|c| format!("#{} — {} [{}]", c.index, c.name, c.description))
                    .collect();
                ToolResult::success(format!("Доступные камеры ({}):\n{}", cams.len(), lines.join("\n")))
            }
            Ok(Err(e)) => ToolResult::error(e.to_string()),
            Err(e) => ToolResult::error(format!("camera_list: {e}")),
        }
    }
}

/// `camera_capture` — один кадр с камеры, приложенный к ответу модели.
pub struct CameraCaptureTool {
    permissions: Arc<PermissionManager>,
}

impl CameraCaptureTool {
    pub fn new(permissions: Arc<PermissionManager>) -> Self {
        Self { permissions }
    }
}

#[async_trait]
impl Tool for CameraCaptureTool {
    fn name(&self) -> &'static str {
        "camera_capture"
    }

    fn description(&self) -> &'static str {
        "Сделать ОДИН снимок с веб-камеры и увидеть его. Изображение приходит \
         вместе с результатом инструмента. Используй, когда человек просит \
         «посмотри в камеру», «что я показываю», «что на столе» и т.п."
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "index": {
                    "type": "integer",
                    "description": "Индекс камеры из camera_list (по умолчанию 0)"
                },
                "max_width": {
                    "type": "integer",
                    "description": "Максимальная ширина кадра в пикселях (по умолчанию 1024)"
                }
            }
        })
    }

    async fn execute(&self, args: &Value) -> ToolResult {
        let index = args
            .get("index")
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as u32;
        let max_width = args
            .get("max_width")
            .and_then(|v| v.as_u64())
            .filter(|w| *w >= 64)
            .unwrap_or(DEFAULT_CAMERA_WIDTH as u64) as u32;

        match self
            .permissions
            .request(
                "camera_capture",
                &format!("снимок с камеры #{index}"),
                "изображение с камеры может содержать личные данные",
                "camera",
            )
            .await
        {
            Outcome::Granted => {}
            Outcome::Denied => return ToolResult::error(deny_text("снимок с камеры")),
            Outcome::Expired => {
                return ToolResult::error("⏳ Нет ответа на запрос доступа к камере — отменено.")
            }
        }

        let res = tokio::task::spawn_blocking(move || {
            hephaestus_vision::camera::capture_camera(index, max_width)
        })
        .await;

        match res {
            Ok(Ok(img)) => {
                let mut result = ToolResult::success(format!(
                    "Снимок с камеры #{index}: {}×{}, {} {} КБ. \
                     Изображение передаётся вместе с результатом инструмента.",
                    img.width,
                    img.height,
                    img.format_label(),
                    img.size_kb()
                ));
                result.images.push(img.data_url());
                result
            }
            Ok(Err(e)) => ToolResult::error(e.to_string()),
            Err(e) => ToolResult::error(format!("camera_capture: {e}")),
        }
    }
}

/// `screen_list` — мониторы и их геометрия.
pub struct ScreenListTool;

#[async_trait]
impl Tool for ScreenListTool {
    fn name(&self) -> &'static str {
        "screen_list"
    }

    fn description(&self) -> &'static str {
        "Список мониторов: индекс, имя, разрешение, позиция, основной ли. \
         Вызови перед screen_capture, если мониторов несколько."
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({"type": "object", "properties": {}})
    }

    async fn execute(&self, _args: &Value) -> ToolResult {
        let res = tokio::task::spawn_blocking(hephaestus_vision::screen::list_monitors).await;
        match res {
            Ok(Ok(monitors)) => {
                let lines: Vec<String> = monitors
                    .iter()
                    .map(|m| {
                        format!(
                            "#{} — {} {}×{} @ ({},{}){}{}",
                            m.index,
                            m.name,
                            m.width,
                            m.height,
                            m.x,
                            m.y,
                            if m.primary { " [основной]" } else { "" },
                            if m.id != 0 { format!(" id={}", m.id) } else { String::new() },
                        )
                    })
                    .collect();
                ToolResult::success(format!("Мониторы ({}):\n{}", monitors.len(), lines.join("\n")))
            }
            Ok(Err(e)) => ToolResult::error(e.to_string()),
            Err(e) => ToolResult::error(format!("screen_list: {e}")),
        }
    }
}

/// `screen_capture` — снимок экрана, приложенный к ответу модели.
pub struct ScreenCaptureTool {
    permissions: Arc<PermissionManager>,
}

impl ScreenCaptureTool {
    pub fn new(permissions: Arc<PermissionManager>) -> Self {
        Self { permissions }
    }
}

#[async_trait]
impl Tool for ScreenCaptureTool {
    fn name(&self) -> &'static str {
        "screen_capture"
    }

    fn description(&self) -> &'static str {
        "Сделать снимок экрана (по умолчанию — основной монитор) и увидеть его. \
         Изображение приходит вместе с результатом. Используй для вопросов \
         «что у меня на экране», разбора ошибок, проверки интерфейса. \
         По умолчанию снимок в PNG без потерь — максимально чёткий, координаты \
         и текст не размываются; JPEG можно запросить явно (format: \"jpeg\"), \
         как и снять область экрана (region)."
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "monitor": {
                    "type": "integer",
                    "description": "Индекс монитора из screen_list (по умолчанию основной)"
                },
                "max_width": {
                    "type": "integer",
                    "description": "Максимальная ширина снимка в пикселях (0 = нативно, по умолчанию). Для computer use не уменьшай — координаты должны совпадать со снимком."
                },
                "format": {
                    "type": "string",
                    "enum": ["png", "jpeg"],
                    "description": "Формат снимка: png (по умолчанию, без потерь — чёткий текст и координаты) или jpeg (легче и быстрее, но с потерями)."
                },
                "quality": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 100,
                    "description": "Качество JPEG 1–100 (используется только при format=jpeg)."
                },
                "region": {
                    "type": "object",
                    "description": "Необязательная область нативного кадра (пиксели полного снимка): меньше изображение — быстрее vision-модель. Координаты на снятой области смещены на (+x,+y) относительно полного снимка.",
                    "properties": {
                        "x": {"type": "integer", "minimum": 0},
                        "y": {"type": "integer", "minimum": 0},
                        "width": {"type": "integer", "minimum": 1},
                        "height": {"type": "integer", "minimum": 1}
                    },
                    "required": ["x", "y", "width", "height"]
                },
                "question": {
                    "type": "string",
                    "description": "Необязательный конкретный вопрос к зрению по этому снимку (что проверить/узнать): например «какое значение в поле Scale X?», «выделен ли куб?», «открыт ли диалог сохранения?». Ответ на вопрос будет первым в отчёте зрения. Без вопроса отчёт обзорный."
                }
            }
        })
    }

    async fn execute(&self, args: &Value) -> ToolResult {
        let monitor = args.get("monitor").and_then(|v| v.as_u64()).map(|v| v as u32);
        let max_width = args
            .get("max_width")
            .and_then(|v| v.as_u64())
            .filter(|w| *w >= 64)
            .unwrap_or(DEFAULT_SCREEN_WIDTH as u64) as u32;
        let format = match args
            .get("format")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_ascii_lowercase())
            .as_deref()
        {
            // PNG по умолчанию: чёткость текста и координат важнее размера.
            // JPEG — только по явному запросу (быстрее/легче, с потерями).
            None | Some("png") => ImageFormat::Png,
            Some("jpeg") | Some("jpg") => ImageFormat::Jpeg,
            Some(other) => {
                return ToolResult::error(format!(
                    "format «{other}» не поддерживается (допустимо: png, jpeg)"
                ))
            }
        };
        let quality = args
            .get("quality")
            .and_then(|v| v.as_u64())
            .map(|q| q.clamp(1, 100) as u8)
            .unwrap_or(hephaestus_vision::screen::DEFAULT_JPEG_QUALITY);
        let region = match args.get("region") {
            None | Some(Value::Null) => None,
            Some(Value::Object(map)) => {
                let field = |k: &str| {
                    map.get(k)
                        .and_then(|v| v.as_u64())
                        .and_then(|v| u32::try_from(v).ok())
                };
                match (
                    field("x"),
                    field("y"),
                    field("width"),
                    field("height"),
                ) {
                    (Some(x), Some(y), Some(w), Some(h)) if w > 0 && h > 0 => {
                        Some(CaptureRegion { x, y, width: w, height: h })
                    }
                    _ => {
                        return ToolResult::error(
                            "region: нужны целые x, y ≥ 0 и width, height > 0 (в пикселях полного снимка)",
                        )
                    }
                }
            }
            Some(_) => {
                return ToolResult::error(
                    "region должен быть объектом {\"x\":…,\"y\":…,\"width\":…,\"height\":…}",
                )
            }
        };

        let target = monitor
            .map(|m| format!("монитор #{m}"))
            .unwrap_or_else(|| "основной монитор".to_string());

        match self
            .permissions
            .request(
                "screen_capture",
                &format!("снимок экрана ({target})"),
                "на экране могут быть личные данные и пароли",
                "screen",
            )
            .await
        {
            Outcome::Granted => {}
            Outcome::Denied => return ToolResult::error(deny_text("снимок экрана")),
            Outcome::Expired => {
                return ToolResult::error("⏳ Нет ответа на запрос доступа к экрану — отменено.")
            }
        }

        let res = tokio::task::spawn_blocking(move || {
            hephaestus_vision::screen::capture_screen_with_options(
                &hephaestus_vision::screen::ScreenCaptureOptions {
                    monitor,
                    max_width,
                    region,
                    format,
                    jpeg_quality: quality,
                },
            )
        })
        .await;

        match res {
            Ok(Ok(img)) => {
                let window_line = tokio::task::spawn_blocking(
                    crate::tools::window_tools::active_window_summary,
                )
                .await
                .unwrap_or_else(|_| "Активное окно: не удалось определить.".to_string());
                let coords_note = if let Some(r) = region {
                    format!(
                        "Снята область полного кадра со смещением ({}, {}) размером {}×{}. \
                         Координаты мыши (mouse_move/mouse_click/computer_batch) задаются в \
                         координатах ПОЛНОГО снимка: прибавь смещение ({}, {}) к координатам \
                         с этого изображения.",
                        r.x, r.y, r.width, r.height, r.x, r.y
                    )
                } else {
                    "Координаты на этом изображении можно передавать в mouse_move/mouse_click/computer_batch напрямую.".to_string()
                };
                let question = args
                    .get("question")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .map(|s| s.chars().take(400).collect::<String>());
                let mut result = ToolResult::success(format!(
                    "Снимок экрана ({target}): {}×{}, {} {} КБ. \
                     Изображение передаётся вместе с результатом инструмента. \
                     {coords_note}\n{}{}",
                    img.width,
                    img.height,
                    img.format_label(),
                    img.size_kb(),
                    window_line,
                    question
                        .as_ref()
                        .map(|q| format!("\nВопрос к зрению: {q}"))
                        .unwrap_or_default()
                ));
                result.images.push(img.data_url());
                result
            }
            Ok(Err(e)) => ToolResult::error(e.to_string()),
            Err(e) => ToolResult::error(format!("screen_capture: {e}")),
        }
    }
}
