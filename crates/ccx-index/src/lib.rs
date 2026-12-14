//! Cross-session search and token analytics (X3, X4): one SQLite file fed incrementally from the CLI's history.
//!
//! The index is derived data. It is read-only with respect to the history (nothing is ever written there), safe to
//! delete, and rebuilt identically. History files are append-only, so each file remembers how many bytes were indexed
//! and only the new tail is read. Messages go to an FTS5 table; assistant `usage` goes to a `usage` table (one row per
//! API message id, because the CLI writes one history line per content block with the same usage).

mod analytics;
mod query;
mod scan;
mod time;

pub use analytics::{DayRow, ExtraUsage, GroupBy, Totals, TurnRow};
pub use query::{parse_query, Query};
pub use scan::{history_files, Options, Progress};
pub use time::{day_string, parse_ts};

use rusqlite::Connection;
use std::path::Path;

pub use rusqlite::Error;
pub type Result<T> = std::result::Result<T, rusqlite::Error>;

/// One search result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub session: String,
    pub env: String,
    pub env_name: String,
    /// Seconds since the epoch (0 when the line had no timestamp).
    pub ts: i64,
    pub role: String,
    pub kind: String,
    pub tool: String,
    pub uuid: String,
    /// Text around the match, matches wrapped in `«` and `»`.
    pub snippet: String,
}

pub struct Index {
    conn: Connection,
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS files(path TEXT PRIMARY KEY, size INTEGER, offset INTEGER, session TEXT, env TEXT);
CREATE VIRTUAL TABLE IF NOT EXISTS msgs USING fts5(
    text, tool, files,
    session UNINDEXED, env UNINDEXED, envname UNINDEXED, ts UNINDEXED, role UNINDEXED, kind UNINDEXED, uuid UNINDEXED,
    tokenize = 'unicode61');
CREATE TABLE IF NOT EXISTS meta(id INTEGER PRIMARY KEY, ts INTEGER, role TEXT, kind TEXT, envname TEXT, session TEXT);
CREATE INDEX IF NOT EXISTS meta_ts ON meta(ts);
CREATE TABLE IF NOT EXISTS usage(
    msg_id TEXT PRIMARY KEY, session TEXT, env TEXT, envname TEXT, ts INTEGER, model TEXT,
    input INTEGER, output INTEGER, cache_read INTEGER, cache_write INTEGER, uuid TEXT);
CREATE INDEX IF NOT EXISTS usage_ts ON usage(ts);
CREATE INDEX IF NOT EXISTS usage_session ON usage(session);
CREATE TABLE IF NOT EXISTS calls(tool TEXT, arg TEXT, ts INTEGER, session TEXT);
CREATE INDEX IF NOT EXISTS calls_ts ON calls(ts);
";

/// Bump when a table gains rows that old scans never wrote: an index at an older version is emptied and rebuilt.
const VERSION: i64 = 1;

impl Index {
    pub fn open(path: &Path) -> Result<Index> {
        if let Some(d) = path.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        Self::init(Connection::open(path)?)
    }

    pub fn open_in_memory() -> Result<Index> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Index> {
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA cache_size=-8000;")?;
        conn.execute_batch(SCHEMA)?;
        let have: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if have < VERSION {
            // Files indexed before `calls` existed would never get their rows; forget them so the next scan redoes them.
            conn.execute_batch("DELETE FROM files; DELETE FROM msgs; DELETE FROM meta; DELETE FROM usage; DELETE FROM calls;")?;
            conn.execute_batch(&format!("PRAGMA user_version = {VERSION};"))?;
        }
        conn.execute_batch(analytics::EXTRA_SCHEMA)?;
        Ok(Index { conn })
    }

    /// Tool calls made at or after `since` (seconds): tool name, the argument permission rules look at (the command, path
    /// or URL; empty for other tools), and time. Oldest first.
    pub fn tool_calls_since(&self, since: i64) -> Result<Vec<(String, String, i64)>> {
        let mut st = self.conn.prepare("SELECT tool, arg, ts FROM calls WHERE ts >= ? ORDER BY ts")?;
        let rows = st.query_map([since], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        rows.collect()
    }

    /// Time of the oldest timestamped tool call indexed: how far back "no call since" can be trusted.
    pub fn oldest_call(&self) -> Result<Option<i64>> {
        self.conn.query_row("SELECT min(ts) FROM calls WHERE ts > 0", [], |r| r.get(0))
    }

    /// Number of indexed message parts.
    pub fn message_count(&self) -> Result<u64> {
        self.conn.query_row("SELECT count(*) FROM msgs", [], |r| r.get::<_, i64>(0)).map(|n| n as u64)
    }

    /// Run the query language (see [`parse_query`]). Best matches first; a filters-only query lists newest first.
    pub fn search(&self, q: &str, limit: usize) -> Result<Vec<Hit>> {
        query::run(&self.conn, &parse_query(q), limit)
    }

    /// Sessions that edited `file` (any path containing it), newest first: id, env name, last edit time.
    pub fn sessions_editing(&self, file: &str) -> Result<Vec<(String, String, i64)>> {
        query::sessions_editing(&self.conn, file)
    }

    pub fn clear(&mut self) -> Result<()> {
        self.conn.execute_batch("DELETE FROM files; DELETE FROM msgs; DELETE FROM meta; DELETE FROM usage; DELETE FROM calls;")
    }
}

#[cfg(test)]
mod tests;
