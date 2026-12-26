"""After a failed test run, what does the agent do, and what does it cost until the next edit or commit? (no tokens)

For each foreground test command of at least MIN_SECONDS whose output names a failed test, in ccx-launched (sdk-cli)
main transcripts, the later responses of the same turn are followed up to the first of:

* an edit: Edit, Write or a shell command that writes files (`sed -i`, `cat >`, a script that writes, `git apply`);
* a commit (`git commit`, `ccx commit-mine`) with no edit before it: the failure was put down to something else;
* the end of the turn.

Test commands on the way are counted as re-runs. Weighted tokens: input 1, 1-hour cache write 2, 5-minute write 1.25,
cache read 0.1, output 5.

Usage: python -I tools/usage_audit/failed_runs.py [SINCE] [project-dir-name ...]   (default: 2026-12-08, every project)
"""
import collections, datetime, glob, json, os, re, statistics, sys

ROOT = os.path.expanduser("~/.claude/projects")
MIN_SECONDS = 20

TEST = re.compile(
    r"\b(cargo\s+(\+\S+\s+)?(test|t|nextest\s+run)\b|dotnet\s+test\b|go\s+test\b|(npm|pnpm|yarn)\s+(run\s+)?test\b"
    r"|npx\s+(jest|vitest)\b|pytest\b|-m\s+(pytest|unittest)\b|gradlew?(\.bat)?\s[^|;&]*[tT]est|mvnw?\s[^|;&]*\btest\b"
    r"|ccx(\.exe)?['\"]?\s+check\b)"
)
FAILED = re.compile(r"test result: FAILED|\bFAIL(\s\+\sLEAK)?\s+\[|\b[1-9]\d* (tests? )?failed\b|FAILED \(|ccx check: FAILED")
COMMIT = re.compile(r"\bgit\b[^\n;|&]*\scommit\b|\bcommit-mine\b")
WRITES = re.compile(
    r"\bsed\s+(-\w+\s+)*-i|(^|[\s;&|])(cat|tee)\s*>|\btee\s+(-a\s+)?[\w./~\"'-]|write_text|writeFile|\.write\(|open\([^)\n]*['\"][wa]b?['\"]"
    r"|\bgit\s+apply\b|\bpatch\s+-|Set-Content|Out-File|Add-Content|WriteAllText"
)
EDITS = {"Edit", "Write", "MultiEdit", "NotebookEdit"}
SHELLS = {"Bash", "PowerShell"}


def seconds(stamp):
    return datetime.datetime.fromisoformat(stamp.replace("Z", "+00:00")).timestamp()


def weighted(u):
    split = u.get("cache_creation") or {}
    hour, five = split.get("ephemeral_1h_input_tokens") or 0, split.get("ephemeral_5m_input_tokens") or 0
    if not hour + five:
        five = u.get("cache_creation_input_tokens") or 0
    return (u.get("input_tokens") or 0) + 2 * hour + 1.25 * five + 0.1 * (u.get("cache_read_input_tokens") or 0) + 5 * (u.get("output_tokens") or 0)


def text(content):
    if isinstance(content, str):
        return content
    return "\n".join(b.get("text", "") for b in content or [] if isinstance(b, dict) and b.get("type") == "text")


def responses(path):
    """Main-chain responses in order: start, end, usage, calls, results by call id, and whether a person's prompt came before."""
    out, by_id, owner, last, prompted, entry = [], {}, {}, None, True, None
    for line in open(path, encoding="utf-8", errors="replace"):
        try:
            o = json.loads(line)
        except ValueError:
            continue
        if o.get("isSidechain") or o.get("type") not in ("assistant", "user") or not o.get("timestamp"):
            continue
        entry = entry or o.get("entrypoint")
        now, m = seconds(o["timestamp"]), o.get("message") or {}
        blocks = m.get("content") if isinstance(m.get("content"), list) else []
        if o["type"] == "assistant":
            key = m.get("id") or o.get("uuid")
            r = by_id.get(key)
            if r is None:
                r = by_id[key] = {"start": last or now, "calls": [], "results": {}, "prompted": prompted}
                prompted = False
                out.append(r)
            r["end"], r["usage"] = now, m.get("usage") or {}
            for b in blocks:
                if b.get("type") == "tool_use":
                    r["calls"].append((b.get("id"), b.get("name"), str((b.get("input") or {}).get("command", "")), bool((b.get("input") or {}).get("run_in_background"))))
                    owner[b.get("id")] = r
        else:
            results = [b for b in blocks if isinstance(b, dict) and b.get("type") == "tool_result"]
            for b in results:
                if b.get("tool_use_id") in owner:
                    owner[b["tool_use_id"]]["results"][b["tool_use_id"]] = (text(b.get("content")), now)
            if not results and not o.get("isMeta") and not o.get("isCompactSummary"):
                prompted = True
        last = now
    return entry, out


def kind(r):
    """What a response did, as far as this count cares."""
    shell = [c for _, name, c, _ in r["calls"] if name in SHELLS]
    if any(name in EDITS for _, name, _, _ in r["calls"]) or any(WRITES.search(c) for c in shell):
        return "edit"
    return "commit" if any(COMMIT.search(c) for c in shell) else "test" if any(TEST.search(c) for c in shell) else "other"


def failed_run(r):
    for cid, name, command, background in r["calls"]:
        output, done = r["results"].get(cid, ("", 0))
        if name in SHELLS and not background and TEST.search(command) and done - r["end"] >= MIN_SECONDS and FAILED.search(output):
            return True
    return False


def main():
    since = sys.argv[1] if len(sys.argv) > 1 else "2026-12-08"
    cut, projects, rows = seconds(since + "T00:00:00Z"), sys.argv[2:], collections.defaultdict(list)
    for path in glob.glob(os.path.join(ROOT, "*", "*.jsonl")):
        folder = os.path.basename(os.path.dirname(path))
        if os.path.getmtime(path) < cut or (projects and folder not in projects) or re.search(r"temp|probe|bench", folder, re.I):
            continue
        entry, steps = responses(path)
        at = 0
        while entry == "sdk-cli" and at < len(steps):
            if steps[at]["start"] < cut or not failed_run(steps[at]):
                at += 1
                continue
            end, reruns, spent, tokens, n, next_at = "the turn ends", 0, 0.0, 0.0, 0, at + 1
            while next_at < len(steps) and not steps[next_at]["prompted"]:
                r = steps[next_at]
                done = max([t for _, t in r["results"].values()] or [r["end"]])
                n, spent, tokens, what = n + 1, spent + min(3600, done - r["start"]), tokens + weighted(r["usage"]), kind(r)
                reruns += any(TEST.search(c) for _, _, c, _ in r["calls"])
                next_at += 1
                if what in ("edit", "commit"):
                    end = "an edit" if what == "edit" else "a commit, nothing edited"
                    break
            rows[end].append((n, reruns, spent, tokens))
            at = next_at
    total = sum(map(len, rows.values()))
    print(f"{total} failed test runs of {MIN_SECONDS} s or more since {since}. Until ...")
    for end, v in sorted(rows.items(), key=lambda x: -len(x[1])):
        mean = lambda k: statistics.mean(row[k] for row in v)
        print(f"  {end:25} {len(v):4} ({len(v) / total:4.0%})  each: {mean(0):.1f} responses, {mean(1):.1f} test runs, {mean(2):4.0f} s (median {statistics.median(row[2] for row in v):.0f}), {mean(3) / 1e3:.0f}K weighted tokens;  together {sum(row[2] for row in v) / 3600:.1f} h, {sum(row[3] for row in v) / 1e6:.1f}M")


if __name__ == "__main__":
    main()
