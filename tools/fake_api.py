"""The real `claude` CLI against a scripted local stand-in for the model API: spikes that spend no tokens.

Nothing here reaches Anthropic or a stored account: the CLI gets an empty config dir under the scratch dir, a made-up
API key, a base URL on 127.0.0.1 and a dead proxy for everything else. So it answers questions about what the CLI does
(events, hooks, rules, what it puts in a request), never about what a model does.
"""
import itertools, json, os, queue, subprocess, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


def text(t):
    return {"type": "text", "text": t}


def tool(name, **inp):
    return {"type": "tool_use", "name": name, "input": inp}


class Api:
    """`reply(request_body) -> [blocks]` answers each /v1/messages call; every request body is kept in `requests`."""

    def __init__(self, reply):
        self.reply, self.requests, self.ids = reply, [], itertools.count(1)
        api = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *a):
                pass

            def send(self, code, ctype, body):
                self.send_response(code)
                self.send_header("content-type", ctype)
                self.send_header("content-length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def do_GET(self):
                self.send(404, "application/json", b"{}")

            def do_HEAD(self):
                self.send(200, "application/json", b"")

            def do_POST(self):
                raw = self.rfile.read(int(self.headers.get("content-length") or 0))
                if not self.path.startswith("/v1/messages"):
                    return self.send(404, "application/json", b"{}")
                body = json.loads(raw)
                if "count_tokens" in self.path:
                    return self.send(200, "application/json", b'{"input_tokens":10}')
                n = next(api.ids)
                api.requests.append({"t": time.time(), "body": body})
                blocks = api.reply(body)
                for i, b in enumerate(blocks):
                    if b["type"] == "tool_use":
                        b.setdefault("id", f"toolu_fake_{n}_{i}")
                stop = "tool_use" if any(b["type"] == "tool_use" for b in blocks) else "end_turn"
                msg = {"id": f"msg_fake_{n}", "type": "message", "role": "assistant", "model": body.get("model"), "content": blocks,
                       "stop_reason": stop, "stop_sequence": None, "usage": {"input_tokens": 10, "output_tokens": 5}}
                if not body.get("stream"):
                    return self.send(200, "application/json", json.dumps(msg).encode())
                events = [{"type": "message_start", "message": dict(msg, content=[], stop_reason=None)}]
                for i, b in enumerate(blocks):
                    if b["type"] == "text":
                        events.append({"type": "content_block_start", "index": i, "content_block": {"type": "text", "text": ""}})
                        events.append({"type": "content_block_delta", "index": i, "delta": {"type": "text_delta", "text": b["text"]}})
                    else:
                        events.append({"type": "content_block_start", "index": i, "content_block": dict(b, input={})})
                        events.append({"type": "content_block_delta", "index": i, "delta": {"type": "input_json_delta", "partial_json": json.dumps(b["input"])}})
                    events.append({"type": "content_block_stop", "index": i})
                events.append({"type": "message_delta", "delta": {"stop_reason": stop, "stop_sequence": None}, "usage": {"output_tokens": 5}})
                events.append({"type": "message_stop"})
                out = "".join(f"event: {e['type']}\ndata: {json.dumps(e)}\n\n" for e in events)
                self.send(200, "text/event-stream", out.encode())

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()


def env_for(scratch, url, extra=None):
    """The child's environment: nothing inherited that could carry an account, and nowhere to go but the stand-in."""
    env = {k: v for k, v in os.environ.items() if not k.upper().startswith(("CLAUDE", "ANTHROPIC", "CCX", "AI_AGENT"))}
    cfg = os.path.join(scratch, "cfg")
    os.makedirs(cfg, exist_ok=True)
    env.update(CLAUDE_CONFIG_DIR=cfg, ANTHROPIC_BASE_URL=url, ANTHROPIC_API_KEY="sk-ant-fake-spike-key",
               CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1", DISABLE_AUTOUPDATER="1",
               HTTPS_PROXY="http://127.0.0.1:9", HTTP_PROXY="http://127.0.0.1:9", NO_PROXY="127.0.0.1,localhost")
    env.update(extra or {})
    return env


class Cli:
    """One `claude -p` in stream-json both ways, started like ccx starts it."""

    def __init__(self, api, scratch, cwd, args=(), mode="default", model="claude-sonnet-5-5", env=None):
        cmd = ["claude", "-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose",
               "--permission-prompt-tool", "stdio", "--permission-mode", mode, "--model", model, *args]
        self.p = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, encoding="utf-8",
                                  cwd=cwd, env=env_for(scratch, api.url, env), creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
        self.q, self.seen, self.errors = queue.Queue(), [], []
        threading.Thread(target=self._read, daemon=True).start()
        threading.Thread(target=lambda: self.errors.extend(self.p.stderr), daemon=True).start()

    def _read(self):
        for line in self.p.stdout:
            try:
                self.q.put(json.loads(line))
            except ValueError:
                pass
        self.q.put(None)

    def send(self, o):
        self.p.stdin.write(json.dumps(o) + "\n")
        self.p.stdin.flush()

    def user(self, t):
        self.send({"type": "user", "message": {"role": "user", "content": [text(t)]}})

    def answer(self, request, response):
        self.send({"type": "control_response", "response": {"subtype": "success", "request_id": request["request_id"], "response": response}})

    def until(self, wanted, timeout=60):
        """The first event `wanted(e)` accepts, or None on timeout or exit. Every event read is kept in `seen`."""
        end = time.time() + timeout
        while time.time() < end:
            try:
                e = self.q.get(timeout=0.2)
            except queue.Empty:
                continue
            if e is None:
                self.q.put(None)
                return None
            self.seen.append(dict(e, _t=time.time()))
            if wanted(e):
                return e
        return None

    def result(self, timeout=60):
        return self.until(lambda e: e.get("type") == "result", timeout)

    def close(self):
        try:
            self.p.stdin.close()
            self.p.wait(10)
        except (OSError, subprocess.TimeoutExpired):
            self.p.kill()


def is_ask(e):
    return e.get("type") == "control_request" and e["request"].get("subtype") == "can_use_tool"


def tool_results(events):
    """(is_error, text) of every tool_result block in the events."""
    out = []
    for e in events:
        if e.get("type") != "user" or not isinstance(e["message"].get("content"), list):
            continue
        for b in e["message"]["content"]:
            if isinstance(b, dict) and b.get("type") == "tool_result":
                c = b.get("content")
                c = c if isinstance(c, str) else " ".join(x.get("text", "") for x in c or [])
                out.append((bool(b.get("is_error")), c))
    return out
