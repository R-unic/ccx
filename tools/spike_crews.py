"""M11.0 spikes on how a message reaches a crew member, with the real CLI and no tokens (see fake_api.py).

  python tools/spike_crews.py context <scratch>   UserPromptSubmit context under -p stream-json, and how much it holds
  python tools/spike_crews.py midturn <scratch>   a user line on stdin during a turn, and PostToolUse context
  python tools/spike_crews.py tools <scratch>     which flags take SendMessage and ListAgents away

What it cannot answer: how a model treats any of it (auto mode approval, keeping to a role).

  python tools/spike_crews.py hook <event> <file with the context>    (a hook; internal)
"""
import json, os, sys, time
from fake_api import Api, Cli, text, tool, is_ask

HERE = os.path.abspath(__file__).replace("\\", "/")


def hook(event, path):
    sys.stdin.read()
    with open(path, encoding="utf-8") as f:
        print(json.dumps({"hookSpecificOutput": {"hookEventName": event, "additionalContext": f.read()}}))


def hooked(scratch, event, context, matcher=None):
    """`--settings` args that add `context` on every `event`."""
    path = os.path.join(scratch, f"{event}-{len(context)}.txt").replace("\\", "/")
    with open(path, "w", encoding="utf-8") as f:
        f.write(context)
    command = " ".join(f'"{a}"' for a in (sys.executable.replace("\\", "/"), HERE, "hook", event, path))
    group = {"hooks": [{"type": "command", "command": command}]}
    if matcher:
        group["matcher"] = matcher
    return ["--settings", json.dumps({"hooks": {event: [group]}})]


def blocks_with(body, needle):
    """(role, text) of every message block holding `needle`."""
    out = []
    for m in body["messages"]:
        c = m["content"]
        for b in [{"type": "text", "text": c}] if isinstance(c, str) else c:
            s = b.get("text") if b.get("type") == "text" else json.dumps(b)
            if needle in s:
                out.append((m["role"], s))
    return out


def last_has_result(body):
    c = body["messages"][-1].get("content")
    return isinstance(c, list) and any(isinstance(b, dict) and b.get("type") == "tool_result" for b in c)


def fresh(scratch, name):
    d = os.path.join(scratch, name)
    os.makedirs(d, exist_ok=True)
    return d


def context(scratch):
    cwd = fresh(scratch, "crew-context")
    for size in (500, 9_000, 9_990, 10_100, 40_000, 200_000):
        payload = "HEADMARK " + "x" * (size - 18) + " TAILMARK"
        api = Api(lambda body: [text("ok")])
        c = Cli(api, scratch, cwd, hooked(scratch, "UserPromptSubmit", payload))
        c.user("PROMPTMARK")
        c.result()
        c.close()
        body = api.requests[-1]["body"]
        found = blocks_with(body, "HEADMARK")
        whole = bool(blocks_with(body, "TAILMARK"))
        print(f"== {size} chars: reached model {bool(found)}, whole {whole}")
        for role, s in found:
            at = s.index("HEADMARK")
            print(f"   role={role} before the context: {s[max(0, at - 320):at]!r}")


def midturn(scratch):
    cwd = fresh(scratch, "crew-midturn")
    for label, in_tool in (("during a tool call", True), ("while the final reply is generating", False)):
        def reply(body, in_tool=in_tool):
            if not body.get("tools"):
                return [text("side call")]
            if in_tool and not last_has_result(body) and not blocks_with(body, "STDINMARK"):
                return [tool("Bash", command="ping -n 7 127.0.0.1", description="spike")]
            if not in_tool and len(api.requests) == 1:
                time.sleep(6)
            return [text("ok")]
        api = Api(reply)
        extra = hooked(scratch, "PostToolUse", "POSTMARK from another member", "Bash") if in_tool else []
        c = Cli(api, scratch, cwd, ["--allowedTools", "Bash(ping:*)", "--replay-user-messages", *extra])
        c.user("FIRSTMARK")
        if in_tool:
            c.until(lambda e: e.get("type") == "assistant", 30)
        else:
            while not api.requests:
                time.sleep(0.1)
        time.sleep(2)
        c.user("STDINMARK")
        results = [c.result()]
        results.append(c.result(8))
        c.close()
        print(f"== {label}: requests {len(api.requests)}, results {sum(r is not None for r in results)}")
        for n, q in enumerate(api.requests, 1):
            hits = [(k, role, s[:400]) for k in ("STDINMARK", "POSTMARK") for role, s in blocks_with(q["body"], k)]
            print(f"   request {n}:", hits or "neither mark")


def names(body):
    return sorted(t.get("name") for t in body.get("tools") or [])


def tools(scratch):
    cwd = fresh(scratch, "crew-tools")
    cases = {
        "default": [],
        "--disallowedTools": ["--disallowedTools", "SendMessage,ListAgents"],
        "--tools Read,Grep,Glob": ["--tools", "Read,Grep,Glob"],
    }
    for label, args in cases.items():
        api = Api(lambda body: [text("ok")])
        c = Cli(api, scratch, cwd, args)
        c.user("hi")
        c.result()
        init = next((e for e in c.seen if e.get("type") == "system" and e.get("subtype") == "init"), {})
        c.close()
        body = api.requests[-1]["body"]
        dumped = json.dumps(body)
        print(f"== {label}")
        print("   request tools:", names(body))
        print("   init tools:", sorted(init.get("tools") or []))
        for n in ("SendMessage", "ListAgents"):
            print(f"   {n}: in request tools {n in names(body)}, in init {n in (init.get('tools') or [])}, mentioned anywhere in the request {n in dumped}")


if __name__ == "__main__":
    if sys.argv[1] == "hook":
        hook(*sys.argv[2:])
    else:
        globals()[sys.argv[1]](os.path.abspath(sys.argv[2]))
