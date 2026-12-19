//! A stand-in for `codex app-server` (JSON-RPC over stdio), started as `mock-claude app-server`.
//!
//! One thread, one turn at a time. A turn's text picks the behaviour: containing `approve`, it asks for approval of a
//! command and answers with what was decided; containing `wait`, it streams and waits for `turn/interrupt` (or ends with "steered" on `turn/steer`); anything else
//! answers `pong`; containing `patch`, it reports one file change. `MOCK_CLAUDE_RESPONSES_LOG` receives every approval reply
//! the client sends, and `MOCK_CLAUDE_TURNS_LOG` the params of every `turn/start`, one JSON object per line.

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

pub fn run() {
    let mut lines = std::io::stdin().lock().lines().map_while(Result::ok).filter_map(|l| serde_json::from_str::<Value>(l.trim_start_matches('\u{feff}')).ok());
    let mut thread = String::from("mock-thread");
    let mut turns = 0u32;
    while let Some(msg) = lines.next() {
        let (id, p) = (msg["id"].clone(), &msg["params"]);
        match msg["method"].as_str() {
            Some("initialize") => send(json!({"id": id, "result": {"userAgent": "mock-codex", "codexHome": "<home>"}})),
            Some("model/list") => send(json!({"id": id, "result": {"data": [{"id": "gpt-mock", "model": "gpt-mock", "displayName": "GPT Mock", "description": "The mock's model", "hidden": false, "isDefault": true}], "nextCursor": null}})),
            Some(m @ ("thread/start" | "thread/resume")) => {
                if m == "thread/resume" {
                    thread = p["threadId"].as_str().unwrap_or("mock-thread").to_owned();
                }
                send(json!({"id": id, "result": {"thread": {"id": thread}}}));
                notify("thread/started", json!({"thread": {"id": thread, "cwd": p["cwd"], "model": p["model"].as_str().unwrap_or("gpt-mock"), "cliVersion": "mock"}}));
            }
            Some("thread/list") => {
                let cwd = p["cwd"].as_str().unwrap_or("C:\\mock").to_owned();
                let t = |id: &str, preview: &str, at: u64, parent: Value| json!({"id": id, "name": null, "preview": preview, "cwd": cwd, "createdAt": at, "updatedAt": at, "model": "gpt-mock", "parentThreadId": parent});
                // Page 2 (cursor "page2") holds one more thread; a search term keeps the previews that contain it.
                let (data, next) = if p["cursor"].as_str() == Some("page2") {
                    (vec![t("older-thread", "oldest question", 500, Value::Null)], Value::Null)
                } else {
                    (vec![t("old-thread", "earlier question", 1000, Value::Null), t("sub-thread", "a sub-agent", 900, json!("old-thread"))], Value::String("page2".into()))
                };
                let term = p["searchTerm"].as_str().unwrap_or("");
                let data: Vec<Value> = data.into_iter().filter(|d| d["preview"].as_str().unwrap_or("").contains(term)).collect();
                send(json!({"id": id, "result": {"data": data, "nextCursor": next}}));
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
                if let Ok(path) = std::env::var("MOCK_CLAUDE_TURNS_LOG") {
                    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                        let _ = writeln!(f, "{p}");
                    }
                }
                send(json!({"id": id, "result": {"turn": {"id": turn}}}));
                notify("turn/started", json!({"threadId": thread, "turn": {"id": turn, "status": "inProgress"}}));
                let status = if text.contains("approve") {
                    approval_turn(&mut lines, &turn);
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
                notify("thread/tokenUsage/updated", json!({"tokenUsage": {"total": {"inputTokens": 100 * turns, "cachedInputTokens": 40 * turns, "outputTokens": 5 * turns}, "last": {"inputTokens": 100}, "modelContextWindow": 1000}}));
                notify("turn/completed", json!({"threadId": thread, "turn": {"id": turn, "status": status, "durationMs": 7}}));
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

/// Ask to run a command, wait for the client's answer and say what it was.
fn approval_turn(lines: &mut impl Iterator<Item = Value>, turn: &str) {
    send(json!({"id": 900, "method": "item/commandExecution/requestApproval", "params": {"itemId": "cmd1", "turnId": turn, "command": "echo hi", "cwd": ".", "availableDecisions": ["accept", "acceptForSession", "decline", "cancel"]}}));
    for msg in lines {
        if msg["id"] == 900 && msg.get("method").is_none() {
            if let Ok(p) = std::env::var("MOCK_CLAUDE_RESPONSES_LOG") {
                if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
                    let _ = writeln!(f, "{msg}");
                }
            }
            let accepted = msg["result"]["decision"].as_str().is_some_and(|d| d.starts_with("accept"));
            reply("m1", if accepted { "approved" } else { "declined" });
            return;
        }
    }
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
            if let Ok(p) = std::env::var("MOCK_CLAUDE_RESPONSES_LOG") {
                if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
                    let _ = writeln!(f, "{}", msg["params"]);
                }
            }
            send(json!({"id": msg["id"], "result": {"turnId": msg["params"]["expectedTurnId"]}}));
            reply("steer1", "steered");
            return "completed";
        }
    }
    "interrupted"
}
