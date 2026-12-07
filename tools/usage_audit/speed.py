"""Claude's speed in ccx against the official desktop app, from the transcripts both write.

Usage: python -I tools/usage_audit/speed.py [SINCE=2026-11-29] [MIN_PROMPTS=2]

Groups a transcript by its `entrypoint`: `claude-desktop` is the official app, `sdk-cli` is ccx (and any other
`claude -p` run; sessions with fewer than MIN_PROMPTS typed prompts are dropped to leave out one-shot scripts).
Only main-thread API responses on days where both groups have data are compared, per model.

- out tok/s: output tokens / (last record of the response - the user or tool-result record before it). Includes time
  to first token, so it is end-to-end generation speed. Responses of 200+ output tokens only.
- first block: typed prompt -> first record of the reply (the CLI writes a record when a content block finishes).
- Read/Grep/Edit: tool_use record -> its tool_result record (includes PreToolUse hooks such as read-dedup).
Observational: the work differs between the groups.
"""
import collections
import glob
import json
import os
import statistics
import sys
from datetime import datetime

ROOT = os.path.expanduser("~/.claude/projects")
SINCE = sys.argv[1] if len(sys.argv) > 1 else "2026-11-29"
MIN_PROMPTS = int(sys.argv[2]) if len(sys.argv) > 2 else 2
GROUPS = {"claude-desktop": "desktop", "sdk-cli": "ccx"}
TOOLS = ("Read", "Grep", "Edit", "Bash")


def ts(o):
    t = o.get("timestamp")
    return datetime.fromisoformat(t.replace("Z", "+00:00")).timestamp() if t else None


def is_prompt(o):
    if o.get("type") != "user" or o.get("isMeta") or o.get("isSidechain"):
        return False
    c = (o.get("message") or {}).get("content")
    if isinstance(c, str):
        return bool(c.strip()) and not c.startswith("<")
    return isinstance(c, list) and any(isinstance(b, dict) and b.get("type") == "text" for b in c) and not any(isinstance(b, dict) and b.get("type") == "tool_result" for b in c)


# (group, day, model) -> metric -> [values]
data = collections.defaultdict(lambda: collections.defaultdict(list))
for path in glob.glob(os.path.join(ROOT, "*", "*.jsonl")):
    if os.path.getmtime(path) < datetime.fromisoformat(SINCE).timestamp():
        continue
    recs = []
    for line in open(path, encoding="utf-8", errors="replace"):
        try:
            recs.append(json.loads(line))
        except Exception:
            pass
    ep = next((o.get("entrypoint") for o in recs if o.get("entrypoint")), None)
    g = GROUPS.get(ep)
    if not g or sum(is_prompt(o) for o in recs) < MIN_PROMPTS:
        continue
    seen = set()  # transcripts repeat records (uuid) after resume
    start = None  # timestamp of the record that started the current API call
    prompt_at = None
    resp = {}  # message id -> [first ts, last ts, output tokens, model, start]
    tool_at = {}  # tool_use id -> (name, ts)
    for o in recs:
        if o.get("uuid") in seen or o.get("isSidechain"):
            continue
        seen.add(o.get("uuid"))
        t = ts(o)
        if t is None:
            continue
        if o.get("type") == "user":
            start = t
            if is_prompt(o):
                prompt_at = t
            c = (o.get("message") or {}).get("content")
            for b in c if isinstance(c, list) else []:
                if isinstance(b, dict) and b.get("type") == "tool_result" and b.get("tool_use_id") in tool_at:
                    name, t0 = tool_at.pop(b["tool_use_id"])
                    day = o["timestamp"][:10]
                    if day >= SINCE:
                        data[(g, day, "*")][name].append(t - t0)
        elif o.get("type") == "assistant" and start is not None:
            m = o.get("message") or {}
            mid, model = m.get("id"), m.get("model")
            if not mid or model == "<synthetic>":
                continue
            if mid not in resp:
                resp[mid] = [t, t, 0, model, start, prompt_at]
                prompt_at = None  # only the first response after a typed prompt measures "first block"
            r = resp[mid]
            r[1] = t
            r[2] = (m.get("usage") or {}).get("output_tokens") or r[2]
            for b in m.get("content") or []:
                if isinstance(b, dict) and b.get("type") == "tool_use":
                    tool_at[b.get("id")] = (b.get("name"), t)
    for first, last, out, model, s, p in resp.values():
        day = datetime.utcfromtimestamp(first).strftime("%Y-%m-%d")
        if day < SINCE:
            continue
        key = data[(g, day, model)]
        if out >= 200 and last > s:
            key["tok/s"].append(out / (last - s))
        if p is not None and first >= p:
            key["first block s"].append(first - p)

days = {d for (g, d, _) in data if g == "desktop"} & {d for (g, d, _) in data if g == "ccx"}
print(f"since {SINCE}, days with both groups: {len(days)} ({min(days, default='-')} .. {max(days, default='-')})\n")


def pooled(g, model, metric):
    return [v for (gg, d, m), ms in data.items() if gg == g and d in days and m == model for v in ms.get(metric, [])]


def row(label, a, b, fmt):
    med = lambda v: fmt(statistics.median(v)) if v else "-"
    print(f"{label:34} {med(a):>9} n={len(a):<6} {med(b):>9} n={len(b):<6}")


print(f"{'median':34} {'desktop':>9} {'':8} {'ccx':>9}")
models = sorted({m for (_, d, m) in data if d in days and m != "*"})
for model in models:
    a, b = pooled("desktop", model, "tok/s"), pooled("ccx", model, "tok/s")
    if len(a) >= 20 and len(b) >= 20:
        row(f"out tok/s  {model}", a, b, lambda x: f"{x:.0f}")
for model in models:
    a, b = pooled("desktop", model, "first block s"), pooled("ccx", model, "first block s")
    if len(a) >= 10 and len(b) >= 10:
        row(f"first block  {model}", a, b, lambda x: f"{x:.2f} s")
for tool in TOOLS:
    row(f"{tool} call", pooled("desktop", "*", tool), pooled("ccx", "*", tool), lambda x: f"{x:.3f} s")
