#!/usr/bin/env python3
"""Метрики прогона Гефеста по tool_calls начиная с rowid > since.
usage: metrics.py <since_rowid> [--json]
"""
import os, sys, json, sqlite3, statistics, pathlib

since = int(sys.argv[1])
as_json = "--json" in sys.argv
DB = pathlib.Path(os.environ.get("HEPHAESTUS_STATE_DB") or (
    pathlib.Path(os.environ.get("HEPHAESTUS_HOME", str(pathlib.Path.home() / ".hephaestus"))) / "state.db"))
con = sqlite3.connect(DB)
rows = list(con.execute(
    "select rowid,session_id,name,args_json,coalesce(error,''),coalesce(output,''),status,"
    "coalesce(duration_ms,0) from tool_calls where rowid > ? order by rowid", (since,)))
con.close()

by_tool = {}
durs = []
steps_total = 0
steps_ok = 0
batch_errors = 0
for rowid, sid, name, args_json, err, output, status, dur in rows:
    t = by_tool.setdefault(name, {"n": 0, "errors": 0, "ms": 0.0})
    t["n"] += 1
    t["ms"] += dur
    bad = bool(err) or status != "completed" or "ОШИБКА" in (output or "")[:20] or "❌" in (output or "")[:5]
    if bad:
        t["errors"] += 1
    durs.append(dur)
    if name == "computer_batch":
        try:
            a = json.loads(args_json)
            st = a.get("steps")
            if isinstance(st, str):
                st = json.loads(st)
            n = len(st) if isinstance(st, list) else 0
        except Exception:
            n = 0
        steps_total += n
        if bad:
            batch_errors += 1
        else:
            steps_ok += n

def p95(xs):
    if not xs:
        return 0.0
    xs = sorted(xs)
    k = min(len(xs) - 1, int(round(0.95 * (len(xs) - 1))))
    return xs[k]

summary = {
    "calls": len(rows),
    "ok": sum(1 for r in rows if not (r[4] or r[6] != "completed")),
    "errors": sum(1 for r in rows if r[4] or r[6] != "completed"),
    "total_ms": round(sum(durs)),
    "median_ms": round(statistics.median(durs)) if durs else 0,
    "p95_ms": round(p95(durs)),
    "by_tool": {k: {"n": v["n"], "errors": v["errors"], "total_ms": round(v["ms"])}
                for k, v in by_tool.items()},
    "batch_steps_planned": steps_total,
    "batch_steps_completed": steps_ok,
    "batch_errors": batch_errors,
    "sessions": sorted(set(r[1] for r in rows)),
}
if as_json:
    print(json.dumps(summary, ensure_ascii=False))
else:
    print(f"calls={summary['calls']} ok={summary['ok']} errors={summary['errors']} "
          f"total={summary['total_ms']/1000:.1f}s median={summary['median_ms']}ms p95={summary['p95_ms']}ms")
    for k, v in summary["by_tool"].items():
        print(f"  {k}: n={v['n']} errors={v['errors']} total={v['total_ms']/1000:.1f}s")
    print(f"  batch steps: planned={steps_total} completed={steps_ok} batch_errors={batch_errors}")
    print(f"  sessions={summary['sessions']}")
