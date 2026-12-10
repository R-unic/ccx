//! The query language: free words, `"exact phrases"` and `key:value` filters.
//!
//! `tool:Bash env:ccx after:2026-11-01 before:2026-12-01 role:user kind:tool_use file:chat.rs session:06bd "exact phrase" words`
//!
//! `tool` and `file` become FTS column filters (matched as phrases, so `chat.rs` finds the path), the others are plain
//! SQL conditions. The last bare word is a prefix match so results appear while typing.

use super::{Hit, Result};
use rusqlite::{params_from_iter, Connection};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    /// Free words and phrases; the flag is true for a quoted phrase.
    pub terms: Vec<(String, bool)>,
    pub tool: Option<String>,
    pub file: Option<String>,
    pub env: Option<String>,
    pub role: Option<String>,
    pub kind: Option<String>,
    pub session: Option<String>,
    pub after: Option<i64>,
    pub before: Option<i64>,
}

/// Split on whitespace, keeping quoted runs together. The flag marks a token that began with a quote: a phrase, not a
/// filter, whereas `file:"a b.rs"` quotes a filter's value. A NUL would end the FTS expression early, so it splits too.
fn tokens(q: &str) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let (mut quoted, mut was_quoted) = (false, false);
    for c in q.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                was_quoted |= cur.is_empty();
            }
            c if c == '\0' || (c.is_whitespace() && !quoted) => {
                if !cur.is_empty() {
                    out.push((std::mem::take(&mut cur), was_quoted));
                }
                was_quoted = false;
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push((cur, was_quoted));
    }
    out
}

pub fn parse_query(q: &str) -> Query {
    let mut out = Query::default();
    for (tok, quoted) in tokens(q) {
        let kv = if quoted { None } else { tok.split_once(':').filter(|(k, v)| !v.is_empty() && matches!(*k, "tool" | "file" | "env" | "role" | "kind" | "session" | "after" | "before")) };
        match kv {
            Some(("tool", v)) => out.tool = Some(v.to_owned()),
            Some(("file", v)) => out.file = Some(v.to_owned()),
            // ASCII only, to match what SQLite's `lower()` does to the column.
            Some(("env", v)) => out.env = Some(v.to_ascii_lowercase()),
            Some(("role", v)) => out.role = Some(v.to_ascii_lowercase()),
            Some(("kind", v)) => out.kind = Some(v.to_ascii_lowercase()),
            Some(("session", v)) => out.session = Some(v.to_ascii_lowercase()),
            Some(("after", v)) => out.after = super::parse_ts(v),
            // `before:2026-12-01` includes that whole day.
            Some(("before", v)) => out.before = super::parse_ts(v).map(|t| if v.contains('T') { t } else { t + 86_400 }),
            _ => out.terms.push((tok, quoted)),
        }
    }
    out
}

fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\"").replace('\0', " "))
}

fn has_word(s: &str) -> bool {
    s.chars().any(char::is_alphanumeric)
}

/// The FTS5 MATCH expression, or `None` when the query is filters only.
fn match_expr(q: &Query) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    let words: Vec<&(String, bool)> = q.terms.iter().filter(|(t, _)| has_word(t)).collect();
    for (i, (t, phrase)) in words.iter().enumerate() {
        // The last bare word is a prefix so results appear while typing.
        let star = if !phrase && i + 1 == words.len() { "*" } else { "" };
        parts.push(format!("{}{star}", quote(t)));
    }
    if let Some(t) = q.tool.as_ref().filter(|t| has_word(t)) {
        parts.push(format!("tool : {}", quote(t)));
    }
    if let Some(f) = q.file.as_ref().filter(|f| has_word(f)) {
        parts.push(format!("files : {}", quote(f)));
    }
    (!parts.is_empty()).then(|| parts.join(" AND "))
}

pub(crate) fn run(conn: &Connection, q: &Query, limit: usize) -> Result<Vec<Hit>> {
    let mut conds: Vec<String> = Vec::new();
    let mut args: Vec<rusqlite::types::Value> = Vec::new();
    let expr = match_expr(q);
    if let Some(e) = &expr {
        conds.push("msgs MATCH ?".into());
        args.push(e.clone().into());
    }
    let mut eq = |col: &str, v: &Option<String>, prefix: bool| {
        if let Some(v) = v {
            if prefix {
                conds.push(format!("lower({col}) LIKE ?"));
                args.push(format!("{v}%").into());
            } else {
                conds.push(format!("lower({col}) = ?"));
                args.push(v.clone().into());
            }
        }
    };
    eq("envname", &q.env, false);
    eq("role", &q.role, false);
    eq("kind", &q.kind, false);
    eq("session", &q.session, true);
    if let Some(a) = q.after {
        conds.push("CAST(ts AS INTEGER) >= ?".into());
        args.push(a.into());
    }
    if let Some(b) = q.before {
        conds.push("CAST(ts AS INTEGER) < ?".into());
        args.push(b.into());
    }
    if expr.is_none() {
        // Filters only: walk the `meta` table by time (indexed) instead of scanning every message.
        let wher = if conds.is_empty() { String::new() } else { format!("WHERE {}", conds.join(" AND ")) };
        let sql = format!(
            "SELECT m.session, x.env, m.envname, m.ts, m.role, m.kind, x.tool, x.uuid, substr(x.text, 1, 160) FROM (SELECT * FROM meta {wher} ORDER BY ts DESC LIMIT {}) m JOIN msgs x ON x.rowid = m.id ORDER BY m.ts DESC",
            limit.max(1)
        );
        let mut st = conn.prepare(&sql)?;
        let rows = st.query_map(params_from_iter(args), |r| {
            Ok(Hit { session: r.get(0)?, env: r.get(1)?, env_name: r.get(2)?, ts: r.get(3)?, role: r.get(4)?, kind: r.get(5)?, tool: r.get(6)?, uuid: r.get(7)?, snippet: r.get(8)? })
        })?;
        return rows.collect();
    }
    let (snip, order) = if expr.is_some() { ("snippet(msgs, 0, '«', '»', '…', 14)", "rank") } else { ("substr(text, 1, 160)", "CAST(ts AS INTEGER) DESC") };
    let wher = if conds.is_empty() { String::new() } else { format!("WHERE {}", conds.join(" AND ")) };
    let sql = format!("SELECT session, env, envname, CAST(ts AS INTEGER), role, kind, tool, uuid, {snip} FROM msgs {wher} ORDER BY {order} LIMIT {}", limit.max(1));
    let mut st = conn.prepare(&sql)?;
    let rows = st.query_map(params_from_iter(args), |r| {
        Ok(Hit { session: r.get(0)?, env: r.get(1)?, env_name: r.get(2)?, ts: r.get(3)?, role: r.get(4)?, kind: r.get(5)?, tool: r.get(6)?, uuid: r.get(7)?, snippet: r.get(8)? })
    })?;
    rows.collect()
}

pub(crate) fn sessions_editing(conn: &Connection, file: &str) -> Result<Vec<(String, String, i64)>> {
    if !has_word(file) {
        return Ok(vec![]);
    }
    let mut st = conn.prepare(
        "SELECT session, envname, max(CAST(ts AS INTEGER)) AS t FROM msgs WHERE msgs MATCH ? AND kind = 'tool_use' AND tool IN ('Edit','Write','MultiEdit','NotebookEdit') GROUP BY session ORDER BY t DESC",
    )?;
    let rows = st.query_map([format!("files : {}", quote(file))], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    rows.collect()
}
