//! Bulk-output guard: `ccx hook bulk-output` runs before a `Bash` call that would pour a big file into the context. A
//! script that prints a session transcript (`.jsonl`) whole is refused once; a big `cat a b c` of files runs, with one
//! note a session on searching first and reading ranges. Retros found these calls returning 20-27k characters each time
//! (docs/findings/retro-review-2026-12-18.md).
//!
//! It knows the size before the call runs: the files named are measured on disk.
//! * **Refused:** a command that prints a `.jsonl` file bigger than [`LIMIT`] (or a glob of them) whole: `cat`, `jq .`,
//!   or a `python` / `node` script that prints what it reads as it is. Asking again with the exact same command always
//!   works; another wording of it is a new call and is refused on its own.
//! * **Noted, not refused:** a `cat` (also `rtk proxy cat`) of files that add up to more than [`LIMIT`] bytes. Refusing
//!   these cost a turn and the files were mostly read anyway (docs/findings/bulk-output-cat-2027-01-02.md), and the CLI
//!   itself keeps a `Bash` result to 30,000 characters.
//!
//! Neither counts with something after it that cuts the output (a pipe into `head`, `grep`, `sed -n`, a script and the
//! like, or a redirect). A heredoc body is text, not commands: it counts only as the script of the interpreter it feeds.
//!
//! Failure bias: any doubt (a size that cannot be read, a `$` or backtick in a path, no folder) means no output and the
//! call runs. Wrong refusals cost a turn: 6 of the first 10 distinct ones were wrong
//! (docs/findings/retro-audit-2026-12-24.md), which is why a file written or a result summarised does not count.

use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Bytes above which a call's files count as a dump. About 5k tokens; the calls the retros found were 20-27k.
pub const LIMIT: u64 = 20_000;

/// Programs after a pipe that print less than, or something other than, what they are fed. `sed` counts with `-n` only,
/// `jq` with a filter other than `.`.
const CUTTERS: [&str; 13] = ["head", "tail", "cut", "wc", "fold", "less", "grep", "rg", "awk", "python", "python3", "py", "node"];

/// Programs that run a script, which may print anything.
const SCRIPTS: [&str; 4] = ["python", "python3", "py", "node"];

/// What in a script's text shows it prints the file as it is.
const RAW_PRINTS: [&str; 6] = ["print(l)", "print(line)", "print(x)", ".read())", "write(line)", "console.log(line)"];

/// Markers older than this are swept.
const KEEP: Duration = Duration::from_secs(24 * 3600);

/// What a call would print.
#[derive(Debug, PartialEq)]
pub struct Hit {
    /// Bytes of the files named (a glob of transcripts counts as [`LIMIT`] + 1).
    pub bytes: u64,
    /// The files, as named, sorted.
    pub files: Vec<String>,
    /// Transcripts printed whole, which is refused; otherwise a `cat` of files, which only gets the note.
    pub transcripts: bool,
}

/// The delimiter of a heredoc opened at `chars[i..]` (`<<E`, `<<-'E'`, `<< "E"`) and the index of its last character;
/// `None` for anything else (`$((1<<2))`).
fn heredoc_at(chars: &[char], mut i: usize) -> Option<(String, usize)> {
    i += 2;
    if chars.get(i) == Some(&'-') {
        i += 1;
    }
    while chars.get(i) == Some(&' ') {
        i += 1;
    }
    let quote = chars.get(i).copied().filter(|c| matches!(c, '\'' | '"'));
    i += usize::from(quote.is_some() || chars.get(i) == Some(&'\\'));
    if !chars.get(i).is_some_and(|c| c.is_alphabetic() || *c == '_') {
        return None;
    }
    let start = i;
    while chars.get(i).is_some_and(|c| c.is_alphanumeric() || *c == '_') {
        i += 1;
    }
    let word: String = chars[start..i].iter().collect();
    Some((word, if quote.is_some() { i } else { i - 1 }))
}

/// The heredoc body that starts at `chars[i..]` and ends at a line that is `delim`, and the index after that line.
fn heredoc_body(chars: &[char], mut i: usize, delim: &str) -> (String, usize) {
    let mut body = String::new();
    while i < chars.len() {
        let end = chars[i..].iter().position(|c| *c == '\n').map_or(chars.len(), |n| i + n);
        let line: String = chars[i..end].iter().collect();
        i = end + 1;
        if line.trim() == delim {
            break;
        }
        body.push_str(&line);
        body.push('\n');
    }
    (body, i.min(chars.len()))
}

/// The command as segments (split at `&&`, `||`, `;`, newline) of stages (split at `|`) of unquoted words. A heredoc's
/// body is one more word of the stage that ends its opening line.
fn scan(cmd: &str) -> Vec<Vec<Vec<String>>> {
    let (mut segs, mut stages, mut words, mut cur): (Vec<Vec<Vec<String>>>, Vec<Vec<String>>, Vec<String>, String) = (vec![], vec![], vec![], String::new());
    let (mut quote, mut has_word) = (None::<char>, false);
    let mut pending: Vec<String> = Vec::new();
    let chars: Vec<char> = cmd.chars().collect();
    let mut i = 0;
    let end_word = |words: &mut Vec<String>, cur: &mut String, has: &mut bool| {
        if *has {
            words.push(std::mem::take(cur));
            *has = false;
        }
    };
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                } else {
                    cur.push(c);
                }
            }
            None => match c {
                '\'' | '"' => {
                    quote = Some(c);
                    has_word = true;
                }
                c if c.is_whitespace() && c != '\n' => end_word(&mut words, &mut cur, &mut has_word),
                '<' if next == Some('<') && chars.get(i + 2) == Some(&'<') => {
                    cur.push_str("<<<");
                    has_word = true;
                    i += 2;
                }
                '<' if next == Some('<') => {
                    end_word(&mut words, &mut cur, &mut has_word);
                    words.push("<<".to_owned());
                    match heredoc_at(&chars, i) {
                        Some((delim, last)) => {
                            pending.push(delim);
                            i = last;
                        }
                        None => i += 1,
                    }
                }
                '\n' | ';' => {
                    end_word(&mut words, &mut cur, &mut has_word);
                    if c == '\n' {
                        for delim in pending.drain(..) {
                            let (body, after) = heredoc_body(&chars, i + 1, &delim);
                            words.push(body);
                            i = after.saturating_sub(1).max(i);
                        }
                    }
                    stages.push(std::mem::take(&mut words));
                    segs.push(std::mem::take(&mut stages));
                }
                '&' if next == Some('&') => {
                    i += 1;
                    end_word(&mut words, &mut cur, &mut has_word);
                    stages.push(std::mem::take(&mut words));
                    segs.push(std::mem::take(&mut stages));
                }
                '|' => {
                    if next == Some('|') {
                        i += 1;
                        end_word(&mut words, &mut cur, &mut has_word);
                        stages.push(std::mem::take(&mut words));
                        segs.push(std::mem::take(&mut stages));
                    } else {
                        end_word(&mut words, &mut cur, &mut has_word);
                        stages.push(std::mem::take(&mut words));
                    }
                }
                c => {
                    cur.push(c);
                    has_word = true;
                }
            },
        }
        i += 1;
    }
    end_word(&mut words, &mut cur, &mut has_word);
    stages.push(words);
    segs.push(stages);
    segs.retain(|s| s.iter().any(|st| !st.is_empty()));
    segs
}

/// `rtk proxy cat x` and `rtk cat x` as `cat x`.
fn strip_rtk(words: &[String]) -> &[String] {
    let mut w = words;
    if w.first().is_some_and(|p| p == "rtk") {
        w = &w[1..];
        if w.first().is_some_and(|p| p == "proxy") {
            w = &w[1..];
        }
    }
    w
}

/// A path as typed in Git Bash on Windows (`~/x`, `/c/Users/x`, `a/b`) resolved against `dir`; `None` if it holds a
/// variable or a command substitution.
fn resolve(dir: &Path, tok: &str) -> Option<PathBuf> {
    if tok.contains(['$', '`']) {
        return None;
    }
    let tok = tok.replace("\\\\", "\\");
    let home = || std::env::var_os("USERPROFILE").map(PathBuf::from);
    if let Some(rest) = tok.strip_prefix("~/") {
        return Some(home()?.join(rest));
    }
    let b = tok.as_bytes();
    if b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b'/' {
        return Some(PathBuf::from(format!("{}:/{}", (b[1] as char).to_ascii_uppercase(), &tok[3..])));
    }
    let p = PathBuf::from(&tok);
    Some(if p.is_absolute() { p } else { dir.join(p) })
}

/// `/c/Python312/python.exe` as `python`.
fn program(word: &str) -> &str {
    let base = word.rsplit(['/', '\\']).next().unwrap_or(word);
    base.strip_suffix(".exe").unwrap_or(base)
}

/// Whether a stage fed by a pipe prints less than, or something other than, what it gets.
fn cuts(stage: &[String]) -> bool {
    let w = strip_rtk(stage);
    let Some(p) = w.first().map(|p| program(p)) else { return false };
    match p {
        "sed" => w[1..].iter().any(|a| a.starts_with('-') && a.contains('n')),
        "jq" => !prints_as_is(w),
        p => CUTTERS.contains(&p),
    }
}

/// `jq` with the filter `.`: everything comes out.
fn prints_as_is(jq: &[String]) -> bool {
    jq[1..].iter().find(|a| !a.starts_with('-')).is_some_and(|f| f == ".")
}

/// Whether the segment's output reaches the context: no redirect by `first`, nothing after a pipe that cuts it.
fn prints(first: &[String], stages: &[Vec<String>]) -> bool {
    !first.iter().any(|t| t.starts_with('>') || t.starts_with("1>")) && !stages[1..].iter().any(|st| cuts(st))
}

/// Files a `cat` in `segment` names, if it prints (no redirect, no heredoc, nothing after a pipe that cuts it).
fn cat_files(stages: &[Vec<String>]) -> Option<Vec<String>> {
    let first = strip_rtk(stages.first()?);
    if first.first().map(String::as_str) != Some("cat") || !prints(first, stages) || first.iter().any(|t| t.starts_with('<')) {
        return None;
    }
    let files: Vec<String> = first[1..].iter().filter(|t| !t.starts_with('-') && !t.contains(['>', '&'])).cloned().collect();
    (!files.is_empty()).then_some(files)
}

/// The `.jsonl` paths that `segment` would print whole: `cat` or `jq .` of them, or a script that prints what it reads.
fn transcripts(stages: &[Vec<String>]) -> Vec<String> {
    let Some(first) = stages.first().map(|s| strip_rtk(s)) else { return Vec::new() };
    let Some(p) = first.first().map(|p| program(p)) else { return Vec::new() };
    let text = first[1..].join(" ");
    let dumps = match p {
        "cat" => cat_files(stages).is_some(),
        "jq" => prints_as_is(first) && prints(first, stages),
        p => SCRIPTS.contains(&p) && RAW_PRINTS.iter().any(|r| text.contains(r)) && !text.contains("[:") && prints(first, stages),
    };
    if dumps { jsonl_paths(&text) } else { Vec::new() }
}

/// The `.jsonl` paths written in `cmd`, whether as arguments or inside a script's string.
fn jsonl_paths(cmd: &str) -> Vec<String> {
    let stop = |c: char| c.is_whitespace() || "\"'(),=<>|;[]{}".contains(c);
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(i) = cmd[from..].find(".jsonl") {
        let end = from + i + ".jsonl".len();
        let start = cmd[..from + i].rfind(stop).map_or(0, |s| s + cmd[s..].chars().next().map_or(1, char::len_utf8));
        out.push(cmd[start..end].to_owned());
        from = end;
    }
    out
}

/// Whether `cmd` would print `files` whole and they are big. `size` gives a file's bytes, `None` if unknown.
pub fn decide(cmd: &str, cwd: &Path, size: &dyn Fn(&Path) -> Option<u64>) -> Option<Hit> {
    let mut dir = cwd.to_path_buf();
    let (mut files, mut bytes): (BTreeSet<String>, u64) = (BTreeSet::new(), 0);
    // Big transcripts printed by any segment; they count before the `cat`s, which only get a note.
    let (mut dumps, mut dumped): (BTreeSet<String>, u64) = (BTreeSet::new(), 0);
    for seg in scan(cmd) {
        let first = strip_rtk(seg.first()?);
        if first.first().map(String::as_str) == Some("cd") {
            if let Some(d) = first.get(1).and_then(|d| resolve(&dir, d)) {
                dir = d;
            }
            continue;
        }
        for f in cat_files(&seg).unwrap_or_default() {
            if let Some(n) = resolve(&dir, &f).and_then(|p| size(&p)) {
                if files.insert(f) {
                    bytes += n;
                }
            }
        }
        for f in transcripts(&seg) {
            let n = if f.contains(['*', '?']) { Some(LIMIT + 1) } else { resolve(&dir, &f).and_then(|p| size(&p)) };
            if let Some(n) = n.filter(|n| *n > LIMIT) {
                if dumps.insert(f) {
                    dumped += n;
                }
            }
        }
    }
    if dumped > LIMIT {
        return Some(Hit { bytes: dumped, files: dumps.into_iter().collect(), transcripts: true });
    }
    (bytes > LIMIT).then(|| Hit { bytes, files: files.into_iter().collect(), transcripts: false })
}

/// What the refusal, or the note beside a `cat` that runs, says.
fn reply(h: &Hit) -> Value {
    let (marker, k, files) = (crate::guard::MARKER, h.bytes / 1000, h.files.join(", "));
    if !h.transcripts {
        let text = format!(
            "{marker} This `cat` is of about {k}k characters of files ({files}). It runs as asked, so do not repeat it. When part of files this size is enough, search first and Read those lines."
        );
        return json!({ "hookSpecificOutput": { "hookEventName": "PreToolUse", "additionalContext": text } });
    }
    let text = format!(
        "{marker} Not run: this would print about {k}k characters into the context ({files}). Search first (the Grep tool, or `grep -n`) and Read only the lines you need, or cap the output (`| head -c 6000`, or cut each line). If you need all of it, run this exact command again and it will go through."
    );
    json!({ "hookSpecificOutput": { "hookEventName": "PreToolUse", "permissionDecision": "deny", "permissionDecisionReason": text } })
}

/// The marker for `cmd` in session `sid`, under `dir`. Spacing is not part of the command.
fn marker(dir: &Path, sid: &str, cmd: &str) -> PathBuf {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (sid, cmd.split_whitespace().collect::<Vec<_>>()).hash(&mut h);
    dir.join(format!("{:016x}", h.finish()))
}

/// The refusal or the note, or `None` when there is nothing to say: nothing big, this command was refused already, or
/// the session has had its note.
pub fn check(payload: &Value, dir: &Path, size: &dyn Fn(&Path) -> Option<u64>) -> Option<Value> {
    if payload["tool_name"].as_str().is_some_and(|t| t != "Bash") {
        return None;
    }
    let cmd = payload["tool_input"]["command"].as_str()?;
    let cwd = PathBuf::from(payload["cwd"].as_str()?);
    let sid = payload["session_id"].as_str().filter(|s| !s.is_empty())?;
    let hit = decide(cmd, &cwd, size)?;
    // A refusal is remembered per command; the note once for the session, whatever the files.
    let m = marker(dir, sid, if hit.transcripts { cmd } else { "" });
    if m.exists() {
        return None;
    }
    let _ = std::fs::create_dir_all(dir);
    sweep(dir);
    std::fs::write(&m, b"").ok()?;
    Some(reply(&hit))
}

fn sweep(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| SystemTime::now().duration_since(t).ok()).is_some_and(|a| a > KEEP);
        if old {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// `ccx hook bulk-output`: always exits 0; any failure prints nothing, so the call runs.
pub fn run_hook() -> i32 {
    let t = std::time::Instant::now();
    let mut s = String::new();
    if std::io::stdin().read_to_string(&mut s).is_err() || std::env::var_os("CCX_NO_BULK_GUARD").is_some() {
        return 0;
    }
    let Ok(v) = serde_json::from_str::<Value>(&s) else { return 0 };
    let Some(root) = crate::guard::Store::default_dir() else { return 0 };
    let size = |p: &Path| std::fs::metadata(p).ok().filter(|m| m.is_file()).map(|m| m.len());
    let out = std::panic::catch_unwind(|| check(&v, &root.join("bulk"), &size)).ok().flatten();
    if let Some(o) = &out {
        let mut so = std::io::stdout();
        let _ = so.write_all(o.to_string().as_bytes());
        let _ = so.flush();
    }
    let (outcome, chars) = said(out.as_ref());
    crate::guard::Store::new(root).log_tool(v["session_id"].as_str().unwrap_or(""), "bulk-output", outcome, t, chars, v["tool_name"].as_str());
    0
}

/// How the guard log names what [`check`] said, and the characters it put into the context.
fn said(out: Option<&Value>) -> (&'static str, usize) {
    let Some(h) = out.map(|o| &o["hookSpecificOutput"]) else { return ("pass", 0) };
    match h["permissionDecisionReason"].as_str() {
        Some(r) => ("deny", r.len()),
        None => ("warn", h["additionalContext"].as_str().map_or(0, str::len)),
    }
}

/// The `if` rules that start the hook: only commands that could print a file whole spawn a process.
const RULES: [&str; 3] = ["Bash(*cat *)", "Bash(*.jsonl*)", "Bash(*projects*)"];

/// The hook command for `--settings`, or `None` when the output filter is off or `ccx.exe` cannot be named.
pub fn hook_command(s: &crate::settings::Settings) -> Option<String> {
    if !s.output_filter {
        return None;
    }
    let exe = crate::hot::exe_path()?;
    Some(format!("{} hook bulk-output", crate::filter_cmd::sh_quote(&exe)?))
}

/// The hook groups for `cfg.hooks`.
pub fn hook_groups(cmd: &str) -> Vec<(String, Value)> {
    let hooks: Vec<Value> = RULES.iter().map(|r| json!({ "type": "command", "command": cmd, "if": r })).collect();
    vec![("PreToolUse".into(), json!({ "matcher": "Bash", "hooks": hooks }))]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sizes(p: &Path) -> Option<u64> {
        match p.file_name()?.to_str()? {
            "big.py" | "big2.py" => Some(12_000),
            "small.py" => Some(300),
            "t.jsonl" => Some(900_000),
            _ => None,
        }
    }
    fn hit(cmd: &str) -> Option<Hit> {
        decide(cmd, Path::new("C:/w"), &sizes)
    }

    #[test]
    fn bundled_cat_of_big_files_fires() {
        let h = hit("cat big.py big2.py").unwrap();
        assert_eq!((h.bytes, h.files, h.transcripts), (24_000, vec!["big.py".to_owned(), "big2.py".to_owned()], false));
        assert!(hit("rtk proxy cat big.py big2.py").is_some());
        assert!(hit("cd sub && cat -n big.py big2.py").is_some());
    }

    #[test]
    fn small_unknown_cut_or_redirected_cat_runs() {
        assert!(hit("cat small.py").is_none());
        assert!(hit("cat big.py").is_none(), "one file under the limit");
        assert!(hit("cat big.py big2.py | head -50").is_none());
        assert!(hit("cat big.py big2.py > out.txt").is_none());
        assert!(hit("cat <<EOF > big.py\nx\nEOF").is_none());
        assert!(hit("cat nothere.py also.py").is_none(), "sizes unknown");
        assert!(hit("cat $F big2.py").is_none(), "a variable is not measured");
        assert!(hit("echo cat big.py big2.py").is_none());
    }

    #[test]
    fn transcript_dumps_fire_unless_cut() {
        let dump = |cmd: &str| hit(cmd).is_some_and(|h| h.transcripts);
        assert!(dump("python -I - <<'E'\nimport json\nfor l in open('C:/x/t.jsonl'): print(l)\nE"));
        assert!(dump("cat /c/x/t.jsonl"));
        assert!(dump("jq . ~/.claude/projects/p/*.jsonl"), "a glob is assumed big");
        assert!(dump("cat big.py big2.py; cat t.jsonl"), "a transcript beside big files is still a transcript");
        assert!(hit("cat t.jsonl | head -c 6000").is_none());
        assert!(hit("python -c \"print(open('t.jsonl').read()[:2000])\"").is_none());
        assert!(hit("wc -l t.jsonl").is_none(), "wc is not a reader");
        assert!(hit("ls ~/.claude/projects/p/*.jsonl").is_none());
    }

    // The wrong refusals seen live (docs/findings/retro-audit-2026-12-24.md): each cost a turn.
    #[test]
    fn a_heredoc_written_to_a_file_is_not_output() {
        assert!(hit("cat > s.py <<'EOF'\nimport glob\nfor f in glob.glob('p/*.jsonl'): print(open(f).read())\nEOF\npython -I s.py").is_none());
        assert!(hit("cd sub && cat > run.sh <<-EOF\n\tcat big.py big2.py\n\tEOF\necho done").is_none());
        assert!(hit("python - <<'E'\nsub('d.md', [('cat big.py big2.py', '')])\nE").is_none(), "a string in a script is not a command");
        assert!(hit("cat <<'E' > s.sh\ncat t.jsonl\nE").is_none());
        assert!(hit("cat <<'E'\nhello\nE\ncat big.py big2.py").is_some(), "what follows the heredoc still counts");
        assert!(hit("echo $((1<<2))\ncat big.py big2.py").is_some(), "a shift is not a heredoc");
    }

    #[test]
    fn a_range_search_or_summary_of_a_file_runs() {
        assert!(hit("cat big.py big2.py | sed -n 1,80p; grep -n def big.py").is_none());
        assert!(hit("cat big.py big2.py | grep -n def").is_none());
        assert!(hit("cat t.jsonl | python -c \"print(len(input()))\"").is_none());
        assert!(hit("jq -r .type t.jsonl").is_none());
        assert!(hit("python -I -c \"\nimport json,glob\nkeys=set()\nfor f in glob.glob('fixtures/**/*.jsonl'):\n    for l in open(f): keys|=set(json.loads(l))\nprint(sorted(keys))\n\"").is_none());
        assert!(hit("cat big.py big2.py | sed s/a/b/").is_some(), "sed without -n prints everything");
    }

    fn call(sid: &str, cmd: &str) -> Value {
        json!({ "session_id": sid, "tool_name": "Bash", "cwd": "C:/w", "tool_input": { "command": cmd } })
    }

    #[test]
    fn a_big_cat_runs_with_one_note_a_session() {
        let d = tempfile::tempdir().unwrap();
        let r = check(&call("s1", "cat big.py big2.py"), d.path(), &sizes).unwrap();
        let h = &r["hookSpecificOutput"];
        let t = h["additionalContext"].as_str().unwrap();
        assert!(t.starts_with(crate::guard::MARKER) && t.contains("24k") && t.contains("big.py, big2.py"), "{t}");
        assert!(h["permissionDecision"].is_null(), "a note decides nothing: {r}");
        assert_eq!(said(Some(&r)), ("warn", t.len()));
        // The other batches of a session reading a codebase whole.
        assert!(check(&call("s1", "cat -n big2.py big.py"), d.path(), &sizes).is_none());
        assert!(check(&call("s2", "cat big.py big2.py"), d.path(), &sizes).is_some(), "another session gets its own");
        assert!(check(&call("s1", "cat t.jsonl"), d.path(), &sizes).is_some(), "the note does not let a transcript through");
    }

    #[test]
    fn only_the_refused_command_itself_goes_through_on_retry() {
        let d = tempfile::tempdir().unwrap();
        let p = call("s1", "cat t.jsonl");
        let r = check(&p, d.path(), &sizes).unwrap();
        let t = r["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap();
        assert!(t.starts_with(crate::guard::MARKER) && t.contains("900k") && t.contains("run this exact command again"), "{t}");
        assert_eq!(r["hookSpecificOutput"]["permissionDecision"], "deny");
        assert_eq!(said(Some(&r)), ("deny", t.len()));
        assert!(check(&p, d.path(), &sizes).is_none(), "second time");
        assert!(check(&call("s1", "cat  t.jsonl\n"), d.path(), &sizes).is_none(), "spacing is not another command");
        // Seen live: the same five-file `cat` with more commands appended ran.
        let appended = call("s1", "cat t.jsonl; ls src | head -5");
        assert!(check(&appended, d.path(), &sizes).is_some(), "more commands do not make it the retry");
        assert!(check(&appended, d.path(), &sizes).is_none(), "its own retry goes through");
        assert!(check(&call("s1", "cat -n t.jsonl"), d.path(), &sizes).is_some(), "same file, other words");
        assert!(check(&call("s2", "cat t.jsonl"), d.path(), &sizes).is_some(), "another session is refused on its own");
    }
}
