"""Live spike for `codex app-server` (M15 step 1). Records raw JSON-RPC lines to a scratch file.

Usage: python -I tools/spike_codex.py <out.jsonl> <empty scratch cwd>
Three short turns on the existing ChatGPT login: a text reply, a command needing approval, an interrupted turn.
Then a second process runs thread/resume. Never opens auth.json; only reads what app-server returns.
"""
import json, subprocess, sys, threading, queue, time, shutil

out_path, cwd = sys.argv[1], sys.argv[2]
log = open(out_path, "w", encoding="utf-8")
CODEX = shutil.which("codex")


class Server:
    def __init__(self):
        self.p = subprocess.Popen([CODEX, "app-server"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.DEVNULL, text=True, encoding="utf-8",
                                  creationflags=0x08000000)
        self.q = queue.Queue()
        self.next = 1
        threading.Thread(target=self._read, daemon=True).start()

    def _read(self):
        for line in self.p.stdout:
            line = line.strip()
            if line:
                log.write(json.dumps({"dir": "in", "msg": json.loads(line)}) + "\n"); log.flush()
                self.q.put(json.loads(line))
        self.q.put(None)

    def send(self, msg):
        log.write(json.dumps({"dir": "out", "msg": msg}) + "\n"); log.flush()
        self.p.stdin.write(json.dumps(msg) + "\n"); self.p.stdin.flush()

    def notify(self, method, params=None):
        m = {"method": method}
        if params is not None:
            m["params"] = params
        self.send(m)

    def call(self, method, params, until=None, timeout=120, on_request=None):
        rid = self.next; self.next += 1
        self.send({"id": rid, "method": method, "params": params})
        result = None
        end = time.time() + timeout
        while time.time() < end:
            try:
                m = self.q.get(timeout=1)
            except queue.Empty:
                continue
            if m is None:
                break
            if "id" in m and "method" in m:  # server request
                self.send({"id": m["id"], "result": (on_request or default_reply)(m)})
            elif m.get("id") == rid:
                result = m
                if until is None:
                    return result
            elif until and m.get("method") == until:
                return result or m
        return result


def default_reply(m):
    meth = m["method"]
    if meth == "item/commandExecution/requestApproval":
        return {"decision": "accept"}
    if meth == "item/fileChange/requestApproval":
        return {"decision": "decline"}
    return {}


def turn(s, tid, text, **kw):
    r = s.call("turn/start", {"threadId": tid, "input": [{"type": "text", "text": text}], **kw}, until="turn/completed")
    return r


s = Server()
s.call("initialize", {"clientInfo": {"name": "ccx-spike", "version": "0"}})
s.notify("initialized")
s.call("account/read", {"refreshToken": False})
s.call("account/rateLimits/read", None)
s.call("model/list", {})
t = s.call("thread/start", {"cwd": cwd, "approvalPolicy": "untrusted", "sandbox": "read-only",
                         "model": sys.argv[3] if len(sys.argv) > 3 else None})
tid = t["result"]["thread"]["id"]
turn(s, tid, "Reply with exactly the word: pong")
turn(s, tid, "Run the shell command `echo hi` and tell me its output in one short sentence.")
# interrupt: start a turn, wait for turn/started, interrupt
rid = s.next; s.next += 1
s.send({"id": rid, "method": "turn/start", "params": {"threadId": tid, "input": [{"type": "text", "text": "Count slowly from 1 to 200, one number per line."}]}})
turn_id = None
end = time.time() + 60
while time.time() < end and turn_id is None:
    try:
        m = s.q.get(timeout=1)
    except queue.Empty:
        continue
    if m and m.get("method") == "turn/started":
        turn_id = m["params"]["turn"]["id"]
if turn_id:
    s.call("turn/interrupt", {"threadId": tid, "turnId": turn_id}, until="turn/completed", timeout=30)
s.call("account/rateLimits/read", None)
s.p.stdin.close(); time.sleep(1); s.p.kill()
# resume in a fresh process
s2 = Server()
s2.call("initialize", {"clientInfo": {"name": "ccx-spike", "version": "0"}})
s2.notify("initialized")
s2.call("thread/resume", {"threadId": tid})
s2.call("thread/read", {"threadId": tid, "includeTurns": True})
s2.p.stdin.close(); time.sleep(1); s2.p.kill()
print("done", tid)
