# Cargo workspace и зрение — как устроено (2026-11-22)

Документ фиксирует разделение монолита и новый мультимодальный слой:
камера, экран и передача изображений в LLM. Голосовой план — отдельно,
в `docs/PLAN-interface-voice.md`.

## 1. Структура workspace

```
Hephaestus-agent-rs/
├── Cargo.toml              # [package] hephaestus-rs + [workspace]
├── src/                    # агент, TUI, инструменты, состояние
└── crates/
    ├── hephaestus-voice/    # TTS + wake-word (без TUI и Agent)
    │   └── src/{lib,tts,wake_word}.rs
    ├── hephaestus-vision/   # камера + экран → PNG/data URL
    │   └── src/{lib,camera,screen}.rs
    └── hephaestus-computer/ # мышь/клавиатура (enigo)
        └── src/lib.rs
```

Правило границы: крейт в `crates/` **не знает** про `Agent`, `repl`,
`ToolRegistry` и историю сообщений. Он отдаёт чистые данные и ошибки.
Оркестрация остаётся в корневом пакете.

Корневой `main.rs` реэкспортирует голос:

```rust
pub use hephaestus_voice::{tts, wake_word};
```

Поэтому старые пути `crate::tts::…` и `crate::wake_word::…` в
`voice_worker.rs`/`repl.rs` продолжают работать без правок.

## 2. `hephaestus-vision`

Публичный API:

```rust
pub fn camera::list_cameras() -> Result<Vec<CameraDescriptor>, VisionError>;
pub fn camera::capture_camera(index: u32, max_width: u32)
    -> Result<CapturedImage, VisionError>;

pub fn screen::list_monitors() -> Result<Vec<MonitorDescriptor>, VisionError>;
pub fn screen::capture_screen(monitor: Option<u32>, max_width: u32)
    -> Result<CapturedImage, VisionError>;

pub struct CapturedImage { width: u32, height: u32, png: Vec<u8> }
impl CapturedImage {
    pub fn base64(&self) -> String;     // для Ollama
    pub fn data_url(&self) -> String;   // для OpenAI/Anthropic
}
```

Кадр всегда уменьшается по ширине (пропорции сохраняются) и кодируется в
PNG. Апскейла нет.

### Платформенная матрица

| | Windows | Linux | macOS |
|---|---|---|---|
| Камера | `nokhwa` (Media Foundation) | `ffmpeg` → `fswebcam` → `streamer` (V4L2) | пока нет |
| Экран | `xcap` | `xcap` (X11 + Wayland portal/GNOME) | `xcap` |

Почему камера на Linux не через `nokhwa`: его Linux-бэкенд тянет
`v4l2-sys-mit`, который генерирует биндинги через `bindgen` и требует
`libclang`. На чистой машине без clang сборка падает. `ffmpeg` —
практически стандартная утилита, а на Windows проблема неактуальна:
там `nokhwa` использует системный Media Foundation.

Почему `xcap = 0.4.1`, а не 0.9: в 0.9 Linux-зависимости безусловно
включают `pipewire`/`ashpd`, для сборки нужен `libpipewire-0.3-dev`.
0.4.1 обходится `xcb` + `dbus` + `libwayshot` (X11 и Wayland) и
собирается на обычной системе.

Первые кадры V4L2 часто чёрные — `ffmpeg` отбрасывает 5 кадров
(`select=gte(n,5)`), `fswebcam` вызывается с `--skip 5`.

## 3. Инструменты

`src/tools/vision_tools.rs`:

| Имя | Аргументы | Разрешение |
|---|---|---|
| `camera_list` | — | не нужно |
| `camera_capture` | `index?`, `max_width?` | `camera` |
| `screen_list` | — | не нужно |
| `screen_capture` | `monitor?`, `max_width?` | `screen` |

Захват блокирующий, поэтому внутри инструмента — `spawn_blocking`.
Доступ спрашивается через общий `PermissionManager` (как `file_delete`):
ответ «всегда» кешируется по ключу `camera`/`screen` до конца сессии.

Инструмент возвращает `ToolResult`:

```
output = "Снимок экрана: 1280×800, PNG 347 КБ. Изображение передаётся вместе с результатом…"
images = ["data:image/png;base64,…"]
```

## 4. Путь изображения до модели

```
tool.execute() → ToolResult.images
   ↓ (main.rs: executor)
ToolResult пересобирается после bound_tool_output — images ПЕРЕНОСЯТСЯ
   ↓
role:"tool" сообщения (только текст)
   ↓
отдельное role:"user" сообщение с images
   ↓
LLMMessage.images → сериализация провайдера
```

Почему отдельным user-сообщением: OpenAI-диалект не разрешает картинки в
`role:"tool"`. Anthropic принимает изображения только блоками внутри
user-сообщения. Ollama — полем `images` у сообщения.

Форматы:

- **Ollama** — `"images": ["<чистый base64>", …]`;
- **OpenAI / OpenRouter / custom** — `content` массив:
  `{"type":"text"}` + `{"type":"image_url","image_url":{"url":"data:…"}}`;
- **Anthropic** — `content` массив блоков:
  `{"type":"image","source":{"type":"base64","media_type":"image/png","data":"…"}}`.

`LLMMessage` получил поле:

```rust
#[serde(default, skip_serializing_if = "Vec::is_empty")]
pub images: Vec<String>,
```

Все конструкторы (`user`, `assistant`, `system`, `tool_result`,
`assistant_with_tools`) инициализируют его пустым; для картинок есть
`LLMMessage::user_with_images`.

### 4.1 VISION SIDECAR — «глаза» отдельной моделью

На 16 ГБ UMA (Radeon 780M) «умная» текстовая модель и большая
мультимодальная одновременно не помещаются. Поэтому есть два режима:

- **A. `vision_model` задана** (рекомендуется для 16 ГБ):
  `config.toml` →
  `vision_model = "qwen3-vl:4b"` (и опционально
  `vision_base_url = "http://localhost:11434"`).
  Снимок уходит в локальную Ollama VL-модель (`src/vision_sidecar.rs`),
  она возвращает структурированный текст: приложение, весь видимый текст
  дословно, состояние UI и до 30 элементов строками `x,y — название`.
  Координаты НОРМАЛИЗОВАННЫЕ 0–1000 (не пиксели): Ollama может
  перемасштабировать кадр внутри vision-энкодера, а нормализованные
  координаты не зависят от этого. Основная модель переводит их в пиксели
  по размерам кадра из отчёта (`px = round(x/1000*W)`). Основная модель
  получает отчёт обычным `role:"user"` сообщением — она может быть
  текстовой и облачной.
  `num_ctx = 8192`, `temperature = 0.1`, `keep_alive = "10m"`; отчёт
  обрезается до 6000 символов, больше 4 кадров за ход не обрабатывается.
- **B. `vision_model` не задана**: снимки напрямую уходят в основную
  модель (она должна быть мультимодальной) — прежнее поведение.

Почему так: снимок 1800×1100 — это мегабайты base64 и тысячи
vision-токенов в контексте основной модели. Маленькая VL описывает его
один раз компактным текстом, а основная модель тратит контекст на
рассуждение и вызов инструментов. Это же даёт «одновременность»: VL и
основная модель живут в памяти вместе.

Если VL вернула ошибку (Ollama не запущена, модель не загружена),
изображение НЕ подставляется в основную модель молча: агент получает
явный текст ошибки и может повторить захват. Так текстовый провайдер не
падает на base64.

### 4.2 Установка VL-модели и GPU (Radeon 780M, 16 ГБ UMA)

Обычный путь — `ollama pull qwen3-vl:4b` (3,3 ГБ). Если реестр
`registry.ollama.ai` недоступен (в некоторых сетях он блокируется),
модель импортируется из GGUF:

```bash
# HuggingFace: unsloth/Qwen3-VL-4B-Instruct-GGUF
#   Qwen3-VL-4B-Instruct-Q4_K_M.gguf  (~2,5 ГБ)
#   mmproj-F16.gguf                   (~0,8 ГБ)
cat > Modelfile <<'EOF'
FROM /path/Qwen3-VL-4B-Instruct-Q4_K_M.gguf
FROM /path/mmproj-F16.gguf
PARAMETER temperature 0.1
PARAMETER num_ctx 8192
EOF
ollama create qwen3-vl:4b -f Modelfile
```

**GPU.** 780M — это `gfx1103`; в ROCm-сборке Ollama её нет (в логе
`dropping ROCm device — no rocblas support for gfx target`). Но Vulkan
(RADV PHOENIX) работает. Системную службу без root не перенастроить,
поэтому VL поднимается отдельным пользовательским сервером на 11500:
`assets/hephaestus-ollama-vision.service.example`
(`OLLAMA_VULKAN=1`, `OLLAMA_IGPU_ENABLE=1`). В `config.toml`:

```toml
vision_model = "qwen3-vl:4b"
vision_base_url = "http://127.0.0.1:11500"
```

Замеры на этом железе (снимок 1280×800, ~1170 vision-токенов):

| режим | prompt eval | генерация | всего |
|---|---|---|---|
| CPU (системная Ollama) | 154 с | 9,4 tok/s | 158 с |
| Vulkan iGPU | ~9 с | ~23 tok/s | 32–45 с |

Модель занимает 4,3 ГБ (Q4 + KV 8192). Вместе с облачной основной
моделью это ~4,3 ГБ ОЗУ; держать одновременно локальную 8–12 ГБ
основную модель и VL в 16 ГБ UMA уже небезопасно (swap). Поэтому
основную модель лучше оставить облачной, а VL — локальной.

## 5. Сохранение истории

`state_db.rs` **не хранит** `images`: в SQLite пишутся role/content/
tool_calls/tool_call_id. У `LLMMessage.images` стоит `#[serde(skip)]`,
поэтому base64 не попадает и в `session.json`/чекпоинты. История после
перезапуска остаётся текстовой, БД и файлы сессий не раздуваются. При
загрузке `images` = пустой вектор.

## 6. Проверки

Обычные тесты (не требуют железа):

```bash
cargo test --workspace
```

Сериализация изображений под три провайдера:
`llm::image_serialization_tests` (4 теста).

Живые тесты (камера/дисплей), по умолчанию `#[ignore]`:

```bash
cargo test -p hephaestus-vision --test live -- --ignored --nocapture
```

Они печатают список устройств, размеры кадра и сохраняют
`/tmp/hephaestus-camera-smoke.png` / `-screen-smoke.png`.

Система ввода (ничего не нажимает):

```bash
cargo test -p hephaestus-computer --test live -- --ignored --nocapture
cargo test maps_capture_corner_to_input_space -- --ignored --nocapture
```

Кросс-проверка Windows-веток (на Linux-хосте, mingw):

```bash
cargo check --workspace --target x86_64-pc-windows-gnu
```

Пройдено 2026-11-22: workspace собирается под Windows-таргет без ошибок
(используются Media Foundation для камеры и SendInput для ввода).
Живой прогон на реальной Windows-машине всё равно нужен.

## 7. Computer use (`hephaestus-computer`)

Крейт на `enigo 0.6.1`:

- `info()` — размер экрана и позиция курсора (ничего не нажимает);
- `move_mouse(x, y)` — абсолютные координаты;
- `click(button, count, at)` — left/right/middle, 1–5 кликов;
- `scroll(amount, horizontal)` — ±50 за вызов;
- `type_text(text)` — Unicode/кириллица, до 10 000 символов;
- `press_keys(&[String])` — chord `["ctrl","shift","t"]`.

Инструменты (`src/tools/computer_tools.rs`): `computer_info`,
`mouse_move`, `mouse_click`, `mouse_scroll`, `type_text`, `press_keys`.

### Координаты и масштабирование

На Linux с дробным масштабированием (GNOME/Wayland) две разные сетки:

- `screen_capture` (xcap) — ЛОГИЧЕСКИЕ пиксели, например 1807×1129;
- ввод (X11/enigo) — ФИЗИЧЕСКИЕ, например 2880×1800.

Поэтому:

1. `screen_capture` по умолчанию НЕ уменьшает снимок (`max_width=0`),
   чтобы координаты на картинке совпадали с логической сеткой;
2. `mouse_move`/`mouse_click` принимают координаты со снимка и сами
   умножают их на `физические / логические` перед вызовом enigo;
3. `computer_info` показывает обе сетки и масштаб.

Проверка пересчёта — живой тест
`tools::computer_tools::tests::maps_capture_corner_to_input_space`
(правый нижний угол снимка → правый нижний угол ввода).

### Разрешения

Две категории, чтобы «всегда» не выдавало сразу всё:

- `computer_mouse` — move/click/scroll;
- `computer_keyboard` — type_text/press_keys.

Перед действием модель обязана посмотреть на экран, после действия —
проверить результат новым снимком. Промпт запрещает трогать поля паролей,
платежи и деструктивные кнопки без прямой просьбы.

### Ограничения Linux/Wayland

enigo на Wayland пытается wlr-virtual-pointer (wlroots), иначе откатывается
на X11/XWayland. На GNOME/Mutter нативные Wayland-приложения могут не
принимать синтетический ввод; для них нужен `ydotool`/libei — отдельная
доработка. На Windows ввод нативный (SendInput).
