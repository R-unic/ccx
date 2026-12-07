"""Read/Grep/Bash result size distribution, repeated reads, and big results, ccx vs cc, per project."""
import json, os, sys, glob, collections, statistics

ROOT = os.path.expanduser("~/.claude/projects")
SPLIT = "2026-12-06"
SINCE = "2026-11-22"


def rlen(c):
    if isinstance(c, str):
        return len(c)
    if isinstance(c, list):
        return sum(len(b.get("text", "")) if b.get("type") == "text" else 1500 for b in c if isinstance(b, dict))
    return 0


def pct(xs, p):
    xs = sorted(xs)
    return xs[min(len(xs) - 1, int(len(xs) * p))] if xs else 0


for proj in sys.argv[1:]:
    G = {g: {"sizes": collections.defaultdict(list), "reread": 0, "reread_chars": 0, "reads": 0, "full_reads": 0, "full_chars": 0, "prompts": 0, "big": collections.Counter(), "dedup_hits": 0, "bash_reads": 0, "bash_read_dup": 0, "bash_read_dup_chars": 0, "examples": []} for g in ("cc", "ccx")}
    for path in glob.glob(os.path.join(ROOT, proj, "*.jsonl")):
        lines = []
        for line in open(path, encoding="utf-8", errors="replace"):
            try:
                lines.append(json.loads(line))
            except Exception:
                pass
        ep = next((o.get("entrypoint") for o in lines if o.get("entrypoint")), None)
        fts = next((o.get("timestamp") for o in lines if o.get("timestamp")), "")
        if fts < SINCE:
            continue
        g = "ccx" if ep == "sdk-cli" and fts >= SPLIT else ("cc" if ep in ("claude-desktop", "cli") and fts < SPLIT else None)
        if not g:
            continue
        s = G[g]
        uses = {}
        read_seen = {}  # (path, offset, limit) -> chars
        edited_since = set()
        for o in lines:
            if o.get("isSidechain"):
                continue
            m = o.get("message") or {}
            if o.get("type") == "user" and isinstance(m.get("content"), str) and not o.get("isMeta"):
                s["prompts"] += 1
            if o.get("type") == "user" and isinstance(m.get("content"), list):
                c = m["content"]
                if not any(isinstance(b, dict) and b.get("type") == "tool_result" for b in c):
                    if any(isinstance(b, dict) and b.get("type") == "text" for b in c) and not o.get("isMeta"):
                        s["prompts"] += 1
                for b in c:
                    if not (isinstance(b, dict) and b.get("type") == "tool_result"):
                        continue
                    name, inp = uses.get(b.get("tool_use_id"), ("?", {}))
                    n = rlen(b.get("content"))
                    s["sizes"][name].append(n)
                    if n > 10000:
                        s["big"][name] += n
                    if name == "Read" and not b.get("is_error"):
                        key = (inp.get("file_path"), inp.get("offset"), inp.get("limit"))
                        s["reads"] += 1
                        if inp.get("offset") is None and inp.get("limit") is None:
                            s["full_reads"] += 1
                            s["full_chars"] += n
                        if key in read_seen and key[0] not in edited_since:
                            s["reread"] += 1
                            s["reread_chars"] += n
                            if len(s["examples"]) < 5:
                                s["examples"].append((os.path.basename(path)[:8], str(key)[-90:], n))
                        read_seen[key] = n
                        edited_since.discard(key[0])
                        txt = b.get("content") if isinstance(b.get("content"), str) else ""
                        if "unchanged since" in txt.lower() or "file unchanged" in txt.lower():
                            s["dedup_hits"] += 1
            if o.get("type") == "assistant":
                for b in m.get("content") or []:
                    if isinstance(b, dict) and b.get("type") == "tool_use":
                        inp = b.get("input") or {}
                        uses[b.get("id")] = (b.get("name"), inp)
                        if b.get("name") in ("Edit", "Write", "MultiEdit"):
                            edited_since.add(inp.get("file_path"))
    for g, s in G.items():
        P = max(s["prompts"], 1)
        print(f"=== {proj[-25:]} {g}: prompts {s['prompts']}")
        for name in ("Read", "Grep", "Bash", "Glob", "PowerShell"):
            xs = s["sizes"].get(name, [])
            if not xs:
                continue
            print(f"  {name:10} n={len(xs):5} p50 {pct(xs,.5):6} p90 {pct(xs,.9):6} p99 {pct(xs,.99):6} max {max(xs):7}  >10K share {s['big'][name]/max(sum(xs),1):4.0%}  total/prompt {sum(xs)/P/1e3:5.1f}K")
        print(f"  reads {s['reads']} full-file {s['full_reads']} ({s['full_chars']/max(sum(s['sizes'].get('Read',[1])),1):.0%} of read chars); exact re-reads w/o edit {s['reread']} ({s['reread_chars']/1e3:.0f}K chars, {s['reread_chars']/max(sum(s['sizes'].get('Read',[1])),1):.0%}); dedup stubs {s['dedup_hits']}")
        for e in s["examples"]:
            print("    ", e)
