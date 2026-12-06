//! Token analytics over the `usage` table (X4). Everything is in tokens: the CLI's history carries no dollar figures.

use super::{Index, Result};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Totals {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub messages: u64,
}

impl Totals {
    pub fn all(&self) -> u64 {
        self.input + self.output + self.cache_read + self.cache_write
    }

    /// Share of prompt tokens served from cache (`None` with no prompt tokens).
    pub fn cache_hit_rate(&self) -> Option<f64> {
        let p = self.input + self.cache_read + self.cache_write;
        (p > 0).then(|| self.cache_read as f64 / p as f64)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DayRow {
    /// `YYYY-MM-DD` (UTC).
    pub day: String,
    pub totals: Totals,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnRow {
    pub session: String,
    pub env: String,
    pub env_name: String,
    pub model: String,
    pub ts: i64,
    pub uuid: String,
    pub totals: Totals,
}

fn totals_from(r: &rusqlite::Row, at: usize) -> rusqlite::Result<Totals> {
    let g = |i: usize| r.get::<_, Option<i64>>(at + i).map(|v| v.unwrap_or(0).max(0) as u64);
    Ok(Totals { input: g(0)?, output: g(1)?, cache_read: g(2)?, cache_write: g(3)?, messages: g(4)? })
}

const SUMS: &str = "sum(input), sum(output), sum(cache_read), sum(cache_write), count(*)";

/// Which column to group by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupBy {
    Model,
    Env,
    Session,
}

impl Index {
    pub fn usage_total(&self, since: i64) -> Result<Totals> {
        self.conn.query_row(&format!("SELECT {SUMS} FROM usage WHERE ts >= ?"), [since], |r| totals_from(r, 0))
    }

    /// Per UTC day since `since`, oldest first, days without usage left out.
    pub fn usage_by_day(&self, since: i64) -> Result<Vec<DayRow>> {
        let mut st = self.conn.prepare(&format!("SELECT ts / 86400 AS d, {SUMS} FROM usage WHERE ts >= ? GROUP BY d ORDER BY d"))?;
        let rows = st.query_map([since], |r| Ok(DayRow { day: super::day_string(r.get::<_, i64>(0)? * 86_400), totals: totals_from(r, 1)? }))?;
        rows.collect()
    }

    /// Totals per model, environment or session since `since`, biggest first.
    pub fn usage_by(&self, g: GroupBy, since: i64, limit: usize) -> Result<Vec<(String, Totals)>> {
        let col = match g {
            GroupBy::Model => "model",
            GroupBy::Env => "envname",
            GroupBy::Session => "session",
        };
        let sql = format!("SELECT {col}, {SUMS} FROM usage WHERE ts >= ? GROUP BY {col} ORDER BY sum(input + output + cache_read + cache_write) DESC LIMIT {}", limit.max(1));
        let mut st = self.conn.prepare(&sql)?;
        let rows = st.query_map([since], |r| Ok((r.get::<_, String>(0)?, totals_from(r, 1)?)))?;
        rows.collect()
    }

    /// The `n` API messages that used the most tokens since `since`.
    pub fn top_turns(&self, since: i64, n: usize) -> Result<Vec<TurnRow>> {
        let sql = format!("SELECT session, env, envname, model, ts, uuid, input, output, cache_read, cache_write FROM usage WHERE ts >= ? ORDER BY input + output + cache_read + cache_write DESC LIMIT {}", n.max(1));
        let mut st = self.conn.prepare(&sql)?;
        let rows = st.query_map([since], |r| {
            let g = |i: usize| r.get::<_, i64>(i).map(|v| v.max(0) as u64);
            Ok(TurnRow { session: r.get(0)?, env: r.get(1)?, env_name: r.get(2)?, model: r.get(3)?, ts: r.get(4)?, uuid: r.get(5)?, totals: Totals { input: g(6)?, output: g(7)?, cache_read: g(8)?, cache_write: g(9)?, messages: 1 } })
        })?;
        rows.collect()
    }

    /// Number of history files the index knows.
    pub fn file_count(&self) -> Result<u64> {
        self.conn.query_row("SELECT count(*) FROM files", [], |r| r.get::<_, i64>(0)).map(|n| n as u64)
    }
}
