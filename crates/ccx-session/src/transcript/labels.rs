//! Text for tool rows and permission buttons, and facts read from tool results.

use serde_json::Value;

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

/// Button text for a set of suggestions, so the user sees exactly what "for this session" will change.
pub fn suggestions_label(sugg: &[Value]) -> String {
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
