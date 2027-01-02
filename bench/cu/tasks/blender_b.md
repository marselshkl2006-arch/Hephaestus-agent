В Blender 5.3.1 (английский интерфейс) открыт файл /tmp/opencode/gui_b.blend: стартовая сцена (Cube, Camera, Light), куб Cube выделен. Окно развёрнуто на весь экран 2880×1800. Выполни задачу ТОЛЬКО через графический интерфейс инструментами computer use: screen_capture и computer_batch. Python-консоль, bash и файловые инструменты запрещены — НИКОГДА не вызывай bash.

ВАЖНО ПРО ФОРМАТ ВЫЗОВОВ:
- screen_capture — это ОТДЕЛЬНЫЙ вызов инструмента. НИКОГДА не включай screen_capture внутрь computer_batch (steps) — это ошибка.
- Внутри steps шаг wait ОБЯЗАТЕЛЬНО имеет целое поле "ms" (например {"action":"wait","ms":500}).
- computer_batch: expect_window "Blender", focus_first true, steps — JSON-МАССИВ объектов.

Цель (сохранить файл Ctrl+S в конце):
1) Добавить кубу Cube модификатор Array: Count = 3, Offset X = 1.5, Y = 0, Z = 0.
2) Добавить кубу Cube модификатор Subdivision Surface с уровнем 2 (Levels Viewport = 2, Render = 2).
3) Материал куба: Base Color ярко-зелёный (hex 00FF00), Metallic = 0.5.
4) Ключевые кадры Location X куба: кадр 1 → X = 0; кадр 48 → X = 3.0. После этого вернуть текущий кадр на 1.
5) Сохранить файл (Ctrl+S).

Проверенные ориентиры этого окна (пиксели полного кадра 2880×1800):
- 3D-вьюпорт: (1200, 900). move туда мыши перед горячими клавишами; клик по (1200,900) выделяет куб и снимает фокус с полей.
- Вкладки Properties (x≈2392): Object (оранжевый квадрат) — (2392, 887); Modifiers (синий гаечный ключ) — (2392, 930); Material (красный шар) — (2392, 1145).
- Любое поле: click по полю → press ctrl+a → type значение → press enter.
- Поле Search в Properties не трогай.

ПОРЯДОК РАБОТЫ: сначала Array (пока в сцене только он — его координаты фиксированы), затем Subdivision, затем материал, затем ключи, затем сохранение. После добавления Subdivision поля Array уже НЕ трогай.

Этап 1. Array (на чистой сцене, без Subdivision):
- move (1200,900), wait 250, press "f3", wait 500, type "Add Array Modifier", wait 500, press "enter", wait 800.
- click вкладки Modifiers (2392,930), wait 800.
- ОТДЕЛЬНЫЙ вызов screen_capture: region {"x":2380,"y":400,"width":500,"height":900}, question «Есть ли модификатор Array? Какие Count, Offset X, Y, Z?».
  В OCR должно быть: Array около y≈607, Count около y≈696 (значение 3), Offset X около y≈772 (1.000), Y y≈803 (0.000), Z y≈834 (0.000).
Этап 2. Параметры Array (один модификатор Array, поля на фиксированных местах):
- click поля Count (2694, 696), wait 200, ctrl+a, type "3", enter, wait 350.
- click поля Offset X (2694, 772), wait 200, ctrl+a, type "1.5", enter, wait 350.
- click поля Y (2694, 803), wait 200, ctrl+a, type "0", enter, wait 350.
- ОТДЕЛЬНЫЙ screen_capture с тем же region и question «Какие Count, Offset X, Y, Z у Array?».
  Проверь OCR: Count = 3, в строке Offset X стоит 1.500, Y = 0.000, Z = 0.000. Если Offset X не 1.500 — повтори click (2694,772), ctrl+a, "1.5", enter, wait 400 и снова screen_capture. Если 1.500 попало в Y — верни Y=0 (клик (2694,803), ctrl+a, "0", enter) и введи 1.5 в Offset X (2694,772).
Этап 3. Subdivision Surface уровня 2:
- move (1200,900), wait 250, press "ctrl+2", wait 800.
- ОТДЕЛЬНЫЙ screen_capture с region {"x":2380,"y":400,"width":500,"height":900} и question «Есть ли Subdivision (уровень 2) и Array?». В OCR должны быть Subdivision, Levels 2, Render 2 и Array. Если Subdivision не появился — move (1200,900), wait 250, press "ctrl+2", wait 800 ещё раз.
Этап 4. Материал:
- click вкладки Material (2392,1145), wait 700.
- click Base Color swatch (2700, 876), wait 800 (откроется пикер); click Hex-поля (2663, 829), wait 200, ctrl+a, type "00FF00", enter, wait 400; click по вьюпорту (1200, 900), wait 500 (закрыть пикер).
- click поля Metallic (2741, 915), wait 200, ctrl+a, type "0.5", enter, wait 400.
- ОТДЕЛЬНЫЙ screen_capture region {"x":2380,"y":400,"width":500,"height":900}, question «Какой Base Color/hex и Metallic у материала?».
Этап 5. Ключевые кадры Location X:
- click вкладки Object (2392, 887), wait 600.
- click поля Location X (2697, 651), wait 200, ctrl+a, type "0", enter, wait 300; move (2697, 651), press "i", wait 500 (ключ на кадре 1).
- click поля текущего кадра внизу (1902, 1670), wait 200, ctrl+a, type "48", enter, wait 700.
- click поля Location X (2697, 651), wait 200, ctrl+a, type "3.0", enter, wait 300; move (2697, 651), press "i", wait 500 (ключ на кадре 48).
- click поля текущего кадра (1902, 1670), wait 200, ctrl+a, type "1", enter, wait 600.
- ОТДЕЛЬНЫЙ screen_capture с question «Какой текущий кадр и что видно в полях Location?». Если сомневаешься в кадре — ещё раз введи 1 в поле кадра (1902,1670) и нажми enter.
Этап 6. Сохранение и финал:
- press "ctrl+s", wait 1500.
- Финальный ОТДЕЛЬНЫЙ screen_capture с question «Файл сохранён (в заголовке нет звёздочки изменений)?».
- Больше НИЧЕГО не делай (не вызывай bash/консоль/рендер). Заверши ход: кратко напиши, что сделано, и обязательно закончи ответ отдельной строкой: ЗАВЕРШЕНО: <итог>.

Если проверка показала расхождение — исправь по тем же координатам и сохрани ещё раз. Если клавиши не срабатывают — нажми Esc, кликни вьюпорт (1200,900) и повтори.
