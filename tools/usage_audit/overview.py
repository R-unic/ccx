"""Usage audit: ccx (sdk-cli) sessions vs plain Claude Code (claude-desktop / cli) sessions.

Reads ~/.claude/projects/**.jsonl. Usage per assistant message is de-duplicated by message.id (last line wins).
Weighted tokens: input 1, cache write 5m 1.25, cache write 1h 2, cache read 0.1, output 5 (relative to input price).
"""
import json, os, sys, glob, collections, statistics, re

ROOT = os.path.expanduser("~/.claude/projects")
SPLIT = "2026-12-06"
SINCE = sys.argv[1] if len(sys.argv) > 1 else "2026-11-22"


def weight(u):
    cc = u.get("cache_creation") or {}
    c1h = cc.get("ephemeral_1h_input_tokens", 0) or 0
    c5m = cc.get("ephemeral_5m_input_tokens", 0) or 0
    ccall = u.get("cache_creation_input_tokens", 0) or 0
    if c1h + c5m == 0:
        c5m = ccall
    return (u.get("input_tokens", 0) or 0) + 1.25 * c5m + 2 * c1h + 0.1 * (u.get("cache_read_input_tokens", 0) or 0) + 5 * (u.get("output_tokens", 0) or 0)


def is_prompt(o):
    if o.get("type") != "user" or o.get("isMeta") or o.get("isCompactSummary") or o.get("isSidechain"):
        return False
    c = (o.get("message") or {}).get("content")
    if isinstance(c, str):
        t = c
    elif isinstance(c, list):
        if any(b.get("type") == "tool_result" for b in c if isinstance(b, dict)):
            return False
        t = " ".join(b.get("text", "") for b in c if isinstance(b, dict) and b.get("type") == "text")
    else:
        return False
    t = t.strip()
    if not t or t.startswith("<local-command") or t.startswith("<command-") or t.startswith("[Request interrupted"):
        return False
    return True


def rlen(c):
    if isinstance(c, str):
        return len(c)
    if isinstance(c, list):
        return sum(len(b.get("text", "")) if b.get("type") == "text" else 1500 for b in c if isinstance(b, dict))
    return 0


def scan(path, s):
    msgs = {}
    tool_names = {}
    first_ctx = None
    for line in open(path, encoding="utf-8", errors="replace"):
        try:
            o = json.loads(line)
        except Exception:
            continue
        t = o.get("type")
        if t == "assistant":
            m = o.get("message") or {}
            u = m.get("usage")
            mid = m.get("id") or o.get("uuid")
            if u and mid:
                msgs[mid] = (m.get("model", "?"), u, o.get("isSidechain", False))
            for b in m.get("content") or []:
                if isinstance(b, dict) and b.get("type") == "tool_use":
                    name = b.get("name", "?")
                    if name == "Bash":
                        cmd = (b.get("input") or {}).get("command", "")
                        tool_names[b.get("id")] = ("Bash", cmd)
                    else:
                        tool_names[b.get("id")] = (name, None)
                    s["tool_calls"][name] += 1
        elif t == "user":
            if is_prompt(o):
                s["prompts"] += 1
            c = (o.get("message") or {}).get("content")
            if isinstance(c, list):
                for b in c:
                    if isinstance(b, dict) and b.get("type") == "tool_result":
                        name, cmd = tool_names.get(b.get("tool_use_id"), ("?", None))
                        n = rlen(b.get("content"))
                        s["result_chars"][name] += n
                        if b.get("is_error"):
                            s["tool_errors"][name] += 1
                        if cmd is not None:
                            w = cmd.strip().split()
                            key = w[0] if w else "?"
                            if key in ("cd",) and "&&" in cmd or ";" in cmd[:80] and key == "cd":
                                rest = re.split(r"&&|;", cmd, maxsplit=1)[-1].strip().split()
                                key = rest[0] if rest else key
                            if key in ("git", "cargo", "dotnet", "npm", "rtk") and len(w) > 1:
                                key += " " + w[1]
                            s["bash_chars"][key] += n
                            s["bash_calls"][key] += 1
        elif t == "system" and o.get("subtype") == "compact_boundary":
            s["compactions"] += 1
    for mid, (model, u, side) in msgs.items():
        k = "side" if side else "main"
        s[k + "_calls"] += 1
        s["by_model"][model] += weight(u)
        s["w_" + k] += weight(u)
        for f in ("input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens", "output_tokens"):
            s[f] += u.get(f, 0) or 0
        cc = u.get("cache_creation") or {}
        s["c1h"] += cc.get("ephemeral_1h_input_tokens", 0) or 0
        s["c5m"] += cc.get("ephemeral_5m_input_tokens", 0) or 0
        if not side:
            ctx = (u.get("input_tokens", 0) or 0) + (u.get("cache_creation_input_tokens", 0) or 0) + (u.get("cache_read_input_tokens", 0) or 0)
            s["ctx_samples"].append(ctx)
    return msgs


def new_stats():
    return {
        "prompts": 0, "main_calls": 0, "side_calls": 0, "w_main": 0.0, "w_side": 0.0, "compactions": 0,
        "input_tokens": 0, "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0, "output_tokens": 0,
        "c1h": 0, "c5m": 0, "by_model": collections.Counter(), "tool_calls": collections.Counter(),
        "result_chars": collections.Counter(), "tool_errors": collections.Counter(), "bash_chars": collections.Counter(),
        "bash_calls": collections.Counter(), "ctx_samples": [], "first_ctx": [], "sessions": 0, "projects": collections.Counter(),
        "sess_w": [],
    }


def session_meta(path):
    ep = ts = None
    first_ctx = None
    with open(path, encoding="utf-8", errors="replace") as f:
        for line in f:
            if ep is None and '"entrypoint"' in line:
                m = re.search(r'"entrypoint":"([^"]*)"', line)
                ep = m and m.group(1)
            if ts is None and '"timestamp"' in line:
                m = re.search(r'"timestamp":"([^"]*)"', line)
                ts = m and m.group(1)
            if first_ctx is None and '"type":"assistant"' in line and '"isSidechain":false' in line:
                try:
                    u = json.loads(line)["message"]["usage"]
                    first_ctx = u.get("input_tokens", 0) + u.get("cache_creation_input_tokens", 0) + u.get("cache_read_input_tokens", 0)
                except Exception:
                    pass
            if ep and ts and first_ctx is not None:
                break
    return ep, ts, first_ctx


def main():
    groups = collections.defaultdict(new_stats)
    for proj in os.listdir(ROOT):
        pdir = os.path.join(ROOT, proj)
        if not os.path.isdir(pdir):
            continue
        if os.environ.get("PROJ") and proj != os.environ["PROJ"]:
            continue
        temp = "Temp" in proj or "TEMP" in proj
        for path in glob.glob(os.path.join(pdir, "*.jsonl")):
            ep, ts, fc = session_meta(path)
            if not ts or ts < SINCE:
                continue
            if ep == "sdk-cli" and ts >= SPLIT:
                g = "ccx"
            elif ep in ("claude-desktop", "cli") and ts < SPLIT:
                g = "cc"
            elif ep in ("claude-desktop", "cli"):
                g = "cc-after"
            else:
                g = "sdk-before"
            if temp:
                g += "-temp"
            s = groups[g]
            before = s["w_main"] + s["w_side"]
            scan(path, s)
            sid = os.path.splitext(os.path.basename(path))[0]
            for sub in glob.glob(os.path.join(pdir, sid, "subagents", "*.jsonl")):
                sub_s = new_stats()
                msgs = scan(sub, sub_s)
                s["side_calls"] += sub_s["main_calls"] + sub_s["side_calls"]
                s["w_side"] += sub_s["w_main"] + sub_s["w_side"]
                for k in ("input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens", "output_tokens", "c1h", "c5m"):
                    s[k] += sub_s[k]
                s["by_model"].update(sub_s["by_model"])
                s["sub_tool_calls"] = s.get("sub_tool_calls", collections.Counter()) + sub_s["tool_calls"]
            s["sessions"] += 1
            s["projects"][proj[:60]] += 1
            if fc:
                s["first_ctx"].append(fc)
            s["sess_w"].append(s["w_main"] + s["w_side"] - before)
    for g in sorted(groups):
        s = groups[g]
        p = max(s["prompts"], 1)
        tot = s["w_main"] + s["w_side"]
        allin = s["input_tokens"] + s["cache_creation_input_tokens"] + s["cache_read_input_tokens"]
        print(f"=== {g}: {s['sessions']} sessions, {s['prompts']} prompts, {s['main_calls']} main calls, {s['side_calls']} subagent calls, {s['compactions']} compactions")
        print(f"  weighted total {tot/1e6:.2f}M  per prompt {tot/p/1e3:.1f}K  (subagents {s['w_side']/max(tot,1):.0%})")
        print(f"  calls/prompt {s['main_calls']/p:.1f}  tool calls/prompt {sum(s['tool_calls'].values())/p:.1f}")
        print(f"  tokens: in {s['input_tokens']/1e6:.2f}M  cwrite {s['cache_creation_input_tokens']/1e6:.2f}M (1h {s['c1h']/1e6:.2f}M, 5m {s['c5m']/1e6:.2f}M)  cread {s['cache_read_input_tokens']/1e6:.2f}M  out {s['output_tokens']/1e6:.2f}M")
        print(f"  cache hit {s['cache_read_input_tokens']/max(allin,1):.1%}  write share of weight {(1.25*s['c5m']+2*s['c1h'])/max(tot,1):.0%}  read share {0.1*s['cache_read_input_tokens']/max(tot,1):.0%}  output share {5*s['output_tokens']/max(tot,1):.0%}")
        if s["ctx_samples"]:
            cs = s["ctx_samples"]
            print(f"  context per call: median {statistics.median(cs)/1e3:.1f}K mean {statistics.mean(cs)/1e3:.1f}K")
        if s["first_ctx"]:
            print(f"  first-call context (baseline): median {statistics.median(s['first_ctx'])/1e3:.1f}K")
        if s["sess_w"]:
            print(f"  weight per session median {statistics.median(s['sess_w'])/1e3:.0f}K")
        print("  models:", ", ".join(f"{m} {w/max(tot,1):.0%}" for m, w in s["by_model"].most_common(4)))
        print("  projects:", ", ".join(f"{k[-30:]} {v}" for k, v in s["projects"].most_common(5)))
        tc = s["tool_calls"]
        rc = s["result_chars"]
        print("  tool        calls/prompt  result KB/prompt  avg chars  err%")
        for name, n in tc.most_common(10):
            print(f"   {name[:22]:22} {n/p:6.2f} {rc[name]/p/1e3:8.1f} {rc[name]/max(n,1):9.0f} {s['tool_errors'][name]/max(n,1):5.0%}")
        print("  bash prefix   calls   KB total  avg chars")
        for k, n in s["bash_chars"].most_common(10):
            print(f"   {k[:20]:20} {s['bash_calls'][k]:6} {n/1e3:8.0f} {n/max(s['bash_calls'][k],1):8.0f}")
        if s.get("sub_tool_calls"):
            print("  subagent tools:", dict(s["sub_tool_calls"].most_common(6)))
        print()


main()
