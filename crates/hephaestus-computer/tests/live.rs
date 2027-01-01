//! Живая проверка подключения к системе ввода. НИЧЕГО не нажимает и не
//! двигает — только читает размер экрана и позицию курсора.
//!
//! ```text
//! cargo test -p hephaestus-computer --test live -- --ignored --nocapture
//! ```

#[test]
#[ignore = "требует графическую сессию"]
fn info_live() {
    let info = hephaestus_computer::info().expect("подключение к системе ввода");
    assert!(info.screen_width > 0 && info.screen_height > 0);
    println!(
        "экран {}×{}, курсор ({}, {})",
        info.screen_width, info.screen_height, info.mouse_x, info.mouse_y
    );
}
