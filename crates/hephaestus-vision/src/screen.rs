//! Захват экрана/монитора через `xcap`.
//!
//! xcap 0.4.x выбран специально: он собирается без `pipewire` и
//! `libpipewire-0.3-dev` (в отличие от 0.9.x), а на Linux умеет и X11
//! (xcb), и Wayland (GNOME Shell DBus / xdg-desktop-portal).

use crate::{encode_png, fit_width, CapturedImage, MonitorDescriptor, VisionError};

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

/// Снять экран. `monitor = None` — основной монитор (primary), иначе
/// индекс из `list_monitors`.
///
/// Блокирующая функция: из async-кода вызывать через `spawn_blocking`.
pub fn capture_screen(monitor: Option<u32>, max_width: u32) -> Result<CapturedImage, VisionError> {
    let monitors = xcap::Monitor::all().map_err(|e| {
        VisionError::BackendUnavailable(format!("не удалось получить список мониторов: {e}"))
    })?;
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

    let dyn_img = image::DynamicImage::ImageRgba8(rgba);
    let img = fit_width(dyn_img, max_width);
    let rgba = img.to_rgba8();
    let png = encode_png(&rgba)?;
    Ok(CapturedImage {
        width: rgba.width(),
        height: rgba.height(),
        png,
    })
}
