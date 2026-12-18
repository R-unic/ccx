//! Bulk-output guard: `ccx hook bulk-output` runs before a `Bash` call that would pour a big file into the context,
//! `cat a b c` of several files or a script that prints a session transcript (`.jsonl`) whole, and refuses it once
//! with a pointer to searching first and reading ranges. Retros found these calls returning 20-27k characters each time,
//! recurring across sessions (docs/findings/retro-review-2026-12-18.md).
//!
//! It knows the size before the call runs: the files named are measured on disk. It fires only if **all** hold:
//! * a `cat` (also `rtk proxy cat`) of files that add up to more than [`LIMIT`] bytes with nothing after it that cuts the
//!   output (`head`, `tail`, `cut`, `wc`, a redirect), or a command that reads a `.jsonl` file bigger than that (or a
//!   glob of them) with a reader (`cat`, `python`, `jq`, `node`) and no cut (`head`, `tail`, `cut`, `wc`, `[:`);
//! * the same set of files was not already refused in this session (asking again always works).
//!
//! Failure bias: any doubt (a size that cannot be read, a `$` or backtick in a path, no folder) means no output and the
//! call runs. Not measured yet: how often it fires and how many characters it keeps out of the context.

use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Bytes above which a call's files count as a dump. About 5k tokens; the calls the retros found were 20-27k.
pub const LIMIT: u64 = 20_000;

/// Programs after a pipe that cut what the first one prints.
const CUTTERS: [&str; 6] = ["head", "tail", "cut", "wc", "fold", "less"];

/// Programs that print a file whole.
const READERS: [&str; 6] = ["cat", "python", "python3", "py", "jq", "node"];

/// Refusal markers older than this are swept.
const KEEP: Duration = Duration::from_secs(3600);

/// What a refused call would have printed.
#[derive(Debug, PartialEq)]
pub struct Hit {
    /// Bytes of the files named (a glob of transcripts counts as [`LIMIT`] + 1).
    pub bytes: u64,
    /// The files, as named, sorted; the key of the refusal.
    pub files: Vec<String>,
}

/// The command as segments (split at `&&`, `||`, `;`, newline) of stages (split at `|`) of unquoted words.
fn scan(cmd: &str) -> Vec<Vec<Vec<String>>> {
    let (mut segs, mut stages, mut words, mut cur): (Vec<Vec<Vec<String>>>, Vec<Vec<String>>, Vec<String>, String) = (vec![], vec![], vec![], String::new());
    let (mut quote, mut has_word) = (None::<char>, false);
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
                '\n' | ';' => {
                    end_word(&mut words, &mut cur, &mut has_word);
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

/// Files a `cat` in `segment` names, if it prints (no redirect, no heredoc, nothing after a pipe that cuts it).
fn cat_files(stages: &[Vec<String>]) -> Option<Vec<String>> {
    let first = strip_rtk(stages.first()?);
    if first.first().map(String::as_str) != Some("cat") {
        return None;
    }
    if stages[1..].iter().any(|st| strip_rtk(st).first().is_some_and(|p| CUTTERS.contains(&p.as_str()))) {
        return None;
    }
    if first.iter().any(|t| t.starts_with('>') || t.starts_with("1>") || t.starts_with('<')) {
        return None;
    }
    let files: Vec<String> = first[1..].iter().filter(|t| !t.starts_with('-') && !t.contains(['>', '&'])).cloned().collect();
    (!files.is_empty()).then_some(files)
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
    for seg in scan(cmd) {
        let first = strip_rtk(seg.first()?);
        if first.first().map(String::as_str) == Some("cd") {
            if let Some(d) = first.get(1).and_then(|d| resolve(&dir, d)) {
                dir = d;
            }
            continue;
        }
        let Some(named) = cat_files(&seg) else { continue };
        for f in named {
            if let Some(n) = resolve(&dir, &f).and_then(|p| size(&p)) {
                if files.insert(f) {
                    bytes += n;
                }
            }
        }
    }
    if bytes > LIMIT {
        return Some(Hit { bytes, files: files.into_iter().collect() });
    }
    // A script or command printing a transcript whole.
    let words: Vec<String> = scan(cmd).into_iter().flatten().flatten().collect();
    let reads = words.iter().any(|w| READERS.contains(&w.as_str()));
    let cut = words.iter().any(|w| CUTTERS.contains(&w.as_str())) || cmd.contains("[:") || cmd.contains("limit(");
    if !reads || cut {
        return None;
    }
    let (mut files, mut bytes): (BTreeSet<String>, u64) = (BTreeSet::new(), 0);
    for f in jsonl_paths(cmd) {
        let n = if f.contains(['*', '?']) { Some(LIMIT + 1) } else { resolve(&dir, &f).and_then(|p| size(&p)) };
        if let Some(n) = n.filter(|n| *n > LIMIT) {
            bytes += n;
            files.insert(f);
        }
    }
    (bytes > LIMIT).then(|| Hit { bytes, files: files.into_iter().collect() })
}

/// What the refusal says.
fn reply(h: &Hit) -> Value {
    let text = format!(
        "{} Not run: this would print about {}k characters into the context ({}). Search first (the Grep tool, or `grep -n`) and Read only the lines you need, or cap the output (`| head -c 6000`, or cut each line). If you need all of it, run the same command again and it will go through.",
        crate::guard::MARKER,
        h.bytes / 1000,
        h.files.join(", ")
    );
    json!({ "hookSpecificOutput": { "hookEventName": "PreToolUse", "permissionDecision": "deny", "permissionDecisionReason": text } })
}

/// The refusal marker for `files` in session `sid`, under `dir`.
fn marker(dir: &Path, sid: &str, files: &[String]) -> PathBuf {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (sid, files).hash(&mut h);
    dir.join(format!("{:016x}", h.finish()))
}

/// The refusal, or `None` when the call should run: nothing big, or the same files were refused already.
pub fn check(payload: &Value, dir: &Path, size: &dyn Fn(&Path) -> Option<u64>) -> Option<Value> {
    if payload["tool_name"].as_str().is_some_and(|t| t != "Bash") {
        return None;
    }
    let cmd = payload["tool_input"]["command"].as_str()?;
    let cwd = PathBuf::from(payload["cwd"].as_str()?);
    let sid = payload["session_id"].as_str().filter(|s| !s.is_empty())?;
    let hit = decide(cmd, &cwd, size)?;
    let m = marker(dir, sid, &hit.files);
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
    let chars = out.as_ref().and_then(|o| o["hookSpecificOutput"]["permissionDecisionReason"].as_str()).map_or(0, str::len);
    crate::guard::Store::new(root).log_tool(v["session_id"].as_str().unwrap_or(""), "bulk-output", if out.is_some() { "deny" } else { "pass" }, t, chars, v["tool_name"].as_str());
    0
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
        assert_eq!((h.bytes, h.files), (24_000, vec!["big.py".to_owned(), "big2.py".to_owned()]));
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
        assert!(hit("python -I - <<'E'\nimport json\nfor l in open('C:/x/t.jsonl'): print(l)\nE").is_some());
        assert!(hit("cat /c/x/t.jsonl").is_some());
        assert!(hit("jq . ~/.claude/projects/p/*.jsonl").is_some(), "a glob is assumed big");
        assert!(hit("cat t.jsonl | head -c 6000").is_none());
        assert!(hit("python -c \"print(open('t.jsonl').read()[:2000])\"").is_none());
        assert!(hit("wc -l t.jsonl").is_none(), "wc is not a reader");
        assert!(hit("ls ~/.claude/projects/p/*.jsonl").is_none());
    }

    #[test]
    fn a_refused_set_goes_through_on_retry() {
        let d = tempfile::tempdir().unwrap();
        let p = json!({ "session_id": "s1", "tool_name": "Bash", "cwd": "C:/w", "tool_input": { "command": "cat big.py big2.py" } });
        let r = check(&p, d.path(), &sizes).unwrap();
        let t = r["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap();
        assert!(t.starts_with(crate::guard::MARKER) && t.contains("24k") && t.contains("run the same command again"), "{t}");
        assert_eq!(r["hookSpecificOutput"]["permissionDecision"], "deny");
        assert!(check(&p, d.path(), &sizes).is_none(), "second time");
        let reworded = json!({ "session_id": "s1", "cwd": "C:/w", "tool_input": { "command": "cat -n big2.py big.py" } });
        assert!(check(&reworded, d.path(), &sizes).is_none(), "same files, other words");
        let other = json!({ "session_id": "s2", "cwd": "C:/w", "tool_input": { "command": "cat big.py big2.py" } });
        assert!(check(&other, d.path(), &sizes).is_some(), "another session is refused on its own");
    }
}
