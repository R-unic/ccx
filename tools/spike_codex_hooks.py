"""Live spike for Codex hook replies (M15 step 7). Usage: python -I tools/spike_codex_hooks.py <out.jsonl> <empty cwd> <hook.py> [model]
Process 1 (no turn): hooks/list with a session-flag PreToolUse hook, to read its key and hash.
Process 2: same hook, trusted through hooks.state; three turns whose command picks the hook's reply
(JSON deny, JSON rewrite plus context, exit 2). Never opens auth.json.
"""
import json, subprocess, sys, threading, queue, time, shutil

out_path, cwd, hook = sys.argv[1], sys.argv[2], sys.argv[3]
model = sys.argv[4] if len(sys.argv) > 4 else "gpt-6-luna"
log = open(out_path, "w", encoding="utf-8")
CODEX = shutil.which("codex")
HOOK_CFG = 'hooks.PreToolUse=[{matcher="Bash",hooks=[{type="command",command="python -I %s",async=false}]}]' % hook


class Server:
    def __init__(self, extra):
        args = [CODEX]
        for e in [HOOK_CFG] + extra:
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
h = hooks[0]
state = 'hooks.state={%s={trusted_hash=%s}}' % (json.dumps(h["key"]), json.dumps(h["currentHash"]))
s = Server([state]); s.init()
tid = s.call("thread/start", {"cwd": cwd, "approvalPolicy": "never", "sandbox": "read-only", "model": model})["result"]["thread"]["id"]
for word in ["BLOCKJSON", "REWRITE", "BLOCKEXIT"]:
    s.call("turn/start", {"threadId": tid, "input": [{"type": "text",
           "text": "Run exactly this shell command and report what happened in one short sentence: echo %s" % word}]},
           until="turn/completed", timeout=180)
s.close()
print("done", tid)
