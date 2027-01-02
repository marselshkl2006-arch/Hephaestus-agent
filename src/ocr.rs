//! OCR-подпорка к vision-sidecar: tesseract (rus+eng, TSV) даёт точный текст
//! и координаты слов в пикселях полного кадра. Локальная VL-модель 3B хорошо
//! видит общую картину, но путает мелкий текст и координаты; OCR закрывает
//! именно эту слабость и считается параллельно с sidecar (латентность не растёт).

use std::io::Write;

/// Слово/токен, распознанный OCR. `x`,`y` — центр в пикселях полного снимка
/// (со смещением области, если снимали region); `left/top/width/height` —
/// рамка слова в тех же координатах (для set-of-marks/bbox).
#[derive(Debug, Clone, PartialEq)]
pub struct OcrWord {
    pub text: String,
    pub x: i32,
    pub y: i32,
    pub conf: f32,
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
    /// Координаты в TSV tesseract (block/paragraph/line) — для группировки.
    pub block: u32,
    pub par: u32,
    pub line: u32,
}

/// Строка (или визуальный фрагмент строки) OCR: склеенный текст и общая
/// рамка в пикселях полного снимка.
#[derive(Debug, Clone, PartialEq)]
pub struct OcrLine {
    pub text: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub conf: f32,
}

impl OcrLine {
    pub fn center(&self) -> (i32, i32) {
        (self.x + self.width / 2, self.y + self.height / 2)
    }
}

/// Смещение области из текстового вывода screen_capture:
/// `Снята область полного кадра со смещением (x, y) размером ...`.
pub fn parse_region_offset(output: &str) -> (i32, i32) {
    let Some(idx) = output.find("со смещением (") else {
        return (0, 0);
    };
    let rest = &output[idx + "со смещением (".len()..];
    let Some(end) = rest.find(')') else {
        return (0, 0);
    };
    let mut parts = rest[..end].split(',');
    let x = parts.next().and_then(|s| s.trim().parse::<i32>().ok());
    let y = parts.next().and_then(|s| s.trim().parse::<i32>().ok());
    match (x, y) {
        (Some(x), Some(y)) => (x, y),
        _ => (0, 0),
    }
}

/// Запустить tesseract над data URL изображения (PNG/JPEG) и вернуть слова
/// с координатами, уже сдвинутыми на `offset` (смещение region).
pub fn ocr_data_url(
    data_url: &str,
    offset: (i32, i32),
    max_words: usize,
) -> Result<Vec<OcrWord>, String> {
    let bytes = hephaestus_vision::decode_data_url_bytes(data_url)
        .ok_or_else(|| "OCR: не удалось декодировать data URL".to_string())?;

    let mut file = tempfile::Builder::new()
        .prefix("heph_ocr_")
        .suffix(".img")
        .tempfile()
        .map_err(|e| format!("OCR: временный файл: {e}"))?;
    file.write_all(&bytes)
        .map_err(|e| format!("OCR: запись файла: {e}"))?;
    file.flush().map_err(|e| format!("OCR: flush: {e}"))?;

    let out = std::process::Command::new("tesseract")
        .arg(file.path())
        .arg("stdout")
        .args(["-l", "rus+eng", "--psm", "11", "tsv"])
        .output()
        .map_err(|e| format!("OCR: tesseract не запущен: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "OCR: tesseract завершился с ошибкой: {}",
            String::from_utf8_lossy(&out.stderr).chars().take(200).collect::<String>()
        ));
    }
    let tsv = String::from_utf8_lossy(&out.stdout);
    Ok(parse_tsv(&tsv, offset, max_words))
}

/// Разбор TSV tesseract. Строки с низкой уверенностью и одиночные знаки
/// (мусор с иконок) отбрасываются; оставляем X/Y/Z и слова от 2 символов.
pub fn parse_tsv(tsv: &str, offset: (i32, i32), max_words: usize) -> Vec<OcrWord> {
    let mut words: Vec<OcrWord> = Vec::new();
    for line in tsv.lines().skip(1) {
        let cols: Vec<&str> = line.splitn(12, '\t').collect();
        if cols.len() < 12 {
            continue;
        }
        let text = cols[11].trim();
        if text.is_empty() {
            continue;
        }
        let Ok(conf) = cols[10].parse::<f32>() else {
            continue;
        };
        let (Ok(left), Ok(top), Ok(width), Ok(height)) = (
            cols[6].parse::<i32>(),
            cols[7].parse::<i32>(),
            cols[8].parse::<i32>(),
            cols[9].parse::<i32>(),
        ) else {
            continue;
        };
        let block = cols[2].parse::<u32>().unwrap_or(0);
        let par = cols[3].parse::<u32>().unwrap_or(0);
        let line = cols[4].parse::<u32>().unwrap_or(0);
        if conf < 50.0 || width < 4 || height < 4 {
            continue;
        }
        let chars = text.chars().count();
        let has_alnum = text.chars().any(|c| c.is_alphanumeric());
        if !has_alnum {
            continue;
        }
        if chars < 2 && !matches!(text, "X" | "Y" | "Z") {
            continue;
        }
        words.push(OcrWord {
            text: text.to_string(),
            x: offset.0 + left + width / 2,
            y: offset.1 + top + height / 2,
            conf,
            left: offset.0 + left,
            top: offset.1 + top,
            width,
            height,
            block,
            par,
            line,
        });
    }
    if words.len() > max_words {
        // Оставляем самые уверенные, потом возвращаем порядок чтения.
        words.sort_by(|a, b| b.conf.partial_cmp(&a.conf).unwrap_or(std::cmp::Ordering::Equal));
        words.truncate(max_words);
    }
    words.sort_by_key(|w| (w.y, w.x));
    words
}

/// Компактный текст для основной модели: строки экрана по y, каждое слово
/// с координатами центра в пикселях полного снимка.
pub fn format_words(words: &[OcrWord]) -> String {
    if words.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    let mut row_y: Option<i32> = None;
    let mut row: Vec<String> = Vec::new();
    for w in words {
        if let Some(y) = row_y {
            if (w.y - y).abs() > 9 {
                out.push_str(&format!("y={y}: {}\n", row.join(" | ")));
                row.clear();
                row_y = None;
            }
        }
        if row_y.is_none() {
            row_y = Some(w.y);
        }
        let clean = w.text.replace(['\n', '\r', '|'], " ");
        row.push(format!("{}({},{})", clean, w.x, w.y));
    }
    if let Some(y) = row_y {
        out.push_str(&format!("y={y}: {}\n", row.join(" | ")));
    }
    out
}

/// Сгруппировать слова OCR в визуальные строки/фрагменты с bbox (в
/// пикселях полного снимка). Слова на одной высоте (|Δy| ≤ 12 px)
/// объединяются в строку и режутся на отдельные метки, если горизонтальный
/// разрыв больше `max(90, 4·медианная_высота)` пикселей: соседние слова
/// «Location X 1.500» — одна метка, далёкие колонки UI — разные.
pub fn group_lines(words: &[OcrWord]) -> Vec<OcrLine> {
    fn flush(cur: &mut Vec<&OcrWord>, out: &mut Vec<OcrLine>) {
        if cur.is_empty() {
            return;
        }
        let min_x = cur.iter().map(|w| w.left).min().unwrap_or(0);
        let min_y = cur.iter().map(|w| w.top).min().unwrap_or(0);
        let max_x = cur.iter().map(|w| w.left + w.width).max().unwrap_or(0);
        let max_y = cur.iter().map(|w| w.top + w.height).max().unwrap_or(0);
        let text = cur
            .iter()
            .map(|w| w.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let conf = cur.iter().map(|w| w.conf).sum::<f32>() / cur.len() as f32;
        out.push(OcrLine {
            text,
            x: min_x,
            y: min_y,
            width: (max_x - min_x).max(1),
            height: (max_y - min_y).max(1),
            conf,
        });
        cur.clear();
    }

    if words.is_empty() {
        return Vec::new();
    }
    let mut ws: Vec<&OcrWord> = words.iter().collect();
    ws.sort_by_key(|w| (w.y, w.left));

    let mut rows: Vec<Vec<&OcrWord>> = Vec::new();
    for w in ws {
        if let Some(last) = rows.last_mut() {
            if (w.y - last[0].y).abs() <= 12 {
                last.push(w);
                continue;
            }
        }
        rows.push(vec![w]);
    }

    let mut out = Vec::new();
    for mut row in rows {
        row.sort_by_key(|w| w.left);
        let mut heights: Vec<i32> = row.iter().map(|w| w.height.max(1)).collect();
        heights.sort_unstable();
        let med_h = heights[heights.len() / 2].max(8) as f64;
        let gap_limit = (med_h * 4.0).max(90.0) as i32;
        let mut cur: Vec<&OcrWord> = Vec::new();
        let mut last_right = i32::MIN;
        for w in row {
            if !cur.is_empty() && (w.left - last_right) > gap_limit {
                flush(&mut cur, &mut out);
            }
            last_right = last_right.max(w.left + w.width);
            cur.push(w);
        }
        flush(&mut cur, &mut out);
    }
    out.sort_by_key(|l| (l.y, l.x));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_region_offset_from_tool_output() {
        let out = "Снимок экрана: 470×1300, PNG 137 КБ. Снята область полного кадра со смещением (2410, 230) размером 470×1300.";
        assert_eq!(parse_region_offset(out), (2410, 230));
        assert_eq!(parse_region_offset("без области"), (0, 0));
    }

    #[test]
    fn parses_tsv_words_with_offset_and_filters_noise() {
        let tsv = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n\
5\t1\t1\t1\t1\t1\t100\t200\t60\t20\t90.5\tПоложение\n\
5\t1\t1\t1\t1\t2\t180\t200\t20\t20\t80\tX\n\
5\t1\t1\t1\t2\t1\t220\t202\t30\t18\t85\t0m\n\
5\t1\t1\t1\t3\t1\t5\t5\t8\t8\t20\tмусор\n\
5\t1\t1\t1\t3\t2\t9\t9\t8\t8\t95\t>\n\
5\t1\t1\t1\t3\t3\t50\t50\t8\t8\t95\tа\n";
        let words = parse_tsv(tsv, (1000, 300), 50);
        let got: Vec<(String, i32, i32)> = words
            .iter()
            .map(|w| (w.text.clone(), w.x, w.y))
            .collect();
        assert_eq!(
            got,
            vec![
                ("Положение".to_string(), 1130, 510),
                ("X".to_string(), 1190, 510),
                ("0m".to_string(), 1235, 511),
            ]
        );
        let text = format_words(&words);
        assert!(text.contains("Положение(1130,510)"), "{text}");
        assert!(text.contains("0m(1235,511)"), "{text}");
    }

    fn word(text: &str, left: i32, top: i32, w: i32, h: i32) -> OcrWord {
        let (block, par, line) = (1, 1, 1);
        OcrWord {
            text: text.to_string(),
            x: left + w / 2,
            y: top + h / 2,
            conf: 90.0,
            left,
            top,
            width: w,
            height: h,
            block,
            par,
            line,
        }
    }

    #[test]
    fn groups_words_into_lines_and_splits_far_columns() {
        let words = vec![
            word("Location", 200, 640, 100, 25),
            word("X", 310, 640, 16, 25),
            word("1.500", 340, 640, 60, 25),
            word("Cube", 600, 642, 50, 25),   // далёкая колонка — отдельная метка
            word("Scale", 200, 690, 60, 25),  // следующая строка
        ];
        let lines = group_lines(&words);
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert_eq!(lines[0].text, "Location X 1.500");
        assert_eq!((lines[0].x, lines[0].y), (200, 640));
        assert_eq!((lines[0].width, lines[0].height), (200, 25));
        assert_eq!(lines[0].center(), (300, 652));
        assert_eq!(lines[1].text, "Cube");
        assert_eq!((lines[1].x, lines[1].y), (600, 642));
        assert_eq!(lines[2].text, "Scale");
        assert!(group_lines(&[]).is_empty());
    }
}
