#!/usr/bin/env bash
# Один автономный CU-прогон агента (benchmark).
# usage: run_task.sh <name> <prompt_file> <expect_window> [max_iterations] [timeout_sec]
# env:
#   HEPHAESTUS_BIN   — путь к бинарнику (по умолчанию <repo>/target/release/hephaestus-rs)
#   CU_BENCH_DIR     — рабочий каталог прогона (по умолчанию /tmp/opencode/cu_bench)
#   CU_WHITELIST     — белый список инструментов (по умолчанию CU-инструменты)
# На время прогона включает английскую раскладку и возвращает прежнюю на выходе.
set -u
name="$1"; prompt_file="$2"; expect_win="${3:-}"
maxit="${4:-40}"; timeout_s="${5:-420}"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
BIN="${HEPHAESTUS_BIN:-$ROOT/target/release/hephaestus-rs}"
WORK="${CU_BENCH_DIR:-/tmp/opencode/cu_bench}"
LOGDIR="$WORK/logs"
RUNDIR="$WORK/run"
KDOTOOL="${HEPHAESTUS_KDOTOOL:-$HOME/.local/bin/kdotool}"
mkdir -p "$LOGDIR" "$RUNDIR"
export DISPLAY="${DISPLAY:-:1}"
export PATH="$HOME/.local/bin:$PATH"

if [ ! -f "$prompt_file" ]; then echo "ABORT: нет файла промпта: $prompt_file"; exit 2; fi
if [ ! -x "$BIN" ]; then echo "ABORT: нет бинарника: $BIN (собери cargo build --release)"; exit 2; fi

# Английская раскладка на время прогона; прежнюю возвращаем при выходе.
old_layout=""
if command -v qdbus6 >/dev/null 2>&1; then
  old_layout=$(qdbus6 org.kde.keyboard /Layouts org.kde.KeyboardLayouts.getLayout 2>/dev/null || true)
  case "$old_layout" in
    0|1|2|3|4) qdbus6 org.kde.keyboard /Layouts org.kde.KeyboardLayouts.setLayout 0 >/dev/null 2>&1 || true ;;
    *) old_layout="" ;;
  esac
fi
restore_layout() {
  if [ -n "${old_layout:-}" ]; then
    qdbus6 org.kde.keyboard /Layouts org.kde.KeyboardLayouts.setLayout "$old_layout" >/dev/null 2>&1 || true
  fi
}
trap restore_layout EXIT

if [ -n "$expect_win" ] && [ -x "$KDOTOOL" ]; then
  wid=$("$KDOTOOL" search --name "$expect_win" 2>/dev/null | head -1 | tr -d '{}')
  if [ -n "$wid" ]; then "$KDOTOOL" windowactivate "{$wid}" 2>/dev/null; sleep 0.6; fi
  active=$("$KDOTOOL" getactivewindow getwindowname 2>/dev/null)
  if [[ "$active" != *"$expect_win"* ]]; then
    echo "ABORT: активно окно «$active», ожидалось окно с «$expect_win»"; exit 2
  fi
  echo "focus ok: $active"
fi

wl="${CU_WHITELIST:-screen_capture,screen_list,computer_batch,computer_info,window_list,window_focus,computer_observe,clipboard_get,clipboard_set,app_launch}"
prompt=$(cat "$prompt_file")
log="$LOGDIR/$name.log"
rm -f "$log"
pidfile="$LOGDIR/$name.pid"
rm -f "$pidfile"
out=$(cd "$RUNDIR" && HEPHAESTUS_TYPE_TEXT_KEYS=1 \
  HEPHAESTUS_MAX_ITERATIONS="$maxit" \
  HEPHAESTUS_TOOL_NUDGE="${HEPHAESTUS_TOOL_NUDGE:-1}" \
  HEPHAESTUS_MAX_SAME_TOOL_PER_TURN="${HEPHAESTUS_MAX_SAME_TOOL_PER_TURN:-40}" \
  HEPHAESTUS_MAX_TOTAL_TOOLS_PER_TURN="${HEPHAESTUS_MAX_TOTAL_TOOLS_PER_TURN:-80}" \
  HEPHAESTUS_TOOL_WHITELIST="$wl" \
  "$BIN" --detach --detach-log "$log" --pid-file "$pidfile" --simple "$prompt" --yes --no-telegram --no-logo --debug 2>&1)
echo "launcher: $out"
pid=$(echo "$out" | sed -n 's/^PID=\([0-9]*\).*/\1/p')
[ -n "$pid" ] || { echo "no pid"; exit 3; }
started=$(date +%s)
timed_out=0
while kill -0 "$pid" 2>/dev/null; do
  now=$(date +%s)
  if [ $((now - started)) -ge "$timeout_s" ]; then
    echo "TIMEOUT: still running pid=$pid after ${timeout_s}s, killing"
    kill "$pid" 2>/dev/null
    timed_out=1
    sleep 1
    break
  fi
  sleep 0.5
done
elapsed=$(( $(date +%s) - started ))
echo "elapsed: ${elapsed}s (timeout=${timed_out})"
echo "--- log tail ---"
tail -20 "$log" 2>/dev/null | sed 's/\x1b\[[0-9;]*m//g'
if [ -x "$KDOTOOL" ]; then echo "--- active window now ---"; "$KDOTOOL" getactivewindow getwindowname 2>/dev/null; fi
if command -v spectacle >/dev/null 2>&1; then
  spectacle -b -n -f -o "$LOGDIR/${name}_after.png" >/dev/null 2>&1 || true
fi
exit 0
