"""X8 step 0 spike: run `claude` on a second account through `cswap run` with ccx's exact arguments.
Real `claude`, haiku, five short turns (three on the pinned account, two on the default login).
  python tools/spike_accounts.py <account number>
Prints only booleans, timings, counts and key names: no emails, tokens or account details.
"""
import json, subprocess, sys, time, threading, queue, os, statistics, shutil, hashlib

MODEL = os.environ.get("SPIKE_MODEL", "haiku")
CWD = os.environ.get("SPIKE_CWD", "D:/ccx-probe/x8")
NO_WIN = 0x08000000 if os.name == "nt" else 0
HOOK_WORD = "PLUM"
# ccx's argument list (SessionConfig::args), with a --settings JSON that carries quotes and spaces.
SETTINGS = {"hooks": {"UserPromptSubmit": [{"hooks": [{"type": "command", "command": "echo \"The secret word is %s.\"" % HOOK_WORD}]}]}}
def ccx_args(resume=None):
    a = ["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--include-partial-messages",
         "--permission-prompt-tool", "stdio", "--permission-mode", "default", "--model", MODEL, "--settings", json.dumps(SETTINGS)]
    return a + (["--resume", resume] if resume else [])

def wrapped(n, args): return [shutil.which("cswap"), "run", str(n), "--require-session", "--share-history", "--", *args]
def direct(args): return [shutil.which("claude"), *args]

class Proc:
    def __init__(self, argv):
        self.t0 = time.perf_counter()
        self.p = subprocess.Popen(argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                                  encoding="utf-8", bufsize=1, cwd=CWD, creationflags=NO_WIN)
        self.q, self.bad, self.err = queue.Queue(), [], []
        threading.Thread(target=self._rd, daemon=True).start()
        threading.Thread(target=lambda: [self.err.append(l.rstrip()) for l in self.p.stderr], daemon=True).start()
    def _rd(self):
        for l in self.p.stdout:
            try: self.q.put((time.perf_counter(), json.loads(l)))
            except Exception: self.bad.append(l[:80])
        self.q.put((time.perf_counter(), None))
    def send(self, o): self.p.stdin.write(json.dumps(o) + "\n"); self.p.stdin.flush()
    def user(self, text): self.send({"type": "user", "message": {"role": "user", "content": [{"type": "text", "text": text}]}})
    def control(self, rid, req): self.send({"type": "control_request", "request_id": rid, "request": req})
    def events(self, timeout=120):
        end = time.perf_counter() + timeout
        while time.perf_counter() < end:
            try: t, e = self.q.get(timeout=1)
            except queue.Empty: continue
            if e is None: return
            yield t, e
    def close(self):
        try: self.p.stdin.close(); self.p.wait(10)
        except Exception: self.p.kill()

def h(s): return hashlib.sha256((s or "").encode()).hexdigest()[:8]

def initialize(p):
    p.control("i1", {"subtype": "initialize"})
    for t, e in p.events(60):
        if e.get("type") == "control_response": return t - p.t0, e["response"].get("response") or {}
    return None, {}

def turn(p, text, allow_bash=False, interrupt_after_delta=False):
    """One turn: answers permission prompts, optionally interrupts. Returns (result event, reply text, saw permission, init)."""
    p.user(text); reply, perm, init, sent_int = "", False, None, False
    for t, e in p.events():
        ty = e.get("type")
        if ty == "system" and e.get("subtype") == "init": init = e
        if ty == "control_request" and e["request"].get("subtype") == "can_use_tool":
            perm = True; req = e["request"]
            ok = allow_bash and req["tool_name"] == "Bash" and (req.get("input") or {}).get("command", "").strip() == "echo x8"
            r = {"behavior": "allow", "updatedInput": req["input"]} if ok else {"behavior": "deny", "message": "not part of the spike"}
            p.send({"type": "control_response", "response": {"subtype": "success", "request_id": e["request_id"], "response": r}})
        if ty == "stream_event" and e["event"].get("type") == "content_block_delta":
            d = e["event"]["delta"]; reply += d.get("text", "")
            if interrupt_after_delta and not sent_int and len(reply) > 20: p.control("int1", {"subtype": "interrupt"}); sent_int = True
        if ty == "result": return e, reply, perm, init
    return None, reply, perm, init

def memory_of_wrapper(pid):
    """Private working set (MB) of the wrapper process and of each descendant, by image name."""
    ps = ("$all = Get-CimInstance Win32_Process; function Kids($id) { $all | ? { $_.ParentProcessId -eq $id } | %% { $_; Kids $_.ProcessId } };"
          "@(Get-Process -Id %d) + @(Kids %d | %% { Get-Process -Id $_.ProcessId -EA SilentlyContinue }) | %% { '{0} {1:N1}' -f $_.ProcessName, ($_.PrivateMemorySize64/1MB) }" % (pid, pid))
    return subprocess.run(["powershell", "-NoProfile", "-Command", ps], capture_output=True, text=True, creationflags=NO_WIN).stdout.strip().replace("\n", "; ")

def launch_times(n):
    def t(argv):
        xs = []
        for _ in range(3):
            t0 = time.perf_counter(); subprocess.run(argv, capture_output=True, cwd=CWD, creationflags=NO_WIN); xs.append(time.perf_counter() - t0)
        return statistics.median(xs)
    d, w = t(direct(["--version"])), t(wrapped(n, ["--version"]))
    print("launch --version median of 3: direct %.2fs, wrapped %.2fs (+%.2fs)" % (d, w, w - d))

def main(n):
    os.makedirs(CWD, exist_ok=True)
    launch_times(n)

    # Config each side loads, from initialize (no tokens). Account fields are compared by hash only.
    side = {}
    for name, argv in (("direct", direct(ccx_args())), ("wrapped", wrapped(n, ccx_args()))):
        p = Proc(argv); dt, r = initialize(p); p.close()
        acct = r.get("account") or {}
        side[name] = r
        print("%s: initialize in %ss, keys=%s, account keys=%s, account id hash=%s, commands=%d agents=%d" % (
            name, "%.2f" % dt if dt else "none", sorted(r), sorted(acct), h(json.dumps(acct, sort_keys=True)),
            len(r.get("commands") or []), len(r.get("agents") or [])))
        if p.err: print("  stderr: %d lines, first: %s" % (len(p.err), p.err[0][:100]))
    dn = lambda r, k: {(c.get("name") if isinstance(c, dict) else str(c)) for c in (r.get(k) or [])}
    for k in ("commands", "agents", "output_style", "available_output_styles", "models"):
        a, b = dn(side["direct"], k), dn(side["wrapped"], k)
        if a != b: print("  %s differ: only direct %s, only wrapped %s" % (k, sorted(a - b)[:15], sorted(b - a)[:15]))
    print("  same account: %s" % (json.dumps(side["direct"].get("account"), sort_keys=True) == json.dumps(side["wrapped"].get("account"), sort_keys=True)))

    # Turn A, wrapped: settings hook arrives, Bash permission prompt round-trips, then an interrupted turn.
    p = Proc(wrapped(n, ccx_args()))
    res, reply, perm, init = turn(p, "Run the Bash command `echo x8` once, then tell me the secret word from your context in one word.", allow_bash=True)
    time.sleep(1); mem = memory_of_wrapper(p.p.pid)
    s1 = res and res.get("session_id")
    print("wrapped turn: result=%s error=%s permission prompt=%s secret word seen=%s non-JSON stdout lines=%d" % (
        res and res.get("subtype"), res and res.get("is_error"), perm, HOOK_WORD in reply.upper(), len(p.bad)))
    if init: print("  init keys: %s; plugins=%d mcp=%s apiKeySource=%s" % (sorted(init), len(init.get("plugins") or []),
               [(m.get("name"), m.get("status")) for m in init.get("mcp_servers") or []], init.get("apiKeySource")))
    print("  memory while idle (MB): %s" % mem)
    t_i = time.perf_counter(); res2, reply2, _, _ = turn(p, "Count from 1 to 300, one number per line.", interrupt_after_delta=True)
    print("interrupt: result=%s error=%s after %.1fs, reply chars %d" % (res2 and res2.get("subtype"), res2 and res2.get("is_error"), time.perf_counter() - t_i, len(reply2)))
    p.close()
    print("  wrapper exit code %s; stderr lines %d: %s" % (p.p.returncode, len(p.err), " | ".join(x[:80] for x in p.err[:3])))

    # Turn B, direct (default login): a fresh session to resume through the wrapper.
    p = Proc(direct([a for a in ccx_args()]))
    res, _, _, _ = turn(p, "Remember the word KIWI. Reply ok.")
    s0 = res and res.get("session_id"); p.close()

    # Resume both ways.
    if s1:
        p = Proc(direct(ccx_args(resume=s1)))
        res, reply, _, _ = turn(p, "Which Bash command did you run earlier in this conversation? Reply with the command only.")
        print("resume wrapped->direct: result=%s same id=%s recalls=%s" % (res and res.get("subtype"), res and res.get("session_id") == s1, "echo x8" in reply))
        p.close()
    if s0:
        p = Proc(wrapped(n, ccx_args(resume=s0)))
        res, reply, _, _ = turn(p, "Which word did I ask you to remember? One word.")
        print("resume direct->wrapped: result=%s same id=%s recalls=%s" % (res and res.get("subtype"), res and res.get("session_id") == s0, "KIWI" in reply.upper()))
        if not res: print("  stderr: %s" % " | ".join(x[:120] for x in p.err[:5]))
        p.close()

if __name__ == "__main__":
    main(int(sys.argv[1]))
