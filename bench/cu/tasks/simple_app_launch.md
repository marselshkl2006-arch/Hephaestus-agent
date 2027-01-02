Текстовый редактор Featherpad сейчас НЕ открыт. Есть файл /tmp/opencode/bench/launch_fp.txt с одной строкой «old launch». Выполни задачу ТОЛЬКО через графический интерфейс инструментами computer use: app_launch, computer_batch, window_list, computer_observe. bash, файловые инструменты и скрипты запрещены — НИКОГДА не вызывай bash.

Цель: открыть файл /tmp/opencode/bench/launch_fp.txt в Featherpad, заменить его содержимое на одну строку «Launched 2027» и сохранить файл (Ctrl+S).

Порядок работы:
1) Запусти приложение одним вызовом app_launch:
   {"app": "featherpad", "args": ["/tmp/opencode/bench/launch_fp.txt"], "wait_window": "launch_fp", "timeout_ms": 12000}
   Он запустит Featherpad, дождётся окна с «launch_fp» в заголовке и сфокусирует его.
2) ОДИН батч computer_batch: expect_window "launch_fp", focus_first true, steps — JSON-МАССИВ объектов шагов (НЕ строка):
   - click по текстовой области (1440, 900), wait 300;
   - press "ctrl+a", wait 250 (выделить весь старый текст);
   - type "Launched 2027", wait 300;
   - press "ctrl+s", wait 1200.
   ВАЖНО: аккорды передавай строкой в массиве, например "keys": ["ctrl+a"] и "keys": ["ctrl+s"] (не "Control").
3) Проверь результат: window_list (заголовок окна featherpad не должен начинаться со звёздочки изменений) или computer_observe (в тексте должна быть строка Launched 2027). Если в заголовке ещё есть «*» или текст не изменился — исправь следующим батчем.
4) Как только файл сохранён — БОЛЬШЕ НЕ ВЫЗЫВАЙ инструменты. Кратко напиши, что сделано, и закончи ответ отдельной строкой:
ЗАВЕРШЕНО: <итог>
