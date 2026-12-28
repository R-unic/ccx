//! What the user answered when asked (W6): the choices in saved sessions, so a retro can turn one made again and again
//! into a preference line and the question need not be asked. Local, no tokens.
//!
//! Questions are rarely worded the same twice, so nothing is matched here: the retro is given the recent choices and
//! asked what they have in common.

use std::path::Path;

use ccx_history::HistoryEntry;

use crate::signals::{Kind, Recurring, Source};

/// The tool a session asks the user with.
pub const ASK_TOOL: &str = "AskUserQuestion";
/// Characters of a question and of an answer shown to a retro.
const QUESTION_CHARS: usize = 160;
const ANSWER_CHARS: usize = 100;

/// One question put to the user and what they chose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    /// The question's short label ("Scope").
    pub header: String,
    pub question: String,
    pub answer: String,
    /// The option marked as recommended, when one was.
    pub recommended: Option<String>,
}

impl Answer {
    /// Whether the user chose something else than what was recommended: the choice that says the most.
    pub fn overrode(&self) -> bool {
        self.recommended.as_deref().is_some_and(|r| !self.answer.contains(r))
    }
}

/// The headers of the questions one call of [`ASK_TOOL`] put.
pub fn headers(input: &serde_json::Value) -> impl Iterator<Item = &str> {
    input["questions"].as_array().into_iter().flatten().filter_map(|q| q["header"].as_str())
}

/// The answered questions in a session's history. A question the user turned down has no answer and is left out.
pub fn in_history(entries: &[HistoryEntry]) -> Vec<Answer> {
    let mut out = Vec::new();
    for e in entries {
        let HistoryEntry::Tool { name, input, result: Some(result), is_error: false, .. } = e else { continue };
        if name != ASK_TOOL {
            continue;
        }
        for q in input["questions"].as_array().into_iter().flatten() {
            let Some(question) = q["question"].as_str() else { continue };
            // The CLI reports `"<question>"="<answer>", "<question>"="<answer>". You can now continue ...`.
            let Some((_, rest)) = result.split_once(&format!("\"{question}\"=\"")) else { continue };
            let end = ["\", \"", "\". ", "\" selected preview", "\" user notes"].iter().filter_map(|m| rest.find(m)).min();
            let answer = end.map_or_else(|| rest.trim_end().trim_end_matches(['.', '"']), |end| &rest[..end]);
            // The CLI's own placeholder for a question passed over with a message: no choice was made.
            if answer.starts_with("[User did not answer") {
                continue;
            }
            let labels = q["options"].as_array().into_iter().flatten().filter_map(|o| o["label"].as_str());
            let recommended = labels.into_iter().find(|l| l.to_lowercase().contains("(recommended)")).map(str::to_owned);
            out.push(Answer { header: q["header"].as_str().unwrap_or_default().to_owned(), question: question.to_owned(), answer: answer.to_owned(), recommended });
        }
    }
    out
}

/// The answered questions of one session file, read only when it asked anything.
pub fn of_file(path: &Path) -> Vec<Answer> {
    let asked = std::fs::read(path).is_ok_and(|b| b.windows(ASK_TOOL.len()).any(|w| w == ASK_TOOL.as_bytes()));
    if asked { in_history(&ccx_history::load_history(path, usize::MAX)) } else { Vec::new() }
}

fn cut(s: &str, n: usize) -> String {
    let line = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() > n {
        format!("{}…", line.chars().take(n).collect::<String>())
    } else {
        line
    }
}

/// The choices to show a retro, at most `max`, once `min_sessions` sessions asked anything (`sessions` newest first,
/// each with its answers): those against a recommendation first, then the newest.
pub fn for_retro(sessions: &[Vec<Answer>], min_sessions: usize, max: usize) -> Vec<Recurring> {
    let asking = sessions.iter().filter(|s| !s.is_empty()).count();
    if asking < min_sessions {
        return Vec::new();
    }
    let mut all: Vec<&Answer> = sessions.iter().flatten().collect();
    // Stable, so each half stays newest first.
    all.sort_by_key(|a| !a.overrode());
    all.into_iter()
        .take(max)
        .map(|a| {
            let against = match &a.recommended {
                Some(r) if a.overrode() => format!(" (not the recommended \"{}\")", cut(r, ANSWER_CHARS)),
                _ => String::new(),
            };
            let excerpt = format!("\"{}\": {} → {}{against}", a.header, cut(&a.question, QUESTION_CHARS), cut(&a.answer, ANSWER_CHARS));
            Recurring { kind: Kind::Correction, source: Source::Answer, excerpt, context: a.header.clone(), sessions: asking }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(questions: &[(&str, &str, &[&str])], result: &str, is_error: bool) -> HistoryEntry {
        let questions: Vec<serde_json::Value> = questions.iter().map(|(header, question, options)| serde_json::json!({"header": header, "question": question, "options": options.iter().map(|l| serde_json::json!({"label": l})).collect::<Vec<_>>()})).collect();
        HistoryEntry::Tool { id: "1".into(), name: ASK_TOOL.into(), input: serde_json::json!({ "questions": questions }), result: Some(result.into()), is_error }
    }

    #[test]
    fn answers_are_read_from_what_the_cli_reports() {
        let e = ask(
            &[("Scope", "How far should \"finish\" go?", &["Core only (Recommended)", "All of it"]), ("Commit", "Commit first?", &["Yes (Recommended)", "No"])],
            "Your questions have been answered: \"How far should \"finish\" go?\"=\"All of it\", \"Commit first?\"=\"Yes (Recommended)\". You can now continue with these answers in mind.",
            false,
        );
        let a = in_history(&[e]);
        assert_eq!(a.len(), 2);
        assert_eq!((a[0].header.as_str(), a[0].answer.as_str(), a[0].overrode()), ("Scope", "All of it", true));
        assert_eq!((a[1].answer.as_str(), a[1].overrode()), ("Yes (Recommended)", false));
        assert!(in_history(&[ask(&[("A", "q?", &[])], "The user doesn't want to proceed.", true)]).is_empty());
        let noted = ask(&[("A", "q?", &[])], "Your questions have been answered: \"q?\"=\"mine\" user notes: later. You can now continue.", false);
        assert_eq!(in_history(&[noted])[0].answer, "mine");
        let passed = ask(&[("A", "q?", &[])], "Your questions have been answered: \"q?\"=\"[User did not answer this question — they sent a message instead.]\". You can now continue.", false);
        assert!(in_history(&[passed]).is_empty());
    }

    #[test]
    fn a_retro_gets_the_choices_against_the_recommendation_first_once_enough_sessions_asked() {
        let answer = |header: &str, chosen: &str| Answer { header: header.into(), question: format!("{header}?"), answer: chosen.into(), recommended: Some("Small (Recommended)".into()) };
        let sessions = [vec![answer("A", "Small (Recommended)")], vec![], vec![answer("B", "All")], vec![answer("C", "Big")]];
        assert!(for_retro(&sessions[..3], 3, 10).is_empty(), "two sessions asked");
        let r = for_retro(&sessions, 3, 2);
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].excerpt, "\"B\": B? → All (not the recommended \"Small (Recommended)\")");
        assert_eq!((r[1].context.as_str(), r[1].sessions, r[1].source), ("C", 3, Source::Answer));
        assert_eq!(r[0].as_evidence().context, "AskUserQuestion B");
    }
}
