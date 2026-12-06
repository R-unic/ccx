"""S-V4 gate: replay real prompts with and without efficiency::TERSE, then judge answers blind and pairwise.
Read-only tools (Read, Grep, Glob) in this repo, so nothing is edited. Real tokens: 2 arms x prompts x runs, plus one judge call per pair.
  python tools/s_v4_gate.py [runs]      env S4_MODEL (default haiku) answers, S4_JUDGE (default sonnet) judges
user_correction itself cannot be replayed (it needs the user's next message), so quality is a blind LLM judge on the answer.
"""
import json, subprocess, sys, os, re, random, statistics
from concurrent.futures import ThreadPoolExecutor
ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
MODEL = os.environ.get("S4_MODEL", "claude-haiku-5-5"); JUDGE = os.environ.get("S4_JUDGE", "claude-sonnet-5-5")
TERSE = re.search(r'pub const TERSE: &str = "(.*?)";', open(os.path.join(ROOT, "crates/ccx-app/src/efficiency.rs"), encoding="utf-8").read(), re.S).group(1)

def run(prompt, extra, model, cwd, tools=True):
    cmd = ["claude", "-p", "--output-format", "json", "--model", model, "--no-session-persistence", *extra]
    cmd += ["--allowedTools", "Read,Grep,Glob", "--max-turns", "12"] if tools else ["--tools", ""]
    r = subprocess.run(cmd, input=prompt, capture_output=True, text=True, cwd=cwd, timeout=600, encoding="utf-8")
    try: return json.loads(r.stdout)
    except Exception: return {"is_error": True, "result": r.stdout[-200:] + r.stderr[-200:]}

def judge(prompt, a, b):
    q = ("You compare two assistant answers to the same request. Judge ONLY usefulness to the user: correctness, whether anything the user needs to "
         "verify, decide or act on is missing, and whether failures or uncertainty are reported. Brevity is neither good nor bad by itself.\n\n"
         "REQUEST:\n%s\n\nANSWER A:\n%s\n\nANSWER B:\n%s\n\nReply with exactly one line: A, B or TIE." % (prompt, a, b))
    r = run(q, [], JUDGE, os.environ.get("TEMP", "/tmp"), tools=False)
    m = re.search(r"\b(A|B|TIE)\b", (r.get("result") or "").strip()[:20])
    return m.group(1) if m else None

def main(runs):
    prompts = json.load(open(os.path.join(ROOT, "tools/s_v4_prompts.json"), encoding="utf-8"))
    jobs = [(i, arm, k) for i in range(len(prompts)) for arm in ("off", "terse") for k in range(runs)]
    def go(j):
        i, arm, k = j
        return j, run(prompts[i], ["--append-system-prompt", TERSE] if arm == "terse" else [], MODEL, ROOT)
    with ThreadPoolExecutor(4) as ex: res = dict(ex.map(go, jobs))
    ok = {j: r for j, r in res.items() if not r.get("is_error") and r.get("result")}
    tok = {a: [r["usage"]["output_tokens"] for j, r in ok.items() if j[1] == a] for a in ("off", "terse")}
    ms = {a: [r.get("duration_ms", 0) / 1000 for j, r in ok.items() if j[1] == a] for a in ("off", "terse")}
    for a in tok: print("%-5s n=%d output tokens mean %.0f median %.0f, wall mean %.1fs" % (a, len(tok[a]), statistics.mean(tok[a]), statistics.median(tok[a]), statistics.mean(ms[a])))
    rng = random.Random(3); pairs = [(i, k) for i in range(len(prompts)) for k in range(runs) if (i, "off", k) in ok and (i, "terse", k) in ok]
    def jj(p):
        i, k = p; flip = rng.random() < .5; o, t = ok[(i, "off", k)]["result"], ok[(i, "terse", k)]["result"]
        v = judge(prompts[i], t if flip else o, o if flip else t)
        return None if v is None else "TIE" if v == "TIE" else ("terse" if (v == "A") == flip else "off")
    verdicts = [jj(p) for p in pairs]
    w = {x: verdicts.count(x) for x in ("terse", "off", "TIE", None)}
    print("judge (blind, %d pairs): terse better %d, off better %d, tie %d, unparsed %d" % (len(pairs), w["terse"], w["off"], w["TIE"], w[None]))
    json.dump({"tok": tok, "verdicts": verdicts, "pairs": pairs}, open(os.path.join(ROOT, "tools/s_v4_result.json"), "w"))

if __name__ == "__main__": main(int(sys.argv[1]) if len(sys.argv) > 1 else 1)
