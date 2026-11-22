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
    assert!(!img.png.is_empty());
    println!(
        "камера: {}×{}, PNG {} КБ, data URL {} символов",
        img.width,
        img.height,
        img.size_kb(),
        img.data_url().len()
    );
    std::fs::write("/tmp/hephaestus-camera-smoke.png", &img.png).unwrap();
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
fn capture_screen_live() {
    let img = screen::capture_screen(None, 1280).expect("снимок экрана");
    assert!(img.width > 0 && img.height > 0);
    assert!(!img.png.is_empty());
    println!(
        "экран: {}×{}, PNG {} КБ, data URL {} символов",
        img.width,
        img.height,
        img.size_kb(),
        img.data_url().len()
    );
    std::fs::write("/tmp/hephaestus-screen-smoke.png", &img.png).unwrap();
}
