//! X9.4: a handoff seed, the text a new session starts from instead of `/compact` (`docs/design/features.md`).
//!
//! Built only from material ccx already holds (the task, the latest request, files touched, open todos, the last
//! failing command and its output), so that part is deterministic and tested against fixtures. The user sees and edits
//! it in the message box before anything is sent; a handoff is never automatic.
//!
//! M10.1 offers one when a task ends in a long session, and adds a note the old session writes when the user accepts.
//!
//! Claude can also ask for a follow-up session: a `ccx-next` block ending its reply ([`next_task`]). It starts by
//! itself only when one of the user's messages asked for that ([`asks_follow_up`]); otherwise it is a card.

use crate::task_list::Checklist;
use ccx_session::{Item, ToolStatus};

/// Longest excerpt of any one user message or failing output kept in the seed.
pub const EXCERPT_CHARS: usize = 1_500;
/// Files listed before "and N more".
pub const MAX_FILES: usize = 30;

/// M10.1: context past which a finished task is a good place to start over. Smaller windows use
/// [`BOUNDARY_SHARE`] of the window, because auto-compaction would get there first.
pub const BOUNDARY_TOKENS: u64 = 200_000;
pub const BOUNDARY_SHARE: (u64, u64) = (3, 4);
/// After "Not now", ask again only once the context has grown by this much.
pub const ASK_AGAIN_TOKENS: u64 = 50_000;
const NOTE_CHARS: usize = 4_000;

/// Sent to the old session when the user accepts: what the records in the seed cannot say.
pub const NOTE_PROMPT: &str = "I am moving this work to a fresh session. Write the handoff note for it, under 200 words, without using tools. Cover: decisions made and why; approaches tried and rejected; constraints and preferences I gave you; the next step. Reply with the note only.";

/// Follow-up sessions that may start one another before the next one waits for the user.
pub const AUTO_CHAIN: u32 = 5;

/// A follow-up session Claude asked for.
#[derive(Debug, Clone, PartialEq)]
pub struct FollowUp {
    pub task: String,
    /// The account the user named for it, as written on the fence line.
    pub account: Option<String>,
}

/// What follows `ccx-next` on a fence line: nothing, or `account=<number or email>`. `None`: another kind of block.
fn follow_up_account(info: &str) -> Option<Option<String>> {
    let rest = info.strip_prefix("ccx-next").filter(|r| r.is_empty() || r.starts_with(char::is_whitespace))?.trim();
    // Anything else there is kept as the account, so that a misspelt one is reported instead of ignored.
    let name = rest.strip_prefix("account").map_or(rest, |r| r.trim_start_matches([' ', '=', ':'])).trim_matches(['"', '\'', ' ']);
    Some((!rest.is_empty()).then(|| name.to_owned()))
}

/// The task in a `ccx-next` fenced block that ends `reply`. A block with anything after it is an example, not a request.
pub fn next_task(reply: &str) -> Option<FollowUp> {
    let mut fence = 0; // length of the open fence, 0 outside a block
    let mut body: Option<Vec<&str>> = None; // lines of the open `ccx-next` block
    let mut account = None; // named by the open block
    let mut last = None; // the block that closed on the latest line
    for line in reply.trim_end().lines() {
        let t = line.trim();
        let ticks = t.len() - t.trim_start_matches('`').len();
        last = None;
        if fence == 0 {
            if ticks >= 3 {
                fence = ticks;
                let next = follow_up_account(t[ticks..].trim());
                body = next.is_some().then(Vec::new);
                account = next.flatten();
            }
        } else if ticks >= fence && ticks == t.len() {
            fence = 0;
            last = body.take();
        } else if let Some(b) = &mut body {
            b.push(line);
        }
    }
    let task = last?.join("\n").trim().to_owned();
    (!task.is_empty()).then_some(FollowUp { task, account })
}

/// Does this message of the user's ask for work in another session? `on_account`: the follow-up names an account, so
/// a message about an account asks for it too ("then do the docs on account 2").
pub fn asks_follow_up(message: &str, on_account: bool) -> bool {
    let m = message.to_lowercase();
    ["new session", "fresh session", "next session", "another session", "follow-up session", "hand off", "hand it off", "hand this off", "hand that off", "handoff", "hand-off"].iter().any(|p| m.contains(p)) || (on_account && m.contains("account"))
}

/// What marked the end of a task.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Boundary {
    Commit,
    TasksDone,
}

/// The note is one more turn in the old session. Past the prompt-cache lifetime that turn re-reads the whole context
/// at the cache-write rate: measured once at 145K tokens written for a 476-token note, against 11K to 38K weighted
/// tokens for a note written on a warm cache (`docs/findings/usage-audit-2026-12-07.md`). Unknown idle time counts as
/// warm, as before.
pub fn note_is_cheap(idle: Option<std::time::Duration>) -> bool {
    idle.is_none_or(|i| i < crate::tips::CACHE_TTL)
}

pub fn is_long(tokens: u64, window: u64) -> bool {
    tokens >= BOUNDARY_TOKENS.min(window * BOUNDARY_SHARE.0 / BOUNDARY_SHARE.1)
}

/// Did the last turn (everything after the last user message) end a task? A commit while the task list still has open
/// items is a step, not the end.
pub fn boundary(items: &[Item]) -> Option<Boundary> {
    let start = items.iter().rposition(|i| matches!(i, Item::User { .. }))?;
    let list = Checklist::read(items);
    let done = !list.items.is_empty() && list.items.iter().all(|i| i.0 == "completed");
    if done && Checklist::read(&items[..start]).items != list.items {
        return Some(Boundary::TasksDone);
    }
    if !done && !list.cancelled && !list.items.is_empty() {
        return None;
    }
    items[start..]
        .iter()
        .any(|i| matches!(i, Item::Tool(t) if t.status == ToolStatus::Done && matches!(t.name.as_str(), "Bash" | "PowerShell") && t.input.as_ref().and_then(|v| v["command"].as_str()).is_some_and(commits)))
        .then_some(Boundary::Commit)
}

/// The words of each simple command in a shell line (split at `;`, `&`, `|` and newlines outside quotes).
fn simple_commands(line: &str) -> Vec<Vec<String>> {
    let mut all = vec![Vec::new()];
    let (mut word, mut quote) = (String::new(), None);
    for c in line.chars().chain(['\n']) {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => word.push(c),
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c.is_whitespace() || matches!(c, ';' | '&' | '|') => {
                if !word.is_empty() {
                    all.last_mut().expect("never empty").push(std::mem::take(&mut word));
                }
                if !c.is_whitespace() || c == '\n' {
                    all.push(Vec::new());
                }
            }
            None => word.push(c),
        }
    }
    all
}

/// Does this shell line run `git commit`?
pub fn commits(line: &str) -> bool {
    simple_commands(line).iter().any(|words| {
        let mut w = words.iter().map(String::as_str).skip_while(|w| *w == "rtk");
        if w.next() != Some("git") {
            return false;
        }
        while let Some(a) = w.next() {
            match a {
                "-C" | "-c" => {
                    w.next();
                }
                a if a.starts_with('-') => {}
                a => return a == "commit" && !w.any(|f| f == "--dry-run"),
            }
        }
        false
    })
}

/// Where one session's offer stands.
#[derive(Debug, Default, PartialEq)]
pub enum Stage {
    #[default]
    Idle,
    Offered(Boundary),
    /// The note turn is running; holds the reply once its `result` arrived.
    Writing(Option<String>),
    Ready(String),
    /// Claude asked for a follow-up session that may not start by itself, or could not.
    Suggested(FollowUp),
}

/// Per-session state of the offer.
#[derive(Debug, Default)]
pub struct Offer {
    pub stage: Stage,
    /// Context size when the user last said "Not now" (0: never).
    declined: u64,
    /// The follow-up in the latest reply, until the turn's end is handled.
    pub next: Option<FollowUp>,
    /// A follow-up to start now.
    pub start: Option<FollowUp>,
    /// How many follow-ups in a row led to this session.
    pub chain: u32,
}

impl Offer {
    pub fn offer(&mut self, at: Boundary, tokens: u64) {
        // Smaller than when declined means the context was compacted since.
        if self.stage == Stage::Idle && (self.declined == 0 || tokens < self.declined || tokens >= self.declined + ASK_AGAIN_TOKENS) {
            self.stage = Stage::Offered(at);
        }
    }

    pub fn decline(&mut self, tokens: u64) {
        self.declined = tokens;
        self.stage = Stage::Idle;
    }

    pub fn note(&self) -> Option<&str> {
        match &self.stage {
            Stage::Ready(n) => Some(n),
            _ => None,
        }
    }

    pub fn observe_reply(&mut self, text: Option<&str>) {
        if let Stage::Writing(reply) = &mut self.stage {
            *reply = text.map(str::to_owned);
        } else {
            self.next = text.and_then(next_task);
        }
    }

    /// The turn ended while the note was being written. `Some(true)`: the note is ready; `Some(false)`: it failed;
    /// `None`: no note was being written.
    pub fn note_turn_ended(&mut self, ok: bool) -> Option<bool> {
        let Stage::Writing(reply) = &mut self.stage else { return None };
        let reply = reply.take().filter(|r| ok && !r.trim().is_empty());
        let ready = reply.is_some();
        self.stage = reply.map_or(Stage::Idle, Stage::Ready);
        Some(ready)
    }
}

pub struct Input<'a> {
    /// The first user message of the session (the task statement).
    pub task: &'a str,
    /// The latest user message, when it differs from the task.
    pub latest: &'a str,
    /// What the old session wrote when asked (M10.1).
    pub note: Option<&'a str>,
    /// Files edited this session, as shown to the user.
    pub files: &'a [String],
    /// Open checklist items: (status, text).
    pub todos: &'a [(String, String)],
    /// The last failed tool call: (tool, what it was asked, its output).
    pub failure: Option<(&'a str, &'a str, &'a str)>,
    /// Saved id of the session handed off from, so the new one can point back to it.
    pub original: Option<&'a str>,
}

/// Cut at a char boundary, adding an ellipsis note when something was dropped.
pub fn excerpt(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let cut: String = s.chars().take(max).collect();
    format!("{}… [cut, {} more characters]", cut.trim_end(), s.chars().count() - max)
}

/// How every seed starts.
const OPENING: &str = "I am continuing earlier work from a previous session. This summary was built from that session's own records; read the files fresh rather than trusting it.\n";

/// The `## name` section of a seed, up to whatever [`seed`] may put after it.
fn section<'a>(note: &'a str, name: &str) -> Option<&'a str> {
    let body = note.split_once(&format!("\n## {name}\n"))?.1;
    let ends = ["\n## Latest request\n", "\n## Note from the previous session\n", "\n## Open todos\n", "\n## Files touched\n", "\n## Last failure\n", "\n(Previous session id: ", "\nContinue from here."];
    Some(body[..ends.iter().filter_map(|e| body.find(e)).min().unwrap_or(body.len())].trim())
}

/// A session that was itself started from a seed has the whole note as its first message: take the `name` section out
/// of it, however deeply notes are nested, so that a chain of handoffs does not quote itself.
fn unwrap<'a>(mut message: &'a str, name: &str) -> &'a str {
    while message.trim_start().starts_with(OPENING.trim_end()) {
        message = section(message, name).unwrap_or_default();
    }
    message.trim()
}

pub fn seed(i: &Input) -> String {
    let task = unwrap(i.task, "Task");
    // The latest message is still the old note when nothing was said since: keep the request it carried.
    let latest = unwrap(i.latest, "Latest request");
    let mut out = String::from(OPENING);
    out.push_str("\n## Task\n");
    out.push_str(&excerpt(task, EXCERPT_CHARS));
    out.push('\n');
    if !latest.is_empty() && latest != task {
        out.push_str("\n## Latest request\n");
        out.push_str(&excerpt(latest, EXCERPT_CHARS));
        out.push('\n');
    }
    if let Some(n) = i.note {
        out.push_str("\n## Note from the previous session\n");
        out.push_str(&excerpt(n, NOTE_CHARS));
        out.push('\n');
    }
    let open: Vec<&(String, String)> = i.todos.iter().filter(|t| t.0 != "completed").collect();
    if !open.is_empty() {
        out.push_str("\n## Open todos\n");
        for (status, text) in open {
            out.push_str(&format!("- [{}] {}\n", if status == "in_progress" { "doing" } else { "todo" }, text.trim()));
        }
    }
    if !i.files.is_empty() {
        out.push_str("\n## Files touched\n");
        for f in i.files.iter().take(MAX_FILES) {
            out.push_str(&format!("- {f}\n"));
        }
        if i.files.len() > MAX_FILES {
            out.push_str(&format!("- and {} more\n", i.files.len() - MAX_FILES));
        }
    }
    if let Some((tool, what, output)) = i.failure {
        out.push_str(&format!("\n## Last failure\n{tool}: {}\n```\n{}\n```\n", excerpt(what, 300), excerpt(output, EXCERPT_CHARS)));
    }
    if let Some(id) = i.original {
        out.push_str(&format!("\n(Previous session id: {id})\n"));
    }
    out.push_str("\nContinue from here. Ask me if anything above is unclear.");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full() -> (Vec<String>, Vec<(String, String)>) {
        (vec!["src/a.rs".into(), "src/b.rs".into()], vec![("completed".into(), "Done thing".into()), ("in_progress".into(), "Fixing parser".into()), ("pending".into(), "Add tests".into())])
    }

    #[test]
    fn golden_seed() {
        let (files, todos) = full();
        let s = seed(&Input { task: "Add a parser", latest: "now handle errors", note: None, files: &files, todos: &todos, failure: Some(("Bash", "cargo test", "error[E0425]: nope")), original: Some("abc-123") });
        let want = "I am continuing earlier work from a previous session. This summary was built from that session's own records; read the files fresh rather than trusting it.\n\n## Task\nAdd a parser\n\n## Latest request\nnow handle errors\n\n## Open todos\n- [doing] Fixing parser\n- [todo] Add tests\n\n## Files touched\n- src/a.rs\n- src/b.rs\n\n## Last failure\nBash: cargo test\n```\nerror[E0425]: nope\n```\n\n(Previous session id: abc-123)\n\nContinue from here. Ask me if anything above is unclear.";
        assert_eq!(s, want);
        assert_eq!(s, seed(&Input { task: "Add a parser", latest: "now handle errors", note: None, files: &files, todos: &todos, failure: Some(("Bash", "cargo test", "error[E0425]: nope")), original: Some("abc-123") }));
    }

    #[test]
    fn the_note_follows_the_request() {
        let s = seed(&Input { task: "t", latest: "u", note: Some("  Keep the old API.  "), files: &["a".into()], todos: &[], failure: None, original: None });
        assert!(s.contains("## Latest request\nu\n\n## Note from the previous session\nKeep the old API.\n\n## Files touched"), "{s}");
    }

    #[test]
    fn git_commit_is_found_in_shell_lines() {
        for c in ["git commit -m x", "git add a && git commit -m 'fix: b'", "cd \"C:/a b\"; rtk git -C \"x y\" commit", "git -c core.x=1 commit\ngit push", "git commit -m \"$(cat <<'EOF'\nfeat: a\nEOF\n)\""] {
            assert!(commits(c), "{c}");
        }
        for c in ["git status", "git log --grep commit", "echo \"x; git commit\"", "git commit --dry-run", "gitcommit"] {
            assert!(!commits(c), "{c}");
        }
    }

    #[test]
    fn a_task_ends_with_a_commit_or_a_finished_list() {
        let mut t = ccx_session::Transcript::new(None);
        let todo = |t: &mut ccx_session::Transcript, id: &str, status: &str| t.push_history_tool(id, "TodoWrite", serde_json::json!({"todos": [{"content": "a", "status": status, "activeForm": "a"}]}), Some("ok".into()), false);
        let commit = |t: &mut ccx_session::Transcript, id: &str, failed: bool| t.push_history_tool(id, "Bash", serde_json::json!({"command": "git commit -m x"}), Some("out".into()), failed);
        t.push_user("do it");
        commit(&mut t, "c0", true);
        assert_eq!(boundary(&t.items), None, "a failed commit is not an end");
        commit(&mut t, "c1", false);
        assert_eq!(boundary(&t.items), Some(Boundary::Commit));
        todo(&mut t, "t1", "in_progress");
        assert_eq!(boundary(&t.items), None, "open items: the commit was a step");
        todo(&mut t, "t2", "completed");
        assert_eq!(boundary(&t.items), Some(Boundary::TasksDone));
        t.push_user("thanks");
        assert_eq!(boundary(&t.items), None, "the list was already done before this turn");
    }

    #[test]
    fn a_follow_up_block_must_end_the_reply() {
        let task = "Fix the parser.\n```rust\nfn a() {}\n```";
        let plain = |task: &str| Some(FollowUp { task: task.into(), account: None });
        assert_eq!(next_task(&format!("Done.\n\n````ccx-next\n{task}\n````\n")), plain(task));
        assert_eq!(next_task("```ccx-next\nDocs\n```"), plain("Docs"));
        for (info, account) in [("account=2", "2"), ("account = \"work\"", "work"), ("account:#3", "#3"), ("account 2", "2"), ("a@example.com", "a@example.com")] {
            assert_eq!(next_task(&format!("```ccx-next {info}\nDocs\n```")).and_then(|f| f.account).as_deref(), Some(account), "{info}");
        }
        assert_eq!(next_task("```ccx-nextish\nDocs\n```"), None);
        for no in ["```ccx-next\nx\n```\nThat is the format.", "```ccx-next\nx", "```ccx-next\n\n```", "````md\n```ccx-next\nx\n```\n````", "```ccx-next\nx\n```\ntext\n```sh\nls\n```", "Done."] {
            assert_eq!(next_task(no), None, "{no:?}");
        }
        assert!(asks_follow_up("Then Hand Off the docs", false) && asks_follow_up("do it in a new session", false) && asks_follow_up("then hand it off", false) && !asks_follow_up("add a session list", false));
        assert!(asks_follow_up("do the docs on account 2", true) && !asks_follow_up("do the docs on account 2", false));
    }

    #[test]
    fn offer_rules() {
        assert!(is_long(200_000, 1_000_000) && !is_long(199_999, 1_000_000));
        assert!(is_long(150_000, 200_000) && !is_long(149_999, 200_000));
        let mut o = Offer::default();
        o.offer(Boundary::Commit, 210_000);
        assert_eq!(o.stage, Stage::Offered(Boundary::Commit));
        o.decline(210_000);
        o.offer(Boundary::Commit, 230_000);
        assert_eq!(o.stage, Stage::Idle, "not again so soon");
        o.offer(Boundary::Commit, 260_000);
        assert_ne!(o.stage, Stage::Idle);
        o.stage = Stage::Writing(None);
        o.observe_reply(Some("note"));
        assert_eq!(o.note_turn_ended(true), Some(true));
        assert_eq!(o.note(), Some("note"));
        assert_eq!(o.note_turn_ended(true), None);
        o.stage = Stage::Writing(None);
        assert_eq!(o.note_turn_ended(true), Some(false), "an empty reply is no note");
    }

    #[test]
    fn the_note_is_not_cheap_once_the_cache_expired() {
        use std::time::Duration;
        assert!(note_is_cheap(None));
        assert!(note_is_cheap(Some(Duration::from_secs(59 * 60))));
        assert!(!note_is_cheap(Some(crate::tips::CACHE_TTL)));
        assert!(!note_is_cheap(Some(Duration::from_secs(5 * 3600))));
    }

    #[test]
    fn a_handoff_of_a_handoff_does_not_quote_the_old_note() {
        let input = |task, latest| Input { task, latest, note: None, files: &[], todos: &[], failure: None, original: Some("abc") };
        let first = seed(&input("Add a parser", "add the tests"));
        assert_eq!(seed(&input(&first, &first)), first, "nothing said since: the request is kept");
        let later = seed(&input(&first, "now the docs"));
        assert!(later.contains("## Task\nAdd a parser\n\n## Latest request\nnow the docs\n") && later.matches("## Task").count() == 1, "{later}");
        // Notes already nested by an earlier build are unwrapped too.
        let nested = format!("{OPENING}\n## Task\n{first}\n\nContinue from here.");
        assert_eq!(seed(&input(&nested, "add the tests")), first);
    }

    #[test]
    fn empty_sections_are_left_out() {
        let s = seed(&Input { task: "t", latest: "t", note: None, files: &[],todos: &[("completed".into(), "x".into())], failure: None, original: None });
        assert!(!s.contains("Latest request") && !s.contains("Open todos") && !s.contains("Files touched") && !s.contains("Last failure") && !s.contains("Previous session"));
    }

    #[test]
    fn long_text_and_many_files_are_cut() {
        let long = "é".repeat(EXCERPT_CHARS + 10);
        assert!(excerpt(&long, EXCERPT_CHARS).ends_with("[cut, 10 more characters]"));
        let files: Vec<String> = (0..MAX_FILES + 5).map(|n| format!("f{n}")).collect();
        let s = seed(&Input { task: "t", latest: "", note: None, files: &files,todos: &[], failure: None, original: None });
        assert!(s.contains("- and 5 more") && !s.contains(&format!("f{}", MAX_FILES)));
    }
}
