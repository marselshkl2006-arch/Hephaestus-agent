#!/usr/bin/env python3
"""AT-SPI2-дамп дерева активного окна в JSON (используется computer_observe).

usage: atspi_tree.py [--title <подстрока>] [--max-elements N] [--max-depth D]
Вывод — одна строка JSON:
  {"ok":true,"app":"...","frame":"...","frame_rect":[x,y,w,h],
   "elements":[{"role","name","x","y","w","h","states","actions","value","text_value","depth"}],
   "truncated":bool}
Координаты — WINDOW_COORDS (1), т.е. относительно окна (в логической сетке),
  frame_rect при этом [0,0,w,h]; Rust-сторона добавляет позицию окна из
  kdotool. Фолбэк — XY_SCREEN (0). ВАЖНО: coord_type только 0..2; значение 3
  роняет GTK-приложения по g_assert (проверено на zenity).
"""
import json
import sys

# Роли, которые полезны как метки действия/ввода (остальное — шум контейнеров).
INTERACTIVE_ROLES = {
    "push button", "button", "toggle button", "check box", "radio button",
    "menu item", "check menu item", "radio menu item", "menu", "popup menu",
    "combo box", "combo box list", "entry", "text", "password text",
    "spin button", "slider", "scroll bar", "tab", "page tab", "page tab list",
    "list item", "tree item", "link", "table cell", "column header",
    "row header", "heading", "tool bar", "status bar", "dialog", "alert",
}
# Состояния, которые стоит показывать модели (остальные — внутренние).
USEFUL_STATES = {
    "enabled", "sensitive", "showing", "visible", "focused", "editable",
    "checked", "selected", "pressed", "expanded", "focusable", "active",
    "checkable", "modal", "multiselectable",
}
CLIPBOARD_PREFIXES = ("clipboard.", "selection.", "link.")


def parse_args(argv):
    opts = {"title": "", "max_elements": 70, "max_depth": 10}
    i = 0
    while i < len(argv):
        a = argv[i]
        if a == "--title" and i + 1 < len(argv):
            opts["title"] = argv[i + 1]
            i += 2
        elif a == "--max-elements" and i + 1 < len(argv):
            try:
                opts["max_elements"] = max(1, min(200, int(argv[i + 1])))
            except ValueError:
                pass
            i += 2
        elif a == "--max-depth" and i + 1 < len(argv):
            try:
                opts["max_depth"] = max(1, min(20, int(argv[i + 1])))
            except ValueError:
                pass
            i += 2
        else:
            i += 1
    return opts


def safe(fn, default=None):
    try:
        return fn()
    except Exception:
        return default


def extents(acc):
    comp = safe(lambda: acc.queryComponent())
    if comp is None:
        return None
    # WINDOW_COORDS (1): координаты относительно окна. На GTK4 (zenity)
    # getExtents(0) (screen) отдаёт (0,0) для ВСЕХ элементов, а getExtents(1)
    # даёт настоящие координаты внутри окна; Rust добавляет позицию окна из
    # kdotool (frame_rect при этом [0,0,w,h]). Если приложение не поддерживает
    # тип 1 — фолбэк на 0. ВАЖНО: coord_type вне 0..2 (например 3) роняет
    # GTK-приложение по g_assert — никогда не передавать другие значения.
    e = safe(lambda: comp.getExtents(1))
    if e is None:
        e = safe(lambda: comp.getExtents(0))
    if e is None:
        return None
    return (int(e.x), int(e.y), int(e.width), int(e.height))


def node_info(acc):
    role = safe(acc.getRoleName, "") or ""
    name = " ".join(str(safe(lambda: acc.name, "") or "").split())[:120]
    ext = extents(acc)
    if ext is None:
        return None
    states = []
    ss = safe(lambda: acc.getState())
    if ss is not None:
        for st in safe(lambda: ss.getStates(), []) or []:
            nm = safe(lambda st=st: st.value_nick, "")
            if nm in USEFUL_STATES:
                states.append(nm)
    raw_actions = []
    act = safe(lambda: acc.queryAction())
    if act is not None:
        n = safe(lambda: act.nActions, 0) or 0
        for i in range(min(n, 8)):
            nm = safe(lambda i=i: act.getName(i), "")
            if nm:
                raw_actions.append(nm)
    actions = [a for a in raw_actions if not a.startswith(CLIPBOARD_PREFIXES)]
    if not actions and raw_actions:
        # У label-элементов GTK есть только clipboard.*-действия — это шум,
        # а не действие пользователя.
        actions = []
    value = safe(lambda: acc.queryValue().currentValue)
    text_value = None
    if role in ("entry", "text", "password text"):
        raw = safe(lambda: acc.queryText().getText(0, -1))
        if isinstance(raw, str) and raw:
            text_value = raw[:200]
    return {
        "role": role,
        "name": name,
        "x": ext[0], "y": ext[1], "w": ext[2], "h": ext[3],
        "states": states,
        "actions": actions[:4],
        "value": value,
        "text_value": text_value,
    }


def is_interesting(info):
    if info is None or info["w"] <= 1 or info["h"] <= 1:
        return False
    role = info["role"]
    if info["actions"]:
        return True
    if role in INTERACTIVE_ROLES:
        return bool(info["name"] or info["text_value"] or role in ("entry", "text"))
    return False


def find_frame(desk, title):
    """Найти frame/dialog активного окна: точное имя, затем подстрока."""
    tl = (title or "").strip().lower()
    frames = []
    apps = [safe(lambda i=i: desk.getChildAtIndex(i)) for i in range(min(safe(lambda: desk.childCount, 0) or 0, 80))]
    for app in apps:
        if app is None:
            continue
        n = min(safe(lambda: app.childCount, 0) or 0, 60)
        for j in range(n):
            fr = safe(lambda j=j: app.getChildAtIndex(j))
            if fr is None:
                continue
            role = safe(fr.getRoleName, "")
            if role not in ("frame", "dialog", "window", "alert"):
                continue
            nm = " ".join(str(safe(lambda: fr.name, "") or "").split())
            ext = extents(fr)
            if ext is not None:
                frames.append((app, fr, nm, ext))
    if not tl:
        return None
    for item in frames:
        if item[2].lower() == tl:
            return item
    candidates = [it for it in frames if it[2] and (tl in it[2].lower() or it[2].lower() in tl)]
    if candidates:
        candidates.sort(key=lambda it: it[3][2] * it[3][3], reverse=True)
        return candidates[0]
    return None


def dump_tree(frame, max_elements, max_depth):
    out = []
    truncated = False
    queue = []
    n = min(safe(lambda: frame.childCount, 0) or 0, 300)
    for i in range(n):
        ch = safe(lambda i=i: frame.getChildAtIndex(i))
        if ch is not None:
            # path — уникальный путь элемента от frame (индексы детей через /).
            # Rust-сторона калибрует координаты по группам: элементы с одним
            # родителем (group = путь родителя) получают общий сдвиг.
            queue.append((ch, 1, str(i)))
    visited = 0
    while queue:
        if len(out) >= max_elements:
            truncated = True
            break
        acc, depth, path = queue.pop(0)
        visited += 1
        if visited > 3000:
            truncated = True
            break
        if depth > max_depth:
            continue
        info = safe(lambda: node_info(acc))
        if is_interesting(info):
            ok = info.copy()
            ok["depth"] = depth
            ok["group"] = path.rsplit("/", 1)[0] if "/" in path else ""
            out.append(ok)
            if len(out) >= max_elements:
                truncated = True
                break
        cn = min(safe(lambda: acc.childCount, 0) or 0, 200)
        for i in range(cn):
            ch = safe(lambda i=i: acc.getChildAtIndex(i))
            if ch is not None:
                queue.append((ch, depth + 1, f"{path}/{i}"))
    return out, truncated


def main():
    opts = parse_args(sys.argv[1:])
    try:
        import pyatspi
    except Exception as e:
        print(json.dumps({"ok": False, "error": f"pyatspi недоступен: {e}"}, ensure_ascii=False))
        return
    desk = safe(lambda: pyatspi.Registry.getDesktop(0))
    if desk is None:
        print(json.dumps({"ok": False, "error": "AT-SPI desktop недоступен (нет шины/сессии)"}, ensure_ascii=False))
        return
    found = find_frame(desk, opts["title"])
    if found is None:
        print(json.dumps({
            "ok": True, "app": "", "frame": "", "frame_rect": None, "elements": [],
            "truncated": False,
            "note": "активное окно не найдено в AT-SPI (приложение не отдаёт accessibility)",
        }, ensure_ascii=False))
        return
    app, frame, nm, ext = found
    elements, truncated = dump_tree(frame, opts["max_elements"], opts["max_depth"])
    print(json.dumps({
        "ok": True,
        "app": (safe(lambda: app.name, "") or ""),
        "frame": nm,
        "frame_rect": [ext[0], ext[1], ext[2], ext[3]],
        "elements": elements,
        "truncated": truncated,
    }, ensure_ascii=False, separators=(",", ":")))


if __name__ == "__main__":
    main()
