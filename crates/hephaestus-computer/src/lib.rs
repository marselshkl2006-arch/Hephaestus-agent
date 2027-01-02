//! `hephaestus-computer` — низкоуровневый computer use.
//!
//! Крейт только симулирует ввод через `enigo`; никаких разрешений и
//! политик здесь нет — это делает основной крейт
//! (`src/tools/computer_tools.rs`) через `PermissionManager`.
//!
//! Платформы: Windows, Linux (X11/XWayland; Wayland — если композитор
//! поддерживает wlr-virtual-pointer), macOS.

use std::thread::sleep;
use std::time::Duration;

use enigo::{
    Axis, Button, Coordinate, Direction, Enigo, Key, Keyboard, Mouse, Settings,
};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ComputerError {
    #[error("не удалось подключиться к системе ввода: {0}")]
    Connect(String),
    #[error("ошибка ввода: {0}")]
    Input(String),
    #[error("неизвестная клавиша: {0}")]
    UnknownKey(String),
    #[error("некорректный аргумент: {0}")]
    Invalid(String),
}

fn enigo() -> Result<Enigo, ComputerError> {
    Enigo::new(&Settings::default())
        .map_err(|e| ComputerError::Connect(e.to_string()))
}

/// Enigo для key_down: удержание должно пережить возврат из функции, а
/// Enigo по умолчанию отпускает свои зажатые клавиши в Drop. Поэтому
/// авто-отпускание выключаем и отпускаем клавиши явно в key_up /
/// аварийной очистке.
fn enigo_keep_held() -> Result<Enigo, ComputerError> {
    Enigo::new(&Settings {
        release_keys_when_dropped: false,
        ..Settings::default()
    })
    .map_err(|e| ComputerError::Connect(e.to_string()))
}

fn map_input(e: enigo::InputError) -> ComputerError {
    ComputerError::Input(e.to_string())
}

fn x11_err<E: std::fmt::Display>(e: E) -> ComputerError {
    ComputerError::Input(e.to_string())
}

/// Состояние экрана и курсора. Ничего не нажимает и не двигает.
#[derive(Debug, Clone, Copy)]
pub struct ComputerInfo {
    pub screen_width: i32,
    pub screen_height: i32,
    pub mouse_x: i32,
    pub mouse_y: i32,
}

pub fn info() -> Result<ComputerInfo, ComputerError> {
    let enigo = enigo()?;
    let (screen_width, screen_height) = enigo.main_display().map_err(map_input)?;
    let (mouse_x, mouse_y) = enigo.location().map_err(map_input)?;
    Ok(ComputerInfo {
        screen_width,
        screen_height,
        mouse_x,
        mouse_y,
    })
}

/// Переместить курсор в абсолютные координаты экрана.
pub fn move_mouse(x: i32, y: i32) -> Result<(), ComputerError> {
    let mut enigo = enigo()?;
    enigo
        .move_mouse(x, y, Coordinate::Abs)
        .map_err(map_input)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

impl MouseButton {
    pub fn parse(s: &str) -> Result<Self, ComputerError> {
        match s.trim().to_lowercase().as_str() {
            "left" | "л" | "левая" => Ok(Self::Left),
            "right" | "п" | "правая" => Ok(Self::Right),
            "middle" | "средняя" => Ok(Self::Middle),
            other => Err(ComputerError::Invalid(format!(
                "кнопка '{other}' (допустимо: left, right, middle)"
            ))),
        }
    }

    fn to_enigo(self) -> Button {
        match self {
            Self::Left => Button::Left,
            Self::Right => Button::Right,
            Self::Middle => Button::Middle,
        }
    }
}

/// Клик(и) мышью. Если переданы `at`, сначала перемещает курсор.
pub fn click(
    button: MouseButton,
    count: u8,
    at: Option<(i32, i32)>,
) -> Result<(), ComputerError> {
    if count == 0 || count > 5 {
        return Err(ComputerError::Invalid(
            "count должен быть от 1 до 5".to_string(),
        ));
    }
    let mut enigo = enigo()?;
    if let Some((x, y)) = at {
        enigo
            .move_mouse(x, y, Coordinate::Abs)
            .map_err(map_input)?;
        sleep(Duration::from_millis(60));
    }
    for _ in 0..count {
        enigo
            .button(button.to_enigo(), Direction::Click)
            .map_err(map_input)?;
        if count > 1 {
            sleep(Duration::from_millis(80));
        }
    }
    Ok(())
}

/// Прокрутка: положительное значение — вниз/вправо.
pub fn scroll(amount: i32, horizontal: bool) -> Result<(), ComputerError> {
    if amount == 0 {
        return Err(ComputerError::Invalid("amount не может быть 0".to_string()));
    }
    if amount.abs() > 50 {
        return Err(ComputerError::Invalid(
            "amount ограничен ±50 за один вызов".to_string(),
        ));
    }
    let mut enigo = enigo()?;
    let axis = if horizontal {
        Axis::Horizontal
    } else {
        Axis::Vertical
    };
    enigo.scroll(amount, axis).map_err(map_input)
}

/// Нажать и оставить удерживаемыми клавиши (для drag с модификатором,
/// Shift-выделения, Ctrl-клика). Пара к `key_up`.
pub fn key_down(keys: &[String]) -> Result<(), ComputerError> {
    let parsed = parse_key_list(keys)?;
    let mut enigo = enigo_keep_held()?;
    let mut pressed: Vec<Key> = Vec::new();
    for key in &parsed {
        if let Err(e) = enigo.key(*key, Direction::Press) {
            // Не оставлять уже зажатые клавиши при частичной ошибке.
            for p in pressed.iter().rev() {
                let _ = enigo.key(*p, Direction::Release);
            }
            return Err(map_input(e));
        }
        pressed.push(*key);
        sleep(Duration::from_millis(20));
    }
    Ok(())
}

/// Отпустить клавиши, удерживаемые после `key_down`. Порядок обратный
/// переданному (модификаторы отпускаются последними).
pub fn key_up(keys: &[String]) -> Result<(), ComputerError> {
    let parsed = parse_key_list(keys)?;
    let mut enigo = enigo()?;
    let mut first_err: Option<ComputerError> = None;
    for key in parsed.iter().rev() {
        // Пытаемся отпустить ВСЕ клавиши, даже если одна не отпустилась.
        if let Err(e) = enigo.key(*key, Direction::Release) {
            if first_err.is_none() {
                first_err = Some(map_input(e));
            }
        }
        sleep(Duration::from_millis(20));
    }
    match first_err {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// Drag: зажать кнопку в `from`, плавно (ease-in-out) провести в `to`,
/// отпустить. Отпускание выполняется и при ошибке перемещения.
pub fn drag(
    button: MouseButton,
    from: (i32, i32),
    to: (i32, i32),
    duration_ms: u64,
) -> Result<(), ComputerError> {
    if !(50..=10_000).contains(&duration_ms) {
        return Err(ComputerError::Invalid(
            "duration_ms должен быть от 50 до 10000".to_string(),
        ));
    }
    if from == to {
        return Err(ComputerError::Invalid(
            "drag: начальная и конечная точки совпадают".to_string(),
        ));
    }
    let mut enigo = enigo()?;
    enigo
        .move_mouse(from.0, from.1, Coordinate::Abs)
        .map_err(map_input)?;
    sleep(Duration::from_millis(60));
    enigo
        .button(button.to_enigo(), Direction::Press)
        .map_err(map_input)?;
    sleep(Duration::from_millis(40));

    let steps = (duration_ms / 16).clamp(4, 120);
    let per_step = Duration::from_millis((duration_ms / steps).max(1));
    let mut move_result: Result<(), ComputerError> = Ok(());
    for i in 1..=steps {
        let t = i as f64 / steps as f64;
        let s = t * t * (3.0 - 2.0 * t);
        let x = from.0 + ((to.0 - from.0) as f64 * s).round() as i32;
        let y = from.1 + ((to.1 - from.1) as f64 * s).round() as i32;
        if let Err(e) = enigo.move_mouse(x, y, Coordinate::Abs) {
            move_result = Err(map_input(e));
            break;
        }
        sleep(per_step);
    }
    sleep(Duration::from_millis(60));
    let release_result = enigo
        .button(button.to_enigo(), Direction::Release)
        .map_err(map_input);
    move_result?;
    release_result
}

/// Вставить Unicode-текст через X11 CLIPBOARD + Ctrl+V.
/// Нужен для canvas-редакторов (Figma), которые не принимают Wayland
/// `commit_string`, но понимают вставку из буфера.
#[cfg(target_os = "linux")]
fn paste_unicode_via_clipboard(text: &str) -> Result<(), ComputerError> {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{
        Atom, AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, PropMode,
        SelectionNotifyEvent, WindowClass,
    };
    use x11rb::wrapper::ConnectionExt as _;

    let (conn, screen_num) =
        x11rb::connect(None).map_err(|e| ComputerError::Connect(e.to_string()))?;
    let root = conn.setup().roots[screen_num].root;
    let win = conn
        .generate_id()
        .map_err(|e| ComputerError::Input(e.to_string()))?;
    conn.create_window(
        0,
        win,
        root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::INPUT_OUTPUT,
        0,
        &CreateWindowAux::new(),
    )
    .map_err(x11_err)?;

    let intern = |name: &[u8]| -> Result<Atom, ComputerError> {
        conn.intern_atom(false, name)
            .map_err(x11_err)?
            .reply()
            .map(|r| r.atom)
            .map_err(x11_err)
    };
    let clipboard = intern(b"CLIPBOARD")?;
    let targets = intern(b"TARGETS")?;
    let utf8_string = intern(b"UTF8_STRING")?;
    let plain_utf8 = intern(b"text/plain;charset=utf-8")?;
    let plain_upper = intern(b"text/plain;charset=UTF-8")?;
    let plain = intern(b"text/plain")?;
    let string_atom: Atom = AtomEnum::STRING.into();
    let atom_type: Atom = AtomEnum::ATOM.into();

    conn.set_selection_owner(win, clipboard, 0u32)
        .map_err(x11_err)?;
    conn.flush().map_err(x11_err)?;
    let owner = conn
        .get_selection_owner(clipboard)
        .map_err(x11_err)?
        .reply()
        .map_err(x11_err)?
        .owner;
    if owner != win {
        return Err(ComputerError::Input(
            "не удалось занять X11-буфер обмена".to_string(),
        ));
    }

    let text_owned = text.to_string();
    std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + Duration::from_millis(8000);
        while std::time::Instant::now() < deadline {
            loop {
                match conn.poll_for_event() {
                    Ok(Some(x11rb::protocol::Event::SelectionRequest(req))) => {
                        let property = if req.property == 0 {
                            req.target
                        } else {
                            req.property
                        };
                        let ok = if req.target == targets {
                            let list: [Atom; 4] =
                                [utf8_string, plain_utf8, plain_upper, string_atom];
                            conn.change_property32(
                                PropMode::REPLACE,
                                req.requestor,
                                property,
                                atom_type,
                                &list,
                            )
                            .is_ok()
                        } else if req.target == utf8_string
                            || req.target == plain_utf8
                            || req.target == plain_upper
                            || req.target == plain
                            || req.target == string_atom
                        {
                            conn.change_property8(
                                PropMode::REPLACE,
                                req.requestor,
                                property,
                                req.target,
                                text_owned.as_bytes(),
                            )
                            .is_ok()
                        } else {
                            false
                        };
                        let resp = SelectionNotifyEvent {
                            response_type: 31, // SelectionNotify
                            sequence: 0,
                            time: req.time,
                            requestor: req.requestor,
                            selection: req.selection,
                            target: req.target,
                            property: if ok { property } else { 0 },
                        };
                        let _ = conn.send_event(
                            false,
                            req.requestor,
                            EventMask::NO_EVENT,
                            resp,
                        );
                        let _ = conn.flush();
                    }
                    Ok(Some(x11rb::protocol::Event::SelectionClear(_))) => return,
                    Ok(Some(_)) => {}
                    Ok(None) => break,
                    Err(_) => return,
                }
            }
            sleep(Duration::from_millis(15));
        }
        let _ = conn.destroy_window(win);
        let _ = conn.flush();
    });

    // Дать X-серверу/Chrome увидеть нового владельца CLIPBOARD.
    sleep(Duration::from_millis(800));
    let res = press_keys(&["ctrl".to_string(), "v".to_string()]);
    sleep(Duration::from_millis(200));
    res
}

/// Напечатать текст (Unicode, включая кириллицу). Не для горячих клавиш.
pub fn type_text(text: &str) -> Result<(), ComputerError> {
    if text.is_empty() {
        return Err(ComputerError::Invalid("пустой текст".to_string()));
    }
    if text.chars().count() > 10_000 {
        return Err(ComputerError::Invalid(
            "текст длиннее 10 000 символов — разбей на части".to_string(),
        ));
    }
    if text.contains('\0') {
        return Err(ComputerError::Invalid("текст содержит NUL".to_string()));
    }
    let mut enigo = enigo()?;
    // На некоторых полях (canvas-редактор Figma) Wayland commit_string
    // игнорируется. HEPHAESTUS_TYPE_TEXT_KEYS=1 печатает посимвольно
    // через виртуальную клавиатуру (Key::Unicode).
    if std::env::var("HEPHAESTUS_TYPE_TEXT_KEYS").ok().as_deref() == Some("1") {
        // Текст с буквами (кириллица, hex, «Figma») идёт через буфер обмена:
        // посимвольный Key::Unicode ломает раскладку/регистр в полях Figma.
        // Туда же — любые НЕ-цифры ('.', '-', ',' и т.п.): Key::Unicode('.')
        // зависит от текущей раскладки (в ru-раскладке даёт «ю»), а вставка
        // из буфера обмена не зависит от языка ввода.
        #[cfg(target_os = "linux")]
        if should_paste_via_clipboard(text) {
            return paste_unicode_via_clipboard(text);
        }
        for ch in text.chars() {
            let key = match ch {
                '\n' => Key::Return,
                '\r' => continue,
                '\t' => Key::Tab,
                ' ' => Key::Space,
                other => Key::Unicode(other),
            };
            enigo.key(key, Direction::Click).map_err(map_input)?;
            sleep(Duration::from_millis(12));
        }
        return Ok(());
    }
    enigo.text(text).map_err(map_input)
}

fn parse_key_list(keys: &[String]) -> Result<Vec<Key>, ComputerError> {
    if keys.is_empty() {
        return Err(ComputerError::Invalid("список клавиш пуст".to_string()));
    }
    if keys.len() > 5 {
        return Err(ComputerError::Invalid(
            "не больше 5 клавиш в комбинации".to_string(),
        ));
    }
    keys.iter().map(|k| parse_key(k)).collect()
}

/// Порядок аккорда: модификаторы нажимаются первыми, даже если модель
/// перечислила их после клавиши (`["a","Control"]` → `Control+a`, иначе
/// в текст успевает вставиться лишняя «a»).
fn modifiers_first(keys: &mut [Key]) {
    keys.sort_by_key(|k| {
        if matches!(k, Key::Control | Key::Shift | Key::Alt | Key::Meta) {
            0
        } else {
            1
        }
    });
}

/// Нажать комбинацию клавиш (chord): `["ctrl","shift","t"]`.
/// Модификаторы нажимаются первыми, клавиши отпускаются в обратном.
pub fn press_keys(keys: &[String]) -> Result<(), ComputerError> {
    let mut parsed = parse_key_list(keys)?;
    modifiers_first(&mut parsed);

    let mut enigo = enigo()?;
    for key in &parsed {
        enigo
            .key(*key, Direction::Press)
            .map_err(map_input)?;
        sleep(Duration::from_millis(20));
    }
    for key in parsed.iter().rev() {
        enigo
            .key(*key, Direction::Release)
            .map_err(map_input)?;
        sleep(Duration::from_millis(20));
    }
    Ok(())
}

/// Разбор имени клавиши. Регистр и синонимы — человеческие.
pub fn parse_key(name: &str) -> Result<Key, ComputerError> {
    let n = name.trim().to_lowercase();
    let key = match n.as_str() {
        "ctrl" | "control" | "ctl" => Key::Control,
        "shift" => Key::Shift,
        "alt" | "option" | "opt" => Key::Alt,
        "meta" | "win" | "super" | "cmd" | "command" => Key::Meta,
        "enter" | "return" => Key::Return,
        "tab" => Key::Tab,
        "esc" | "escape" => Key::Escape,
        "space" | "пробел" => Key::Space,
        "backspace" | "bs" => Key::Backspace,
        "delete" | "del" => Key::Delete,
        "insert" | "ins" => Key::Insert,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" | "pgup" => Key::PageUp,
        "pagedown" | "pgdn" => Key::PageDown,
        "up" | "arrowup" => Key::UpArrow,
        "down" | "arrowdown" => Key::DownArrow,
        "left" | "arrowleft" => Key::LeftArrow,
        "right" | "arrowright" => Key::RightArrow,
        "capslock" => Key::CapsLock,
        "printscreen" | "prtsc" => Key::PrintScr,
        "pause" => Key::Pause,
        "f1" => Key::F1,
        "f2" => Key::F2,
        "f3" => Key::F3,
        "f4" => Key::F4,
        "f5" => Key::F5,
        "f6" => Key::F6,
        "f7" => Key::F7,
        "f8" => Key::F8,
        "f9" => Key::F9,
        "f10" => Key::F10,
        "f11" => Key::F11,
        "f12" => Key::F12,
        other => {
            let mut chars = other.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => Key::Unicode(c),
                _ => return Err(ComputerError::UnknownKey(name.to_string())),
            }
        }
    };
    Ok(key)
}

/// В режиме посимвольного ввода (HEPHAESTUS_TYPE_TEXT_KEYS=1) через буфер
/// обмена печатается всё, кроме строки из одних ASCII-цифр: цифры одинаковы
/// в любой раскладке, а пунктуация через Key::Unicode от раскладки зависит.
fn should_paste_via_clipboard(text: &str) -> bool {
    text.chars().any(|c| !c.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_path_for_non_digits() {
        assert!(!should_paste_via_clipboard("48"));
        assert!(should_paste_via_clipboard("1.5"));
        assert!(should_paste_via_clipboard("00FF00"));
        assert!(should_paste_via_clipboard("-2"));
        assert!(should_paste_via_clipboard("Привет"));
    }

    #[test]
    fn parses_modifiers_and_named_keys() {
        assert_eq!(parse_key("Ctrl").unwrap(), Key::Control);
        assert_eq!(parse_key("shift").unwrap(), Key::Shift);
        assert_eq!(parse_key("WIN").unwrap(), Key::Meta);
        assert_eq!(parse_key("enter").unwrap(), Key::Return);
        assert_eq!(parse_key("pgup").unwrap(), Key::PageUp);
        assert_eq!(parse_key("f5").unwrap(), Key::F5);
        assert_eq!(parse_key("a").unwrap(), Key::Unicode('a'));
        assert_eq!(parse_key("я").unwrap(), Key::Unicode('я'));
    }

    #[test]
    fn chord_modifiers_are_ordered_first() {
        let mut keys = vec![Key::Unicode('a'), Key::Control];
        modifiers_first(&mut keys);
        assert_eq!(keys, vec![Key::Control, Key::Unicode('a')]);
        let mut keys = vec![Key::Unicode('s'), Key::Shift, Key::Control];
        modifiers_first(&mut keys);
        assert_eq!(keys, vec![Key::Shift, Key::Control, Key::Unicode('s')]);
    }

    #[test]
    fn rejects_unknown_keys() {
        assert!(matches!(
            parse_key("несуществующая"),
            Err(ComputerError::UnknownKey(_))
        ));
    }

    #[test]
    fn validates_click_and_scroll_bounds() {
        assert!(matches!(
            click(MouseButton::Left, 0, None),
            Err(ComputerError::Invalid(_))
        ));
        assert!(matches!(
            scroll(0, false),
            Err(ComputerError::Invalid(_))
        ));
        assert!(matches!(
            scroll(51, false),
            Err(ComputerError::Invalid(_))
        ));
        assert!(matches!(
            type_text(""),
            Err(ComputerError::Invalid(_))
        ));
    }

    #[test]
    fn validates_drag_and_held_keys() {
        assert!(matches!(
            drag(MouseButton::Left, (0, 0), (10, 10), 10),
            Err(ComputerError::Invalid(_))
        ));
        assert!(matches!(
            drag(MouseButton::Left, (5, 5), (5, 5), 200),
            Err(ComputerError::Invalid(_))
        ));
        assert!(matches!(
            drag(MouseButton::Left, (0, 0), (10, 10), 20_000),
            Err(ComputerError::Invalid(_))
        ));
        assert!(matches!(
            key_down(&[]),
            Err(ComputerError::Invalid(_))
        ));
        assert!(matches!(
            key_down(&["ctrl".into(), "shift".into(), "alt".into(), "meta".into(), "a".into(), "b".into()]),
            Err(ComputerError::Invalid(_))
        ));
        assert!(matches!(
            key_down(&["несуществующая".into()]),
            Err(ComputerError::UnknownKey(_))
        ));
    }
}
