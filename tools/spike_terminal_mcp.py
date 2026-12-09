"""M8.3 check with a real `claude`: ccx's `--mcp-config` terminal tools, without the GUI.
A stand-in for the app listens on loopback and answers the calls `ccx.exe mcp` forwards, using the same line protocol
as `crates/ccx-app/src/term_mcp.rs`. Two tiny turns on haiku. Checks: the server is added to the CLI's own, the tool
names, that the permission request arrives as can_use_tool with the exact input, the argument names Claude uses, and
that Claude picks `keys` for a prompt.
  python tools/spike_terminal_mcp.py [path-to-ccx.exe]
"""
import json, os, socket, subprocess, sys, tempfile, threading, queue, time

MODEL = os.environ.get("SPIKE_MODEL", "claude-haiku-5-5")
EXE = sys.argv[1] if len(sys.argv) > 1 else r"D:\ccx-target\debug\ccx.exe"
TOKEN, SECRET = "spiketoken", "spiketoken.1"
calls = []

REPLIES = {
    "terminal_read": "running: no\nlast exit code: 0\n---\nPS C:\\> ",
    "terminal_write": None,
}

def answer(tool, args):
    if tool == "terminal_write" and "command" in args:
        return True, "exit code: 0\n---\nhello-from-ccx"
    if tool == "terminal_write" and "keys" in args:
        return True, "typed. the terminal now shows:\n---\nProceed? (y/N): y\nanswer=y"
    return True, REPLIES.get(tool) or "(nothing)"

def serve(srv):
    while True:
        c, _ = srv.accept()
        line = c.makefile().readline()
        try:
            v = json.loads(line)
        except Exception:
            c.close(); continue
        if v.get("secret") != SECRET:
            c.close(); continue
        calls.append((v["tool"], v["args"]))
        ok, text = answer(v["tool"], v["args"])
        c.sendall((json.dumps({"ok": ok, "text": text}) + "\n").encode()); c.close()

srv = socket.socket(); srv.bind(("127.0.0.1", 0)); srv.listen(8)
port = srv.getsockname()[1]
threading.Thread(target=serve, args=(srv,), daemon=True).start()
cfg = json.dumps({"mcpServers": {"ccx-terminal": {"type": "stdio", "command": EXE, "args": ["mcp"],
                                                    "env": {"CCX_MCP_PORT": str(port), "CCX_MCP_SECRET": SECRET}}}})

p = subprocess.Popen(["claude", "-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose",
                      "--permission-prompt-tool", "stdio", "--permission-mode", "default", "--model", MODEL,
                      "--no-session-persistence", "--mcp-config", cfg],
                     stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, bufsize=1,
                     cwd=tempfile.gettempdir())
q = queue.Queue()
def rd():
    for l in p.stdout:
        try: q.put(json.loads(l))
        except Exception: pass
    q.put(None)
threading.Thread(target=rd, daemon=True).start()

def send(o): p.stdin.write(json.dumps(o) + "\n"); p.stdin.flush()

def turn(text, timeout=120):
    send({"type": "user", "message": {"role": "user", "content": [{"type": "text", "text": text}]}})
    end = time.time() + timeout
    seen = {"init": None, "permissions": [], "tool_uses": [], "result": None, "usage": None}
    while time.time() < end:
        try: e = q.get(timeout=1)
        except queue.Empty: continue
        if e is None: break
        t = e.get("type")
        if t == "system" and e.get("subtype") == "init":
            seen["init"] = {"mcp_servers": e.get("mcp_servers"), "tools": [x for x in e.get("tools", []) if "terminal" in x or x.startswith("mcp__")]}
        elif t == "control_request" and e["request"].get("subtype") == "can_use_tool":
            r = e["request"]
            seen["permissions"].append({"tool": r["tool_name"], "input": r["input"], "suggestions": len(r.get("permission_suggestions") or [])})
            send({"type": "control_response", "response": {"subtype": "success", "request_id": e["request_id"],
                  "response": {"behavior": "allow", "updatedInput": r["input"]}}})
        elif t == "assistant":
            for b in e["message"].get("content", []):
                if b.get("type") == "tool_use": seen["tool_uses"].append({"name": b["name"], "input": b["input"]})
        elif t == "result":
            seen["result"] = e.get("result"); seen["usage"] = e.get("usage")
            break
    return seen

try:
    t1 = turn("Use only the terminal_write tool from the ccx-terminal server to run the command: echo hello-from-ccx. "
              "Then reply with just the exit code it reported.")
    print("TURN 1", json.dumps(t1, indent=1)[:3500])
    t2 = turn("A prompt 'Proceed? (y/N)' is now waiting in that terminal. Use terminal_write to answer it with the single "
              "letter y and Enter. Then reply with one short sentence.")
    print("TURN 2", json.dumps({k: v for k, v in t2.items() if k != "init"}, indent=1)[:3000])
finally:
    try: p.stdin.close(); p.wait(5)
    except Exception: p.kill()
print("APP SAW", json.dumps(calls))
