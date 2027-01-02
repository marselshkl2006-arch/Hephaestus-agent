#!/usr/bin/env python3
"""CU benchmark Гефеста: запуск задач, headless-проверка результата, метрики.

Задачи живут в этом файле (TASKS). Каждая умеет:
  setup()  — подготовить свежее состояние и открыть окно приложения;
  prompt   — файл промпта в bench/cu/tasks/;
  check()  — headless-проверка результата (не со слов модели!) -> (ok, detail);
  cleanup()— закрыть окно приложения после прогона.

Запуск:
  python3 bench/cu/run_bench.py list
  python3 bench/cu/run_bench.py run blender_c simple_zenity
  python3 bench/cu/run_bench.py run --all
  python3 bench/cu/run_bench.py run blender_c --repeat 3
  python3 bench/cu/run_bench.py summary

Требуется: собранный target/release/hephaestus-rs, DISPLAY с KDE/KWin,
kdotool, blender (для blender_*), featherpad, zenity, tesseract, spectacle.
"""
from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import sqlite3
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
LIB = HERE / "lib"
TASKS_DIR = HERE / "tasks"
WORK = Path(os.environ.get("CU_BENCH_DIR", "/tmp/opencode/cu_bench"))
RESULTS = WORK / "results"
LOGS = WORK / "logs"
RUN_DIR = WORK / "run"
STATE_DB = Path(os.environ.get(
    "HEPHAESTUS_STATE_DB",
    str(Path(os.environ.get("HEPHAESTUS_HOME", str(Path.home() / ".hephaestus"))) / "state.db"),
))
DISPLAY = os.environ.get("DISPLAY", ":1")
KDOTOOL = Path.home() / ".local/bin/kdotool"
BIN = Path(os.environ.get("HEPHAESTUS_BIN", str(ROOT / "target/release/hephaestus-rs")))
ENV = {
    **os.environ,
    "DISPLAY": DISPLAY,
    "PATH": f"{Path.home() / '.local/bin'}:{os.environ.get('PATH', '')}",
    # Qt-приложения (Featherpad и т.п.) отдают AT-SPI-дерево только с
    # принудительно включённым мостом доступности.
    "QT_LINUX_ACCESSIBILITY_ALWAYS_ON": "1",
    "QT_ACCESSIBILITY": "1",
}

BLENDER_CONFIG = Path("/tmp/opencode/bcfg")


# ----------------------------------------------------------------------------
# Вспомогательные функции
# ----------------------------------------------------------------------------

def sh(cmd, timeout=60, cwd=None, env=None):
    return subprocess.run(
        cmd, cwd=cwd, env=env or ENV, text=True,
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=timeout,
    )


def kdotool(*args, timeout=8):
    try:
        return sh([str(KDOTOOL), *args], timeout=timeout).stdout.strip()
    except Exception:
        return ""


def kill_pattern(pattern: str):
    """Убить процессы, командная строка которых матчится regex (кроме себя)."""
    try:
        out = sh(["pgrep", "-f", pattern], timeout=5).stdout
    except Exception:
        return
    for line in out.splitlines():
        try:
            pid = int(line.strip())
        except ValueError:
            continue
        if pid not in (os.getpid(), os.getppid()):
            try:
                os.kill(pid, 15)
            except ProcessLookupError:
                pass
    time.sleep(0.6)


def wait_window(needle: str, timeout: float = 25.0):
    """Ждать окно, в заголовке которого есть needle; вернуть kdotool id."""
    deadline = time.time() + timeout
    while time.time() < deadline:
        out = kdotool("search", "--name", needle)
        for line in out.splitlines():
            wid = line.strip().strip("{}")
            if wid:
                return wid
        time.sleep(0.4)
    return None


def activate_window(needle: str) -> bool:
    wid = wait_window(needle)
    if not wid:
        return False
    kdotool("windowactivate", "{" + wid + "}")
    time.sleep(0.8)
    title = kdotool("getactivewindow", "getwindowname")
    return needle.lower() in title.lower()


def launch_bg(argv, log_name: str, env=None):
    LOGS.mkdir(parents=True, exist_ok=True)
    log = open(LOGS / log_name, "ab")
    return subprocess.Popen(
        argv, stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT,
        start_new_session=True, cwd=str(RUN_DIR), env=env or ENV,
    )


def max_rowid() -> int:
    if not STATE_DB.exists():
        return 0
    con = sqlite3.connect(STATE_DB)
    try:
        row = con.execute("select coalesce(max(rowid), 0) from tool_calls").fetchone()
        return int(row[0]) if row else 0
    finally:
        con.close()


def blender_inspect(blend: Path, script: str, marker: str):
    r = sh(["blender", "-b", str(blend), "--python", str(LIB / script)], timeout=120)
    for line in r.stdout.splitlines():
        if line.startswith(marker + "="):
            try:
                return json.loads(line[len(marker) + 1:] or "null")
            except json.JSONDecodeError:
                return None
    return None


def close_enough(a, b, tol=0.02) -> bool:
    try:
        return abs(float(a) - float(b)) <= tol
    except (TypeError, ValueError):
        return False


def rgba_close(a, b, tol=0.02) -> bool:
    return isinstance(a, (list, tuple)) and len(a) == len(b) and all(close_enough(x, y, tol) for x, y in zip(a, b))


def fresh_blend(path: Path) -> bool:
    BLENDER_CONFIG.mkdir(parents=True, exist_ok=True)
    if path.exists():
        path.unlink()
    expr = f"import bpy; bpy.ops.wm.save_as_mainfile(filepath={str(path)!r})"
    r = sh(["blender", "-b", "--factory-startup", "--python-expr", expr], timeout=90)
    return path.exists() and r.returncode == 0


# ----------------------------------------------------------------------------
# Проверки (headless)
# ----------------------------------------------------------------------------

def check_blender_b():
    data = blender_inspect(Path("/tmp/opencode/gui_b.blend"), "inspect_b.py", "INSPECT_B")
    if not data:
        return False, "не удалось прочитать /tmp/opencode/gui_b.blend"
    cube = (data.get("objects") or {}).get("Cube")
    if not cube:
        return False, "нет объекта Cube"
    mods = cube.get("modifiers") or []
    arr = next((m for m in mods if m.get("kind") == "array"), None)
    sub = next((m for m in mods if m.get("kind") == "subsurf"), None)
    arr_ok = bool(
        arr and arr.get("count") == 3 and arr.get("offset_method") == "Relative"
        and rgba_close(arr.get("offset_xyz"), [1.5, 0.0, 0.0])
    )
    sub_ok = bool(sub and sub.get("levels") == 2 and sub.get("render_levels") == 2)
    mat_ok = any(
        rgba_close(m.get("base_color"), [0.0, 1.0, 0.0, 1.0]) and close_enough(m.get("metallic"), 0.5)
        for m in (data.get("materials") or {}).values()
    )
    loc_x = None
    for fcurves in (data.get("actions") or {}).values():
        for fc in fcurves:
            if fc.get("data_path") == "location" and fc.get("array_index") == 0:
                keys = fc.get("keys") or []
                if len(keys) == 2 and close_enough(keys[0][0], 1) and close_enough(keys[0][1], 0.0) \
                        and close_enough(keys[1][0], 48) and close_enough(keys[1][1], 3.0):
                    loc_x = keys
    keys_ok = loc_x is not None
    frame_ok = data.get("frame_current") == 1
    detail = {
        "array": arr, "subsurf": sub, "material_ok": mat_ok,
        "loc_x_keys": loc_x, "frame": data.get("frame_current"),
        "checks": {"array": arr_ok, "subsurf": sub_ok, "material": mat_ok,
                   "keys": keys_ok, "frame": frame_ok},
    }
    return all(detail["checks"].values()), detail


def check_blender_c():
    data = blender_inspect(Path("/tmp/opencode/gui_c.blend"), "inspect_c.py", "INSPECT_C")
    if not data:
        return False, "не удалось прочитать /tmp/opencode/gui_c.blend"
    arr = data.get("array") or {}
    arr_ok = bool(
        arr.get("count") == 3 and close_enough(arr.get("x"), 1.0)
        and close_enough(arr.get("y", 1), 0.0) and close_enough(arr.get("z", 1), 0.0)
        and arr.get("offset_method", "Relative") == "Relative"
    )
    color_ok = rgba_close(data.get("base_color"), [1.0, 0.0, 0.0, 1.0])
    frame_ok = data.get("frame_current") == 1
    detail = {
        "array": arr, "base_color": data.get("base_color"),
        "material": data.get("material"), "frame": data.get("frame_current"),
        "checks": {"array": arr_ok, "color": color_ok, "frame": frame_ok},
    }
    return all(detail["checks"].values()), detail


FP_FILE = Path("/tmp/opencode/bench/simple_fp.txt")
FP_EXPECTED = "Hello Hephaestus 2027\nline two 42"
LAUNCH_FILE = Path("/tmp/opencode/bench/launch_fp.txt")
LAUNCH_EXPECTED = "Launched 2027"
ZENITY_TITLE = "Анкета Гефеста"
ZENITY_OUT = Path("/tmp/opencode/bench/form_out.txt")
ZENITY_EXPECTED = "Hephaestus|Omsk-42"
CLIP_TITLE = "Буфер Гефеста"
CLIP_OUT = Path("/tmp/opencode/bench/clip_out.txt")
CLIP_EXPECTED = "Clip-42"
ENTRY_TITLE = "Код Гефеста"
ENTRY_OUT = Path("/tmp/opencode/bench/entry_out.txt")
ENTRY_EXPECTED = "NEW-777"
CLIPSET_TITLE = "Буфер записи"
CLIPSET_OUT = Path("/tmp/opencode/bench/clipset_out.txt")
CLIPSET_EXPECTED = "Set-2027!"
FORM_A_TITLE = "Форма А"
FORM_B_TITLE = "Форма Б"
FORM_A_OUT = Path("/tmp/opencode/bench/form_a.txt")
FORM_B_OUT = Path("/tmp/opencode/bench/form_b.txt")
FOCUS_EXPECTED = "Second 42"
LIST_TITLE = "Выбор цвета"
LIST_OUT = Path("/tmp/opencode/bench/list_out.txt")
LIST_EXPECTED = "Зелёный"
SAVEAS_SRC = Path("/tmp/opencode/bench/saveas_src.txt")
SAVEAS_OUT = Path("/tmp/opencode/bench/saveas_out.txt")
SAVEAS_EXPECTED = "old saveas"


def check_featherpad():
    if not FP_FILE.exists():
        return False, "файл не существует"
    raw = FP_FILE.read_text(encoding="utf-8", errors="replace").replace("\r\n", "\n")
    got = raw.rstrip("\n")
    ok = got == FP_EXPECTED
    return ok, {"got": got[:200], "expected": FP_EXPECTED}


def check_launch():
    if not LAUNCH_FILE.exists():
        return False, "файл не существует"
    raw = LAUNCH_FILE.read_text(encoding="utf-8", errors="replace").replace("\r\n", "\n")
    got = raw.rstrip("\n")
    ok = got == LAUNCH_EXPECTED
    return ok, {"got": got[:200], "expected": LAUNCH_EXPECTED}


def check_saveas():
    if not SAVEAS_OUT.exists():
        return False, "новый файл saveas_out.txt не создан"
    raw = SAVEAS_OUT.read_text(encoding="utf-8", errors="replace").replace("\r\n", "\n")
    got = raw.rstrip("\n")
    src_raw = SAVEAS_SRC.read_text(encoding="utf-8", errors="replace").replace("\r\n", "\n").rstrip("\n") if SAVEAS_SRC.exists() else None
    active = kdotool("getactivewindow", "getwindowname")
    ok = got == SAVEAS_EXPECTED and src_raw == SAVEAS_EXPECTED
    return ok, {
        "got": got[:200],
        "expected": SAVEAS_EXPECTED,
        "source_got": (src_raw or "")[:200],
        "active_window": active[:200],
    }


def check_zenity():
    if not ZENITY_OUT.exists():
        return False, "диалог не записал результат (нажат OK?)"
    raw = ZENITY_OUT.read_text(encoding="utf-8", errors="replace").strip()
    ok = raw == ZENITY_EXPECTED
    return ok, {"got": raw[:200], "expected": ZENITY_EXPECTED}


def check_clipboard_idle():
    return check_text_value(CLIP_OUT, CLIP_EXPECTED)


def check_text_value(path: Path, expected: str):
    if not path.exists():
        return False, "диалог не записал результат (нажат OK?)"
    raw = path.read_text(encoding="utf-8", errors="replace").strip()
    ok = raw == expected
    return ok, {"got": raw[:200], "expected": expected}


def check_window_focus():
    ok_b, detail_b = check_text_value(FORM_B_OUT, FOCUS_EXPECTED)
    a_raw = FORM_A_OUT.read_text(encoding="utf-8", errors="replace").strip() if FORM_A_OUT.exists() else None
    a_open = bool(kdotool("search", "--name", FORM_A_TITLE).strip())
    ok = ok_b and (a_raw in (None, "")) and a_open
    return ok, {
        "form_b": detail_b,
        "form_a_got": a_raw,
        "form_a_still_open": a_open,
    }


# ----------------------------------------------------------------------------
# Задачи
# ----------------------------------------------------------------------------

class Task:
    name = ""
    title = ""
    prompt = ""
    expect_window = ""
    app = ""

    def setup(self) -> bool:
        raise NotImplementedError

    def check(self):
        raise NotImplementedError

    def cleanup(self):
        pass


class BlenderTask(Task):
    blend = ""
    inspect_script = ""
    inspect_marker = ""

    def setup(self) -> bool:
        kill_pattern(rf"^blender {re.escape(self.blend)}")
        if not fresh_blend(Path(self.blend)):
            return False
        env = {**ENV, "BLENDER_USER_CONFIG": str(BLENDER_CONFIG)}
        launch_bg(["blender", self.blend], f"{self.name}_app.log", env=env)
        return activate_window(self.expect_window)

    def cleanup(self):
        kill_pattern(rf"^blender {re.escape(self.blend)}")


class BlenderB(BlenderTask):
    name = "blender_b"
    title = "Blender: Array + Subdivision + материал + ключевые кадры"
    prompt = "blender_b.md"
    expect_window = "gui_b"
    blend = "/tmp/opencode/gui_b.blend"
    app = "blender"

    def check(self):
        return check_blender_b()


class BlenderC(BlenderTask):
    name = "blender_c"
    title = "Blender: Array ×3 + красный материал + сохранение"
    prompt = "blender_c.md"
    expect_window = "gui_c"
    blend = "/tmp/opencode/gui_c.blend"
    app = "blender"

    def check(self):
        return check_blender_c()


class FeatherpadTask(Task):
    name = "simple_featherpad"
    title = "Featherpad: заменить текст в файле и сохранить"
    prompt = "simple_featherpad.md"
    expect_window = "simple_fp"
    app = "featherpad"

    def setup(self) -> bool:
        kill_pattern(r"featherpad /tmp/opencode/bench/simple_fp\.txt")
        FP_FILE.parent.mkdir(parents=True, exist_ok=True)
        FP_FILE.write_text("old text\n", encoding="utf-8")
        launch_bg(["featherpad", str(FP_FILE)], "simple_featherpad_app.log")
        return activate_window(self.expect_window)

    def check(self):
        return check_featherpad()

    def cleanup(self):
        kill_pattern(r"featherpad /tmp/opencode/bench/simple_fp\.txt")


class FeatherpadSaveAsTask(Task):
    """Featherpad: Ctrl+Shift+S, в диалоге «Сохранить как...» ввести новое имя
    файла (в той же папке) и сохранить; проверяется содержимое нового файла."""

    name = "simple_featherpad_saveas"
    title = "Featherpad: «Сохранить как» под новым именем (диалог Qt)"
    prompt = "simple_featherpad_saveas.md"
    expect_window = "saveas_src"
    app = "featherpad"

    def setup(self) -> bool:
        kill_pattern(r"featherpad /tmp/opencode/bench/saveas_src\.txt")
        SAVEAS_SRC.parent.mkdir(parents=True, exist_ok=True)
        SAVEAS_SRC.write_text(SAVEAS_EXPECTED + "\n", encoding="utf-8")
        if SAVEAS_OUT.exists():
            SAVEAS_OUT.unlink()
        launch_bg(["featherpad", str(SAVEAS_SRC)], "simple_featherpad_saveas_app.log")
        return activate_window(self.expect_window)

    def check(self):
        return check_saveas()

    def cleanup(self):
        kill_pattern(r"featherpad /tmp/opencode/bench/saveas_src\.txt")


class ZenityTask(Task):
    name = "simple_zenity"
    title = "Zenity: заполнить форму и нажать OK"
    prompt = "simple_zenity.md"
    expect_window = ZENITY_TITLE
    app = "zenity"

    def setup(self) -> bool:
        kill_pattern(r"zenity --forms")
        ZENITY_OUT.parent.mkdir(parents=True, exist_ok=True)
        if ZENITY_OUT.exists():
            ZENITY_OUT.unlink()
        cmd = (
            "exec zenity --forms --title='Анкета Гефеста' --text='Заполните поля' "
            "--add-entry='Имя' --add-entry='Город' --separator='|' "
            f"> '{ZENITY_OUT}' 2>/dev/null"
        )
        launch_bg(["bash", "-c", cmd], "simple_zenity_app.log")
        return activate_window(self.expect_window)

    def check(self):
        return check_zenity()

    def cleanup(self):
        kill_pattern(r"zenity --forms")


class ZenityObserveTask(ZenityTask):
    """Та же zenity-форма, но без готовых координат: модель обязана взять их
    из computer_observe (AT-SPI + OCR + set-of-marks)."""

    name = "simple_zenity_observe"
    title = "Zenity: заполнить форму по меткам computer_observe (без готовых координат)"
    prompt = "simple_zenity_observe.md"


class ClipboardIdleTask(Task):
    """Текст лежит в системном буфере: его нужно прочитать clipboard_get и
    ввести в поле, а после OK дождаться стабилизации экрана wait_for_idle."""

    name = "simple_clipboard_idle"
    title = "Zenity: вставить текст из буфера обмена + wait_for_idle"
    prompt = "simple_clipboard_idle.md"
    expect_window = CLIP_TITLE
    app = "zenity"

    def setup(self) -> bool:
        kill_pattern(r"zenity --forms")
        CLIP_OUT.parent.mkdir(parents=True, exist_ok=True)
        if CLIP_OUT.exists():
            CLIP_OUT.unlink()
        sh(["bash", "-c", f"printf %s '{CLIP_EXPECTED}' | wl-copy >/dev/null 2>&1"])
        cmd = (
            f"exec zenity --forms --title='{CLIP_TITLE}' --text='Вставьте текст из буфера' "
            "--add-entry='Текст' "
            f"> '{CLIP_OUT}' 2>/dev/null"
        )
        launch_bg(["bash", "-c", cmd], "simple_clipboard_idle_app.log")
        return activate_window(self.expect_window)

    def check(self):
        return check_clipboard_idle()

    def cleanup(self):
        kill_pattern(r"zenity --forms")


class AppLaunchTask(Task):
    """Приложение изначально не открыто: его нужно запустить через app_launch
    с ожиданием окна, затем отредактировать и сохранить файл."""

    name = "simple_app_launch"
    title = "Featherpad: запустить приложение через app_launch и сохранить файл"
    prompt = "simple_app_launch.md"
    expect_window = ""
    app = "featherpad"

    def setup(self) -> bool:
        kill_pattern(r"featherpad /tmp/opencode/bench/launch_fp\.txt")
        LAUNCH_FILE.parent.mkdir(parents=True, exist_ok=True)
        LAUNCH_FILE.write_text("old launch\n", encoding="utf-8")
        time.sleep(0.4)
        return True

    def check(self):
        return check_launch()

    def cleanup(self):
        kill_pattern(r"featherpad /tmp/opencode/bench/launch_fp\.txt")


class ZenityEntryTask(Task):
    """Zenity --entry с предзаполненным OLD-000: его надо заменить через Ctrl+A."""

    name = "simple_zenity_entry"
    title = "Zenity: заменить предзаполненный текст в поле и подтвердить"
    prompt = "simple_zenity_entry.md"
    expect_window = ENTRY_TITLE
    app = "zenity"

    def setup(self) -> bool:
        kill_pattern(r"zenity --")
        ENTRY_OUT.parent.mkdir(parents=True, exist_ok=True)
        if ENTRY_OUT.exists():
            ENTRY_OUT.unlink()
        cmd = (
            f"exec zenity --entry --title='{ENTRY_TITLE}' --text='Введите новый код' "
            f"--entry-text='OLD-000' > '{ENTRY_OUT}' 2>/dev/null"
        )
        launch_bg(["bash", "-c", cmd], "simple_zenity_entry_app.log")
        ok = activate_window(self.expect_window)
        time.sleep(0.4)
        return ok

    def check(self):
        return check_text_value(ENTRY_OUT, ENTRY_EXPECTED)

    def cleanup(self):
        kill_pattern(r"zenity --")


class ClipboardSetTask(Task):
    """Текст нужно положить в буфер через clipboard_set и вставить Ctrl+V."""

    name = "simple_clipboard_set"
    title = "Zenity: записать текст в буфер обмена и вставить Ctrl+V"
    prompt = "simple_clipboard_set.md"
    expect_window = CLIPSET_TITLE
    app = "zenity"

    def setup(self) -> bool:
        kill_pattern(r"zenity --")
        CLIPSET_OUT.parent.mkdir(parents=True, exist_ok=True)
        if CLIPSET_OUT.exists():
            CLIPSET_OUT.unlink()
        cmd = (
            f"exec zenity --forms --title='{CLIPSET_TITLE}' --text='Вставьте текст из буфера' "
            "--add-entry='Текст' "
            f"> '{CLIPSET_OUT}' 2>/dev/null"
        )
        launch_bg(["bash", "-c", cmd], "simple_clipboard_set_app.log")
        return activate_window(self.expect_window)

    def check(self):
        return check_text_value(CLIPSET_OUT, CLIPSET_EXPECTED)

    def cleanup(self):
        kill_pattern(r"zenity --")


class WindowFocusTask(Task):
    """Два диалога: активна «Форма А», работать нужно в «Форме Б»."""

    name = "simple_window_focus"
    title = "Zenity: переключиться на другое окно (window_focus) и заполнить его"
    prompt = "simple_window_focus.md"
    expect_window = FORM_A_TITLE
    app = "zenity"

    def setup(self) -> bool:
        kill_pattern(r"zenity --")
        FORM_A_OUT.parent.mkdir(parents=True, exist_ok=True)
        for p in (FORM_A_OUT, FORM_B_OUT):
            if p.exists():
                p.unlink()
        cmd_b = (
            f"exec zenity --forms --title='{FORM_B_TITLE}' --text='Введите текст' "
            "--add-entry='Текст' "
            f"> '{FORM_B_OUT}' 2>/dev/null"
        )
        cmd_a = (
            f"exec zenity --forms --title='{FORM_A_TITLE}' --text='Введите текст' "
            "--add-entry='Текст' "
            f"> '{FORM_A_OUT}' 2>/dev/null"
        )
        launch_bg(["bash", "-c", cmd_b], "simple_window_focus_b.log")
        if not activate_window(FORM_B_TITLE):
            return False
        launch_bg(["bash", "-c", cmd_a], "simple_window_focus_a.log")
        return activate_window(FORM_A_TITLE)

    def check(self):
        return check_window_focus()

    def cleanup(self):
        kill_pattern(r"zenity --")


class ZenityListTask(Task):
    """Zenity --list --radiolist: выбрать строку в списке и нажать ОК."""

    name = "simple_zenity_list"
    title = "Zenity: выбрать строку в списке (radiolist) и нажать ОК"
    prompt = "simple_zenity_list.md"
    expect_window = LIST_TITLE
    app = "zenity"

    def setup(self) -> bool:
        kill_pattern(r"zenity --")
        LIST_OUT.parent.mkdir(parents=True, exist_ok=True)
        if LIST_OUT.exists():
            LIST_OUT.unlink()
        cmd = (
            f"exec zenity --list --radiolist --title='{LIST_TITLE}' --text='Выберите цвет' "
            "--column='Выбор' --column='Цвет' "
            "TRUE 'Красный' FALSE 'Синий' FALSE 'Зелёный' "
            f"--print-column=2 --separator='|' > '{LIST_OUT}' 2>/dev/null"
        )
        launch_bg(["bash", "-c", cmd], "simple_zenity_list_app.log")
        return activate_window(self.expect_window)

    def check(self):
        return check_text_value(LIST_OUT, LIST_EXPECTED)

    def cleanup(self):
        kill_pattern(r"zenity --")


TASKS = {
    t.name: t
    for t in [
        BlenderB(),
        BlenderC(),
        FeatherpadTask(),
        FeatherpadSaveAsTask(),
        ZenityTask(),
        ZenityObserveTask(),
        ClipboardIdleTask(),
        AppLaunchTask(),
        ZenityEntryTask(),
        ClipboardSetTask(),
        WindowFocusTask(),
        ZenityListTask(),
    ]
}


# ----------------------------------------------------------------------------
# Прогон и сводка
# ----------------------------------------------------------------------------

def run_metrics(since: int) -> dict:
    r = subprocess.run(
        [sys.executable, str(LIB / "metrics.py"), str(since), "--json"],
        env={**ENV, "HEPHAESTUS_STATE_DB": str(STATE_DB)},
        text=True, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
    )
    try:
        return json.loads(r.stdout)
    except Exception:
        return {}


def run_task(name: str, max_iter: int, timeout: int, tag: str = "") -> dict:
    task = TASKS[name]
    WORK.mkdir(parents=True, exist_ok=True)
    RESULTS.mkdir(parents=True, exist_ok=True)
    RUN_DIR.mkdir(parents=True, exist_ok=True)
    prompt_file = TASKS_DIR / task.prompt
    run_name = f"{name}{tag}"
    print(f"\n=== {run_name}: {task.title} ===", flush=True)

    ok_setup = False
    try:
        ok_setup = task.setup()
    except Exception as e:
        print(f"setup error: {e}")
    if not ok_setup:
        record = {
            "task": name, "run": run_name, "ok": False, "setup_ok": False, "ts": time.strftime("%F %T"),
            "detail": {"error": "не удалось открыть/сфокусировать окно приложения"},
        }
        write_result(record)
        try:
            task.cleanup()
        except Exception:
            pass
        return record

    since = max_rowid()
    t0 = time.time()
    timeout_hit = False
    try:
        r = sh([str(LIB / "run_task.sh"), run_name, str(prompt_file), task.expect_window,
                str(max_iter), str(timeout)], timeout=timeout + 180)
        run_log = r.stdout
    except subprocess.TimeoutExpired as e:
        run_log = (e.stdout or "") if isinstance(e.stdout, str) else ""
        timeout_hit = True
    wall = round(time.time() - t0, 1)
    LOGS.mkdir(parents=True, exist_ok=True)
    (LOGS / f"{run_name}_run.log").write_text(run_log, encoding="utf-8")
    if "TIMEOUT:" in run_log:
        timeout_hit = True

    metrics = run_metrics(since)
    try:
        check_ok, detail = task.check()
    except Exception as e:
        check_ok, detail = False, {"error": f"check: {e}"}
    try:
        task.cleanup()
    except Exception:
        pass

    record = {
        "task": name,
        "run": run_name,
        "title": task.title,
        "ok": bool(check_ok),
        "setup_ok": True,
        "timeout": timeout_hit,
        "wall_sec": wall,
        "ts": time.strftime("%F %T"),
        "metrics": metrics,
        "detail": detail,
    }
    write_result(record)
    print_result(record)
    return record


def write_result(record: dict):
    RESULTS.mkdir(parents=True, exist_ok=True)
    (RESULTS / f"{record['run']}.json").write_text(
        json.dumps(record, ensure_ascii=False, indent=2), encoding="utf-8"
    )
    with open(RESULTS / "history.jsonl", "a", encoding="utf-8") as f:
        f.write(json.dumps(record, ensure_ascii=False) + "\n")


def print_result(rec: dict):
    m = rec.get("metrics") or {}
    steps = f"{m.get('batch_steps_completed', 0)}/{m.get('batch_steps_planned', 0)}"
    print(
        f"RESULT {rec['run']}: ok={rec['ok']} wall={rec.get('wall_sec', '-')}s "
        f"calls={m.get('calls', '-')} errors={m.get('errors', '-')} steps={steps} "
        f"timeout={rec.get('timeout', False)}"
    )
    print(f"  detail: {json.dumps(rec.get('detail'), ensure_ascii=False)[:500]}")


def print_summary():
    files = sorted(RESULTS.glob("*.json"))
    if not files:
        print("результатов пока нет")
        return
    print(f"{'run':26} {'ok':5} {'wall':>6} {'calls':>5} {'err':>4} {'steps':>8}  title")
    for f in files:
        r = json.loads(f.read_text(encoding="utf-8"))
        m = r.get("metrics") or {}
        steps = f"{m.get('batch_steps_completed', 0)}/{m.get('batch_steps_planned', 0)}"
        print(
            f"{r.get('run', f.stem):26} {str(r.get('ok')):5} {str(r.get('wall_sec', '-')):>6} "
            f"{str(m.get('calls', '-')):>5} {str(m.get('errors', '-')):>4} {steps:>8}  {r.get('title', '')}"
        )


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)
    sub.add_parser("list")
    pr = sub.add_parser("run")
    pr.add_argument("tasks", nargs="*")
    pr.add_argument("--all", action="store_true")
    pr.add_argument("--max-iter", type=int, default=40)
    pr.add_argument("--timeout", type=int, default=int(os.environ.get("CU_BENCH_TIMEOUT", "420")))
    pr.add_argument("--repeat", type=int, default=1)
    sub.add_parser("summary")
    args = ap.parse_args()

    if args.cmd == "list":
        for t in TASKS.values():
            print(f"{t.name:20} {t.title}")
        return
    if args.cmd == "summary":
        print_summary()
        return

    names = list(TASKS) if args.all else args.tasks
    bad = [n for n in names if n not in TASKS]
    if bad or not names:
        print(f"неизвестные задачи: {bad or '(пусто)'}; доступны: {', '.join(TASKS)}")
        sys.exit(2)
    for name in names:
        for i in range(args.repeat):
            tag = f"#{i + 1}" if args.repeat > 1 else ""
            run_task(name, args.max_iter, args.timeout, tag)
    print("\n--- summary ---")
    print_summary()


if __name__ == "__main__":
    main()
