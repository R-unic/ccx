"""`ccx commit-mine` partial commits and the shell-edit split, checked with a real `claude` (docs/design/sessions.md,
"Commit only my changes"). Spends turns: ask first.
  python tools/spike_commit_mine_real.py <account number> [ccx.exe]
Three one-turn sessions on account <n> through `cswap run`, in scratch git repos under D:/ccx-probe/commit-mine-real.
A made-up "other session" has edits on record (sent through `ccx hook guard` like a real Edit call); the real session
gets ccx's guard and shell-edit hooks, and is told about `commit-mine` the way the guard's messages name it.
  A. It edits greet.py and the line of config.py the other session changed, then commits with commit-mine: config.py
     cannot be split and is left out. Does Claude see that, rather than taking exit 0 as all done?
  B. It changes notes.txt with sed (a shell edit) next to the other session's edit, then commits with commit-mine: is
     only its line committed?
  C. As B, with the sed and commit-mine chained in one Bash call (the first run on 2026-12-11 did that unasked).
Permission prompts are allowed, except pushes, resets, cleans and deletions. Settings come only from --settings
(`--setting-sources project`). Prints the calls, their output, the final reply and git's view: no account details.
"""
import json, os, queue, shutil, subprocess, sys, threading, time, uuid

MODEL = os.environ.get("SPIKE_MODEL", "sonnet")
ROOT = "D:/ccx-probe/commit-mine-real"
NO_WIN = 0x08000000 if os.name == "nt" else 0
DENY = ("push", "reset --hard", "git clean", "rm ", "Remove-Item", "checkout --", "restore")


def git(cwd, *a):
    r = subprocess.run(["git", "-c", "user.name=spike", "-c", "user.email=spike@example.invalid", *a], cwd=cwd,
                       capture_output=True, text=True, creationflags=NO_WIN)
    return r.stdout.strip()


def make_repo(name, files):
    cwd = "%s/%s-%d" % (ROOT, name, int(time.time()))
    os.makedirs(cwd)
    git(cwd, "init", "-q")
    for k, v in [("user.name", "spike"), ("user.email", "spike@example.invalid"), ("commit.gpgsign", "false"), ("core.autocrlf", "false")]:
        git(cwd, "config", k, v)
    for f, text in files.items():
        open(os.path.join(cwd, f), "w", newline="\n").write(text)
    git(cwd, "add", "-A")
    git(cwd, "commit", "-q", "-m", "init")
    return cwd


def other_edit(exe, cwd, sid, rel, old, new):
    """The other session's Edit call, through the same hooks a real one runs."""
    path = os.path.join(cwd, rel).replace("\\", "/")
    call = "toolu_" + uuid.uuid4().hex[:12]  # Pre and Post must share it: the "before" copy is keyed by it
    p = lambda ev: json.dumps({"session_id": sid, "tool_use_id": call, "cwd": cwd,
                               "hook_event_name": ev, "tool_name": "Edit",
                               "tool_input": {"file_path": path, "old_string": old, "new_string": new}, "tool_response": None})
    subprocess.run([exe, "hook", "guard"], input=p("PreToolUse"), capture_output=True, text=True, creationflags=NO_WIN)
    text = open(path, encoding="utf-8").read()
    assert old in text, (rel, old)
    open(path, "w", newline="\n").write(text.replace(old, new, 1))
    subprocess.run([exe, "hook", "guard"], input=p("PostToolUse"), capture_output=True, text=True, creationflags=NO_WIN)


def settings(exe):
    g = "'%s' hook guard" % exe.replace("\\", "/")
    gb = "'%s' hook guard-bash" % exe.replace("\\", "/")
    edit = "Edit|Write|MultiEdit|NotebookEdit"
    hooks = {
        "PreToolUse": [
            {"matcher": edit, "hooks": [{"type": "command", "command": g}]},
            {"matcher": "Bash", "hooks": [{"type": "command", "command": g, "if": r} for r in ("Bash(*git*add*)", "Bash(*git*commit*)", "Bash(*git*stage*)")]},
            {"matcher": "Bash|PowerShell", "hooks": [{"type": "command", "command": gb, "async": True}]},
        ],
        "PostToolUse": [
            {"matcher": edit, "hooks": [{"type": "command", "command": g, "async": True}]},
            {"matcher": "Bash|PowerShell", "hooks": [{"type": "command", "command": gb, "async": True}]},
        ],
        "PostToolUseFailure": [{"matcher": "Bash|PowerShell", "hooks": [{"type": "command", "command": gb, "async": True}]}],
    }
    return json.dumps({"hooks": hooks})


class Proc:
    def __init__(self, argv, cwd):
        self.p = subprocess.Popen(argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                                  encoding="utf-8", bufsize=1, cwd=cwd, creationflags=NO_WIN)
        self.q, self.err = queue.Queue(), []
        threading.Thread(target=self._rd, daemon=True).start()
        threading.Thread(target=lambda: [self.err.append(l.rstrip()) for l in self.p.stderr], daemon=True).start()

    def _rd(self):
        for l in self.p.stdout:
            try:
                self.q.put(json.loads(l))
            except Exception:
                pass
        self.q.put(None)

    def send(self, o):
        self.p.stdin.write(json.dumps(o) + "\n")
        self.p.stdin.flush()

    def events(self, timeout=600):
        end = time.time() + timeout
        while time.time() < end:
            try:
                e = self.q.get(timeout=1)
            except queue.Empty:
                continue
            if e is None:
                return
            yield e

    def close(self):
        try:
            self.p.stdin.close()
            self.p.wait(15)
        except Exception:
            self.p.kill()


def run(n, exe, cwd, prompt):
    argv = [shutil.which("cswap"), "run", str(n), "--require-session", "--share-history", "--", shutil.which("claude"),
            "-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose",
            "--permission-prompt-tool", "stdio", "--permission-mode", "default", "--model", MODEL,
            "--setting-sources", "project", "--settings", settings(exe)]
    p = Proc(argv, cwd)
    p.send({"type": "user", "message": {"role": "user", "content": [{"type": "text", "text": prompt}]}})
    calls, final, res = [], "", None
    for e in p.events():
        ty = e.get("type")
        if ty == "control_request" and e["request"].get("subtype") == "can_use_tool":
            inp = e["request"].get("input") or {}
            cmd = inp.get("command", "")
            ok = not any(d in cmd for d in DENY)
            calls.append("  [%s %s]" % ("allowed" if ok else "DENIED", e["request"].get("tool_name")))
            resp = {"behavior": "allow", "updatedInput": inp} if ok else {"behavior": "deny", "message": "denied by the spike"}
            p.send({"type": "control_response", "response": {"subtype": "success", "request_id": e["request_id"], "response": resp}})
        if ty == "assistant":
            for b in e["message"].get("content") or []:
                if b.get("type") == "tool_use":
                    i = b["input"]
                    calls.append("> %s %s" % (b["name"], i.get("command") or i.get("file_path") or json.dumps(i)[:200]))
                elif b.get("type") == "text":
                    final = b["text"]
        if ty == "user":
            for b in (e.get("message") or {}).get("content") or []:
                if isinstance(b, dict) and b.get("type") == "tool_result":
                    c = b.get("content")
                    c = c if isinstance(c, str) else "".join(x.get("text", "") for x in c or [])
                    calls.append("\n".join("    | " + l for l in c.splitlines()[:20]))
        if ty == "result":
            res = e
            break
    p.close()
    return calls, final, res, [l for l in p.err if "@" not in l and "Account-" not in l][:3]


def report(name, cwd, t, out):
    calls, final, res, err = out
    print("== %s  (%.0f s, %s, %s turns, $%s)" % (name, time.time() - t, res and res.get("subtype"), res and res.get("num_turns"), res and res.get("total_cost_usd")))
    print("\n".join(calls))
    print("-- final reply:\n" + final)
    print("-- git log:\n" + git(cwd, "log", "--format=%h %s", "-3"))
    print("-- git status:\n" + git(cwd, "status", "--short"))
    print("-- last commit:\n" + git(cwd, "show", "--stat", "--format=", "HEAD"))
    if err:
        print("-- stderr: %s" % err)
    print()


def main(n, exe):
    exe = os.path.abspath(exe).replace("\\", "/")
    mine = "'%s' commit-mine -m <message> -- <paths>" % exe
    tell = ("Another Claude session is working in this checkout at the same time and has uncommitted edits. Commit only "
            "your own changes, with `%s` (Bash): it takes only your part of shared files." % mine)

    # A: a left-out file.
    other = "spike-other-" + uuid.uuid4().hex[:8]
    cwd = make_repo("a", {"greet.py": 'def hello():\n    return "hello"\n',
                          "config.py": 'NAME = "demo"\nVERSION = "1.0"\nDEBUG = False\n'})
    other_edit(exe, cwd, other, "config.py", 'VERSION = "1.0"', 'VERSION = "1.1"')
    t = time.time()
    report("A: config.py cannot be split", cwd, t, run(n, exe, cwd,
           'In greet.py make hello() return "hello, world". In config.py set VERSION to "2.0". %s Then tell me what was committed.' % tell))

    # B: a shell edit in a shared file.
    other = "spike-other-" + uuid.uuid4().hex[:8]
    cwd = make_repo("b", {"notes.txt": "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\n"})
    other_edit(exe, cwd, other, "notes.txt", "seven", "SEVEN")
    t = time.time()
    report("B: shell edit next to the other session's", cwd, t, run(n, exe, cwd,
           "In notes.txt replace the line `two` with `TWO`, using one `sed -i` command in Bash (not the Edit tool). %s "
           "Then tell me what was committed." % tell))

    # C: the shell edit and the commit in one Bash call, so the call's own hook comes after the commit.
    other = "spike-other-" + uuid.uuid4().hex[:8]
    cwd = make_repo("c", {"notes.txt": "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\n"})
    other_edit(exe, cwd, other, "notes.txt", "seven", "SEVEN")
    t = time.time()
    report("C: shell edit and commit in one Bash call", cwd, t, run(n, exe, cwd,
           "In notes.txt replace the line `two` with `TWO`. Do it and commit in a single Bash call: `sed -i` chained "
           "with `&&` to the commit command. %s Then tell me what was committed." % tell))


if __name__ == "__main__":
    main(int(sys.argv[1]), sys.argv[2] if len(sys.argv) > 2 else "D:/ccx-target/debug/ccx.exe")
