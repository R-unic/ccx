"""Spike for multi-session step 9: the build lock in the PowerShell tool, with a real `claude` (haiku, two turns).

  python tools/spike_ps_lock.py run <scratch dir> [ccx.exe]

Runs one session in a fresh cargo project under <scratch dir>, with the PowerShell tool only. Probe hooks log every
hook input to <scratch dir>/probe/ (one file per row):
  * `if` rules: `PowerShell(*cargo *)`, `PowerShell(cargo *)` and one that never matches, against plain, capitalised,
    call-operator, variable-led and script-block commands (does the rule filter, in what case, and what does a command
    the CLI cannot parse do?);
  * which event follows a zero exit, a non-zero exit, a call a PreToolUse hook refuses and an interrupted call;
  * the command each event sees (does a PreToolUse hook rewrite PowerShell commands?) and `tool_input`'s keys.
The real `ccx hook build-lock` runs on `PowerShell(*cargo *)` like ccx's own groups, with APPDATA pointed at the scratch
dir. A fake other session holds the lock when the session's `cargo build` arrives and lets go 8 s later, so the build
should wait and say so.

  python tools/spike_ps_lock.py probe <label> <log> [deny | lock <ccx.exe> <appdata>]    (a hook; internal)
"""
import json, os, queue, subprocess, sys, threading, time

HOLD_S = 8
COMMANDS = [
    "cargo --version",
    "Cargo --version",
    "echo cargo-free",
    "& cargo --version",
    "$v = 1; cargo --version",
    "Get-ChildItem | ForEach-Object { $_.Name }; cargo --version",
    "echo refuseme",
    "cargo build --no-such-flag",
    "cmd /c exit 3",
    "cargo build",
]
SLEEPER = "ping -n 30 127.0.0.1; cargo --version"


def put(log, row):
    """One file per row: hooks of one call run in parallel, and appends to one file lose rows on Windows."""
    os.makedirs(log, exist_ok=True)
    with open(os.path.join(log, f"{time.time_ns()}-{os.getpid()}.json"), "w", encoding="utf-8") as f:
        json.dump(row, f)


def probe(label, log, mode=None, *rest):
    raw = sys.stdin.read()
    v = json.loads(raw)
    i = v.get("tool_input") or {}
    row = {"t": time.time(), "label": label, "event": v.get("hook_event_name"), "tool": v.get("tool_name"), "id": v.get("tool_use_id"), "cmd": i.get("command"), "keys": sorted(i.keys()), "input": {k: i[k] for k in i if k != "command"}}
    for k in ("is_interrupt", "error"):
        if k in v:
            row[k] = v[k] if k != "error" else str(v[k])[:80]
    put(log, row)
    if mode == "deny":
        print(json.dumps({"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": "deny", "permissionDecisionReason": "probe refused it"}}))
    elif mode == "lock":
        exe, appdata = rest
        env = dict(os.environ, APPDATA=appdata)
        out = subprocess.run([exe, "hook", "build-lock"], input=raw, capture_output=True, text=True, env=env, creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
        put(log, {"t": time.time(), "label": label + "_out", "event": v.get("hook_event_name"), "id": v.get("tool_use_id"), "out": out.stdout})
        sys.stdout.write(out.stdout)


def hook(label, log, rule=None, extra=(), timeout=None):
    cmd = " ".join(f'"{a}"' for a in [sys.executable.replace("\\", "/"), os.path.abspath(__file__).replace("\\", "/"), "probe", label, log, *extra])
    h = {"type": "command", "command": cmd}
    if rule:
        h["if"] = rule
    if timeout:
        h["timeout"] = timeout
    return h


def lock_call(exe, appdata, cwd, event):
    """The fake other session's Bash `cargo test`, through the real hook."""
    p = {"session_id": "other-session", "tool_use_id": "x1", "hook_event_name": event, "cwd": cwd, "tool_name": "Bash", "tool_input": {"command": "cargo test", "timeout": 300000}}
    r = subprocess.run([exe, "hook", "build-lock"], input=json.dumps(p), capture_output=True, text=True, env=dict(os.environ, APPDATA=appdata))
    return r.stdout


def run(scratch, exe):
    scratch = os.path.abspath(scratch).replace("\\", "/")
    proj, appdata, log = f"{scratch}/proj", f"{scratch}/appdata", f"{scratch}/probe"
    os.makedirs(appdata, exist_ok=True)
    if not os.path.exists(proj):
        subprocess.run(["cargo", "new", "--vcs", "git", "--name", "probe", proj], check=True, capture_output=True)
        subprocess.run(["cargo", "build"], cwd=proj, check=True, capture_output=True)
    if os.path.exists(log):
        sys.exit(f"{log} exists: use a fresh scratch dir")
    lock = ["lock", exe.replace("\\", "/"), appdata]
    pre = [hook("pre_all", log), hook("pre_star_cargo", log, "PowerShell(*cargo *)"), hook("pre_cargo", log, "PowerShell(cargo *)"), hook("pre_never", log, "PowerShell(zzz-never *)"),
           hook("pre_deny", log, "PowerShell(*refuseme*)", ["deny"]), hook("pre_lock", log, "PowerShell(*cargo *)", lock, 660)]
    post = lambda e: [hook(f"{e}_all", log), hook(f"{e}_star_cargo", log, "PowerShell(*cargo *)"), hook(f"{e}_never", log, "PowerShell(zzz-never *)"), hook(f"{e}_lock", log, "PowerShell(*cargo *)", lock)]
    settings = {"hooks": {"PreToolUse": [{"matcher": "PowerShell", "hooks": pre}]}}
    for e in ("PostToolUse", "PostToolUseFailure", "PermissionDenied"):
        settings["hooks"][e] = [{"matcher": "PowerShell", "hooks": post(e)}]
    held = lock_call(exe, appdata, proj, "PreToolUse")
    print("fake session took the lock:", repr(held) or "(silent = held)")

    p = subprocess.Popen(["claude", "-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--model", "haiku", "--no-session-persistence",
                          "--settings", json.dumps(settings), "--allowedTools", "PowerShell", "--disallowedTools", "Bash"],
                         stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, bufsize=1, cwd=proj, encoding="utf-8")
    q = queue.Queue()
    threading.Thread(target=lambda: [q.put(json.loads(l)) for l in p.stdout if l.strip().startswith("{")] + [q.put(None)], daemon=True).start()
    send = lambda o: (p.stdin.write(json.dumps(o) + "\n"), p.stdin.flush())
    user = lambda text: send({"type": "user", "message": {"role": "user", "content": [{"type": "text", "text": text}]}})
    listing = "\n".join(f"{n}. {c}" for n, c in enumerate(COMMANDS, 1))
    user("This is a hook test. Use the PowerShell tool to run each command below exactly as written, one call per command, in order, "
         "without a timeout or background option. Some fail or are refused; that is expected, go on to the next. Do not run anything else. "
         f"At the end, quote every line you saw that starts with [ccx lock], or say there were none.\n{listing}")

    def rows():
        try:
            names = sorted(os.listdir(log))
        except FileNotFoundError:
            return []
        out = []
        for n in names:
            try:
                out.append(json.load(open(os.path.join(log, n), encoding="utf-8")))
            except (OSError, ValueError):
                pass
        return out

    released, t0, results, texts = False, time.time(), [], []
    turn = 1
    while time.time() - t0 < 600:
        if not released and any(r["label"] == "pre_lock" and r["cmd"] and r["cmd"].strip().endswith("cargo build") for r in rows()):
            time.sleep(HOLD_S)
            print("fake session releases:", repr(lock_call(exe, appdata, proj, "PostToolUse")))
            released = True
        try:
            e = q.get(timeout=0.5)
        except queue.Empty:
            if turn == 2 and any(r["label"] == "pre_all" and r["cmd"] == SLEEPER for r in rows()) and "interrupt sent" not in results:
                time.sleep(2)
                send({"type": "control_request", "request_id": "int1", "request": {"subtype": "interrupt"}})
                results.append("interrupt sent")
            continue
        if e is None:
            break
        if e.get("type") == "user":
            for b in e["message"].get("content", []):
                if isinstance(b, dict) and b.get("type") == "tool_result":
                    c = b.get("content")
                    c = c if isinstance(c, str) else " ".join(x.get("text", "") for x in c or [])
                    results.append(c[:200])
        if e.get("type") == "assistant":
            texts += [b["text"] for b in e["message"]["content"] if b.get("type") == "text"]
        if e.get("type") == "result":
            print(f"turn {turn} done: cost ${e.get('total_cost_usd', 0):.4f}")
            if turn == 1:
                turn = 2
                user(f"One more: use the PowerShell tool to run exactly this, no timeout option: {SLEEPER}")
            else:
                break
    p.stdin.close()
    try:
        p.wait(10)
    except subprocess.TimeoutExpired:
        p.kill()

    print("\n== tool results ==")
    for r in results:
        print(" -", r.replace("\n", " | ")[:200])
    print("\n== model text ==")
    for t in texts:
        print(" >", t.replace("\n", " | ")[:400])
    print("\n== hooks per call ==")
    by = {}
    for r in rows():
        by.setdefault(r.get("id"), []).append(r)
    for cid, rs in by.items():
        pre_cmd = next((r["cmd"] for r in rs if r.get("event") == "PreToolUse" and r.get("cmd")), None)
        post_cmds = {r["cmd"] for r in rs if r.get("event") != "PreToolUse" and r.get("cmd")}
        labels = sorted({r["label"] for r in rs})
        keys = next((r["keys"] for r in rs if r.get("keys")), [])
        inp = next((r["input"] for r in rs if "input" in r), {})
        extra = [f"{k}={r[k]}" for r in rs for k in ("is_interrupt", "error") if k in r][:2]
        print(f"* {pre_cmd!r}\n    labels: {labels}\n    keys: {keys} input: {inp}\n    post saw: {sorted(post_cmds)} {extra}")
        for r in rs:
            if r["label"].endswith("_out") and r.get("out"):
                print("    lock out:", r["out"][:300])
    with open(f"{appdata}/ccx/guard/log.jsonl", encoding="utf-8") as f:
        print("\n== guard log ==\n" + f.read())


if __name__ == "__main__":
    if sys.argv[1] == "probe":
        probe(*sys.argv[2:])
    else:
        run(sys.argv[2], sys.argv[3] if len(sys.argv) > 3 else "D:/ccx-target/debug/ccx.exe")
