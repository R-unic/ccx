"""V5.2 replay: after a build or test result that names a source location, how often is the next step a Read of it?

For each main-chain Bash/PowerShell build or test call, the result's locations are found with the same rules as
`crates/ccx-app/src/prefetch.rs` (kept in step by hand). The assistant's next batch of tool calls is then checked:

* a *covered* Read reads a named file with a range that includes the named line and fits in the excerpt the hook
  would add (EXCERPT lines around it, or a whole file of at most WHOLE lines);
* a batch made only of covered Reads is a *saved round trip*: with the excerpt already in the result, that turn
  would not have been needed.

Usage: python -I tools/usage_audit/prefetch.py [project-dir-name ...]   (default: every project)
"""
import json, os, re, sys, glob, collections

ROOT = os.path.expanduser("~/.claude/projects")
BEFORE, AFTER = 6, 10  # the hook's excerpt: lines before and after the named line
WHOLE = 0  # a whole-file Read counts as covered only for files this short (0 = never)
MAX_LOCS = 3

BUILD = re.compile(
    r"(^|[\s;&|(])(cargo\s+(\+\S+\s+)?(-\S+\s+)*(test|t|build|b|check|c|clippy|run|r|nextest)\b"
    r"|dotnet\s+(build|test|run)\b|go\s+(test|build|vet|run)\b|(npm|pnpm|yarn)\s+(run\s+)?(test|build|t)\b"
    r"|npx\s+(tsc|jest|vitest)\b|pytest\b|python[0-9.]*\s+(-\S+\s+)*-m\s+(pytest|unittest)\b|tsc\b|jest\b|vitest\b"
    r"|(\./)?gradlew?\b|mvnw?\b|make\b|msbuild\b)"
)

EXT = r"(?:rs|py|cs|fs|vb|go|ts|tsx|js|jsx|mjs|cjs|java|kt|kts|c|cc|cpp|cxx|h|hpp|swift|rb|php|lua|luau|loom|scala|dart|zig)"
PATH = r"((?:[A-Za-z]:)?[\w./\\@+-]*?[\w@+-]+\." + EXT + r")"
PATTERNS = [
    # rustc / clang / tsc: "--> src/a.rs:12:5", "src/a.ts:12:5 - error", "a.c:12:5: error"
    re.compile(r"-->\s*" + PATH + r":(\d+)(?::\d+)?"),
    # Rust panics: "panicked at src/a.rs:12:5:" and the old "panicked at 'msg', src/a.rs:12:5"
    re.compile(r"panicked at (?:'.*?', )?" + PATH + r":(\d+):\d+"),
    # Python tracebacks
    re.compile(r'File "' + PATH + r'", line (\d+)'),
    # MSBuild / tsc: "File.cs(12,5): error"
    re.compile(PATH + r"\((\d+),\d+\):\s*(?:error|warning)"),
    # .NET stack frames: "in C:\x\File.cs:line 12"
    re.compile(r"\bin " + PATH + r":line (\d+)"),
    # pytest, go test, gcc, eslint, generic: "path.ext:12: ..." or "path.ext:12:5"
    re.compile(r"(?<![\w/\\.])" + PATH + r":(\d+)(?::\d+)?(?=[:\s)]|$)"),
]
NOISE = re.compile(r"(^|[/\\])(target|node_modules|\.cargo|\.rustup|rustc|site-packages|dist-packages|lib[/\\]python|/usr/|\.nuget|obj|bin)([/\\]|$)", re.I)


def text_of(c):
    if isinstance(c, str):
        return c
    if isinstance(c, list):
        return "\n".join(b.get("text", "") for b in c if isinstance(b, dict) and b.get("type") == "text")
    return ""


def locations(out):
    seen, locs = set(), []
    for line in out.splitlines():
        for p in PATTERNS:
            for m in p.finditer(line):
                path, n = m.group(1), int(m.group(2))
                if NOISE.search(path.replace("\\", "/")) or n == 0:
                    continue
                k = (os.path.basename(path).lower(), n)
                if k not in seen:
                    seen.add(k)
                    locs.append(k)
            if locs and len(locs) >= MAX_LOCS:
                return locs
    return locs


def covered(inp, locs):
    f = os.path.basename(str(inp.get("file_path") or "")).lower()
    off, lim = inp.get("offset"), inp.get("limit")
    for name, n in locs:
        if name != f:
            continue
        if off is None and lim is None:
            if WHOLE:
                return True
            continue
        a = int(off or 1)
        b = a + int(lim or 2000) - 1
        if a <= n <= b and a >= n - BEFORE - 2 and b <= n + AFTER + 2:
            return True
    return False


def touches(inp, locs):
    f = os.path.basename(str(inp.get("file_path") or "")).lower()
    return any(name == f for name, _ in locs)


def main():
    projs = sys.argv[1:] or [os.path.basename(p) for p in glob.glob(os.path.join(ROOT, "*"))]
    S = collections.Counter()
    widths = collections.Counter()
    for proj in projs:
        for path in glob.glob(os.path.join(ROOT, proj, "*.jsonl")):
            rows = []
            for line in open(path, encoding="utf-8", errors="replace"):
                try:
                    rows.append(json.loads(line))
                except Exception:
                    pass
            uses, pending = {}, []  # pending: locations of build results waiting for the next batch
            for o in rows:
                if o.get("isSidechain"):
                    continue
                m = o.get("message") or {}
                c = m.get("content")
                if o.get("type") == "user" and isinstance(c, list):
                    for b in c:
                        if not (isinstance(b, dict) and b.get("type") == "tool_result"):
                            continue
                        name, inp = uses.get(b.get("tool_use_id"), ("?", {}))
                        if name not in ("Bash", "PowerShell") or not BUILD.search(str(inp.get("command", ""))):
                            continue
                        S["builds"] += 1
                        out = text_of(b.get("content"))
                        locs = locations(out)
                        if locs:
                            S["with_locs"] += 1
                            S["locs"] += len(locs)
                            pending.append(locs)
                elif o.get("type") == "user" and (isinstance(c, str) or not o.get("isMeta")):
                    pending = []  # a human prompt ends the chain
                if o.get("type") != "assistant":
                    continue
                calls = [b for b in (c or []) if isinstance(b, dict) and b.get("type") == "tool_use"]
                for b in calls:
                    uses[b.get("id")] = (b.get("name"), b.get("input") or {})
                if not calls or not pending:
                    continue
                locs = [l for p in pending for l in p]
                pending = []
                reads = [b for b in calls if b.get("name") == "Read"]
                S["next_batches"] += 1
                if any(touches(b.get("input") or {}, locs) for b in reads):
                    S["batch_reads_named"] += 1
                    for b in reads:
                        i = b.get("input") or {}
                        if touches(i, locs):
                            widths["whole" if i.get("limit") is None and i.get("offset") is None else ("<=20" if int(i.get("limit") or 2000) <= 20 else ("<=40" if int(i.get("limit") or 2000) <= 40 else ">40"))] += 1
                cov = [b for b in reads if covered(b.get("input") or {}, locs)]
                S["covered_reads"] += len(cov)
                if cov and len(cov) == len(calls):
                    S["saved_turns"] += 1
    b = max(S["builds"], 1)
    print(f"build/test results: {S['builds']}, naming a location: {S['with_locs']} ({S['with_locs']/b:.0%}), locations {S['locs']}")
    print(f"next batch after one: {S['next_batches']}; reads a named file: {S['batch_reads_named']} ({S['batch_reads_named']/max(S['next_batches'],1):.0%})")
    print(f"  read widths of named files: {dict(widths)}")
    print(f"covered reads (excerpt -{BEFORE}/+{AFTER} lines): {S['covered_reads']}; batches of only covered reads (turns saved): {S['saved_turns']} ({S['saved_turns']/max(S['with_locs'],1):.1%} of results naming a location)")


if __name__ == "__main__":
    main()
