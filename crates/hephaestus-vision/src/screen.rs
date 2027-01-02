//! Захват экрана/монитора через `xcap`.
//!
//! xcap 0.4.x выбран специально: он собирается без `pipewire` и
//! `libpipewire-0.3-dev` (в отличие от 0.9.x), а на Linux умеет и X11
//! (xcb), и Wayland (GNOME Shell DBus / xdg-desktop-portal).

use crate::{
    encode_jpeg, encode_png, fit_width, CapturedImage, ImageFormat, MonitorDescriptor, RgbaFrame,
    VisionError,
};

/// Качество JPEG для снимков экрана по умолчанию: текст/UI остаётся
/// читаемым, а размер в разы меньше PNG (быстрее base64, передача и
/// декодирование vision-моделью).
pub const DEFAULT_JPEG_QUALITY: u8 = 85;

/// Прямоугольник на нативном снимке экрана (в пикселях полного кадра).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureRegion {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Параметры захвата экрана.
#[derive(Debug, Clone, Copy)]
pub struct ScreenCaptureOptions {
    pub monitor: Option<u32>,
    /// Максимальная ширина результата (0 = нативно, без масштабирования).
    pub max_width: u32,
    /// Необязательная область нативного кадра (до масштабирования).
    pub region: Option<CaptureRegion>,
    pub format: ImageFormat,
    /// Качество JPEG 1–100 (используется при `format == Jpeg`).
    pub jpeg_quality: u8,
}

impl Default for ScreenCaptureOptions {
    fn default() -> Self {
        Self {
            monitor: None,
            max_width: 0,
            region: None,
            format: ImageFormat::Png,
            jpeg_quality: DEFAULT_JPEG_QUALITY,
        }
    }
}

/// Список мониторов. Индекс в списке — то, что принимает `capture_screen`.
pub fn list_monitors() -> Result<Vec<MonitorDescriptor>, VisionError> {
    let monitors = xcap::Monitor::all().map_err(|e| {
        VisionError::BackendUnavailable(format!(
            "не удалось получить список мониторов: {e}. \
             Linux: проверь DISPLAY (X11) или WAYLAND_DISPLAY/portal; \
             Windows: запуск в интерактивной сессии (не в службе)."
        ))
    })?;
    if monitors.is_empty() {
        return Err(VisionError::BackendUnavailable(
            "система вернула пустой список мониторов".into(),
        ));
    }

    Ok(monitors
        .iter()
        .enumerate()
        .map(|(i, m)| MonitorDescriptor {
            index: i as u32,
            id: m.id().unwrap_or(0),
            name: m.name().unwrap_or_else(|_| format!("Monitor {i}")),
            width: m.width().unwrap_or(0),
            height: m.height().unwrap_or(0),
            x: m.x().unwrap_or(0),
            y: m.y().unwrap_or(0),
            primary: m.is_primary().unwrap_or(i == 0),
        })
        .collect())
}

/// Нативное разрешение кадра, который отдаёт `capture_screen` (без области и
/// без уменьшения). На KDE/Wayland xcap сообщает в `list_monitors`
/// логический размер (например, 1807×1129), а реальный кадр `capture_image`
/// приходит в физических пикселях (2880×1800) — именно в этой сетке модель
/// видит координаты на снимке.
pub fn native_screen_size(monitor: Option<u32>) -> Result<(u32, u32), VisionError> {
    let monitors = xcap::Monitor::all()
        .map_err(|e| VisionError::BackendUnavailable(format!("не удалось получить список мониторов: {e}")))?;
    if monitors.is_empty() {
        return Err(VisionError::BackendUnavailable(
            "система вернула пустой список мониторов".into(),
        ));
    }
    let chosen = match monitor {
        Some(idx) => monitors.get(idx as usize).ok_or_else(|| {
            VisionError::MonitorNotFound(format!(
                "монитор #{idx} не найден (доступно: 0..{})",
                monitors.len().saturating_sub(1)
            ))
        })?,
        None => monitors
            .iter()
            .find(|m| m.is_primary().unwrap_or(false))
            .unwrap_or(&monitors[0]),
    };
    let rgba = chosen
        .capture_image()
        .map_err(|e| VisionError::capture(format!("снимок экрана: {e}")))?;
    Ok((rgba.width(), rgba.height()))
}

/// Снять экран с параметрами (формат, область, масштаб).
///
/// Блокирующая функция: из async-кода вызывать через `spawn_blocking`.
pub fn capture_screen_with_options(
    opts: &ScreenCaptureOptions,
) -> Result<CapturedImage, VisionError> {
    let monitors = xcap::Monitor::all()
        .map_err(|e| VisionError::BackendUnavailable(format!("не удалось получить список мониторов: {e}")))?;
    if monitors.is_empty() {
        return Err(VisionError::BackendUnavailable(
            "система вернула пустой список мониторов".into(),
        ));
    }

    let chosen = match opts.monitor {
        Some(idx) => monitors.get(idx as usize).ok_or_else(|| {
            VisionError::MonitorNotFound(format!(
                "монитор #{idx} не найден (доступно: 0..{})",
                monitors.len().saturating_sub(1)
            ))
        })?,
        None => monitors
            .iter()
            .find(|m| m.is_primary().unwrap_or(false))
            .unwrap_or(&monitors[0]),
    };

    let rgba = chosen
        .capture_image()
        .map_err(|e| VisionError::capture(format!("снимок экрана: {e}")))?;

    let mut dyn_img = image::DynamicImage::ImageRgba8(rgba);

    // Область задаётся в координатах нативного кадра (до fit_width) — так
    // её можно совместить с координатами полного снимка screen_capture.
    if let Some(r) = opts.region {
        let full_w = dyn_img.width();
        let full_h = dyn_img.height();
        if r.width == 0 || r.height == 0 {
            return Err(VisionError::capture(
                "region: width и height должны быть больше 0",
            ));
        }
        if r.x >= full_w || r.y >= full_h {
            return Err(VisionError::capture(format!(
                "region ({},{}) вне кадра {full_w}×{full_h}",
                r.x, r.y
            )));
        }
        let cw = r.width.min(full_w - r.x);
        let ch = r.height.min(full_h - r.y);
        dyn_img = dyn_img.crop_imm(r.x, r.y, cw, ch);
    }

    let img = fit_width(dyn_img, opts.max_width);
    let rgba = img.to_rgba8();
    let bytes = match opts.format {
        ImageFormat::Png => encode_png(&rgba)?,
        ImageFormat::Jpeg => encode_jpeg(&rgba, opts.jpeg_quality)?,
    };
    Ok(CapturedImage::new(rgba.width(), rgba.height(), bytes, opts.format))
}

/// Снять экран. `monitor = None` — основной монитор (primary), иначе
/// индекс из `list_monitors`. Совместимая обёртка: PNG без области.
///
/// Блокирующая функция: из async-кода вызывать через `spawn_blocking`.
pub fn capture_screen(monitor: Option<u32>, max_width: u32) -> Result<CapturedImage, VisionError> {
    capture_screen_with_options(&ScreenCaptureOptions {
        monitor,
        max_width,
        ..Default::default()
    })
}

/// Вырезать область `region` из готового снимка (PNG/JPEG-байты),
/// при необходимости уменьшить до `max_width` (0 — без уменьшения) и вернуть
/// новый PNG-снимок. Используется для OCR только по активному окну: меньше
/// площадь — быстрее tesseract и меньше фонового мусора с рабочего стола.
pub fn crop_captured(
    img: &CapturedImage,
    region: CaptureRegion,
    max_width: u32,
) -> Result<CapturedImage, VisionError> {
    if region.width == 0 || region.height == 0 {
        return Err(VisionError::capture("crop_captured: пустая область"));
    }
    let dynimg = image::load_from_memory(&img.bytes)
        .map_err(|e| VisionError::capture(format!("crop_captured: декодирование снимка: {e}")))?;
    let (iw, ih) = (dynimg.width(), dynimg.height());
    let x = region.x.min(iw.saturating_sub(1));
    let y = region.y.min(ih.saturating_sub(1));
    let w = region.width.min(iw - x).max(1);
    let h = region.height.min(ih - y).max(1);
    let cropped = fit_width(dynimg.crop_imm(x, y, w, h), max_width);
    let rgba = cropped.to_rgba8();
    let (out_w, out_h) = (rgba.width(), rgba.height());
    let bytes = encode_png(&rgba)?;
    Ok(CapturedImage::new(out_w, out_h, bytes, ImageFormat::Png))
}

/// Снять экран сразу в RGBA (без PNG/JPEG-кодирования) — для быстрых
/// сравнений кадров «экран изменился / стабилизировался» (wait_for_change,
/// wait_for_idle). `max_width = 0` — нативно; меньшее значение уменьшает
/// кадр (сравнение по уменьшенному кадру быстрее и устойчивее к шуму).
///
/// Блокирующая функция: из async-кода вызывать через `spawn_blocking`.
pub fn capture_screen_rgba(monitor: Option<u32>, max_width: u32) -> Result<RgbaFrame, VisionError> {
    let monitors = xcap::Monitor::all()
        .map_err(|e| VisionError::BackendUnavailable(format!("не удалось получить список мониторов: {e}")))?;
    if monitors.is_empty() {
        return Err(VisionError::BackendUnavailable(
            "система вернула пустой список мониторов".into(),
        ));
    }
    let chosen = match monitor {
        Some(idx) => monitors.get(idx as usize).ok_or_else(|| {
            VisionError::MonitorNotFound(format!(
                "монитор #{idx} не найден (доступно: 0..{})",
                monitors.len().saturating_sub(1)
            ))
        })?,
        None => monitors
            .iter()
            .find(|m| m.is_primary().unwrap_or(false))
            .unwrap_or(&monitors[0]),
    };
    let rgba = chosen
        .capture_image()
        .map_err(|e| VisionError::capture(format!("снимок экрана: {e}")))?;
    let img = fit_width(image::DynamicImage::ImageRgba8(rgba), max_width);
    let rgba = img.to_rgba8();
    Ok(RgbaFrame::new(rgba.width(), rgba.height(), rgba.into_raw()))
}
