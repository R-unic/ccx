"""S-V4 step 1: pick candidate real prompts (read-only questions, self-contained) from this project's transcripts."""
import json, glob, os, re, random, sys
d = os.path.expanduser(r"~/.claude/projects/C--Users-Riley-Peel-dev-rust-ccx")
seen, out = set(), []
for f in glob.glob(os.path.join(d, "*.jsonl")):
    first = True
    for l in open(f, encoding="utf-8", errors="ignore"):
        try: o = json.loads(l)
        except Exception: continue
        if o.get("type") != "user" or o.get("isMeta") or o.get("isSidechain"): continue
        c = o["message"]["content"]
        if isinstance(c, list): c = " ".join(b.get("text", "") for b in c if isinstance(b, dict) and b.get("type") == "text")
        if not isinstance(c, str): continue
        t = c.strip()
        if not (30 <= len(t) <= 300) or t.startswith(("<", "[", "/")) or "\n" in t[:0]: continue
        if not re.search(r"\?|^(explain|how|why|what|where|list|find|check|review|summari[sz]e|show)\b", t, re.I): continue
        if re.match(r"(it|that|this|those|them|also|and|but|so|ok|yes|no)\b", t, re.I): continue
        if re.search(r"\b(fix|implement|add|build|commit|push|delete|rename|refactor|write)\b", t, re.I): continue
        if t not in seen: seen.add(t); out.append(t)
random.Random(7).shuffle(out)
json.dump(out[:20], open(sys.argv[1], "w", encoding="utf-8"), indent=1)
print(len(out), "candidates; wrote 20")
for i, t in enumerate(out[:20]): print(i, t[:140].replace("\n", " "))
