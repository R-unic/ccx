//! The CLI's `/context` breakdown of one session (answer to `get_context_usage`): one row per category.

use serde_json::Value;

/// What a row is, the CLI's own classification (`kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum RowKind {
    /// Occupies the window.
    Used,
    /// The remaining window.
    Free,
    /// The compaction reserve (autocompact or manual).
    Buffer,
    /// Out-of-window tool schemas: listed for awareness, excluded from the usage math.
    Deferred,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct UsageRow {
    /// Stable id (`system_prompt`, `system_tools`, `mcp_tools`, `custom_agents`, `memory_files`, `skills`,
    /// `messages`, `autocompact_buffer`, `free_space`, ...); empty on a CLI that predates ids.
    pub id: String,
    pub name: String,
    pub tokens: u64,
    pub kind: RowKind,
}

/// The whole breakdown.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct ContextUsage {
    pub rows: Vec<UsageRow>,
    /// Tokens in use.
    pub total: u64,
    /// The window the usage is measured against.
    pub max: u64,
}

impl ContextUsage {
    /// A later model call's prompt was `context` tokens: the change since the report is conversation, so it moves
    /// between the messages and the free space. Without this the breakdown stays at the last turn's until this one ends.
    pub(crate) fn measured(&mut self, context: u64) {
        let i = self.rows.iter().position(|r| r.id == "messages" || r.name == "Messages").unwrap_or_else(|| {
            self.rows.push(UsageRow { id: "messages".into(), name: "Messages".into(), tokens: 0, kind: RowKind::Used });
            self.rows.len() - 1
        });
        let old = self.rows[i].tokens;
        let new = old.saturating_add(context).saturating_sub(self.total);
        self.rows[i].tokens = new;
        if let Some(free) = self.rows.iter_mut().find(|r| r.kind == RowKind::Free) {
            free.tokens = free.tokens.saturating_add(old).saturating_sub(new);
        }
        self.total = context;
    }

    /// Parse the `response` of a `get_context_usage` request; `None` when it carries no categories.
    pub fn from_response(v: &Value) -> Option<Self> {
        let rows: Vec<UsageRow> = v
            .get("categories")?
            .as_array()?
            .iter()
            .filter_map(|c| {
                let name = c["name"].as_str()?.to_owned();
                let deferred = c["isDeferred"].as_bool().unwrap_or(false);
                let kind = match c["kind"].as_str() {
                    Some("free") => RowKind::Free,
                    Some("buffer") => RowKind::Buffer,
                    Some("deferred") => RowKind::Deferred,
                    Some(_) => RowKind::Used,
                    // An older CLI sends no kind: classify by name.
                    None if deferred => RowKind::Deferred,
                    None if name == "Free space" => RowKind::Free,
                    None if name.contains("buffer") || name.contains("Buffer") => RowKind::Buffer,
                    None => RowKind::Used,
                };
                Some(UsageRow { id: c["id"].as_str().unwrap_or_default().to_owned(), name, tokens: c["tokens"].as_u64().unwrap_or(0), kind })
            })
            .collect();
        if rows.is_empty() {
            return None;
        }
        let max = v["maxTokens"].as_u64().filter(|m| *m > 0).unwrap_or_else(|| rows.iter().filter(|r| r.kind != RowKind::Deferred).map(|r| r.tokens).sum());
        let total = v["totalTokens"].as_u64().unwrap_or_else(|| rows.iter().filter(|r| r.kind == RowKind::Used).map(|r| r.tokens).sum());
        Some(Self { rows, total, max })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use serde_json::json;

    #[test]
    fn parses_the_cli_reply() {
        let v = json!({"categories":[
            {"id":"system_prompt","name":"System prompt","tokens":2682,"color":"x","kind":"used"},
            {"id":"system_tools_deferred","name":"System tools (deferred)","tokens":16388,"isDeferred":true,"kind":"deferred"},
            {"id":"autocompact_buffer","name":"Autocompact buffer","tokens":33000,"kind":"buffer"},
            {"id":"free_space","name":"Free space","tokens":150999,"kind":"free"}],
            "totalTokens":16001,"maxTokens":200000,"percentage":8,"gridRows":[]});
        let u = ContextUsage::from_response(&v).unwrap();
        assert_eq!(u.rows.len(), 4);
        assert_eq!((u.total, u.max), (16001, 200_000));
        assert_eq!(u.rows[1].kind, RowKind::Deferred);
        assert_eq!(u.rows[2].kind, RowKind::Buffer);
        assert_eq!(u.rows[3].kind, RowKind::Free);
    }

    #[test]
    fn a_later_prompt_moves_tokens_into_messages() {
        let v = json!({"categories":[{"name":"System prompt","tokens":30},{"name":"Messages","tokens":10},{"name":"Free space","tokens":60}],
            "totalTokens":40,"maxTokens":100});
        let mut u = ContextUsage::from_response(&v).unwrap();
        let tokens = |u: &ContextUsage| u.rows.iter().map(|r| r.tokens).collect::<Vec<_>>();
        u.measured(75);
        assert_eq!((tokens(&u), u.total), (vec![30, 45, 25], 75));
        u.measured(35);
        assert_eq!((tokens(&u), u.total), (vec![30, 5, 65], 35));
    }

    #[test]
    fn other_replies_are_ignored() {
        assert!(ContextUsage::from_response(&json!({"commands":[]})).is_none());
        assert!(ContextUsage::from_response(&json!({"categories":[]})).is_none());
    }

    #[test]
    fn rows_without_kind_are_classified_by_name() {
        let v = json!({"categories":[{"name":"Messages","tokens":5},{"name":"Free space","tokens":95}]});
        let u = ContextUsage::from_response(&v).unwrap();
        assert_eq!(u.rows[1].kind, RowKind::Free);
        assert_eq!((u.total, u.max), (5, 100));
    }
}
