//! Observation v2: структурированное наблюдение экрана за один вызов.
//!
//! `computer_observe` отдаёт основной (текстовой) модели не «сырой» снимок,
//! а компактную карту экрана:
//! - активное окно и позиция курсора;
//! - элементы доступности AT-SPI (кнопки/поля/меню/ссылки) через
//!   `scripts/atspi_tree.py` (pyatspi): роль, имя, bbox, действия,
//!   состояния, значение поля;
//! - строки OCR (tesseract TSV) с bbox и текстом;
//! - единые метки set-of-marks: `a1…` (AT-SPI) и `t1…` (OCR); у каждой
//!   центр `(x, y)` в пикселях полного снимка, который можно сразу
//!   передавать в `computer_batch` (пересчёт в логическую сетку — на стороне
//!   исполнителя);
//! - по желанию (`annotate: true`) — PNG с нарисованными рамками и id меток.
//!
//! AT-SPI-зонд отдаёт WINDOW_COORDS (getExtents(1)): координаты относительно
//! окна в логической сетке KDE (у GTK4 zenity XY_SCREEN/getExtents(0) для
//! всех элементов возвращает 0,0). Поэтому к ним добавляется позиция окна из
//! kdotool (`window_geometry_logical`), сверенная с frame_rect; дальше всё
//! масштабируется в пиксели полного снимка. Если приложение игнорирует
//! coord_type и уже вернуло экранные координаты (frame_rect не в (0,0)) —
//! смещение не добавляется.

use std::process::Command;
use std::sync::Arc;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::ocr::{self, OcrLine, OcrWord};
use crate::permissions::{Outcome, PermissionManager};
use crate::tools::{window_tools, Tool, ToolResult};

const ATSPI_SCRIPT: &str = include_str!("../scripts/atspi_tree.py");
const SOFM_SCRIPT: &str = include_str!("../scripts/sofm_draw.py");
const ATSPI_TIMEOUT_SEC: &str = "5";

/// Сырой элемент из AT-SPI-зонда.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub struct AtspiRaw {
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub x: i32,
    #[serde(default)]
    pub y: i32,
    #[serde(default)]
    pub w: i32,
    #[serde(default)]
    pub h: i32,
    #[serde(default)]
    pub states: Vec<String>,
    #[serde(default)]
    pub actions: Vec<String>,
    #[serde(default)]
    pub value: Option<f64>,
    #[serde(default)]
    pub text_value: Option<String>,
    #[serde(default)]
    pub depth: u32,
    /// Путь родителя в дереве AT-SPI (элементы с одним родителем — одна
    /// группа для калибровки координат по OCR).
    #[serde(default)]
    pub group: String,
}

/// Ответ AT-SPI-зонда (`scripts/atspi_tree.py --json`).
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub struct AtspiDump {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub app: String,
    #[serde(default)]
    pub frame: String,
    /// [x, y, w, h] рамки окна в системе координат AT-SPI.
    #[serde(default)]
    pub frame_rect: Option<[i32; 4]>,
    #[serde(default)]
    pub elements: Vec<AtspiRaw>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkSource {
    Atspi,
    Ocr,
}

impl MarkSource {
    pub fn as_str(&self) -> &'static str {
        match self {
            MarkSource::Atspi => "atspi",
            MarkSource::Ocr => "ocr",
        }
    }
}

/// Метка set-of-marks: id + bbox + центр в пикселях полного снимка.
#[derive(Debug, Clone, PartialEq)]
pub struct Mark {
    pub id: String,
    pub source: MarkSource,
    pub role: String,
    pub label: String,
    /// (x, y, w, h) в пикселях полного снимка.
    pub bbox: (i32, i32, i32, i32),
    /// Центр bbox — то, что передаётся в click/move.
    pub center: (i32, i32),
    pub actions: Vec<String>,
    pub states: Vec<String>,
    pub value: Option<String>,
}

/// Разобрать вывод AT-SPI-зонда.
pub fn parse_atspi_json(raw: &str) -> Result<AtspiDump, String> {
    let line = raw
        .lines()
        .rev()
        .find(|l| l.trim_start().starts_with('{'))
        .unwrap_or(raw)
        .trim();
    serde_json::from_str::<AtspiDump>(line).map_err(|e| format!("AT-SPI JSON: {e}"))
}

fn clean_actions(actions: &[String]) -> Vec<String> {
    let filtered: Vec<String> = actions
        .iter()
        .filter(|a| {
            !a.starts_with("clipboard.")
                && !a.starts_with("selection.")
                && !a.starts_with("link.")
        })
        .take(4)
        .cloned()
        .collect();
    if filtered.is_empty() && !actions.is_empty() {
        // Только clipboard.*-действия (GTK label) — это не действие пользователя.
        Vec::new()
    } else {
        filtered
    }
}

fn useful_states(states: &[String]) -> Vec<String> {
    states
        .iter()
        .filter(|s| {
            !matches!(
                s.as_str(),
                "visible" | "sensitive" | "focusable" | "enabled" | "showing"
            )
        })
        .take(6)
        .cloned()
        .collect()
}

/// Смещение координат AT-SPI: GTK-окна часто отдают extents относительно
/// окна (frame_rect начинается с 0,0, а kdotool знает реальную позицию окна
/// на рабочем столе). Если frame_rect уже экранный (совпадает с позицией
/// окна) — смещения нет.
pub fn atspi_offset(
    frame_rect: Option<[i32; 4]>,
    window_geom: Option<(f64, f64, f64, f64)>,
) -> (f64, f64) {
    match (frame_rect, window_geom) {
        (Some(fr), Some((wx, wy, ww, wh))) => {
            let (fx, fy, fw, fh) = (fr[0] as f64, fr[1] as f64, fr[2] as f64, fr[3] as f64);
            // Qt/KDE-диалоги (Featherpad и т.п.): kdotool отдаёт внешнюю
            // рамку с заголовком (≈10 px ширина, ≈33 px высота), а AT-SPI —
            // клиентскую область, поэтому размеры расходятся на декорации.
            let looks_window_relative = fx.abs() < 1.5
                && fy.abs() < 1.5
                && (wx.abs() > 1.5 || wy.abs() > 1.5)
                && (fw - ww).abs() <= 100.0
                && (fh - wh).abs() <= 100.0;
            if looks_window_relative {
                (wx, wy)
            } else {
                (0.0, 0.0)
            }
        }
        _ => (0.0, 0.0),
    }
}

/// Нормализация подписи для сопоставления AT-SPI и OCR: нижний регистр,
/// общие кириллические двойники латиницы (ОК↔OK, Имя и т.п.) и только
/// буквы/цифры.
pub fn normalize_ocr_text(s: &str) -> String {
    let mut out = String::new();
    for ch in s.chars().flat_map(char::to_lowercase) {
        let mapped = match ch {
            'а' => 'a',
            'в' => 'b',
            'е' | 'ё' => 'e',
            'к' => 'k',
            'м' => 'm',
            'н' => 'h',
            'о' => 'o',
            'р' => 'p',
            'с' => 'c',
            'т' => 't',
            'у' => 'y',
            'х' => 'x',
            _ => ch,
        };
        if mapped.is_alphanumeric() {
            out.push(mapped);
        }
    }
    out
}

fn is_editable_role(role: &str) -> bool {
    matches!(
        role.trim().to_ascii_lowercase().as_str(),
        "text" | "entry" | "password text" | "password entry" | "spin button"
    )
}

/// Откалибровать координаты AT-SPI по OCR: GTK4 (zenity) отдаёт в
/// `getExtents(1)` не фактические позиции виджетов, а раскладку без
/// CSS-отступов/полей контейнеров (поля ввода и кнопки смещены на разную
/// величину). Сопоставляем подписи AT-SPI (кнопки/метки) с OCR-строками,
/// считаем сдвиг `ocr_center - atspi_predicted_center` в пикселях снимка;
/// редактируемым полям (их имя — подпись рядом, а не текст внутри) сдвиг
/// наследуется от ближайшего уверенно сопоставленного элемента.
/// Возвращает вектор сдвигов `(dx, dy)` в пикселях снимка для каждого
/// элемента `dump.elements` (нули, если сопоставлений нет).
pub fn calibrate_atspi_shifts(
    dump: &AtspiDump,
    window_geom: Option<(f64, f64, f64, f64)>,
    snap: (u32, u32),
    logical: (f64, f64),
    lines: &[OcrLine],
) -> Vec<(f64, f64)> {
    let n = dump.elements.len();
    let mut shifts = vec![(0.0, 0.0); n];
    let (sw, sh) = (snap.0 as f64, snap.1 as f64);
    let (lw, lh) = logical;
    if !dump.ok || n == 0 || lines.is_empty() || sw <= 0.0 || sh <= 0.0 || lw <= 0.0 || lh <= 0.0
    {
        return shifts;
    }
    let sx = sw / lw;
    let sy = sh / lh;
    let (ox, oy) = atspi_offset(dump.frame_rect, window_geom);
    let raw_centers: Vec<(f64, f64)> = dump
        .elements
        .iter()
        .map(|el| {
            (
                (el.x as f64 + ox) * sx + el.w as f64 * sx / 2.0,
                (el.y as f64 + oy) * sy + el.h as f64 * sy / 2.0,
            )
        })
        .collect();
    let norm_lines: Vec<(String, &OcrLine)> = lines
        .iter()
        .map(|l| (normalize_ocr_text(&l.text), l))
        .filter(|(t, _)| !t.is_empty())
        .collect();
    const MAX_MATCH_DIST_PX: f64 = 260.0;
    let mut direct: Vec<Option<(f64, f64)>> = vec![None; n];
    for (i, el) in dump.elements.iter().enumerate() {
        if is_editable_role(&el.role) {
            continue;
        }
        let nm = normalize_ocr_text(&el.name);
        if nm.is_empty() {
            continue;
        }
        let (cx, cy) = raw_centers[i];
        let mut best: Option<(f64, &OcrLine)> = None;
        for (ln, line) in &norm_lines {
            let text_match = nm == *ln
                || (nm.chars().count() >= 4
                    && ln.chars().count() >= 4
                    && (ln.contains(&nm) || nm.contains(ln.as_str())));
            if !text_match {
                continue;
            }
            let (lx, ly) = line.center();
            let d = ((lx as f64 - cx).powi(2) + (ly as f64 - cy).powi(2)).sqrt();
            if d <= MAX_MATCH_DIST_PX && best.map(|(bd, _)| d < bd).unwrap_or(true) {
                best = Some((d, line));
            }
        }
        if let Some((_, line)) = best {
            let (lx, ly) = line.center();
            direct[i] = Some((lx as f64 - cx, ly as f64 - cy));
        }
    }
    let matched: Vec<usize> = (0..n).filter(|&i| direct[i].is_some()).collect();
    if matched.is_empty() {
        return shifts;
    }
    // Групповые сдвиги: элементы с общим родителем в AT-SPI (одинаковый
    // group) почти всегда лежат в одном контейнере и смещены одинаково
    // (например, поля ввода и подпись рядом; кнопки в нижней панели).
    let mut group_shifts: std::collections::HashMap<&str, (f64, f64)> =
        std::collections::HashMap::new();
    {
        let mut by_group: std::collections::HashMap<&str, Vec<(f64, f64)>> =
            std::collections::HashMap::new();
        for &i in &matched {
            if let Some(s) = direct[i] {
                by_group
                    .entry(dump.elements[i].group.as_str())
                    .or_default()
                    .push(s);
            }
        }
        for (g, mut v) in by_group {
            v.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
            let mx = v[v.len() / 2].0;
            let mut ys: Vec<f64> = v.iter().map(|s| s.1).collect();
            ys.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            let my = ys[ys.len() / 2];
            group_shifts.insert(g, (mx, my));
        }
    }
    let group_lookup = |group: &str| -> Option<(f64, f64)> {
        // Свой контейнер, затем поднимаемся к родительским (путь — индексы
        // детей от frame через '/').
        let mut cur = group;
        loop {
            if let Some(s) = group_shifts.get(cur) {
                return Some(*s);
            }
            if cur.is_empty() {
                return None;
            }
            cur = cur.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
        }
    };
    for i in 0..n {
        if let Some(s) = direct[i] {
            shifts[i] = s;
            continue;
        }
        if let Some(s) = group_lookup(dump.elements[i].group.as_str()) {
            shifts[i] = s;
            continue;
        }
        let (cx, cy) = raw_centers[i];
        let j = matched
            .iter()
            .copied()
            .min_by(|&a, &b| {
                let da = (raw_centers[a].0 - cx).powi(2) + (raw_centers[a].1 - cy).powi(2);
                let db = (raw_centers[b].0 - cx).powi(2) + (raw_centers[b].1 - cy).powi(2);
                da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
            })
            .unwrap_or(matched[0]);
        shifts[i] = direct[j].unwrap_or((0.0, 0.0));
    }
    shifts
}

/// Преобразовать элементы AT-SPI в метки set-of-marks с координатами в
/// пикселях полного снимка.
pub fn atspi_marks(
    dump: &AtspiDump,
    window_geom: Option<(f64, f64, f64, f64)>,
    snap: (u32, u32),
    logical: (f64, f64),
    max_marks: usize,
) -> Vec<Mark> {
    atspi_marks_calibrated(dump, window_geom, snap, logical, max_marks, &[])
}

/// То же, что `atspi_marks`, но с попиксельными сдвигами из
/// `calibrate_atspi_shifts` (пустой срез — без калибровки).
pub fn atspi_marks_calibrated(
    dump: &AtspiDump,
    window_geom: Option<(f64, f64, f64, f64)>,
    snap: (u32, u32),
    logical: (f64, f64),
    max_marks: usize,
    shifts: &[(f64, f64)],
) -> Vec<Mark> {
    let (sw, sh) = (snap.0 as f64, snap.1 as f64);
    let (lw, lh) = logical;
    if sw <= 0.0 || sh <= 0.0 || lw <= 0.0 || lh <= 0.0 || !dump.ok {
        return Vec::new();
    }
    let sx = sw / lw;
    let sy = sh / lh;
    let (ox, oy) = atspi_offset(dump.frame_rect, window_geom);

    let mut out = Vec::new();
    for (idx, el) in dump.elements.iter().enumerate() {
        if out.len() >= max_marks {
            break;
        }
        let (sdx, sdy) = shifts.get(idx).copied().unwrap_or((0.0, 0.0));
        let x = (((el.x as f64 + ox) * sx + sdx).round()) as i32;
        let y = (((el.y as f64 + oy) * sy + sdy).round()) as i32;
        let w = ((el.w as f64) * sx).round() as i32;
        let h = ((el.h as f64) * sy).round() as i32;
        if w < 4 || h < 4 {
            continue;
        }
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + w).min(sw as i32);
        let y1 = (y + h).min(sh as i32);
        if x1 - x0 < 4 || y1 - y0 < 4 {
            continue;
        }
        let bbox = (x0, y0, x1 - x0, y1 - y0);
        let actions = clean_actions(&el.actions);
        let states = useful_states(&el.states);
        let mut value = el
            .text_value
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(80).collect::<String>());
        if value.is_none() {
            value = el.value.map(|v| {
                if (v.fract()).abs() < 1e-9 {
                    format!("{}", v as i64)
                } else {
                    format!("{v:.3}")
                }
            });
        }
        let base = if el.name.trim().is_empty() {
            el.role.clone()
        } else {
            el.name.trim().to_string()
        };
        let mut label = base;
        if let Some(v) = &value {
            label.push_str(&format!(" [значение: {v}]"));
        }
        let label: String = label.chars().take(120).collect();
        out.push(Mark {
            id: format!("a{}", out.len() + 1),
            source: MarkSource::Atspi,
            role: el.role.clone(),
            label,
            bbox,
            center: (bbox.0 + bbox.2 / 2, bbox.1 + bbox.3 / 2),
            actions,
            states,
            value,
        });
    }
    out
}

/// Строки OCR → метки `t1…` с bbox в пикселях полного снимка.
/// Возвращает (метки, всего строк до обрезки).
pub fn ocr_marks(words: &[OcrWord], max_marks: usize) -> (Vec<Mark>, usize) {
    let lines = ocr::group_lines(words);
    let total = lines.len();
    let mut out = Vec::new();
    for l in lines.into_iter().take(max_marks) {
        if l.width < 4 || l.height < 4 {
            continue;
        }
        let text = l.text.replace(['\n', '\r'], " ");
        out.push(Mark {
            id: format!("t{}", out.len() + 1),
            source: MarkSource::Ocr,
            role: "текст".to_string(),
            label: text.chars().take(100).collect(),
            bbox: (l.x, l.y, l.width, l.height),
            center: l.center(),
            actions: Vec::new(),
            states: Vec::new(),
            value: None,
        });
    }
    (out, total)
}

pub struct ObservationSummary<'a> {
    pub window_title: &'a str,
    pub window_class: &'a str,
    pub snap: (u32, u32),
    pub logical: (f64, f64),
    pub cursor: Option<(i32, i32)>,
    pub atspi_total: usize,
    pub atspi_note: Option<&'a str>,
    pub ocr_words: usize,
    pub ocr_lines_total: usize,
    pub ocr_note: Option<&'a str>,
    pub marks: &'a [Mark],
}

/// Текст для модели: заголовок с окном/курсором и список меток.
pub fn format_observation(s: &ObservationSummary) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "[наблюдение] Снимок {}×{}. Активное окно: «{}» ({}). ",
        s.snap.0, s.snap.1, s.window_title, s.window_class
    ));
    match s.cursor {
        Some((x, y)) => out.push_str(&format!("Курсор: ({x}, {y}).\n")),
        None => out.push_str("Курсор: позиция неизвестна.\n"),
    }
    out.push_str(&format!(
        "Логическая сетка ввода: {}×{}. Координаты center=(x,y) ниже — центры в \
         пикселях ПОЛНОГО снимка; передавай их напрямую в computer_batch \
         (click/move/drag) — пересчёт инструмент делает сам.\n",
        s.logical.0.round() as i64,
        s.logical.1.round() as i64
    ));
    out.push_str(&format!(
        "AT-SPI: элементов {}{}{}.\n",
        s.atspi_total,
        if s.atspi_note.is_some() { " — " } else { "" },
        s.atspi_note.unwrap_or("")
    ));
    out.push_str(&format!(
        "OCR: слов {}, строк {}{}{}.\n",
        s.ocr_words,
        s.ocr_lines_total,
        if s.ocr_note.is_some() { " — " } else { "" },
        s.ocr_note.unwrap_or("")
    ));
    if s.marks.is_empty() {
        out.push_str("Меток нет (AT-SPI недоступен, OCR не нашёл текста).");
        return out;
    }
    out.push_str(&format!(
        "Пометки set-of-marks ({}): id; источник/роль; имя; center=(x,y); bbox=(x,y,w,h); действия; состояния:\n",
        s.marks.len()
    ));
    for m in s.marks {
        let (x, y, w, h) = m.bbox;
        let kind = match m.source {
            MarkSource::Atspi => "AT-SPI",
            MarkSource::Ocr => "OCR",
        };
        let label = m.label.replace('"', "'");
        out.push_str(&format!(
            "  {} {} {} \"{}\" center=({},{}) bbox=({},{},{},{})",
            m.id, kind, m.role, label, m.center.0, m.center.1, x, y, w, h
        ));
        if !m.actions.is_empty() {
            out.push_str(&format!(" actions=[{}]", m.actions.join(",")));
        }
        if !m.states.is_empty() {
            out.push_str(&format!(" states=[{}]", m.states.join(",")));
        }
        out.push('\n');
    }
    out
}

/// Запустить AT-SPI-зонд (python3 + pyatspi) с таймаутом.
pub fn query_atspi(title: &str, max_elements: usize) -> Result<AtspiDump, String> {
    if title.trim().is_empty() {
        return Err("нет заголовка активного окна".to_string());
    }
    let out = Command::new("timeout")
        .arg(ATSPI_TIMEOUT_SEC)
        .arg("python3")
        .arg("-c")
        .arg(ATSPI_SCRIPT)
        .arg("--title")
        .arg(title)
        .arg("--max-elements")
        .arg(max_elements.to_string())
        .output()
        .map_err(|e| format!("python3 не запущен: {e}"))?;
    if !out.status.success() {
        let code = out.status.code().unwrap_or(-1);
        let err = String::from_utf8_lossy(&out.stderr);
        let err: String = err.trim().chars().take(160).collect();
        return Err(if code == 124 {
            format!("AT-SPI-зонд не ответил за {ATSPI_TIMEOUT_SEC} с")
        } else {
            format!("AT-SPI-зонд завершился с кодом {code}: {err}")
        });
    }
    parse_atspi_json(&String::from_utf8_lossy(&out.stdout))
}

/// Нарисовать set-of-marks на PNG снимка (python3 + PIL). Возвращает путь
/// к размеченному изображению.
fn render_sofm(png_bytes: &[u8], marks: &[Mark]) -> Result<String, String> {
    let pid = std::process::id();
    let dir = std::env::temp_dir();
    let in_path = dir.join(format!("heph_sofm_in_{pid}.png"));
    let json_path = dir.join(format!("heph_sofm_{pid}.json"));
    let out_path = dir.join("hephaestus_observe_marks.png");
    std::fs::write(&in_path, png_bytes).map_err(|e| format!("sofm: {e}"))?;
    let arr: Vec<Value> = marks
        .iter()
        .map(|m| {
            json!({
                "id": m.id, "source": m.source.as_str(), "label": m.label,
                "x": m.bbox.0, "y": m.bbox.1, "w": m.bbox.2, "h": m.bbox.3
            })
        })
        .collect();
    std::fs::write(&json_path, serde_json::to_vec(&arr).map_err(|e| e.to_string())?)
        .map_err(|e| format!("sofm: {e}"))?;
    let out = Command::new("timeout")
        .arg("20")
        .arg("python3")
        .arg("-c")
        .arg(SOFM_SCRIPT)
        .arg(&in_path)
        .arg(&out_path)
        .arg(&json_path)
        .output()
        .map_err(|e| format!("sofm: python3 не запущен: {e}"))?;
    let _ = std::fs::remove_file(&in_path);
    let _ = std::fs::remove_file(&json_path);
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "sofm: рисование не удалось: {}",
            err.trim().chars().take(160).collect::<String>()
        ));
    }
    Ok(out_path.to_string_lossy().to_string())
}

/// `computer_observe` — структурированное наблюдение экрана.
pub struct ComputerObserveTool {
    permissions: Arc<PermissionManager>,
}

impl ComputerObserveTool {
    pub fn new(permissions: Arc<PermissionManager>) -> Self {
        Self { permissions }
    }
}

#[async_trait]
impl Tool for ComputerObserveTool {
    fn name(&self) -> &'static str {
        "computer_observe"
    }

    fn description(&self) -> &'static str {
        "Структурированное наблюдение экрана за один вызов (без кликов): активное окно, \
         курсор и set-of-marks — элементы доступности AT-SPI (кнопки/поля/меню/ссылки с \
         ролью, именем, bbox, действиями, значением) и строки OCR-текста с bbox. У каждой \
         метки есть id (a1… — AT-SPI, t1… — OCR) и center=(x,y) в пикселях полного снимка; \
         эти координаты можно сразу передавать в computer_batch. Используй вместо \
         screen_capture, когда нужны точные координаты кнопок/полей и текст без догадок \
         VL-модели. Не заменяет screen_capture для канвасов (Blender) без AT-SPI — там \
         OCR-метки всё равно дают текст с координатами."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "max_marks": {"type": "integer", "minimum": 10, "maximum": 150,
                    "description": "Сколько меток вернуть максимум (по умолчанию 60)"},
                "ocr": {"type": "boolean", "description": "Включать OCR-строки (по умолчанию true)"},
                "atspi": {"type": "boolean", "description": "Включать элементы AT-SPI (по умолчанию true)"},
                "annotate": {"type": "boolean",
                    "description": "Сохранить PNG с рамками и id меток (set-of-marks) и вернуть путь (по умолчанию false)"}
            }
        })
    }

    async fn execute(&self, args: &Value) -> ToolResult {
        let max_marks = args
            .get("max_marks")
            .and_then(|v| v.as_u64())
            .unwrap_or(60)
            .clamp(10, 150) as usize;
        let want_ocr = args.get("ocr").and_then(|v| v.as_bool()).unwrap_or(true);
        let want_atspi = args.get("atspi").and_then(|v| v.as_bool()).unwrap_or(true);
        let annotate = args.get("annotate").and_then(|v| v.as_bool()).unwrap_or(false);

        match self
            .permissions
            .request(
                "computer_observe",
                "структурированное наблюдение экрана (OCR + AT-SPI)",
                "на экране могут быть личные данные и пароли",
                "screen",
            )
            .await
        {
            Outcome::Granted => {}
            Outcome::Denied => {
                return ToolResult::error(
                    "🚫 Пользователь не разрешил наблюдение экрана. Не повторяй без новой команды.",
                )
            }
            Outcome::Expired => {
                return ToolResult::error(
                    "⏳ Нет ответа на запрос доступа к экрану — наблюдение отменено.",
                )
            }
        }

        // 1. Снимок (нативный PNG) + системная информация о сетке ввода.
        let capture = tokio::task::spawn_blocking(|| {
            hephaestus_vision::screen::capture_screen_with_options(
                &hephaestus_vision::screen::ScreenCaptureOptions::default(),
            )
        })
        .await;
        let img = match capture {
            Ok(Ok(img)) => img,
            Ok(Err(e)) => return ToolResult::error(format!("computer_observe: снимок экрана: {e}")),
            Err(e) => return ToolResult::error(format!("computer_observe: {e}")),
        };
        let snap = (img.width, img.height);

        let info_res = tokio::task::spawn_blocking(hephaestus_computer::info).await;
        let info = match info_res {
            Ok(Ok(info)) => info,
            Ok(Err(e)) => return ToolResult::error(format!("computer_observe: система ввода: {e}")),
            Err(e) => return ToolResult::error(format!("computer_observe: {e}")),
        };
        let logical = crate::tools::computer_tools::logical_monitor_grid(&info);

        let (active, window_geom) = tokio::task::spawn_blocking(|| {
            let active = window_tools::active_window().ok();
            let geom = active
                .as_ref()
                .and_then(|w| window_tools::window_geometry_logical(&w.id));
            (active, geom)
        })
        .await
        .unwrap_or((None, None));
        let (win_title, win_class) = active
            .as_ref()
            .map(|w| (w.title.clone(), w.class.clone()))
            .unwrap_or_else(|| ("(не определено)".to_string(), String::new()));

        let cursor = window_tools::cursor_location_logical().map(|(lx, ly)| {
            (
                (lx as f64 * snap.0 as f64 / logical.0).round() as i32,
                (ly as f64 * snap.1 as f64 / logical.1).round() as i32,
            )
        });

        // 2. OCR и AT-SPI параллельно (оба блокирующие — в spawn_blocking).
        // OCR — только по области активного окна (если известна геометрия):
        // маленький диалог распознаётся в ~0.5 с вместо ~5 с на весь экран,
        // и в метки не попадает фоновый текст рабочего стола. Координаты
        // слов сдвигаются обратно на смещение области (пиксели полного снимка).
        let ocr_region: Option<(u32, u32, u32, u32)> = window_geom.and_then(|(wx, wy, ww, wh)| {
            if logical.0 <= 0.0 || logical.1 <= 0.0 {
                return None;
            }
            let sx = snap.0 as f64 / logical.0;
            let sy = snap.1 as f64 / logical.1;
            let pad = 8.0;
            let x0 = ((wx * sx).floor() - pad).clamp(0.0, snap.0 as f64) as u32;
            let y0 = ((wy * sy).floor() - pad).clamp(0.0, snap.1 as f64) as u32;
            let x1 = (((wx + ww) * sx).ceil() + pad).clamp(0.0, snap.0 as f64) as u32;
            let y1 = (((wy + wh) * sy).ceil() + pad).clamp(0.0, snap.1 as f64) as u32;
            (x1 > x0 + 16 && y1 > y0 + 16).then_some((x0, y0, x1 - x0, y1 - y0))
        });
        let ocr_handle = if want_ocr {
            let img_for_ocr = img.clone();
            Some(tokio::task::spawn_blocking(move || match ocr_region {
                Some((rx, ry, rw, rh)) => {
                    let region = hephaestus_vision::screen::CaptureRegion {
                        x: rx,
                        y: ry,
                        width: rw,
                        height: rh,
                    };
                    match hephaestus_vision::screen::crop_captured(&img_for_ocr, region, 0) {
                        Ok(cropped) => {
                            let url = cropped.data_url();
                            ocr::ocr_data_url(&url, (rx as i32, ry as i32), 200)
                        }
                        Err(_) => {
                            let url = img_for_ocr.data_url();
                            ocr::ocr_data_url(&url, (0, 0), 200)
                        }
                    }
                }
                None => {
                    let url = img_for_ocr.data_url();
                    ocr::ocr_data_url(&url, (0, 0), 200)
                }
            }))
        } else {
            None
        };
        let atspi_handle = if want_atspi && !active.is_none() {
            let title = win_title.clone();
            Some(tokio::task::spawn_blocking(move || query_atspi(&title, 80)))
        } else {
            None
        };

        let ocr_res = match ocr_handle {
            Some(h) => h.await,
            None => Ok(Ok(Vec::new())),
        };
        let atspi_res = match atspi_handle {
            Some(h) => h.await,
            None => Ok(Err("AT-SPI отключён (atspi=false) или окно не определено".to_string())),
        };

        let mut marks: Vec<Mark> = Vec::new();
        let mut atspi_total = 0usize;
        let mut atspi_note: Option<String> = None;

        // OCR разбираем первым: его строки нужны для калибровки координат
        // AT-SPI (GTK4 отдаёт сдвинутую раскладку — см. calibrate_atspi_shifts).
        let mut ocr_words = 0usize;
        let mut ocr_note: Option<String> = None;
        let ocr_words_vec: Option<Vec<OcrWord>> = match ocr_res {
            Ok(Ok(words)) => {
                ocr_words = words.len();
                Some(words)
            }
            Ok(Err(e)) => {
                ocr_note = Some(e);
                None
            }
            Err(e) => {
                ocr_note = Some(format!("OCR: {e}"));
                None
            }
        };
        let ocr_lines_all: Vec<OcrLine> = ocr_words_vec
            .as_deref()
            .map(ocr::group_lines)
            .unwrap_or_default();
        let mut ocr_lines_total = ocr_lines_all.len();

        match atspi_res {
            Ok(Ok(dump)) => {
                if !dump.ok {
                    atspi_note = Some(
                        dump.error
                            .unwrap_or_else(|| "AT-SPI недоступен".to_string()),
                    );
                } else {
                    atspi_total = dump.elements.len();
                    if let Some(n) = &dump.note {
                        atspi_note = Some(n.clone());
                    }
                    if dump.truncated {
                        atspi_note = Some(match atspi_note {
                            Some(n) => format!("{n}; дерево обрезано"),
                            None => "дерево обрезано".to_string(),
                        });
                    }
                    // Оставляем запас меток под OCR (до трети бюджета), чтобы
                    // окна с богатым AT-SPI-деревом не вытесняли текст целиком.
                    let atspi_budget = if want_ocr {
                        (max_marks * 2 / 3).max(1)
                    } else {
                        max_marks
                    };
                    let shifts = if !ocr_lines_all.is_empty() {
                        calibrate_atspi_shifts(&dump, window_geom, snap, logical, &ocr_lines_all)
                    } else {
                        Vec::new()
                    };
                    if shifts.is_empty() {
                        marks.extend(atspi_marks(
                            &dump,
                            window_geom,
                            snap,
                            logical,
                            atspi_budget,
                        ));
                    } else {
                        marks.extend(atspi_marks_calibrated(
                            &dump,
                            window_geom,
                            snap,
                            logical,
                            atspi_budget,
                            &shifts,
                        ));
                    }
                }
            }
            Ok(Err(e)) => atspi_note = Some(e),
            Err(e) => atspi_note = Some(format!("AT-SPI: {e}")),
        }
        let atspi_count = marks.len();

        if let Some(words) = &ocr_words_vec {
            let budget = max_marks.saturating_sub(atspi_count);
            let (m, total) = ocr_marks(words, budget);
            ocr_lines_total = total;
            marks.extend(m);
        }
        marks.truncate(max_marks);

        let text = format_observation(&ObservationSummary {
            window_title: &win_title,
            window_class: &win_class,
            snap,
            logical,
            cursor,
            atspi_total,
            atspi_note: atspi_note.as_deref(),
            ocr_words,
            ocr_lines_total,
            ocr_note: ocr_note.as_deref(),
            marks: &marks,
        });

        let mut text = text;
        if annotate && !marks.is_empty() {
            let png = img.bytes.clone();
            let m = marks.clone();
            match tokio::task::spawn_blocking(move || render_sofm(&png, &m)).await {
                Ok(Ok(path)) => {
                    text.push_str(&format!("\nРазмеченный снимок (set-of-marks) сохранён: {path}"));
                }
                Ok(Err(e)) => text.push_str(&format!("\nРазмеченный снимок не сохранён: {e}")),
                Err(e) => text.push_str(&format!("\nРазмеченный снимок не сохранён: {e}")),
            }
        }
        ToolResult::success(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw_word(text: &str, left: i32, top: i32, w: i32, h: i32) -> OcrWord {
        OcrWord {
            text: text.to_string(),
            x: left + w / 2,
            y: top + h / 2,
            conf: 90.0,
            left,
            top,
            width: w,
            height: h,
            block: 1,
            par: 1,
            line: 1,
        }
    }

    #[test]
    fn atspi_marks_shift_window_relative_gtk_coords_and_scale() {
        // zenity: окно 300x298 в (750, 429) логической сетки 1800x1125
        // (KWin scale 1.6), AT-SPI отдал extents относительно окна:
        // поле (30, 40, 174, 34).
        let dump = AtspiDump {
            ok: true,
            frame_rect: Some([0, 0, 300, 298]),
            elements: vec![AtspiRaw {
                role: "text".into(),
                name: "Имя".into(),
                x: 30,
                y: 40,
                w: 174,
                h: 34,
                states: vec!["editable".into(), "focused".into(), "showing".into()],
                actions: vec!["activate".into()],
                text_value: Some("Hephaestus".into()),
                ..Default::default()
            }],
            ..Default::default()
        };
        let marks = atspi_marks(
            &dump,
            Some((750.0, 429.0, 300.0, 298.0)),
            (2880, 1800),
            (1800.0, 1125.0),
            10,
        );
        assert_eq!(marks.len(), 1);
        let m = &marks[0];
        assert_eq!(m.id, "a1");
        assert_eq!(m.source, MarkSource::Atspi);
        // (30+750)*1.6 = 1248, (40+429)*1.6 = 750.4
        assert!((m.bbox.0 - 1248).abs() <= 1, "{m:?}");
        assert!((m.bbox.1 - 750).abs() <= 1, "{m:?}");
        assert!((m.bbox.2 - 278).abs() <= 1, "{m:?}");
        assert!((m.bbox.3 - 54).abs() <= 1, "{m:?}");
        assert_eq!(m.center, (m.bbox.0 + m.bbox.2 / 2, m.bbox.1 + m.bbox.3 / 2));
        assert_eq!(m.value.as_deref(), Some("Hephaestus"));
        assert!(m.label.contains("[значение: Hephaestus]"), "{}", m.label);
        assert_eq!(m.states, vec!["editable".to_string(), "focused".to_string()]);
    }

    #[test]
    fn atspi_marks_do_not_double_offset_screen_relative_coords() {
        let dump = AtspiDump {
            ok: true,
            frame_rect: Some([750, 429, 300, 298]),
            elements: vec![AtspiRaw {
                role: "push button".into(),
                name: "OK".into(),
                x: 1425,
                y: 1000,
                w: 120,
                h: 44,
                actions: vec!["click".into()],
                ..Default::default()
            }],
            ..Default::default()
        };
        let marks = atspi_marks(
            &dump,
            Some((750.0, 429.0, 300.0, 298.0)),
            (2880, 1800),
            (1800.0, 1125.0),
            10,
        );
        assert_eq!(marks.len(), 1);
        // 1425*1.6 = 2280 (без +750)
        assert!((marks[0].bbox.0 - 2280).abs() <= 1, "{:?}", marks[0]);
        assert_eq!(marks[0].actions, vec!["click".to_string()]);
    }

    #[test]
    fn atspi_offset_handles_decorated_qt_dialog() {
        // Featherpad «Сохранить как...»: AT-SPI frame [0,0,1008,630]
        // (клиентская область), kdotool — рамка 1018.125x663 в (390.9375,246.5).
        let off = atspi_offset(
            Some([0, 0, 1008, 630]),
            Some((390.9375, 246.5, 1018.125, 663.0)),
        );
        assert!((off.0 - 390.9375).abs() < 0.01, "{off:?}");
        assert!((off.1 - 246.5).abs() < 0.01, "{off:?}");
        // Слишком большая разница размеров — не доверяем (экранные координаты).
        assert_eq!(
            atspi_offset(Some([0, 0, 300, 298]), Some((750.0, 429.0, 1800.0, 1125.0))),
            (0.0, 0.0)
        );
    }

    fn ocr_line(text: &str, cx: i32, cy: i32, w: i32, h: i32) -> OcrLine {
        OcrLine {
            text: text.to_string(),
            x: cx - w / 2,
            y: cy - h / 2,
            width: w,
            height: h,
            conf: 95.0,
        }
    }

    #[test]
    fn calibration_aligns_gtk4_fields_and_buttons_with_ocr() {
        // Реальная раскладка zenity «Анкета Гефеста»: AT-SPI GTK4 отдаёт
        // getExtents(1) без CSS-отступов (поля на ~24,32 логических ниже и
        // правее, кнопки — на ~24,11). OCR-строки — фактические пиксели.
        let mk = |role: &str, name: &str, x: i32, y: i32, w: i32, h: i32, group: &str| {
            AtspiRaw {
                role: role.into(),
                name: name.into(),
                x,
                y,
                w,
                h,
                actions: if role == "button" {
                    vec!["click".into()]
                } else {
                    vec![]
                },
                group: group.into(),
                ..Default::default()
            }
        };
        let dump = AtspiDump {
            ok: true,
            frame_rect: Some([0, 0, 300, 298]),
            elements: vec![
                mk("label", "Калибровка Гефест", 0, 0, 252, 29, "0"),
                mk("label", "Заполните поля", 4, 57, 135, 22, "0/1/0/0"),
                mk("label", "Имя", 12, 95, 29, 34, "0/1/0/0/0"),
                mk("text", "Имя", 70, 95, 174, 34, "0/1/0/0/0"),
                mk("label", "Город", 12, 135, 48, 34, "0/1/0/0/0"),
                mk("text", "Город", 70, 135, 174, 34, "0/1/0/0/0"),
                mk("button", "Отменить", 0, 218, 120, 44, "0/2/0"),
                mk("button", "ОК", 132, 218, 120, 44, "0/2/0"),
                mk("label", "ОК", 132, 218, 80, 24, "0/2/0/1"),
            ],
            ..Default::default()
        };
        let lines = vec![
            ocr_line("Калибровка Гефест", 1440, 763, 351, 32),
            ocr_line("Заполните поля", 1354, 847, 212, 18),
            ocr_line("Город", 1299, 984, 72, 22),
            ocr_line("Отменить", 1334, 1089, 120, 18),
            ocr_line("OK", 1545, 1089, 29, 18),
        ];
        let shifts =
            calibrate_atspi_shifts(&dump, Some((750.0, 429.0, 300.0, 298.0)), (2880, 1800), (1800.0, 1125.0), &lines);
        let marks = atspi_marks_calibrated(
            &dump,
            Some((750.0, 429.0, 300.0, 298.0)),
            (2880, 1800),
            (1800.0, 1125.0),
            20,
            &shifts,
        );
        let by_name = |role: &str, name: &str| {
            marks
                .iter()
                .find(|m| m.role == role && m.label == name)
                .unwrap_or_else(|| panic!("нет метки {role} {name}: {marks:?}"))
        };
        let name_field = by_name("text", "Имя");
        assert!((name_field.center.0 - 1491).abs() <= 4, "{name_field:?}");
        assert!((name_field.center.1 - 918).abs() <= 4, "{name_field:?}");
        let city_field = by_name("text", "Город");
        assert!((city_field.center.0 - 1491).abs() <= 4, "{city_field:?}");
        assert!((city_field.center.1 - 982).abs() <= 4, "{city_field:?}");
        let ok = by_name("button", "ОК");
        assert!((ok.center.0 - 1545).abs() <= 2, "{ok:?}");
        assert!((ok.center.1 - 1089).abs() <= 2, "{ok:?}");
        let cancel = by_name("button", "Отменить");
        assert!((cancel.center.0 - 1334).abs() <= 2, "{cancel:?}");
        assert!((cancel.center.1 - 1089).abs() <= 2, "{cancel:?}");
        // Без OCR-строк калибровка не меняет координаты.
        let raw = atspi_marks_calibrated(
            &dump,
            Some((750.0, 429.0, 300.0, 298.0)),
            (2880, 1800),
            (1800.0, 1125.0),
            20,
            &[],
        );
        let raw_city = raw.iter().find(|m| m.role == "text" && m.label == "Город").unwrap();
        assert!(raw_city.center.1 < 930, "без калибровки поле выше: {raw_city:?}");
        assert!(normalize_ocr_text("ОК") == "ok" && normalize_ocr_text("OK") == "ok");
    }

    #[test]
    fn atspi_marks_filter_clipboard_actions_and_tiny_boxes() {
        let dump = AtspiDump {
            ok: true,
            frame_rect: Some([0, 0, 100, 100]),
            elements: vec![
                AtspiRaw {
                    role: "label".into(),
                    name: "Текст".into(),
                    x: 10,
                    y: 10,
                    w: 80,
                    h: 20,
                    actions: vec!["clipboard.copy".into(), "selection.delete".into()],
                    ..Default::default()
                },
                AtspiRaw {
                    role: "entry".into(),
                    name: "Поле".into(),
                    x: 10,
                    y: 40,
                    w: 1,
                    h: 1,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let marks = atspi_marks(&dump, Some((0.0, 0.0, 100.0, 100.0)), (100, 100), (100.0, 100.0), 10);
        assert_eq!(marks.len(), 1, "label без действий остаётся, но без clipboard-действий");
        assert!(marks[0].actions.is_empty());
    }

    #[test]
    fn ocr_marks_number_lines_and_respect_budget() {
        let words = vec![
            raw_word("Count", 100, 200, 60, 20),
            raw_word("3", 170, 200, 12, 20),
            raw_word("Offset", 100, 240, 60, 20),
            raw_word("X", 170, 240, 12, 20),
            raw_word("1.500", 190, 240, 50, 20),
        ];
        let (marks, total) = ocr_marks(&words, 2);
        assert_eq!(total, 2);
        assert_eq!(marks.len(), 2);
        assert_eq!(marks[0].id, "t1");
        assert_eq!(marks[0].label, "Count 3");
        assert_eq!(marks[0].source, MarkSource::Ocr);
        assert_eq!(marks[0].bbox, (100, 200, 82, 20));
        assert_eq!(marks[0].center, (141, 210));
        assert_eq!(marks[1].label, "Offset X 1.500");
        let (one, _) = ocr_marks(&words, 1);
        assert_eq!(one.len(), 1);
    }

    #[test]
    fn parse_atspi_json_handles_json_and_noise() {
        let s = "warning\n{\"ok\":true,\"app\":\"zenity\",\"frame\":\"F\",\"frame_rect\":[0,0,300,298],\"elements\":[{\"role\":\"text\",\"name\":\"Имя\",\"x\":1,\"y\":2,\"w\":3,\"h\":4}],\"truncated\":false}\n";
        let d = parse_atspi_json(s).unwrap();
        assert!(d.ok);
        assert_eq!(d.app, "zenity");
        assert_eq!(d.frame_rect, Some([0, 0, 300, 298]));
        assert_eq!(d.elements.len(), 1);
        assert_eq!(d.elements[0].name, "Имя");
        let err = parse_atspi_json("{\"ok\":false,\"error\":\"pyatspi недоступен\"}").unwrap();
        assert!(!err.ok);
        assert!(err.error.is_some());
        assert!(parse_atspi_json("не json").is_err());
    }

    #[test]
    fn format_observation_lists_marks_with_coordinates() {
        let marks = vec![
            Mark {
                id: "a1".into(),
                source: MarkSource::Atspi,
                role: "push button".into(),
                label: "OK".into(),
                bbox: (1440, 1040, 200, 90),
                center: (1540, 1085),
                actions: vec!["click".into()],
                states: vec!["focused".into()],
                value: None,
            },
            Mark {
                id: "t1".into(),
                source: MarkSource::Ocr,
                role: "текст".into(),
                label: "Анкета Гефеста".into(),
                bbox: (1290, 740, 300, 40),
                center: (1440, 760),
                actions: Vec::new(),
                states: Vec::new(),
                value: None,
            },
        ];
        let text = format_observation(&ObservationSummary {
            window_title: "Анкета Гефеста",
            window_class: "zenity",
            snap: (2880, 1800),
            logical: (1807.0, 1129.0),
            cursor: Some((100, 200)),
            atspi_total: 3,
            atspi_note: None,
            ocr_words: 20,
            ocr_lines_total: 5,
            ocr_note: None,
            marks: &marks,
        });
        assert!(text.contains("Снимок 2880×1800"), "{text}");
        assert!(text.contains("Активное окно: «Анкета Гефеста» (zenity)"), "{text}");
        assert!(text.contains("Курсор: (100, 200)"), "{text}");
        assert!(text.contains("a1 AT-SPI push button \"OK\" center=(1540,1085) bbox=(1440,1040,200,90) actions=[click] states=[focused]"), "{text}");
        assert!(text.contains("t1 OCR текст \"Анкета Гефеста\" center=(1440,760)"), "{text}");
        assert!(text.contains("Пометки set-of-marks (2)"), "{text}");
    }

    #[test]
    fn format_observation_empty_marks_explains_why() {
        let text = format_observation(&ObservationSummary {
            window_title: "Blender",
            window_class: "Blender",
            snap: (2880, 1800),
            logical: (1807.0, 1129.0),
            cursor: None,
            atspi_total: 0,
            atspi_note: Some("активное окно не найдено в AT-SPI"),
            ocr_words: 0,
            ocr_lines_total: 0,
            ocr_note: None,
            marks: &[],
        });
        assert!(text.contains("AT-SPI: элементов 0 — активное окно не найдено"), "{text}");
        assert!(text.contains("Меток нет"), "{text}");
    }
}
