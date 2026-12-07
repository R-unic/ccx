"""Cost of each ccx handoff-note turn, and how long the session was idle before it."""
import json, os, glob
from datetime import datetime

ROOT = os.path.expanduser("~/.claude/projects")
for p in glob.glob(os.path.join(ROOT, "*", "*.jsonl")):
    raw = open(p, encoding="utf-8", errors="replace").read()
    if "I am moving this work to a fresh session" not in raw:
        continue
    L = []
    for l in raw.splitlines():
        try:
            L.append(json.loads(l))
        except Exception:
            pass
    last_ts = None
    for i, o in enumerate(L):
        if o.get("type") == "assistant" and o.get("timestamp"):
            last_ts = o["timestamp"]
        if o.get("type") == "user" and "I am moving this work to a fresh session" in json.dumps(o.get("message")):
            idle = (datetime.fromisoformat(o["timestamp"].replace("Z", "+00:00")) - datetime.fromisoformat(last_ts.replace("Z", "+00:00"))).total_seconds() if last_ts else -1
            for o2 in L[i + 1:]:
                if o2.get("type") == "assistant":
                    u = o2["message"].get("usage", {})
                    w = 2 * u.get("cache_creation_input_tokens", 0) + 0.1 * u.get("cache_read_input_tokens", 0) + 5 * u.get("output_tokens", 0)
                    print(f"{os.path.basename(p)[:8]} {o['timestamp'][:16]} idle {idle/60:6.1f} min  cw {u.get('cache_creation_input_tokens')} cr {u.get('cache_read_input_tokens')} out {u.get('output_tokens')}  weight {w/1e3:.0f}K")
                    break
