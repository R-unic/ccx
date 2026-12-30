//! Friction signals (W6.P0): what went wrong in a session, computed locally from its saved history. No tokens.
//!
//! Each signal keeps a short excerpt as evidence, so a retro can be given the moments that matter instead of the whole
//! transcript, and so the inbox can show why a proposal was made.
//!
//! Patterns are checked against real history (CLI 2.1.x): an interrupt is a user text block starting with
//! `[Request interrupted by user`; a denial from ccx is a tool result with `is_error` whose text is ccx's deny message
//! (`"The user denied this tool use."`, or the text typed in "deny with message"); the terminal CLI's denial starts
//! with `"The user doesn't want to proceed"`.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use ccx_history::{HistoryEntry, Role};
use serde::{Deserialize, Serialize};

use crate::recovery::{self, Recoveries};

/// Longest excerpt kept per piece of evidence.
const EXCERPT_CHARS: usize = 300;
/// Evidence items kept per kind (counts are exact; excerpts are capped).
const MAX_EVIDENCE: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// The user pushed back on what Claude just did ("no", "don't", "actually", "instead", ...).
    Correction,
    /// The user stopped a turn.
    Interrupt,
    /// A tool call the user denied.
    Denial,
    /// A tool call that failed for another reason (bad command, wrong path, misleading exit code).
    ToolError,
    /// The same failing call made again with identical input: a wasted turn.
    RepeatedFailure,
    /// A successful tool call whose output was huge: tokens spent on text nobody needed (an unfiltered build log).
    BigOutput,
    /// The same read-only call (Read, Grep, Glob) made again with nothing changed in between.
    RepeatedRead,
    /// Claude reported another session getting in the way: its uncommitted edits, its build, its commit.
    OtherSession,
    /// A filter held output back and a later call had to fetch it (see `recovery`).
    FilterRecovery,
    /// Work that was asked for and left out of a commit: the commit check ([`crate::claims`]) sent it back and another
    /// commit followed. One that was disputed or left alone does not count.
    Missed,
}

/// A tool result longer than this (characters) counts as a [`Kind::BigOutput`].
pub const BIG_OUTPUT_CHARS: usize = 20_000;

/// Tool calls per event a waste or error signal must stay under to suggest a retro (5% of calls). Short sessions (the
/// median has 25 calls) are decided by the plain counts; this only holds back long ones.
pub const LONG_SESSION_CALLS_PER_EVENT: u64 = 20;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Evidence {
    pub kind: Kind,
    /// What happened, shortened.
    pub excerpt: String,
    /// What came just before (the assistant text a correction answered, the tool input that was denied or failed).
    pub context: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionSignals {
    pub session_id: String,
    pub user_turns: u32,
    pub tool_calls: u32,
    pub counts: HashMap<Kind, u32>,
    pub evidence: Vec<Evidence>,
    /// Tool names whose calls were denied, with counts (candidate deny/allow rule discussions).
    pub denied_tools: HashMap<String, u32>,
    /// Characters of tool output beyond [`BIG_OUTPUT_CHARS`]-sized results, summed (a rough measure of wasted context).
    #[serde(default)]
    pub big_output_chars: u64,
    /// When the session file was last written, where the reader needs it ([`crate::failures`]); else 0.
    #[serde(default)]
    pub modified_ms: u64,
    /// What went wrong, as [`crate::targets`] signatures. Unlike `evidence`, never capped.
    #[serde(default)]
    pub signatures: HashSet<String>,
}

impl SessionSignals {
    pub fn count(&self, k: Kind) -> u32 {
        self.counts.get(&k).copied().unwrap_or(0)
    }

    /// Friction per session used by the before/after metric: corrections + interrupts + denials + repeated failures.
    pub fn friction(&self) -> u32 {
        self.count(Kind::Correction) + self.count(Kind::Interrupt) + self.count(Kind::Denial) + self.count(Kind::RepeatedFailure)
    }

    /// Wasted context per session: oversized outputs, repeated reads and filtered output fetched again. Not part of [`SessionSignals::friction`] (it
    /// does not interrupt the user), but a retro can act on it and the Improve view shows it.
    pub fn waste(&self) -> u32 {
        self.count(Kind::BigOutput) + self.count(Kind::RepeatedRead) + self.count(Kind::FilterRecovery)
    }

    /// Whether `kind` happened at least `n` times and often enough for the session's length: at least once per
    /// [`LONG_SESSION_CALLS_PER_EVENT`] tool calls. A long session (an agent working for hundreds of calls, as the larger
    /// models at high effort do) meets any fixed count by size alone; its rate is what says something went wrong.
    fn recurring(&self, kind: Kind, n: u32) -> bool {
        let c = self.count(kind);
        c >= n && u64::from(c) * LONG_SESSION_CALLS_PER_EVENT >= u64::from(self.tool_calls)
    }

    /// Worth a retro: at least 2 corrections/interrupts/commits that left work out, 3 denials, 2 repeated failures (things the person felt), or 5 failed
    /// tool calls, 3 huge outputs, 3 repeated reads, 4 clashes with other sessions or 2 refetched filtered outputs, the latter
    /// five also at a rate of one per [`LONG_SESSION_CALLS_PER_EVENT`] calls (among others; see the docs).
    pub fn worth_a_retro(&self) -> bool {
        self.count(Kind::Correction) + self.count(Kind::Interrupt) + self.count(Kind::Missed) >= 2
            || self.count(Kind::Denial) >= 3
            || self.count(Kind::RepeatedFailure) >= 2
            || self.recurring(Kind::ToolError, 5)
            || self.recurring(Kind::BigOutput, 3)
            || self.recurring(Kind::RepeatedRead, 3)
            || self.recurring(Kind::OtherSession, 4)
            || self.recurring(Kind::FilterRecovery, 2)
    }

    /// The signals present, in words, for the "retro suggested" hint ("2 corrections, 3 denied tool calls").
    pub fn summary(&self) -> String {
        const WORDS: [(Kind, &str, &str); 10] = [
            (Kind::Missed, "commit that left work out", "commits that left work out"),
            (Kind::Correction, "correction", "corrections"),
            (Kind::Interrupt, "interrupt", "interrupts"),
            (Kind::Denial, "denied tool call", "denied tool calls"),
            (Kind::RepeatedFailure, "repeated failure", "repeated failures"),
            (Kind::ToolError, "failed tool call", "failed tool calls"),
            (Kind::BigOutput, "huge output", "huge outputs"),
            (Kind::RepeatedRead, "repeated read", "repeated reads"),
            (Kind::OtherSession, "clash with another session", "clashes with other sessions"),
            (Kind::FilterRecovery, "filtered output fetched again", "filtered outputs fetched again"),
        ];
        WORDS
            .iter()
            .filter_map(|(k, one, many)| match self.count(*k) {
                0 => None,
                1 => Some(format!("1 {one}")),
                n => Some(format!("{n} {many}")),
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn add(&mut self, kind: Kind, excerpt: &str, context: &str) {
        *self.counts.entry(kind).or_default() += 1;
        let cut = short(excerpt);
        let context = short(context);
        let excerpt = match kind {
            Kind::ToolError | Kind::RepeatedFailure => short(&crate::targets::error_excerpt(excerpt, EXCERPT_CHARS)),
            _ => cut.clone(),
        };
        // From the text as it is kept, because that is all a proposal is measured by later: a signature taken from the
        // whole output may name an error the excerpt lost, and the change would look like it targets something never
        // seen. `cut` is how proposals filed before 2026-12-25 kept a failure.
        self.signatures.extend(crate::targets::signature(kind, &excerpt, &context));
        self.signatures.extend(crate::targets::signature(kind, &cut, &context));
        if self.evidence.iter().filter(|e| e.kind == kind).count() < MAX_EVIDENCE {
            self.evidence.push(Evidence { kind, excerpt, context });
        }
    }
}

/// Signals of one session file.
pub fn from_file(path: &Path) -> SessionSignals {
    let id = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    from_history(&id, &ccx_history::load_history(path, usize::MAX))
}

/// Signals of a saved Codex thread (its `thread/read` entries). The entries already use the same tool names
/// (`Bash`, `Edit`, ...) as Claude's history, so the same detectors apply.
pub fn from_thread(thread_id: &str, entries: &[ccx_proto::codex::ThreadEntry]) -> SessionSignals {
    use ccx_proto::codex::ThreadEntry;
    let h: Vec<HistoryEntry> = entries
        .iter()
        .filter_map(|e| Some(match e {
            ThreadEntry::Pictures(_) => return None,
            ThreadEntry::User(t) => HistoryEntry::Message(Role::User, t.clone()),
            ThreadEntry::Assistant(t) => HistoryEntry::Message(Role::Assistant, t.clone()),
            ThreadEntry::Thinking(t) => HistoryEntry::Thinking(t.clone()),
            ThreadEntry::Tool { id, name, input, result, is_error } => HistoryEntry::Tool { id: id.clone(), name: name.clone(), input: input.clone(), result: result.clone(), is_error: *is_error },
        }))
        .collect();
    from_history(thread_id, &h)
}

pub fn from_history(session_id: &str, entries: &[HistoryEntry]) -> SessionSignals {
    let mut s = SessionSignals { session_id: session_id.into(), ..Default::default() };
    let mut last_assistant = String::new();
    let mut last_call = String::new();
    let mut recoveries = Recoveries::default();
    let mut failed: HashSet<(String, String)> = HashSet::new();
    // Read-only calls that succeeded since the last thing that could have changed a file.
    let mut read_seen: HashSet<(String, String)> = HashSet::new();
    // The last thing that happened was a denied call.
    let mut just_denied = false;
    // The latest thing the person asked, and what the commit check sent back that no commit has answered yet.
    let mut asked = String::new();
    let mut sent_back: Option<String> = None;
    for e in entries {
        let after_denial = std::mem::take(&mut just_denied);
        match e {
            HistoryEntry::Message(Role::Assistant, t) => {
                // Once per message, however often it comes up in it.
                if let Some(sentence) = other_session_report(t) {
                    s.add(Kind::OtherSession, sentence, &last_call);
                }
                last_assistant = t.clone();
            }
            // Another session's words are neither the person's nor a tool call of this one.
            HistoryEntry::Peer(_) | HistoryEntry::Thinking(_) => {}
            HistoryEntry::Message(Role::User, t) => {
                if is_interrupt(t) {
                    // The CLI ends the turn after a denial and says so: one thing the person did, not two.
                    if !after_denial {
                        s.add(Kind::Interrupt, t, &last_assistant);
                    }
                    continue;
                }
                if is_compaction(t) {
                    // What was read before is no longer in the context, so reading it again is not waste.
                    read_seen.clear();
                    continue;
                }
                s.user_turns += 1;
                sent_back = crate::claims::sent_items(t);
                if is_ccx_prompt(t) {
                    continue;
                }
                asked.clone_from(t);
                if !last_assistant.is_empty() && is_correction(t) {
                    s.add(Kind::Correction, t, &last_assistant);
                }
            }
            HistoryEntry::Tool { name, input, result, is_error, .. } => {
                s.tool_calls += 1;
                // Not friction: only what a preference line made from answers is measured by.
                if name == crate::answers::ASK_TOOL {
                    s.signatures.extend(crate::answers::headers(input).filter_map(|h| crate::targets::signature(Kind::Correction, "", &format!("{name} {h}"))));
                }
                let r = result.as_deref().unwrap_or("");
                let call = format!("{name} {}", one_line_input(input));
                last_call.clone_from(&call);
                let recovered = recoveries.observe(name, input, r, &call);
                if let Some(filtered) = &recovered {
                    s.add(Kind::FilterRecovery, &call, filtered);
                }
                // A commit after what the check sent back says it was right.
                if !is_error && matches!(name.as_str(), "Bash" | "PowerShell") && input["command"].as_str().is_some_and(|c| c.contains("commit")) && !crate::claims::hashes(r).is_empty() {
                    if let Some(left_out) = sent_back.take() {
                        s.add(Kind::Missed, &left_out, &asked);
                    }
                }
                // A check refusing is it doing its job, not a failed call.
                if *is_error && r.contains(crate::checks::MARKER) {
                    continue;
                }
                // A refused re-read is the filter working (or counted above when worked around), not a failed call.
                if *is_error && recovery::is_refusal(r) {
                    continue;
                }
                // The tooling, not the project: nothing a project's CLAUDE.md could prevent, so never retro evidence.
                if *is_error && is_harness_failure(r) {
                    continue;
                }
                if !is_error {
                    let len = r.chars().count();
                    if len > BIG_OUTPUT_CHARS {
                        s.big_output_chars += (len - BIG_OUTPUT_CHARS) as u64;
                        s.add(Kind::BigOutput, &format!("{len} characters of output"), &call);
                    }
                    if matches!(name.as_str(), "Read" | "Grep" | "Glob") {
                        if !read_seen.insert((name.clone(), input.to_string())) && recovered.is_none() {
                            s.add(Kind::RepeatedRead, "read again with nothing changed since", &call);
                        }
                    } else if matches!(name.as_str(), "Edit" | "Write" | "MultiEdit" | "NotebookEdit" | "Bash" | "PowerShell") {
                        read_seen.clear();
                    }
                    continue;
                }
                // The call was cut off by an interrupt, which has its own line.
                if r.trim_start().starts_with("Interrupted by the user") {
                    continue;
                }
                if name == "Bash" && is_empty_search(input.get("command").and_then(|c| c.as_str()).unwrap_or_default(), r) {
                    continue;
                }
                if is_denial(r) {
                    just_denied = true;
                    *s.denied_tools.entry(name.clone()).or_default() += 1;
                    s.add(Kind::Denial, r, &call);
                    continue;
                }
                let key = (name.clone(), input.to_string());
                if !failed.insert(key) {
                    s.add(Kind::RepeatedFailure, r, &call);
                } else {
                    s.add(Kind::ToolError, r, &call);
                }
            }
        }
    }
    s.signatures.extend(crate::routines::signatures(entries));
    s
}

/// The first sentence in which Claude says another session is doing, or has done, something in the way. A mere mention
/// of sessions (a feature that handles "another session") does not count: what follows must be an action or its result.
fn other_session_report(text: &str) -> Option<&str> {
    text.split_inclusive(['.', '!', '?', '\n']).map(str::trim).find(|sentence| {
        let low = sentence.to_lowercase().replace('\u{2019}', "'");
        ["another session", "other session"].iter().any(|p| low.match_indices(p).any(|(at, _)| acts(&low[at + p.len()..])))
    })
}

/// Whether the words after "another session" / "other session(s)" describe it acting on the shared checkout.
fn acts(rest: &str) -> bool {
    // "sessions ..." is the plural; "session's" and "sessions'" are possessives.
    let rest = match rest.strip_prefix('s') {
        Some(r) if r.starts_with([' ', '\'']) => r,
        _ => rest,
    };
    if let Some(owned) = rest.strip_prefix("'s ").or_else(|| rest.strip_prefix("' ")) {
        const THEIRS: [&str; 11] = ["uncommitted", "edit", "change", "commit", "test", "build", "work", "half", "in-progress", "unfinished", "untracked"];
        return THEIRS.iter().any(|w| owned.starts_with(w));
    }
    let Some(mut rest) = rest.strip_prefix(' ') else { return false };
    const FILLERS: [&str; 13] = ["is ", "are ", "was ", "has ", "have ", "just ", "also ", "probably ", "still ", "now ", "had ", "already ", "may be "];
    while let Some(r) = FILLERS.iter().find_map(|f| rest.strip_prefix(f)) {
        rest = r;
    }
    const ACTIONS: [&str; 24] = [
        "editing", "edited", "changing", "changed", "modified", "building", "running", "testing", "committing",
        "committed", "working", "partway", "mid-", "renaming", "redesigning", "holds", "holding", "swept", "uncommitted", "unfinished", "wrote", "ran ", "adding", "added",
    ];
    ACTIONS.iter().any(|w| rest.starts_with(w))
}

/// Whether a saved user message is something the person typed: not an interrupt, a compaction summary or a prompt ccx
/// sent for them.
pub(crate) fn is_typed(t: &str) -> bool {
    !is_interrupt(t) && !is_compaction(t) && !is_ccx_prompt(t)
}

fn is_interrupt(t: &str) -> bool {
    t.trim_start().starts_with("[Request interrupted by user")
}

/// A failure caused by the harness itself, such as auto mode giving no verdict because a hook (rtk, ccx's filter)
/// rewrote the call after review, or voided the rest of that response. Text from CLI 2.1.x.
fn is_harness_failure(r: &str) -> bool {
    r.trim_start().starts_with("The server-side auto mode classifier gave no verdict")
}

fn is_denial(r: &str) -> bool {
    let r = r.trim_start();
    r.starts_with("The user denied")
        || r.starts_with("User denied")
        || r.starts_with("The user doesn't want to proceed")
        || r.starts_with("Permission to use")
}

/// The CLI's summary of an earlier part of the conversation, which it saves as a user message.
fn is_compaction(t: &str) -> bool {
    t.trim_start().starts_with("This session is being continued from a previous conversation")
}

/// A message ccx sent for the person: they did not type it, so it is neither a correction nor an instruction they repeat.
/// The texts are in `ccx-app` (`handoff.rs`, `chat/auto_merge_view.rs`).
fn is_ccx_prompt(t: &str) -> bool {
    const OURS: [&str; 4] = ["I am continuing earlier work from a previous session.", "I am moving this work to a fresh session.", "ccx could not merge `", crate::claims::MARKER];
    OURS.iter().any(|p| t.trim_start().starts_with(p))
}

/// Whether a Bash call "failed" only because its last command, a search, found nothing: grep's exit code 1. The answer
/// is right there, and it was the commonest failure in the evidence (a fifth of it, measured 2026-12-25).
fn is_empty_search(command: &str, result: &str) -> bool {
    let Some(output) = result.trim_start().strip_prefix("Exit code 1").filter(|r| !r.starts_with(|c: char| c.is_ascii_digit())) else { return false };
    let (chain, stage) = last_command(command);
    let mut words = stage.split_whitespace().skip_while(|w| matches!(*w, "rtk" | "proxy" | "CCX_RAW=1"));
    if !words.next().is_some_and(|w| matches!(w, "grep" | "egrep" | "fgrep" | "rg")) {
        return false;
    }
    // In `a && grep b` it may be `a` that failed; `cd` says so when it does.
    let output = output.trim();
    let silent = output.is_empty() || output.starts_with("(Bash returned no output)");
    silent || (chain.iter().all(|c| c.trim_start().starts_with("cd ")) && !output.contains("cd: "))
}

/// The last command of a shell script: what `&&` or `||` runs before it, and the last stage of its own pipeline. Knows
/// quotes, but not here-documents: a script that ends in one ends in its marker.
fn last_command(script: &str) -> (Vec<&str>, &str) {
    let s = script.trim_end();
    let (mut chain, mut from, mut quote) = (Vec::new(), 0, None);
    let mut it = s.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        match (quote, c) {
            (Some('"') | None, '\\') => {
                it.next();
            }
            (Some(q), _) if q == c => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, ';' | '\n') => {
                chain.clear();
                from = i + 1;
            }
            (None, '&' | '|') => {
                let double = it.next_if(|n| n.1 == c).is_some();
                match (c, double) {
                    (_, true) => chain.push(&s[from..i]),
                    // `2>&1` and `&>` are redirections.
                    ('&', false) if s[..i].ends_with('>') || s[i + 1..].starts_with('>') => continue,
                    ('&', false) => chain.clear(),
                    _ => {}
                }
                from = i + if double { 2 } else { 1 };
            }
            _ => {}
        }
    }
    (chain, s[from..].trim())
}

/// A user turn that pushes back. Only the start of the message counts, so "no worries" inside a longer request does not.
pub fn is_correction(t: &str) -> bool {
    // Apostrophes are often left out when typing, or curled by the keyboard.
    let first: String = t.trim_start().chars().take(60).filter(|c| !matches!(c, '\'' | '\u{2019}')).collect::<String>().to_lowercase();
    let first = first.trim_start_matches(|c: char| !c.is_alphanumeric());
    const STARTS: [&str; 12] = ["no,", "no.", "no ", "nope", "dont ", "do not", "actually", "instead", "stop", "wrong", "thats not", "not what"];
    if first == "no" || STARTS.iter().any(|p| first.starts_with(p)) {
        // "no worries", "no problem", "no rush" are politeness, not corrections.
        return !["no worries", "no problem", "no rush", "no need to rush"].iter().any(|p| first.starts_with(p));
    }
    ["you didnt", "you forgot", "i said", "i told you", "i meant", "i didnt mean", "i didnt ask", "why did you", "why didnt you", "that broke", "revert"]
        .iter()
        .any(|p| first.starts_with(p))
}

pub(crate) fn one_line_input(v: &serde_json::Value) -> String {
    // The field that says what the call did, when there is one; else the whole input.
    for k in ["command", "file_path", "path", "pattern", "url", "query"] {
        if let Some(s) = v.get(k).and_then(|x| x.as_str()) {
            return s.to_owned();
        }
    }
    v.to_string()
}

fn short(s: &str) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= EXCERPT_CHARS {
        s
    } else {
        format!("{}…", s.chars().take(EXCERPT_CHARS).collect::<String>())
    }
}

/// Instructions the user typed in several sessions of one folder: the strongest hint that something belongs in
/// CLAUDE.md. `sessions` is the user turns of each session. A sentence counts once per session; returns sentences seen
/// in at least `min_sessions` sessions, most frequent first.
pub fn repeated_instructions(sessions: &[Vec<String>], min_sessions: usize) -> Vec<(String, usize)> {
    let mut seen: HashMap<String, (String, usize)> = HashMap::new();
    for turns in sessions {
        let mut here = HashSet::new();
        for t in turns {
            for sentence in t.split(['.', '!', '?', '\n']) {
                let original = sentence.trim();
                let norm = normalise(original);
                if norm.split(' ').count() < 4 || norm.len() > 200 || !here.insert(norm.clone()) {
                    continue;
                }
                seen.entry(norm).or_insert_with(|| (original.to_owned(), 0)).1 += 1;
            }
        }
    }
    let mut v: Vec<(String, usize)> = seen.into_values().filter(|(_, n)| *n >= min_sessions.max(2)).collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    v
}

/// What an item of evidence from across a folder's sessions is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// A sentence typed in several sessions (`excerpt` is the sentence; no `context`).
    Typed,
    /// The same friction met again and again (`context` as in [`Evidence::context`]).
    Friction,
    /// A choice made when asked ([`crate::answers`]; `context` is the question's header).
    Answer,
    /// Commands run one after another in several sessions ([`crate::routines`]; `context` is one such run).
    Routine,
}

/// Something from several sessions of one folder: a sentence the user typed, the same friction (failed command, denied
/// tool, clash with another session, huge output) met again and again, or a choice made when asked. A retro's strongest
/// evidence.
#[derive(Debug, Clone, PartialEq)]
pub struct Recurring {
    pub kind: Kind,
    pub source: Source,
    pub excerpt: String,
    pub context: String,
    /// Distinct sessions it showed up in (for an answer: the sessions that asked anything).
    pub sessions: usize,
}

impl Recurring {
    pub fn typed(sentence: String, sessions: usize) -> Self {
        Recurring { kind: Kind::Correction, source: Source::Typed, excerpt: sentence, context: String::new(), sessions }
    }

    /// The evidence item stored with a proposal that cites this.
    pub fn as_evidence(&self) -> Evidence {
        let context = match self.source {
            Source::Typed => format!("typed in {} sessions", self.sessions),
            Source::Friction => format!("in {} sessions; before: {}", self.sessions, self.context),
            Source::Answer => format!("{} {}", crate::answers::ASK_TOOL, self.context),
            // The steps, which [`crate::targets`] measures the change by.
            Source::Routine => format!("{} {}", crate::routines::MARK, self.excerpt.split_once(" (").map_or(self.excerpt.as_str(), |x| x.0)),
        };
        Evidence { kind: self.kind, excerpt: self.excerpt.clone(), context }
    }
}

/// The key under which evidence of one kind groups across sessions; `None` for what has no stable shape (what the
/// user said is covered by [`repeated_instructions`]).
fn friction_shape(e: &Evidence) -> Option<String> {
    match e.kind {
        // The clash itself recurs, whatever Claude was running when it noticed.
        Kind::OtherSession => Some(String::new()),
        _ => crate::targets::recurring_key(e.kind, &e.excerpt, &e.context),
    }
}

/// Friction that shows up in at least `min_sessions` of `sessions` (counted once per session), most widespread first.
/// This is what one session's retro cannot see: a mistake made every time, not just today.
pub fn recurring_friction(sessions: &[SessionSignals], min_sessions: usize) -> Vec<Recurring> {
    let mut groups: HashMap<(Kind, String), (Evidence, HashSet<usize>)> = HashMap::new();
    for (i, s) in sessions.iter().enumerate() {
        for e in &s.evidence {
            if let Some(shape) = friction_shape(e) {
                groups.entry((e.kind, shape)).or_insert_with(|| (e.clone(), HashSet::new())).1.insert(i);
            }
        }
    }
    let mut v: Vec<Recurring> = groups
        .into_values()
        .filter(|(_, seen)| seen.len() >= min_sessions.max(2))
        .map(|(e, seen)| Recurring { kind: e.kind, source: Source::Friction, excerpt: e.excerpt, context: e.context, sessions: seen.len() })
        .collect();
    v.sort_by(|a, b| b.sessions.cmp(&a.sessions).then_with(|| a.excerpt.cmp(&b.excerpt)));
    v
}

fn normalise(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '`' || c == '-' { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// The user turns of a session file (typed prompts only), for [`repeated_instructions`].
pub fn user_turns(path: &Path) -> Vec<String> {
    ccx_history::load_messages(path, usize::MAX)
        .into_iter()
        .filter(|(r, t)| *r == Role::User && !is_interrupt(t) && !is_compaction(t) && !is_ccx_prompt(t))
        .map(|(_, t)| t)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn user(t: &str) -> HistoryEntry {
        HistoryEntry::Message(Role::User, t.into())
    }
    fn asst(t: &str) -> HistoryEntry {
        HistoryEntry::Message(Role::Assistant, t.into())
    }
    fn tool(name: &str, cmd: &str, result: &str, err: bool) -> HistoryEntry {
        HistoryEntry::Tool { id: "t".into(), name: name.into(), input: json!({ "command": cmd }), result: Some(result.into()), is_error: err }
    }

    #[test]
    fn counts_corrections_interrupts_denials_and_repeats() {
        let h = vec![
            user("build it"),
            asst("I ran cargo build."),
            user("No, use rtk cargo build instead."),
            asst("Running again."),
            tool("Bash", "cargo tst", "error: no such command", true),
            tool("Bash", "cargo tst", "error: no such command", true),
            tool("Bash", "rm -rf target", "The user denied this tool use.", true),
            tool("Bash", "ls", "ok", false),
            user("[Request interrupted by user]"),
            user("no worries, carry on"),
            user("Actually, skip the tests."),
        ];
        let s = from_history("abc", &h);
        assert_eq!(s.count(Kind::Correction), 2, "{s:#?}");
        assert_eq!(s.count(Kind::Interrupt), 1);
        assert_eq!(s.count(Kind::Denial), 1);
        assert_eq!(s.count(Kind::ToolError), 1);
        assert_eq!(s.count(Kind::RepeatedFailure), 1);
        assert_eq!(s.denied_tools.get("Bash"), Some(&1));
        assert_eq!(s.user_turns, 4);
        assert_eq!(s.tool_calls, 4);
        let c = s.evidence.iter().find(|e| e.kind == Kind::Correction).unwrap();
        assert_eq!(c.context, "I ran cargo build.");
        assert!(s.worth_a_retro());
        assert_eq!(s.friction(), 5);
    }

    #[test]
    fn a_search_that_found_nothing_is_not_a_failed_call() {
        for ok in [
            "grep -n foo a.rs",
            "cd \"/c/a b\" && rtk grep -rn \"a;b|c && d\" src",
            "ls src; git diff --stat; rtk proxy git status --short | grep -E 'x|y'",
            "rtk read a.rs 2>&1\nCCX_RAW=1 grep it\\'s b.rs",
        ] {
            assert!(is_empty_search(ok, "Exit code 1\nsome earlier output"), "{ok}");
        }
        for bad in [
            "grep foo a.rs | head -5; cargo build",
            "python build.py && grep x out.txt",
            "grep x a.rs && python run.py",
            "cat > x.py <<'E'\ngrep\nE",
            "mygrep x",
            "",
        ] {
            assert!(!is_empty_search(bad, "Exit code 1\nsome earlier output"), "{bad}");
        }
        assert!(is_empty_search("git fetch -q && grep x a", "Exit code 1 (Bash returned no output)"), "nothing complained");
        assert!(!is_empty_search("cd nowhere && grep x a", "Exit code 1\nbash: line 1: cd: nowhere: No such file or directory"));
        assert!(!is_empty_search("grep x a", "Exit code 2\ngrep: a: No such file or directory"));
        assert!(!is_empty_search("grep x a", "Exit code 127\nnot found"));
        let s = from_history("g", &[user("look"), tool("Bash", "grep x a", "Exit code 1", true), tool("Bash", "grep x a", "Exit code 1", true)]);
        assert!(s.evidence.is_empty() && s.tool_calls == 2, "{s:#?}");
    }

    #[test]
    fn what_the_cli_or_ccx_wrote_is_not_what_the_person_said() {
        let summary = "This session is being continued from a previous conversation that ran out of context. Resume directly.";
        let read = || HistoryEntry::Tool { id: "r".into(), name: "Read".into(), input: json!({ "file_path": "a.rs" }), result: Some("x".into()), is_error: false };
        let s = from_history("c", &[user("go"), read(), user(summary), read(), asst("Done."), user("ccx could not merge `w` into `master` because of conflicts in: a.rs.")]);
        assert_eq!(s.user_turns, 2, "the merge notice starts a turn, the summary does not");
        assert_eq!(s.count(Kind::RepeatedRead), 0, "the first read went with the compaction: {s:#?}");
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("s.jsonl");
        let line = |t: &str| json!({"type":"user","message":{"role":"user","content":t}}).to_string();
        std::fs::write(&f, [line("typed by hand"), line(summary), line("I am continuing earlier work from a previous session. Read the files.")].join("\n")).unwrap();
        assert_eq!(user_turns(&f), ["typed by hand"]);
    }

    #[test]
    fn stopping_at_a_permission_card_counts_once() {
        let denied = tool("Bash", "rm x", "The user doesn't want to proceed with this tool use.", true);
        let s = from_history("d", &[user("go"), denied, user("[Request interrupted by user for tool use]")]);
        assert_eq!((s.count(Kind::Denial), s.count(Kind::Interrupt), s.friction()), (1, 0, 1));
        let cut = tool("Bash", "sleep 9", "Interrupted by the user.", true);
        let s = from_history("i", &[user("go"), cut, user("[Request interrupted by user]")]);
        assert_eq!((s.count(Kind::Denial), s.count(Kind::Interrupt), s.friction()), (0, 1, 1));
    }

    #[test]
    fn corrections_are_heard_without_apostrophes_too() {
        for yes in ["i meant the list above the message box", "why didnt you pull and push? do that", "Why didn\u{2019}t you push?", "Don't do that", "dont do the casing thing", "I didn't mean inline"] {
            assert!(is_correction(yes), "{yes}");
        }
        for no in ["i meaning-checked it", "no worries", "note that it is slow", "donate button please", "can you push it"] {
            assert!(!is_correction(no), "{no}");
        }
    }

    #[test]
    fn the_excerpt_and_the_signature_of_a_long_failure_agree() {
        let noise = "one more line of ordinary output ".repeat(60);
        let s = from_history("l", &[user("go"), tool("Bash", "python x.py", &format!("Exit code 1 {noise} ModuleNotFoundError: No module named PIL"), true)]);
        let e = &s.evidence[0];
        assert!(e.excerpt.contains("ModuleNotFoundError") && e.excerpt.chars().count() <= EXCERPT_CHARS + 1, "{}", e.excerpt);
        assert!(s.signatures.contains(&crate::targets::signature(e.kind, &e.excerpt, &e.context).unwrap()));
        // What a proposal filed before kept: the start of the output only.
        assert!(s.signatures.contains("fail|python|"), "{:?}", s.signatures);
    }

    #[test]
    fn harness_failures_are_not_friction() {
        let h = vec![
            user("look"),
            tool("Bash", "grep x a.rs", "The server-side auto mode classifier gave no verdict for Bash: a hook changed this call's input after auto mode reviewed it.", true),
            tool("Bash", "ls", "The server-side auto mode classifier gave no verdict for Bash: another call in this response was changed after auto mode reviewed it.", true),
        ];
        let s = from_history("abc", &h);
        assert!(s.evidence.is_empty(), "{s:#?}");
        assert_eq!(s.tool_calls, 2);
    }

    #[test]
    fn waste_signals_big_outputs_and_pointless_rereads() {
        let big = "x".repeat(BIG_OUTPUT_CHARS + 500);
        let read = |p: &str| HistoryEntry::Tool { id: "r".into(), name: "Read".into(), input: json!({ "file_path": p }), result: Some("fn main() {}".into()), is_error: false };
        let h = vec![
            user("build"),
            tool("Bash", "cargo build", &big, false),
            read("a.rs"),
            read("a.rs"),
            tool("Edit", "a.rs", "ok", false),
            read("a.rs"),
        ];
        let s = from_history("w", &h);
        assert_eq!(s.count(Kind::BigOutput), 1);
        assert_eq!(s.big_output_chars, 500);
        assert_eq!(s.count(Kind::RepeatedRead), 1, "the read after the edit is legitimate: {s:#?}");
        assert_eq!(s.waste(), 2);
        assert_eq!(s.friction(), 0, "waste is not friction");
        assert!(!s.worth_a_retro());
    }

    #[test]
    fn reports_of_another_session_interfering() {
        let h = vec![
            user("fix the bug"),
            tool("Bash", "cargo test", "ok", false),
            asst("Tests ran. Another session is editing `sidebar.rs`. Another session's commit swept my file."),
            asst("The failure is in another session\u{2019}s uncommitted test, so I left it."),
            asst("Another session had unfinished edits in the same files."),
        ];
        let s = from_history("o", &h);
        assert_eq!(s.count(Kind::OtherSession), 3, "once per message: {s:#?}");
        let first = &s.evidence[0];
        assert_eq!((first.excerpt.as_str(), first.context.as_str()), ("Another session is editing `sidebar.", "Bash cargo test"));
        assert!(!s.worth_a_retro(), "3 clashes are common in a shared checkout and not worth a retro");
        let mut h = h;
        h.push(asst("Another session changed `lib.rs` under me again."));
        assert!(from_history("o", &h).worth_a_retro());
        assert_eq!(s.summary(), "3 clashes with other sessions");
        assert_eq!((s.friction(), s.waste()), (0, 0));
        for talk in [
            "Opening a saved session in another session list switches to it.",
            "The overlay hides when another session is shown.",
            "Block commits that include only the other session's files.",
            "Wakes from other sessions are rate limited.",
            "A live test of the whole path: another session edits line 1 and ChatGPT edits line 8.",
        ] {
            assert_eq!(other_session_report(talk), None, "{talk}");
        }
    }

    #[test]
    fn filtered_output_fetched_again_is_waste() {
        let note = "PreToolUse:Read hook error: [ccx read-dedup] already shown";
        let read = |result: &str, err: bool| HistoryEntry::Tool { id: "r".into(), name: "Read".into(), input: json!({ "file_path": "a.rs" }), result: Some(result.into()), is_error: err };
        let h = vec![
            tool("Bash", "git diff", "[+9 lines omitted]", false),
            tool("Bash", "rtk proxy git diff", "all of it", false),
            read("fn a() {}", false),
            read(note, true),
            read("fn a() {}", false),
            tool("Bash", "cargo test", "ccx: 1 failed\n[full output: C:/x/ccx/tee/1-2.txt]", true),
            tool("Bash", "cat C:/x/ccx/tee/1-2.txt", "the panic", false),
        ];
        let s = from_history("f", &h);
        assert_eq!(s.count(Kind::FilterRecovery), 3, "{s:#?}");
        assert_eq!((s.count(Kind::ToolError), s.count(Kind::RepeatedRead)), (1, 0), "only the failed test is an error");
        let first = &s.evidence[0];
        assert_eq!((first.excerpt.as_str(), first.context.as_str()), ("Bash rtk proxy git diff", "Bash git diff"));
        assert!(s.worth_a_retro());
        assert_eq!(s.waste(), 3);
    }

    #[test]
    fn long_sessions_need_a_rate_not_just_a_count() {
        let big = "x".repeat(BIG_OUTPUT_CHARS + 1);
        let mut h = vec![user("go")];
        for _ in 0..3 {
            h.push(tool("Bash", "cat a", &big, false));
        }
        assert!(from_history("short", &h).worth_a_retro(), "3 of 3 calls");
        for i in 0..177 {
            h.push(tool("Bash", &format!("ls {i}"), "ok", false));
        }
        let s = from_history("long", &h);
        assert_eq!((s.count(Kind::BigOutput), s.tool_calls), (3, 180));
        assert!(!s.worth_a_retro(), "3 in 180 calls is under 5%");
        for _ in 0..8 {
            h.push(tool("Bash", "cat b", &big, false));
        }
        assert!(from_history("long", &h).worth_a_retro(), "11 in 188 calls is over 5%");
        // What the person felt does not depend on length.
        let mut h = vec![user("go")];
        h.extend((0..200).map(|i| tool("Bash", &format!("ls {i}"), "ok", false)));
        // A correction answers something the agent said.
        h.push(asst("Done."));
        h.push(user("No, not like that."));
        h.push(user("No, stop."));
        assert!(from_history("felt", &h).worth_a_retro());
    }

    #[test]
    fn work_left_out_counts_only_when_a_commit_answers_the_check() {
        let commit = |out: &str| tool("Bash", "git commit -m x", out, false);
        let sent = crate::claims::send_back(&["abc1234".into()], &["The flag is not read.".into()]);
        let fixed = from_history("a", &[user("add the flag and read it"), commit("[master abc1234] x"), user(&sent), asst("No, you are right; fixing."), commit("[master def5678] y")]);
        assert_eq!((fixed.count(Kind::Missed), fixed.count(Kind::Correction), fixed.friction()), (1, 0, 0), "{fixed:#?}");
        let e = fixed.evidence.iter().find(|e| e.kind == Kind::Missed).unwrap();
        assert_eq!((e.excerpt.as_str(), e.context.as_str()), ("The flag is not read.", "add the flag and read it"));
        assert!(fixed.summary().contains("1 commit that left work out"));
        // Disputed, or answered only after the person moved on.
        let disputed = from_history("b", &[user("add it"), user(&sent), asst("It is read in main.rs."), user("ok, now the docs"), commit("[master 9999999] docs")]);
        assert_eq!(disputed.count(Kind::Missed), 0);
    }

    #[test]
    fn first_prompt_is_never_a_correction() {
        let s = from_history("x", &[user("No tests yet; add some.")]);
        assert_eq!(s.count(Kind::Correction), 0);
        assert!(!s.worth_a_retro());
    }

    #[test]
    fn deny_fixture_is_seen_as_a_denial() {
        // The recorded stream (not a history file) has the same tool_result shape.
        let line = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/claude/perm_deny.jsonl")).unwrap();
        assert!(line.contains("\"content\":\"User denied in probe\",\"is_error\":true"));
        assert!(is_denial("User denied in probe"));
    }

    #[test]
    fn repeated_instructions_need_several_sessions() {
        let a = vec!["Please run cargo through rtk. Then fix it.".to_owned()];
        let b = vec!["please run cargo through RTK!".to_owned(), "please run cargo through rtk".to_owned()];
        let c = vec!["Then fix it".to_owned()];
        let r = repeated_instructions(&[a, b, c], 2);
        assert_eq!(r, vec![("Please run cargo through rtk".to_owned(), 2)]);
    }

    fn with(id: &str, ev: &[(Kind, &str, &str)]) -> SessionSignals {
        let mut s = SessionSignals { session_id: id.into(), ..Default::default() };
        for (k, ex, ctx) in ev {
            s.add(*k, ex, ctx);
        }
        s
    }

    #[test]
    fn friction_that_recurs_across_sessions_is_grouped_by_command_shape() {
        let a = with("a", &[(Kind::ToolError, "exit 1", "Bash cargo test -p one"), (Kind::ToolError, "exit 1", "Bash cargo test -p one"), (Kind::Correction, "No, use rtk", "x")]);
        let b = with("b", &[(Kind::ToolError, "exit 1", "Bash cargo test --workspace"), (Kind::OtherSession, "Another session is editing it.", "Bash git status")]);
        let c = with("c", &[(Kind::ToolError, "exit 1", "Bash cargo test"), (Kind::OtherSession, "The other session's build holds the lock.", "Bash cargo build"), (Kind::ToolError, "no such file", "Read C:/x/y.rs")]);
        let r = recurring_friction(&[a, b, c], 2);
        // Once per session however often it happens; different arguments of one command are one pattern; one-offs and
        // what the user said (a correction) are left out.
        assert_eq!(r.len(), 2, "{r:?}");
        assert_eq!((r[0].kind, r[0].sessions), (Kind::ToolError, 3));
        assert_eq!((r[1].kind, r[1].sessions), (Kind::OtherSession, 2));
        assert!(recurring_friction(&[with("a", &[(Kind::ToolError, "e", "Bash make")])], 3).is_empty());
        assert_eq!(r[0].as_evidence().context, "in 3 sessions; before: Bash cargo test -p one");
    }
}
