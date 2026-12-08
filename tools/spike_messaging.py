"""Spike: what a ccx-style `claude -p` session sees when another local session messages it.

Real `claude` on haiku, a handful of turns. Raw stdout of every session is written to <out dir>/<name>.jsonl.
  python tools/spike_messaging.py <out dir> [wake|replay|mode|busy|hold|idle ...]

Safety: a PreToolUse hook (this script with `--gate`) refuses any SendMessage whose recipient is not one of the spike's
own sessions, and the only built-in tools offered are SendMessage and ListAgents.
"""
import json, os, queue, subprocess, sys, tempfile, threading, time
from pathlib import Path

MODEL = os.environ.get("SPIKE_MODEL", "claude-haiku-5-5")
PREFIX = "ccx-spike-"


def gate():
    e = json.load(sys.stdin)
    to = str((e.get("tool_input") or {}).get("to", ""))
    if to.startswith(PREFIX):
        return
    print(json.dumps({"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": "deny",
                                             "permissionDecisionReason": f"The spike only messages sessions named {PREFIX}*."}}))


class Proc:
    def __init__(self, name, out, cwd, mode="default", extra=(), inbound=None):
        self.name, self.log = PREFIX + name, open(out / f"{name}.jsonl", "w", encoding="utf-8")
        hook = f'"{Path(sys.executable).as_posix()}" -I "{Path(__file__).resolve().as_posix()}" --gate'
        settings = {"hooks": {"PreToolUse": [{"matcher": "SendMessage", "hooks": [{"type": "command", "command": hook}]}]}}
        if inbound:
            settings["crossSessionInbound"] = inbound
        # A child of a Claude session would inherit its identity; ccx's children do not.
        env = {k: v for k, v in os.environ.items() if not k.upper().startswith("CLAUDE")}
        self.p = subprocess.Popen(
            ["claude", "-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose",
             "--include-partial-messages", "--permission-prompt-tool", "stdio", "--permission-mode", mode, "--model", MODEL,
             "--tools", "SendMessage,ListAgents", "--settings", json.dumps(settings), "--name", self.name, *extra],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=open(out / f"{name}.err", "w"), text=True,
            encoding="utf-8", bufsize=1, cwd=cwd, env=env)
        self.q = queue.Queue()
        threading.Thread(target=self._read, daemon=True).start()

    def _read(self):
        for line in self.p.stdout:
            self.log.write(line); self.log.flush()
            try:
                self.q.put(json.loads(line))
            except ValueError:
                pass
        self.q.put(None)

    def send(self, o):
        self.p.stdin.write(json.dumps(o) + "\n"); self.p.stdin.flush()

    def user(self, text):
        self.send({"type": "user", "message": {"role": "user", "content": [{"type": "text", "text": text}]}})

    def control(self, rid, **request):
        self.send({"type": "control_request", "request_id": rid, "request": request})

    def pump(self, seconds, until="result"):
        """Print what arrives (stream deltas skipped) until an event of type `until` or the time is up."""
        end = time.time() + seconds
        while time.time() < end:
            try:
                e = self.q.get(timeout=0.5)
            except queue.Empty:
                continue
            if e is None:
                print(f"  [{self.name}] exited"); return None
            t = e.get("type")
            if t == "stream_event":
                continue
            if t == "control_request" and e["request"].get("subtype") == "can_use_tool":
                tool, inp = e["request"]["tool_name"], e["request"].get("input") or {}
                ok = tool == "ListAgents" or (tool == "SendMessage" and str(inp.get("to", "")).startswith(PREFIX))
                print(f"  [{self.name}] can_use_tool {tool} -> {'allow' if ok else 'deny'}")
                r = {"behavior": "allow", "updatedInput": inp} if ok else {"behavior": "deny", "message": "not part of the spike"}
                self.send({"type": "control_response", "response": {"subtype": "success", "request_id": e["request_id"], "response": r}})
                continue
            brief = {k: v for k, v in e.items() if k not in ("tools", "mcp_servers", "slash_commands", "skills", "plugins", "agents", "response", "uuid", "session_id")}
            if t == "control_response":
                r = e.get("response") or {}
                brief = {"type": t, "subtype": r.get("subtype"), "id": r.get("request_id"), "error": r.get("error")}
            print(f"  [{self.name}] {json.dumps(brief)[:700]}")
            if t == until:
                return e
        print(f"  [{self.name}] nothing more in {seconds}s")
        return None

    def registry(self):
        """The CLI's own peer registry entry for this process (never the .key file beside it)."""
        f = Path.home() / ".claude" / "sessions" / f"{self.p.pid}.json"
        if not f.exists():
            return None
        d = json.loads(f.read_text(encoding="utf-8"))
        return {k: d.get(k) for k in ("name", "nameSource", "kind", "entrypoint", "status")}

    def close(self):
        try:
            self.p.stdin.close(); self.p.wait(10)
        except Exception:
            self.p.kill()


def ask(target, text):
    return (f"Use the SendMessage tool once, with to=\"{target}\" and message=\"{text}\". "
            "Then answer with the single word done. Do not call any other tool.")


def wake(out, cwd, replay=False):
    """Does an idle receiver wake, and what reaches its stdout? Also naming, renaming and registry removal."""
    tag = "replay" if replay else "wake"
    b = Proc(f"{tag}-b", out, cwd, extra=["--replay-user-messages"] if replay else [])
    b.control("init", subtype="initialize"); b.pump(30, until="control_response")
    time.sleep(2); print("registry after initialize:", b.registry())
    a = Proc(f"{tag}-a", out, cwd)
    a.user(ask(b.name, "ping from the spike. Answer with the single word pong, and use no tool."))
    a.pump(90)
    print("--- receiver"); b.pump(90)
    if not replay:
        print("--- rename")
        b.control("ren", subtype="rename_session", title=PREFIX + "renamed"); b.pump(15, until="control_response")
        time.sleep(2); print("registry after rename:", b.registry())
    b.close(); time.sleep(2)
    print("registry after exit:", b.registry())
    a.close()


def mode(out, cwd):
    """A receiver in another permission mode: is the message held, and does the host hear of it?"""
    for receiver in ("acceptEdits", "auto", "plan"):
        print(f"--- receiver in {receiver}")
        b = Proc(f"mode-b-{receiver}", out, cwd, mode=receiver)
        b.control("init", subtype="initialize"); b.pump(30, until="control_response")
        a = Proc(f"mode-a-{receiver}", out, cwd, mode="default")
        a.user(ask(b.name, "mode test. Answer with the single word seen, and use no tool."))
        a.pump(90)
        print("--- receiver"); woke = b.pump(30)
        print("--- sender afterwards"); a.pump(15)
        b.close(); a.close()
        if woke is None:
            break  # held: one example is enough


def hold(out, cwd):
    """A receiver that holds every inbound message. It runs no turn: send it a message from any other session named
    here (`ccx-spike-hold-b`) while this waits, and it reports the held frame, then drops the message."""
    b = Proc("hold-b", out, cwd, inbound="hold", extra=["--replay-user-messages"])
    b.control("init", subtype="initialize"); b.pump(30, until="control_response")
    b.control("shows", subtype="set_peer_delivery", shows_held_messages=True); b.pump(30, until="control_response")
    print("waiting for a message to", b.name, flush=True)
    held = None
    while (e := b.pump(240, until="system")) and not (held := e if e.get("subtype") == "peer_message_hold" else None):
        pass
    if held:
        b.control("decide", subtype="decide_held_peer_message", hold_id=held.get("hold_id"), decision="drop")
        b.pump(15, until="never")
    b.close()


def busy(out, cwd):
    """A message arriving while the receiver is in a turn."""
    b = Proc("busy-b", out, cwd)
    b.user("Call ListAgents three times, one call after another, then write 150 words about rivers.")
    a = Proc("busy-a", out, cwd)
    a.user(ask(b.name, "note: remember the word otter."))
    a.pump(90)
    print("--- receiver"); b.pump(120); b.pump(30)
    a.close(); b.close()


def idle(out, cwd):
    """`notify_when_idle` from a receiver started as ccx starts one: does the notice wake it once it is idle, what
    reaches its stdout, and does a target in another permission mode answer? Then a target that exits instead."""
    def subscribe(target):
        return (f"Use the SendMessage tool once, with to=\"{target}\", notify_when_idle=true and no message. "
                "Then answer with the single word done. Do not call any other tool.")

    for mode_of_target in ("default", "acceptEdits"):
        print(f"--- target in {mode_of_target}")
        t = Proc(f"idle-t-{mode_of_target}", out, cwd, mode=mode_of_target)
        t.user("Write 600 words about rivers. Use no tool.")  # busy while the other one subscribes
        w = Proc(f"idle-w-{mode_of_target}", out, cwd, extra=["--replay-user-messages"])
        w.user(subscribe(t.name))
        w.pump(90)
        print("--- target finishing"); t.pump(120)
        print("--- waiter, idle until the notice"); w.pump(90); w.pump(15, until="never")
        w.close(); t.close()
    print("--- target exits")
    t = Proc("idle-t-exit", out, cwd)
    t.user("Write 600 words about rivers. Use no tool.")
    w = Proc("idle-w-exit", out, cwd, extra=["--replay-user-messages"])
    w.user(subscribe(t.name))
    w.pump(90)
    t.p.kill()
    print("--- waiter"); w.pump(90)
    w.close(); t.close()


if __name__ == "__main__":
    if sys.argv[1] == "--gate":
        gate(); sys.exit(0)
    out = Path(sys.argv[1]).resolve(); out.mkdir(parents=True, exist_ok=True)
    cwd = out / "work"; cwd.mkdir(exist_ok=True)
    for step in sys.argv[2:]:
        print(f"=== {step}")
        {"hold": lambda: hold(out, cwd), "wake": lambda: wake(out, cwd), "replay": lambda: wake(out, cwd, True), "mode": lambda: mode(out, cwd), "busy": lambda: busy(out, cwd), "idle": lambda: idle(out, cwd)}[step]()
