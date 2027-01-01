# Состояние проекта Гефест (актуально на 2027-01-01)

Короткая «карта» проекта: что работает, как запускать, что ограничено и куда
смотреть дальше. Исторические документы (`STATUS_RU.md`, `docs/PLAN-*.md`)
оставлены как архив, актуальное состояние — здесь.

## Что это

`hephaestus-rs` — AI-агент на Rust: TUI (ratatui), 95+ инструментов (файлы,
bash, git, БД, сеть, cron, суб-агенты), зрение (веб-камера и экран), computer
use (мышь/клавиатура/батчи), OCR (tesseract), локальная VL-модель, голосовой
ввод/вывод, Telegram-бот, SQLite-состояние с recovery.

Cargo workspace:
- корневой пакет `hephaestus-rs` — агент и TUI (`src/`);
- `crates/hephaestus-voice` — голос (Whisper через vendored `rwhisper`, TTS, wake-word);
- `crates/hephaestus-vision` — захват экрана/камеры, PNG/JPEG, data URL;
- `crates/hephaestus-computer` — ввод (enigo/x11), буфер обмена для вставки.

## Сборка и тесты

```bash
cargo build --release          # бинарник: target/release/hephaestus-rs (~22 МБ)
cargo test --workspace         # 198 passed, 0 failed, 10 ignored (live-тесты)
```

Live-тесты (`tests/live.rs` в крейтах) требуют реального экрана/камеры/микрофона
и по умолчанию `#[ignore]`.

## Прямой чат с агентом (без Telegram)

- Ярлык на рабочем столе и в меню приложений: **«Гефест — чат»**
  (`~/Desktop/hephaestus.desktop`, `~/.local/share/applications/hephaestus.desktop`):
  открывает `qterminal` в папке проекта и запускает TUI.
- Или из терминала: `~/.local/bin/hephaestus-chat`
- Или вручную:
  ```bash
  cd /home/marsel/projects/Hephaestus-agent-rs
  ./target/release/hephaestus-rs --no-telegram --no-logo
  ```
- В TUI: обычный текст — запрос, `/help` — команды, `/allow` и `/deny` — ответы
  на запросы разрешений, `/work_dir <путь>` — рабочая директория, `/sessions`,
  `/voice`, `/exit` или Ctrl+C — выход.

Конфиг: `~/.hephaestus/config.toml`. Текущий провайдер — NVIDIA NIM через
Cloudflare Worker (`nvidia/nemotron-3.5-lightning-30b-a3b`, текстовая модель),
зрение — локальная Ollama `qwen2.5vl:3b` (`127.0.0.1:11500`, CPU).
Telegram-токен в сети не проходит (`api.telegram.org` недоступен) — не используется.

## Computer Use (CU)

Инструменты (`src/tools/computer_tools.rs`, `vision_tools.rs`, `window_tools.rs`):
- `screen_capture` — снимок экрана PNG (по умолчанию нативный), опционально
  `region`, `question` для VL-модуля; OCR-координаты и отчёт зрения приходят
  следующим user-сообщением;
- `computer_batch` — атомарный батч действий в окне `expect_window`:
  `click`, `move`, `press`, `key_down`, `key_up`, `drag`, `type`, `scroll`,
  `wait`, `focus`; валидация всего батча до выполнения; координаты — в
  пикселях нативного снимка, пересчёт в логическую сетку ввода в `CoordMap`;
- `computer_info`, `window_list`, `window_focus`, `screen_list`, одиночные
  `mouse_*`/`press_keys`/`type_text`;
- `tool_guard`: doom-loop (идентичные вызовы в ходе), лимиты вызовов,
  выгрузка больших выводов на диск; ошибочный по существу вызов не блокирует
  исправленный повтор;
- nudge-протокол: в промпте CU агент просит заканчивать ход строкой
  `ЗАВЕРШЕНО: <итог>`; главный цикл проверяет маркер.

### Как устроен замеренный прогон

Скрипты стенда лежат в репозитории: `bench/cu/` (см. `bench/cu/README.md`).
Задачи: B (Array + Subdivision + материал + ключевые кадры в Blender) и C
(Array + красный материал), плюс простые задачи в обычных приложениях.
Результат каждой задачи проверяется headless (файл Blender через `bpy`,
содержимое файла текстового редактора и т.п.), а не со слов модели.

Зафиксированные результаты B/C (2027-01-01):
- B: 158 с, 12 вызовов, 0 ошибок, 82/82 шагов, все параметры в файле верны.
- C (3 повтора): C1 94 с / 10 вызовов / 0 ошибок; C2 333 с / 40 вызовов /
  14 ошибок (файл корректен, упёрся в лимит итераций на финальной проверке);
  C3 102 с / 11 вызовов / 0 ошибок (чисто, с `ЗАВЕРШЕНО:`).

### Ограничения CU (честно)

- Основная модель **не видит картинку**: получает текстовый отчёт VL + OCR.
- VL `qwen2.5vl:3b` на CPU слабая: путает мелкие цифры и координаты.
  Опора — OCR-координаты, AT-SPI и детерминированные ориентиры/playbook'и.
- Blender GHOST не отдаёт AT-SPI-дерево; для него работают OCR + известные
  координаты окна (английский UI включается `BLENDER_USER_CONFIG=/tmp/opencode/bcfg`,
  файлы 5.3 хранить с расширением `.blend`).
- Фокус окна обязателен: батч проверяет активное окно (`kdotool`).
  На время прогона скрипт переключает раскладку на us и возвращает прежнюю.

## Где лежат данные

- `~/.hephaestus/config.toml` — провайдер/модель/vision;
- `~/.hephaestus/state.db` — сессии, сообщения, tool_calls (SQLite);
- `~/.hephaestus/logs/hephaestus.log` — лог агента;
- `~/.hephaestus/cu/` — старые артефакты CU-прогонов (скриншоты/логи/скрипты);
  полезные скрипты переносятся в `bench/cu/`;
- `/tmp/opencode/` — временные файлы CU-прогонов (blend-файлы, логи, промпты).

## Известные хвосты

- `target/debug` (~16 ГБ) и старые файлы `~/.hephaestus/cu` (208 МБ) не удалены —
  ждут отдельного согласия пользователя.
- `src/*.bak*` и `WIRING.diff` остаются на диске и игнорируются git (`*.bak*`);
  после стабилизации их можно перенести в архив вне репо.
- `STATUS_RU.md` (август) устарел; актуальная сводка — этот файл.
- Следующие шаги CU v2: Observation v2 (`computer_observe`: OCR bbox +
  AT-SPI + set-of-marks), `wait_for_change`/`wait_for_idle`, clipboard,
  расширение benchmark'а до 15–20 задач.
