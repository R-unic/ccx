"""What the conflict guard and build lock cost in real use, from their own log (%APPDATA%\\ccx\\guard\\log.jsonl).

Usage: python -I tools/usage_audit/guard_report.py [SINCE] [--spawn-ms N]
  SINCE      YYYY-MM-DD; default: the whole log.
  --spawn-ms cost of starting one hook: ccx's own start (tools/guard_bench.py, "process start only", 30 ms) plus the
             CLI's shell; default 80, the measured total for the rtk hook (docs/findings/measurements.md).

The log has one line per hook run: hook (edit_pre, edit_post, commit, lock), outcome (pass, warn, deny, held, waited,
advised, gave_up, released), time spent inside the hook in microseconds (a lock wait included) and characters added to
Claude's context. Cost per run = process start + time inside. Tokens added = characters / 4, read once and then
carried in context: each one is re-read on every later call of that session.

Compare with the waste side: `python -I tools/usage_audit/interference.py SINCE` over the same days, against the
baseline in docs/findings/measurements.md.
"""
import collections, json, os, statistics, sys
from datetime import datetime, timezone

args = [a for a in sys.argv[1:]]
spawn_ms = 80.0
if "--spawn-ms" in args:
    i = args.index("--spawn-ms")
    spawn_ms = float(args[i + 1])
    del args[i:i + 2]
since = datetime.fromisoformat(args[0]).replace(tzinfo=timezone.utc).timestamp() if args else 0
path = os.path.join(os.environ.get("APPDATA", ""), "ccx", "guard", "log.jsonl")
if not os.path.exists(path):
    sys.exit(f"no log at {path}: the guard has not run yet")

runs = collections.defaultdict(list)  # (hook, outcome) -> [us]
chars = collections.Counter()
sessions = set()
first = last = None
for line in open(path, encoding="utf-8", errors="replace"):
    try:
        o = json.loads(line)
    except Exception:
        continue
    if o.get("t", 0) < since:
        continue
    first = o["t"] if first is None else min(first, o["t"])
    last = o["t"] if last is None else max(last, o["t"])
    key = (o.get("h", "?"), o.get("o", "?"))
    runs[key].append(o.get("us", 0))
    chars[key] += o.get("c", 0)
    sessions.add(o.get("s", ""))

if not runs:
    sys.exit("no hook runs in that period")
day = lambda t: datetime.fromtimestamp(t, timezone.utc).strftime("%Y-%m-%d %H:%M")
n = sum(len(v) for v in runs.values())
print(f"{n} hook runs in {len(sessions)} sessions, {day(first)} to {day(last)} UTC; process start counted as {spawn_ms:.0f} ms")
print(f"{'hook':10} {'outcome':9} {'runs':>6} {'inside med':>11} {'inside p90':>11} {'total time':>11} {'chars':>7}")
tot_s = tot_wait = 0.0
for (h, o), us in sorted(runs.items()):
    us_sorted = sorted(us)
    med, p90 = statistics.median(us_sorted) / 1000, us_sorted[max(int(len(us_sorted) * 0.9) - 1, 0)] / 1000
    total = len(us) * spawn_ms / 1000 + sum(us) / 1e6
    if h == "lock" and o in ("waited", "gave_up", "advised"):
        tot_wait += sum(us) / 1e6
    tot_s += total
    print(f"{h:10} {o:9} {len(us):6} {med:9.1f}ms {p90:9.1f}ms {total:10.1f}s {chars[(h, o)]:7}")
fired = {k: len(v) for k, v in runs.items() if k[1] in ("warn", "deny", "waited", "gave_up", "advised")}
c = sum(chars.values())
print(f"\ntime in hooks: {tot_s/60:.1f} min in all, of which lock waits {tot_wait/60:.1f} min (the time a colliding build would have run alongside)")
print(f"times it told Claude something: {sum(fired.values())} ({', '.join(f'{h} {o} {k}' for (h, o), k in sorted(fired.items()))})")
print(f"context added: {c} characters, about {c/4:.0f} tokens before re-reads")
