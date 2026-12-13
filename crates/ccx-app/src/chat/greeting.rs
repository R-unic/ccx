//! The start screen's wording: a composer placeholder and four example tasks, picked at random per session.

use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

const PLACEHOLDERS: &[&str] = &[
    "How can I help you today?",
    "Describe a task or ask a question",
    "What should we do next?",
    "Ask about this code, or describe a change",
    "What's the task?",
    "Describe what you want to build",
    "Paste an error, or describe the problem",
    "Tell me what to change",
    "Ask anything about this project",
    "What are you stuck on?",
    "Sketch the idea in a sentence or two",
    "What should work that doesn't yet?",
    "Start with a goal, details can follow",
    "Type a message, / for commands, @ for files",
];

/// (icon, card title, prompt put in the composer).
pub(super) type Starter = (&'static str, &'static str, &'static str);

/// Example tasks in a git project.
const CODE_STARTERS: &[Starter] = &[
    ("◧", "Explain this codebase", "Give me a tour of how this project is put together and where to start reading."),
    ("⌕", "Hunt for bugs", "Look through the code I changed recently for likely bugs and explain each one."),
    ("✎", "Write tests", "Find the least-tested module in this project and add focused tests for it."),
    ("✦", "Review my changes", "Review my uncommitted changes and suggest concrete improvements."),
    ("◧", "Trace a feature", "Pick one main feature of this project and walk me through its path from input to output."),
    ("⌕", "Find slow spots", "Look for likely performance problems in this project and rank them by expected impact."),
    ("✎", "Update the docs", "Compare the docs with the code and fix anything that is out of date or missing."),
    ("✦", "Tidy up a module", "Find the messiest module in this project and refactor it without changing behaviour."),
    ("⌕", "Check error handling", "Find places where errors are ignored or handled badly, and fix the worst ones."),
    ("◧", "Summarise recent work", "Summarise what changed in the recent commits and what looks unfinished."),
    ("✎", "Clear the TODOs", "List the TODO and FIXME comments, rank them, and fix the most worthwhile one."),
    ("✦", "Suggest next steps", "Look over this project and suggest the three most valuable things to do next."),
    ("⌕", "Security check", "Check this project for security problems and explain how to fix each one."),
    ("✎", "Fix warnings", "Run the build and linter, then fix the warnings they report."),
    ("◧", "Map the dependencies", "Explain what each dependency is used for and flag any that look unused or risky."),
    ("✦", "Remove dead code", "Find code that nothing uses and remove it, checking that the build and tests still pass."),
    ("✎", "Write a commit message", "Look at my uncommitted changes and propose how to split them into commits with messages."),
    ("⌕", "Probe edge cases", "Pick an important function, try to break it with unusual input, and fix what fails."),
];

/// Example tasks in any other folder: documents, sheets and files, in everyday words.
const FILE_STARTERS: &[Starter] = &[
    ("◧", "Summarize this folder", "Tell me what is in this folder, in plain words."),
    ("✎", "Improve a document", "Find a document in this folder that could read better, show me what you would change, then edit it."),
    ("⌕", "Find something", "Help me find a file in this folder. Ask me what I remember about it."),
    ("✦", "Organize the files", "Suggest a tidier way to name and group the files here. Don't move anything until I agree."),
    ("✎", "Make a spreadsheet", "Collect the key facts from the files in this folder into a spreadsheet."),
    ("◧", "Write a report", "Read the files in this folder and write a one-page report of what matters."),
    ("⌕", "Find duplicates", "Look for duplicate or outdated files in this folder and list them. Don't delete anything."),
    ("✦", "Make a to-do list", "Go through the notes in this folder and list what still needs doing."),
];

/// Example questions without a project folder.
const CHAT_STARTERS: &[Starter] = &[
    ("◧", "Explain something", "Explain how something works in plain words. Ask me what I am curious about."),
    ("✎", "Draft a message", "Help me write a message. Ask me who it is for and what it should say."),
    ("✦", "Brainstorm ideas", "Brainstorm ideas with me. Ask me what they are for."),
    ("⌕", "Compare options", "Help me choose between a few options. Ask me what they are and what matters to me."),
    ("✎", "Improve my writing", "Improve a piece of writing that I will paste, and say what you changed."),
    ("◧", "Make a plan", "Help me plan something step by step. Ask me what it is."),
    ("✦", "Teach me", "Teach me a topic a little at a time and check that I follow. Ask me which topic."),
    ("⌕", "Debug an error", "Help me understand an error message that I will paste."),
];

/// A per-session seed: random from one launch to the next, but the same on every redraw of a session.
fn seed(uid: u64) -> u64 {
    static LAUNCH: OnceLock<u64> = OnceLock::new();
    let launch = *LAUNCH.get_or_init(|| SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64));
    launch ^ uid.wrapping_mul(0xD1B5_4A32_D192_ED03)
}

/// The composer's placeholder for session `uid`; without a project folder (`chat`) it speaks of none.
pub(super) fn placeholder(uid: u64, chat: bool) -> &'static str {
    if chat {
        return "Ask anything";
    }
    PLACEHOLDERS[Random(seed(uid)).below(PLACEHOLDERS.len())]
}

/// The four example tasks of session `uid`: questions without a project folder (`chat`), coding ones in a git
/// project (`code`), file ones elsewhere.
pub(super) fn starters(uid: u64, code: bool, chat: bool) -> [Starter; 4] {
    let from = match (chat, code) {
        (true, _) => CHAT_STARTERS,
        (_, true) => CODE_STARTERS,
        _ => FILE_STARTERS,
    };
    pick(seed(uid), from)
}

/// SplitMix64: enough for choosing wording, without a dependency.
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) % n as u64) as usize
    }
}

/// Four different entries of `from`.
fn pick(seed: u64, from: &[Starter]) -> [Starter; 4] {
    let mut random = Random(seed);
    // A partial shuffle, so the four cards never repeat.
    let mut order: Vec<usize> = (0..from.len()).collect();
    std::array::from_fn(|i| {
        let j = i + random.below(order.len() - i);
        order.swap(i, j);
        from[order[i]]
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn four_different_starters_and_all_of_them_come_up() {
        for from in [CODE_STARTERS, FILE_STARTERS, CHAT_STARTERS] {
            let mut seen = HashSet::new();
            for seed in 0..500 {
                let cards: HashSet<_> = pick(seed, from).iter().map(|s| s.1).collect();
                assert_eq!(cards.len(), 4);
                seen.extend(cards);
            }
            assert_eq!(seen.len(), from.len());
        }
    }

    #[test]
    fn stable_within_a_session() {
        assert_eq!((placeholder(3, false), starters(3, true, false)), (placeholder(3, false), starters(3, true, false)));
    }
}
