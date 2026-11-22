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

fn map_input(e: enigo::InputError) -> ComputerError {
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
    enigo.text(text).map_err(map_input)
}

/// Нажать комбинацию клавиш (chord): `["ctrl","shift","t"]`.
/// Клавиши нажимаются по порядку и отпускаются в обратном.
pub fn press_keys(keys: &[String]) -> Result<(), ComputerError> {
    if keys.is_empty() {
        return Err(ComputerError::Invalid("список клавиш пуст".to_string()));
    }
    if keys.len() > 5 {
        return Err(ComputerError::Invalid(
            "не больше 5 клавиш в комбинации".to_string(),
        ));
    }
    let parsed: Vec<Key> = keys
        .iter()
        .map(|k| parse_key(k))
        .collect::<Result<_, _>>()?;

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

#[cfg(test)]
mod tests {
    use super::*;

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
}
