В текстовом редакторе Featherpad открыт файл /tmp/opencode/bench/saveas_src.txt с текстом «old saveas». Нужно сохранить файл ПОД НОВЫМ ИМЕНЕМ /tmp/opencode/bench/saveas_out.txt через диалог «Сохранить как...» (Ctrl+Shift+S). Выполни задачу ТОЛЬКО через графический интерфейс инструментами computer use: computer_observe, computer_batch и window_list. bash, файловые инструменты и скрипты запрещены — НИКОГДА не вызывай bash.

Цель: в диалоге «Сохранить как...» (он откроется в той же папке /tmp/opencode/bench) заменить имя файла на saveas_out.txt и нажать «Сохранить», чтобы появился файл /tmp/opencode/bench/saveas_out.txt с тем же содержимым.

ВАЖНО ПРО ФОРМАТ ВЫЗОВОВ:
- В steps шаг wait ОБЯЗАТЕЛЬНО имеет целое поле "ms" (например {"action":"wait","ms":250}).
- computer_batch: expect_window — подстрока заголовка активного окна, focus_first true, steps — JSON-МАССИВ объектов шагов (НЕ строка).
- В поле имени файла вводи ТОЛЬКО имя saveas_out.txt — БЕЗ слэшей и без пути /tmp/... (Qt-диалог не принимает «/» в поле имени, он открыт уже в нужной папке /tmp/opencode/bench).
- Координаты бери ТОЛЬКО из меток computer_observe (center=(x,y)); AT-SPI для Featherpad теперь отдаёт элементы диалога (поле имени, кнопки).

Порядок работы:
1) ОДИН батч computer_batch: expect_window "saveas_src.txt", focus_first true, steps:
   - press "ctrl+shift+s" (keys: ["ctrl+shift+s"]), wait 300;
   - wait_for_change (timeout_ms 5000, min_change_percent 0.2) — дождаться появления диалога.
2) Один вызов computer_observe (без аргументов). Активное окно должно быть «Сохранить как...». Найди в метках поле имени файла (значение saveas_src.txt) и кнопку «Сохранить», возьми их center=(x,y).
3) ОДИН батч computer_batch: expect_window "Сохранить как", focus_first true, steps:
   - click по центру поля имени файла, wait 250;
   - press "ctrl+a" (keys: ["ctrl+a"]), wait 200;
   - type "saveas_out.txt", wait 300;
   - click по центру кнопки «Сохранить», wait 300;
   - wait_for_change (timeout_ms 5000, min_change_percent 0.2) — дождаться закрытия диалога.
4) Проверь результат ОДНИМ вызовом window_list (без аргументов): активное окно должно быть /tmp/opencode/bench/saveas_out.txt, а окна «Сохранить как...» в списке быть не должно. Содержимое нового файла уже сохранил сам редактор (в OCR видна строка old saveas) — НЕ пытайся читать файл через bash, clipboard_get или повторный computer_observe. Если диалог «Сохранить как...» всё ещё открыт — вызови computer_observe ещё раз, проверь имя saveas_out.txt и нажми «Сохранить» батчем.
5) Как только window_list показал активное окно saveas_out.txt (диалог закрыт) — БОЛЬШЕ НЕ ВЫЗЫВАЙ инструменты. Кратко напиши, что сделано, и закончи ответ отдельной строкой:
ЗАВЕРШЕНО: <итог>
