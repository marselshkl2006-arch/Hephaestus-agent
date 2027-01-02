# Состояние проекта Гефест (актуально на 2027-01-02)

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
cargo test --workspace         # 217 passed, 0 failed, 10 ignored (live-тесты)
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
- `computer_observe` (Observation v2, `src/observe.rs`) — структурированная
  карта экрана за один вызов, без VL: активное окно, курсор, элементы AT-SPI
  (`scripts/atspi_tree.py` через `pyatspi`, `getExtents(1)` — WINDOW_COORDS)
  и строки OCR (`src/ocr.rs`, bbox + `group_lines`) в виде единых меток
  set-of-marks `a1…`/`t1…` с `center=(x,y)` в пикселях полного снимка;
  `annotate: true` рисует рамки (`scripts/sofm_draw.py`) в
  `/tmp/hephaestus_observe_marks.png`; разрешение — `screen`. Qt-приложения
  (Featherpad и т.п.) отдают AT-SPI только с
  `QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1` — `app_launch` и стенд выставляют её
  запускаемым приложениям, тогда в `computer_observe` видны поля и кнопки
  диалогов Qt. OCR режется по
  области активного окна (~0.5 с вместо ~5 с), AT-SPI-координаты
  калибруются по OCR (`calibrate_atspi_shifts`); логическая сетка берётся из
  KWin (`kdotool kwinscript`: 1800×1125 при снимке 2880×1800, scale 1.6), а
  не из ошибочных 1807×1129 xcap;
- `computer_batch` — атомарный батч действий в окне `expect_window`:
  `click`, `move`, `press`, `key_down`, `key_up`, `drag`, `type`, `scroll`,
  `wait`, `wait_for_change`, `wait_for_idle`, `focus`; валидация всего
  батча до выполнения; координаты — в пикселях нативного снимка, пересчёт в
  логическую сетку ввода в `CoordMap`. `wait_for_change` ждёт изменения
  экрана относительно кадра до начала батча (порог `min_change_percent`,
  baseline обновляется после срабатывания), `wait_for_idle` ждёт
  стабилизации картинки (`stable_ms`); оба сравнивают RGBA-кадр 960 px
  (`RgbaFrame::changed_fraction`), таймаут — ошибка с диагностикой.
  Wait-шаги не требуют прежнего активного окна (`keep_focus` не checked:
  предыдущий клик мог штатно закрыть диалог);
- `computer_info`, `window_list`, `window_focus`, `clipboard_get`/`clipboard_set`
  (системный буфер через `wl-copy`/`wl-paste`), `app_launch` (запуск
  GUI-приложения по desktop-id/имени через `setsid`, опционально
  `wait_window` с фокусом), `screen_list`, одиночные
  `mouse_*`/`press_keys`/`type_text`;
- `tool_guard`: doom-loop (идентичные вызовы в ходе), лимиты вызовов,
  выгрузка больших выводов на диск; ошибочный по существу вызов не блокирует
  исправленный повтор;
- nudge-протокол: в промпте CU агент просит заканчивать ход строкой
  `ЗАВЕРШЕНО: <итог>`; главный цикл проверяет маркер.

### Как устроен замеренный прогон

Скрипты стенда лежат в репозитории: `bench/cu/` (см. `bench/cu/README.md`).
Задачи (12): B (Array + Subdivision + материал + ключевые кадры в Blender) и C
(Array + красный материал), плюс 10 простых задач в обычных приложениях
(zenity-формы/entry/список, Featherpad + «Сохранить как», `computer_observe`,
`wait_for_change`/`wait_for_idle`, `clipboard_get`/`set`, `app_launch`,
`window_focus`).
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
  Опора — OCR-координаты, AT-SPI (`computer_observe`) и детерминированные
  ориентиры/playbook'и.
- AT-SPI: GTK4 (zenity) отдаёт в `getExtents(0)` нули, а `getExtents(1)`
  (WINDOW_COORDS) — раскладку без CSS-отступов/полей контейнеров: поля ввода
  и кнопки смещены на разную величину относительно реальных пикселей.
  `computer_observe` калибрует сдвиги по OCR-строкам (совпадение подписей
  AT-SPI и текста OCR, сдвиг наследуется по группе родителя в AT-SPI); без
  OCR-совпадений остаются сырые окно-относительные координаты. Вызов
  `getExtents(3)` роняет zenity (SIGABRT) — используется только 0/1.
  Chrome без включённой accessibility отдаёт пустое дерево; Blender GHOST
  AT-SPI не отдаёт вовсе; Qt-приложения без `QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1`
  тоже молчат (с переменной — отдают полное дерево, включая диалоги).
  Для них работают OCR + известные координаты окна
  (английский UI включается `BLENDER_USER_CONFIG=/tmp/opencode/bcfg`,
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
- Следующие шаги CU v2: живая проверка `wait_for_idle`, clipboard/app_launch,
  `window_focus`, zenity-списка и Qt-диалога «Сохранить как» уже пройдена
  (`simple_clipboard_idle`, `simple_clipboard_set`, `simple_app_launch`,
  `simple_window_focus`, `simple_zenity_list`, `simple_featherpad_saveas`);
  дальше — замкнутый цикл see→act→diff→verify, playbook'и/навыки, расширение
  benchmark'а до 15–20 задач (сейчас 12).
