//! Захват веб-камеры.
//!
//! Linux — V4L2 через внешние утилиты (`ffmpeg`, затем `fswebcam`/`streamer`).
//! Это осознанный выбор: `nokhwa` на Linux тянет `v4l2-sys-mit` с bindgen,
//! которому нужен `libclang` — на пользовательских машинах его часто нет,
//! и сборка падает ещё до первого запуска. `ffmpeg` есть почти везде, а
//! если его нет — ошибка честно говорит, что установить.
//!
//! Windows — Media Foundation через `nokhwa` (нативная подсистема, без
//! внешних программ).

use crate::{
    encode_png, fit_width, CameraDescriptor, CapturedImage, ImageFormat, VisionError,
};

/// Захватить один кадр с камеры `index`, уменьшив до `max_width`.
///
/// Блокирующая функция: из async-кода вызывать через `spawn_blocking`.
pub fn capture_camera(index: u32, max_width: u32) -> Result<CapturedImage, VisionError> {
    let (width, height, png) = platform_capture(index, max_width)?;
    Ok(CapturedImage::new(width, height, png, ImageFormat::Png))
}

/// Список доступных камер.
pub fn list_cameras() -> Result<Vec<CameraDescriptor>, VisionError> {
    platform_list()
}

// ───────────────────────────────── Linux / прочие Unix ──────────────────────

#[cfg(not(target_os = "windows"))]
fn platform_list() -> Result<Vec<CameraDescriptor>, VisionError> {
    #[cfg(target_os = "linux")]
    {
        linux::list_cameras()
    }
    #[cfg(not(target_os = "linux"))]
    {
        Err(VisionError::BackendUnavailable(
            "камера поддерживается на Windows и Linux; на этой ОС захват камеры пока не реализован".into(),
        ))
    }
}

#[cfg(not(target_os = "windows"))]
fn platform_capture(index: u32, max_width: u32) -> Result<(u32, u32, Vec<u8>), VisionError> {
    #[cfg(target_os = "linux")]
    {
        linux::capture(index, max_width)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (index, max_width);
        Err(VisionError::BackendUnavailable(
            "камера поддерживается на Windows и Linux; на этой ОС захват камеры пока не реализован".into(),
        ))
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use std::io::Read;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    const CAPTURE_TIMEOUT: Duration = Duration::from_secs(12);

    /// /dev/videoN, у которых sysfs `index` == 0 (иначе это metadata-узел
    /// UVC-камеры — с него кадр не снимается).
    fn is_capture_node(n: u32) -> bool {
        let idx = PathBuf::from(format!("/sys/class/video4linux/video{n}/index"));
        match std::fs::read_to_string(idx) {
            Ok(s) => s.trim() == "0",
            // Нет sysfs — доверяем устройству (контейнеры/нестандартные ядра).
            Err(_) => true,
        }
    }

    pub(super) fn list_cameras() -> Result<Vec<CameraDescriptor>, VisionError> {
        let mut out = Vec::new();
        for n in 0..64u32 {
            let dev = PathBuf::from(format!("/dev/video{n}"));
            if !dev.exists() || !is_capture_node(n) {
                continue;
            }
            let name_path = format!("/sys/class/video4linux/video{n}/name");
            let name = std::fs::read_to_string(&name_path)
                .map(|s| s.trim().to_string())
                .unwrap_or_else(|_| format!("Camera {n}"));
            out.push(CameraDescriptor {
                index: n,
                description: format!("{} ({})", dev.display(), name),
                name,
            });
        }
        if out.is_empty() {
            return Err(VisionError::BackendUnavailable(
                "не найдено ни одной камеры (/dev/video*). Проверь подключение и права группы video.".into(),
            ));
        }
        Ok(out)
    }

    pub(super) fn capture(index: u32, max_width: u32) -> Result<(u32, u32, Vec<u8>), VisionError> {
        let dev = format!("/dev/video{index}");
        if !Path::new(&dev).exists() {
            return Err(VisionError::CameraNotFound(format!(
                "{dev} не существует — вызови camera_list, чтобы увидеть доступные индексы"
            )));
        }

        let bytes = match capture_with_ffmpeg(&dev) {
            Ok(b) => b,
            Err(ffmpeg_err) => match capture_with_fswebcam(&dev) {
                Ok(b) => b,
                Err(fswebcam_err) => match capture_with_streamer(&dev) {
                    Ok(b) => b,
                    Err(streamer_err) => {
                        return Err(VisionError::BackendUnavailable(format!(
                            "не удалось снять кадр с {dev}. ffmpeg: {ffmpeg_err}; \
                             fswebcam: {fswebcam_err}; streamer: {streamer_err}. \
                             Установи ffmpeg (рекомендуется) или fswebcam."
                        )))
                    }
                },
            },
        };

        decode_and_fit(&bytes, max_width)
    }

    fn decode_and_fit(bytes: &[u8], max_width: u32) -> Result<(u32, u32, Vec<u8>), VisionError> {
        let img = image::load_from_memory(bytes)
            .map_err(|e| VisionError::capture(format!("декодирование кадра камеры: {e}")))?;
        let img = fit_width(img, max_width);
        let rgba = img.to_rgba8();
        let png = encode_png(&rgba)?;
        Ok((rgba.width(), rgba.height(), png))
    }

    fn capture_with_ffmpeg(dev: &str) -> Result<Vec<u8>, String> {
        let mut cmd = Command::new("ffmpeg");
        cmd.args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "v4l2",
            "-thread_queue_size",
            "1",
            "-i",
            dev,
            // Первые кадры V4L2 часто чёрные (экспозиция/прогрев сенсора) —
            // отбрасываем 5 кадров, затем берём один.
            "-vf",
            "select=gte(n\\,5)",
            "-frames:v",
            "1",
            "-f",
            "image2pipe",
            "-vcodec",
            "png",
            "-",
        ]);
        run_with_timeout(&mut cmd, CAPTURE_TIMEOUT)
    }

    fn capture_with_fswebcam(dev: &str) -> Result<Vec<u8>, String> {
        let tmp = temp_path("fswebcam", "png");
        let out = Command::new("fswebcam")
            .args(["-d", dev, "--no-banner", "--skip", "5", "--png", "0"])
            .arg(&tmp)
            .output()
            .map_err(|e| format!("fswebcam не запускается: {e}"))?;
        let bytes = std::fs::read(&tmp);
        let _ = std::fs::remove_file(&tmp);
        if !out.status.success() {
            return Err(format!(
                "код {:?}: {}",
                out.status.code(),
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        bytes.map_err(|e| format!("чтение файла fswebcam: {e}"))
    }

    fn capture_with_streamer(dev: &str) -> Result<Vec<u8>, String> {
        let tmp = temp_path("streamer", "jpeg");
        let out = Command::new("streamer")
            .args(["-q", "-c", dev, "-b", "32", "-s", "1280x720", "-o"])
            .arg(&tmp)
            .output()
            .map_err(|e| format!("streamer не запускается: {e}"))?;
        let bytes = std::fs::read(&tmp);
        let _ = std::fs::remove_file(&tmp);
        if !out.status.success() {
            return Err(format!("код {:?}", out.status.code()));
        }
        bytes.map_err(|e| format!("чтение файла streamer: {e}"))
    }

    fn temp_path(tool: &str, ext: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "heph_{tool}_{}_{}.{ext}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0)
        ))
    }

    /// Запуск с таймаутом: камера может «зависнуть» на открытии, а ход
    /// агента ждать бесконечно не должен. stdout/stderr читаются в
    /// отдельных потоках, чтобы пайпы не переполнились.
    fn run_with_timeout(
        cmd: &mut Command,
        timeout: Duration,
    ) -> Result<Vec<u8>, String> {
        let mut child = cmd
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("не запускается: {e}"))?;

        let mut stdout = child.stdout.take().expect("stdout piped");
        let mut stderr = child.stderr.take().expect("stderr piped");
        let out_handle = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stdout.read_to_end(&mut buf);
            buf
        });
        let err_handle = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stderr.read_to_end(&mut buf);
            String::from_utf8_lossy(&buf).trim().to_string()
        });

        let started = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    let out = out_handle.join().unwrap_or_default();
                    let err = err_handle.join().unwrap_or_default();
                    if !status.success() {
                        return Err(format!("код {:?}: {err}", status.code()));
                    }
                    if out.is_empty() {
                        return Err(format!("пустой кадр. stderr: {err}"));
                    }
                    return Ok(out);
                }
                Ok(None) => {
                    if started.elapsed() > timeout {
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = out_handle.join();
                        let _ = err_handle.join();
                        return Err(format!("таймаут {:?}", timeout));
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(e) => return Err(format!("ожидание процесса: {e}")),
            }
        }
    }
}

// ─────────────────────────────────── Windows ────────────────────────────────

#[cfg(target_os = "windows")]
fn platform_list() -> Result<Vec<CameraDescriptor>, VisionError> {
    use nokhwa::query;
    use nokhwa::utils::ApiBackend;

    let cameras = query(ApiBackend::Auto)
        .map_err(|e| VisionError::BackendUnavailable(format!("опрос камер (Media Foundation): {e}")))?;
    if cameras.is_empty() {
        return Err(VisionError::BackendUnavailable(
            "Windows не вернул ни одной камеры. Проверь, что камера подключена и разрешена в Параметры → Конфиденциальность → Камера.".into(),
        ));
    }
    Ok(cameras
        .iter()
        .enumerate()
        .map(|(i, c)| CameraDescriptor {
            index: i as u32,
            name: c.human_name(),
            description: format!("{} — {}", c.description(), c.misc()),
        })
        .collect())
}

#[cfg(target_os = "windows")]
fn platform_capture(index: u32, max_width: u32) -> Result<(u32, u32, Vec<u8>), VisionError> {
    use nokhwa::pixel_format::RgbFormat;
    use nokhwa::utils::{CameraIndex, RequestedFormat, RequestedFormatType};
    use nokhwa::Camera;

    let format = RequestedFormat::new::<RgbFormat>(RequestedFormatType::AbsoluteHighestResolution);
    let mut camera = Camera::new(CameraIndex::Index(index), format).map_err(|e| {
        VisionError::CameraNotFound(format!(
            "камера #{index} не открылась: {e}. Вызови camera_list для списка индексов"
        ))
    })?;
    camera
        .open_stream()
        .map_err(|e| VisionError::capture(format!("открытие потока камеры: {e}")))?;
    let frame = camera
        .frame()
        .map_err(|e| VisionError::capture(format!("получение кадра: {e}")))?;
    let rgb = frame
        .decode_image::<RgbFormat>()
        .map_err(|e| VisionError::capture(format!("декодирование кадра: {e}")))?;

    let dyn_img = image::DynamicImage::ImageRgb8(rgb);
    let img = fit_width(dyn_img, max_width);
    let rgba = img.to_rgba8();
    let png = encode_png(&rgba)?;
    Ok((rgba.width(), rgba.height(), png))
}
