//! Text for tool rows and permission buttons, and facts read from tool results.

use serde_json::Value;

/// What a tool call does to Claude's auto-memory (files under `.claude/**/memory/`), for a visible "Memory saved" row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryOp {
    Saved,
    Updated,
    Deleted,
}

impl MemoryOp {
    /// Row title, in the past tense once the call is done.
    pub fn label(self, index: bool) -> &'static str {
        match (self, index) {
            (Self::Saved, true) => "Memory index saved",
            (Self::Updated, true) => "Memory index updated",
            (Self::Deleted, true) => "Memory index deleted",
            (Self::Saved, false) => "Memory saved",
            (Self::Updated, false) => "Memory updated",
            (Self::Deleted, false) => "Memory deleted",
        }
    }
}

fn in_memory_dir(path: &str) -> bool {
    let p = path.replace('\\', "/").to_lowercase();
    p.contains("/.claude/") && p.contains("/memory/")
}

/// Classify a tool call as a memory write: Write/Edit/MultiEdit on a memory file, or a Bash `rm`/`del` of one.
/// Returns the operation and the memory file's path (or the command for deletes).
pub fn memory_op(name: &str, input: Option<&Value>) -> Option<(MemoryOp, String)> {
    let v = input?;
    match name {
        "Write" | "Edit" | "MultiEdit" => {
            let path = v.get("file_path").and_then(Value::as_str).filter(|p| in_memory_dir(p))?;
            Some((if name == "Write" { MemoryOp::Saved } else { MemoryOp::Updated }, path.to_owned()))
        }
        "Bash" | "PowerShell" => {
            let c = v.get("command").and_then(Value::as_str)?;
            let first = c.split_whitespace().next()?.to_lowercase();
            let removes = matches!(first.as_str(), "rm" | "del" | "remove-item" | "ri" | "erase");
            (removes && in_memory_dir(c)).then(|| (MemoryOp::Deleted, c.to_owned()))
        }
        _ => None,
    }
}

/// Short name of a memory file for the row ("commit-after-tests" for `.../commit-after-tests.md`); deletes show the command.
pub fn memory_title(op: MemoryOp, target: &str) -> (bool, String) {
    if op == MemoryOp::Deleted {
        let f = target.split_whitespace().last().unwrap_or(target).trim_matches(['"', '\'']);
        return (f.to_lowercase().ends_with("memory.md"), stem(f));
    }
    (target.to_lowercase().ends_with("memory.md"), stem(target))
}

fn stem(p: &str) -> String {
    let f = p.rsplit(['/', '\\']).next().unwrap_or(p);
    f.strip_suffix(".md").unwrap_or(f).to_owned()
}

/// One-line description of a tool call for the collapsed row.
pub fn summarize(name: &str, input: Option<&Value>) -> String {
    let Some(v) = input else { return String::new() };
    let pick = |keys: &[&str]| keys.iter().find_map(|k| v.get(*k).and_then(Value::as_str)).map(str::to_owned);
    let s = match name {
        "Bash" | "PowerShell" => pick(&["command"]),
        "Read" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => pick(&["file_path", "notebook_path"]),
        "Grep" | "Glob" => pick(&["pattern"]),
        "WebFetch" => pick(&["url"]),
        "WebSearch" => pick(&["query"]),
        "Task" | "Agent" => pick(&["description"]),
        "SendMessage" | "mcp__ccx-peers__send_message" => pick(&["to"]).map(|to| {
            // A reply goes to the sender's pipe address, which means nothing to a person.
            let to = if to.starts_with("uds:") { "the sender".to_owned() } else { to };
            match v.get("message").or(v.get("text")).and_then(Value::as_str).and_then(|m| m.trim().lines().next()) {
                Some(first) => format!("to {to}: {first}"),
                None => format!("to {to}: tell me when it is idle"),
            }
        }),
        "ListAgents" => Some("other sessions and agents".to_owned()),
        // The plan's title, without its markdown heading mark.
        "ExitPlanMode" => pick(&["plan"]).map(|p| p.trim_start().trim_start_matches('#').trim_start().to_owned()),
        _ => None,
    }
    .or_else(|| v.as_object().and_then(|o| o.values().find_map(|x| x.as_str().map(str::to_owned))))
    .unwrap_or_default();
    let s = s.lines().next().unwrap_or("").to_owned();
    if s.chars().count() > 120 {
        let mut t: String = s.chars().take(119).collect();
        t.push('…');
        t
    } else {
        s
    }
}

/// Suggestions we are willing to forward when the user picks "allow for this session". Anything that would switch to
/// `bypassPermissions` is dropped: no click path may skip permissions (hard rule 5).
pub fn usable_suggestions(raw: &[Value]) -> Vec<Value> {
    raw.iter().filter(|v| !(v["type"] == "setMode" && v["mode"] == "bypassPermissions")).cloned().collect()
}

/// The permission mode a suggestion switches to, if it is a `setMode` one.
pub fn suggestion_mode(v: &Value) -> Option<&str> {
    (v["type"] == "setMode").then(|| v["mode"].as_str()).flatten()
}

/// The one of Codex's choices (see `ccx_proto::codex::suggestions`) that lasts for `scope`: `session` or `always`.
pub fn codex_choice<'a>(sugg: &'a [Value], scope: &str) -> Option<&'a Value> {
    sugg.iter().find(|v| v["type"] == "codex" && v["scope"] == scope)
}

/// Button text for a set of suggestions, so the user sees exactly what "for this session" will change.
pub fn suggestions_label(sugg: &[Value]) -> String {
    // Codex names its own choices, and each is a button of its own.
    if let Some(l) = sugg.first().filter(|v| v["type"] == "codex").and_then(|v| v["label"].as_str()) {
        return l.to_owned();
    }
    let mut parts: Vec<String> = Vec::new();
    for v in sugg {
        match v["type"].as_str().unwrap_or("") {
            "setMode" => parts.push(match v["mode"].as_str().unwrap_or("") {
                "acceptEdits" => "accept edits".to_owned(),
                "plan" => "plan mode".to_owned(),
                m => format!("{m} mode"),
            }),
            "addRules" | "replaceRules" => {
                let rules: Vec<String> = v["rules"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(|r| match r["ruleContent"].as_str() {
                                Some(c) => format!("{}({c})", r["toolName"].as_str().unwrap_or("?")),
                                None => r["toolName"].as_str().unwrap_or("?").to_owned(),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                if !rules.is_empty() {
                    parts.push(rules.join(", "));
                }
            }
            "addDirectories" => {
                let n = v["directories"].as_array().map_or(0, Vec::len);
                parts.push(format!("{n} folder{}", if n == 1 { "" } else { "s" }));
            }
            other => parts.push(other.to_owned()),
        }
    }
    if parts.is_empty() { "Allow for this session".to_owned() } else { format!("Allow for this session: {}", parts.join(", ")) }
}

/// Task id and output file from a "running in background" tool result, if it is one.
pub fn background_output(text: &str) -> Option<(String, String)> {
    let id = text.split("with ID: ").nth(1)?;
    let id: String = id.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').collect();
    let rest = text.split("written to: ").nth(1)?;
    let path = match rest.find(".output") {
        Some(i) => &rest[..i + ".output".len()],
        None => rest.lines().next().unwrap_or(rest).split(". ").next().unwrap_or(rest).trim_end_matches('.'),
    };
    let path = path.trim();
    (!id.is_empty() && !path.is_empty()).then(|| (id, path.to_owned()))
}

#[cfg(test)]
mod memory_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn memory_files_are_recognised() {
        let w = json!({"file_path": r"C:\Users\a\.claude\projects\p\memory\foo-bar.md"});
        let (op, t) = memory_op("Write", Some(&w)).unwrap();
        assert_eq!(op, MemoryOp::Saved);
        assert_eq!(memory_title(op, &t), (false, "foo-bar".into()));
        let e = json!({"file_path": "/h/.claude/projects/p/memory/MEMORY.md"});
        let (op, t) = memory_op("Edit", Some(&e)).unwrap();
        assert_eq!((op, memory_title(op, &t).0), (MemoryOp::Updated, true));
        let d = json!({"command": "rm /h/.claude/projects/p/memory/old.md"});
        let (op, t) = memory_op("Bash", Some(&d)).unwrap();
        assert_eq!((op, memory_title(op, &t).1.as_str()), (MemoryOp::Deleted, "old"));
        assert!(memory_op("Write", Some(&json!({"file_path": "/src/memory/x.rs"}))).is_none());
    }
}
