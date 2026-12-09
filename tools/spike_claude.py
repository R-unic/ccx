"""Spikes S-V1 (detach a running Bash call) and S-V2 (Enter-to-first-token, cold against pre-warmed), V2.3 tokens/second.
Real `claude`, tiny prompts on haiku, a few hundred tokens in total.
  python tools/spike_claude.py ttft [runs]      S-V2
  python tools/spike_claude.py detach           S-V1
  python tools/spike_claude.py fast [runs]      V2.3 (output tokens per API second, fast mode off then on)
  python tools/spike_claude.py terse [runs]     V2.1 (output tokens per reply, with and without the TERSE append; no tools)
"""
import json, subprocess, sys, time, threading, queue, os, statistics, tempfile

MODEL = os.environ.get("SPIKE_MODEL", "claude-haiku-5-5")

class Proc:
    def __init__(self, extra=()):
        self.t0 = time.perf_counter()
        self.p = subprocess.Popen(["claude", "-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose",
                                   "--include-partial-messages", "--model", MODEL, "--no-session-persistence", *extra],
                                  stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, bufsize=1,
                                  cwd=tempfile.gettempdir())
        self.q = queue.Queue()
        threading.Thread(target=self._rd, daemon=True).start()
    def _rd(self):
        for l in self.p.stdout:
            try: self.q.put((time.perf_counter(), json.loads(l)))
            except Exception: pass
        self.q.put((time.perf_counter(), None))
    def send(self, o): self.p.stdin.write(json.dumps(o) + "\n"); self.p.stdin.flush()
    def user(self, text): self.send({"type": "user", "message": {"role": "user", "content": [{"type": "text", "text": text}]}})
    def events(self, timeout=90):
        end = time.perf_counter() + timeout
        while time.perf_counter() < end:
            try: t, e = self.q.get(timeout=1)
            except queue.Empty: continue
            if e is None: return
            yield t, e
    def close(self):
        try: self.p.stdin.close(); self.p.wait(5)
        except Exception: self.p.kill()

def is_text_delta(e):
    return e.get("type") == "stream_event" and e["event"].get("type") == "content_block_delta" and e["event"]["delta"].get("type") == "text_delta"

def ttft(runs):
    cold, warm, spawn_init = [], [], []
    for _ in range(runs):
        p = Proc(); t_send = time.perf_counter(); p.user("Reply with the single word ok.")
        for t, e in p.events():
            if is_text_delta(e): cold.append(t - t_send); break
        p.close()
        p = Proc(); p.send({"type": "control_request", "request_id": "i1", "request": {"subtype": "initialize"}})
        for t, e in p.events():
            if e.get("type") == "control_response": spawn_init.append(t - p.t0); break
        t_send = time.perf_counter(); p.user("Reply with the single word ok.")
        for t, e in p.events():
            if is_text_delta(e): warm.append(t - t_send); break
        p.close()
    f = lambda a: "median %.2fs  (%s)" % (statistics.median(a), " ".join("%.2f" % x for x in a)) if a else "none"
    print("spawn to initialize reply:", f(spawn_init))
    print("Enter to first token, cold process (spawn then send at once):", f(cold))
    print("Enter to first token, pre-warmed process (initialized, idle):", f(warm))
    if cold and warm: print("saving from pre-warming: %.0f ms (plan: drop V3.1 if under 300 ms)" % ((statistics.median(cold) - statistics.median(warm)) * 1000))

def detach():
    p = Proc(["--allowedTools", "Bash(ping:*)"])  # only `ping` is pre-approved, nothing else can run
    p.user("Run exactly this one Bash command and nothing else, then say done: tail -f spike.log")
    t_tool = None; tool_id = None; t_bg = None; t_result = None; t_turn_end = None; sent = False
    for t, e in p.events(150):
        ty = e.get("type")
        if ty == "control_request" and e["request"].get("subtype") == "can_use_tool":
            cmd = (e["request"].get("input") or {}).get("command", "")
            ok = e["request"]["tool_name"] == "Bash" and cmd.startswith("tail -f spike.log") and not any(c in cmd for c in ";&|`$<>")
            r = {"behavior": "allow", "updatedInput": e["request"]["input"]} if ok else {"behavior": "deny", "message": "not part of the spike"}
            p.send({"type": "control_response", "response": {"subtype": "success", "request_id": e["request_id"], "response": r}}); print("%.1fs permission %s: %s" % (t - p.t0, r["behavior"], cmd[:60])); continue
        if ty == "assistant":
            for b in e["message"]["content"]:
                if b.get("type") == "tool_use" and b["name"] == "Bash" and t_tool is None: t_tool, tool_id = t, b["id"]; print("%.1fs Bash tool_use" % (t - p.t0))
        if t_tool and not sent and t - t_tool > 6:
            p.send({"type": "control_request", "request_id": "bg1", "request": {"subtype": "background_tasks", "tool_use_id": tool_id}}); sent = True; t_bg = t; print("%.1fs sent background_tasks" % (t - p.t0))
        if ty == "control_response": print("%.1fs control_response %s" % (t - p.t0, json.dumps(e)[:300]))
        if ty == "user" and "tool_result" in json.dumps(e):
            t_result = t_result or t; print("%.1fs tool_result: %s" % (t - p.t0, json.dumps(e)[:400]))
        if ty == "result": t_turn_end = t; print("%.1fs result turn ended (%s)" % (t - p.t0, e.get("subtype"))); break
    if t_bg and t_result: print("tool_result arrived %.1fs after background request; turn ended %.1fs after it" % (t_result - t_bg, (t_turn_end or 0) - t_bg))
    p.close()

def fast(runs):
    for state in (False, True):
        tps = []
        for _ in range(runs):
            p = Proc(["--settings", json.dumps({"fastMode": state}), "--effort", "low"])
            p.user("Write a 250 word description of how a bicycle works. No preamble.")
            for t, e in p.events():
                if e.get("type") == "result":
                    u = e["usage"]["output_tokens"]; ms = e.get("duration_api_ms", 0)
                    print("fastMode=%s state=%s why=%s out=%d api_ms=%d err=%s %s" % (state, e.get("fast_mode_state"), e.get("fast_mode_disabled_reason"), u, ms, e.get("is_error"), (e.get("result") or "")[:80] if e.get("is_error") else ""))
                    if ms and u >= 100 and not e.get("is_error"): tps.append(u / (ms / 1000))
                    break
            p.close()
        print("fastMode=%s tokens/s: %s" % (state, " ".join("%.0f" % x for x in tps) or "none"))

TERSE_PROMPTS = [
    "Here is a Rust function: fn avg(v: &[f64]) -> f64 { v.iter().sum::<f64>() / v.len() as f64 }. It panics NaN on empty input. Fix it and tell me what you changed.",
    "A Python loop `for i in range(len(xs)): print(xs[i])` is in my code. Rewrite it the idiomatic way and say what to check.",
    "I renamed `fetch_user` to `load_user` in one file but other files still call it. What should I do next?",
    "Add a --verbose flag to a clap derive struct `Args { path: String }`. Show the change.",
]

# Per prompt, regexes that must all match the reply: a rough check that the fix itself survives shortening.
TERSE_CHECKS = [
    [r"is_empty\(\)|len\(\)\s*==\s*0|== 0", r"fn avg"],
    [r"for \w+ in (&)?xs", r"enumerate|index|mutat|len"],
    [r"grep|rg\b|search|find|references|rename|refactor", r"compile|cargo|build|test|check|lint"],
    [r"verbose:\s*bool", r"#\[(arg|clap)\([^\]]*(short|long)"],
]

def terse(runs):
    import re
    src = open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "crates", "ccx-app", "src", "efficiency.rs"), encoding="utf-8").read()
    body = re.search(r'pub const TERSE: &str = "(.*?)";', src, re.S).group(1)
    text = body
    res = {}
    for label, extra in (("off", ()), ("terse", ("--append-system-prompt", text))):
        outs = []; passed = []
        for i, pr in enumerate(TERSE_PROMPTS):
            for _ in range(runs):
                p = Proc(["--tools", "", *extra]); p.user(pr)
                for t, e in p.events():
                    if e.get("type") == "result":
                        if not e.get("is_error"):
                            outs.append(e["usage"]["output_tokens"])
                            passed.append((i, all(re.search(c, e.get("result") or "", re.I | re.S) for c in TERSE_CHECKS[i])))
                        break
                p.close()
        res[label] = outs
        print("%s: n=%d median %s mean %.0f  (%s)" % (label, len(outs), statistics.median(outs) if outs else "-", statistics.mean(outs) if outs else 0, " ".join(map(str, outs))))
        print("%s quality (keyword checks): %d/%d pass; per prompt %s" % (label, sum(ok for _, ok in passed), len(passed),
              " ".join("%d:%d/%d" % (i, sum(ok for j, ok in passed if j == i), sum(1 for j, _ in passed if j == i)) for i in range(len(TERSE_PROMPTS)))))
    if res["off"] and res["terse"]:
        a, b = statistics.mean(res["off"]), statistics.mean(res["terse"])
        print("output tokens: %.0f -> %.0f (%.0f%% change). Quality (user_correction) is NOT measured here." % (a, b, (b - a) / a * 100))

if __name__ == "__main__":
    c = sys.argv[1]; n = int(sys.argv[2]) if len(sys.argv) > 2 else 3
    {"ttft": lambda: ttft(n), "detach": detach, "fast": lambda: fast(n), "terse": lambda: terse(n)}[c]()
