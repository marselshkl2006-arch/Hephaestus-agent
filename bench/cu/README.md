# CU benchmark (computer use)

Воспроизводимый стенд для проверки computer-use агента Гефест: агент получает
высокоуровневую задачу и делает её ТОЛЬКО через GUI (`screen_capture` +
`computer_batch`), а результат проверяется headless — по файлу, а не со слов
модели.

## Быстрый старт

```bash
cargo build --release
python3 bench/cu/run_bench.py list          # список задач
python3 bench/cu/run_bench.py run simple_zenity
python3 bench/cu/run_bench.py run blender_c
python3 bench/cu/run_bench.py run --all
python3 bench/cu/run_bench.py run blender_c --repeat 3
python3 bench/cu/run_bench.py summary       # сводка по results/*.json
```

Требования окружения: `DISPLAY` (по умолчанию `:1`) с KDE/KWin, `kdotool` в
`~/.local/bin`, `tesseract` (rus+eng), `spectacle`, `featherpad`, `zenity`,
`blender` 5.3 (для blender-задач; английский UI через
`BLENDER_USER_CONFIG=/tmp/opencode/bcfg`). Qt-приложения стенд запускает с
`QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1` / `QT_ACCESSIBILITY=1`, чтобы они
отдавали AT-SPI-дерево (та же переменная есть в `app_launch`). Агент должен быть собран
(`target/release/hephaestus-rs`, можно переопределить `HEPHAESTUS_BIN`).

Рабочие файлы прогонов: `/tmp/opencode/cu_bench/` (`logs/`, `run/`,
`results/`); можно переопределить `CU_BENCH_DIR`.

## Задачи

| id | что делает | проверка (headless) |
|---|---|---|
| `blender_b` | Blender: Array (Count 3, Offset X 1.5), Subdivision 2/2, зелёный материал 00FF00 + Metallic 0.5, ключи Location X 1→0, 48→3.0, кадр 1, Ctrl+S | `blender -b` + `bpy`: `lib/inspect_b.py` |
| `blender_c` | Blender: Array ×3 (Offset X 1.0), красный материал FF0000, Ctrl+S | `blender -b` + `bpy`: `lib/inspect_c.py` |
| `simple_featherpad` | Featherpad: заменить текст файла на две заданные строки и сохранить | содержимое файла |
| `simple_zenity` | Zenity-форма: заполнить «Имя»/«Город» и нажать OK | файл, который пишет zenity |
| `simple_zenity_observe` | То же, но координаты не даны: их нужно взять из `computer_observe` (AT-SPI + OCR), в конце батча `wait_for_change` | файл, который пишет zenity |
| `simple_clipboard_idle` | Zenity-форма: текст лежит в системном буфере, его нужно прочитать `clipboard_get` и ввести в поле; после OK — `wait_for_idle` | файл, который пишет zenity |
| `simple_app_launch` | Featherpad изначально закрыт: запустить через `app_launch` (desktop-id + `wait_window`), заменить текст файла на `Launched 2027`, Ctrl+S | содержимое файла |
| `simple_zenity_entry` | Zenity `--entry` с предзаполненным `OLD-000`: заменить на `NEW-777` (Ctrl+A) и подтвердить | файл, который пишет zenity |
| `simple_clipboard_set` | Zenity-форма: записать `Set-2027!` в буфер через `clipboard_set`, вставить Ctrl+V, OK | файл, который пишет zenity |
| `simple_window_focus` | Два диалога «Форма А» (активна) и «Форма Б»: сфокусировать «Форму Б» через `window_focus`, заполнить и закрыть её, не тронув «Форму А» | результат «Формы Б» + «Форма А» пуста и открыта |
| `simple_zenity_list` | Zenity `--list --radiolist`: выбрать в списке строку «Зелёный» (строки списка видны только в OCR) и нажать «ОК» | файл, который пишет zenity |
| `simple_featherpad_saveas` | Featherpad: Ctrl+Shift+S, в Qt-диалоге «Сохранить как...» ввести имя `saveas_out.txt` (без пути) и нажать «Сохранить» | содержимое нового файла + исходник не изменён |

Промпты — `tasks/*.md`; для Blender они содержат проверенные координаты окна
2880×1800 (playbook). Условия прогона: `lib/run_task.sh` включает английскую
раскладку и возвращает прежнюю на выходе, ограничивает инструменты белым
списком CU (без `bash`/файловых инструментов; в списке есть
`computer_observe` — структурированная карта экрана AT-SPI+OCR,
`clipboard_get`/`clipboard_set`, `app_launch` и
`wait_for_change`/`wait_for_idle` в `computer_batch`), считает `since_rowid` в
`~/.hephaestus/state.db` и собирает метрики (`lib/metrics.py`): вызовы,
ошибки, спланированные/выполненные шаги батчей, длительности.

## Как добавить задачу

1. Положите промпт в `tasks/<id>.md`.
2. В `run_bench.py` опишите класс/функцию с `setup()` (открыть свежее окно),
   `check()` (headless-проверка -> `(ok, detail)`) и при необходимости
   `cleanup()`, добавьте экземпляр в `TASKS`.

## Что уже зафиксировано (2027-01-02)

- `simple_zenity_observe` (координаты только из `computer_observe`, без
  готовых подсказок): ok=True, 26.5 с, 2 вызова, 0 ошибок, 10/10 шагов;
  `computer_observe` 1.8 с (10 AT-SPI + 5 OCR-строк, поля `Имя`/`Город` и
  кнопка `ОК` после OCR-калибровки точно в центрах), `wait_for_change`
  в батче сработал: «экран изменился на 32.83% пикселей за 1341 мс».
- `blender_b`: 158 с, 12 вызовов, 0 ошибок, 82/82 шагов, проверка пройдена.
- `blender_c` (3 повтора): все 3 файла корректны; C1 — 94 с/10 вызовов/0
  ошибок, C2 — 333 с/40 вызовов/14 ошибок (лимит итераций на финальной
  проверке), C3 — 102 с/11 вызовов/0 ошибок.
  После C2 промпт дополнен правилом завершать ход после подтверждения
  сохранения, а doom-loop guard перестал блокировать исправленный повтор.
- `simple_zenity`: последний прогон — ok=True, 39.8 с, 2 вызова, 0 ошибок,
  шаги 8/8; файл `form_out.txt` содержит `Hephaestus|Omsk-42`. После правки
  промпта модель не делает предварительный `screen_capture` (VL галлюцинировал
  «диалог закрыт») и ориентируется на OCR-слова/активное окно.
- `simple_featherpad`: ok=True, 49.7 с, 4 вызова, 0 ошибок, 8/8 шагов;
  файл содержит ровно две строки `Hello Hephaestus 2027` / `line two 42`.
  После фикса аккордов (`["ctrl+a"]` и `["a","Control"]` в массиве `keys`
  разбираются как один аккорд, модификаторы нажимаются первыми) модель
  проходит задачу с первого батча.
- `simple_clipboard_idle`: ok=True, 20.8 с, 4 вызова, 0 ошибок, 6/6 шагов;
  `clipboard_get` вернул `Clip-42` за 18 мс, `wait_for_idle` дождался
  стабильности после закрытия диалога: «экран стабилен 400 мс (последнее
  изменение 0.05% пикселей, допуск 0.10%) — всего 2966 мс, кадров 3».
- `simple_app_launch`: ok=True, 26.8 с, 6 вызовов, 0 ошибок, 8/8 шагов;
  `app_launch` запустил Featherpad по desktop-id `featherpad` с файлом в
  `args`, дождался окна `launch_fp` и сфокусировал его за 1.7 с.
- `simple_zenity_entry`: ok=True, 17.8 с, 2 вызова, 0 ошибок, 6/6 шагов;
  Ctrl+A заменил предзаполненный `OLD-000` на `NEW-777`, Enter закрыл диалог.
- `simple_clipboard_set`: ok=True, 17.8 с, 4 вызова, 0 ошибок, 6/6 шагов
  (после уточнения промпта); `clipboard_set` + Ctrl+V вставили `Set-2027!`.
  Первый прогон был 116 с/15 вызовов: диалог уже закрылся, а модель пошла
  искать его через `window_focus`; в промпте добавлено явное «окна нет в
  window_list — не зови window_focus/observe».
- `simple_window_focus`: ok=True, 19.9 с, 5 вызовов, 0 ошибок, 6/6 шагов;
  фокус переведён с активной «Формы А» на «Форму Б», заполнена и закрыта
  только «Форма Б», «Форма А» осталась открытой и пустой.
- `simple_zenity_list`: ok=True, 22.2 с, 3 вызова, 0 ошибок, 4/4 шага;
  `computer_observe` отдал кнопки AT-SPI и строки списка только через OCR
  (`Зелёный center=(1236,1026)`), батч кликнул строку и «ОК»,
  `wait_for_change` сработал («экран изменился на 41.91% пикселей за
  1309 мс»). Первый прогон был 62.4 с/15 вызовов/3 ошибки (модель после
  закрытия диалога звала `window_focus`/`computer_observe` на qterminal и
  повторяла батч); в промпт добавлено «окна нет в window_list — не зови
  window_focus/observe/screen_capture/bash и не повторяй батч».
- `simple_featherpad_saveas`: ok=True, 35.5 с, 8 вызовов, 0 ошибок, 8/8 шагов;
  `Ctrl+Shift+S` открыл Qt-диалог «Сохранить как...», AT-SPI (после
  `QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1`) отдал поле имени
  `combo box "saveas_src.txt"` и кнопку «Сохранить» с точными центрами
  (после починки `atspi_offset` для рамки с заголовком: kdotool даёт
  1018×663 в (391,246), AT-SPI — клиентскую 1008×630), батч заменил имя на
  `saveas_out.txt`, `wait_for_change` поймал закрытие диалога (72.6% пикселей
  за 1223 мс). Первый прогон — 75.8 с/15 вызовов/3 ошибки: без сдвига окна
  клик попадал в чужую строку списка файлов; после починки — 48.2 с/15
  вызовов (модель после сохранения пыталась проверять файл через bash), в
  промпт добавлено «содержимое уже сохранил редактор, не читай файл».

Метрики надёжности будут накапливаться в `results/history.jsonl`.
