//! One live agent process (`Session`, `claude` today) and the pure reducer that turns its events into transcript rows.

pub mod agent;
pub mod broker;
pub mod session;
pub use agent::{Agent, Capabilities};
pub mod codex_history;
pub mod codex_hooks;
pub mod early;
pub mod instructions;
pub mod timing;
pub mod transcript;

pub use session::codex::COMMANDS as CODEX_COMMANDS;
pub use session::{Detached, EventQueue, Exported, PermissionMode, Pin, Session, SessionConfig, SessionEvent};
pub use timing::{TurnClock, TurnTimes};
pub use transcript::{memory_op, memory_title, MemoryOp};
pub use transcript::{Carried, ContextUsage, RowKind, UsageRow};
pub use transcript::{Item, Notice, PendingPermission, RemoteControl, Splice, ToolItem, ToolStatus, Transcript};

/// The token-ledger record of one turn's `result`.
pub fn turn_usage(r: &ccx_proto::TurnResult) -> ccx_usage::TurnUsage {
    ccx_usage::TurnUsage { input: r.input_tokens, output: r.output_tokens, cache_write: r.cache_write_tokens, cache_read: r.cache_read_tokens, cost_usd: r.total_cost_usd, duration_ms: r.duration_ms }
}
