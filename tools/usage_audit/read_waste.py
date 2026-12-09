"""Where Read characters go: big full-file reads, re-reads after an edit, ranged re-reads.

python -I tools/usage_audit/read_waste.py <project dir name> [...]
Main chain only (sidechains skipped). Groups as in overview.py: ccx = sdk-cli from 2026-12-06, cc = earlier.
"""
import json, os, sys, glob, collections

ROOT = os.path.expanduser("~/.claude/projects")
SPLIT = "2026-12-06"
SINCE = "2026-11-22"
BIG = 20000  # chars: a "big" full-file read


def rlen(c):
    if isinstance(c, str):
        return len(c)
    if isinstance(c, list):
        return sum(len(b.get("text", "")) if b.get("type") == "text" else 1500 for b in c if isinstance(b, dict))
    return 0


def new_group():
    return collections.Counter()


for proj in sys.argv[1:]:
    G = {"cc": new_group(), "ccx": new_group()}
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
        s["sessions"] += 1
        uses = {}
        seen_ids = set()
        last_read = {}  # file -> (chars, ranged)
        edited = {}  # file -> chars changed since last read
        reads_per_file = collections.Counter()
        for o in lines:
            if o.get("isSidechain"):
                continue
            m = o.get("message") or {}
            mid = m.get("id")
            if o.get("type") == "assistant":
                for b in m.get("content") or []:
                    if isinstance(b, dict) and b.get("type") == "tool_use":
                        uses[b.get("id")] = (b.get("name"), b.get("input") or {})
            if o.get("type") == "user" and isinstance(m.get("content"), list):
                for b in m["content"]:
                    if not (isinstance(b, dict) and b.get("type") == "tool_result"):
                        continue
                    tid = b.get("tool_use_id")
                    if tid in seen_ids:
                        continue
                    seen_ids.add(tid)
                    name, inp = uses.get(tid, ("?", {}))
                    if b.get("is_error"):
                        continue
                    f = inp.get("file_path")
                    n = rlen(b.get("content"))
                    if name == "Read":
                        ranged = inp.get("offset") is not None or inp.get("limit") is not None
                        s["reads"] += 1
                        s["read_chars"] += n
                        reads_per_file[f] += 1
                        if not ranged:
                            s["full_reads"] += 1
                            s["full_chars"] += n
                            if n >= BIG:
                                s["big_full_reads"] += 1
                                s["big_full_chars"] += n
                        if f in edited:
                            # re-read after an edit
                            s["reread_after_edit"] += 1
                            s["reread_after_edit_chars"] += n
                            s["edit_delta_chars"] += edited[f]
                            if not ranged:
                                s["reread_after_edit_full"] += 1
                                s["reread_after_edit_full_chars"] += n
                                if n >= BIG:
                                    s["reread_after_edit_big"] += 1
                                    s["reread_after_edit_big_chars"] += n
                            del edited[f]
                        elif f in last_read:
                            s["reread_no_edit"] += 1
                            s["reread_no_edit_chars"] += n
                            if not ranged and not last_read[f][1]:
                                s["reread_no_edit_fullfull"] += 1
                                s["reread_no_edit_fullfull_chars"] += n
                        last_read[f] = (n, ranged)
                    elif name in ("Edit", "Write", "MultiEdit"):
                        delta = len(str(inp.get("new_string", ""))) + len(str(inp.get("content", "")))
                        for e in inp.get("edits") or []:
                            delta += len(str(e.get("new_string", "")))
                        edited[f] = edited.get(f, 0) + delta
                        if name == "Edit" and f in last_read:
                            s["edits_after_read"] += 1
                            s["edit_after_read_file_chars"] += last_read[f][0]
                            s["edit_after_read_new_chars"] += len(str(inp.get("new_string", "")))
        for f, c in reads_per_file.items():
            if c >= 3:
                s["files_read_3plus"] += 1
                s["reads_in_3plus"] += c
    for g, s in G.items():
        if not s["sessions"]:
            continue
        rc = max(s["read_chars"], 1)
        print(f"=== {proj[-30:]} {g}: sessions {s['sessions']} reads {s['reads']} read chars {s['read_chars']/1e3:.0f}K")
        print(f"  full-file reads {s['full_reads']} = {s['full_chars']/rc:.0%} of chars; big (>={BIG//1000}K) full reads {s['big_full_reads']} = {s['big_full_chars']/rc:.0%}")
        print(f"  re-read after an edit: {s['reread_after_edit']} reads = {s['reread_after_edit_chars']/rc:.0%} of chars "
              f"(whole-file {s['reread_after_edit_full']} = {s['reread_after_edit_full_chars']/rc:.0%}; big whole-file {s['reread_after_edit_big']} = {s['reread_after_edit_big_chars']/rc:.0%}); "
              f"chars the edits wrote in between: {s['edit_delta_chars']/1e3:.0f}K")
        print(f"  re-read with no edit between: {s['reread_no_edit']} = {s['reread_no_edit_chars']/rc:.0%} (full-after-full {s['reread_no_edit_fullfull']} = {s['reread_no_edit_fullfull_chars']/rc:.0%})")
        e = max(s["edits_after_read"], 1)
        print(f"  Edit after a Read of the file: {s['edits_after_read']}; mean file read {s['edit_after_read_file_chars']/e:.0f} chars vs mean edit written {s['edit_after_read_new_chars']/e:.0f}")
        print(f"  files read 3+ times in a session: {s['files_read_3plus']} ({s['reads_in_3plus']} reads)")
