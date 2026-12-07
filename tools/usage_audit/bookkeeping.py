"""API calls whose only tool uses are bookkeeping (task list / plan) tools: each is a whole extra round trip."""
import json, os, glob, sys, collections

ROOT = os.path.expanduser("~/.claude/projects")
BOOK = {"TaskCreate", "TaskUpdate", "TaskList", "TaskGet", "TodoWrite", "mcp__ccd_turn__update_plan", "update_plan", "mcp__ccd_turn__wrap_up"}
for proj in sys.argv[1:]:
    for g in ("cc", "ccx"):
        calls = only = 0
        w_only = 0.0
        prompts = 0
        for p in glob.glob(os.path.join(ROOT, proj, "*.jsonl")):
            L = []
            for l in open(p, encoding="utf-8", errors="replace"):
                try:
                    L.append(json.loads(l))
                except Exception:
                    pass
            ep = next((o.get("entrypoint") for o in L if o.get("entrypoint")), None)
            ts = next((o.get("timestamp") for o in L if o.get("timestamp")), "")
            if ts < "2026-11-22":
                continue
            gg = "ccx" if ep == "sdk-cli" and ts >= "2026-12-06" else ("cc" if ep in ("claude-desktop", "cli") and ts < "2026-12-06" else None)
            if gg != g:
                continue
            msgs = collections.OrderedDict()
            for o in L:
                if o.get("type") == "assistant" and not o.get("isSidechain"):
                    m = o["message"]
                    msgs.setdefault(m.get("id"), {"tools": [], "usage": None, "text": False})
                    e = msgs[m.get("id")]
                    e["usage"] = m.get("usage") or e["usage"]
                    for b in m.get("content") or []:
                        if isinstance(b, dict) and b.get("type") == "tool_use":
                            e["tools"].append(b.get("name"))
                        if isinstance(b, dict) and b.get("type") == "text" and b.get("text", "").strip():
                            e["text"] = True
            for e in msgs.values():
                calls += 1
                if e["tools"] and all(t in BOOK for t in e["tools"]):
                    only += 1
                    u = e["usage"] or {}
                    # the round trip it adds: the next call re-reads the context, plus this call's output
                    w_only += 0.1 * (u.get("cache_read_input_tokens", 0) + u.get("cache_creation_input_tokens", 0)) + 5 * u.get("output_tokens", 0)
        print(f"{proj[-20:]} {g}: {calls} calls, bookkeeping-only {only} ({only/max(calls,1):.1%}), est. extra weight {w_only/1e6:.2f}M")
