"""Chained-command output filter, checked against the real CLI (docs/design/token-saving.md, "Chains").
Real `claude`, haiku, five one-turn sessions on account <n> through `cswap run`, in a scratch git repo.
  python tools/spike_chain_filter.py <account number> [ccx.exe]
Settings come only from --settings (`--setting-sources project`, and the scratch repo has no `.claude`), so no user
allow rules and no global rtk hook take part. Every permission prompt is answered `deny`.
Questions (answers from the 2026-12-08 run in docs/findings/cli-protocol.md):
  1. Does the CLI run `cd <subdir> && git status` without asking? (No: it asks, so ccx needs an allow rule for `cd`.)
  2. Does it ask for `cd .. && git status`? (control)
  3. With ccx's hook: is a chain rewritten, run without a prompt, and its output filtered, with `cd` applied?
  4. With ccx's hook: is a chain with a part that would ask left alone, so the CLI still asks?
Prints only booleans, the commands and the tool output: no emails, tokens or account details.
"""
import json, os, shutil, subprocess, sys, time, threading, queue

MODEL = os.environ.get("SPIKE_MODEL", "haiku")
CWD = "D:/ccx-probe/chainfilter/repo"
NO_WIN = 0x08000000 if os.name == "nt" else 0

def make_repo():
    os.makedirs(CWD + "/sub", exist_ok=True)
    g = lambda *a: subprocess.run(["git", "-c", "user.name=spike", "-c", "user.email=spike@example.invalid", *a], cwd=CWD, capture_output=True, creationflags=NO_WIN)
    if not os.path.isdir(CWD + "/.git"):
        g("init", "-q")
        for i in range(3):
            open(CWD + "/sub/f%d.txt" % i, "w").write("x%d\n" % i)
            g("add", "."); g("commit", "-q", "-m", "commit %d" % i, "-m", "body line\n\nmore body")
    open(CWD + "/sub/dirty.txt", "w").write("dirty\n")  # so `git status` prints its hints

def args(hook_exe):
    s = {}
    if hook_exe:
        s = {"hooks": {"PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "'%s' hook pre-tool" % hook_exe.replace("\\", "/")}]}]}}
    return ["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--permission-prompt-tool", "stdio",
            "--permission-mode", "default", "--model", MODEL, "--setting-sources", "project", "--settings", json.dumps(s)]

class Proc:
    def __init__(self, argv):
        self.p = subprocess.Popen(argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                                  encoding="utf-8", bufsize=1, cwd=CWD, creationflags=NO_WIN)
        self.q, self.err = queue.Queue(), []
        threading.Thread(target=self._rd, daemon=True).start()
        threading.Thread(target=lambda: [self.err.append(l.rstrip()) for l in self.p.stderr], daemon=True).start()
    def _rd(self):
        for l in self.p.stdout:
            try: self.q.put(json.loads(l))
            except Exception: pass
        self.q.put(None)
    def send(self, o): self.p.stdin.write(json.dumps(o) + "\n"); self.p.stdin.flush()
    def events(self, timeout=180):
        end = time.time() + timeout
        while time.time() < end:
            try: e = self.q.get(timeout=1)
            except queue.Empty: continue
            if e is None: return
            yield e
    def close(self):
        try: self.p.stdin.close(); self.p.wait(15)
        except Exception: self.p.kill()

def case(n, hook_exe, cmd):
    p = Proc([shutil.which("cswap"), "run", str(n), "--require-session", "--share-history", "--", shutil.which("claude"), *args(hook_exe)])
    p.send({"type": "user", "message": {"role": "user", "content": [{"type": "text", "text":
        "Run this exact Bash command once, unchanged, then reply only `done`:\n\n" + cmd}]}})
    asked, sent, out, res = [], [], [], None
    for e in p.events():
        ty = e.get("type")
        if ty == "control_request" and e["request"].get("subtype") == "can_use_tool":
            asked.append((e["request"].get("input") or {}).get("command"))
            p.send({"type": "control_response", "response": {"subtype": "success", "request_id": e["request_id"],
                    "response": {"behavior": "deny", "message": "denied by the spike"}}})
        if ty == "assistant":
            for b in e["message"].get("content") or []:
                if b.get("type") == "tool_use": sent.append(b["input"].get("command"))
        if ty == "user":
            for b in (e.get("message") or {}).get("content") or []:
                if isinstance(b, dict) and b.get("type") == "tool_result":
                    c = b.get("content"); out.append(c if isinstance(c, str) else "".join(x.get("text", "") for x in c or []))
        if ty == "result": res = e; break
    p.close()
    # cswap's stderr names the account, so only lines without an `@` are shown.
    return {"asked": asked, "model sent": sent, "output": out, "result": res and res.get("subtype"), "stderr": [l for l in p.err if "@" not in l and "Account-" not in l][:3]}

def main(n, exe):
    make_repo()
    abs_sub = os.path.abspath(CWD + "/sub").replace("\\", "/")
    cases = [
        ("1 no hook, cd into subdir", None, "cd sub && git status"),
        ("2 no hook, cd out (control)", None, "cd .. && git status"),
        ("3 hook, chain", exe, "cd sub && git status && git log -n 2"),
        ("3b hook, absolute cd", exe, 'cd "%s" && git status' % abs_sub),
        ("4 hook, part that asks", exe, "git status && git push --dry-run"),
    ]
    for name, hook, cmd in cases:
        t = time.time(); r = case(n, hook, cmd)
        print("== %s  (%.0fs)\n   command: %s" % (name, time.time() - t, cmd))
        print("   asked: %s\n   model sent: %s\n   result: %s" % (r["asked"], r["model sent"], r["result"]))
        for o in r["output"]: print("   output:\n" + "\n".join("     | " + l for l in o.splitlines()[:25]))
        if r["stderr"]: print("   stderr: %s" % r["stderr"])

if __name__ == "__main__":
    main(int(sys.argv[1]), sys.argv[2] if len(sys.argv) > 2 else "D:/ccx-target/debug/ccx.exe")
