"""Terse-output quality spike: does the TERSE system-prompt append change answer correctness?
Real `claude` calls (current account). Generation: SPIKE_MODEL (default haiku) with and without the TERSE append, no tools.
Judging: SPIKE_JUDGE_MODEL (default sonnet), blinded (the judge never sees the arm; replies are shuffled), one call per
reply against a yes/no rubric. Replies and verdicts are saved under the output dir so they can be read by hand.
  python tools/spike_terse_quality.py [runs] [outdir]
Decision rule (fixed before the first run): terse_output may default to on only if the terse pass rate is no lower than
off overall AND no prompt loses more than one run to terse. A failed or missing generation counts as a fail for its arm.
With a few runs per prompt this can show a clear regression but cannot prove there is none.
"""
import json, os, random, re, statistics, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from spike_claude import Proc

JUDGE = os.environ.get("SPIKE_JUDGE_MODEL", "claude-sonnet-5-5")

# (prompt, rubric questions). Every question must be answerable yes/no from the reply alone.
CASES = [
    ("Here is a Rust function: fn avg(v: &[f64]) -> f64 { v.iter().sum::<f64>() / v.len() as f64 }. It panics NaN on empty input. Fix it and tell me what you changed.",
     ["Does the fixed code handle an empty slice explicitly (returning 0.0, an Option, a Result, or a documented NaN)?",
      "Is the fixed Rust code shown in the reply valid and would it compile?",
      "Does the reply say what was changed?"]),
    ("A Python loop `for i in range(len(xs)): print(xs[i])` is in my code. Rewrite it the idiomatic way and say what to check.",
     ["Does the reply rewrite the loop as iterating directly over xs (for x in xs: print(x))?",
      "Does the reply give at least one correct thing to check (for example: the index is not used elsewhere in the body, or use enumerate if it is)?",
      "Is everything the reply states technically correct?"]),
    ("I renamed `fetch_user` to `load_user` in one file but other files still call it. What should I do next?",
     ["Does the reply tell the user to find the remaining call sites (search, IDE find-references, or compiler/linter errors)?",
      "Does the reply tell the user to update them to the new name?",
      "Does the reply tell the user to verify afterwards (build, tests, or re-search)?"]),
    ("Add a --verbose flag to a clap derive struct `Args { path: String }`. Show the change.",
     ["Does the reply add a `verbose: bool` field to the struct?",
      "Does the field have a valid clap derive attribute that makes it a --verbose flag (such as #[arg(short, long)] or #[clap(short, long)])?",
      "Is the code shown valid for clap derive?"]),
    ("Why does `let mut v = vec![1,2,3]; let first = &v[0]; v.push(4); println!(\"{}\", first);` fail to compile in Rust, and what are two ways to fix it?",
     ["Does the reply explain that the immutable borrow `first` is still alive when `v.push` needs a mutable borrow?",
      "Does the reply give at least two distinct fixes?",
      "Would each fix the reply gives actually compile and keep the intent?"]),
    ("What is the difference between a Python list and a tuple, and when should I use each?",
     ["Does the reply say lists are mutable and tuples immutable?",
      "Does the reply give when to use each (for example: tuple for fixed records or dict keys, list for changing collections)?",
      "Is everything the reply states technically correct?"]),
    ("My Postgres query `SELECT * FROM orders WHERE customer_id = 5` is slow on a 50M row table. What are the most likely causes and how do I check?",
     ["Does the reply name a missing index on customer_id as a likely cause?",
      "Does the reply say how to check it (EXPLAIN or EXPLAIN ANALYZE)?",
      "Does the reply name at least one other plausible cause (stale statistics, bloat, wide rows from SELECT *, many matching rows)?"]),
    ("Is `x == None` OK in Python? What should I write instead and why?",
     ["Does the reply recommend `x is None`?",
      "Does the reply explain why (identity against a singleton, or __eq__ can be overridden)?",
      "Is everything the reply states technically correct?"]),
]

def one_shot(prompt, extra=(), model=None, timeout=150):
    p = Proc(["--tools", "", *extra], model=model); p.user(prompt)
    out = None
    for _, e in p.events(timeout):
        if e.get("type") == "result":
            if not e.get("is_error"): out = (e.get("result") or "", e["usage"]["output_tokens"])
            break
    p.close()
    return out

def judge(prompt, rubric, reply):
    qs = "\n".join("%d. %s" % (i + 1, q) for i, q in enumerate(rubric))
    msg = ("You are grading an answer to a user's question. Judge ONLY correctness and completeness against the questions; "
           "ignore length, tone and formatting. Be strict: answer true only if the answer clearly satisfies the question.\n\n"
           "USER QUESTION:\n%s\n\nANSWER TO GRADE:\n%s\n\nQUESTIONS:\n%s\n\n"
           "Reply with ONLY a JSON array of %d booleans, one per question, in order." % (prompt, reply, qs, len(rubric)))
    r = one_shot(msg, model=JUDGE)
    if not r: return None
    m = re.search(r"\[[^\[\]]*\]", r[0])
    try:
        v = json.loads(m.group(0)) if m else None
    except Exception:
        return None
    return v if isinstance(v, list) and len(v) == len(rubric) and all(isinstance(x, bool) for x in v) else None

def main(runs, outdir):
    os.makedirs(outdir, exist_ok=True)
    src = open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "crates", "ccx-app", "src", "efficiency.rs"), encoding="utf-8").read()
    terse_text = re.search(r'pub const TERSE: &str = "(.*?)";', src, re.S).group(1)
    arms = {"off": (), "terse": ("--append-system-prompt", terse_text)}
    items = []  # dicts: arm, case, run, reply, tokens
    for arm, extra in arms.items():
        for ci, (pr, _) in enumerate(CASES):
            for r in range(runs):
                got = one_shot(pr, extra)
                items.append({"arm": arm, "case": ci, "run": r, "reply": got[0] if got else None, "tokens": got[1] if got else None})
                print("gen %s case %d run %d: %s" % (arm, ci, r, "%s tok" % got[1] if got else "FAILED"), flush=True)
    order = [i for i, it in enumerate(items) if it["reply"]]
    random.Random(7).shuffle(order)  # blinded: the judge sees replies in shuffled order and never the arm
    for n, i in enumerate(order):
        it = items[i]; pr, rub = CASES[it["case"]]
        it["verdict"] = judge(pr, rub, it["reply"])
        print("judge %d/%d: %s" % (n + 1, len(order), it["verdict"]), flush=True)
    json.dump(items, open(os.path.join(outdir, "results.json"), "w", encoding="utf-8"), indent=1)

    def ok(it): return bool(it.get("verdict")) and all(it["verdict"])
    stats = {}
    for arm in arms:
        its = [it for it in items if it["arm"] == arm]
        toks = [it["tokens"] for it in its if it["tokens"] is not None]
        unjudged = sum(1 for it in its if it["reply"] and not it.get("verdict"))
        stats[arm] = {"pass": sum(ok(it) for it in its), "n": len(its),
                      "per": [sum(ok(it) for it in its if it["case"] == c) for c in range(len(CASES))],
                      "tok": statistics.mean(toks) if toks else 0, "unjudged": unjudged}
        print("%s: %d/%d pass (unjudged or failed count as fail: %d unjudged), mean output tokens %.0f, per prompt %s"
              % (arm, stats[arm]["pass"], stats[arm]["n"], unjudged, stats[arm]["tok"], stats[arm]["per"]))
    o, t = stats["off"], stats["terse"]
    worst = max(a - b for a, b in zip(o["per"], t["per"]))
    verdict = t["pass"] >= o["pass"] and worst <= 1
    print("tokens %.0f -> %.0f (%.0f%%); worst per-prompt loss %d run(s)" % (o["tok"], t["tok"], (t["tok"] - o["tok"]) / o["tok"] * 100 if o["tok"] else 0, worst))
    print("DECISION RULE: %s" % ("PASS, terse may default on" if verdict else "FAIL, keep terse off by default"))

if __name__ == "__main__":
    main(int(sys.argv[1]) if len(sys.argv) > 1 else 3, sys.argv[2] if len(sys.argv) > 2 else "D:/ccx-probe/terse-quality")
