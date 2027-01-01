//! VISION SIDECAR — маленькая локальная VL-модель как «глаза» агента.
//!
//! Зачем отдельный модуль, а не прямая отправка base64 в основную модель:
//! на 16 ГБ UMA (Radeon 780M) «умная» текстовая модель и большая
//! мультимодальная одновременно не живут. Поэтому изображение сначала
//! уходит в компактную Ollama-модель (`vision_model`, например
//! `qwen3-vl:4b`), она возвращает СТРУКТУРИРОВАННЫЙ ТЕКСТ: весь видимый
//! текст, состояние интерфейса и координаты элементов. Основная модель
//! получает этот отчёт — она может быть облачной и вообще текстовой.
//!
//! Плюсы такого разделения:
//!   * основная модель не тратит контекст на base64 (снимок 1800×1100 —
//!     это мегабайты и десятки тысяч vision-токенов);
//!   * VL-модель можно держать загруженной параллельно основной;
//!   * если `vision_model` не задан — работает старое поведение:
//!     изображения уходят напрямую в основную модель (она должна быть
//!     мультимодальной).
//!
//! Протокол Ollama `/api/chat`: картинки — массив ЧИСТОГО base64 в поле
//! `images` сообщения user (data:-префикс нужно срезать).

use std::sync::OnceLock;
use std::time::Duration;

use serde_json::{json, Value};

use crate::logging_system;

/// Сколько символов отчёта максимум отдаём основной модели. 4B-модель
/// иногда «растекается»; длинный отчёт всё равно бесполезен, а контекст
/// и время ответа растут линейно. 3500 символов хватает на текст экрана,
/// ключевые элементы и состояние; остальное только замедляет генерацию.
const MAX_REPORT_CHARS: usize = 3500;
/// Больше 4 изображений за один ход почти всегда означает цикл — режем,
/// чтобы не ждать VL-модель минутами.
const MAX_IMAGES: usize = 4;
/// Максимальная ширина кадра, отправляемого VL-модели. Время prefill растёт
/// линейно с числом vision-токенов: 2880×1800 ≈ 4300 токенов (~32 с),
/// 1280×800 ≈ 1650 (~8–10 с) на qwen2.5vl:3b. Оригинал для computer use
/// не масштабируется — см. `hephaestus_vision::shrink_data_url_for_vision`.
pub const MAX_IMAGE_WIDTH: u32 = 1280;

/// Параметры vision-сайдкара (из config.toml).
#[derive(Debug, Clone)]
pub struct VisionConfig {
    pub model: String,
    pub base_url: String,
}

impl VisionConfig {
    pub fn new(model: impl Into<String>, base_url: Option<&str>) -> Self {
        Self {
            model: model.into(),
            base_url: base_url
                .unwrap_or("http://localhost:11434")
                .trim_end_matches('/')
                .to_string(),
        }
    }
}

/// Один захваченный кадр: имя инструмента и его текстовый результат
/// (оттуда берём размеры, чтобы координаты в отчёте были в пикселях).
pub struct Captured<'a> {
    pub tool: &'a str,
    pub output: &'a str,
    pub data_url: &'a str,
}

/// Спросить VL-модель, что на кадрах. Возвращает готовый текстовый отчёт
/// для основной модели.
pub async fn describe(
    cfg: &VisionConfig,
    images: &[Captured<'_>],
    user_question: Option<&str>,
) -> Result<String, String> {
    if images.is_empty() {
        return Err("нет изображений для vision-модели".to_string());
    }
    let images = &images[..images.len().min(MAX_IMAGES)];

    let body = build_body(cfg, images, user_question);
    let url = format!("{}/api/chat", cfg.base_url);
    let client = vision_http_client()?;

    let resp = client
        .post(&url)
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("vision-модель {} недоступна ({}): {e}", cfg.model, url))?;

    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| format!("vision: чтение ответа: {e}"))?;
    if !status.is_success() {
        return Err(format!(
            "vision-модель {} вернула HTTP {}: {}",
            cfg.model,
            status,
            text.chars().take(400).collect::<String>()
        ));
    }

    let parsed: Value = serde_json::from_str(&text)
        .map_err(|e| format!("vision: не JSON от Ollama: {e}"))?;
    let content = parsed
        .get("message")
        .and_then(|m| m.get("content"))
        .and_then(|c| c.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if content.is_empty() {
        return Err(format!(
            "vision-модель {} вернула пустой ответ: {}",
            cfg.model,
            text.chars().take(300).collect::<String>()
        ));
    }

    let mut report = content;
    if report.chars().count() > MAX_REPORT_CHARS {
        report = report.chars().take(MAX_REPORT_CHARS).collect::<String>();
        report.push_str("\n…[отчёт обрезан]");
    }
    Ok(report)
}

/// Общий HTTP-клиент для Ollama: один раз на процесс, с keep-alive-пулом
/// (раньше клиент создавался на каждый снимок — терялось соединение с
/// Ollama и каждый вызов платил TCP-хендшейк).
fn vision_http_client() -> Result<&'static reqwest::Client, String> {
    static CLIENT: OnceLock<Result<reqwest::Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                // Первый вызов после простоя включает загрузку модели с
                // диска в память — это десятки секунд. Дальше ответ на
                // одном кадре обычно 3–20 секунд.
                .connect_timeout(Duration::from_secs(5))
                .timeout(Duration::from_secs(240))
                .tcp_keepalive(Some(Duration::from_secs(30)))
                .pool_idle_timeout(Some(Duration::from_secs(300)))
                .pool_max_idle_per_host(2)
                .build()
                .map_err(|e| format!("vision: HTTP-клиент: {e}"))
        })
        .as_ref()
        .map_err(|e| e.clone())
}

/// Собрать тело запроса к Ollama. Отдельной функцией — чтобы тестировать
/// без сети (формат images/options легко сломать незаметно).
fn build_body(cfg: &VisionConfig, images: &[Captured<'_>], user_question: Option<&str>) -> Value {
    let raw_images: Vec<&str> = images
        .iter()
        .map(|c| split_data_url(c.data_url).1)
        .filter(|s| !s.is_empty())
        .collect();

    let mut listing = String::new();
    for (i, cap) in images.iter().enumerate() {
        listing.push_str(&format!("\n{}. `{}`", i + 1, cap.tool));
        if let Some((w, h)) = dimensions(cap.output) {
            listing.push_str(&format!(" — {w}×{h} px"));
        }
    }

    let kind = classify(images);
    // 3B-VL заметно точнее на коротком вопросе, чем на длинном шаблоне с
    // полями: сначала прямой ответ на конкретный вопрос, потом факты.
    let task = match kind {
        Kind::Screen => {
            "Это скриншот экрана. Ответь по картинке кратко, только фактами, без вступлений.\n\
             Сначала — прямой ответ на вопрос ниже.\n\
             Затем добавь при необходимости:\n\
             - Ключевой видимый текст дословно (заголовки, поля и значения, ошибки, диалоги).\n\
             - Важные элементы с координатами x,y в диапазоне 0–1000 (до 10 строк): название — x,y.\n\
             - Состояние: выделенные объекты, открытые диалоги, ошибки, где курсор.\n\
             Если чего-то не видно или текст нечитаем — так и напиши, не выдумывай."
        }
        Kind::Camera => {
            "Это кадр с веб-камеры. Кратко опиши: сколько людей и что они делают (поза, \
             жесты, взгляд), какие предметы и обстановка, какой видимый текст (документы, \
             экраны, надписи). Если ниже есть вопрос — сначала ответь на него."
        }
        Kind::Mixed => {
            "Это несколько кадров (экран и/или камера). Для каждого изображения отдельно и \
             кратко: что видно, ключевой читаемый текст дословно; для экранов — важные \
             элементы строками `название — x,y`, x,y в НОРМАЛИЗОВАННЫХ координатах 0–1000 \
             соответствующего изображения. Если ниже есть вопрос — сначала ответь на него."
        }
    };

    let mut user_text = format!("Изображения:{listing}\n");
    if let Some(q) = user_question.map(str::trim).filter(|q| !q.is_empty()) {
        user_text.push_str(&format!(
            "\nВопрос (ответь на него первым): {}\n",
            q.chars().take(800).collect::<String>()
        ));
    } else {
        user_text.push_str("\nВопрос: опиши, что на экране.\n");
    }
    user_text.push('\n');
    user_text.push_str(task);

    json!({
        "model": cfg.model,
        "messages": [
            {
                "role": "system",
                "content": "Ты — модуль зрения автономного агента. Отвечай по-русски, \
                            только фактами с изображения. Не выдумывай то, чего не видно; \
                            если текст нечитаем — так и напиши. Без вступлений и извинений."
            },
            {
                "role": "user",
                "content": user_text,
                "images": raw_images,
            }
        ],
        "stream": false,
        // Держим VL загруженной, пока идёт работа: иначе каждый снимок
        // после паузы = повторная загрузка модели с диска (десятки секунд).
        "keep_alive": "10m",
        "options": {
            "temperature": 0.1,
            // Краткий структурированный отчёт (см. промпт выше) укладывается
            // заметно быстрее, чем прежние 900 токенов «всего текста».
            "num_predict": 600,
            // Снимок 1800×1100 после патчей qwen3-vl занимает несколько
            // тысяч токенов; 4096 Ollama-дефолта мало — часть картинки
            // обрежется, и модель «не увидит» правый/нижний край.
            "num_ctx": 8192,
        }
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Screen,
    Camera,
    Mixed,
}

fn classify(images: &[Captured<'_>]) -> Kind {
    let screen = images.iter().any(|c| c.tool.contains("screen"));
    let camera = images.iter().any(|c| c.tool.contains("camera"));
    match (screen, camera) {
        (true, true) => Kind::Mixed,
        (true, false) => Kind::Screen,
        (false, true) => Kind::Camera,
        // Неизвестный инструмент — ведём себя как с экраном (координаты
        // и текст важнее, чем «что в кадре»).
        (false, false) => Kind::Screen,
    }
}

/// `data:image/png;base64,AAAA` → `("image/png", "AAAA")`.
fn split_data_url(s: &str) -> (&str, &str) {
    if let Some(rest) = s.strip_prefix("data:") {
        if let Some((meta, data)) = rest.split_once(',') {
            let mime = meta.strip_suffix(";base64").unwrap_or(meta);
            return (mime, data);
        }
    }
    ("image/png", s)
}

/// Вытащить `ШИРИНАxВЫСОТА` из текста результата инструмента
/// (`Снимок экрана (...): 1807×1129, PNG 512 КБ`). Без regex — формат
/// задаёт сам vision_tools.rs.
fn dimensions(text: &str) -> Option<(u32, u32)> {
    let chars: Vec<char> = text.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        if *c != '×' {
            continue;
        }
        let mut start = i;
        while start > 0 && chars[start - 1].is_ascii_digit() {
            start -= 1;
        }
        let mut end = i + 1;
        while end < chars.len() && chars[end].is_ascii_digit() {
            end += 1;
        }
        let w: String = chars[start..i].iter().collect();
        let h: String = chars[i + 1..end].iter().collect();
        if let (Ok(w), Ok(h)) = (w.parse::<u32>(), h.parse::<u32>()) {
            if w > 0 && h > 0 {
                return Some((w, h));
            }
        }
    }
    None
}

/// Достать конкретный вопрос к зрению из текстового вывода инструмента
/// (`Вопрос к зрению: ...` — его добавляет screen_capture по параметру question).
pub fn question_from_output(output: &str) -> Option<String> {
    const MARKER: &str = "Вопрос к зрению:";
    output
        .lines()
        .find_map(|line| line.trim().strip_prefix(MARKER))
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .map(str::to_string)
}

/// Удобная обёртка для лога: одна строка о результате sidecar-вызова.
pub fn log_result(model: &str, images: usize, elapsed: Duration, result: &Result<String, String>) {
    let secs = elapsed.as_secs_f32();
    match result {
        Ok(report) => logging_system::info_with(
            "vision sidecar: отчёт готов",
            [
                ("model".to_string(), json!(model)),
                ("images".to_string(), json!(images)),
                ("secs".to_string(), json!(secs)),
                ("chars".to_string(), json!(report.chars().count())),
            ]
            .into_iter()
            .collect(),
        ),
        Err(e) => logging_system::error_with("vision sidecar: ошибка", e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> VisionConfig {
        VisionConfig::new("qwen3-vl:4b", None)
    }

    #[test]
    fn data_url_strips_prefix() {
        assert_eq!(
            split_data_url("data:image/png;base64,QUJD"),
            ("image/png", "QUJD")
        );
        // уже чистый base64
        assert_eq!(split_data_url("QUJD"), ("image/png", "QUJD"));
    }

    #[test]
    fn dimensions_parsed_from_tool_output() {
        assert_eq!(
            dimensions("Снимок экрана (основной монитор): 1807×1129, PNG 512 КБ."),
            Some((1807, 1129))
        );
        assert_eq!(dimensions("нет размеров"), None);
    }

    #[test]
    fn body_uses_raw_base64_and_low_temperature() {
        let img = "data:image/png;base64,QUJD";
        let images = [Captured {
            tool: "screen_capture",
            output: "Снимок экрана: 800×600, PNG 10 КБ",
            data_url: img,
        }];
        let body = build_body(&cfg(), &images, Some("что на экране?"));
        assert_eq!(body["model"], "qwen3-vl:4b");
        assert_eq!(body["stream"], false);
        assert_eq!(body["options"]["num_ctx"], 8192);
        assert_eq!(body["options"]["temperature"], 0.1);
        let msg = &body["messages"][1];
        assert_eq!(msg["images"][0], "QUJD", "Ollama ждёт чистый base64");
        let text = msg["content"].as_str().unwrap();
        assert!(text.contains("800×600"));
        assert!(text.contains("что на экране?"));
        assert!(text.contains("скриншот экрана"));
    }

    #[test]
    fn extracts_question_marker_from_screen_tool_output() {
        let out = "Снимок экрана (основной монитор): 2880×1800, PNG 1591 КБ.\n\
                   Активное окно: Blender.\nВопрос к зрению: выделен ли куб?";
        assert_eq!(
            question_from_output(out).as_deref(),
            Some("выделен ли куб?")
        );
        assert_eq!(question_from_output("без маркера"), None);
        assert_eq!(question_from_output("Вопрос к зрению:   "), None);
    }

    #[test]
    fn classify_camera_and_mixed() {
        let cam = [Captured { tool: "camera_capture", output: "", data_url: "QQ==" }];
        assert_eq!(classify(&cam), Kind::Camera);
        let both = [
            Captured { tool: "camera_capture", output: "", data_url: "QQ==" },
            Captured { tool: "screen_capture", output: "", data_url: "QQ==" },
        ];
        assert_eq!(classify(&both), Kind::Mixed);
    }

    /// Живой сквозной прогон sidecar: реальный снимок экрана → локальная
    /// VL-модель → текстовый отчёт. Требует запущенную Ollama и
    /// скачанную `vision_model` (по умолчанию qwen3-vl:4b):
    ///
    /// ```bash
    /// cargo test vision_sidecar::tests::live_describe_screen -- --ignored --nocapture
    /// ```
    #[tokio::test]
    #[ignore]
    async fn live_describe_screen() {
        let img = hephaestus_vision::screen::capture_screen(None, 0)
            .expect("захват экрана (живой тест)");
        let output = format!(
            "Снимок экрана: {}×{}, PNG {} КБ",
            img.width,
            img.height,
            img.size_kb()
        );
        let data_url = img.data_url();
        let model = std::env::var("VISION_MODEL").unwrap_or_else(|_| "qwen3-vl:4b".to_string());
        let base = std::env::var("VISION_BASE_URL").ok();
        let cfg = VisionConfig::new(model.clone(), base.as_deref());
        let captured = [Captured {
            tool: "screen_capture",
            output: &output,
            data_url: &data_url,
        }];
        let started = std::time::Instant::now();
        let report = describe(&cfg, &captured, Some("Что открыто на экране? Перечисли текст и кнопки."))
            .await
            .expect("vision sidecar должен вернуть отчёт");
        println!(
            "\n=== {} за {:.1} с, {} символов ===\n{}\n",
            model,
            started.elapsed().as_secs_f32(),
            report.chars().count(),
            report
        );
        assert!(report.chars().count() > 20, "отчёт подозрительно пустой");
    }
}
