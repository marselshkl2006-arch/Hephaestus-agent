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

/// Формат закодированного кадра. Для снимков экрана по умолчанию JPEG:
/// в 5–15 раз меньше байт и быстрее base64/передача/декодирование
/// vision-моделью; PNG остаётся для скриншотов без потерь (камера, отладка).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Png,
    Jpeg,
}

impl ImageFormat {
    pub fn mime(self) -> &'static str {
        match self {
            ImageFormat::Png => "image/png",
            ImageFormat::Jpeg => "image/jpeg",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ImageFormat::Png => "PNG",
            ImageFormat::Jpeg => "JPEG",
        }
    }
}

/// Готовый кадр: закодированные байты (PNG или JPEG) + фактические размеры.
#[derive(Debug, Clone)]
pub struct CapturedImage {
    pub width: u32,
    pub height: u32,
    pub bytes: Vec<u8>,
    pub format: ImageFormat,
}

impl CapturedImage {
    pub fn new(width: u32, height: u32, bytes: Vec<u8>, format: ImageFormat) -> Self {
        Self { width, height, bytes, format }
    }

    /// Чистый base64 (так изображения ждёт Ollama).
    pub fn base64(&self) -> String {
        base64::engine::general_purpose::STANDARD.encode(&self.bytes)
    }

    /// Data URL (так изображения ждут OpenAI/Anthropic).
    pub fn data_url(&self) -> String {
        image_data_url(&self.bytes, self.format)
    }

    /// Размер закодированного кадра в килобайтах — для текстового ответа инструмента.
    pub fn size_kb(&self) -> usize {
        self.bytes.len() / 1024
    }

    /// Подпись формата для текста инструмента (`PNG`/`JPEG`).
    pub fn format_label(&self) -> &'static str {
        self.format.label()
    }
}

/// Байты кадра → `data:<mime>;base64,...`.
pub fn image_data_url(bytes: &[u8], format: ImageFormat) -> String {
    format!(
        "data:{};base64,{}",
        format.mime(),
        base64::engine::general_purpose::STANDARD.encode(bytes)
    )
}

/// PNG-байты → `data:image/png;base64,...`.
pub fn png_data_url(png: &[u8]) -> String {
    image_data_url(png, ImageFormat::Png)
}

/// Декодировать байты изображения из data URL (`data:image/png;base64,...`).
pub fn decode_data_url_bytes(data_url: &str) -> Option<Vec<u8>> {
    let (_, payload) = data_url.split_once(',')?;
    base64::engine::general_purpose::STANDARD.decode(payload).ok()
}

/// Уменьшить data URL изображения до `max_width` по ширине (пропорционально)
/// для передачи vision-модели. Оригинал (снимок для computer use) при этом не
/// меняется: координаты в отчёте модели нормализованы 0–1000, а размеры кадра
/// для пересчёта берутся из текстового вывода инструмента.
/// Если data URL не декодируется или кадр уже не шире лимита — возвращается
/// исходная строка без изменений.
pub fn shrink_data_url_for_vision(data_url: &str, max_width: u32) -> String {
    if max_width == 0 {
        return data_url.to_string();
    }
    let Some((_, payload)) = data_url.split_once(',') else {
        return data_url.to_string();
    };
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(payload) else {
        return data_url.to_string();
    };
    let Ok(img) = image::load_from_memory(&bytes) else {
        return data_url.to_string();
    };
    if img.width() <= max_width {
        return data_url.to_string();
    }
    let resized = fit_width(img, max_width);
    let rgba = resized.to_rgba8();
    match encode_png(&rgba) {
        Ok(png) => image_data_url(&png, ImageFormat::Png),
        Err(_) => data_url.to_string(),
    }
}

/// Декодированный кадр RGBA в памяти — для сравнения «экран изменился?»
/// (wait_for_change / wait_for_idle) без повторного кодирования в PNG.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaFrame {
    pub width: u32,
    pub height: u32,
    /// Сырые RGBA-пиксели, `width * height * 4` байт.
    pub pixels: Vec<u8>,
}

impl RgbaFrame {
    pub fn new(width: u32, height: u32, pixels: Vec<u8>) -> Self {
        Self { width, height, pixels }
    }

    /// Декодировать PNG/JPEG-байты (или data URL) в RGBA-кадр.
    pub fn from_encoded(bytes: &[u8]) -> Result<Self, VisionError> {
        let img = image::load_from_memory(bytes)
            .map_err(|e| VisionError::capture(format!("декодирование кадра: {e}")))?;
        let rgba = img.to_rgba8();
        Ok(Self::new(rgba.width(), rgba.height(), rgba.into_raw()))
    }

    /// Доля пикселей, отличающихся от `other` сильнее `channel_tolerance`
    /// (0–255) хотя бы по одному из каналов R/G/B. 0.0 — кадры идентичны;
    /// 1.0 — отличаются все пиксели или размеры кадров не совпали.
    pub fn changed_fraction(&self, other: &Self, channel_tolerance: u8) -> f64 {
        if self.width != other.width || self.height != other.height {
            return 1.0;
        }
        let total = (self.width as usize) * (self.height as usize);
        if total == 0 || self.pixels.len() < total * 4 || other.pixels.len() < total * 4 {
            return 0.0;
        }
        let tol = channel_tolerance as i32;
        let mut changed = 0usize;
        for i in 0..total {
            let a = i * 4;
            let dr = (self.pixels[a] as i32 - other.pixels[a] as i32).abs();
            let dg = (self.pixels[a + 1] as i32 - other.pixels[a + 1] as i32).abs();
            let db = (self.pixels[a + 2] as i32 - other.pixels[a + 2] as i32).abs();
            if dr > tol || dg > tol || db > tol {
                changed += 1;
            }
        }
        changed as f64 / total as f64
    }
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

/// RGBA → JPEG-байты с заданным качеством (1–100, вне диапазона — зажимается).
pub(crate) fn encode_jpeg(img: &image::RgbaImage, quality: u8) -> Result<Vec<u8>, VisionError> {
    let rgb = image::DynamicImage::ImageRgba8(img.clone()).to_rgb8();
    let mut buf = Vec::new();
    let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, quality.clamp(1, 100));
    image::ImageEncoder::write_image(
        encoder,
        rgb.as_raw(),
        rgb.width(),
        rgb.height(),
        image::ExtendedColorType::Rgb8,
    )
    .map_err(|e| VisionError::capture(format!("JPEG-кодирование: {e}")))?;
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic() -> image::RgbaImage {
        image::RgbaImage::from_fn(320, 200, |x, y| {
            image::Rgba([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8, 255])
        })
    }

    #[test]
    fn jpeg_is_smaller_than_png_and_has_jpeg_magic() {
        let img = synthetic();
        let png = encode_png(&img).unwrap();
        let jpeg = encode_jpeg(&img, 85).unwrap();
        assert_eq!(&jpeg[..2], &[0xFF, 0xD8], "JPEG начинается с SOI-маркера");
        assert!(jpeg.len() < png.len(), "JPEG ({}) должен быть меньше PNG ({})", jpeg.len(), png.len());
        let captured = CapturedImage::new(320, 200, jpeg, ImageFormat::Jpeg);
        assert!(captured.data_url().starts_with("data:image/jpeg;base64,"));
        assert_eq!(captured.format_label(), "JPEG");
    }

    #[test]
    fn shrink_data_url_downscales_wide_images_only() {
        let img = synthetic();
        let url = image_data_url(&encode_png(&img).unwrap(), ImageFormat::Png);
        let shrunk = shrink_data_url_for_vision(&url, 160);
        assert_ne!(shrunk, url, "широкий кадр должен уменьшиться");
        let payload = shrunk.split_once(',').unwrap().1;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(payload)
            .unwrap();
        let decoded = image::load_from_memory(&bytes).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (160, 100));

        // Кадр уже лимита и невалидный ввод — без изменений.
        assert_eq!(shrink_data_url_for_vision(&url, 640), url);
        assert_eq!(shrink_data_url_for_vision("не data url", 160), "не data url");
    }

    #[test]
    fn changed_fraction_counts_pixels_above_tolerance() {
        let base = RgbaFrame::new(2, 2, vec![10, 10, 10, 255].repeat(4));
        let mut one = base.clone();
        one.pixels[0] = 100; // один пиксель (R=100 vs 10)
        assert_eq!(base.changed_fraction(&one, 20), 0.25);
        // Допуск 100 — разница 90 не считается изменением.
        assert_eq!(base.changed_fraction(&one, 100), 0.0);
        // Тот же кадр — 0, другой размер — 1.
        assert_eq!(base.changed_fraction(&base.clone(), 0), 0.0);
        assert_eq!(base.changed_fraction(&RgbaFrame::new(3, 2, vec![]), 0), 1.0);
    }

    #[test]
    fn rgba_frame_decodes_png_roundtrip() {
        let img = synthetic();
        let frame = RgbaFrame::from_encoded(&encode_png(&img).unwrap()).unwrap();
        assert_eq!((frame.width, frame.height), (320, 200));
        assert_eq!(frame.pixels.len(), 320 * 200 * 4);
        assert_eq!(frame.changed_fraction(&frame.clone(), 0), 0.0);
    }
}
