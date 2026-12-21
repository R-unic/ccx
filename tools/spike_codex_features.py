"""Live spike for the `codex app-server` features the M15 driver uses beyond plain turns. Records raw JSON-RPC lines.

Usage: python -I tools/spike_codex_features.py <out.jsonl> <empty scratch cwd> <part>...
Parts: info and search (no turn), fork (3 turns), plan (1), compact (1 + the compaction), ask (1), planmode (2),
askdefault (1). `search` and the last two use the experimental API.
Never opens auth.json; only reads what app-server returns. Prints one summary line per answer.
"""
import json, queue, shutil, subprocess, sys, threading, time

out_path, cwd, parts = sys.argv[1], sys.argv[2], sys.argv[3:]
log = open(out_path, "w", encoding="utf-8")


class Server:
    def __init__(self, *args):
        self.p = subprocess.Popen([shutil.which("codex"), "app-server", *args], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.DEVNULL, text=True, encoding="utf-8", creationflags=0x08000000)
        self.q, self.next, self.seen = queue.Queue(), 1, []
        threading.Thread(target=self._read, daemon=True).start()
        self.call("initialize", {"clientInfo": {"name": "ccx-spike", "version": "0"}, "capabilities": {"experimentalApi": True}})
        self.send({"method": "initialized"})

    def _read(self):
        for line in self.p.stdout:
            if line.strip():
                m = json.loads(line)
                log.write(json.dumps({"dir": "in", "msg": m}) + "\n"); log.flush()
                self.q.put(m)
        self.q.put(None)

    def send(self, m):
        log.write(json.dumps({"dir": "out", "msg": m}) + "\n"); log.flush()
        self.p.stdin.write(json.dumps(m) + "\n"); self.p.stdin.flush()

    def call(self, method, params, until=None, timeout=60):
        rid = self.next; self.next += 1
        self.send({"id": rid, "method": method, "params": params})
        got, end = None, time.time() + timeout
        while time.time() < end:
            try:
                m = self.q.get(timeout=1)
            except queue.Empty:
                continue
            if m is None:
                return {"error": "process ended"}
            if "id" in m and "method" in m:
                self.seen.append((m["method"], m["params"]))
                self.send({"id": m["id"], "result": answer(m)})
            elif m.get("id") == rid:
                got = m
                if until is None or "error" in m:
                    return m
            elif "method" in m:
                self.seen.append((m["method"], m["params"]))
                if until and m["method"] == until:
                    return got or m
        return {"error": f"timeout after {timeout}s"}

    def turn(self, tid, text, **kw):
        self.seen = []
        self.call("turn/start", {"threadId": tid, "input": [{"type": "text", "text": text}], "effort": "low", **kw}, until="turn/completed")
        said = [p["item"]["text"] for m, p in self.seen if m == "item/completed" and p["item"]["type"] == "agentMessage"]
        ids = [p["turn"]["id"] for m, p in self.seen if m == "turn/completed"]
        return (ids or [None])[0], " / ".join(said)

    def methods(self):
        return sorted({m for m, _ in self.seen})

    def close(self):
        self.p.stdin.close(); time.sleep(0.5); self.p.kill()


def answer(m):
    if m["method"] == "item/tool/requestUserInput":
        return {"answers": {q["id"]: {"answers": [(q.get("options") or [{"label": "blue"}])[0]["label"]]} for q in m["params"]["questions"]}}
    return {"decision": "accept"}


def show(name, v):
    print(f"{name}: {json.dumps(v) if not isinstance(v, str) else v}"[:900], flush=True)


s = Server(*(["-c", "features.default_mode_request_user_input=true"] if "askdefault" in parts else []))
model = next(m["id"] for m in s.call("model/list", {})["result"]["data"] if m["isDefault"])
start = lambda **kw: s.call("thread/start", {"cwd": cwd, "approvalPolicy": "untrusted", "sandbox": "workspace-write", "model": model, **kw})
limits = lambda: s.call("account/rateLimits/read", None)["result"]["rateLimits"]
show("model", model); show("limits before", limits())
if "info" in parts:
    r = s.call("skills/list", {"cwds": [cwd]})
    show("skills", [(k["name"], k["scope"], k["enabled"]) for e in r["result"]["data"] for k in e["skills"]])
    r = s.call("mcpServerStatus/list", {"detail": "toolsAndAuthOnly"})
    show("mcp", [(k["name"], k["authStatus"], k.get("runtimeStatus"), len(k["tools"])) for k in r.get("result", {}).get("data", [])] or r)
if "fork" in parts:
    t = start()["result"]; tid = t["thread"]["id"]
    show("started", {k: t.get(k) for k in ("model", "approvalPolicy", "sandbox", "reasoningEffort")})
    t1, a1 = s.turn(tid, "Remember the word apple. Reply only: ok")
    t2, a2 = s.turn(tid, "Also remember the word banana. Reply only: ok")
    show("turns", [t1, a1, t2, a2])
    s.seen = []
    f = s.call("thread/fork", {"threadId": tid, "lastTurnId": t1, "approvalPolicy": "on-request", "sandbox": "read-only", "excludeTurns": True})
    show("fork", {k: (f["result"].get(k) if k != "thread" else f["result"]["thread"]["id"] != tid) for k in ("model", "approvalPolicy", "sandbox", "thread")} if "result" in f else f)
    time.sleep(1)
    show("fork notifications", s.methods())
    show("fork answer", s.turn(f["result"]["thread"]["id"], "Which words did I ask you to remember? Reply with only the words.")[1])
    s2 = Server()
    r = s2.call("thread/resume", {"threadId": tid, "approvalPolicy": "on-request", "sandbox": "read-only", "excludeTurns": True})
    show("resume with overrides", {k: r["result"].get(k) for k in ("model", "approvalPolicy", "sandbox")} if "result" in r else r)
    time.sleep(0.5); show("resume notifications", s2.methods()); s2.close()
if "plan" in parts:
    tid = start()["result"]["thread"]["id"]
    _, a = s.turn(tid, "Use your plan tool to record a plan with exactly three short steps (first in progress), then mark all complete, then reply: done")
    show("plan", [p for m, p in s.seen if m == "turn/plan/updated"]); show("plan answer", a); show("plan methods", s.methods())
if "compact" in parts:
    tid = start()["result"]["thread"]["id"]
    s.turn(tid, "Reply only: ok")
    s.seen = []
    show("compact", s.call("thread/compact/start", {"threadId": tid}, until="turn/completed"))
    show("compact seen", [(m, p.get("item", {}).get("type")) for m, p in s.seen if m != "thread/status/changed"])
if "search" in parts:
    r = s.call("thread/search", {"searchTerm": "banana", "limit": 5})
    show("search", [(k["snippet"], k["thread"]["preview"][:40]) for k in r["result"]["data"]] if "result" in r else r)
if "planmode" in parts:
    tid = start()["result"]["thread"]["id"]
    mode = lambda m: {"mode": m, "settings": {"model": model, "reasoning_effort": "low", "developer_instructions": None}}
    _, a = s.turn(tid, "Plan a one-line hello.txt file. First ask me exactly one multiple-choice question (its text: hello or hi), then give the plan.", collaborationMode=mode("plan"))
    show("ask", [p for m, p in s.seen if "requestUserInput" in m]); show("answer", a)
    show("items", [(m, p["item"]) for m, p in s.seen if m == "item/completed" and p["item"]["type"] not in ("agentMessage", "reasoning", "userMessage")]); show("methods", s.methods())
    _, a = s.turn(tid, "Reply only: ok", collaborationMode=mode("default")); show("back to default", a)
if "ask" in parts or "askdefault" in parts:
    tid = start()["result"]["thread"]["id"]
    _, a = s.turn(tid, "If you have a tool to ask me a multiple-choice question, use it to ask my favourite colour (red or blue). If not, reply only: no tool")
    show("ask", [(m, p) for m, p in s.seen if "requestUserInput" in m]); show("ask answer", a)
show("limits after", limits())
s.close()
