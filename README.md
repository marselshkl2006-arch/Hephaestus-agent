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
| `screen_capture` | снимок экрана | `monitor`, `max_width` (0 = нативно) |
| `computer_info` | размер экрана и курсор | — |
| `mouse_move` | переместить курсор | `x`, `y` |
| `mouse_click` | клик(и) | `button`, `count`, `x`, `y` |
| `mouse_scroll` | прокрутка | `amount` (±50), `horizontal` |
| `type_text` | ввод текста | `text` |
| `press_keys` | горячие клавиши | `keys` (массив или `ctrl+shift+t`) |

Первый вызов камеры/экрана/мыши/клавиатуры спросит разрешение (как
удаление файла). Ответ «всегда» действует до конца сессии.

### Vision-сайдкар (рекомендуется для 16 ГБ UMA)

Держать «умную» текстовую и большую мультимодальную модель одновременно
в 16 ГБ не получится. Поэтому снимок сначала описывает маленькая
локальная VL-модель, а основная получает готовый текстовый отчёт: весь
видимый текст, состояние интерфейса и координаты элементов.

```bash
ollama pull qwen3-vl:4b        # ~3,3 ГБ, читает мелкий текст и UI
# ~/.hephaestus/config.toml:
# vision_model = "qwen3-vl:4b"
# vision_base_url = "http://127.0.0.1:11434"   # необязательно
```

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
