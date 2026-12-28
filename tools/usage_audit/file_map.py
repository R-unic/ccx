"""S13 replay: from a session's first prompt, can the files it goes on to edit be named out of earlier sessions?

For each session that edited something, only sessions that ended before it began are used. Predicted files are checked
against the files the session edited that an earlier session had already touched (a new file cannot be predicted).

Predictors: `similar` (files of the sessions with the most similar prompts), `words` (each file is scored by the prompts
of the sessions that edited it), and two that ignore the prompt, to show what it adds: `often` (the most edited files)
and `recent` (the files edited last).

Also counted: calls before the first edit, and how many of them looked for something rather than read a known file,
which is all a list of files could take away.

Usage: python -I tools/usage_audit/file_map.py [--min-sessions 30] [project-dir-name ...]
"""
import collections, glob, json, math, os, re, sys

ROOT = os.path.expanduser("~/.claude/projects")
EDITS = ("Edit", "MultiEdit", "Write", "NotebookEdit")
SEARCH_CMD = re.compile(r"(^|[;&|]\s*|\brtk\s+(proxy\s+)?)(grep|rg|ls|find|git\s+(log|grep|ls-files)|Get-ChildItem|Select-String)\b")
STOP = set("the and for with that this from you your are was not but have has when then than into its can will should "
           "would there their them they also just make use using used what which how why all any one two more most "
           "some such only over under out our his her who get set new add fix".split())
TOP = (3, 5, 8)
NEIGHBOURS = 8


def words(text):
    out = []
    for w in re.findall(r"[A-Za-z][A-Za-z0-9_]+", text):
        parts = [w] + re.split(r"_|(?<=[a-z])(?=[A-Z])", w)
        out.extend(p.lower() for p in set(parts) if len(p) > 2 and p.lower() not in STOP)
    return out


def relative(path, cwd):
    """`path` inside the project `cwd` is in, or None. A worktree of the project counts as the project."""
    p, c = path.replace("\\", "/"), cwd.replace("\\", "/").rstrip("/")
    strip = lambda s: re.sub(r"/\.claude/worktrees/[^/]+", "", s)
    p, c = strip(p), strip(c)
    if re.match(r"^([A-Za-z]:|/)", p):
        if not p.lower().startswith(c.lower() + "/"):
            return None
        p = p[len(c) + 1:]
    p = p.lower()
    return None if p.startswith((".claude/", "target/")) else p


def prompt_of(row):
    c = (row.get("message") or {}).get("content")
    if isinstance(c, list):
        c = "\n".join(b.get("text", "") for b in c if isinstance(b, dict) and b.get("type") == "text")
    if not isinstance(c, str) or row.get("isMeta") or row.get("isCompactSummary"):
        return ""
    c = re.sub(r"<system-reminder>.*?</system-reminder>", " ", c, flags=re.S).strip()
    return "" if c.startswith(("<command-", "<local-command", "[Request interrupted")) else c


def load(path):
    prompt, cwd, start, end = "", "", "", ""
    edited, read, calls, searches, first_edit = [], set(), 0, 0, False
    for line in open(path, encoding="utf-8-sig", errors="replace"):
        try:
            o = json.loads(line)
        except Exception:
            continue
        ts = o.get("timestamp")
        if ts:
            start, end = start or ts, ts
        if o.get("isSidechain"):
            continue
        cwd = cwd or o.get("cwd") or ""
        if o.get("type") == "user" and not prompt:
            prompt = prompt_of(o)
        if o.get("type") != "assistant":
            continue
        for b in (o.get("message") or {}).get("content") or []:
            if not isinstance(b, dict) or b.get("type") != "tool_use":
                continue
            name, inp = b.get("name"), b.get("input") or {}
            target = inp.get("file_path") or inp.get("notebook_path")
            rel = relative(str(target), cwd) if target and cwd else None
            if not first_edit:
                calls += 1
                if name in ("Grep", "Glob") or (name in ("Bash", "PowerShell") and SEARCH_CMD.search(str(inp.get("command", "")))):
                    searches += 1
            if name in EDITS:
                first_edit = True
                if rel and rel not in edited:
                    edited.append(rel)
            elif name == "Read" and rel:
                read.add(rel)
    if not (prompt and cwd and edited):
        return None
    return dict(prompt=prompt, words=collections.Counter(words(prompt)), start=start, end=end, edited=edited,
                read=read, calls=calls, searches=searches)


def rank(scores, n):
    return [f for f, _ in sorted(scores.items(), key=lambda kv: (-kv[1], kv[0]))[:n]]


def predictions(s, earlier):
    """Each predictor's files, best first."""
    df = collections.Counter(w for e in earlier for w in e["words"])
    idf = lambda w: math.log(1 + len(earlier) / (1 + df[w]))
    vec = lambda c: {w: (1 + math.log(n)) * idf(w) for w, n in c.items()}
    norm = lambda v: math.sqrt(sum(x * x for x in v.values())) or 1.0
    q = vec(s["words"])
    sims = []
    for e in earlier:
        v = vec(e["words"])
        dot = sum(x * v.get(w, 0.0) for w, x in q.items())
        sims.append((dot / (norm(q) * norm(v)), e))
    similar = collections.Counter()
    for sim, e in sorted(sims, key=lambda x: -x[0])[:NEIGHBOURS]:
        for f in e["edited"]:
            similar[f] += sim
    docs = collections.defaultdict(collections.Counter)
    often = collections.Counter()
    for e in earlier:
        for f in e["edited"]:
            often[f] += 1
            docs[f].update(e["words"])
    for f in docs:
        docs[f].update(words(f) * 3)
    mean = sum(sum(d.values()) for d in docs.values()) / max(len(docs), 1)
    in_docs = collections.Counter(w for d in docs.values() for w in d)
    bm25 = {}
    for f, d in docs.items():
        length = 1.2 * (0.25 + 0.75 * sum(d.values()) / mean)
        bm25[f] = sum(math.log(1 + (len(docs) - in_docs[w] + 0.5) / (in_docs[w] + 0.5)) * d[w] * 2.2 / (d[w] + length)
                      for w in s["words"] if w in d)
    recent = []
    for e in sorted(earlier, key=lambda e: e["end"], reverse=True):
        recent.extend(f for f in e["edited"] if f not in recent)
        if len(recent) >= max(TOP):
            break
    top = max(TOP)
    return {"similar": rank(similar, top), "words": rank(bm25, top), "often": rank(often, top), "recent": recent[:top]}


def names_one(prompt, files):
    p = prompt.lower().replace("\\", "/")
    return any(os.path.basename(f) in p for f in files)


def main():
    args, least = sys.argv[1:], 30
    if args[:1] == ["--min-sessions"]:
        least, args = int(args[1]), args[2:]
    projects = collections.defaultdict(list)
    for d in glob.glob(os.path.join(ROOT, "*")):
        name = os.path.basename(d).split("--claude-worktrees-")[0]
        if not re.search(r"Temp|ccx-probe|ccx-bench|ccx-spike", name) and (not args or name in args):
            projects[name].extend(glob.glob(os.path.join(d, "*.jsonl")))
    total = collections.defaultdict(collections.Counter)
    before = collections.Counter()
    for name, files in sorted(projects.items()):
        sessions = sorted(filter(None, (load(f) for f in files)), key=lambda s: s["start"])
        if len(sessions) < least:
            continue
        here = collections.defaultdict(collections.Counter)
        for s in sessions:
            earlier = [e for e in sessions if e["end"] <= s["start"]]
            known = {f for e in earlier for f in set(e["edited"]) | e["read"]}
            wanted = [f for f in s["edited"] if f in known]
            if len(earlier) < 10 or not wanted:
                continue
            useful = set(wanted) | s["read"]
            groups = ["all"] + ([] if names_one(s["prompt"], s["edited"]) else ["names none"])
            before["sessions"] += 1
            before["calls"] += s["calls"]
            before["searches"] += s["searches"]
            for method, got in predictions(s, earlier).items():
                for g in groups:
                    for n in TOP:
                        c = here[(g, method, n)]
                        right = [f for f in got[:n] if f in wanted]
                        c["sessions"] += 1
                        c["hit"] += bool(right)
                        c["right"] += len(right)
                        c["wanted"] += len(wanted)
                        c["given"] += len(got[:n])
                        c["used"] += sum(f in useful for f in got[:n])
        for k, c in here.items():
            total[k] += c
        report(name, here)
    report("all projects", total)
    n = max(before["sessions"], 1)
    print(f"\nbefore the first edit, a session: {before['calls'] / n:.1f} calls, {before['searches'] / n:.1f} of them searches")


def report(name, table):
    if not table:
        return
    print(f"\n{name}")
    print(f"  {'group':11} {'predictor':8} {'top':>3} {'sessions':>8} {'one edited':>10} {'of edited':>9} {'edited':>7} {'edited or read':>14}")
    for (g, method, n), c in sorted(table.items()):
        s, given = max(c["sessions"], 1), max(c["given"], 1)
        print(f"  {g:11} {method:8} {n:3} {c['sessions']:8} {c['hit'] / s:10.0%} {c['right'] / max(c['wanted'], 1):9.0%} {c['right'] / given:7.0%} {c['used'] / given:14.0%}")


if __name__ == "__main__":
    main()
