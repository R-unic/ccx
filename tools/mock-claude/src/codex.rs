//! A stand-in for `codex app-server` (JSON-RPC over stdio), started as `mock-claude app-server`.
//!
//! One thread, one turn at a time. A turn's text picks the behaviour: containing `approve`, it asks for approval of a
//! command and answers with what was decided; `wait`, it streams and waits for `turn/interrupt` (or ends with "steered" on
//! `turn/steer`); `patch`, it reports one file change; `question`, it asks one without waiting (with `wait` too, the turn
//! goes on beside it); `form`, it asks one and waits; `unknown`, it sends a request no client knows; `limit`, it fails on a used-up plan; `checklist`, it writes one.
//! In plan mode any other text gets a plan. Anything else is answered `pong`. `MOCK_CLAUDE_RESPONSES_LOG` receives every
//! reply the client sends to a request, and `MOCK_CLAUDE_TURNS_LOG` the params of every `turn/start`, one JSON object per
//! line. `MOCK_CLAUDE_THREADS_LOG` gets `{"method", "params"}` of every request that opens, copies, compacts or reviews one.

use serde_json::{json, Value};
use std::io::{BufRead, Write};

fn send(v: Value) {
    let mut o = std::io::stdout().lock();
    let _ = writeln!(o, "{v}");
    let _ = o.flush();
}

fn notify(method: &str, params: Value) {
    send(json!({"method": method, "params": params}));
}

fn log(var: &str, v: &Value) {
    if let Ok(path) = std::env::var(var) {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(f, "{v}");
        }
    }
}

fn log_request(msg: &Value) {
    log("MOCK_CLAUDE_THREADS_LOG", &json!({"method": msg["method"], "params": msg["params"], "home": std::env::var("CODEX_HOME").ok()}));
}

/// A `mock-stderr` file in `CODEX_HOME` asks for that many bytes of log noise first, as a chatty Codex writes.
fn noise() {
    let asked = std::env::var_os("CODEX_HOME").and_then(|h| std::fs::read_to_string(std::path::Path::new(&h).join("mock-stderr")).ok());
    if let Some(bytes) = asked.and_then(|s| s.trim().parse::<usize>().ok()) {
        let line = "warning: mock log noise\n";
        eprint!("{}", line.repeat(bytes / line.len() + 1));
    }
}

pub fn run() {
    noise();
    let mut lines = std::io::stdin().lock().lines().map_while(Result::ok).filter_map(|l| serde_json::from_str::<Value>(l.trim_start_matches('\u{feff}')).ok());
    let mut thread = String::from("mock-thread");
    let mut refusals = 0;
    let mut model = String::from("gpt-mock");
    let mut plan = false;
    let mut turns = 0u32;
    while let Some(msg) = lines.next() {
        let (id, p) = (msg["id"].clone(), &msg["params"]);
        match msg["method"].as_str() {
            Some("initialize") => send(json!({"id": id, "result": {"userAgent": "mock-codex", "codexHome": "<home>"}})),
            Some("model/list") => send(json!({"id": id, "result": {"data": [{"id": "gpt-mock", "model": "gpt-mock", "displayName": "GPT Mock", "description": "The mock's model", "hidden": false, "isDefault": true,
                "defaultReasoningEffort": "medium", "supportedReasoningEfforts": [{"reasoningEffort": "low", "description": "Quick answers, light reasoning"}, {"reasoningEffort": "medium", "description": "Balances speed and depth"}, {"reasoningEffort": "high", "description": "Deeper reasoning for hard problems"}]}], "nextCursor": null}})),
            Some(m @ ("thread/start" | "thread/resume" | "thread/fork")) => {
                log_request(&msg);
                let from = p["threadId"].as_str().unwrap_or("mock-thread");
                if from == "busy-thread" {
                    send(json!({"id": id, "error": {"code": -32600, "message": "thread busy-thread already has an active writer"}}));
                    continue;
                }
                if m == "thread/resume" {
                    thread = from.to_owned();
                } else if m == "thread/fork" {
                    thread = format!("{from}-copy");
                }
                if let Some(m) = p["model"].as_str() {
                    model = m.to_owned();
                }
                let t = json!({"id": thread, "cwd": p["cwd"], "model": model, "cliVersion": "mock", "forkedFromId": if m == "thread/fork" { json!(from) } else { Value::Null }});
                send(json!({"id": id, "result": {"thread": t, "model": model, "cwd": p["cwd"], "approvalPolicy": p["approvalPolicy"], "sandbox": p["sandbox"]}}));
                notify("thread/started", json!({"thread": t}));
            }
            Some("skills/list") => send(json!({"id": id, "result": {"data": [{"cwd": p["cwds"][0], "skills": [{"name": "audit", "description": "Check the project", "path": "C:/mock/skills/audit/SKILL.md", "scope": "user", "enabled": true}], "errors": []}]}})),
            Some("mcpServerStatus/list") => send(json!({"id": id, "result": {"data": [{"name": "docs", "authStatus": "unsupported", "toolsError": null, "pluginId": null, "tools": {}}], "nextCursor": null}})),
            Some("thread/search") => {
                let term = p["searchTerm"].as_str().unwrap_or("");
                let hit = json!({"snippet": "an earlier answer about parsers", "thread": {"id": "old-thread", "name": null, "preview": "earlier question", "cwd": "C:\\mock", "createdAt": 1000, "updatedAt": 1000, "model": "gpt-mock", "parentThreadId": null}});
                send(json!({"id": id, "result": {"data": if hit["snippet"].as_str().unwrap_or("").contains(term) { vec![hit] } else { vec![] }, "nextCursor": null}}));
            }
            Some("account/read") => send(json!({"id": id, "result": {"account": {"type": "chatgpt", "email": "mock@example.com", "planType": "plus"}, "requiresOpenaiAuth": true}})),
            Some("account/rateLimits/read") => send(json!({"id": id, "result": {"rateLimits": {"primary": {"usedPercent": 12, "windowDurationMins": 300, "resetsAt": 1_900_000_000u64}, "secondary": {"usedPercent": 34, "windowDurationMins": 10080, "resetsAt": 1_900_000_000u64}, "planType": "plus"}}})),
            Some("thread/compact/start") => {
                log_request(&msg);
                turns += 1;
                let turn = format!("turn-{turns}");
                send(json!({"id": id, "result": {}}));
                notify("turn/started", json!({"threadId": thread, "turn": {"id": turn, "status": "inProgress"}}));
                notify("item/started", json!({"threadId": thread, "item": {"id": "cc1", "type": "contextCompaction"}}));
                notify("thread/tokenUsage/updated", json!({"threadId": thread, "tokenUsage": {"total": {"inputTokens": 100}, "last": {"inputTokens": 0, "totalTokens": 30}, "modelContextWindow": 1000}}));
                notify("item/completed", json!({"threadId": thread, "item": {"id": "cc1", "type": "contextCompaction"}}));
                notify("turn/completed", json!({"threadId": thread, "turn": {"id": turn, "status": "completed", "durationMs": 7}}));
            }
            Some("review/start") => {
                log_request(&msg);
                turns += 1;
                let turn = format!("turn-{turns}");
                send(json!({"id": id, "result": {"turn": {"id": turn}, "reviewThreadId": thread}}));
                notify("turn/started", json!({"threadId": thread, "turn": {"id": turn, "status": "inProgress"}}));
                reply("rv1", "No findings.");
                notify("turn/completed", json!({"threadId": thread, "turn": {"id": turn, "status": "completed", "durationMs": 7}}));
            }
            Some("thread/list") => {
                // Asked for several folders, the last thread is one that ran in the last of them (a separate copy).
                let copy = p["cwd"].as_array().and_then(|a| a.last()).cloned();
                let cwd = p["cwd"].as_str().or(p["cwd"][0].as_str()).unwrap_or("C:\\mock").to_owned();
                // Recent times, so a screenshot's sidebar shows ages such as "2h" (order is all the tests read).
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
                let t = |id: &str, preview: &str, at: u64, parent: Value| json!({"id": id, "name": null, "preview": preview, "cwd": cwd, "createdAt": at, "updatedAt": at, "model": "gpt-mock", "parentThreadId": parent});
                // Page 2 (cursor "page2") holds one more thread; a search term keeps the previews that contain it.
                let (data, next) = if p["cursor"].as_str() == Some("page2") {
                    (vec![t("older-thread", "oldest question", now - 3 * 86_400, Value::Null)], Value::Null)
                } else {
                    (vec![t("old-thread", "earlier question", now - 7_200, Value::Null), t("sub-thread", "a sub-agent", now - 7_300, json!("old-thread"))], Value::String("page2".into()))
                };
                let mut data = data;
                if let Some(c) = copy {
                    let mut own = t("copy-thread", "asked in a copy", now - 3_600, Value::Null);
                    own["cwd"] = c;
                    data.push(own);
                }
                let term = p["searchTerm"].as_str().unwrap_or("");
                let data: Vec<Value> = data.into_iter().filter(|d| d["preview"].as_str().unwrap_or("").contains(term)).collect();
                send(json!({"id": id, "result": {"data": data, "nextCursor": next}}));
            }
            Some("thread/archive") => {
                log_request(&msg);
                // Its session was just closed: Codex refuses until that process is gone.
                if p["threadId"] == "closing-thread" && refusals < 2 {
                    refusals += 1;
                    send(json!({"id": id, "error": {"code": -32600, "message": "thread closing-thread already has an active writer"}}));
                    continue;
                }
                send(json!({"id": id, "result": {}}));
            }
            Some("thread/read") => {
                let tid = p["threadId"].as_str().unwrap_or("");
                let items = json!([
                    {"type": "userMessage", "id": "u1", "content": [{"type": "text", "text": "earlier question"}]},
                    {"type": "commandExecution", "id": "c1", "command": "echo hi", "status": "completed", "exitCode": 0, "aggregatedOutput": "hi\n"},
                    {"type": "agentMessage", "id": "a1", "text": "earlier answer"}
                ]);
                send(json!({"id": id, "result": {"thread": {"id": tid, "turns": [{"id": "t1", "items": items}]}}}));
            }
            Some("turn/start") => {
                turns += 1;
                let turn = format!("turn-{turns}");
                let text = p["input"].as_array().and_then(|a| a.iter().find_map(|i| i["text"].as_str())).unwrap_or("").to_owned();
                log("MOCK_CLAUDE_TURNS_LOG", p);
                if let Some(m) = p["collaborationMode"]["mode"].as_str() {
                    plan = m == "plan";
                }
                send(json!({"id": id, "result": {"turn": {"id": turn}}}));
                notify("turn/started", json!({"threadId": thread, "turn": {"id": turn, "status": "inProgress"}}));
                let mut error = Value::Null;
                let status = if text.contains("approve") {
                    if approval_turn(&mut lines, &turn) { "completed" } else { "interrupted" }
                } else if text.contains("question") {
                    let q = json!({"id": "q1", "type": "agentMessage", "text": "Tabs or spaces?\n- Tabs\n- Spaces", "delivery": "async", "questions": [{"title": "Tabs or spaces?", "options": ["Tabs", "Spaces"]}]});
                    notify("item/started", json!({"item": q}));
                    notify("item/completed", json!({"item": q}));
                    // "a question, then wait": the turn goes on beside it.
                    if text.contains("wait") { wait_for_interrupt(&mut lines) } else { "completed" }
                } else if text.contains("form") {
                    let q = json!([{"id": "style", "header": "Style", "question": "Tabs or spaces?", "options": [{"label": "Tabs", "description": ""}, {"label": "Spaces", "description": ""}]}]);
                    send(json!({"id": 901, "method": "item/tool/requestUserInput", "params": {"itemId": "ask1", "turnId": turn, "questions": q}}));
                    let given = await_reply(&mut lines, 901)["result"]["answers"]["style"]["answers"][0].as_str().unwrap_or("nothing").to_owned();
                    reply("m1", &format!("you picked {given}"));
                    "completed"
                } else if text.contains("unknown") {
                    send(json!({"id": 902, "method": "attestation/generate", "params": {}}));
                    let refused = !await_reply(&mut lines, 902)["error"].is_null();
                    reply("m1", if refused { "refused" } else { "served" });
                    "completed"
                } else if text.contains("limit") {
                    error = json!({"message": "You've reached your usage limit.", "codexErrorInfo": "usageLimitExceeded"});
                    "failed"
                } else if text.contains("checklist") {
                    notify("turn/plan/updated", json!({"threadId": thread, "turnId": turn, "plan": [{"step": "Read the code", "status": "completed"}, {"step": "Change it", "status": "inProgress"}]}));
                    reply("m1", "listed");
                    "completed"
                } else if plan {
                    let item = json!({"id": format!("plan-{turns}"), "type": "plan", "text": "# The plan\n\n1. Change it"});
                    notify("item/started", json!({"item": item}));
                    notify("item/completed", json!({"item": item}));
                    "completed"
                } else if text.contains("patch") {
                    let item = |status: &str| json!({"id": "fc1", "type": "fileChange", "status": status, "changes": [{"path": "src/a.rs", "kind": {"type": "update", "move_path": null}, "diff": "@@ -1 +1 @@\n-old\n+new\n"}]});
                    notify("item/started", json!({"item": item("inProgress")}));
                    notify("item/completed", json!({"item": item("completed")}));
                    "completed"
                } else if text.contains("wait") {
                    notify("item/started", json!({"item": {"id": "w1", "type": "agentMessage"}}));
                    notify("item/agentMessage/delta", json!({"itemId": "w1", "delta": "working"}));
                    wait_for_interrupt(&mut lines)
                } else {
                    reply("m1", "pong");
                    "completed"
                };
                notify("thread/tokenUsage/updated", json!({"tokenUsage": {"total": {"inputTokens": 100 * turns, "cachedInputTokens": 40 * turns, "outputTokens": 5 * turns}, "last": {"inputTokens": 100, "cachedInputTokens": 40, "outputTokens": 5}, "modelContextWindow": 1000}}));
                notify("turn/completed", json!({"threadId": thread, "turn": {"id": turn, "status": status, "error": error, "durationMs": 7}}));
            }
            _ => {}
        }
    }
}

fn reply(item: &str, text: &str) {
    notify("item/started", json!({"item": {"id": item, "type": "agentMessage"}}));
    notify("item/agentMessage/delta", json!({"itemId": item, "delta": text}));
    notify("item/completed", json!({"item": {"id": item, "type": "agentMessage", "text": text}}));
}

/// The client's reply to our request `id`, logged.
fn await_reply(lines: &mut impl Iterator<Item = Value>, id: u64) -> Value {
    let reply = lines.find(|m| m["id"] == id && m.get("method").is_none()).unwrap_or_default();
    log("MOCK_CLAUDE_RESPONSES_LOG", &reply);
    reply
}

/// Ask to run a command and wait for the client's answer. `false` when it was declined, which ends the turn as
/// interrupted, as the real server does.
fn approval_turn(lines: &mut impl Iterator<Item = Value>, turn: &str) -> bool {
    let rule = json!({"acceptWithExecpolicyAmendment": {"execpolicy_amendment": ["echo", "hi"]}});
    let item = |status: &str| json!({"id": "cmd1", "type": "commandExecution", "command": "echo hi", "status": status, "exitCode": if status == "completed" { json!(0) } else { Value::Null }, "aggregatedOutput": "hi\n"});
    notify("item/started", json!({"item": item("inProgress")}));
    send(json!({"id": 900, "method": "item/commandExecution/requestApproval", "params": {"itemId": "cmd1", "turnId": turn, "command": "echo hi", "cwd": ".", "availableDecisions": ["accept", "acceptForSession", rule, "decline", "cancel"]}}));
    let d = await_reply(lines, 900)["result"]["decision"].clone();
    let accepted = d.is_object() || d.as_str().is_some_and(|d| d.starts_with("accept"));
    notify("item/completed", json!({"item": item(if accepted { "completed" } else { "declined" })}));
    if accepted {
        reply("m1", "approved");
    }
    accepted
}

/// Block until `turn/interrupt`, answer it, and report the turn as interrupted.
fn wait_for_interrupt(lines: &mut impl Iterator<Item = Value>) -> &'static str {
    for msg in lines {
        if msg["method"] == "turn/interrupt" {
            send(json!({"id": msg["id"], "result": {}}));
            return "interrupted";
        }
        // A steer joins the turn: log its params (to the responses log), answer it and let the turn finish.
        if msg["method"] == "turn/steer" {
            log("MOCK_CLAUDE_RESPONSES_LOG", &msg["params"]);
            send(json!({"id": msg["id"], "result": {"turnId": msg["params"]["expectedTurnId"]}}));
            reply("steer1", "steered");
            return "completed";
        }
    }
    "interrupted"
}
