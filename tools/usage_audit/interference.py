"""What dealing with other sessions' work costs: the waste side of the conflict guard (docs/roadmap/multi-session.md).

Usage: python -I tools/usage_audit/interference.py [SINCE] [UNTIL]   (dates as YYYY-MM-DD; default: all history)
       PROJ=<project dir name> limits it to one project. EXAMPLES=N prints N sample sentences per category.

A call (one assistant message id) is *flagged* when its text, thinking, or a tool call's description or command talks
about another session's work (patterns below, first match wins). Per prompt, an *episode* runs from the first flagged
call to the last one. Two bounds:
  * flagged calls only: a lower bound (the calls that were about the interference);
  * the whole episode span: an upper bound (it can include real work done in between).
Cost is weighted tokens (input 1, cache write 5m 1.25 / 1h 2, cache read 0.1, output 5; see overview.py) and wall time
from the first flagged call to the call after the last one. Tool results that show a collision (edit refused because
the file changed, a locked build) are counted separately.
"""
import json, os, sys, glob, re, collections, statistics
from datetime import datetime

ROOT = os.path.expanduser("~/.claude/projects")
SINCE = sys.argv[1] if len(sys.argv) > 1 else ""
UNTIL = sys.argv[2] if len(sys.argv) > 2 else "9999"
EXAMPLES = int(os.environ.get("EXAMPLES", "0"))

# A sentence counts only if it names another live or earlier-but-concurrent session (not a sub-agent, not "a previous
# session" in the handoff sense) or someone else's edits. Its category comes from words in the same sentence, checked in
# this order (the four categories of the 2026-12-06 baseline in docs/roadmap/multi-session.md).
BASE = re.compile(r"\b(another|other|parallel|concurrent|second|different) (claude (code )?)?sessions?\b|"
                  r"\b(another|other|parallel|concurrent|second|different) claude (code )?instances?\b|"
                  r"\bsomeone else'?s? (edit|change|work)|\b(sessions?) (running|working) (in|on) (the same|this) (checkout|folder|repo)", re.I)
CATS = [
    ("commit/staging", re.compile(r"commit|stag(e|ed|ing)\b|git add|\bindex\b", re.I)),
    ("broken build by mid-edit", re.compile(r"compil|build (is )?(broken|fail)|tests? (fail|broke)|broke|mid-edit|half[- ]finished|doesn'?t (build|compile)", re.I)),
    ("lock/port contention", re.compile(r"\block|\bport\b|in use|holds|running (cargo|the tests|a build)|link(er|ing)? (fail|error)", re.I)),
    ("same files", re.compile(r"edit|chang|modif|uncommitted|touch|wip|work", re.I)),
]
SENT = re.compile(r"(?<=[.!?\n])\s+")
# Splits "lock/port contention" for step 8: a sentence about a port or a running server, not about a build lock.
PORTS = re.compile(r"\bports?\b|\bservers?\b|EADDRINUSE|address (is )?(already )?in use|localhost|listening", re.I)
SIGNALS = {
    "edit refused (file changed)": re.compile(r"File has been modified since read|modified since (it was )?read", re.I),
    "cargo waiting on lock": re.compile(r"Blocking waiting for file lock", re.I),
    "file in use (os error 32/5)": re.compile(r"being used by another process|os error 32|Access is denied\. \(os error 5\)", re.I),
    "port in use": re.compile(r"EADDRINUSE|address already in use|Only one usage of each socket address|os error 10048", re.I),
}


def weight(u):
    cc = u.get("cache_creation") or {}
    c1h = cc.get("ephemeral_1h_input_tokens", 0) or 0
    c5m = cc.get("ephemeral_5m_input_tokens", 0) or 0
    if c1h + c5m == 0:
        c5m = u.get("cache_creation_input_tokens", 0) or 0
    return (u.get("input_tokens", 0) or 0) + 1.25 * c5m + 2 * c1h + 0.1 * (u.get("cache_read_input_tokens", 0) or 0) + 5 * (u.get("output_tokens", 0) or 0)


def is_prompt(o):
    if o.get("type") != "user" or o.get("isMeta") or o.get("isCompactSummary") or o.get("isSidechain"):
        return False
    c = (o.get("message") or {}).get("content")
    if isinstance(c, str):
        t = c
    elif isinstance(c, list):
        if any(isinstance(b, dict) and b.get("type") == "tool_result" for b in c):
            return False
        t = " ".join(b.get("text", "") for b in c if isinstance(b, dict) and b.get("type") == "text")
    else:
        return False
    t = t.strip()
    return bool(t) and not t.startswith(("<local-command", "<command-", "[Request interrupted"))


def ts(s):
    try:
        return datetime.fromisoformat(s.replace("Z", "+00:00")).timestamp()
    except Exception:
        return None


def result_text(c):
    if isinstance(c, str):
        return c
    if isinstance(c, list):
        return " ".join(b.get("text", "") for b in c if isinstance(b, dict) and b.get("type") == "text")
    return ""


def scan(path, out):
    calls = collections.OrderedDict()  # message id -> dict(prompt, ts, text, usage)
    prompt = 0
    for line in open(path, encoding="utf-8", errors="replace"):
        try:
            o = json.loads(line)
        except Exception:
            continue
        t = o.get("type")
        if t == "user":
            if is_prompt(o):
                prompt += 1
            c = (o.get("message") or {}).get("content")
            if isinstance(c, list):
                for b in c:
                    if isinstance(b, dict) and b.get("type") == "tool_result":
                        rt = result_text(b.get("content"))
                        for name, rx in SIGNALS.items():
                            if rx.search(rt):
                                out["signals"][name] += 1
        elif t == "assistant" and not o.get("isSidechain"):
            m = o.get("message") or {}
            mid = m.get("id") or o.get("uuid")
            c = calls.setdefault(mid, {"prompt": prompt, "ts": ts(o.get("timestamp", "")), "text": [], "usage": None})
            if m.get("usage"):
                c["usage"] = m["usage"]
            for b in m.get("content") or []:
                if not isinstance(b, dict):
                    continue
                if b.get("type") == "text":
                    c["text"].append(b.get("text", ""))
                elif b.get("type") == "thinking":
                    c["text"].append(b.get("thinking", ""))
                elif b.get("type") == "tool_use":
                    i = b.get("input") or {}
                    c["text"].append(str(i.get("description", "")))
                    if b.get("name") == "SendMessage":
                        c["text"].append(str(i.get("message", ""))[:500])
    items = list(calls.values())
    out["calls"] += len(items)
    out["weight"] += sum(weight(c["usage"]) for c in items if c["usage"])
    flagged = []
    for i, c in enumerate(items):
        hit = None
        for sent in SENT.split(" \n".join(c["text"])):
            if not BASE.search(sent):
                continue
            hit = next((name for name, rx in CATS if rx.search(sent)), "other mention")
            if hit == "lock/port contention" and PORTS.search(sent):
                out["ports"] += 1
                if len(out["examples"]["port/server"]) < EXAMPLES:
                    out["examples"]["port/server"].append(sent[:300].replace("\n", " "))
            if len(out["examples"][hit]) < EXAMPLES:
                out["examples"][hit].append(sent[:300].replace("\n", " "))
            break
        if hit:
            flagged.append(i)
            out["by_cat"][hit] += 1
    by_prompt = collections.defaultdict(list)
    for i in flagged:
        by_prompt[(path, items[i]["prompt"])].append(i)
    for idx in by_prompt.values():
        a, b = idx[0], idx[-1]
        span = items[a:b + 1]
        w_flag = sum(weight(items[i]["usage"]) for i in idx if items[i]["usage"])
        w_span = sum(weight(c["usage"]) for c in span if c["usage"])
        end = items[b + 1]["ts"] if b + 1 < len(items) and items[b + 1]["prompt"] == items[b]["prompt"] else items[b]["ts"]
        secs = (end - items[a]["ts"]) if end and items[a]["ts"] else 0
        out["episodes"].append({"flag_calls": len(idx), "span_calls": len(span), "w_flag": w_flag, "w_span": w_span, "secs": max(secs, 0)})
    out["transcripts_hit"] += bool(by_prompt)


def first_ts(path):
    with open(path, encoding="utf-8", errors="replace") as f:
        for line in f:
            m = re.search(r'"timestamp":"([^"]*)"', line)
            if m:
                return m.group(1)
    return None


def main():
    out = {"calls": 0, "weight": 0.0, "by_cat": collections.Counter(), "signals": collections.Counter(), "episodes": [],
           "transcripts": 0, "transcripts_hit": 0, "ports": 0, "examples": collections.defaultdict(list)}
    for proj in os.listdir(ROOT):
        pdir = os.path.join(ROOT, proj)
        if not os.path.isdir(pdir) or (os.environ.get("PROJ") and proj != os.environ["PROJ"]):
            continue
        if "Temp" in proj or "TEMP" in proj:
            continue
        for path in glob.glob(os.path.join(pdir, "*.jsonl")):
            t = first_ts(path)
            if not t or t < SINCE or t >= UNTIL:
                continue
            out["transcripts"] += 1
            scan(path, out)
    ep = out["episodes"]
    print(f"{out['transcripts']} transcripts, {out['calls']} main calls, {out['weight']/1e6:.1f}M weighted tokens; since {SINCE or 'start'}")
    print(f"flagged calls by category: " + ", ".join(f"{n} {out['by_cat'][n]}" for n in [c for c, _ in CATS] + ["other mention"]))
    print(f"of lock/port contention, about a port or server: {out['ports']}")
    print(f"collision signals in tool results: "+ ", ".join(f"{k} {v}" for k, v in out["signals"].items()))
    if not ep:
        print("no episodes")
        return
    n = len(ep)
    tf, ts_ = sum(e["w_flag"] for e in ep), sum(e["w_span"] for e in ep)
    print(f"episodes: {n} in {out['transcripts_hit']} transcripts")
    print(f"  calls per episode     flagged median {statistics.median(e['flag_calls'] for e in ep):.0f} mean {statistics.mean(e['flag_calls'] for e in ep):.1f}"
          f" | span median {statistics.median(e['span_calls'] for e in ep):.0f} mean {statistics.mean(e['span_calls'] for e in ep):.1f}")
    print(f"  weighted per episode  flagged median {statistics.median(e['w_flag'] for e in ep)/1e3:.0f}K mean {tf/n/1e3:.0f}K"
          f" | span median {statistics.median(e['w_span'] for e in ep)/1e3:.0f}K mean {ts_/n/1e3:.0f}K")
    secs = [e["secs"] for e in ep]
    print(f"  wall per episode      median {statistics.median(secs):.0f} s mean {statistics.mean(secs):.0f} s total {sum(secs)/3600:.1f} h")
    print(f"  total weighted        flagged {tf/1e6:.2f}M ({tf/max(out['weight'],1):.1%} of all) | span {ts_/1e6:.2f}M ({ts_/max(out['weight'],1):.1%})")
    for name, ex in out["examples"].items():
        print(f"\n[{name}]")
        for e in ex:
            print("  ..." + e + "...")


main()
