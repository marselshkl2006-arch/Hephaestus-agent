//! Живые проверки захвата. По умолчанию `#[ignore]`: на CI/без камеры и
//! дисплея они не должны ронять обычный `cargo test`.
//!
//! Запуск вручную:
//! ```text
//! cargo test -p hephaestus-vision --test live -- --ignored --nocapture
//! ```

use hephaestus_vision::{camera, screen};

#[test]
#[ignore = "требует реальную камеру"]
fn list_cameras_live() {
    match camera::list_cameras() {
        Ok(cams) => {
            assert!(!cams.is_empty());
            for c in cams {
                println!("camera #{}: {} — {}", c.index, c.name, c.description);
            }
        }
        Err(e) => println!("камеры недоступны: {e}"),
    }
}

#[test]
#[ignore = "требует реальную камеру"]
fn capture_camera_live() {
    let img = camera::capture_camera(0, 640).expect("снимок с камеры");
    assert!(img.width > 0 && img.height > 0);
    assert!(!img.bytes.is_empty());
    println!(
        "камера: {}×{}, {} {} КБ, data URL {} символов",
        img.width,
        img.height,
        img.format_label(),
        img.size_kb(),
        img.data_url().len()
    );
    std::fs::write("/tmp/hephaestus-camera-smoke.png", &img.bytes).unwrap();
}

#[test]
#[ignore = "требует графическую сессию"]
fn list_monitors_live() {
    let monitors = screen::list_monitors().expect("список мониторов");
    assert!(!monitors.is_empty());
    for m in monitors {
        println!(
            "monitor #{}: {} {}×{} @ ({},{}) primary={}",
            m.index, m.name, m.width, m.height, m.x, m.y, m.primary
        );
    }
}

#[test]
#[ignore = "требует графическую сессию"]
fn capture_screen_jpeg_region_live() {
    use hephaestus_vision::screen::{capture_screen_with_options, CaptureRegion, ScreenCaptureOptions};
    use hephaestus_vision::ImageFormat;
    use std::time::Instant;

    let t = Instant::now();
    let full_png = capture_screen_with_options(&ScreenCaptureOptions::default())
        .expect("полный PNG-снимок");
    let png_ms = t.elapsed().as_millis();

    let t = Instant::now();
    let full_jpeg = capture_screen_with_options(&ScreenCaptureOptions {
        format: ImageFormat::Jpeg,
        jpeg_quality: 85,
        ..Default::default()
    })
    .expect("полный JPEG-снимок");
    let jpeg_ms = t.elapsed().as_millis();

    let t = Instant::now();
    let region = capture_screen_with_options(&ScreenCaptureOptions {
        format: ImageFormat::Jpeg,
        jpeg_quality: 85,
        region: Some(CaptureRegion { x: 10, y: 20, width: 900, height: 600 }),
        ..Default::default()
    })
    .expect("JPEG-область");
    let region_ms = t.elapsed().as_millis();

    assert_eq!((full_png.width, full_png.height), (full_jpeg.width, full_jpeg.height));
    assert_eq!((region.width, region.height), (900, 600));
    assert_eq!(full_jpeg.format, ImageFormat::Jpeg);
    println!(
        "PNG {}×{} {} КБ ({} мс); JPEG {}×{} {} КБ ({} мс); region JPEG {}×{} {} КБ ({} мс)",
        full_png.width, full_png.height, full_png.size_kb(), png_ms,
        full_jpeg.width, full_jpeg.height, full_jpeg.size_kb(), jpeg_ms,
        region.width, region.height, region.size_kb(), region_ms,
    );
    println!(
        "data URL: PNG {} символов → JPEG {} символов",
        full_png.data_url().len(),
        full_jpeg.data_url().len()
    );
    assert!(full_jpeg.bytes.len() < full_png.bytes.len(), "JPEG должен быть меньше PNG");
}

#[test]
#[ignore = "требует графическую сессию"]
fn capture_screen_live() {
    let img = screen::capture_screen(None, 1280).expect("снимок экрана");
    assert!(img.width > 0 && img.height > 0);
    assert!(!img.bytes.is_empty());
    println!(
        "экран: {}×{}, {} {} КБ, data URL {} символов",
        img.width,
        img.height,
        img.format_label(),
        img.size_kb(),
        img.data_url().len()
    );
    std::fs::write("/tmp/hephaestus-screen-smoke.png", &img.bytes).unwrap();
}
