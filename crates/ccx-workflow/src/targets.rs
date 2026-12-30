//! What a change was meant to stop (W6, no tokens): a signature per kind of failure, how many sessions hit it before
//! and after the change, and whether an accepted rule has earned its place.
//!
//! Friction per session is too rare to show whether one rule worked, so a proposal is judged by its own evidence. A
//! signature is derived from an evidence item (or from the same event in a session), so proposals filed before this
//! existed are measured too. Corrections and interrupts are what a person typed, and clashes with other sessions depend
//! on what else was running; a rule cannot be judged by either, so they have no signature.
//!
//! A signature that matched too little would make a working rule look unused, so when in doubt it is the broader one:
//! a failed command with no recognisable message counts as any failure of that program.

use std::collections::{BTreeSet, HashSet};

use crate::inbox::{Proposal, Status};
use crate::signals::{Evidence, Kind};

/// Sessions counted on each side of the accept time, newest first.
pub const WINDOW: usize = 30;
/// Fewest sessions before a change for its "before" figure to mean anything.
const MIN_BEFORE: u32 = 3;
/// Fewest sessions since a change before it is called helped, flat or worse.
pub const MIN_JUDGED: u32 = 5;
/// Fewest sessions since before a rule that did not lower the rate is offered for removal.
const MIN_INEFFECTIVE: u32 = 10;
/// Fewest hits on each side for a failure to count as still recurring; one or two are noise.
const RECURS: u32 = 3;
/// Sessions without the failure since, and before, for a rule to count as guarding against a one-off.
const QUIET: u32 = WINDOW as u32;
const QUIET_BEFORE: u32 = 10;
/// Words of an error message that identify it.
const ERROR_WORDS: usize = 6;
/// Shell messages that say what went wrong without an `error:` label.
const SHELL_ERRORS: [&str; 5] = ["is a directory", "no such file or directory", "command not found", "unexpected eof", "permission denied"];
/// How a message from the harness (not from the command that ran) starts.
const HARNESS: [&str; 5] = ["<tool_use_error>", "PreToolUse:", "Permission ", "This session ", "The server-side "];

/// The signature of one event: `context` is the call it happened in ("Bash git status"), `excerpt` what was said. For
/// [`Kind::FilterRecovery`] the call is in `excerpt`.
pub fn signature(kind: Kind, excerpt: &str, context: &str) -> Option<String> {
    // Evidence that recurred across sessions says so before the call.
    let context = context.split_once("; before: ").filter(|_| context.starts_with("in ")).map_or(context, |x| x.1);
    let (tool, cmd) = context.split_once(char::is_whitespace).unwrap_or((context, ""));
    if tool.is_empty() {
        return None;
    }
    Some(match kind {
        // A routine a script replaces: a session hits it when it goes through the calls one by one.
        Kind::Correction if tool == crate::routines::MARK => format!("{tool}|{cmd}"),
        // A preference taken from answers targets the question: a session hits it when it asks one of that header again.
        Kind::Correction if tool == crate::answers::ASK_TOOL => format!("asked|{}", cmd.to_lowercase()),
        // What was left out of a commit has no shape either: the commit check's own record measures it.
        Kind::Correction | Kind::Interrupt | Kind::OtherSession | Kind::Missed => return None,
        Kind::ToolError | Kind::RepeatedFailure => {
            let words = error_words(tool, excerpt);
            // A message of its own says what went wrong wherever it was; without one, only the program does.
            if words.len() >= 2 {
                format!("fail|{tool}|{}", words.join(" "))
            } else {
                format!("fail|{}|{}", program(tool, cmd), words.join(" "))
            }
        }
        Kind::Denial => format!("denied|{}", program(tool, cmd)),
        Kind::BigOutput => match std::path::Path::new(cmd).extension().filter(|_| tool == "Read") {
            Some(x) => format!("big|{tool}|{}", x.to_string_lossy().to_lowercase()),
            None => format!("big|{}", printer(tool, cmd)?),
        },
        Kind::RepeatedRead => format!("reread|{tool}"),
        Kind::FilterRecovery => {
            let (tool, cmd) = excerpt.split_once(char::is_whitespace).unwrap_or((excerpt, ""));
            format!("refetch|{}", program(tool, cmd))
        }
    })
}

/// Whether a signature names one failure: a message of its own, or a call the user denied. Without a message it is any
/// failure of that program, the shell's own messages ("no such file or directory") come from any command, and a huge
/// output or a repeated read is any of that program or file type.
fn exact(signature: &str) -> bool {
    match signature.split('|').collect::<Vec<_>>()[..] {
        ["fail", _, words] => !words.is_empty() && !SHELL_ERRORS.contains(&words),
        ["denied", _] => true,
        // The very same calls, still made one by one, is the change not working.
        ["routine", _] => true,
        _ => false,
    }
}

/// Whether a signature says what went wrong closely enough to mean the same thing in another project: not a bare
/// program failure, nor a shell message any command prints.
pub(crate) fn names_a_cause(signature: &str) -> bool {
    !signature.ends_with('|') && !signature.strip_prefix("fail|").and_then(|s| s.split_once('|')).is_some_and(|(_, words)| SHELL_ERRORS.contains(&words))
}

/// The signatures a proposal's evidence targets.
pub fn of_evidence(evidence: &[Evidence]) -> BTreeSet<String> {
    evidence.iter().filter_map(|e| signature(e.kind, &e.excerpt, &e.context)).collect()
}

/// What makes two events the same across sessions when looking for friction that recurs: their [`signature`], made
/// narrower where that is too broad to be one pattern. A huge or repeated `Read` is about its file (whatever worktree it
/// is in), and a failure that says nothing is about the program and what it was told to do. `None` when nothing stable is
/// left, such as an inline script that failed without a message.
pub(crate) fn recurring_key(kind: Kind, excerpt: &str, context: &str) -> Option<String> {
    let sig = signature(kind, excerpt, context)?;
    let (tool, cmd) = context.split_once(char::is_whitespace).unwrap_or((context, ""));
    let shell_message = sig.strip_prefix("fail|").and_then(|s| s.split_once('|')).map(|x| x.1).filter(|w| SHELL_ERRORS.contains(w));
    match kind {
        // A missing file is `grep` with a guessed path or `python` run from the wrong folder: not one mistake.
        Kind::ToolError | Kind::RepeatedFailure if shell_message.is_some() => Some(match shell_message.and_then(|m| complainer(excerpt, m)) {
            Some(program) => format!("{sig}|{program}"),
            None => sig,
        }),
        Kind::BigOutput | Kind::RepeatedRead if tool == "Read" => Some(format!("{sig}|{}", cmd.rsplit(['/', '\\']).next().unwrap_or(cmd).to_lowercase())),
        Kind::ToolError | Kind::RepeatedFailure if sig.ends_with('|') && matches!(tool, "Bash" | "PowerShell") => {
            let (name, words) = first_command(cmd)?;
            match words.first() {
                // The signature names the subcommand.
                _ if SUBCOMMANDS.contains(&name.as_str()) => Some(sig),
                // Whatever failed came after it.
                _ if matches!(name.as_str(), "echo" | "printf" | "cat") => None,
                None => Some(sig),
                // `python - <<EOF`, `bash -c "..."`: what ran is the script's text.
                Some(w) if w.starts_with(['-', '<', '>', '$', '"', '\'']) => None,
                Some(w) => Some(format!("{sig}{w}")),
            }
        }
        _ => Some(sig),
    }
}

/// The program that printed a shell message, from the message itself (`/usr/bin/grep: x: Is a directory`): in a chain
/// it need not be the first one run. `None` when the excerpt does not show it.
fn complainer(excerpt: &str, message: &str) -> Option<&'static str> {
    const PROGRAMS: [&str; 10] = ["grep", "cat", "ls", "cd", "sed", "head", "wc", "rm", "cp", "python"];
    let low = excerpt.to_ascii_lowercase();
    low.match_indices(message).find_map(|(at, _)| {
        let before = &low[..at];
        // Only Python words it so, also when the excerpt has cut its name off.
        if before.ends_with("[errno 2] ") {
            return Some("python");
        }
        // The nearest `name:` or `...\name.exe:` before the message.
        before.split_whitespace().rev().find_map(|w| {
            let name = w.strip_suffix(':')?.rsplit(['/', '\\']).next()?;
            let name = name.strip_suffix(".exe").unwrap_or(name);
            PROGRAMS.into_iter().find(|p| *p == name)
        })
    })
}

/// Programs whose first word is a subcommand.
const SUBCOMMANDS: [&str; 7] = ["cargo", "git", "dotnet", "npm", "pnpm", "gh", "go"];

/// For a shell call, the first program it really runs (past `cd`, `rtk` and the like), with the subcommand of tools
/// that have one; else the tool's name.
pub(crate) fn program(tool: &str, cmd: &str) -> String {
    if !matches!(tool, "Bash" | "PowerShell") {
        return tool.to_owned();
    }
    first_command(cmd).map_or_else(|| tool.to_owned(), |(name, words)| named(name, &words))
}

fn named(name: String, words: &[&str]) -> String {
    if SUBCOMMANDS.contains(&name.as_str()) {
        if let Some(sub) = words.iter().find(|w| !w.starts_with('-') && !w.contains(['/', '\\', '"', '\''])) {
            return format!("{name} {sub}");
        }
    }
    name
}

/// [`program`] for a huge output: the first one that can have printed it, past `echo`, `printf` and a `cat` that writes
/// a file. `None` when a here-document hides where that write ends, so nothing says what printed.
fn printer(tool: &str, cmd: &str) -> Option<String> {
    if !matches!(tool, "Bash" | "PowerShell") {
        return Some(tool.to_owned());
    }
    for (name, words) in commands(cmd) {
        match name.as_str() {
            "echo" | "printf" => {}
            "cat" if words.iter().any(|w| w.starts_with('>') || w.starts_with("1>")) => {
                if words.iter().any(|w| w.contains("<<")) {
                    return None;
                }
            }
            _ => return Some(named(name, &words)),
        }
    }
    None
}

/// The first program a shell command really runs, past `cd`, `rtk` and the like, and the words it was given.
fn first_command(cmd: &str) -> Option<(String, Vec<&str>)> {
    commands(cmd).next()
}

/// Each program of a chain or pipeline, as [`first_command`] reads them.
fn commands(cmd: &str) -> impl Iterator<Item = (String, Vec<&str>)> {
    cmd.split(['&', ';', '|', '\n']).filter_map(|part| {
        let mut rest = part.trim_start();
        // `cd <dir>`, also when a newline that separated it from the command was collapsed into a space.
        while let Some(arg) = ["cd ", "Set-Location "].iter().find_map(|c| rest.strip_prefix(c)) {
            let arg = arg.trim_start();
            let end = match arg.chars().next() {
                Some(q @ ('"' | '\'')) => arg[1..].find(q).map_or(arg.len(), |i| i + 2),
                _ => arg.find(char::is_whitespace).unwrap_or(arg.len()),
            };
            rest = arg[end..].trim_start();
        }
        let mut words = rest.split_whitespace().skip_while(|w| matches!(*w, "rtk" | "proxy" | "timeout") || w.contains('=') || w.chars().all(|c| c.is_ascii_digit()));
        let first = words.next()?;
        let name = first.trim_matches(['"', '\'']).rsplit(['/', '\\']).next().unwrap_or(first).to_lowercase();
        Some((name.strip_suffix(".exe").unwrap_or(&name).to_owned(), words.collect()))
    })
}

/// Marks what [`error_excerpt`] left out.
const CUT: &str = " \u{2026} ";

/// The part of a failed call's output worth keeping as evidence, at most about `max` characters: around the message that
/// says what went wrong (the first one [`error_words`] would use), else the start and the end, where a script that printed
/// a lot before failing says so. A message from the harness keeps its start.
pub(crate) fn error_excerpt(message: &str, max: usize) -> String {
    let text = message.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max || HARNESS.iter().any(|h| text.starts_with(h)) {
        return text;
    }
    let low = text.to_ascii_lowercase();
    let label = low.split_inclusive(' ').scan(0, |at, w| {
        let from = *at;
        *at += w.len();
        Some((from, w.trim_end()))
    });
    let label = label.filter(|(_, w)| w.ends_with("error:") || w.starts_with("error[") || *w == "fatal:").map(|(at, _)| at).next();
    let at = label.or_else(|| SHELL_ERRORS.iter().filter_map(|p| low.find(p)).min());
    let head = max / 3;
    let from = match at {
        // Lower-casing ASCII only keeps byte positions, so `at` is a boundary of `text` too.
        Some(at) => text[..at].chars().count().saturating_sub(max / 5),
        None => chars.len() + CUT.chars().count() - (max - head),
    };
    if from <= head {
        return text;
    }
    // The exit code first, so it still reads as a failed call.
    let head: String = chars[..if at.is_some() { max / 10 } else { head }].iter().collect();
    format!("{head}{CUT}{}", chars[from..].iter().collect::<String>())
}

/// The words that identify an error message: from its `error:` when it has one, without paths, numbers or the
/// harness's wrapping, which differ from session to session. Empty when a command only printed output.
fn error_words(tool: &str, message: &str) -> Vec<String> {
    let mut text = message.trim();
    if let Some(rest) = text.strip_prefix("Exit code ") {
        text = rest.trim_start_matches(|c: char| c.is_ascii_digit()).trim_start();
    }
    let harness = HARNESS.iter().any(|h| text.starts_with(h));
    let text = text.replace("<tool_use_error>", " ").replace("</tool_use_error>", " ");
    let mut text = text.trim();
    if text.starts_with("PreToolUse:") {
        text = text.split_once("hook error:").map_or(text, |x| x.1);
    }
    let all: Vec<&str> = text.split_whitespace().collect();
    let labelled = all.iter().position(|w| {
        let w = w.to_lowercase();
        w.ends_with("error:") || w.starts_with("error[") || w == "fatal:"
    });
    if labelled.is_none() && !harness && matches!(tool, "Bash" | "PowerShell") {
        let low = text.to_lowercase();
        return SHELL_ERRORS.iter().find(|p| low.contains(*p)).map(|p| p.split(' ').map(str::to_owned).collect()).unwrap_or_default();
    }
    all[labelled.unwrap_or(0)..]
        .iter()
        // Nor `name:` prefixes, which mostly name a file or a program; the error's own label stays.
        .filter(|w| !w.ends_with(':') || w.to_lowercase().ends_with("error:") || **w == "fatal:")
        .filter(|w| !w.contains(['/', '\\']) && !w.contains(|c: char| c.is_ascii_digit()))
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase())
        .filter(|w| w.chars().count() > 1)
        .take(ERROR_WORDS)
        .collect()
}

/// One saved session, as far as measuring goes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Seen {
    pub id: String,
    pub modified_ms: u64,
    /// The signatures of everything that went wrong in it (`SessionSignals::signatures`).
    pub signatures: HashSet<String>,
}

/// Sessions that hit what a change targets, before and after it was accepted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Hits {
    pub before: u32,
    pub before_n: u32,
    pub after: u32,
    pub after_n: u32,
    /// The change came from a call the user denied: one instance of that matters, so it is never called a one-off.
    pub denied: bool,
    /// Part of what the change targets leaves no trace the signatures can follow (a clash, something the user typed, a
    /// command that only printed output), so "not seen" proves nothing and it is never called a one-off.
    pub blind: bool,
    /// Of `before` and `after`, the sessions that hit the very same failure ([`exact`]). Any failure of `python` counts
    /// in the figures above, which is no sign that a rule about one script does not work.
    pub same_before: u32,
    pub same_after: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Helped,
    Flat,
    Hurt,
}

/// The most often chance alone may give a difference for it to be called one.
const CHANCE: f64 = 0.1;

/// Whether `a` hits in `n` sessions against `c` in `m` is too few to be chance: the probability that as few or fewer of
/// all `a + c` hits land on the first side when the side makes no difference (Fisher's exact test, one side).
pub(crate) fn unlikely_low(a: u32, n: u32, c: u32, m: u32) -> bool {
    fn choose(n: u32, k: u32) -> f64 {
        (0..k).fold(1.0, |x, i| x * f64::from(n - i) / f64::from(i + 1))
    }
    let hits = a + c;
    let ways: f64 = (hits.saturating_sub(m)..=a).map(|x| choose(n, x) * choose(m, hits - x)).sum();
    ways <= CHANCE * choose(n + m, hits)
}

impl Hits {
    fn rates(&self) -> (f32, f32) {
        (self.before as f32 / self.before_n.max(1) as f32, self.after as f32 / self.after_n.max(1) as f32)
    }

    /// `None` while there is not enough on either side, the failure was never seen before (then there is nothing it
    /// could have lowered, and "0 after" would read as a success), or the difference could well be chance.
    pub fn verdict(&self) -> Option<Verdict> {
        if self.before == 0 || self.before_n < MIN_BEFORE || self.after_n < MIN_JUDGED {
            return None;
        }
        let (b, a) = self.rates();
        let (same_b, same_a) = self.same().rates();
        // Any failure of its program, or any big read of its file type, comes and goes with the work done. Falling, it
        // takes the targeted failure with it; rising says nothing, so only that failure itself can make a change worse.
        if same_a >= same_b + 0.2 && self.same_after >= 2 {
            return unlikely_low(self.same_before, self.before_n, self.same_after, self.after_n).then_some(Verdict::Hurt);
        }
        if a <= b / 2.0 {
            return unlikely_low(self.after, self.after_n, self.before, self.before_n).then_some(Verdict::Helped);
        }
        Some(Verdict::Flat)
    }

    /// Enough was counted on both sides, and the difference is not one a verdict may rest on. Such a change is not to be
    /// judged by a rougher figure instead.
    pub fn by_chance(&self) -> bool {
        self.before > 0 && self.before_n >= MIN_BEFORE && self.after_n >= MIN_JUDGED && self.verdict().is_none()
    }

    /// The same figures counting only the very same failure.
    fn same(&self) -> Hits {
        Hits { before: self.same_before, after: self.same_after, ..*self }
    }

    /// "hit in 10 of 20 sessions before, 1 of 20 after"; only the second half when no session from before is left. A rise
    /// with none of the targeted failure in it says so, since it is no mark against the change.
    pub fn summary(&self) -> String {
        if self.before_n == 0 {
            return format!("hit in {} of {} sessions since", self.after, self.after_n);
        }
        let (b, a) = self.rates();
        let other = if a >= b + 0.2 && self.same_after == 0 { " (none of them the same failure)" } else { "" };
        format!("hit in {} of {} sessions before, {} of {} after{other}", self.before, self.before_n, self.after, self.after_n)
    }

    /// Why a rule that has been in force this long should be considered for removal, if it should.
    pub fn retire_reason(&self) -> Option<String> {
        // Seen before and gone since is a rule that works, and is kept.
        if !self.denied && !self.blind && self.before == 0&& self.before_n >= QUIET_BEFORE && self.after == 0 && self.after_n >= QUIET {
            return Some(format!("The failure it targets was not seen in {} sessions before it was added or {} since, so it looks like a one-off. The line is sent with every request.", self.before_n, self.after_n));
        }
        let same = self.same();
        let (b, a) = same.rates();
        let ineffective = same.after_n >= MIN_INEFFECTIVE && same.before_n >= MIN_BEFORE && same.before >= RECURS && same.after >= RECURS && a >= b * 0.75;
        ineffective.then(|| format!("The failure it targets still happens ({}), so the rule is not doing its job.", same.summary()))
    }
}

/// Which of a folder's sessions [`measure`] needs for changes accepted at `accepted_ms`, given when each session was
/// last written: a window each side of every change, so the rest are not read. One extra per side covers the source
/// session being left out.
pub fn wanted(modified_ms: &[u64], accepted_ms: &[u64]) -> HashSet<usize> {
    let mut newest: Vec<usize> = (0..modified_ms.len()).collect();
    newest.sort_by_key(|&i| std::cmp::Reverse(modified_ms[i]));
    let mut out = HashSet::new();
    for &at in accepted_ms {
        for after in [false, true] {
            out.extend(newest.iter().copied().filter(|&i| (modified_ms[i] > at) == after).take(WINDOW + 1));
        }
    }
    out
}

/// How the sessions went around an accepted proposal. `None` when it is not accepted or its evidence has no signature.
/// The session the proposal came from is left out: it hit the failure by definition. After a trial, "before" ends where
/// the trial began: half of its sessions already had the line.
pub fn measure(p: &Proposal, sessions: &[Seen]) -> Option<Hits> {
    let Status::Accepted { at_unix_ms, .. } = p.status else { return None };
    let want = of_evidence(&p.evidence);
    if want.is_empty() {
        return None;
    }
    let mut newest: Vec<&Seen> = sessions.iter().filter(|s| s.id != p.session_id).collect();
    newest.sort_by_key(|s| std::cmp::Reverse(s.modified_ms));
    let before_ms = p.trial_since.unwrap_or(at_unix_ms);
    let count = |after: bool| {
        let side: Vec<&&Seen> = newest.iter().filter(|s| if after { s.modified_ms > at_unix_ms } else { s.modified_ms <= before_ms }).take(WINDOW).collect();
        let hit = |only_exact: bool| side.iter().filter(|s| want.iter().any(|w| (!only_exact || exact(w)) && s.signatures.contains(w))).count() as u32;
        (hit(false), hit(true), side.len() as u32)
    };
    let ((before, same_before, before_n), (after, same_after, after_n)) = (count(false), count(true));
    // A failure signature ending in `|` has no message: it is only the program, not what went wrong.
    let blind = p.evidence.iter().any(|e| signature(e.kind, &e.excerpt, &e.context).is_none_or(|s| s.ends_with('|')));
    Some(Hits { before, before_n, after, after_n, denied: p.evidence.iter().any(|e| e.kind == Kind::Denial), blind, same_before, same_after })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::retro::ProposalKind;

    fn fail(cmd: &str, out: &str) -> String {
        signature(Kind::ToolError, out, &format!("Bash {cmd}")).unwrap()
    }

    #[test]
    fn the_same_failure_has_one_signature_across_folders_and_files() {
        let a = fail("cd \"/c/a b/repo\" && rtk grep -n x forge/porttest", "Exit code 2\n/usr/bin/grep: forge/porttest: Is a directory");
        let b = fail("rtk grep -n y src", "Exit code 2 /usr/bin/grep: src: Is a directory");
        assert_eq!(a, b);
        assert_eq!(a, "fail|Bash|is a directory");
        assert_eq!(fail("cd /x && rtk grep -n z a", "Exit code 1 pub fn highlighter(self) {"), "fail|grep|", "output is not a message");
        assert_ne!(a, fail("rtk grep -n y src", "Exit code 2 /usr/bin/grep: src: No such file or directory"));
        let read = |f: &str| signature(Kind::ToolError, "<tool_use_error>File has not been read yet. Read it first before writing to it.</tool_use_error>", &format!("Edit {f}")).unwrap();
        assert_eq!(read("C:/a.rs"), read("C:/b.py"));
        assert_eq!(fail("cargo test -p a", "Exit code 101 Compiling a v0.1.0\nerror: could not compile `a`"), fail("cargo test", "Exit code 101\nerror: could not compile `b`"));
        // No message: the program is all there is to go on.
        assert_eq!(fail("cd /x && cargo test --workspace", "Exit code 1"), "fail|cargo test|");
        assert_ne!(fail("cargo build", "Exit code 1"), fail("cargo test", "Exit code 1"));
    }

    #[test]
    fn shell_programs_are_found_past_cd_and_wrappers() {
        for (cmd, want) in [
            ("cd \"/c/Users/R P/repo\" rtk proxy cat a.py b.py", "cat"),
            ("cd /x; timeout 60 rtk git --no-pager log", "git log"),
            ("FOO=1 '/d/bin/ccx.exe' commit-mine -m x", "ccx"),
            ("cd /x", "Bash"),
        ] {
            assert_eq!(program("Bash", cmd), want, "{cmd}");
        }
        assert_eq!(program("Read", "C:/x.rs"), "Read");
    }

    #[test]
    fn a_huge_output_is_not_put_on_a_command_that_printed_none() {
        let big = |cmd: &str| signature(Kind::BigOutput, "9", &format!("Bash {cmd}"));
        assert_eq!(big("cat > a.py <<'EOF' import json EOF python a.py"), None, "where the file ends is lost");
        assert_eq!(big("cat <<EOF > a.py x EOF"), None);
        assert_eq!(big("echo == a ; cat a.rs").as_deref(), Some("big|cat"));
        assert_eq!(big("cat a b > all.txt && rtk grep x all.txt").as_deref(), Some("big|grep"));
        assert_eq!(big("cat a.rs 2>/dev/null").as_deref(), Some("big|cat"));
        assert_eq!(big("cat <<EOF a EOF").as_deref(), Some("big|cat"), "printed, not written");
        assert_eq!(big("echo hi"), None);
    }

    #[test]
    fn a_long_failure_keeps_its_message_and_its_signature() {
        let noise = "scanned one more file and it was fine ".repeat(40);
        let labelled = error_excerpt(&format!("Exit code 1\n{noise}\nTraceback:\nModuleNotFoundError: No module named 'PIL'\n{noise}"), 300);
        assert!(labelled.starts_with("Exit code 1") && labelled.contains("ModuleNotFoundError: No module named 'PIL'"), "{labelled}");
        assert!(labelled.find("ModuleNotFoundError").unwrap() < 200, "it survives being cut to 300 characters");
        let shell = error_excerpt(&format!("Exit code 2 {noise} /usr/bin/ls: cannot access 'x': No such file or directory"), 300);
        assert!(shell.contains("No such file or directory"), "{shell}");
        let plain = error_excerpt(&format!("Exit code 1 {noise} 3 tests did not pass"), 300);
        assert!(plain.starts_with("Exit code 1") && plain.ends_with("3 tests did not pass"), "{plain}");
        assert_eq!(plain.chars().count(), 300);
        assert_eq!(error_excerpt("Exit code 1 short", 300), "Exit code 1 short");
        // What the harness says is all in its first words.
        let harness = format!("<tool_use_error>File has not been read yet. {noise}");
        assert!(error_excerpt(&harness, 300).starts_with("<tool_use_error>File has not been read yet."));
        // Multi-byte text around the message is no problem.
        assert!(error_excerpt(&format!("Exit code 1 {} fatal: bad object", "é→ü ".repeat(200)), 300).ends_with("fatal: bad object"));
    }

    #[test]
    fn what_recurs_is_told_apart_by_script_and_file_not_by_the_folder_it_ran_in() {
        let key = |kind, excerpt: &str, context: &str| recurring_key(kind, excerpt, context);
        let fail = |cmd: &str| key(Kind::ToolError, "Exit code 1 changed two files", &format!("Bash {cmd}"));
        assert_eq!(fail("cd \"/c/a b/repo\" && python tools/patch.py x"), fail("python tools/patch.py y"));
        assert_ne!(fail("cd /c/repo && python tools/patch.py x"), fail("cd /c/repo && python tools/run.py unit"), "only `cd` in common");
        assert_eq!(fail("python - <<'E' print(1)"), None);
        assert_eq!(fail("cat > x.py <<'E' import os"), None);
        assert_eq!(fail("cargo test -p one"), fail("cargo test --workspace"));
        let missing = |cmd: &str| key(Kind::ToolError, "Exit code 2 /usr/bin/ls: cannot access 'x': No such file or directory", &format!("Bash {cmd}"));
        assert_eq!(missing("ls x"), missing("cd /y; rtk grep a x"), "a message says what went wrong wherever it was");
        let said = |excerpt: &str| key(Kind::ToolError, excerpt, "Bash cat a; rtk grep b x").unwrap();
        let grep = said("Exit code 2 ok /usr/bin/grep: src/x: No such file or directory");
        assert!(grep.ends_with("|no such file or directory|grep"), "{grep}");
        let python = said(r"Exit code 2 C:\Python315\python.exe: can't open file 'D:\\t.py': [Errno 2] No such file or directory");
        assert!(python.ends_with("|python"), "{python}");
        assert!(said("Exit code 2 … tools/x.py': [Errno 2] No such file or directory").ends_with("|python"));
        assert!(said("Exit code 2 … a/b.java: No such file or directory").ends_with("|no such file or directory"), "the program was cut off");
        let read = |p: &str| key(Kind::BigOutput, "30000 characters of output", &format!("Read {p}"));
        assert_eq!(read("C:\\repo\\docs\\plan.md"), read("C:/repo/.claude/worktrees/w/docs/plan.md"));
        assert_ne!(read("C:/repo/docs/plan.md"), read("C:/repo/docs/other.md"));
    }

    #[test]
    fn kinds_without_a_shape_have_none_and_recurring_context_is_unwrapped() {
        assert_eq!(signature(Kind::OtherSession, "Another session is editing.", "Bash git status"), None);
        assert_eq!(signature(Kind::ToolError, "x", ""), None);
        assert_eq!(signature(Kind::BigOutput, "9", "Read C:/t/b1.TXT").unwrap(), "big|Read|txt");
        assert_eq!(signature(Kind::Correction, "no", "I did it"), None);
        assert_eq!(signature(Kind::Interrupt, "x", "y"), None);
        assert_eq!(signature(Kind::BigOutput, "9 characters", "in 5 sessions; before: Bash cd /x && cat a b"), signature(Kind::BigOutput, "1 characters", "Bash cat c"));
        assert_eq!(signature(Kind::FilterRecovery, "Bash rtk proxy git diff", "Bash git diff").unwrap(), "refetch|git diff");
    }

    fn proposal(at: u64) -> Proposal {
        Proposal {
            id: 1,
            folder: "/p".into(),
            session_id: "source".into(),
            created_unix_ms: 0,
            kind: ProposalKind::ClaudeMd,
            text: "r".into(),
            why: String::new(),
            evidence: vec![Evidence { kind: Kind::BigOutput, excerpt: "30000 characters of output".into(), context: "Bash cat a b".into() }],
            status: Status::Accepted { at_unix_ms: at, target: None, backup: None, baseline: None },
            skill: None,
            eval_task: None,
            eval: None,
            removes: None,
            retired_by: None,
            from_fix: None,
            from_failure: None,
            check: None,
            follow_up: None,
            trial_since: None,
            replaces: vec![],
        }
    }

    fn seen(id: &str, ms: u64, hit: bool) -> Seen {
        Seen { id: id.into(), modified_ms: ms, signatures: hit.then(|| "big|cat".to_owned()).into_iter().collect() }
    }

    #[test]
    fn measures_both_sides_and_leaves_the_source_session_out() {
        let mut s: Vec<Seen> = (0..6).map(|i| seen(&format!("b{i}"), 10 + i, i < 3)).collect();
        s.extend((0..6).map(|i| seen(&format!("a{i}"), 200 + i, i == 0)));
        s.push(seen("source", 20, true));
        let h = measure(&proposal(100), &s).unwrap();
        assert_eq!(h, Hits { before: 3, before_n: 6, after: 1, after_n: 6, ..Hits::default() }, "a huge output of `cat` is any of them, so none is the same one");
        assert_eq!((h.verdict(), h.by_chance()), (None, true), "halved, but by two sessions");
        assert_eq!(Hits { after: 0, ..h }.verdict(), Some(Verdict::Helped));
        assert_eq!(h.summary(), "hit in 3 of 6 sessions before, 1 of 6 after");
        let mut pending = proposal(100);
        pending.status = Status::Pending;
        assert_eq!(measure(&pending, &s), None);
        let mut typed = proposal(100);
        typed.evidence[0].kind = Kind::Correction;
        assert_eq!(measure(&typed, &s), None);
    }

    #[test]
    fn after_a_trial_before_ends_where_it_began() {
        let mut p = proposal(100);
        p.trial_since = Some(50);
        let mut s: Vec<Seen> = (0..4).map(|i| seen(&format!("b{i}"), 10 + i, true)).collect();
        s.extend((0..4).map(|i| seen(&format!("t{i}"), 60 + i, false)));
        s.extend((0..5).map(|i| seen(&format!("a{i}"), 200 + i, false)));
        let h = measure(&p, &s).unwrap();
        assert_eq!((h.before, h.before_n, h.after, h.after_n), (4, 4, 0, 5));
    }

    #[test]
    fn evidence_the_signatures_cannot_follow_marks_the_measure_blind() {
        let with = |kind, excerpt: &str| {
            let mut p = proposal(100);
            p.evidence.push(Evidence { kind, excerpt: excerpt.into(), context: "Bash git show".into() });
            measure(&p, &[]).unwrap().blind
        };
        assert!(with(Kind::OtherSession, "the other session's diff showed 500 lines of noise"));
        assert!(with(Kind::ToolError, "Exit code 1 7a8be99 docs: a subject"), "only output, no message");
        assert!(!with(Kind::ToolError, "Exit code 128 fatal: bad object"));
    }

    #[test]
    fn a_rule_is_only_ineffective_when_its_own_failure_recurs() {
        // Two rules were removed on such figures: one about a parse error (any failed `python`), one about `cd` (any
        // missing file).
        let reason = |excerpt: &str, context: &str, seen_as: &str| {
            let mut p = proposal(100);
            p.evidence = vec![Evidence { kind: Kind::ToolError, excerpt: excerpt.into(), context: context.into() }];
            let sig = signature(Kind::ToolError, excerpt, context).unwrap();
            assert_eq!(sig, seen_as);
            let s: Vec<Seen> = (0..40).map(|i| Seen { id: format!("s{i}"), modified_ms: if i < 20 { i } else { 200 + i }, signatures: HashSet::from([sig.clone()]) }).collect();
            let h = measure(&p, &s).unwrap();
            assert_eq!((h.before, h.after), (20, 20), "still counted in the figures shown");
            h.retire_reason()
        };
        assert_eq!(reason("Exit code 1 Traceback (most recent call last): File \"<string>\", line 13", "Bash python -c \"import glob\"", "fail|python|"), None);
        assert_eq!(reason("Exit code 1 bash: cd: src/x: No such file or directory", "Bash cd src/x", "fail|Bash|no such file or directory"), None);
        assert!(reason("Exit code 1 Traceback ParseError: no element found: line 1", "Bash python x.py", "fail|Bash|parseerror no element line").is_some());
    }

    #[test]
    fn only_the_sessions_around_a_change_are_wanted() {
        let times: Vec<u64> = (0..200).collect();
        let w = wanted(&times, &[100]);
        assert_eq!(w.len(), 2 * (WINDOW + 1));
        assert!(w.contains(&199) && w.contains(&100) && !w.contains(&150) && !w.contains(&0));
        assert!(wanted(&times, &[]).is_empty());
        assert_eq!(Hits { after: 1, after_n: 4, ..Hits::default() }.summary(), "hit in 1 of 4 sessions since");
    }

    #[test]
    fn verdicts_and_retirement_need_enough_sessions() {
        let h = |before, before_n, after, after_n| Hits { before, before_n, after, after_n, same_before: before, same_after: after, ..Hits::default() };
        assert_eq!(h(5, 10, 0, 4).verdict(), None, "too few since");
        assert_eq!(h(0, 10, 0, 20).verdict(), None, "never seen before");
        assert_eq!(h(5, 10, 5, 10).verdict(), Some(Verdict::Flat));
        assert_eq!(h(2, 10, 6, 10).verdict(), Some(Verdict::Hurt));
        // More `python` work, more `python` failures: not the change's doing unless its own failure rose.
        let busier = |same_after| Hits { same_before: 0, same_after, ..h(3, 30, 13, 30) };
        assert_eq!(busier(0).verdict(), Some(Verdict::Flat));
        assert!(busier(0).summary().ends_with("13 of 30 after (none of them the same failure)"));
        assert_eq!(busier(1).verdict(), Some(Verdict::Flat));
        assert_eq!(busier(8).verdict(), Some(Verdict::Hurt), "seen since at 20 points more than before");
        assert_eq!(Hits { same_before: 1, same_after: 10, ..h(20, 30, 10, 30) }.verdict(), Some(Verdict::Hurt), "its own failure rose while others fell");
        assert_eq!(Hits { same_before: 2, same_after: 0, ..h(9, 30, 2, 30) }.verdict(), Some(Verdict::Helped));
        assert!(h(5, 10, 5, 9).retire_reason().is_none());
        assert!(h(5, 10, 5, 10).retire_reason().unwrap().contains("still happens"));
        assert!(h(5, 10, 2, 10).retire_reason().is_none(), "clearly lower");
        assert!(Hits { same_before: 0, same_after: 2, ..h(6, 30, 9, 30) }.retire_reason().is_none(), "other failures of the same program");
        assert!(h(5, 10, 1, 30).retire_reason().is_none());
        assert!(h(5, 10, 0, 30).retire_reason().is_none(), "it stopped: the rule works");
        assert!(h(2, 30, 2, 30).retire_reason().is_none(), "too few to call recurring");
        assert!(Hits { denied: true, ..h(0, 30, 0, 30) }.retire_reason().is_none());
        assert!(Hits { blind: true, ..h(0, 30, 0, 30) }.retire_reason().is_none());
        assert!(h(0, 9, 0, 30).retire_reason().is_none(), "too little history before");
        assert!(h(0, 10, 0, 29).retire_reason().is_none());
        assert!(h(0, 10, 0, 30).retire_reason().unwrap().contains("one-off"));
    }
}
