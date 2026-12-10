"""What happens after a whole-file Read of a big file (the M10.5 replay), from transcripts.

Usage: python -I tools/usage_audit/big_reads.py PROJECT_DIR SINCE [MIN_CHARS]
  PROJECT_DIR  a folder name under ~/.claude/projects
  SINCE        YYYY-MM-DD; only `sdk-cli` (ccx) sessions that started on or after it
  MIN_CHARS    size of a "big" read, default 20000

For every Read with no offset or limit whose result is at least MIN_CHARS (each call counted once by tool_use_id):
  - was the file read before in the same session (a repeat)?
  - was it edited later in the session, and within 7 calls?
  - was it read again later in ranges, or searched with Grep/sed/grep on its path?
  - how many assistant calls came after it (each one re-reads the result from cache at 0.1 of the input price)?
Cost of carrying = result chars / 4 tokens x calls left in the session x 0.1 (weighted tokens, a proxy).
"""
import glob, json, os, sys

ROOT = os.path.expanduser("~/.claude/projects")
proj, since = sys.argv[1], sys.argv[2]
min_chars = int(sys.argv[3]) if len(sys.argv) > 3 else 20000

reads = []  # (chars, repeat, edited_later, edited_soon, ranged_later, searched_later, calls_after)
for f in glob.glob(os.path.join(ROOT, proj, "*.jsonl")):
    events = []  # (kind, name, path/None, chars, call index)
    uses, seen_use, seen_msg, ep, first = {}, set(), set(), None, None
    ncalls = 0
    for line in open(f, encoding="utf-8", errors="replace"):
        try:
            o = json.loads(line)
        except Exception:
            continue
        ep = ep or o.get("entrypoint")
        first = first or o.get("timestamp")
        m = o.get("message") or {}
        c = m.get("content")
        if o.get("type") == "assistant" and m.get("id") not in seen_msg:
            seen_msg.add(m.get("id"))
            ncalls += 1
        if not isinstance(c, list):
            continue
        for b in c:
            if b.get("type") == "tool_use" and b["id"] not in seen_use:
                seen_use.add(b["id"])
                uses[b["id"]] = (b["name"], b.get("input", {}), ncalls)
                inp = b.get("input", {})
                path = inp.get("file_path") or inp.get("path")
                text = json.dumps(inp)
                events.append(("use", b["name"], path, text, ncalls, b["id"]))
            elif b.get("type") == "tool_result":
                cc = b.get("content")
                if isinstance(cc, list):
                    cc = "".join(x.get("text", "") for x in cc if isinstance(x, dict))
                events.append(("res", b.get("tool_use_id"), None, len(cc or ""), ncalls, None))
    if ep != "sdk-cli" or (first or "") < since:
        continue
    sizes = {}
    for e in events:
        if e[0] == "res":
            sizes.setdefault(e[1], e[3])
    prior = set()
    uses_list = [e for e in events if e[0] == "use"]
    for i, e in enumerate(uses_list):
        _, name, path, text, at, uid = e
        if name == "Read" and path:
            inp = json.loads(text)
            whole = "offset" not in inp and "limit" not in inp
            n = sizes.get(uid, 0)
            if whole and n >= min_chars:
                later = uses_list[i + 1:]
                base = os.path.basename(path.replace("\\", "/"))
                edited = any(x[1] in ("Edit", "Write", "MultiEdit") and x[2] == path for x in later)
                soon = any(x[1] in ("Edit", "Write", "MultiEdit") and x[2] == path and x[4] - at <= 7 for x in later)
                ranged = any(x[1] == "Read" and x[2] == path for x in later)
                searched = any(x[1] in ("Grep", "Bash") and base in x[3] for x in later)
                reads.append((n, path in prior, edited, soon, ranged, searched, ncalls - at))
            prior.add(path)

if not reads:
    sys.exit("no big whole-file reads")
tot = sum(r[0] for r in reads)
print(f"{len(reads)} big whole-file reads, {tot/1e6:.2f}M chars, mean {tot//len(reads)} chars")
for label, idx in (("repeat of a file already read in the session", 1), ("file edited later in the session", 2), ("edited within 7 calls", 3),
                   ("same file read again later", 4), ("file named in a later Grep/Bash", 5)):
    k = [r for r in reads if r[idx]]
    print(f"  {label}: {len(k)} reads ({100*len(k)/len(reads):.0f}%), {sum(r[0] for r in k)/tot*100:.0f}% of chars")
carry = sum(r[0] / 4 * r[6] * 0.1 for r in reads)
print(f"carried to the end of their sessions: about {carry/1e6:.1f}M weighted tokens (before any compaction)")
never = [r for r in reads if not r[2] and not r[4] and not r[5]]
print(f"never touched again (not edited, re-read or named): {len(never)} reads, {sum(r[0] for r in never)/tot*100:.0f}% of chars, "
      f"{sum(r[0]/4*r[6]*0.1 for r in never)/1e6:.1f}M weighted")
