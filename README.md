# Гефест (Hephaestus) — AI Coding Agent

AI-агент для разработки на Rust: TUI-интерфейс, 95+ инструментов (файлы, bash,
git, БД sqlite/postgres/mysql/redis, web, cron, суб-агенты), зрение (веб-камера
и экран), computer use (мышь/клавиатура), голосовой ввод, Telegram-бот, undo
через теневые git-снапшоты, SQLite-состояние с recovery.

Код разбит на Cargo workspace: корневой пакет `hephaestus-rs` — агент и TUI,
переиспользуемые слои — в `crates/` (`hephaestus-voice`, `hephaestus-vision`,
`hephaestus-computer`).

> Python-версия (v14) сохранена в ветке `legacy-python`.

## Windows — быстрый старт (PowerShell)

```powershell
# 1. Скачать последний релиз: https://github.com/marselshkl2006-arch/Hephaestus-agent/releases
#    файл hephaestus-rs.exe — распаковать/сохранить в любую папку

# 2. Разрешить запуск (если SmartScreen ругается):
Unblock-File .\hephaestus-rs.exe

# 3. Запустить:
.\hephaestus-rs.exe
```

Первый запуск создаст `~\.hephaestus\` с примерами конфигов
(`config.example.toml`, `mcp.example.toml`) — впишите свой LLM-провайдер
(OpenAI/Ollama/custom OpenAI-совместимый) в `config.toml` и запустите снова.

Без конфигурации работает с локальной Ollama по умолчанию.

## Linux / macOS

```bash
git clone https://github.com/marselshkl2006-arch/Hephaestus-agent.git
cd Hephaestus-agent
cargo build --release   # или: cargo install --path .
./target/release/hephaestus-rs
```

Для камеры на Linux нужен `ffmpeg` (рекомендуется) — либо `fswebcam`/`streamer`:

```bash
sudo apt install ffmpeg          # Debian/Ubuntu
sudo dnf install ffmpeg          # Fedora
```

Захват экрана работает через X11 или Wayland (GNOME/portal) без внешних
программ. Камера на Windows использует Media Foundation (ничего ставить не надо).

### Запуск отдельным процессом (`--detach`)

По умолчанию агент привязан к терминалу (управляющий tty, SIGHUP при
закрытии окна). Флаг `--detach` запускает его как самостоятельный
демон-процесс, не зависящий от Konsole/Qt-терминала:

```bash
hephaestus-rs --detach --simple "задача" --yes --no-telegram --no-logo
# PID=12345 LOG=/home/user/.hephaestus/logs/detached.log
```

Что делает `--detach`:
- `setsid()` — новая сессия без управляющего терминала (SIGHUP от
  закрытия терминала не приходит);
- собственные файловые дескрипторы: stdin = `/dev/null`, stdout/stderr =
  файл лога (`--detach-log <path>`, по умолчанию
  `~/.hephaestus/logs/detached.log`); PID — в `--pid-file <path>`
  (по умолчанию `~/.hephaestus/hephaestus.pid`);
- родитель печатает `PID=… LOG=…` и сразу выходит; после выхода
  родителя процесс переподхватывается `systemd --user` (PPID = 1913),
  как OpenCode;
- внутри потомка выставляется `HEPHAESTUS_DETACHED=1`.

Для CU-сценариев с перемещением мыши и клавиатурой (Figma и т.п.)
удобно запускать через обёртку `~/.hephaestus/cu/run_batch.sh`.

## Сборка из исходников (Windows)

```powershell
git clone https://github.com/marselshkl2006-arch/Hephaestus-agent.git
cd Hephaestus-agent
cargo build --release --target x86_64-pc-windows-gnu   # нужен mingw-w64
```

## Возможности
- TUI: диффы, markdown, очередь ходов, Esc-прерывание, /sessions, /undo
- Разрешения: [[permissions.rules]] в config.toml, аудит в permission_log
- Состояние: SQLite (WAL), recovery после крашей, kill -9 переживает
- Голос: Whisper STT; Telegram-бот с автозапуском
- Зрение: камера (`camera_list`, `camera_capture`) и экран (`screen_list`,
  `screen_capture`); кадр автоматически анализируется vision-моделью
  (или прикладывается к сообщению, если она не настроена)
- Computer use: `computer_info`, `mouse_move/click/scroll`, `type_text`,
  `press_keys` — с пересчётом координат и подтверждением доступа
- Мультимодальность: vision-сайдкар Ollama (qwen3-vl) + основная модель
  любого провайдера (Ollama/OpenAI/OpenRouter/Anthropic/custom)
- Безопасность: hard-block паттерны, подтверждение rm/db_write, доступ к
  камере/экрану/вводу спрашивается через общую систему разрешений

## Зрение и computer use

Скажи агенту обычными словами — он сам вызовет инструменты:

- «Посмотри в камеру, что у меня на столе?»
- «Что сейчас на экране? Разбери ошибку.»
- «Открой настройки и включи тёмную тему.» (мышь/клавиатура)

Инструменты:

| Инструмент | Что делает | Аргументы |
|---|---|---|
| `camera_list` | список камер | — |
| `camera_capture` | один кадр с камеры | `index` (0), `max_width` |
| `screen_list` | список мониторов | — |
| `screen_capture` | снимок экрана | `monitor`, `max_width` (0 = нативно), `format` (`png` по умолчанию / `jpeg`), `quality` (85, для jpeg), `region` `{x,y,width,height}` |
| `computer_observe` | структурированная карта экрана (AT-SPI + OCR + set-of-marks, без VL) | `max_marks` (60), `ocr` (true), `atspi` (true), `annotate` (false — сохранить PNG с рамками) |
| `computer_info` | размер экрана и курсор | — |
| `mouse_move` | переместить курсор | `x`, `y` |
| `mouse_click` | клик(и) | `button`, `count`, `x`, `y` |
| `mouse_scroll` | прокрутка | `amount` (±50), `horizontal` |
| `type_text` | ввод текста | `text` |
| `press_keys` | горячие клавиши | `keys` (массив или `ctrl+shift+t`) |
| `computer_batch` | детерминированный батч действий за один вызов | `steps` (`click`/`move`/`press`/`type`/`scroll`/`wait`/`wait_for_change`/`wait_for_idle`/`focus`), `expect_window`, `focus_first`, `keep_focus`, `delay_ms` |
| `window_list` | активное окно и список окон (id, класс, заголовок) | — |
| `window_focus` | сфокусировать окно по подстроке заголовка/класса | `title` |
| `clipboard_get` | прочитать текст из системного буфера обмена (`wl-paste`) | — |
| `clipboard_set` | записать текст в системный буфер обмена (`wl-copy`) | `text` |
| `app_launch` | запустить GUI-приложение (desktop-id или программа; Qt-приложениям выставляется `QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1`, чтобы они отдавали AT-SPI), опционально дождаться окна `wait_window` и сфокусировать | `app`, `args`, `wait_window`, `timeout_ms`, `focus` |

Первый вызов камеры/экрана/мыши/клавиатуры спросит разрешение (как
удаление файла). Ответ «всегда» действует до конца сессии.

### Надёжность computer use

- **`computer_observe`** — Observation v2: за один вызов отдаёт основной
  (текстовой) модели активное окно, курсор и единые метки set-of-marks:
  элементы AT-SPI (`a1…`: роль, имя, значение, действия, `center=(x,y)`) и
  строки OCR (`t1…`). Координаты — в пикселях полного снимка, готовы для
  `computer_batch`; VL-сайдкар не задействуется. Для GTK-окон с
  оконно-относительными координатами AT-SPI позиция окна берётся из
  `kdotool`, а сами координаты GTK4-элементов калибруются по OCR-строкам
  (подписи кнопок/меток → фактические пиксели, сдвиг по группе родителя).
  Для Qt-окон с рамкой/заголовком расхождение размеров клиентской области
  и рамки KWin (декорации) допускается; Qt-приложения отдают AT-SPI, если
  запущены с `QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1` (это делает `app_launch`
  и стенд). `annotate: true` сохраняет PNG с рамками меток.
- **`wait_for_change` / `wait_for_idle`** в `computer_batch`: ожидание
  изменения экрана после действия (клик → `wait_for_change`, порог
  `min_change_percent` 0.2%) и ожидание стабилизации картинки (загрузка
  приложения → `wait_for_idle`, `stable_ms` 400 мс). Сравнение — по
  уменьшенному RGBA-кадру 960 px без кодирования в PNG; таймаут —
  ошибка с диагностикой (какая доля пикселей изменилась).
- **`computer_batch`** валидирует ВСЕ шаги до выполнения: опечатка в любом
  шаге — не выполняется ни одно действие. Шаги идут строго по порядку, при
  первой ошибке батч останавливается и возвращает журнал по каждому шагу.
  `expect_window` (подстрока заголовка/класса) обязывает нужное окно быть
  активным ещё до старта; `keep_focus` (по умолчанию `true` при
  `expect_window`) проверяет активное окно перед каждым шагом, кроме
  wait-шагов (`wait`/`wait_for_change`/`wait_for_idle` не шлют ввод и
  выполняются, даже если предыдущий шаг штатно закрыл окно);
  `focus_first: true` сфокусирует это окно. Одно разрешение на весь батч.
- **Окна на KDE Wayland**: `xdotool`/`wmctrl` не видят Wayland-окна
  Chrome/терминала. `window_list`/`window_focus` и проверки фокуса в
  `computer_batch` работают через `kdotool` (KWin Scripting API; положить
  бинарник в `~/.local/bin/kdotool`). Если `kdotool` нет — фолбэк на
  `xdotool` только для чисто-X11 сессий. После переключения окна
  выдерживается пауза 300 мс: без неё первый Ctrl+… сразу после активации
  может потеряться (проверено: Ctrl+T превращался в T и открывал Text tool
  в Figma вместо новой вкладки Chrome).
- **`HEPHAESTUS_TOOL_WHITELIST`** ограничивает не только список схем для
  модели, но и само выполнение: вызов инструмента вне списка отклоняется
  с ошибкой «запрещён в этой сессии» (раньше модель могла «вспомнить»
  bash/file_write вне списка, и они выполнялись).
- **Авто-нудж**: если `HEPHAESTUS_TOOL_WHITELIST` состоит только из
  CU-инструментов, а модель ответила текстом (планом) без единого
  `tool_calls` и ещё ничего не выполнила — агент добавляет напоминание
  «вызови инструмент сейчас» (до 2 раз; настраивается
  `HEPHAESTUS_TOOL_NUDGE=0|1`, `HEPHAESTUS_TOOL_NUDGE_MAX`). В обычном
  чате (без CU-whitelist или без переменной) не срабатывает.
- `~/.hephaestus/cu/run_batch.sh <имя> [макс.итераций] <файл-промпта>
  [ожидаемое-окно]` перед запуском проверяет активное окно через `kdotool`
  (вместо пиксельной проверки снимка) и выставляет CU-whitelist.
- **Шаблоны CU-сценариев** `~/.hephaestus/cu/*.txt` (Figma) переведены на
  `computer_batch`: один вызов, `expect_window: "Figma"`, `focus_first: true`,
  `keep_focus: true`, все шаги в одном массиве `steps`. Если открыта не
  Figma-вкладка, батч не выполняется и возвращает список окон. Исходные
  пошаговые шаблоны сохранены в `~/.hephaestus/cu/legacy_single/`.

### Скорость

- **Release-сборка** (`cargo build --release`): кодирование снимков,
  `kdotool`-проверки и Python-free JSON-разбор в разы быстрее debug.
- **`screen_capture` в PNG по умолчанию** (без потерь — чёткий текст и
  координаты, ничего не размывается при масштабировании); `format: "jpeg"`
  + `quality` — опционально, когда важнее размер/скорость. Необязательная
  **область** `region: {x,y,width,height}`
  (в пикселях полного нативного кадра): меньше байт → быстрее передача и
  vision-сайдкар. Для `region` в результате печатается смещение: координаты
  для `mouse_move`/`mouse_click`/`computer_batch` — координаты ПОЛНОГО
  снимка (к координатам с области прибавить `x`,`y`).
- **Промпт vision-сайдкара** — компактный шаблон
  (`Приложение/Текст/Элементы/Состояние/Ответ на задачу`), `num_predict`
  600 вместо 900, отчёт до 3500 символов; HTTP-клиент к Ollama общий на
  процесс (keep-alive-пул, без нового TCP-соединения на каждый снимок).
- **Keep-alive к Cloudflare Worker**: пул переиспользуемых соединений
  (TLS-хендшейк не платится на каждом ходе; idle-таймаут 20 с). Обрывы
  простаивающих сокетов (ТСПУ: `connection closed/reset`, `os error 10054`)
  классифицируются как `Network` и ретраятся в `Agent::chat`. Аварийный
  откат: `HEPHAESTUS_HTTP_KEEPALIVE=0` (старое поведение `Connection:
  close` без пула).

### Vision-сайдкар (рекомендуется для 16 ГБ UMA)

Держать «умную» текстовую и большую мультимодальную модель одновременно
в 16 ГБ не получится. Поэтому снимок сначала описывает маленькая
локальная VL-модель, а основная получает готовый текстовый отчёт: весь
видимый текст, состояние интерфейса и координаты элементов.

```bash
ollama pull qwen2.5vl:3b       # ~3,2 ГБ; проверено на Ollama 0.32.1
# (qwen3-vl:4b в Ollama 0.32.1 может вернуть пустой content — см. ниже)
# ~/.hephaestus/config.toml:
# vision_model = "qwen2.5vl:3b"
# vision_base_url = "http://127.0.0.1:11434"   # необязательно
```

Проверка sidecar вживую (реальный снимок экрана → VL-модель → текст):
`VISION_MODEL=qwen2.5vl:3b VISION_BASE_URL=http://127.0.0.1:11500 cargo test
vision_sidecar::tests::live_describe_screen -- --ignored --nocapture`
(~45–55 с на CPU; модель 3B читает текст интерфейса, но может
дублировать блоки и путать координаты — для точного клика координаты
лучше задавать явно). `qwen2.5vl:7b` (~6 ГБ) даёт меньше ошибок, но на
16 ГБ UMA заметно медленнее.

На AMD 780M (`gfx1103`) ROCm-сборка Ollama модель не ускоряет, а Vulkan
работает: пример службы — `assets/hephaestus-ollama-vision.service.example`
(порт 11500), тогда `vision_base_url = "http://127.0.0.1:11500"`.
Замеры и импорт из GGUF (если реестр Ollama недоступен) — в
`docs/PLAN-workspace-vision.md`.

Основная модель при этом может быть любой, в том числе облачной и
текстовой. Если `vision_model` не задана, кадр уходит напрямую в
основную модель — она должна быть мультимодальной:

```bash
# альтернатива без сайдкара:
# model = "qwen2.5vl:7b"
```

Картинки не сохраняются в SQLite и `session.json` (история не раздувается
base64); в базе остаётся текстовая запись о снимке и отчёт VL-модели.

На Linux с дробным масштабированием (Wayland/GNOME) снимок и ввод живут в
разных сетках координат — агент пересчитывает их автоматически. Синтетический
ввод в нативные Wayland-окна зависит от композитора; на Windows он нативный.

## Статус
151 unit-тест · живые pty-прогоны TUI · Windows exe (x86_64-pc-windows-gnu,
только системные DLL) — подробности в test/REPORT.md.
