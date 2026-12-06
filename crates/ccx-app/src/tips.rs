//! Hints about things that make Claude slower, costlier or less accurate, shown as a small chip with a tooltip in
//! the composer row: a very long message, a nearly full context window, code files that have grown long, and bulky
//! CLAUDE.md / AGENTS.md files (loaded into every session). Pure functions so the thresholds are unit tested.
//!
//! Part of the ccx goal (`docs/design/token-saving.md`): visibly better throughput, efficiency, quality and usage than
//! plain Claude Code. These only advise; nothing is changed automatically.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub struct Tip {
    /// Stable identity for "Dismiss": the rule plus what it is about, so a dismissed tip stays gone but the same rule
    /// can fire again for something new (another file, a later failure run, the next 10 % of context).
    pub key: String,
    pub warn: bool,
    pub text: String,
}

/// ~3K tokens: past this a message is usually a pasted log or file that would be cheaper as an attachment or excerpt.
pub const LONG_MESSAGE_CHARS: usize = 12_000;
/// Context share at which a /compact (or a fresh session) starts to pay off.
pub const CONTEXT_WARN: f32 = 0.8;
/// Files past this make every Read of them expensive and edits error-prone.
pub const LONG_FILE_LINES: usize = 1_500;
/// ~4K tokens of instructions sent with every session.
pub const BULKY_MEMORY_BYTES: u64 = 16 * 1024;

/// Rough token count (4 bytes per token), always shown as an estimate.
pub fn approx_tokens(bytes: usize) -> usize {
    bytes.div_ceil(4)
}

fn thousands(n: usize) -> String {
    if n >= 1000 { format!("{:.1}K", n as f64 / 1000.0) } else { n.to_string() }
}

pub fn long_message(text: &str) -> Option<Tip> {
    (text.len() > LONG_MESSAGE_CHARS).then(|| Tip {
        key: format!("long-message:{}", text.len() / LONG_MESSAGE_CHARS),
        warn: true,
        text: format!(
            "Long message (~{} tokens). It stays in context for every later turn; attach big logs or files, or paste only the part that matters.",
            thousands(approx_tokens(text.len()))
        ),
    })
}

pub fn context(fraction: Option<f32>) -> Option<Tip> {
    let f = fraction?;
    (f >= CONTEXT_WARN).then(|| Tip {
        key: format!("context:{}", (f * 10.0) as u32),
        warn: f >= 0.9,
        text: format!("Context {:.0}% full. Send /compact (or start a new session) to keep replies fast and cheap.", f * 100.0),
    })
}

/// `files`: (path, line count) of files edited in this session.
pub fn long_files(files: &[(PathBuf, usize)]) -> Option<Tip> {
    let mut long: Vec<&(PathBuf, usize)> = files.iter().filter(|(_, n)| *n > LONG_FILE_LINES).collect();
    if long.is_empty() {
        return None;
    }
    long.sort_by(|a, b| b.1.cmp(&a.1));
    let names: Vec<String> = long.iter().take(3).map(|(p, n)| format!("{} ({} lines)", p.file_name().map_or_else(|| p.display().to_string(), |f| f.to_string_lossy().into_owned()), thousands(*n))).collect();
    Some(Tip {
        key: format!("long-files:{}", names.join(",")),
        warn: false,
        text: format!("Long code file{}: {}. Splitting it lets Claude read only what it needs, with fewer mistakes.", if long.len() == 1 { "" } else { "s" }, names.join(", ")),
    })
}

/// Instruction files the CLI loads for `cwd` (project and user level).
pub fn memory_files(cwd: &Path) -> Vec<PathBuf> {
    let mut v = vec![cwd.join("CLAUDE.md"), cwd.join("AGENTS.md"), cwd.join("CLAUDE.local.md"), cwd.join(".claude").join("CLAUDE.md")];
    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        v.push(PathBuf::from(home).join(".claude").join("CLAUDE.md"));
    }
    v
}

/// `files`: (path, size in bytes) of the instruction files that exist.
pub fn bulky_memory(files: &[(PathBuf, u64)]) -> Option<Tip> {
    let big: Vec<String> = files
        .iter()
        .filter(|(_, b)| *b > BULKY_MEMORY_BYTES)
        .map(|(p, b)| format!("{} (~{} tokens)", p.display(), thousands(approx_tokens(*b as usize))))
        .collect();
    (!big.is_empty()).then(|| Tip {
        key: format!("bulky:{}", big.join(",")),
        warn: false,
        text: format!("Bulky instructions: {}. They load into every session and every turn; trim them or move rarely needed parts into separate docs.", big.join(", ")),
    })
}

// ---- Usage guidance (`docs/design/token-saving.md` section 4): advice from what this session did, one concrete action each.

/// One tool call as the rules see it.
#[derive(Debug, Clone, Copy)]
pub struct ToolUse<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub input: Option<&'a serde_json::Value>,
    /// Characters of the result (0 while running).
    pub result_len: usize,
    pub failed: bool,
}

/// Failed calls in a row before suggesting a re-plan.
pub const FAILED_RUN: usize = 3;
/// Full reads of one file before suggesting ranged reads or a search.
pub const REPEATED_READS: usize = 3;
/// ~10K tokens: one tool result this size is a big share of a turn and stays in context afterwards.
pub const BIG_OUTPUT_CHARS: usize = 40_000;
/// The measured prompt-cache lifetime (`docs/findings/cli-protocol.md`: `ephemeral_1h_input_tokens`).
pub const CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(3600);
/// Below this, re-reading the context after the cache expires costs little.
pub const CACHE_COLD_MIN_TOKENS: u64 = 30_000;
/// Sub-agent runs in one session before suggesting a narrower task.
pub const MANY_SUBAGENTS: usize = 5;
/// 5-hour use at which the pace hint starts, if the reset is still more than an hour away.
pub const PACE_PCT: f64 = 75.0;

fn file_name(p: &str) -> &str {
    p.rsplit(['/', '\\']).next().unwrap_or(p)
}

/// Recent calls the rewind nudge looks at.
pub const NUDGE_WINDOW: usize = 8;
/// Failures among them (not necessarily in a row) that count as an abandoned approach when no edit is landing.
pub const NUDGE_FAILS: usize = 5;

/// A run of failures, or mostly failures with no edit landing: the failed attempts stay in context and are resent on
/// every later turn. Suggests rewinding to the message before them (X9.6). Info only, never rewinds by itself. It stays
/// quiet while Claude is converging: a trailing success or an edit that landed in the window ends the case.
pub fn failed_run(tools: &[ToolUse]) -> Option<Tip> {
    let trailing = tools.iter().rev().take_while(|t| t.failed).count();
    let win = &tools[tools.len().saturating_sub(NUDGE_WINDOW)..];
    let fails: Vec<&ToolUse> = win.iter().filter(|t| t.failed).collect();
    let edit_landed = win.iter().any(|t| !t.failed && t.result_len > 0 && matches!(t.name, "Edit" | "Write" | "MultiEdit" | "NotebookEdit"));
    let last_failed = tools.last().is_some_and(|t| t.failed);
    let scattered = fails.len() >= NUDGE_FAILS && !edit_landed && last_failed;
    if trailing < FAILED_RUN && !scattered {
        return None;
    }
    let chars: usize = fails.iter().map(|t| t.result_len + t.input.map_or(0, |i| i.to_string().len())).sum();
    Some(Tip {
        key: format!("{FAILED_RUN_KEY}{}", fails.first().map_or("", |t| t.id)),
        warn: true,
        text: format!(
            "{} of the last {} tool calls failed (~{} tokens, resent every turn). Hover your last message above them and choose Rewind to drop them, adding a line about what failed; or press Esc and say what is wrong.",
            fails.len(),
            win.len(),
            thousands(approx_tokens(chars))
        ),
    })
}

/// Prefix of the key `failed_run` gives its tip; the id after it is the first failed call of the run.
pub const FAILED_RUN_KEY: &str = "failed-run:";

/// A short "what failed" note to add to a message that is re-sent after a rewind, so the next attempt does not walk
/// into the same wall. `failed`: (tool name, what it was asked, first line of its error), oldest first. Identical
/// entries count once, at most 3 are kept (the latest), each is cut short. Empty when there is nothing to say.
pub fn failure_note(failed: &[(&str, &str, &str)]) -> String {
    fn cut(s: &str, n: usize) -> String {
        let one = s.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
        if one.chars().count() > n { format!("{}…", one.chars().take(n).collect::<String>()) } else { one.to_owned() }
    }
    let mut seen: Vec<String> = Vec::new();
    for (name, what, err) in failed.iter().rev() {
        let line = if err.trim().is_empty() { format!("- {name} {}", cut(what, 100)) } else { format!("- {name} {}: {}", cut(what, 100), cut(err, 140)) };
        if !seen.contains(&line) {
            seen.push(line);
        }
        if seen.len() == 3 {
            break;
        }
    }
    if seen.is_empty() {
        return String::new();
    }
    seen.reverse();
    format!("Note: an earlier attempt failed, so take a different approach. What failed:
{}", seen.join("
"))
}

/// The same file read whole several times: each read puts all of it into context again.
pub fn repeated_reads(tools: &[ToolUse]) -> Option<Tip> {
    let mut by: std::collections::HashMap<&str, (usize, usize)> = std::collections::HashMap::new();
    for t in tools.iter().filter(|t| t.name == "Read" && !t.failed) {
        let Some(i) = t.input else { continue };
        if i.get("offset").is_some() || i.get("limit").is_some() {
            continue; // a ranged read is the good case
        }
        let Some(p) = i.get("file_path").and_then(|v| v.as_str()) else { continue };
        let e = by.entry(p).or_default();
        e.0 += 1;
        e.1 += t.result_len;
    }
    let (path, (n, chars)) = by.into_iter().filter(|(_, (n, _))| *n >= REPEATED_READS).max_by_key(|(_, (n, c))| (*n, *c))?;
    Some(Tip {
        key: format!("reads:{path}:{}", n / REPEATED_READS),
        warn: false,
        text: format!(
            "{} was read in full {n} times (~{} tokens in all). Ask Claude to search it (Grep) or read only the lines it needs.",
            file_name(path),
            thousands(approx_tokens(chars))
        ),
    })
}

/// One tool result big enough to matter for the rest of the session.
pub fn big_output(tools: &[ToolUse]) -> Option<Tip> {
    let t = tools.iter().filter(|t| t.name != "Read" && t.result_len > BIG_OUTPUT_CHARS).max_by_key(|t| t.result_len)?;
    let shell = matches!(t.name, "Bash" | "PowerShell");
    Some(Tip {
        key: format!("output:{}", t.id),
        warn: false,
        text: format!(
            "A {} result was ~{} tokens and stays in context for every later turn. {}",
            t.name,
            thousands(approx_tokens(t.result_len)),
            if shell { "Ask for filtered output (grep, head, --quiet, or rtk) when only part of it matters." } else { "Ask for a narrower query when only part of it matters." }
        ),
    })
}

/// Idle past the cache lifetime with a large context: the next message pays full price to re-read all of it.
/// `turn` makes the key, so the tip can come back after the next idle spell.
pub fn cache_cold(idle: Option<std::time::Duration>, context_tokens: u64, turn: u64) -> Option<Tip> {
    let idle = idle?;
    (idle >= CACHE_TTL && context_tokens >= CACHE_COLD_MIN_TOKENS).then(|| Tip {
        key: format!("cache-cold:{turn}"),
        warn: context_tokens >= 100_000,
        text: format!(
            "Idle {} min: the prompt cache has likely expired, so your next message re-reads ~{} tokens at full price. Switching tasks? Start a new session or send /compact first.",
            idle.as_secs() / 60,
            thousands(context_tokens as usize)
        ),
    })
}

/// X9.3 as advice: shortly before the cache expires, show what a ping would cost against a cold resume (the maths from
/// `keep_warm`). Nothing is sent; a keep-alive that adds no turn is not verified yet.
pub fn keep_warm(context_tokens: u64, idle: std::time::Duration, turn: u64) -> Option<Tip> {
    let text = crate::keep_warm::explain(&crate::keep_warm::advise(context_tokens, CACHE_TTL, idle, crate::keep_warm::PRICE_RATIO))?;
    matches!(crate::keep_warm::advise(context_tokens, CACHE_TTL, idle, crate::keep_warm::PRICE_RATIO), crate::keep_warm::Advice::KeepWarm { .. }).then(|| Tip {
        key: format!("keep-warm:{turn}"),
        warn: false,
        text: format!("{text} Sending anything now (even a short message) keeps it warm."),
    })
}

/// Switching model mid-session: the prompt cache is kept per model, so the next message re-reads the whole context at
/// full price. Returns the one-line warning for the picker row, or None when the context is too small to matter or the
/// size is unknown. Advice only; the switch itself is never blocked or delayed.
pub fn model_switch_cost(context_tokens: u64) -> Option<String> {
    (context_tokens >= CACHE_COLD_MIN_TOKENS).then(|| format!("Switching re-reads ~{} tokens at full price (the cache is per model). Cheaper at the start of a new session.", thousands(context_tokens as usize)))
}

/// Many sub-agent runs: each starts a fresh context and reads files again.
pub fn subagents(tools: &[ToolUse]) -> Option<Tip> {
    let n = tools.iter().filter(|t| matches!(t.name, "Task" | "Agent")).count();
    (n >= MANY_SUBAGENTS).then(|| Tip {
        key: format!("subagents:{}", n / MANY_SUBAGENTS),
        warn: false,
        text: format!("{n} sub-agent runs this session. Each builds its own context from scratch; for a focused task, asking Claude to work directly is usually cheaper."),
    })
}

/// Turns before "unused" means something: early on, the user simply has not got to those tools yet.
pub const MCP_UNUSED_MIN_TURNS: u64 = 3;
/// Tools across unused MCP servers before it is worth a tip.
pub const MCP_UNUSED_MIN_TOOLS: usize = 8;
/// Rough schema size per MCP tool (name, description, JSON schema). An estimate, always shown with "~".
pub const MCP_TOKENS_PER_TOOL: usize = 250;

/// The tool-name prefix Claude Code gives a server: everything outside `[A-Za-z0-9_-]` becomes `_`.
fn mcp_prefix(server: &str) -> String {
    let n: String = server.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
    format!("mcp__{n}__")
}

/// Connected MCP servers whose tools were never called while a lot of them are loaded: their tool lists ride along with
/// every turn. `servers`: (name, status); `offered`: tool names from `system/init`; `used`: tool names called so far.
/// ccx's own server is left out (it is how ccx changes its settings). Disabling is the user's call; this only says so.
pub fn unused_mcp(servers: &[(&str, &str)], offered: &[String], used: &[&str], turns: u64) -> Option<Tip> {
    if turns < MCP_UNUSED_MIN_TURNS {
        return None;
    }
    let mut idle: Vec<(&str, usize)> = servers
        .iter()
        .filter(|(n, st)| *st == "connected" && *n != "ccx")
        .filter_map(|(n, _)| {
            let p = mcp_prefix(n);
            if used.iter().any(|u| u.starts_with(&p)) {
                return None;
            }
            let count = offered.iter().filter(|t| t.starts_with(&p)).count();
            (count > 0).then_some((*n, count))
        })
        .collect();
    let total: usize = idle.iter().map(|(_, c)| c).sum();
    if total < MCP_UNUSED_MIN_TOOLS {
        return None;
    }
    idle.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    let mut names: Vec<String> = idle.iter().take(3).map(|(n, c)| format!("{n} ({c} tools)")).collect();
    if idle.len() > 3 {
        names.push(format!("{} more", idle.len() - 3));
    }
    let mut keys: Vec<&str> = idle.iter().map(|(n, _)| *n).collect();
    keys.sort_unstable();
    Some(Tip {
        key: format!("mcp-unused:{}", keys.join(",")),
        warn: false,
        text: format!(
            "{} MCP server{} not used in {turns} turns: {}. Their {total} tools cost up to ~{} tokens a turn. Disable what you do not need (Settings > Extensions) and start a new session, or ask Claude to use them if you do.",
            idle.len(),
            if idle.len() == 1 { "" } else { "s" },
            names.join(", "),
            thousands(total * MCP_TOKENS_PER_TOOL),
        ),
    })
}

/// The 5-hour window is filling while a heavy model or high effort is in use and the reset is far off.
/// `reset_at` is the window's reset (unix seconds) and makes the key: one hint per window.
pub fn limit_pace(five_hour_pct: Option<f64>, secs_to_reset: Option<u64>, reset_at: Option<u64>, heavy: Option<&str>) -> Option<Tip> {
    let (pct, left, heavy) = (five_hour_pct?, secs_to_reset?, heavy?);
    (pct >= PACE_PCT && left > 3600).then(|| Tip {
        key: format!("pace:{}", reset_at.unwrap_or(0)),
        warn: pct >= 90.0,
        text: format!(
            "5-hour limit at {pct:.0}% with {}h {:02}m to go, on {heavy}. For routine steps a smaller model or lower effort stretches what is left (model and effort pickers in the status row).",
            left / 3600,
            left % 3600 / 60
        ),
    })
}

/// Context size that is expensive to resend even when the window (a 1M one) is far from full.
pub const LARGE_CONTEXT_TOKENS: u64 = 150_000;

/// A big context that the percentage-based `context` tip does not catch.
pub fn large_context(context_tokens: u64, fraction: Option<f32>) -> Option<Tip> {
    (context_tokens >= LARGE_CONTEXT_TOKENS && fraction.is_none_or(|f| f < CONTEXT_WARN)).then(|| Tip {
        key: format!("large-context:{}", context_tokens / 100_000),
        warn: false,
        text: format!("~{} tokens of context are sent with every request. If the next task is unrelated, start a new session; otherwise /compact.", thousands(context_tokens as usize)),
    })
}

/// Below this a closing "thanks" costs too little to mention.
pub const THANKS_MIN_TOKENS: u64 = 50_000;

/// A message that only says thanks still re-sends the whole context. "ok" and "yes" are left alone: they often answer
/// a question.
pub fn thanks_only(text: &str, context_tokens: u64, turn: u64) -> Option<Tip> {
    if context_tokens < THANKS_MIN_TOKENS {
        return None;
    }
    let said = text.trim().trim_end_matches(['!', '.', ' ']).to_ascii_lowercase();
    matches!(said.as_str(), "thanks" | "thank you" | "thx" | "ty" | "thanks a lot" | "great, thanks" | "perfect, thanks" | "awesome, thanks").then(|| Tip {
        key: format!("thanks:{turn}"),
        warn: false,
        text: format!("A thank-you still sends ~{} tokens of context and gets a reply. You can simply leave the session here.", thousands(context_tokens as usize)),
    })
}

/// Waiting commands before suggesting a background run.
pub const SLEEP_POLLS: usize = 3;

/// Shell calls that wait with `sleep`: every check is one more request carrying the whole context.
pub fn polling(tools: &[ToolUse]) -> Option<Tip> {
    let sleeps = |c: &str| c.split(|c: char| c.is_whitespace() || matches!(c, ';' | '&' | '|' | '(')).any(|w| w.eq_ignore_ascii_case("sleep") || w.eq_ignore_ascii_case("start-sleep"));
    let n = tools.iter().filter(|t| matches!(t.name, "Bash" | "PowerShell") && t.input.and_then(|i| i.get("command")?.as_str()).is_some_and(sleeps)).count();
    (n >= SLEEP_POLLS).then(|| Tip {
        key: format!("polling:{}", n / SLEEP_POLLS),
        warn: false,
        text: format!("{n} commands waited with sleep. Each check is another request that re-sends the context; have Claude run long commands in the background and wait to be told they finished."),
    })
}

/// Fast mode costs more per token for the same model.
pub fn fast_mode(on: bool) -> Option<Tip> {
    on.then(|| Tip {
        key: "fast-mode".into(),
        warn: false,
        text: "Fast mode is on: the same model, at a higher price per token. Turn it off when you are not waiting on the reply.".into(),
    })
}

/// Ultracode fans work out to many agents.
pub fn ultracode(on: bool) -> Option<Tip> {
    on.then(|| Tip {
        key: "ultracode".into(),
        warn: false,
        text: "Ultracode is on: tasks can fan out to many agents, each with its own context. Turn it off for routine work.".into(),
    })
}

/// The effort picker's suggestion (`effort_hint`), surfaced here when it points to a lower level.
pub fn lower_effort(effort: &str, suggestion: Option<String>) -> Option<Tip> {
    let text = suggestion.filter(|_| matches!(effort, "high" | "xhigh" | "max"))?;
    Some(Tip { key: format!("effort:{effort}"), warn: false, text: format!("{text} Lower effort also uses less of your limit.") })
}

/// Dismissed tip keys, kept in `%APPDATA%\\ccx\\dismissed-tips.json` so a dismissed tip stays gone after a restart.
/// Newest last; capped so the file cannot grow without bound.
pub const DISMISSED_CAP: usize = 500;

pub fn dismissed_path() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("ccx").join("dismissed-tips.json"))
}

pub fn load_dismissed(p: &Path) -> Vec<String> {
    std::fs::read(p).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub fn save_dismissed(p: &Path, keys: &[String]) -> std::io::Result<()> {
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
    }
    let keep = &keys[keys.len().saturating_sub(DISMISSED_CAP)..];
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec(keep).map_err(std::io::Error::other)?)?;
    std::fs::rename(&tmp, p)
}

/// Line count of a file (newlines, plus a last line without one). None when unreadable.
pub fn line_count(p: &Path) -> Option<usize> {
    let b = std::fs::read(p).ok()?;
    let n = b.iter().filter(|&&c| c == b'\n').count();
    Some(n + usize::from(b.last().is_some_and(|&c| c != b'\n')))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thresholds() {
        assert!(long_message(&"x".repeat(LONG_MESSAGE_CHARS)).is_none());
        let t = long_message(&"x".repeat(20_000)).unwrap();
        assert!(t.warn && t.text.contains("~5.0K tokens"), "{}", t.text);

        assert!(context(None).is_none() && context(Some(0.5)).is_none());
        assert!(!context(Some(0.82)).unwrap().warn);
        assert!(context(Some(0.95)).unwrap().warn);

        let files = vec![(PathBuf::from("a/small.rs"), 200), (PathBuf::from("a/chat.rs"), 4443), (PathBuf::from("b/mid.rs"), 1600)];
        let t = long_files(&files).unwrap();
        assert!(t.text.starts_with("Long code files: chat.rs (4.4K lines), mid.rs (1.6K lines)"), "{}", t.text);
        assert!(long_files(&files[..1]).is_none());

        assert!(bulky_memory(&[(PathBuf::from("CLAUDE.md"), 2_000)]).is_none());
        assert!(bulky_memory(&[(PathBuf::from("AGENTS.md"), 40_000)]).unwrap().text.contains("~10.0K tokens"));
    }

    fn tool<'a>(id: &'a str, name: &'a str, input: Option<&'a serde_json::Value>, len: usize, failed: bool) -> ToolUse<'a> {
        ToolUse { id, name, input, result_len: len, failed }
    }

    #[test]
    fn usage_guidance_rules() {
        // Failed run: three in a row fire, a success after them ends it.
        let t = [tool("a", "Bash", None, 400, true), tool("b", "Bash", None, 400, true), tool("c", "Bash", None, 400, true)];
        let tip = failed_run(&t).unwrap();
        assert!(tip.warn && tip.text.starts_with("3 of the last 3 tool calls failed (~300 tokens"), "{}", tip.text);
        assert!(tip.text.contains("Rewind"));
        assert_eq!(tip.key, "failed-run:a");
        let mut ok_after = t.to_vec();
        ok_after.push(tool("d", "Bash", None, 10, false));
        assert!(failed_run(&ok_after).is_none());

        // Scattered failures with no edit landing fire; an edit that landed (converging) keeps it quiet.
        let mix = |edit: bool| {
            let mut v = vec![tool("1", "Bash", None, 100, true), tool("2", "Read", None, 100, false), tool("3", "Bash", None, 100, true), tool("4", "Bash", None, 100, true), tool("5", "Grep", None, 100, false), tool("6", "Bash", None, 100, true)];
            if edit {
                v.push(tool("e", "Edit", None, 20, false));
            }
            v.push(tool("7", "Bash", None, 100, true));
            v
        };
        assert!(failed_run(&mix(false)).is_some());
        assert!(failed_run(&mix(true)).is_none(), "an edit landed: converging");
        assert!(failed_run(&mix(false)[..5]).is_none(), "only 3 failures");

        // Repeated full reads; ranged reads do not count.
        let full = serde_json::json!({"file_path": "C:\\x\\chat.rs"});
        let ranged = serde_json::json!({"file_path": "C:\\x\\chat.rs", "offset": 10, "limit": 50});
        let reads = [tool("1", "Read", Some(&full), 40_000, false), tool("2", "Read", Some(&ranged), 2_000, false), tool("3", "Read", Some(&full), 40_000, false)];
        assert!(repeated_reads(&reads).is_none());
        let mut more = reads.to_vec();
        more.push(tool("4", "Read", Some(&full), 40_000, false));
        let tip = repeated_reads(&more).unwrap();
        assert!(tip.text.starts_with("chat.rs was read in full 3 times (~30.0K tokens"), "{}", tip.text);

        // Big output, but a Read is the long-file tip's business.
        assert!(big_output(&[tool("r", "Read", None, 90_000, false)]).is_none());
        let tip = big_output(&[tool("b1", "Bash", None, 50_000, false), tool("b2", "Bash", None, 80_000, false)]).unwrap();
        assert_eq!(tip.key, "output:b2");
        assert!(tip.text.contains("~20.0K tokens") && tip.text.contains("rtk"));

        // Cold cache: needs both the idle time and a context worth re-reading.
        let h = std::time::Duration::from_secs(3600);
        assert!(cache_cold(Some(h / 2), 200_000, 3).is_none());
        assert!(cache_cold(Some(h), 10_000, 3).is_none());
        assert!(cache_cold(None, 200_000, 3).is_none());
        let tip = cache_cold(Some(h * 2), 150_000, 3).unwrap();
        assert!(tip.warn && tip.text.contains("Idle 120 min") && tip.text.contains("~150.0K tokens"));

        assert!(model_switch_cost(CACHE_COLD_MIN_TOKENS - 1).is_none() && model_switch_cost(0).is_none());
        assert!(model_switch_cost(120_000).unwrap().starts_with("Switching re-reads ~120.0K tokens"));

        let agents: Vec<ToolUse> = (0..5).map(|_| tool("x", "Agent", None, 1, false)).collect();
        assert!(subagents(&agents).unwrap().text.starts_with("5 sub-agent runs"));
        assert!(subagents(&agents[..4]).is_none());

        // Unused MCP servers: connected, never called, enough tools, enough turns; ccx's own server is exempt.
        let offered: Vec<String> = (0..6).map(|i| format!("mcp__claude_ai_Gmail__t{i}")).chain((0..4).map(|i| format!("mcp__ccx__t{i}"))).chain((0..3).map(|i| format!("mcp__db__q{i}"))).collect();
        let servers = [("claude.ai Gmail", "connected"), ("ccx", "connected"), ("db", "connected")];
        let tip = unused_mcp(&servers, &offered, &[], 4).unwrap();
        assert!(tip.text.starts_with("2 MCP servers not used in 4 turns: claude.ai Gmail (6 tools), db (3 tools). Their 9 tools cost up to ~"), "{}", tip.text);
        assert_eq!(tip.key, "mcp-unused:claude.ai Gmail,db");
        assert!(unused_mcp(&servers, &offered, &[], 2).is_none(), "too early to call them unused");
        let used = ["mcp__claude_ai_Gmail__t1"];
        assert!(unused_mcp(&servers, &offered, &used, 4).is_none(), "db alone is only 3 tools");
        assert!(unused_mcp(&[("db", "failed")], &offered, &[], 4).is_none(), "not connected: nothing loaded");

        // Pace: high use, reset far, heavy setting.
        assert!(limit_pace(Some(80.0), Some(2 * 3600 + 600), Some(99), Some("Opus")).unwrap().text.contains("80% with 2h 10m to go, on Opus"));
        assert!(limit_pace(Some(80.0), Some(1800), Some(99), Some("Opus")).is_none(), "reset is close: nothing to stretch");
        assert!(limit_pace(Some(80.0), Some(9000), Some(99), None).is_none(), "already on a light setting");
        assert!(limit_pace(Some(50.0), Some(9000), Some(99), Some("Opus")).is_none());
    }

    #[test]
    fn session_setting_and_habit_rules() {
        assert!(large_context(LARGE_CONTEXT_TOKENS - 1, Some(0.2)).is_none());
        assert!(large_context(300_000, Some(0.85)).is_none(), "the context tip already says it");
        assert_eq!(large_context(220_000, Some(0.22)).unwrap().key, "large-context:2");

        assert!(thanks_only(" Thanks! ", 90_000, 2).unwrap().text.contains("~90.0K tokens"));
        assert!(thanks_only("thanks", 10_000, 2).is_none(), "small context");
        assert!(thanks_only("ok", 90_000, 2).is_none() && thanks_only("thanks, now add tests", 90_000, 2).is_none());

        let wait = serde_json::json!({"command": "cd x && sleep 30; gh run view"});
        let ps = serde_json::json!({"command": "Start-Sleep -Seconds 5"});
        let other = serde_json::json!({"command": "grep -n sleepy src"});
        let t = [tool("1", "Bash", Some(&wait), 1, false), tool("2", "PowerShell", Some(&ps), 1, false), tool("3", "Bash", Some(&other), 1, false)];
        assert!(polling(&t).is_none());
        let mut more = t.to_vec();
        more.push(tool("4", "Bash", Some(&wait), 1, false));
        assert!(polling(&more).unwrap().text.starts_with("3 commands waited"));

        assert!(fast_mode(false).is_none() && fast_mode(true).is_some());
        assert!(ultracode(false).is_none() && ultracode(true).is_some());
        let hint = || Some("Medium would likely be as good and faster.".to_owned());
        assert_eq!(lower_effort("high", hint()).unwrap().key, "effort:high");
        assert!(lower_effort("low", hint()).is_none(), "a suggestion to raise is not a saving");
        assert!(lower_effort("high", None).is_none());
    }

    #[test]
    fn failure_note_is_short_and_deduped() {
        assert_eq!(failure_note(&[]), "");
        let n = failure_note(&[("Bash", "cargo test", "error[E0432]: unresolved import
  --> a.rs"), ("Bash", "cargo test", "error[E0432]: unresolved import
  --> a.rs"), ("Read", "x.rs", "")]);
        assert!(n.starts_with("Note: an earlier attempt failed"), "{n}");
        assert_eq!(n.matches("cargo test").count(), 1, "identical calls count once: {n}");
        assert!(n.contains("- Bash cargo test: error[E0432]: unresolved import") && !n.contains("a.rs"), "{n}");
        assert!(n.ends_with("- Read x.rs"), "{n}");
        let many: Vec<(&str, &str, &str)> = ["a", "b", "c", "d", "e"].iter().map(|c| ("Bash", *c, "boom")).collect();
        let n = failure_note(&many);
        assert_eq!(n.lines().count(), 4, "header plus the latest 3: {n}");
        assert!(n.contains("- Bash e: boom") && !n.contains("- Bash a:"));
    }

    #[test]
    fn counts_lines() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("f.rs");
        std::fs::write(&p, "a\nb\nc").unwrap();
        assert_eq!(line_count(&p), Some(3));
        std::fs::write(&p, "a\nb\n").unwrap();
        assert_eq!(line_count(&p), Some(2));
        assert_eq!(line_count(&d.path().join("missing")), None);
    }
}
