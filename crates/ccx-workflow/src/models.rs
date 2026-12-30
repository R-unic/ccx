//! How each model has done in a folder: the same figures per model, so that a new model, or the lines added for it, can
//! be seen to help or not. Local, no tokens. Sessions differ in their work, so a difference is a hint, not proof.

use std::collections::BTreeMap;
use std::io::BufReader;
use std::path::Path;

use crate::signals::{Kind, SessionSignals};

/// Sessions a model needs before its rates are worth reading.
pub const ENOUGH: usize = 5;

/// The model that wrote most of a saved session's replies; sub-agents' are not counted.
pub fn model_of(path: &Path) -> Option<String> {
    let f = std::fs::File::open(path).ok()?;
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    for line in ccx_history::lines_lossy(BufReader::new(f)) {
        // Cheap tests first: most lines are not replies.
        if !line.contains("\"assistant\"") || !line.contains("\"model\"") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else { continue };
        if v["type"] != "assistant" || v["isSidechain"] == true {
            continue;
        }
        // The CLI's own messages ("<synthetic>") are no model's.
        if let Some(m) = v["message"]["model"].as_str().filter(|m| !m.is_empty() && !m.starts_with('<')) {
            *seen.entry(m.to_owned()).or_default() += 1;
        }
    }
    seen.into_iter().max_by_key(|(_, n)| *n).map(|(m, _)| m)
}

/// What one session adds to its model's figures.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Use {
    pub model: String,
    pub modified_ms: u64,
    pub messages: u32,
    pub calls: u32,
    /// Corrections and interrupts.
    pub pushbacks: u32,
    /// Failed calls, repeated ones included.
    pub failed: u32,
}

impl Use {
    pub fn of(model: String, modified_ms: u64, s: &SessionSignals) -> Use {
        Use { model, modified_ms, messages: s.user_turns, calls: s.tool_calls, pushbacks: s.count(Kind::Correction) + s.count(Kind::Interrupt), failed: s.count(Kind::ToolError) + s.count(Kind::RepeatedFailure) }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub model: String,
    pub sessions: usize,
    /// Corrections and interrupts per 10 of the person's messages.
    pub pushbacks_per_10: f32,
    /// Failed calls per 100 calls.
    pub failed_per_100: f32,
    /// Commits checked against the request, and how many of the checks found something ([`crate::claims`]).
    pub checked: usize,
    pub flagged: usize,
}

/// One row per model, the one used last first. `checks` is [`crate::claims::by_model`]'s.
pub fn rows(uses: &[Use], checks: &BTreeMap<String, (usize, usize)>) -> Vec<Row> {
    #[derive(Default)]
    struct Sum {
        sessions: usize,
        latest: u64,
        messages: u64,
        calls: u64,
        pushbacks: u64,
        failed: u64,
    }
    let mut sums: BTreeMap<&str, Sum> = BTreeMap::new();
    for u in uses.iter().filter(|u| !u.model.is_empty()) {
        let s = sums.entry(&u.model).or_default();
        s.sessions += 1;
        s.latest = s.latest.max(u.modified_ms);
        s.messages += u64::from(u.messages);
        s.calls += u64::from(u.calls);
        s.pushbacks += u64::from(u.pushbacks);
        s.failed += u64::from(u.failed);
    }
    let mut out: Vec<(u64, Row)> = sums
        .into_iter()
        .map(|(model, s)| {
            let rate = |n: u64, of: u64, per: f32| if of == 0 { 0.0 } else { n as f32 * per / of as f32 };
            let (checked, flagged) = checks.get(model).copied().unwrap_or_default();
            (s.latest, Row { model: model.to_owned(), sessions: s.sessions, pushbacks_per_10: rate(s.pushbacks, s.messages, 10.0), failed_per_100: rate(s.failed, s.calls, 100.0), checked, flagged })
        })
        .collect();
    out.sort_by_key(|(latest, _)| std::cmp::Reverse(*latest));
    out.into_iter().map(|(_, r)| r).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_model_is_the_one_that_wrote_the_replies() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.jsonl");
        let reply = |model: &str, side: bool| serde_json::json!({"type":"assistant","isSidechain":side,"message":{"model":model,"content":[]}}).to_string();
        let lines = [reply("claude-haiku", true), reply("claude-haiku", true), reply("<synthetic>", false), reply("<synthetic>", false), reply("claude-opus", false), r#"{"type":"user","message":{"content":"\"assistant\" \"model\""}}"#.to_owned()];
        std::fs::write(&path, lines.join("\n")).unwrap();
        assert_eq!(model_of(&path).as_deref(), Some("claude-opus"));
        assert_eq!(model_of(&dir.path().join("none.jsonl")), None);
    }

    #[test]
    fn rates_are_per_message_and_per_call_and_the_latest_model_leads() {
        let u = |model: &str, ms, messages, calls, pushbacks, failed| Use { model: model.into(), modified_ms: ms, messages, calls, pushbacks, failed };
        let uses = [u("old", 1, 10, 50, 3, 5), u("old", 2, 10, 50, 1, 1), u("new", 3, 5, 0, 0, 0), u("", 9, 1, 1, 1, 1)];
        let checks = BTreeMap::from([("old".to_owned(), (4, 2))]);
        let r = rows(&uses, &checks);
        assert_eq!(r.iter().map(|r| (r.model.as_str(), r.sessions, r.checked, r.flagged)).collect::<Vec<_>>(), [("new", 1, 0, 0), ("old", 2, 4, 2)]);
        assert_eq!((r[1].pushbacks_per_10, r[1].failed_per_100), (2.0, 6.0));
        assert_eq!((r[0].pushbacks_per_10, r[0].failed_per_100), (0.0, 0.0), "no calls is not a division by nothing");
    }
}
