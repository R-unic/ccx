//! The home screen's wording: a title, a composer placeholder and four task suggestions, picked at random per session.

use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

const TITLES: &[&str] = &[
    "What are we building today?",
    "What are we working on?",
    "What's the plan?",
    "Where should we start?",
    "What's next on the list?",
    "What needs doing?",
    "What are we shipping today?",
    "What are we fixing today?",
    "Ready when you are",
    "Let's build something",
    "What's on your mind?",
    "What's the next move?",
    "Which problem are we solving?",
    "What shall we tackle first?",
    "Got an idea to try?",
    "What would make this project better?",
    "Time to write some code?",
    "What's broken, and what's next?",
];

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

const STARTERS: &[Starter] = &[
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

pub(super) struct Greeting {
    pub title: &'static str,
    pub placeholder: &'static str,
    pub starters: [Starter; 4],
}

/// The wording for session `uid`: random from one launch to the next, but the same on every redraw of a session.
pub(super) fn for_session(uid: u64) -> Greeting {
    static LAUNCH: OnceLock<u64> = OnceLock::new();
    let launch = *LAUNCH.get_or_init(|| SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64));
    pick(launch ^ uid.wrapping_mul(0xD1B5_4A32_D192_ED03))
}

fn pick(mut seed: u64) -> Greeting {
    // SplitMix64: enough for choosing wording, without a dependency.
    let mut below = |n: usize| {
        seed = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = seed;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) % n as u64) as usize
    };
    let title = TITLES[below(TITLES.len())];
    let placeholder = PLACEHOLDERS[below(PLACEHOLDERS.len())];
    // A partial shuffle, so the four cards never repeat.
    let mut order: Vec<usize> = (0..STARTERS.len()).collect();
    let starters = std::array::from_fn(|i| {
        let j = i + below(order.len() - i);
        order.swap(i, j);
        STARTERS[order[i]]
    });
    Greeting { title, placeholder, starters }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn four_different_starters_and_varied_wording() {
        let (mut titles, mut placeholders, mut starters) = (HashSet::new(), HashSet::new(), HashSet::new());
        for seed in 0..500 {
            let g = pick(seed);
            let cards: HashSet<_> = g.starters.iter().map(|s| s.1).collect();
            assert_eq!(cards.len(), 4);
            titles.insert(g.title);
            placeholders.insert(g.placeholder);
            starters.extend(cards);
        }
        assert_eq!((titles.len(), placeholders.len(), starters.len()), (TITLES.len(), PLACEHOLDERS.len(), STARTERS.len()));
    }

    #[test]
    fn stable_within_a_session() {
        let (a, b) = (for_session(3), for_session(3));
        assert_eq!((a.title, a.placeholder, a.starters), (b.title, b.placeholder, b.starters));
    }
}
