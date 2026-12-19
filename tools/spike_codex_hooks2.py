"""Live spike for Codex hook features (M15 step 7). Usage: python -I tools/spike_codex_hooks2.py <out.jsonl> <empty cwd> <hook2.py> [model]
Hooks (all trusted through hooks.state after a no-turn hooks/list): a PreToolUse hook with no matcher (tool names)
and an async Bash PostToolUse hook. An `if` field is rejected by -c at startup, so it is not tried; two turns: two shell commands, then a file edit.
The hook script appends what it was called with to a log. Never opens auth.json.
"""
import json, subprocess, sys, threading, queue, time, shutil

out_path, cwd, hook = sys.argv[1], sys.argv[2], sys.argv[3]
model = sys.argv[4] if len(sys.argv) > 4 else "gpt-6-luna"
log = open(out_path, "w", encoding="utf-8")
CODEX = shutil.which("codex")
C = lambda label: 'command="python -I %s %s"' % (hook, label)
HOOK_CFG = [
    'hooks.PreToolUse=[{hooks=[{type="command",%s}]}]' % C("ALL"),
    'hooks.PostToolUse=[{matcher="Bash",hooks=[{type="command",%s,async=true}]}]' % C("ASYNC"),
]


class Server:
    def __init__(self, extra):
        args = [CODEX]
        for e in HOOK_CFG + extra:
            args += ["-c", e]
        self.p = subprocess.Popen(args + ["app-server"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.DEVNULL, text=True, encoding="utf-8", creationflags=0x08000000)
        self.q = queue.Queue(); self.next = 1
        threading.Thread(target=self._read, daemon=True).start()

    def _read(self):
        for line in self.p.stdout:
            line = line.strip()
            if line:
                m = json.loads(line)
                log.write(json.dumps({"dir": "in", "msg": m}) + "\n"); log.flush()
                self.q.put(m)
        self.q.put(None)

    def send(self, msg):
        log.write(json.dumps({"dir": "out", "msg": msg}) + "\n"); log.flush()
        self.p.stdin.write(json.dumps(msg) + "\n"); self.p.stdin.flush()

    def call(self, method, params, until=None, timeout=120):
        rid = self.next; self.next += 1
        self.send({"id": rid, "method": method, "params": params})
        result = None; end = time.time() + timeout
        while time.time() < end:
            try:
                m = self.q.get(timeout=1)
            except queue.Empty:
                continue
            if m is None:
                break
            if "id" in m and "method" in m:
                self.send({"id": m["id"], "result": {"decision": "accept"}})
            elif m.get("id") == rid:
                result = m
                if until is None:
                    return result
            elif until and m.get("method") == until:
                return result or m
        return result

    def init(self):
        self.call("initialize", {"clientInfo": {"name": "ccx-spike", "version": "0"}})
        self.send({"method": "initialized"})

    def close(self):
        self.p.stdin.close(); time.sleep(1); self.p.kill()


s = Server([]); s.init()
r = s.call("hooks/list", {"cwds": [cwd]})
s.close()
hooks = [h for e in r["result"]["data"] for h in e.get("hooks", []) if h.get("source") == "sessionFlags"]
print("hooks/list session hooks:", json.dumps(hooks))
state = "hooks.state={%s}" % ",".join("%s={trusted_hash=%s}" % (json.dumps(h["key"]), json.dumps(h["currentHash"])) for h in hooks)
s = Server([state]); s.init()
tid = s.call("thread/start", {"cwd": cwd, "approvalPolicy": "on-request", "sandbox": "workspace-write", "model": model})["result"]["thread"]["id"]
for text in ["Run these two shell commands one after the other, as separate tool calls, exactly as written: `echo OTHER` and then `echo IFHIT`. Reply with one short sentence.",
             "Create a file named hello.txt in the current folder containing the single line hi, using your file editing tool (not a shell command). Reply with one short sentence."]:
    s.call("turn/start", {"threadId": tid, "input": [{"type": "text", "text": text}]}, until="turn/completed", timeout=180)
s.close()
print("done", tid)
