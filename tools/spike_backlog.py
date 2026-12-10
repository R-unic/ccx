"""M12.0 spikes for the backlog runner, with the real CLI and no tokens (see fake_api.py).

  python tools/spike_backlog.py wait <scratch> [minutes]   an unanswered can_use_tool: how long, and what then
  python tools/spike_backlog.py gone <scratch>             a pending can_use_tool when the process is closed, then resumed
  python tools/spike_backlog.py auto <scratch>             an auto mode denial in stream-json
  python tools/spike_backlog.py rules <scratch> [trusted]  which settings rules a session in a worktree gets
"""
import json, os, subprocess, sys, time
from fake_api import Api, Cli, text, tool, is_ask, tool_results


def last_has_result(body):
    c = body["messages"][-1].get("content")
    return isinstance(c, list) and any(isinstance(b, dict) and b.get("type") == "tool_result" for b in c)


def one_call(command):
    """A model that makes one Bash call, then says done."""
    def reply(body):
        if not body.get("tools"):
            return [text("side call")]
        return [text("done")] if last_has_result(body) else [tool("Bash", command=command, description="spike")]
    return reply


def fresh(scratch, name):
    d = os.path.join(scratch, name)
    os.makedirs(d)
    return d


def short(e):
    return json.dumps({k: v for k, v in e.items() if k != "_t"})[:700]


def wait(scratch, minutes="60"):
    cwd = fresh(scratch, "wait")
    api = Api(one_call("touch made.txt"))
    c = Cli(api, scratch, cwd)
    c.user("go")
    ask = c.until(is_ask)
    t0 = time.time()
    print("asked; leaving it unanswered", flush=True)
    seen = len(c.seen)
    end = c.until(lambda e: e.get("type") in ("result", "control_cancel_request"), float(minutes) * 60)
    print("after %.1f min: exit code %s, requests %d" % ((time.time() - t0) / 60, c.p.poll(), len(api.requests)))
    for e in c.seen[seen:]:
        print("  +%.0fs %s" % (e["_t"] - t0, short(e)))
    if end is None and c.p.poll() is None:
        c.answer(ask, {"behavior": "allow", "updatedInput": ask["request"]["input"]})
        r = c.result()
        print("late allow: result", r and r.get("subtype"), "tool results", tool_results(c.seen), "file made", os.path.exists(os.path.join(cwd, "made.txt")))
    c.close()
    print("stderr:", "".join(c.errors)[:500])


def gone(scratch):
    cwd = fresh(scratch, "gone")
    for how in ("close stdin", "kill"):
        api = Api(one_call("touch made.txt"))
        c = Cli(api, scratch, cwd)
        c.user("go")
        c.until(is_ask)
        init = next(e for e in c.seen if e.get("type") == "system" and e.get("subtype") == "init")
        sid = init["session_id"]
        n = len(c.seen)
        if how == "kill":
            c.p.kill()
        else:
            c.p.stdin.close()
        c.until(lambda e: False, 30)
        print(f"== {how}: exit {c.p.poll()}, requests {len(api.requests)}, file made {os.path.exists(os.path.join(cwd, 'made.txt'))}")
        for e in c.seen[n:]:
            print("  ", short(e))
        resumed = Api(lambda body: [text("resumed")])
        c = Cli(resumed, scratch, cwd, ["--resume", sid])
        print("   asked again before any message:", bool(c.until(is_ask, 8)))
        c.user("continue")
        r = c.result()
        print("   after a message: result", r and r.get("subtype"))
        if resumed.requests:
            for m in resumed.requests[-1]["body"]["messages"]:
                print("     sent to model:", m["role"], json.dumps(m["content"])[:260])
        c.close()


def auto(scratch):
    cwd = fresh(scratch, "auto")
    for label, verdict in (("blocks", "<block>yes</block><reason>spike: not allowed</reason>"), ("unreadable", "no idea"), ("allows", "<block>no</block>")):
        def reply(body, verdict=verdict):
            if not body.get("tools") or len(body["tools"]) < 5:
                return [text(verdict)]
            return [text("done")] if last_has_result(body) else [tool("Bash", command="curl http://example.invalid/x -o made.txt", description="spike")]
        api = Api(reply)
        c = Cli(api, scratch, cwd, mode="auto")
        c.user("go")
        first = c.until(lambda e: is_ask(e) or e.get("type") == "result")
        print(f"== classifier {label}: requests {len(api.requests)}")
        for q in api.requests:
            b = q["body"]
            print("   request: tools=%d stream=%s max_tokens=%s stop=%s system=%r" % (len(b.get("tools") or []), b.get("stream"), b.get("max_tokens"), b.get("stop_sequences"), json.dumps(b.get("system"))[:200]))
        if first and is_ask(first):
            print("   ASKED:", short(first))
            c.answer(first, {"behavior": "deny", "message": "spike denied"})
            c.result()
        for e in c.seen:
            if e.get("type") == "system" and e.get("subtype") == "init":
                print("   init permissionMode:", e.get("permissionMode"))
            elif e.get("type") != "assistant":
                print("  ", short(e))
        c.close()
        print("   stderr:", "".join(c.errors)[:400])


def git(cwd, *args):
    subprocess.run(["git", "-c", "user.name=spike", "-c", "user.email=spike@invalid", *args], cwd=cwd, check=True, capture_output=True)


def write(path, value):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8") as f:
        json.dump(value, f)


def trust(scratch, paths):
    """Mark folders trusted in the spike's own config dir, as the owner's folders are after the trust dialog."""
    p = os.path.join(scratch, "cfg", ".claude.json")
    with open(p, encoding="utf-8") as f:
        v = json.load(f)
    for path in paths:
        v.setdefault("projects", {}).setdefault(path.replace("\\", "/"), {})["hasTrustDialogAccepted"] = True
    write(p, v)


def rules(scratch, trusted=""):
    base = fresh(scratch, "rules" + trusted)
    repo = fresh(base, "repo")
    git(repo, "init", "-q")
    write(os.path.join(repo, ".claude", "settings.json"), {"permissions": {"allow": ["Bash(mkdir committed*)"]}})
    with open(os.path.join(repo, ".gitignore"), "w") as f:
        f.write(".claude/settings.local.json\n.claude/worktrees/\n")
    git(repo, "add", ".")
    git(repo, "commit", "-qm", "base")
    write(os.path.join(repo, ".claude", "settings.local.json"), {"permissions": {"allow": ["Bash(mkdir local*)"], "deny": ["Bash(mkdir denied*)"]}})
    places = {"main checkout": repo, "sibling worktree": os.path.join(base, "sibling"), "worktree inside repo": os.path.join(repo, ".claude", "worktrees", "inner")}
    for i, path in enumerate(places.values()):
        if path != repo:
            git(repo, "worktree", "add", "-q", "-b", f"w{i}", path)
    if trusted == "trusted":
        trust(scratch, places.values())
    passed = ["--settings", os.path.join(repo, ".claude", "settings.local.json")]
    cases = [(label, path, ()) for label, path in places.items()]
    cases.append(("worktree inside repo, main's local file passed with --settings", places["worktree inside repo"], passed))
    for i, (label, path, args) in enumerate(cases):
        print(f"== {label}")
        for rule in ("committed", "local", "denied", "unlisted"):
            api = Api(one_call(f"mkdir {rule}{i}"))
            c = Cli(api, scratch, path, args)
            c.user("go")
            first = c.until(lambda e: is_ask(e) or e.get("type") == "result")
            asked = bool(first and is_ask(first))
            if asked:
                c.answer(first, {"behavior": "deny", "message": "spike denied"})
                c.result()
            c.close()
            made = os.path.isdir(os.path.join(path, f"{rule}{i}"))
            res = tool_results(c.seen)
            print(f"   {rule:10} asked={asked} ran={made} result={res[0][1][:90] if res else None!r}")


if __name__ == "__main__":
    globals()[sys.argv[1]](os.path.abspath(sys.argv[2]), *sys.argv[3:])
