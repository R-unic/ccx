//! Effort steering (docs/11-speed-plan.md V2.2): a one-line suggestion in the effort picker, from the last few turns.
//!
//! Advice only. Nothing here changes the effort; the user picks a level (which restarts the session on the next send).
//! Lower when recent turns were small edits with little thinking and no failures; raise when the same call keeps
//! failing at a low level (the `repeat_fail` event of `docs/09-output-quality-plan.md`).

use ccx_session::transcript::{Item, ToolStatus};

/// Completed turns looked at.
const WINDOW: usize = 3;
/// Characters of thinking per turn that still count as "short".
const SHORT_THINKING: usize = 1200;
/// Characters in an edit's new text that still count as "small".
const SMALL_EDIT: usize = 600;
/// Same-call failures in the window before a higher level is suggested.
const REPEAT_FAILS: usize = 2;

#[derive(Default)]
struct Turn {
    thinking: usize,
    biggest_edit: usize,
    edits: usize,
    errors: usize,
    repeat_fails: usize,
    answered: bool,
}

fn turns(items: &[Item]) -> Vec<Turn> {
    let mut out: Vec<Turn> = Vec::new();
    let mut last_fail: Option<String> = None;
    for it in items {
        if matches!(it, Item::User { .. }) {
            out.push(Turn::default());
            last_fail = None;
            continue;
        }
        let Some(t) = out.last_mut() else { continue };
        match it {
            Item::Thinking { text } => t.thinking += text.len(),
            Item::Text { nested: false, .. } => t.answered = true,
            Item::Tool(tool) => {
                if matches!(tool.name.as_str(), "Edit" | "Write" | "MultiEdit") {
                    t.edits += 1;
                    let n = tool.input.as_ref().map_or(0, |i| ["new_string", "content"].iter().filter_map(|k| i.get(k)?.as_str()).map(str::len).sum());
                    t.biggest_edit = t.biggest_edit.max(n);
                }
                if tool.status == ToolStatus::Error {
                    t.errors += 1;
                    let key = format!("{}\u{1}{}", tool.name, tool.input.as_ref().map_or(String::new(), |i| i.to_string()));
                    if last_fail.as_deref() == Some(key.as_str()) {
                        t.repeat_fails += 1;
                    }
                    last_fail = Some(key);
                } else {
                    last_fail = None;
                }
            }
            _ => {}
        }
    }
    out.retain(|t| t.answered);
    out
}

/// The suggestion for `effort` (`low`..`max`), or None when nothing is clearly better or there is too little history.
pub fn suggest(items: &[Item], effort: &str) -> Option<String> {
    let all = turns(items);
    let recent = &all[all.len().checked_sub(WINDOW)?..];
    let fails: usize = recent.iter().map(|t| t.repeat_fails).sum();
    let target = match effort {
        "low" | "medium" if fails >= REPEAT_FAILS => (if effort == "low" { "medium" } else { "high" }, format!("The same call failed again {fails} times in the last {WINDOW} turns")),
        "high" | "xhigh" | "max" if recent.iter().all(|t| t.errors == 0 && t.thinking <= SHORT_THINKING && t.biggest_edit <= SMALL_EDIT) && recent.iter().filter(|t| t.edits > 0).count() >= 2 => {
            (if effort == "high" { "medium" } else { "high" }, format!("The last {WINDOW} turns were small edits with little thinking and no failures"))
        }
        _ => return None,
    };
    Some(format!("{}. {} would likely be as good and faster.", target.1, target.0[..1].to_uppercase() + &target.0[1..]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ccx_session::transcript::Transcript;

    fn run(turns: &[(usize, &str, bool)], effort: &str) -> Option<String> {
        // (thinking chars, edit text, edit fails) per turn; a failing edit is sent twice with the same input.
        let mut t = Transcript::new(None);
        for (n, (think, edit, fail)) in turns.iter().enumerate() {
            t.push_user("go");
            if *think > 0 {
                t.items.push(Item::Thinking { text: "x".repeat(*think) });
            }
            for k in 0..if *fail { 2 } else { 1 } {
                t.push_history_tool(&format!("t{n}{k}"), "Edit", serde_json::json!({ "new_string": edit }), Some("r".into()), *fail);
            }
            t.push_history_text("done");
        }
        suggest(&t.items, effort)
    }

    #[test]
    fn lowers_after_small_quiet_edits_only() {
        let quiet = [(100, "fn a() {}", false); 3];
        assert!(run(&quiet, "high").unwrap().contains("Medium would likely be as good"));
        assert!(run(&quiet, "max").unwrap().starts_with("The last 3 turns were small edits") && run(&quiet, "max").unwrap().contains("High would"));
        assert!(run(&quiet, "medium").is_none() && run(&quiet, "low").is_none(), "already light");
        assert!(run(&quiet[..2], "high").is_none(), "too little history");
        let mut big = quiet;
        big[1].0 = 5000;
        assert!(run(&big, "high").is_none(), "long thinking");
        let long = "y".repeat(700);
        assert!(run(&[(0, long.as_str(), false), (0, "a", false), (0, "b", false)], "high").is_none(), "large edit");
        assert!(run(&[(0, "a", false), (0, "b", true), (0, "c", false)], "high").is_none(), "a failure in the window");
    }

    #[test]
    fn raises_when_the_same_call_keeps_failing_at_a_low_level() {
        let bad = [(0, "a", true), (0, "b", true), (0, "c", false)];
        assert!(run(&bad, "low").unwrap().contains("Medium would") && run(&bad, "medium").unwrap().contains("High would"));
        assert!(run(&bad, "high").is_none());
        assert!(run(&[(0, "a", false); 3], "low").is_none());
    }
}
