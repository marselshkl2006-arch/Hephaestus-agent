//! Инструменты системного буфера обмена: `clipboard_get` и `clipboard_set`.
//!
//! На KDE/Wayland используется `wl-copy`/`wl-paste` (пакет wl-clipboard);
//! поиск — `$HEPHAESTUS_WL_COPY`/`$HEPHAESTUS_WL_PASTE`, затем `PATH`.
//! Зачем агенту: прочитать текст, который пользователь или приложение
//! положили в буфер (адрес, ошибку, запрос), и вставить подготовленный текст
//! без посимвольного ввода (работает в любом приложении, включая те, что
//! игнорируют синтетические нажатия).

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{json, Value};

use crate::permissions::{Outcome, PermissionManager};
use crate::tools::{Tool, ToolResult};

/// Максимум символов, возвращаемых `clipboard_get` модели (остальное —
/// пометка об обрезке, чтобы огромный буфер не съел контекст).
const MAX_CLIPBOARD_CHARS: usize = 8000;

fn find_bin(env_var: &str, name: &str) -> Result<PathBuf, String> {
    if let Some(p) = std::env::var_os(env_var) {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Ok(p);
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            let cand = dir.join(name);
            if cand.is_file() {
                return Ok(cand);
            }
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        let cand = PathBuf::from(home).join(".local/bin").join(name);
        if cand.is_file() {
            return Ok(cand);
        }
    }
    Err(format!(
        "{name} не найден (нужен пакет wl-clipboard; можно задать путь через {env_var})"
    ))
}

fn truncate_chars(text: &str, max: usize) -> (String, bool) {
    let mut out = String::new();
    for (i, ch) in text.chars().enumerate() {
        if i >= max {
            return (out, true);
        }
        out.push(ch);
    }
    (out, false)
}

fn read_clipboard_sync() -> Result<String, String> {
    let bin = find_bin("HEPHAESTUS_WL_PASTE", "wl-paste")?;
    let out = Command::new(&bin)
        .args(["--no-newline"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("запуск wl-paste: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let msg = if err.is_empty() {
            "буфер обмена пуст или недоступен".to_string()
        } else {
            err
        };
        return Err(format!("wl-paste: {msg}"));
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

fn write_clipboard_sync(text: &str) -> Result<(), String> {
    let bin = find_bin("HEPHAESTUS_WL_COPY", "wl-copy")?;
    // stdout/stderr — в /dev/null: wl-copy форкает фоновый демон, который
    // иначе держит унаследованные pipe открытыми и wait() зависает.
    let mut child = Command::new(&bin)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("запуск wl-copy: {e}"))?;
    {
        let stdin = child
            .stdin
            .as_mut()
            .ok_or_else(|| "wl-copy: stdin недоступен".to_string())?;
        stdin
            .write_all(text.as_bytes())
            .map_err(|e| format!("запись в wl-copy: {e}"))?;
    }
    let status = child
        .wait()
        .map_err(|e| format!("ожидание wl-copy: {e}"))?;
    if !status.success() {
        return Err(format!("wl-copy завершился с ошибкой ({status})"));
    }
    Ok(())
}

async fn allow(permissions: &PermissionManager, tool: &str, summary: &str, reason: &str) -> Result<(), String> {
    match permissions.request(tool, summary, reason, "computer_clipboard").await {
        Outcome::Granted => Ok(()),
        Outcome::Denied => Err(format!(
            "🚫 Пользователь не разрешил {summary}. Не повторяй без новой команды человека."
        )),
        Outcome::Expired => Err(format!(
            "⏳ Нет ответа на запрос «{summary}» — действие отменено."
        )),
    }
}

/// `clipboard_get` — прочитать текст из системного буфера обмена.
pub struct ClipboardGetTool {
    permissions: Arc<PermissionManager>,
}

impl ClipboardGetTool {
    pub fn new(permissions: Arc<PermissionManager>) -> Self {
        Self { permissions }
    }
}

#[async_trait]
impl Tool for ClipboardGetTool {
    fn name(&self) -> &'static str {
        "clipboard_get"
    }

    fn description(&self) -> &'static str {
        "Прочитать текст из системного буфера обмена (wl-paste). Возвращает \
         содержимое как есть (до 8000 символов). Если буфер пуст или содержит \
         не текст — ошибка. Используй, когда пользователь говорит «возьми из \
         буфера» или чтобы проверить, что скопировалось."
    }

    fn parameters_schema(&self) -> Value {
        json!({"type": "object", "properties": {}})
    }

    async fn execute(&self, _args: &Value) -> ToolResult {
        if let Err(e) = allow(
            &self.permissions,
            "clipboard_get",
            "прочитать системный буфер обмена",
            "чтение буфера обмена",
        )
        .await
        {
            return ToolResult::error(e);
        }
        match tokio::task::spawn_blocking(read_clipboard_sync).await {
            Ok(Ok(text)) => {
                if text.is_empty() {
                    return ToolResult::success("Буфер обмена пуст (или содержит не текст).");
                }
                let (shown, cut) = truncate_chars(&text, MAX_CLIPBOARD_CHARS);
                let mut res = format!("Буфер обмена ({} символов):\n{}", text.chars().count(), shown);
                if cut {
                    res.push_str("\n… [обрезано: показаны первые 8000 символов]");
                }
                ToolResult::success(res)
            }
            Ok(Err(e)) => ToolResult::error(format!("clipboard_get: {e}")),
            Err(e) => ToolResult::error(format!("clipboard_get: {e}")),
        }
    }
}

/// `clipboard_set` — положить текст в системный буфер обмена.
pub struct ClipboardSetTool {
    permissions: Arc<PermissionManager>,
}

impl ClipboardSetTool {
    pub fn new(permissions: Arc<PermissionManager>) -> Self {
        Self { permissions }
    }
}

#[async_trait]
impl Tool for ClipboardSetTool {
    fn name(&self) -> &'static str {
        "clipboard_set"
    }

    fn description(&self) -> &'static str {
        "Записать текст в системный буфер обмена (wl-copy), чтобы затем вставить \
         его в приложение через Ctrl+V в computer_batch. Принимает непустой текст \
         (до 100000 символов)."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "text": {
                    "type": "string",
                    "description": "Текст для буфера обмена (не пустой)"
                }
            },
            "required": ["text"]
        })
    }

    async fn execute(&self, args: &Value) -> ToolResult {
        let Some(text) = args.get("text").and_then(|v| v.as_str()) else {
            return ToolResult::error("нужен параметр text — строка для буфера обмена");
        };
        if text.is_empty() {
            return ToolResult::error("text пуст — нечего записывать в буфер обмена");
        }
        if text.chars().count() > 100_000 {
            return ToolResult::error("text длиннее 100000 символов — разбей на части");
        }
        let summary = format!("записать текст ({} симв.) в буфер обмена", text.chars().count());
        if let Err(e) = allow(&self.permissions, "clipboard_set", &summary, "запись в буфер обмена").await {
            return ToolResult::error(e);
        }
        let text = text.to_string();
        let n = text.chars().count();
        match tokio::task::spawn_blocking(move || write_clipboard_sync(&text)).await {
            Ok(Ok(())) => ToolResult::success(format!(
                "В буфер обмена записан текст ({n} символов)."
            )),
            Ok(Err(e)) => ToolResult::error(format!("clipboard_set: {e}")),
            Err(e) => ToolResult::error(format!("clipboard_set: {e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_clipboard_keeps_chars_not_bytes() {
        let (s, cut) = truncate_chars("Привет", 3);
        assert_eq!(s, "При");
        assert!(cut);
        let (s, cut) = truncate_chars("abc", 10);
        assert_eq!(s, "abc");
        assert!(!cut);
    }
}
