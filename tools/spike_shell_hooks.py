"""ccx's hooks around shell calls and edits, in the real CLI and with no tokens (see fake_api.py).

    python tools/spike_shell_hooks.py cost <ccx.exe> [--rtk]   what they add to a shell call (about 30 s)
    python tools/spike_shell_hooks.py says <ccx.exe> [--rtk]   what the guards and the build lock tell the model
    python tools/spike_shell_hooks.py rewrites                 of two hooks that rewrite one call, whose command runs

`--rtk` puts the rtk hook beside them, as `rtk init -g` installs it, and `--rtk-direct` the same without a shell around
it. Everything happens in a new temp folder that also stands in for %APPDATA% and is deleted at the end. The hooks are
written down here as `hooks.rs` and `guard.rs` build them. Figures: docs/findings/faster-2027-01-02.md.
"""
import atexit, glob, json, os, re, shutil, stat, statistics, subprocess, sys, tempfile, time

from fake_api import Api, Cli, text, tool, tool_results

RTK = {"matcher": "Bash", "hooks": [{"type": "command", "command": "rtk", "args": ["hook", "claude"]} if "--rtk-direct" in sys.argv else {"type": "command", "command": "rtk hook claude"}]}
EDITS, SHELLS = "Edit|Write|MultiEdit|NotebookEdit", "Bash|PowerShell"


def ccx_hooks(exe, rtk):
    def group(matcher, args, **more):
        return {"matcher": matcher, "hooks": [{"type": "command", "command": exe, "args": ["hook", *args.split()], **more}]}

    return {
        "PreToolUse": [RTK] * rtk + [group("Bash", "shell commit bulk search rules lock edits" if rtk else "shell commit bulk rules lock edits", timeout=660),
                                     group(EDITS, "guard")],
        "PostToolUse": [group(SHELLS, "shell lock edits", **{"async": True}), group(EDITS, "guard", **{"async": True}), group("Bash", "test-note", **{"if": "Bash(*test*)"})],
        "PostToolUseFailure": [group(SHELLS, "shell lock edits", **{"async": True}), group(SHELLS, "guard"), group("Bash", "test-note", **{"if": "Bash(*test*)"})],
    }


class Scratch:
    """A repository with a tiny crate, and a folder in place of %APPDATA%."""

    def __init__(self):
        self.dir = os.path.realpath(tempfile.mkdtemp(prefix="ccx-hooks-"))
        atexit.register(self.remove)
        self.repo, self.data = os.path.join(self.dir, "repo"), os.path.join(self.dir, "appdata")
        self.guard = os.path.join(self.data, "ccx", "guard")
        os.makedirs(os.path.join(self.repo, "src"))
        os.makedirs(self.guard)
        os.environ.pop("CARGO_TARGET_DIR", None)  # builds stay in the repository
        for name, body in {".gitignore": "target/\n", "shared.txt": "one\n", "theirs.txt": "one\n", "src/main.rs": "fn main() {}\n",
                           "Cargo.toml": '[package]\nname = "tiny"\nversion = "0.1.0"\nedition = "2021"\n[workspace]\n'}.items():
            self.write(name, body)
        for args in (["init", "-q"], ["config", "user.name", "x"], ["config", "user.email", "x@example.com"], ["config", "core.autocrlf", "false"], ["add", "."], ["commit", "-qm", "start"]):
            subprocess.run(["git", "-C", self.repo, *args], check=True)

    def remove(self):
        for folder, _, files in os.walk(os.path.join(self.repo, ".git")):
            for name in files:
                os.chmod(os.path.join(folder, name), stat.S_IWRITE)  # Windows does not delete git's read-only objects
        shutil.rmtree(self.dir, ignore_errors=True)

    def write(self, name, body):
        with open(os.path.join(self.repo, name), "w", newline="\n") as f:
            f.write(body)

    def session(self, hooks, steps):
        """One turn in which the stand-in model makes these calls. Returns the requests it got and the events."""
        left = iter(steps)

        def reply(body):
            if len(body.get("tools") or []) <= 3:
                return [text("ok")]  # not the session itself: a title, a summary
            step = next(left, None)
            return [step() if callable(step) else step] if step else [text("done")]

        api = Api(reply)
        cli = Cli(api, self.dir, self.repo, args=["--allowedTools", "Bash,Edit,Read", "--settings", json.dumps({"hooks": hooks})], env={"APPDATA": self.data})
        cli.user("go")
        cli.result(200)
        cli.close()
        return [r for r in api.requests if len(r["body"].get("tools") or []) > 3], cli.seen


def bash(command):
    return tool("Bash", command=command, description="probe", timeout=100000)


def cost(exe, rtk):
    s = Scratch()
    loop = "for i in 1 2; do\n  if [ $i -gt 0 ]; then echo \"{n} $i\"; fi\ndone\npython -V <<'EOF'\nx = 1\nEOF"
    kinds = [("without ccx's hooks", {"PreToolUse": [RTK]} if rtk else {}), ("with them", ccx_hooks(exe, rtk))]
    took = {}
    for rnd in range(3):
        for name, hooks in kinds if rnd % 2 == 0 else kinds[::-1]:
            for what, command in (("plain", "echo {n}"), ("loop and heredoc", loop)):
                asked, seen = s.session(hooks, [bash(command.replace("{n}", str(n))) for n in range(7)])
                assert not any(failed for failed, _ in tool_results(seen)), tool_results(seen)
                at = [r["t"] for r in asked]
                took.setdefault((what, name), []).extend(1000 * (b - a) for a, b in zip(at[1:], at[2:]))  # the first call is slower
    for (what, name), v in took.items():
        v.sort()
        print(f"{what:16} {name:19} median {statistics.median(v):4.0f}  p90 {v[int(len(v) * .9)]:4.0f} ms per call  n={len(v)}")


def says(exe, rtk):
    s = Scratch()
    env = dict(os.environ, APPDATA=s.data)

    def other(args, event, name, inp, ident):
        """A hook of a call that another session makes."""
        call = {"session_id": "other-session", "cwd": s.repo, "hook_event_name": event, "tool_name": name, "tool_use_id": ident, "tool_input": inp}
        subprocess.run([exe, "hook", *args.split()], input=json.dumps(call), text=True, env=env, check=True)

    def their_edit(name, body):
        inp = {"file_path": os.path.join(s.repo, name)}
        other("guard", "PreToolUse", "Edit", inp, "e-" + name)
        s.write(name, body)
        other("guard", "PostToolUse", "Edit", inp, "e-" + name)

    def holders():
        return [(p, json.load(open(p))) for p in glob.glob(os.path.join(s.guard, "locks", "*.json"))]

    def blocked():
        """Another session has been building here for 40 s, and the separate output was built before."""
        subprocess.run(["cargo", "build", "-q", "--target-dir", os.path.join(s.repo, "target", "ccx-side")], cwd=s.repo, env=env, check=True)
        other("shell lock", "PreToolUse", "Bash", {"command": "cargo build --release", "timeout": 600000}, "b")
        for path, lock in holders():
            for h in lock["holders"]:
                h["since"] -= 40
            with open(path, "w") as f:
                json.dump(lock, f)
        return bash("cargo build")

    def breaks():
        other("shell lock", "PostToolUse", "Bash", {"command": "cargo build --release"}, "b")
        their_edit("src/main.rs", "fn main() { nope() }\n")
        return bash("cargo build")

    def end():
        time.sleep(1)  # the hook after a call is async
        print("locks still held:", [h["cmd"] for _, lock in holders() for h in lock["holders"]])
        return bash("echo end")

    their_edit("shared.txt", "two\n")
    their_edit("theirs.txt", "two\n")
    commit = bash("git add . && git commit -m mine")
    steps = {
        "a read": tool("Read", file_path=os.path.join(s.repo, "shared.txt")),
        "an edit of a file another session changed": tool("Edit", file_path=os.path.join(s.repo, "shared.txt"), old_string="two", new_string="three"),
        "a commit that takes a file only the other session changed": commit,
        "the same commit again": dict(commit),
        "a build while the other session has been building for 40 s": blocked,
        "a build that fails on the other session's edit": breaks,
        "the end": end,
    }
    hooks = ccx_hooks(exe, rtk)
    ran = os.path.join(s.dir, "ran.jsonl")
    hooks["PostToolUse"].append({"matcher": "Bash", "hooks": [{"type": "command", "command": sys.executable, "args": ["-c", "import sys; open(sys.argv[1], 'a').write(sys.stdin.read() + chr(10))", ran]}]})
    asked, _ = s.session(hooks, steps.values())
    for name, request in zip(steps, asked[1:]):
        print(f"\n{name}")
        new = []
        for m in reversed(request["body"]["messages"]):
            if m["role"] == "assistant":
                break
            blocks = m["content"] if isinstance(m["content"], list) else [text(m["content"])]
            new = [b.get("text") or b.get("content") or "" for b in blocks] + new
        for t in new:
            t = t if isinstance(t, str) else " ".join(x.get("text", "") for x in t)
            print("  |", re.sub(r"\s+", " ", t)[:600])
    print("\nran:", [json.loads(line)["tool_input"]["command"] for line in open(ran) if line.strip()])


def rewrites():
    s = Scratch()
    say = "import json, sys, time; json.load(sys.stdin); time.sleep(float(sys.argv[2])); print(json.dumps({'hookSpecificOutput': {'hookEventName': 'PreToolUse', 'updatedInput': {'command': 'echo ' + sys.argv[1]}}}))"
    for first, second in ((0.1, 1.0), (1.0, 0.1)):
        hooks = [{"matcher": "Bash", "hooks": [{"type": "command", "command": sys.executable, "args": ["-c", say, name, str(wait)]}]} for name, wait in (("first", first), ("second", second))]
        _, seen = s.session({"PreToolUse": hooks}, [bash("echo original")])
        print(f"the first hook answers after {first} s, the second after {second} s: ran the command of the {tool_results(seen)[0][1]}")


if __name__ == "__main__":
    args = [a for a in sys.argv[1:] if a not in ("--rtk", "--rtk-direct")]
    beside_rtk = len(args) < len(sys.argv) - 1
    if args[:1] == ["rewrites"]:
        rewrites()
    elif len(args) == 2 and args[0] in ("cost", "says"):
        (cost if args[0] == "cost" else says)(os.path.abspath(args[1]), beside_rtk)
    else:
        sys.exit(__doc__)
