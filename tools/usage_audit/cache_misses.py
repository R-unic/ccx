"""For each quick cache miss in ccx sessions, show what happened between the previous call and the miss."""
import json, os, sys, glob
from datetime import datetime

ROOT = os.path.expanduser("~/.claude/projects")


def t(ts):
    return datetime.fromisoformat(ts.replace("Z", "+00:00"))


for proj in sys.argv[1:]:
    for path in glob.glob(os.path.join(ROOT, proj, "*.jsonl")):
        lines = []
        for line in open(path, encoding="utf-8", errors="replace"):
            try:
                lines.append(json.loads(line))
            except Exception:
                pass
        ep = next((o.get("entrypoint") for o in lines if o.get("entrypoint")), None)
        fts = next((o.get("timestamp") for o in lines if o.get("timestamp")), "")
        if ep != "sdk-cli" or fts < "2026-12-06":
            continue
        prev = None  # (idx, ctx, ts, model, version, id)
        seen = set()
        for i, o in enumerate(lines):
            if o.get("type") != "assistant" or o.get("isSidechain"):
                continue
            m = o.get("message") or {}
            u = m.get("usage")
            if not u or m.get("id") in seen:
                continue
            seen.add(m.get("id"))
            ctx = u.get("input_tokens", 0) + u.get("cache_creation_input_tokens", 0) + u.get("cache_read_input_tokens", 0)
            cur = (i, ctx, o.get("timestamp"), m.get("model"), o.get("version"), m.get("id"))
            if prev and u.get("cache_read_input_tokens", 0) < 0.5 * prev[1] and u.get("cache_creation_input_tokens", 0) > 5000:
                gap = (t(cur[2]) - t(prev[2])).total_seconds()
                print(f"--- {os.path.basename(path)[:8]} gap {gap:.0f}s prev ctx {prev[1]} now cr {u.get('cache_read_input_tokens')} cw {u.get('cache_creation_input_tokens')}  model {prev[3]}->{cur[3]} ver {prev[4]}->{cur[4]}")
                for o2 in lines[prev[0] + 1:i]:
                    ty = o2.get("type")
                    desc = ty
                    if ty == "user":
                        c = (o2.get("message") or {}).get("content")
                        if isinstance(c, list):
                            desc += " " + ",".join(b.get("type", "?") for b in c if isinstance(b, dict))
                            txt = " ".join(str(b.get("text", ""))[:100] for b in c if isinstance(b, dict) and b.get("type") == "text")
                            if txt:
                                desc += " | " + txt.replace("\n", " ")
                        else:
                            desc += " | " + str(c)[:100].replace("\n", " ")
                    elif ty == "system":
                        desc += f" {o2.get('subtype')} {str(o2.get('content'))[:80]}"
                    elif ty == "attachment":
                        desc += " " + str((o2.get("attachment") or {}).get("type"))
                    elif ty in ("session-owner", "api-request-route"):
                        desc += " " + json.dumps({k: v for k, v in o2.items() if k in ("via", "credential", "provider")})
                    print(f"     {o2.get('timestamp', '')[11:19]} {desc}")
            prev = cur
