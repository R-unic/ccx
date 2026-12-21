//! Hints about things the user can do differently to save usage, shown as a small chip with a tooltip in the composer
//! row: a very long message, a nearly full or cold context, bulky CLAUDE.md / AGENTS.md files, unused MCP servers.
//! Pure functions so the thresholds are unit tested.
//!
//! A tip is for user error only. Claude's own habits (polling, re-reads, noisy output) are ccx's to fix, in
//! `efficiency.rs` or a hook, and settings picked on purpose (model, effort, fast mode) are not mistakes. The one
//! exception is `failed_run`, because only the user can rewind. These only advise; nothing is changed automatically.
//!
//! Part of the ccx goal (`docs/design/token-saving.md`).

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
/// The measured prompt-cache lifetime (`docs/findings/cli-protocol.md`: `ephemeral_1h_input_tokens`).
pub const CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(3600);
/// Below this, re-reading the context after the cache expires costs little.
pub const CACHE_COLD_MIN_TOKENS: u64 = 30_000;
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

/// Idle past the cache lifetime with a large context: the next message pays full price to re-read all of it.
/// `turn` makes the key, so the tip can come back after the next idle spell.
pub fn cache_cold(idle: Option<std::time::Duration>, context_tokens: u64, turn: u64) -> Option<Tip> {
    let idle = idle?;
    (idle >= CACHE_TTL && context_tokens >= CACHE_COLD_MIN_TOKENS).then(|| Tip {
        key: format!("cache-cold:{turn}"),
        warn: context_tokens >= 100_000,
        text: format!(
            "Idle {} min: the prompt cache has likely expired, so your next message re-reads ~{} tokens at full price. Switching tasks? Start a new session or Hand off; /compact would re-read all of it too.",
            idle.as_secs() / 60,
            thousands(context_tokens as usize)
        ),
    })
}

/// Switching model mid-session: the prompt cache is kept per model, so the next message re-reads the whole context at
/// full price. Returns the one-line warning for the picker row, or None when the context is too small to matter or the
/// size is unknown. Advice only; the switch itself is never blocked or delayed.
pub fn model_switch_cost(context_tokens: u64) -> Option<String> {
    (context_tokens >= CACHE_COLD_MIN_TOKENS).then(|| format!("Switching re-reads ~{} tokens at full price (the cache is per model). Cheaper at the start of a new session.", thousands(context_tokens as usize)))
}

/// A change made mid-session that is expected to start the prompt cache over (X9.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheChange {
    /// Connecting or disconnecting an MCP server: the tool list leads the cached prefix, so everything after it changes.
    McpServers,
    /// A new effort level: applied by restarting the process and resuming, with different thinking settings.
    Effort,
    /// "Apply and restart session" after CLAUDE.md, skill, hook or server edits: the text at the head of the context
    /// differs, so the resumed conversation is read again in full.
    Restart,
}

/// What `change` costs the next message: the one-line warning shown beside the control, or `None` when the context is
/// too small to matter, or when the cache has already expired (idle past [`CACHE_TTL`]), because the `cache_cold` tip
/// says that and the change adds nothing. From the order of the cached prefix (tools, system, messages), not measured
/// against a real session, so it says "expected". Advice only: the change itself is never blocked or delayed.
pub fn cache_change_cost(change: CacheChange, context_tokens: u64, idle: Option<std::time::Duration>) -> Option<String> {
    if context_tokens < CACHE_COLD_MIN_TOKENS || idle.is_some_and(|i| i >= CACHE_TTL) {
        return None;
    }
    let n = thousands(context_tokens as usize);
    Some(match change {
        CacheChange::McpServers => format!("Changing servers changes the tool list, so the next message is expected to re-read ~{n} tokens at full price. Cheaper at the start of a session."),
        CacheChange::Effort => format!("A new effort restarts the session; the next message is expected to re-read ~{n} tokens at full price."),
        CacheChange::Restart => format!("Restarting re-reads the whole context on the next message (expected ~{n} tokens at full price), because what the session starts from changed."),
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
            "{} MCP server{} not used in {turns} turns: {}. Their {total} tools cost up to ~{} tokens a turn. Disable what you do not need (Settings > Plugins) and start a new session, or ask the agent to use them if you do.",
            idle.len(),
            if idle.len() == 1 { "" } else { "s" },
            names.join(", "),
            thousands(total * MCP_TOKENS_PER_TOOL),
        ),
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

        // Cold cache: needs both the idle time and a context worth re-reading.
        let h = std::time::Duration::from_secs(3600);
        assert!(cache_cold(Some(h / 2), 200_000, 3).is_none());
        assert!(cache_cold(Some(h), 10_000, 3).is_none());
        assert!(cache_cold(None, 200_000, 3).is_none());
        let tip = cache_cold(Some(h * 2), 150_000, 3).unwrap();
        assert!(tip.warn && tip.text.contains("Idle 120 min") && tip.text.contains("~150.0K tokens"));
        assert!(!tip.text.contains("send /compact"), "on a cold cache /compact re-reads everything too: {}", tip.text);

        assert!(model_switch_cost(CACHE_COLD_MIN_TOKENS - 1).is_none() && model_switch_cost(0).is_none());
        assert!(model_switch_cost(120_000).unwrap().starts_with("Switching re-reads ~120.0K tokens"));

        // X9.2: the same threshold as a model switch, silent once the cache has expired anyway, and unknown idle time counts as warm.
        for c in [CacheChange::McpServers, CacheChange::Effort, CacheChange::Restart] {
            assert!(cache_change_cost(c, CACHE_COLD_MIN_TOKENS - 1, None).is_none() && cache_change_cost(c, 0, Some(h / 2)).is_none());
            assert!(cache_change_cost(c, 120_000, Some(h)).is_none(), "already cold: {c:?}");
            assert!(cache_change_cost(c, 120_000, Some(h - std::time::Duration::from_secs(1))).unwrap().contains("~120.0K tokens"), "{c:?}");
            assert!(cache_change_cost(c, 120_000, None).unwrap().contains("expected"), "{c:?} must not claim a measurement");
        }
        assert!(cache_change_cost(CacheChange::McpServers, 50_000, None).unwrap().contains("tool list"));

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
    }

    #[test]
    fn thanks_only_on_a_large_context() {
        assert!(thanks_only(" Thanks! ", 90_000, 2).unwrap().text.contains("~90.0K tokens"));
        assert!(thanks_only("thanks", 10_000, 2).is_none(), "small context");
        assert!(thanks_only("ok", 90_000, 2).is_none() && thanks_only("thanks, now add tests", 90_000, 2).is_none());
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
}
