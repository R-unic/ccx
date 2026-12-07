"""Per-session detail: cache-write classification and first prompts, for one project, ccx vs cc."""
import json, os, sys, glob, collections, statistics, re

ROOT = os.path.expanduser("~/.claude/projects")
PROJ = sys.argv[1]
SINCE = sys.argv[2]
SPLIT = "2026-12-06"


def text_of(o):
    c = (o.get("message") or {}).get("content")
    if isinstance(c, str):
        return c
    if isinstance(c, list):
        if any(isinstance(b, dict) and b.get("type") == "tool_result" for b in c):
            return None
        return " ".join(b.get("text", "") for b in c if isinstance(b, dict) and b.get("type") == "text")
    return None


rows = []
for path in glob.glob(os.path.join(ROOT, PROJ, "*.jsonl")):
    ep = None
    first_ts = None
    prompts = []
    calls = []  # (ts, in, cw, cr, out)
    seen = {}
    last_ts = None
    for line in open(path, encoding="utf-8", errors="replace"):
        try:
            o = json.loads(line)
        except Exception:
            continue
        if ep is None and o.get("entrypoint"):
            ep = o["entrypoint"]
        ts = o.get("timestamp")
        if ts and first_ts is None:
            first_ts = ts
        if o.get("isSidechain"):
            continue
        if o.get("type") == "user" and not o.get("isMeta") and not o.get("isCompactSummary"):
            t = text_of(o)
            if t and not t.startswith("<local-command") and not t.startswith("<command-") and not t.startswith("[Request interrupted"):
                prompts.append((ts, t.strip()[:90].replace("\n", " ")))
        if o.get("type") == "assistant":
            m = o.get("message") or {}
            u = m.get("usage")
            if u and m.get("id"):
                seen[m["id"]] = (ts, u.get("input_tokens", 0), u.get("cache_creation_input_tokens", 0), u.get("cache_read_input_tokens", 0), u.get("output_tokens", 0))
    if not first_ts or first_ts < SINCE:
        continue
    calls = sorted(seen.values(), key=lambda c: c[0] or "")
    grp = "ccx" if ep == "sdk-cli" and first_ts >= SPLIT else ("cc" if ep in ("claude-desktop", "cli") and first_ts < SPLIT else "other")
    rows.append((grp, os.path.basename(path), first_ts, prompts, calls))

for grp in ("cc", "ccx"):
    R = [r for r in rows if r[0] == grp]
    first_w = miss_w = inc_w = 0
    misses = []
    nprompts = []
    out_w = read_w = 0
    gaps = collections.Counter()
    for _, name, fts, prompts, calls in R:
        nprompts.append(len(prompts))
        prev_ctx = None
        prev_ts = None
        for i, (ts, inp, cw, cr, out) in enumerate(calls):
            ctx = inp + cw + cr
            out_w += 5 * out
            read_w += 0.1 * cr
            if i == 0:
                first_w += 2 * cw
            elif prev_ctx and cr < 0.5 * prev_ctx and cw > 5000:
                miss_w += 2 * cw
                gap = "?"
                if prev_ts and ts:
                    from datetime import datetime
                    d = (datetime.fromisoformat(ts.replace("Z", "+00:00")) - datetime.fromisoformat(prev_ts.replace("Z", "+00:00"))).total_seconds()
                    gap = "<5m" if d < 300 else ("<1h" if d < 3600 else ">1h")
                gaps[gap] += 1
                misses.append((cw, gap, name[:8], ts))
            else:
                inc_w += 2 * cw
            prev_ctx = ctx
            prev_ts = ts
    tot = first_w + miss_w + inc_w + out_w + read_w
    P = sum(nprompts)
    print(f"=== {grp}: {len(R)} sessions, {P} prompts; prompts/session median {statistics.median(nprompts) if nprompts else 0}, sessions with 0 prompts {sum(1 for n in nprompts if n == 0)}, 1 prompt {sum(1 for n in nprompts if n == 1)}")
    print(f"  weight {tot/1e6:.1f}M, per prompt {tot/max(P,1)/1e3:.0f}K")
    for k, v in (("first-call write", first_w), ("cache-miss rewrite", miss_w), ("incremental write", inc_w), ("cache read", read_w), ("output", out_w)):
        print(f"   {k:20} {v/1e6:7.2f}M {v/max(tot,1):5.0%}  per prompt {v/max(P,1)/1e3:6.1f}K")
    print("  misses by gap since previous call:", dict(gaps))
    misses.sort(reverse=True)
    for m in misses[:12]:
        print("   ", m)
    if grp == "ccx":
        print("  first prompts (sample):")
        c = collections.Counter()
        for _, name, fts, prompts, calls in R:
            p = prompts[0][1] if prompts else "<none>"
            c[p[:50]] += 1
        for p, n in c.most_common(25):
            print(f"   {n:3} {p}")
