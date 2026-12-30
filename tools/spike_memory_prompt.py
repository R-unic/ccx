"""Why a write to Claude's own memory asks in a `cswap run --share-history` session, and what stops it.

Usage: python tools/spike_memory_prompt.py SCRATCH [layouts]

The real `claude` CLI against `fake_api` (no account, no tokens). The config dir is made to look like a pinned one:
SCRATCH/<case>/home/.claude-swap-backup/sessions/2-x/projects is a junction to SCRATCH/<case>/home/.claude/projects,
which is what `--share-history` does. The scripted model reads the memory path from its system prompt and writes there.
"""
import _winapi, json, os, re, subprocess, sys, threading

import fake_api


def run(scratch, case, shared, mode="acceptEdits", settings=None, args=(), live=False):
    root = os.path.join(scratch, case)
    home = os.path.join(root, "home")
    cwd = os.path.join(root, "repo")
    real = os.path.join(home, ".claude", "projects")
    cfg = os.path.join(home, ".claude-swap-backup", "sessions", "2-x")
    for d in (cwd, real, cfg):
        os.makedirs(d, exist_ok=True)
    subprocess.run(["git", "init", "-q", cwd], check=True)
    link = os.path.join(cfg, "projects")
    if shared and not os.path.exists(link):
        _winapi.CreateJunction(real, link)
    seen = {}
    applied = threading.Event()

    def reply(body):
        if live:
            applied.wait(20)  # the setting is in before the model asks for the write
        if seen.get("sent"):
            return [fake_api.text("done")]
        system = json.dumps(body.get("system", "")) + json.dumps(body.get("messages", ""))
        m = re.search(r"memory system at `([^`]+)`", system) or re.search(r"([A-Za-z]:(?:\\\\|/)[^`\"]*?(?:\\\\|/)memory(?:\\\\|/))", system)
        if not m:
            seen["none"] = True
            return [fake_api.text("no memory path")]
        seen["sent"] = True
        seen["dir"] = m.group(1).replace("\\\\", "\\")
        return [fake_api.tool("Write", file_path=os.path.join(seen["dir"], "note.md"), content="x")]

    api = fake_api.Api(reply)
    extra = []
    if settings:
        memory_real = os.path.join(real, re.sub(r"[^A-Za-z0-9]", "-", os.path.realpath(cwd)), "memory")
        extra = ["--settings", json.dumps(settings(memory_real))]
    cli = fake_api.Cli(api, root, cwd, args=[*extra, *args], mode=mode, env={"CLAUDE_CONFIG_DIR": cfg, "USERPROFILE": home, "HOME": home})
    cli.user("remember x")
    if live:
        # What ccx does: take the folder the CLI itself reports, follow the junction, and set it on the live process.
        init = cli.until(lambda e: e.get("type") == "system" and e.get("subtype") == "init", 60)
        reported = init["memory_paths"]["auto"]
        cli.send({"type": "control_request", "request_id": "m1", "request": {"subtype": "apply_flag_settings", "settings": {"autoMemoryDirectory": os.path.realpath(reported)}}})
        cli.until(lambda e: e.get("type") == "control_response" and e["response"].get("request_id") == "m1", 30)
        print(f"{'':28} init reported {reported[len(scratch):]}")
        applied.set()
    asked = None
    while True:
        e = cli.until(lambda e: fake_api.is_ask(e) or e.get("type") == "result", 60)
        if not e or e.get("type") == "result":
            break
        asked = e["request"]
        cli.answer(e, {"behavior": "deny", "message": "no"})
    cli.close()
    api.server.shutdown()
    wrote = os.path.exists(os.path.join(seen.get("dir", root), "note.md"))
    print(f"{case:28} mode={mode:12} asked={'yes' if asked else 'no ':3} wrote={wrote}  memory={seen.get('dir', '(none)')[len(scratch):]}")
    if asked:
        print(f"{'':28} {asked.get('decision_reason_type')}: {asked.get('decision_reason', '')[:200]} classifier_approvable={asked.get('classifier_approvable')}")
    if not seen.get("dir"):
        print("".join(cli.errors)[-800:])


def fixed(memory_real):
    return {"autoMemoryDirectory": memory_real}


def allow(memory_real):
    p = "//" + memory_real.replace("\\", "/").replace(":", "", 1)
    return {"permissions": {"allow": [f"Edit({p}/**)", f"Write({p}/**)"]}}


def layouts(scratch):
    """Which folder's name the CLI gives the memory folder, by where the session starts."""
    root = os.path.join(scratch, "layouts")
    cfg = os.path.join(root, "cfg")
    repo = os.path.join(root, "My_repo.v2 (é)")
    os.makedirs(cfg, exist_ok=True)

    def git(*a, cwd=repo):
        subprocess.run(["git", "-c", "user.name=x", "-c", "user.email=x@example.invalid", "-c", "protocol.file.allow=always", *a], cwd=cwd, check=True, capture_output=True)

    lib = os.path.join(root, "lib")
    for d in (repo, lib):
        os.makedirs(os.path.join(d, "sub"), exist_ok=True)
        git("init", "-q", cwd=d)
        git("commit", "-q", "--allow-empty", "-m", "x", cwd=d)
    git("worktree", "add", "-q", os.path.join(repo, ".claude", "worktrees", "w1"))
    git("worktree", "add", "-q", os.path.join(root, "beside"))
    git("submodule", "add", "-q", lib, "vendored")
    plain = os.path.join(root, "plain folder")
    long = os.path.join(root, "n" * 80, "m" * 80)
    for d in (os.path.join(plain, "sub"), long):
        os.makedirs(d, exist_ok=True)
    cases = {
        "repository": repo,
        "subfolder": os.path.join(repo, "sub"),
        "worktree under .claude": os.path.join(repo, ".claude", "worktrees", "w1"),
        "worktree elsewhere": os.path.join(root, "beside"),
        "submodule": os.path.join(repo, "vendored"),
        "not a repository": os.path.join(plain, "sub"),
        "long path": long,
    }
    for name, cwd in cases.items():
        api = fake_api.Api(lambda body: [fake_api.text("ok")])
        cli = fake_api.Cli(api, root, cwd, env={"CLAUDE_CONFIG_DIR": cfg})
        cli.user("hi")
        init = cli.until(lambda e: e.get("type") == "system" and e.get("subtype") == "init", 60)
        cli.close()
        api.server.shutdown()
        path = ((init or {}).get("memory_paths") or {}).get("auto", "(none)")
        print(f"{name:24} cwd={cwd[len(root):]!r}\n{'':24} memory={path[len(cfg):]!r}")


if __name__ == "__main__":
    scratch = os.path.realpath(sys.argv[1])
    if sys.argv[2:] == ["layouts"]:
        layouts(scratch)
        sys.exit()
    for mode in ("acceptEdits", "default"):
        run(scratch, f"own-projects-{mode}", False, mode)
        run(scratch, f"shared-{mode}", True, mode)
    run(scratch, "shared-autoMemoryDirectory", True, settings=fixed)
    run(scratch, "shared-allow-rule", True, settings=allow)
    run(scratch, "shared-live-setting", True, live=True)
    run(scratch, "shared-live-setting-default", True, "default", live=True)
