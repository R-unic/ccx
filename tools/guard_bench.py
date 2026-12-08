"""Time ccx's conflict guard and build lock hooks, process start included (the cost side of the guard measurement).

Usage: python -I tools/guard_bench.py <path to ccx.exe> [runs per case, default 30]

Runs each hook path against a throwaway git repository, with APPDATA pointed at a temp folder so the user's ledger
is never touched. Prints median and p90 wall time per case. The CLI's own cost of starting a hook (its shell) comes
on top and is the same for any hook; it is not measured here.
"""
import json, os, statistics, subprocess, sys, tempfile, time

EXE = sys.argv[1]
N = int(sys.argv[2]) if len(sys.argv) > 2 else 30
NO_WINDOW = 0x08000000


def git(repo, *args):
    subprocess.run(["git", *args], cwd=repo, check=True, capture_output=True, creationflags=NO_WINDOW)


def hook(kind, payload, env):
    t = time.perf_counter()
    p = subprocess.run([EXE, "hook", kind], input=json.dumps(payload).encode(), capture_output=True, env=env, creationflags=NO_WINDOW)
    return time.perf_counter() - t, p.stdout.decode(errors="replace")


def main():
    tmp = tempfile.mkdtemp(prefix="ccx-guard-bench-")
    appdata, repo = os.path.join(tmp, "appdata"), os.path.join(tmp, "repo")
    os.makedirs(appdata)
    os.makedirs(repo)
    git(repo, "init", "-q")
    git(repo, "config", "user.email", "t@example.com")
    git(repo, "config", "user.name", "t")
    for f in ["a.rs", "b.rs"]:
        open(os.path.join(repo, f), "w").write("one\n")
    git(repo, "add", "-A")
    git(repo, "commit", "-q", "-m", "init")
    env = dict(os.environ, APPDATA=appdata)

    def edit(sid, f, event):
        return {"session_id": sid, "cwd": repo, "hook_event_name": event, "tool_name": "Edit", "tool_input": {"file_path": os.path.join(repo, f), "old_string": "a", "new_string": "b"}}

    def bash(sid, cmd, event="PreToolUse", tid="t1"):
        return {"session_id": sid, "tool_use_id": tid, "cwd": repo, "hook_event_name": event, "tool_name": "Bash", "tool_input": {"command": cmd}}

    # A source-sized file for the content kept at each edit (commit-mine): about 30 KB, in the repository.
    big = "".join(f"let line_{n} = {n};\n" for n in range(1500))
    open(os.path.join(repo, "big.rs"), "w").write(big)
    git(repo, "add", "big.rs")
    git(repo, "commit", "-q", "-m", "big")

    def snap(sid, i, event):
        p = edit(sid, "big.rs", event)
        p["tool_use_id"] = f"s{i}"
        p["tool_input"].update(old_string="line_700 ", new_string="line_700b ")
        return p

    def snap_pre(i):
        return hook("guard", snap("S", i, "PreToolUse"), env)

    def snap_post(i):
        hook("guard", snap("S", i, "PreToolUse"), env)
        return hook("guard", snap("S", i, "PostToolUse"), env)

    def commit_mine(i):
        # Two sessions' hunks in one file: the whole rebuild, private index and index update. The other session's edits
        # pile up, interleaved with this one's, so by the last run the report merges that many of them (the bad case).
        path = os.path.join(repo, "big.rs")
        for sid, line in (("M", 100 + i), ("N", 1000 + i)):
            p = edit(sid, "big.rs", "PreToolUse")
            p["tool_use_id"] = f"{sid}{i}"
            p["tool_input"].update(old_string=f"line_{line} =", new_string=f"{sid}_{line} =")
            hook("guard", p, env)
            text = open(path).read().replace(f"line_{line} =", f"{sid}_{line} =")
            open(path, "w").write(text)
            hook("guard", dict(p, hook_event_name="PostToolUse"), env)
        t = time.perf_counter()
        r = subprocess.run([EXE, "commit-mine", "--session", "M", "-m", "x", "--", "big.rs"], cwd=repo, capture_output=True, env=env, creationflags=NO_WINDOW)
        dt = time.perf_counter() - t
        if r.returncode != 0:
            raise SystemExit(f"commit-mine failed: {r.stderr.decode(errors='replace')}")
        return dt, ""

    cases = []
    # Process start alone: an unknown hook name exits at once.
    cases.append(("process start only", lambda i: hook("none", {}, env)))
    cases.append(("edit, record (PostToolUse)", lambda i: hook("guard", edit("A", "a.rs", "PostToolUse"), env)))
    cases.append(("edit, check, nobody else", lambda i: hook("guard", edit("A", "a.rs", "PreToolUse"), env)))
    # B edits b.rs (dirty on disk, in the ledger): every check from a new session C runs git twice and warns.
    open(os.path.join(repo, "b.rs"), "w").write("two\n")
    hook("guard", edit("B", "b.rs", "PostToolUse"), env)
    cases.append(("edit, check, conflict (warns)", lambda i: hook("guard", edit(f"C{i}", "b.rs", "PreToolUse"), env)))
    cases.append(("commit, own files only", lambda i: hook("guard", bash("A", "git commit -m x -- a.rs"), env)))
    cases.append(("commit, another's file (refuses)", lambda i: hook("guard", bash(f"D{i}", "git commit -am x"), env)))
    cases.append(("build lock, take (uncontended)", lambda i: hook("build-lock", bash("A", "cargo test", tid=f"l{i}"), env)))
    cases.append(("build lock, release", lambda i: hook("build-lock", bash("A", "cargo test", "PostToolUse", tid=f"l{i}"), env)))
    # Shell edits (async hooks, so the call never waits): open a window, then close it with one file changed in it.
    def shell_pre(i):
        out = hook("guard-bash", bash("E", "sed -i x a.rs", tid=f"o{i}"), env)
        # Closed untimed: a window left open makes every later change ambiguous.
        hook("guard-bash", bash("E", "sed -i x a.rs", "PostToolUse", tid=f"o{i}"), env)
        return out

    cases.append(("shell call, open window (pre)", shell_pre))

    def shell_post(i):
        hook("guard-bash", bash("F", "sed -i x a.rs", tid=f"p{i}"), env)
        # A new file each time: one already recorded in the window would be skipped as known.
        open(os.path.join(repo, f"new{i}.txt"), "w").write(f"F{i}\n")
        return hook("guard-bash", bash("F", "sed -i x a.rs", "PostToolUse", tid=f"p{i}"), env)

    cases.append(("shell call, close and record (post)", shell_post))
    cases.append(("edit, copy aside (pre), 30 KB", snap_pre))
    cases.append(("edit, record content (post), 30 KB", snap_post))
    cases.append(("commit-mine, one shared file", commit_mine))

    # One warm-up run so the first, antivirus-scanned start is not counted.
    hook("none", {}, env)
    print(f"{N} runs per case, {EXE}")
    print(f"{'case':36} {'median':>8} {'p90':>8}  output")
    for name, run in cases:
        times, out = [], ""
        for i in range(N):
            dt, o = run(i)
            times.append(dt)
            out = o or out
        times.sort()
        kind = "deny" if '"deny"' in out else "context" if "additionalContext" in out else "-"
        print(f"{name:36} {statistics.median(times)*1000:7.0f}ms {times[int(len(times)*0.9)-1]*1000:7.0f}ms  {kind}")


main()
