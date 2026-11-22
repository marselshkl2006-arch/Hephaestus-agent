//! `hephaestus-vision` — зрение Гефеста.
//!
//! Крейт ничего не знает про LLM, TUI и инструменты: он только отдаёт
//! кадры в виде PNG + `data:image/png;base64,...`. Основной крейт
//! (`src/tools/vision_tools.rs`) оборачивает это в инструменты и кладёт
//! data URL в мультимодальное сообщение.
//!
//! Платформы:
//! - **Windows**: камера — Media Foundation (`nokhwa`), экран — `xcap`.
//! - **Linux**: камера — V4L2 через `ffmpeg`/`fswebcam` (без bindgen),
//!   экран — `xcap` (X11 и Wayland).
//! - **macOS**: экран — `xcap`; камера — тоже `xcap` не умеет, поэтому
//!   на macOS камера пока недоступна (ошибка с понятным текстом).

pub mod camera;
pub mod screen;

use base64::Engine as _;
use thiserror::Error;

/// Ошибка захвата/кодирования. Тексты — для человека и для LLM.
#[derive(Debug, Error)]
pub enum VisionError {
    #[error("камера не найдена: {0}")]
    CameraNotFound(String),
    #[error("монитор не найден: {0}")]
    MonitorNotFound(String),
    #[error("нет доступного способа захвата: {0}")]
    BackendUnavailable(String),
    #[error("ошибка захвата: {0}")]
    Capture(String),
}

impl VisionError {
    pub fn capture(msg: impl Into<String>) -> Self {
        Self::Capture(msg.into())
    }
}

/// Описание камеры (индекс — то, что передаётся в `capture_camera`).
#[derive(Debug, Clone)]
pub struct CameraDescriptor {
    pub index: u32,
    pub name: String,
    pub description: String,
}

/// Описание монитора.
#[derive(Debug, Clone)]
pub struct MonitorDescriptor {
    /// Порядковый номер в списке (передаётся в `capture_screen`).
    pub index: u32,
    /// Системный id монитора (X11 RandR id / Windows handle).
    pub id: u32,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub x: i32,
    pub y: i32,
    pub primary: bool,
}

/// Готовый кадр: PNG-байты + фактические размеры.
#[derive(Debug, Clone)]
pub struct CapturedImage {
    pub width: u32,
    pub height: u32,
    pub png: Vec<u8>,
}

impl CapturedImage {
    /// Чистый base64 (так изображения ждёт Ollama).
    pub fn base64(&self) -> String {
        base64::engine::general_purpose::STANDARD.encode(&self.png)
    }

    /// Data URL (так изображения ждут OpenAI/Anthropic).
    pub fn data_url(&self) -> String {
        png_data_url(&self.png)
    }

    /// Размер PNG в килобайтах — для текстового ответа инструмента.
    pub fn size_kb(&self) -> usize {
        self.png.len() / 1024
    }
}

/// PNG-байты → `data:image/png;base64,...`.
pub fn png_data_url(png: &[u8]) -> String {
    format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(png)
    )
}

/// Уменьшить изображение до `max_width`, сохранив пропорции.
/// Апскейл не делаем: если кадр уже — возвращаем как есть.
pub(crate) fn fit_width(mut img: image::DynamicImage, max_width: u32) -> image::DynamicImage {
    if max_width == 0 || img.width() <= max_width {
        return img;
    }
    let ratio = max_width as f64 / img.width() as f64;
    let height = ((img.height() as f64 * ratio).round() as u32).max(1);
    img = img.resize_exact(max_width, height, image::imageops::FilterType::Lanczos3);
    img
}

/// RGBA → PNG-байты.
pub(crate) fn encode_png(img: &image::RgbaImage) -> Result<Vec<u8>, VisionError> {
    let mut buf = Vec::new();
    let encoder = image::codecs::png::PngEncoder::new(&mut buf);
    image::ImageEncoder::write_image(
        encoder,
        img.as_raw(),
        img.width(),
        img.height(),
        image::ExtendedColorType::Rgba8,
    )
    .map_err(|e| VisionError::capture(format!("PNG-кодирование: {e}")))?;
    Ok(buf)
}
